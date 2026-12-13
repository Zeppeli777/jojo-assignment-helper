//! 统一审批弹窗状态机（TUI / GUI 共用）。
//!
//! 封装普通审批态与 JSON 参数编辑态的切换、参数格式化、JSON 校验与 oneshot 回执，
//! 避免各前端各自实现一套编辑缓冲和报错逻辑。

use jojo_kernel::approval::{ApprovalRequest, Decision};
use tokio::sync::oneshot;

use crate::ApprovalPrompt;

/// 待处理的审批弹窗状态。
#[derive(Debug)]
pub struct ApprovalDialog {
    prompt: ApprovalPrompt,
    /// 编辑模式下的 JSON 缓冲；`None` = 普通批准/拒绝模式。
    pub edit_buffer: Option<String>,
    /// 编辑模式下的 JSON 解析错误提示。
    pub edit_error: Option<String>,
}

impl ApprovalDialog {
    pub fn from_prompt(prompt: ApprovalPrompt) -> Self {
        Self {
            prompt,
            edit_buffer: None,
            edit_error: None,
        }
    }

    pub fn new(request: ApprovalRequest, reply: oneshot::Sender<Decision>) -> Self {
        Self::from_prompt(ApprovalPrompt { request, reply })
    }

    pub fn request(&self) -> &ApprovalRequest {
        &self.prompt.request
    }

    pub fn is_editing(&self) -> bool {
        self.edit_buffer.is_some()
    }

    /// 进入 JSON 参数编辑模式：以美化 JSON 预填当前参数并清空旧报错。
    pub fn enter_edit(&mut self) {
        let pretty = serde_json::to_string_pretty(&self.prompt.request.args)
            .unwrap_or_else(|_| self.prompt.request.args.to_string());
        self.edit_buffer = Some(pretty);
        self.edit_error = None;
    }

    /// 退出编辑模式回到普通审批态。
    pub fn exit_edit(&mut self) {
        self.edit_buffer = None;
        self.edit_error = None;
    }

    /// 在编辑缓冲末尾追加字符（TUI 键入用）。
    pub fn push_edit_char(&mut self, c: char) {
        if let Some(buf) = self.edit_buffer.as_mut() {
            buf.push(c);
        }
    }

    /// 删除编辑缓冲末尾一个字符（TUI Backspace 用）。
    pub fn pop_edit_char(&mut self) {
        if let Some(buf) = self.edit_buffer.as_mut() {
            buf.pop();
        }
    }

    /// 校验当前编辑缓冲中的 JSON：合法返回 `Some(Decision::Edit(value))`，非法则记录 `edit_error` 并返回 `None`。
    pub fn try_parse_edit(&mut self) -> Option<Decision> {
        let raw = self.edit_buffer.as_deref().unwrap_or_default();
        match serde_json::from_str::<serde_json::Value>(raw) {
            Ok(value) => {
                self.edit_error = None;
                Some(Decision::Edit(value))
            }
            Err(e) => {
                self.edit_error = Some(format!("JSON 解析失败：{e}"));
                None
            }
        }
    }

    /// 把决定送回内核审批通道并消费弹窗。
    pub fn resolve(self, decision: Decision) {
        let _ = self.prompt.reply.send(decision);
    }

    /// 取消挂起的审批（显式回绝 Deny）。
    pub fn cancel(self) {
        self.resolve(Decision::Deny);
    }
}
