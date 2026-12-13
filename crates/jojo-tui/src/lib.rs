//! jojo-tui：ratatui + crossterm 前端（PLAN.md M1-5）。
//!
//! - 会话流 + 工具调用卡片 + 审批弹窗（y/n/edit）；
//! - 流式 token 写入状态、按 33ms 帧率节流渲染（[`run::FRAME_INTERVAL`]）；
//! - 目标终端：Windows Terminal（Unicode / 真彩）。
//!
//! 分层：[`app`] 是纯状态机（可单测），[`ui`] 只读状态渲染，
//! [`run`] 负责终端装配与事件编排，[`approver`] 把审批桥接进 UI。

pub mod app;
mod approver;
pub mod run;
mod theme;
mod ui;

pub use app::{App, OutboundMsg, PendingApproval, Role, ToolCard, ToolStatus};
pub use approver::{ApprovalPrompt, TuiApprover};
pub use run::run_tui;
