//! 流水线游标驱动循环：顺序推进、打回修订、卡点暂停与归档收尾。

use jojo_kernel::phase::Phase;

use crate::definition::{NodeDef, Role};

use super::{EngineError, NodeOutcome, RunOutcome, WorkflowEngine};

impl WorkflowEngine {
    /// 从当前游标继续执行，直到完成或暂停。
    pub async fn run(&mut self) -> Result<RunOutcome, EngineError> {
        let mut node_runs = 0usize;
        loop {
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
            if self.store.is_paused() {
                let node = self.definition.nodes[idx].id.clone();
                tracing::info!(node = %node, "workflow 处于暂停状态（resume 继续）");
                return Ok(RunOutcome::Paused { node });
            }

            let node = self.definition.nodes[idx].clone();
            let outcome = self.run_node(&node).await?;

            // 产出落盘 + 决定下一游标（落盘前展开 Profile 变量，绝不展开 Secret）
            let (next_cursor, artifact, saved_text) = match outcome {
                NodeOutcome::Completed { text } => {
                    if text.trim().is_empty() {
                        return Err(EngineError::EmptyOutput {
                            id: node.id.clone(),
                        });
                    }
                    let final_text = self.prepare_artifact_text(&node.id, &text);
                    let artifact = self.store.save_artifact(
                        node.main_output(),
                        &node.output_ext,
                        &final_text,
                    )?;
                    tracing::info!(
                        node = %node.id,
                        artifact = %artifact.file_name(),
                        chars = final_text.chars().count(),
                        "节点完成，工件已落盘"
                    );
                    (
                        self.next_cursor_after_pass(idx, &node),
                        artifact,
                        final_text,
                    )
                }
                NodeOutcome::NeedsRevision { text, reason } => {
                    // 打回也要先落盘 review 工件，否则 revise 读不到审稿意见！
                    let final_text = self.prepare_artifact_text(&node.id, &text);
                    let artifact = self.store.save_artifact(
                        node.main_output(),
                        &node.output_ext,
                        &final_text,
                    )?;
                    tracing::info!(
                        node = %node.id,
                        artifact = %artifact.file_name(),
                        %reason,
                        "审核打回，意见已落盘"
                    );
                    let next = self.next_cursor_after_rejection(idx, &node)?;
                    (next, artifact, final_text)
                }
            };

            // 卡点：正常通过或打回耗尽退出流水线前，按需暂停等人工（goal 模式仅终检前保留）
            if node.checkpoint && self.checkpoint_applies(next_cursor) {
                let summary = self.node_summary(&node, &artifact, &saved_text);
                if !self.checkpoint_approver.confirm(&node, &summary).await {
                    self.store.set_cursor(next_cursor)?;
                    self.store.set_paused(true)?;
                    return Ok(RunOutcome::Paused {
                        node: node.id.clone(),
                    });
                }
            }
            self.store.set_cursor(next_cursor)?;
        }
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
