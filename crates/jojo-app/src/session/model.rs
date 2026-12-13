//! 统一会话消息与工具卡片渲染模型（与具体 UI 框架解耦）。

use jojo_kernel::approval::{ApprovalRequest, Decision};

/// 会话消息角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRole {
    User,
    Assistant,
    /// 系统提示（错误 / 取消 / 重置等）。
    System,
}

/// 会话里的一条消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    pub role: LineRole,
    pub text: String,
    /// 是否仍在流式追加（仅 assistant 行可能为 true）。
    pub streaming: bool,
}

/// 工具调用卡片状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Ok,
    Error,
    Denied,
}

/// 工具调用卡片（每次工具调用一张，供 TUI / GUI 直接渲染）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCard {
    pub id: String,
    pub name: String,
    pub args_summary: String,
    pub status: ToolStatus,
    pub output: String,
    pub duration_ms: Option<u64>,
    pub needs_approval: bool,
}

impl ToolCard {
    /// 取工具输出的截断预览（按字符数安全切片，避免截断多字节 UTF-8）。
    pub fn output_preview(&self, max_chars: usize) -> String {
        preview_output(&self.output, max_chars)
    }
}

/// 工具参数 JSON 的单行压缩摘要（按字符数截断）。
pub fn summarize_args(args: &str, max_chars: usize) -> String {
    let compact: String = args
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(max_chars)
        .collect();
    if args.chars().count() > max_chars {
        format!("{compact}…")
    } else {
        compact
    }
}

/// 按字符数截取文本前缀（CJK 安全）。
pub fn preview_output(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// 审批决定的简短中文标签。
pub fn format_decision_label(decision: &Decision) -> &'static str {
    match decision {
        Decision::Approve => "批准",
        Decision::ApproveSession => "本次会话放行",
        Decision::Deny => "拒绝",
        Decision::Edit(_) => "编辑后批准",
    }
}

/// 审批广播的统一状态栏提示文案。
pub fn format_approval_notice(
    request: &ApprovalRequest,
    decision: &Decision,
    source: &str,
) -> String {
    format!(
        "审批[{}] {} -> {}",
        source,
        request.target,
        format_decision_label(decision)
    )
}
