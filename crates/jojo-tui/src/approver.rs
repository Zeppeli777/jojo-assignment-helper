//! TUI 审批器：直接用 jojo-app 的通用通道实现（与 GUI 同一份代码）。
//!
//! 前端差异只在「怎么画弹窗」——请求进 `ApprovalPrompt`，用户按键后回执。
//! 通道断开（窗体退出/崩溃）时默认拒绝。

pub use jojo_app::{ApprovalPrompt, ChannelApprover};

/// TUI 侧的类型别名（保持调用点可读）。
pub type TuiApprover = ChannelApprover;
