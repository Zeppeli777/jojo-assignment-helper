use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use jojo_workflow::{CheckpointApprover, NodeDef, RunOutcome, WorkflowDefinition};
use similar::{ChangeTag, TextDiff};
use tokio::sync::oneshot;

use super::{Events, WorkEvent, WorkOutcome};
use crate::{
    ArtifactRef, ArtifactStore, AssignmentMeta, ChannelApprover, EngineOptions, Host, Phase,
};

#[derive(Debug)]
pub struct Checkpoint {
    pub node: String,
    pub output: String,
    pub summary: String,
    pub reply: oneshot::Sender<bool>,
}

#[async_trait]
impl CheckpointApprover for Events {
    async fn confirm(&self, node: &NodeDef, summary: &str) -> bool {
        self.ask(|reply| {
            WorkEvent::Checkpoint(Checkpoint {
                node: node.id.clone(),
                output: node.main_output().to_owned(),
                summary: summary.to_owned(),
                reply,
            })
        })
        .await
        .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeStatus {
    Pending,
    Current,
    AwaitingApproval,
    Completed,
    Skipped,
}

#[derive(Debug, Clone)]
pub struct NodeProgress {
    pub id: String,
    pub phase: Phase,
    pub status: NodeStatus,
}

#[derive(Debug, Clone)]
pub struct WorkflowSnapshot {
    pub meta: AssignmentMeta,
    pub artifacts: Vec<ArtifactRef>,
    pub nodes: Vec<NodeProgress>,
    /// 缺失原自定义定义时仍允许浏览所有工件。
    pub definition_error: Option<String>,
}

impl WorkflowSnapshot {
    pub fn versions(&self, name: &str) -> Vec<&ArtifactRef> {
        self.artifacts.iter().filter(|a| a.name == name).collect()
    }

    /// 终检优先对比修订前后的交付物，其他卡点优先查看节点自身的改动。
    pub fn comparison(&self, preferred: &str) -> Option<(&ArtifactRef, &ArtifactRef)> {
        // 没有对应版本时禁用入口，不能把概念卡等无关工件的变更当成审批证据。
        (preferred == "review")
            .then_some("report")
            .into_iter()
            .chain(std::iter::once(preferred))
            .find_map(|name| {
                let mut versions = self.artifacts.iter().rev().filter(|a| a.name == name);
                let new = versions.next()?;
                Some((versions.next()?, new))
            })
    }
}

pub fn title_from(source: &str, fallback: &str) -> String {
    source
        .lines()
        .map(|l| l.trim_start_matches('\u{feff}').trim())
        .find(|l| !l.is_empty())
        .map(|l| l.trim_start_matches('#').trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.chars().take(60).collect())
        .unwrap_or_else(|| fallback.to_string())
}

pub(super) fn definition(host: &Host, meta: Option<&AssignmentMeta>) -> Result<WorkflowDefinition> {
    let definition = host.workflow_for(meta)?;
    validate_execution(&definition)?;
    Ok(definition)
}

fn validate_execution(definition: &WorkflowDefinition) -> Result<()> {
    // 桌面端的教学只回放工件。自定义工作流也不能隐式启动真实键鼠。
    ensure!(
        !definition.nodes.iter().any(|node| node.gui),
        "桌面面板不执行需要控制真实桌面的节点"
    );
    Ok(())
}

pub(super) async fn run(
    host: &Host,
    store: ArtifactStore,
    definition: WorkflowDefinition,
    goal: bool,
    events: &Events,
) -> Result<WorkOutcome> {
    let (approver, mut prompts) = ChannelApprover::channel();
    let (mut engine, _) = host.workflow_engine(
        store,
        definition,
        Box::new(approver),
        EngineOptions::new(Arc::new(events.clone())).goal(goal),
    )?;
    let run = engine.resume_observed(|node, store| {
        events.send(WorkEvent::NodeStarted {
            id: node.id.clone(),
            phase: store.phase(),
        });
    });
    tokio::pin!(run);
    loop {
        tokio::select! {
            result = &mut run => return Ok(match result? {
                RunOutcome::Completed => WorkOutcome::Archived,
                RunOutcome::Paused { node } => WorkOutcome::Paused(node),
            }),
            Some(prompt) = prompts.recv() => events.send(WorkEvent::Approval(prompt)),
        }
    }
}

impl Host {
    pub fn workflow_snapshot(&self, id: &str) -> Result<WorkflowSnapshot> {
        let store = self.open_assignment(id)?;
        let meta = store.meta().clone();
        let artifacts = store.list();
        let (nodes, definition_error) = match self.workflow_for(Some(&meta)) {
            Ok(def) => {
                let error = validate_execution(&def).err().map(|e| e.to_string());
                let nodes = def
                    .nodes
                    .into_iter()
                    .enumerate()
                    .map(|(idx, node)| {
                        let status = if meta.checkpoint.as_ref().is_some_and(|p| p.node == node.id)
                        {
                            NodeStatus::AwaitingApproval
                        } else if !meta.phase.is_terminal()
                            && idx == meta.cursor as usize
                            && meta.checkpoint.is_none()
                        {
                            NodeStatus::Current
                        } else if meta.completed_nodes.contains(&node.id)
                            || (meta.completed_nodes.is_empty()
                                && idx < meta.cursor as usize
                                && artifacts.iter().any(|a| a.name == node.main_output())
                                && (node.phase != Phase::Revising || meta.revision > 0))
                        {
                            NodeStatus::Completed
                        } else if meta.phase.is_terminal() || idx < meta.cursor as usize {
                            NodeStatus::Skipped
                        } else {
                            NodeStatus::Pending
                        };
                        NodeProgress {
                            id: node.id,
                            phase: node.phase,
                            status,
                        }
                    })
                    .collect();
                (nodes, error)
            }
            Err(e) => (vec![], Some(e.to_string())),
        };
        Ok(WorkflowSnapshot {
            meta,
            nodes,
            artifacts,
            definition_error,
        })
    }

    pub fn artifact_text(&self, id: &str, artifact: &ArtifactRef) -> Result<String> {
        let store = self.open_assignment(id)?;
        ensure!(store.list().contains(artifact), "作业中不存在该工件");
        Ok(store.read(artifact)?)
    }

    pub fn artifact_diff(&self, id: &str, name: &str, from: u32, to: u32) -> Result<ArtifactDiff> {
        ensure!(from != to, "请选择两个不同版本");
        let store = self.open_assignment(id)?;
        let versions = store.versions(name);
        let read = |n| -> Result<String> {
            let item = versions
                .iter()
                .find(|item| item.version == n)
                .with_context(|| format!("未找到 {name} v{n}"))?;
            Ok(store.read(item)?)
        };
        Ok(ArtifactDiff::between(&read(from)?, &read(to)?))
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ChangeKind {
    Equal,
    Insert,
    Delete,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: ChangeKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ArtifactDiff {
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<DiffLine>,
}

impl ArtifactDiff {
    /// 忽略跨平台换行差异，保留末尾换行变化及空行。行号从 1 开始。
    pub fn between(old: &str, new: &str) -> Self {
        let mut diff = Self::default();
        let old = old.replace("\r\n", "\n");
        let new = new.replace("\r\n", "\n");
        let changes = TextDiff::configure()
            .timeout(Duration::from_millis(300))
            .diff_lines(&old, &new);
        for change in changes.iter_all_changes() {
            let kind = match change.tag() {
                ChangeTag::Equal => ChangeKind::Equal,
                ChangeTag::Insert => {
                    diff.added += 1;
                    ChangeKind::Insert
                }
                ChangeTag::Delete => {
                    diff.removed += 1;
                    ChangeKind::Delete
                }
            };
            diff.lines.push(DiffLine {
                kind,
                old_line: change.old_index().map(|n| n + 1),
                new_line: change.new_index().map(|n| n + 1),
                text: change.value().to_owned(),
            });
        }
        diff
    }
}
