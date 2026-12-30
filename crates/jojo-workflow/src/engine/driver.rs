//! 流水线游标驱动循环：顺序推进、打回修订、卡点暂停与归档收尾。

use jojo_kernel::phase::Phase;
use jojo_kernel::{AuditEntry, Decision, Permission, approval::now_ms};

use crate::definition::{NodeDef, Role};

use super::{EngineError, NodeOutcome, RunOutcome, WorkflowEngine};

impl WorkflowEngine {
    /// 普通启动尊重磁盘上的暂停标志。继续被拒绝的作业须显式调用 resume。
    pub async fn run(&mut self) -> Result<RunOutcome, EngineError> {
        if self.store.is_paused() {
            let meta = self.store.meta();
            let node = meta
                .checkpoint
                .as_ref()
                .map(|p| p.node.clone())
                .or_else(|| {
                    self.definition
                        .nodes
                        .get(meta.cursor as usize)
                        .map(|n| n.id.clone())
                })
                .unwrap_or_else(|| "<end>".into());
            return Ok(RunOutcome::Paused { node });
        }
        self.resume().await
    }

    pub async fn resume(&mut self) -> Result<RunOutcome, EngineError> {
        self.resume_observed(|_, _| {}).await
    }

    /// 在实际进入节点时通知前端。游标、阶段转移与跳转仍只由引擎驱动。
    pub async fn resume_observed(
        &mut self,
        mut started: impl FnMut(&NodeDef, &jojo_kernel::ArtifactStore),
    ) -> Result<RunOutcome, EngineError> {
        // 迁移必须在首次绑定定义之前完成。中途退出也不能丢掉旧版拒绝记录。
        self.restore_legacy_checkpoint()?;
        self.store.bind_workflow(
            &self.definition.name,
            self.definition.nodes.iter().map(|n| n.id.clone()).collect(),
        )?;
        if self.store.is_paused() && self.store.meta().checkpoint.is_none() {
            self.store.set_paused(false)?;
        }
        let mut node_runs = 0usize;
        loop {
            if let Some(outcome) = self.confirm_pending().await? {
                return Ok(outcome);
            }
            if node_runs >= self.config.max_node_runs {
                return Err(EngineError::TooManyNodeRuns(self.config.max_node_runs));
            }
            node_runs += 1;
            let idx = self.store.meta().cursor as usize;
            if idx >= self.definition.nodes.len() {
                // 收尾：沿合法路径推进到 Archived（容忍打回循环耗尽后从
                // Reviewing/Revising 退出——那相当于「带意见强制通过」）
                let path = self.store.phase().path_to(Phase::Archived).ok_or_else(|| {
                    EngineError::NoPhasePath {
                        from: self.store.phase(),
                        to: Phase::Archived,
                        node: "<end>".into(),
                    }
                })?;
                for event in path {
                    self.store.advance(event)?;
                }
                tracing::info!(assignment = %self.store.id(), "workflow 完成并归档");
                return Ok(RunOutcome::Completed);
            }
            let node = self.definition.nodes[idx].clone();
            let outcome = self.run_node(&node, &mut started).await?;

            // 产出落盘 + 决定下一游标（落盘前展开 Profile 变量，绝不展开 Secret）
            let (text, rejection) = match outcome {
                NodeOutcome::Completed { text } => (text, None),
                NodeOutcome::NeedsRevision { text, reason } => (text, Some(reason)),
            };
            if text.trim().is_empty() {
                return Err(EngineError::EmptyOutput {
                    id: node.id.clone(),
                });
            }
            // 无论是否打回，先保存审核意见，保证 revise 可读取。
            let final_text = self.prepare_artifact_text(&node.id, &text);
            let artifact =
                self.store
                    .save_artifact(node.main_output(), &node.output_ext, &final_text)?;
            let next = if let Some(reason) = rejection {
                tracing::info!(node = %node.id, artifact = %artifact.file_name(), %reason, "审核打回，意见已落盘");
                self.next_cursor_after_rejection(idx, &node)?
            } else {
                tracing::info!(node = %node.id, artifact = %artifact.file_name(), chars = final_text.chars().count(), "节点完成，工件已落盘");
                self.next_cursor_after_pass(idx, &node)
            };
            let confirm = node.checkpoint && self.checkpoint_applies(next);
            self.store
                .finish_node(&node.id, next, confirm.then_some(artifact))?;
        }
    }

    /// 旧版拒绝后只保存 phase、下一游标和 paused。审核通过与打回的目标不同，
    /// 必须按当时的跳转语义反查，不能直接将游标减一。
    fn restore_legacy_checkpoint(&mut self) -> Result<(), EngineError> {
        let meta = self.store.meta();
        if !meta.paused
            || meta.checkpoint.is_some()
            || meta.workflow.is_some()
            || meta.phase == Phase::Draft
        {
            return Ok(());
        }
        let mut matches = self
            .definition
            .nodes
            .iter()
            .enumerate()
            .filter(|(i, node)| {
                node.phase == meta.phase
                    && node.checkpoint
                    && (self.next_cursor_after_pass(*i, node) == meta.cursor
                        || (node.role == Role::Reviewer
                            && node
                                .loop_to
                                .as_deref()
                                .and_then(|id| self.definition.index_of(id))
                                == Some(meta.cursor as usize)))
            });
        let invalid = || EngineError::InvalidCheckpoint(format!("旧作业 {}", meta.id));
        let (_, node) = matches.next().ok_or_else(invalid)?;
        if matches.next().is_some() {
            return Err(invalid());
        }
        let (file, _) = self.store.latest(node.main_output()).ok_or_else(invalid)?;
        self.store.finish_node(&node.id, meta.cursor, Some(file))?;
        Ok(())
    }

