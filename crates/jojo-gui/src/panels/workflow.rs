//! G3 作业流水线面板：纯状态逻辑与 tests.rs 保留，渲染由 Phase 2B Author C 实现。

#[cfg(test)]
mod tests;

use gpui::{AnyElement, IntoElement, ParentElement as _, Styled as _, div};
use jojo_app::Host;
use jojo_app::work::{Checkpoint, WorkCommand, WorkflowSnapshot};

use crate::components::jn_empty;
use crate::panels::document::Document;
use crate::theme::JnPalette;

#[derive(Default)]
#[allow(dead_code)] // 完整流水线面板状态，供 Phase 2B Author C 使用
pub struct Workflow {
    pub doc: Document,
    pub checkpoint: Option<Checkpoint>,
    pub draft: Option<Draft>,
    pub goal: bool,
}

#[derive(Default)]
#[allow(dead_code)] // 供 Phase 2B 新建作业表单与 tests.rs 使用
pub struct Draft {
    pub id: String,
    pub title: String,
    pub source: String,
}

impl Draft {
    #[allow(dead_code)] // 供 Phase 2B 新建作业表单与 tests.rs 使用
    pub fn command(&self, goal: bool) -> Option<WorkCommand> {
        if self.id.trim().is_empty() || self.source.trim().is_empty() {
            return None;
        }
        Some(WorkCommand::Run {
            id: self.id.trim().into(),
            title: self.title.trim().into(),
            source: self.source.clone(),
            goal,
        })
    }
}

impl Workflow {
    pub fn load(&mut self, host: &Host, snapshot: &WorkflowSnapshot) {
        self.draft = None;
        self.checkpoint = None;
        let file = snapshot
            .meta
            .checkpoint
            .as_ref()
            .map(|c| &c.artifact)
            .filter(|a| snapshot.artifacts.contains(a))
            .or_else(|| snapshot.artifacts.iter().rev().find(|a| a.name == "report"))
            .or_else(|| snapshot.artifacts.first());
        self.doc.select(host, snapshot, file);
    }

    #[allow(dead_code)] // 供 Phase 2B 卡点审批与 tests.rs 使用
    pub fn decide(&mut self, approved: bool) -> bool {
        self.checkpoint
            .take()
            .is_some_and(|p| p.reply.send(approved).is_ok())
    }
}

/// 占位渲染（Phase 2B Author C 替换为完整流水线视图）。
pub fn render_stub(p: &JnPalette) -> AnyElement {
    div()
        .size_full()
        .p_4()
        .child(jn_empty(
            "作业流水线面板",
            "Phase 2B 将在此渲染新建作业表单、节点状态、卡点审批与工件阅读器。",
            p,
        ))
        .into_any_element()
}
