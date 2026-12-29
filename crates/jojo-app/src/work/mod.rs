//! 作业前端协议。一个 worker 串行写工件，每次提交拥有独立事件流。
//! 丢弃接收端即取消，旧请求的 token 或审批回执不会串到新作业。
//! 只读查询直接从 Host 重开 store，不创建目录，不触发模型或桌面操作。

mod mastery;
mod teach;
mod workflow;

use std::sync::Arc;

use anyhow::{Result, anyhow};
use tokio::sync::{mpsc, oneshot};

use crate::{ApprovalPrompt, ArtifactStore, Host, Phase, TeachStep};

pub use mastery::{CoachEvent, CoachState, MasterySnapshot, load_concepts, resolve_concepts};
pub use teach::{Lesson, TeachSnapshot, load_teaching_steps};
pub use workflow::{
    ArtifactDiff, ChangeKind, Checkpoint, DiffLine, NodeProgress, NodeStatus, WorkflowSnapshot,
    title_from,
};

#[derive(Debug, Clone)]
pub enum WorkCommand {
    Run {
        id: String,
        title: String,
        source: String,
        goal: bool,
    },
    Resume {
        id: String,
        goal: bool,
    },
    /// 必须同时匹配索引和内容，防止旧窗口或重复点击跳过下一步。
    ConfirmStep {
        id: String,
        index: usize,
        step: TeachStep,
    },
    Mastery {
        id: String,
        max_followups: Option<usize>,
        reextract: bool,
    },
}

impl WorkCommand {
    pub fn id(&self) -> &str {
        match self {
            Self::Run { id, .. }
            | Self::Resume { id, .. }
            | Self::ConfirmStep { id, .. }
            | Self::Mastery { id, .. } => id,
        }
    }

    async fn execute(self, host: &Host, events: &Events) -> Result<WorkOutcome> {
        match self {
            Self::Run {
                id,
                title,
                source,
                goal,
            } => {
                let definition = workflow::definition(host, None)?;
                anyhow::ensure!(!source.trim().is_empty(), "请填写作业要求");
                let title = if title.trim().is_empty() {
                    title_from(&source, &id)
                } else {
                    title
                };
                let store = ArtifactStore::init(host.workspace(), &id, &title, &source)?;
                workflow::run(host, store, definition, goal, events).await
            }
            Self::Resume { id, goal } => {
                let store = host.open_assignment(&id)?;
                anyhow::ensure!(!store.phase().is_terminal(), "作业已归档");
                let definition = workflow::definition(host, Some(store.meta()))?;
                workflow::run(host, store, definition, goal, events).await
            }
            Self::ConfirmStep { id, index, step } => {
                let mut store = host.open_assignment(&id)?;
                let snapshot = teach::confirm(&mut store, index, step)?;
                events.send(WorkEvent::LessonSaved(snapshot));
                Ok(WorkOutcome::StepConfirmed)
            }
            Self::Mastery {
                id,
                max_followups,
                reextract,
            } => {
                let mut store = host.open_assignment(&id)?;
                mastery::run(host, &mut store, max_followups, reextract, events).await
            }
        }
    }
}

#[derive(Debug)]
pub enum WorkEvent {
    NodeStarted { id: String, phase: Phase },
    Checkpoint(Checkpoint),
    Approval(ApprovalPrompt),
    LessonSaved(TeachSnapshot),
    Coach(CoachEvent),
    Finished(Result<WorkOutcome, String>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum WorkOutcome {
    Archived,
    Paused(String),
    StepConfirmed,
    Reviewed { mastered: usize, total: usize },
}

#[derive(Debug, Clone)]
pub struct AssignmentSummary {
    pub id: String,
    pub title: String,
    pub phase: Option<Phase>,
    pub paused: bool,
}

impl Host {
    pub fn assignments(&self) -> Result<Vec<String>> {
        Ok(ArtifactStore::list_ids(self.workspace())?)
    }

    pub fn assignment_summaries(&self) -> Result<Vec<AssignmentSummary>> {
        Ok(self
            .assignments()?
            .into_iter()
            .map(|id| {
                let store = self.open_assignment(&id).ok();
                AssignmentSummary {
                    title: store
                        .as_ref()
                        .map(|s| s.meta().title.clone())
                        .unwrap_or_else(|| id.clone()),
                    phase: store.as_ref().map(ArtifactStore::phase),
                    paused: store
                        .as_ref()
                        .is_some_and(|s| s.is_paused() || s.meta().checkpoint.is_some()),
                    id,
                }
            })
            .collect())
    }

    fn open_assignment(&self, id: &str) -> Result<ArtifactStore> {
        Ok(ArtifactStore::open(self.workspace(), id)?)
    }
}

type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct Events {
    tx: mpsc::UnboundedSender<WorkEvent>,
    notify: Notify,
}

impl Events {
    fn send(&self, event: WorkEvent) {
        if self.tx.send(event).is_ok() {
            (self.notify)();
        }
    }

    async fn ask<T>(&self, make: impl FnOnce(oneshot::Sender<T>) -> WorkEvent) -> Option<T> {
        let (tx, rx) = oneshot::channel();
        self.send(make(tx));
        rx.await.ok()
    }
}

struct Request {
    host: Host,
    command: WorkCommand,
    events: mpsc::UnboundedSender<WorkEvent>,
}

pub struct WorkClient(mpsc::Sender<Request>);
pub struct WorkRunner(mpsc::Receiver<Request>);

pub fn work_channel() -> (WorkClient, WorkRunner) {
    let (tx, rx) = mpsc::channel(1);
    (WorkClient(tx), WorkRunner(rx))
}

impl WorkClient {
    /// 每次取当前 Host 的快照，允许前端重载配置，不影响已在运行的任务。
    pub fn submit(
        &self,
        host: &Host,
        command: WorkCommand,
    ) -> Result<mpsc::UnboundedReceiver<WorkEvent>> {
        let (events, rx) = mpsc::unbounded_channel();
        self.0
            .try_send(Request {
                host: host.clone(),
                command,
                events,
            })
            .map_err(|e| anyhow!("无法提交作业任务：{e}"))?;
        Ok(rx)
    }
}

impl WorkRunner {
    pub async fn run(mut self, notify: impl Fn() + Send + Sync + 'static) {
        let notify: Notify = Arc::new(notify);
        while let Some(Request {
            host,
            command,
            events: tx,
        }) = self.0.recv().await
        {
            let events = Events {
                tx,
                notify: notify.clone(),
            };
            tokio::select! {
                biased;
                _ = events.tx.closed() => {}
                result = command.execute(&host, &events) => {
                    events.send(WorkEvent::Finished(result.map_err(|e| format!("{e:#}"))));
                }
            }
        }
    }
}