    /// 新产出与恢复使用同一审批路径。等待期间保留暂停标志，直到明确批准。
    async fn confirm_pending(&mut self) -> Result<Option<RunOutcome>, EngineError> {
        let Some(pending) = self.store.meta().checkpoint.clone() else {
            return Ok(None);
        };
        if !self.store.is_paused() {
            self.store.set_paused(true)?;
        }
        let invalid = || EngineError::InvalidCheckpoint(pending.node.clone());
        let node = self
            .definition
            .nodes
            .iter()
            .find(|n| {
                n.checkpoint && n.id == pending.node && n.main_output() == pending.artifact.name
            })
            .ok_or_else(invalid)?;
        let (artifact, text) = self.store.latest(node.main_output()).ok_or_else(invalid)?;
        if artifact.seq != pending.artifact.seq
            || artifact.ext != pending.artifact.ext
            || artifact.version < pending.artifact.version
        {
            return Err(invalid());
        }
        // 暂停后追加的新版本必须重新呈送给前端，不能沿用旧版本的批准。
        if artifact != pending.artifact {
            self.store
                .finish_node(&node.id, self.store.meta().cursor, Some(artifact.clone()))?;
        }
        // 审核意见可能没变，但用户正在对照的交付物（如 report）被另一个窗口改写。
        // 同时比较版本与正文，以便捕获原地改写；不阻止无关工件的更新。
        let inputs = || {
            node.inputs
                .iter()
                .filter(|name| name.as_str() != "assignment" && name.as_str() != node.main_output())
                .map(|name| self.store.latest(name))
                .collect::<Vec<_>>()
        };
        let reviewed = inputs();
        let summary = self.node_summary(node, &artifact, &text);
        let target = format!("{}:{}", node.id, artifact.file_name());
        let record = |decision, source: &str| {
            self.approval.audit().record(AuditEntry {
                ts_ms: now_ms(),
                tool: "checkpoint".into(),
                target: target.clone(),
                permission: Permission::Write,
                decision,
                source: source.into(),
            })
        };
        if !self.checkpoint_approver.confirm(node, &summary).await {
            record(Decision::Deny, "checkpoint");
            return Ok(Some(RunOutcome::Paused { node: pending.node }));
        }
        if self.store.latest(node.main_output()) != Some((artifact, text))
            || inputs() != reviewed
            || !self.store.approve_checkpoint()?
        {
            record(Decision::Deny, "checkpoint_stale");
            return Err(EngineError::CheckpointChanged(pending.node));
        }
        record(Decision::Approve, "checkpoint");
        Ok(None)
    }

    /// 节点完成后的下一游标。
    ///
    /// `loop_to` 的语义按角色区分：
    /// - **reviewer**：`loop_to` 指向修订循环体——打回时才进，**通过即跳过**
    ///   （游标移到循环体之后），否则通过后会把 revise 再跑一遍；
    /// - **其他角色**：`loop_to` 是无条件跳转（如 revise → review 复审）；
    /// - 无 `loop_to`：顺序前进。
    fn next_cursor_after_pass(&self, idx: usize, node: &NodeDef) -> u32 {
        match &node.loop_to {
            Some(target) if node.role == Role::Reviewer => {
                (self.definition.index_of(target).unwrap() + 1) as u32
            }
            Some(target) => self.definition.index_of(target).unwrap() as u32,
            None => idx as u32 + 1,
        }
    }

    /// reviewer 打回时的下一游标（修订次数未达上限则回跳，否则跳出循环继续）。
    fn next_cursor_after_rejection(
        &mut self,
        idx: usize,
        node: &NodeDef,
    ) -> Result<u32, EngineError> {
        let next = match &node.loop_to {
            Some(target) => {
                let revision = self.store.meta().revision;
                let cap = node.max_revisions.unwrap_or(0);
                if revision < cap {
                    self.store.bump_revision()?;
                    self.definition.index_of(target).unwrap() as u32
                } else {
                    // 打回次数用尽：退出循环——游标移到 loop_to 之后，
                    // 避免 review↔revise 乒乓；工件都在盘上，人工可见。
                    let exit = self.definition.index_of(target).unwrap() + 1;
                    tracing::warn!(
                        node = %node.id,
                        revision, cap,
                        exit,
                        "打回次数用尽，带审核意见退出修订循环"
                    );
                    exit as u32
                }
            }
            None => idx as u32 + 1, // 无 loop_to 的 reviewer：继续
        };
        Ok(next)
    }

    /// goal 模式下只保留「即将退出流水线归档前」的最后一次卡点（适配 review 跳过尾部 revise 的情况）。
    fn checkpoint_applies(&self, next_cursor: u32) -> bool {
        !self.goal_mode || (next_cursor as usize >= self.definition.nodes.len())
    }

    /// 卡点确认时展示的摘要（S1：工件清单 + 头部摘要）。
    fn node_summary(
        &self,
        node: &NodeDef,
        artifact: &jojo_kernel::ArtifactRef,
        text: &str,
    ) -> String {
        let head: String = text.chars().take(300).collect();
        format!(
            "节点 {}（{}）完成\n产出工件：{}\n字数：{}\n\n预览：\n{}",
            node.id,
            node.role.as_str(),
            artifact.file_name(),
            text.chars().count(),
            head,
        )
    }
}
