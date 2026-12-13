//! 统一前后端会话协议与状态机（TUI / GUI 共用，M5 REST/WS 可直接复用）。
//!
//! 职责划分：
//! - [`protocol`]：前端 ↔ 后台命令/事件协议（[`SessionCommand`] / [`SessionEvent`] / [`SessionStatus`]）；
//! - [`model`]：统一消息与工具卡片渲染模型（[`ChatLine`] / [`LineRole`] / [`ToolCard`] / [`ToolStatus`]）；
//! - [`approval_dialog`]：统一审批弹窗状态机（[`ApprovalDialog`]：普通模式 ↔ JSON 参数编辑模式与回执）；
//! - [`state`]：统一会话状态归约器（[`SessionState`]：消费 [`SessionEvent`] / [`AgentEvent`]）。

mod approval_dialog;
mod model;
mod protocol;
mod state;

pub use approval_dialog::ApprovalDialog;
pub use model::{
    ChatLine, LineRole, ToolCard, ToolStatus, format_approval_notice, format_decision_label,
    preview_output, summarize_args,
};
pub use protocol::{SessionCommand, SessionEvent, SessionStatus};
pub use state::SessionState;
