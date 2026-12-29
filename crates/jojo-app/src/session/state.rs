//! 统一会话状态机：把 [`SessionEvent`] / [`AgentEvent`] 归约成渲染模型。

use jojo_kernel::approval::Decision;
use jojo_kernel::react::AgentEvent;
use jojo_llm::Usage;

use crate::ApprovalPrompt;

use super::approval_dialog::ApprovalDialog;
use super::model::{
    ChatLine, LineRole, ToolCard, ToolStatus, format_approval_notice, preview_output,
    summarize_args,
};
use super::protocol::{SessionEvent, SessionStatus};

/// 跨前端统一的会话状态机（TUI / GUI 共享，纯内存逻辑、零 UI 框架依赖）。
#[derive(Debug)]
pub struct SessionState {
    pub lines: Vec<ChatLine>,
    pub tools: Vec<ToolCard>,
    pub status: SessionStatus,
    pub usage: Usage,
    pub pending_approval: Option<ApprovalDialog>,
    pub notice: Option<String>,
    pub provider_label: String,
    pub model_label: String,
    args_summary_limit: usize,
    output_preview_limit: Option<usize>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionState {
    pub fn new() -> Self {
        Self {
            lines: Vec::new(),
            tools: Vec::new(),
            status: SessionStatus::Idle,
            usage: Usage::default(),
            pending_approval: None,
            notice: None,
            provider_label: String::new(),
            model_label: String::new(),
            args_summary_limit: 120,
            output_preview_limit: None,
        }
    }

    pub fn with_provider_model(
        mut self,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        self.provider_label = provider.into();
        self.model_label = model.into();
        self
    }

    /// 配置工具卡片参数摘要最大字符数（默认 120）。
    pub fn with_args_summary_limit(mut self, max_chars: usize) -> Self {
        self.args_summary_limit = max_chars;
        self
    }

    /// 配置工具卡片输出截断上限（`None` = 保留原文，由渲染层自行截断）。
    pub fn with_output_preview_limit(mut self, max_chars: Option<usize>) -> Self {
        self.output_preview_limit = max_chars;
        self
    }

    pub fn is_busy(&self) -> bool {
        self.status.is_busy()
    }

    pub fn push_user(&mut self, text: &str) {
        self.finish_assistant();
        self.lines.push(ChatLine {
            role: LineRole::User,
            text: text.to_string(),
            streaming: false,
        });
    }

    pub fn push_system(&mut self, text: impl Into<String>) {
        self.finish_assistant();
        self.lines.push(ChatLine {
            role: LineRole::System,
            text: text.into(),
            streaming: false,
        });
    }

    pub fn clear_tools(&mut self) {
        self.tools.clear();
    }

    /// 开始一轮新对话：记录用户消息、按需清空上一轮工具卡片、切入 `Thinking`。
    pub fn begin_turn(&mut self, text: &str, clear_previous_tools: bool) {
        self.push_user(text);
        if clear_previous_tools {
            self.tools.clear();
        }
        self.status = SessionStatus::Thinking;
    }

    /// 取消当前进行中的轮次：回绝挂起审批并回到空闲态。
    pub fn cancel_turn(&mut self) {
        self.cancel_pending_approval();
        self.finish_assistant();
        self.status = SessionStatus::Idle;
    }

    /// 重置整个会话（`/reset` / GUI「新会话」）：回绝审批、清空消息/工具/用量、回到空闲态。
    pub fn reset(&mut self, system_notice: Option<String>) {
        self.cancel_pending_approval();
        self.lines.clear();
        self.tools.clear();
        self.usage = Usage::default();
        self.status = SessionStatus::Idle;
        if let Some(msg) = system_notice {
            self.push_system(msg);
        }
    }

    /// 接收一条新的审批请求。
    pub fn push_approval(&mut self, prompt: ApprovalPrompt) {
        self.pending_approval = Some(ApprovalDialog::from_prompt(prompt));
    }

    /// 接收已构造的审批弹窗对象（便于测试或演示模式注入）。
    pub fn push_approval_dialog(&mut self, dialog: ApprovalDialog) {
        self.pending_approval = Some(dialog);
    }

    /// 提交审批决定并关闭弹窗；若当前无待审批返回 `false`。
    pub fn resolve_approval(&mut self, decision: Decision) -> bool {
        if let Some(dialog) = self.pending_approval.take() {
            dialog.resolve(decision);
            return true;
        }
        false
    }

    /// 在编辑模式下校验并提交修改后的 JSON 参数；非法时保留弹窗与错误信息并返回 `false`。
    pub fn submit_approval_edit(&mut self) -> bool {
        let decision = self
            .pending_approval
            .as_mut()
            .and_then(ApprovalDialog::try_parse_edit);
        match decision {
            Some(d) => self.resolve_approval(d),
            None => false,
        }
    }

    /// 取消挂起审批（回绝 Deny 并关闭弹窗）；若当前无待审批返回 `false`。
    pub fn cancel_pending_approval(&mut self) -> bool {
        if let Some(dialog) = self.pending_approval.take() {
            dialog.cancel();
            return true;
        }
        false
    }

    /// 归约一条统一的 [`SessionEvent`]；返回会话展示内容或状态是否发生变化。
    pub fn apply_session_event(&mut self, event: SessionEvent) -> bool {
        match event {
            SessionEvent::Agent(ev) => self.apply_agent_event(&ev),
            SessionEvent::Approval(prompt) => {
                self.push_approval(prompt);
                true
            }
            SessionEvent::TurnFinished { error } => {
                self.finish_assistant();
                self.status = SessionStatus::Idle;
                if let Some(err) = error {
                    self.push_system(format!("出错：{err}"));
                }
                true
            }
            SessionEvent::Reconfigured { provider, model } => {
                self.provider_label = provider;
                self.model_label = model;
                true
            }
            SessionEvent::Notice(text) => {
                self.notice = Some(text);
                true
            }
        }
    }

    /// 归约一条内核 [`AgentEvent`]；返回消息流/工具卡片/状态是否发生变化。
    pub fn apply_agent_event(&mut self, event: &AgentEvent) -> bool {
        match event {
            AgentEvent::Token(t) => {
                self.append_assistant(t);
                true
            }
            AgentEvent::Thought { text, tool_calls } => {
                // broadcast 接收端滞后时可能漏掉任意片段。以本轮完整文本校准，
                // 不让部分输出被当成最终回复，也不追加第二条相同的消息。
                if !text.is_empty() {
                    if let Some(line) = self.lines.last_mut()
                        && line.role == LineRole::Assistant
                        && line.streaming
                    {
                        if line.text != *text {
                            line.text.clone_from(text);
                        }
                    } else {
                        self.append_assistant(text);
                    }
                }
                self.finish_assistant();
                self.status = if *tool_calls > 0 {
                    SessionStatus::RunningTools
                } else {
                    SessionStatus::Idle
                };
                true
            }
            AgentEvent::ToolStart {
                call,
                needs_approval,
                ..
            } => {
                self.finish_assistant();
                self.status = SessionStatus::RunningTools;
                self.tools.push(ToolCard {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    args_summary: summarize_args(&call.arguments, self.args_summary_limit),
                    status: ToolStatus::Running,
                    output: String::new(),
                    duration_ms: None,
                    needs_approval: *needs_approval,
                });
                true
            }
            AgentEvent::ToolEnd {
                id,
                name,
                output,
                duration_ms,
            } => {
                let idx = self
                    .tools
                    .iter()
                    .rposition(|c| !id.is_empty() && c.id == *id)
                    .or_else(|| self.tools.iter().rposition(|c| c.name == *name));
                if let Some(card) = idx.map(|i| &mut self.tools[i]) {
                    if card.status != ToolStatus::Denied {
                        card.status = if output.is_error {
                            ToolStatus::Error
                        } else {
                            ToolStatus::Ok
                        };
                    }
                    card.output = match self.output_preview_limit {
                        Some(limit) => preview_output(&output.content, limit),
                        None => output.content.clone(),
                    };
                    card.duration_ms = Some(*duration_ms);
                    return true;
                }
                false
            }
            AgentEvent::Approval {
                request,
                decision,
                source,
            } => {
                if let Some(card) = self.tools.iter_mut().rev().find(|c| c.name == request.tool) {
                    if decision.is_approved() {
                        card.needs_approval = false;
                    } else {
                        card.needs_approval = false;
                        card.status = ToolStatus::Denied;
                    }
                }
                self.notice = Some(format_approval_notice(request, decision, source));
                true
            }
            AgentEvent::Usage(u) => {
                self.usage.accumulate(u);
                true
            }
            AgentEvent::Finished { .. } => {
                self.finish_assistant();
                self.status = SessionStatus::Idle;
                true
            }
            AgentEvent::Failed { error } => {
                self.finish_assistant();
                self.push_system(format!("出错了：{error}"));
                self.status = SessionStatus::Idle;
                true
            }
            AgentEvent::State { .. } => false,
        }
    }

    fn append_assistant(&mut self, text: &str) {
        if let Some(last) = self.lines.last_mut()
            && last.role == LineRole::Assistant
            && last.streaming
        {
            last.text.push_str(text);
            return;
        }
        self.lines.push(ChatLine {
            role: LineRole::Assistant,
            text: text.to_string(),
            streaming: true,
        });
    }

    fn finish_assistant(&mut self) {
        if let Some(last) = self.lines.last_mut()
            && last.role == LineRole::Assistant
        {
            last.streaming = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_kernel::approval::ApprovalRequest;
    use jojo_kernel::{Permission, ToolOutput};
    use jojo_llm::ToolCall;
    use serde_json::json;

    fn call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: args.into(),
        }
    }

    fn sample_request(tool: &str) -> ApprovalRequest {
        ApprovalRequest {
            tool: tool.into(),
            target: "a.md".into(),
            permission: Permission::Write,
            args: json!({"path": "a.md"}),
        }
    }

    #[test]
    fn full_thought_recovers_missed_deltas_without_duplicating_text() {
        for partial in ["", "采样", "率", "采样率"] {
            let mut s = SessionState::new();
            s.begin_turn("什么是采样率？", true);
            if !partial.is_empty() {
                s.apply_agent_event(&AgentEvent::Token(partial.into()));
            }
            s.apply_agent_event(&AgentEvent::Thought {
                text: "采样率".into(),
                tool_calls: 0,
            });
            s.apply_agent_event(&AgentEvent::Finished {
                text: "采样率".into(),
            });
            assert_eq!(s.lines.len(), 2);
            assert_eq!(s.lines[1].text, "采样率");
            assert!(!s.lines[1].streaming && !s.is_busy());
        }
    }

    #[test]
    fn streaming_tokens_merge_and_finalize_on_thought() {
        let mut s = SessionState::new();
        s.begin_turn("你好", false);
        assert!(s.is_busy());
        assert_eq!(s.lines.len(), 1);
        assert_eq!(s.lines[0].role, LineRole::User);

        s.apply_agent_event(&AgentEvent::Token("世".into()));
        s.apply_agent_event(&AgentEvent::Token("界".into()));
        assert_eq!(s.lines.len(), 2);
        assert_eq!(s.lines[1].text, "世界");
        assert!(s.lines[1].streaming);

        s.apply_agent_event(&AgentEvent::Thought {
            text: "世界".into(),
            tool_calls: 0,
        });
        assert!(!s.lines[1].streaming);
        assert_eq!(s.status, SessionStatus::Idle);
    }

    #[test]
    fn tool_lifecycle_and_approval_updates_card_and_notice() {
        let mut s = SessionState::new().with_output_preview_limit(Some(10));
        s.apply_agent_event(&AgentEvent::ToolStart {
            call: call("c1", "write", r#"{"path": "a.md"}"#),
            permission: Permission::Write,
            needs_approval: true,
        });
        assert_eq!(s.status, SessionStatus::RunningTools);
        assert_eq!(s.tools.len(), 1);
        assert_eq!(s.tools[0].args_summary, r#"{"path":"a.md"}"#);
        assert!(s.tools[0].needs_approval);

        s.apply_agent_event(&AgentEvent::Approval {
            request: sample_request("write"),
            decision: Decision::ApproveSession,
            source: "user".into(),
        });
        assert!(!s.tools[0].needs_approval);
        assert!(s.notice.as_deref().unwrap().contains("本次会话放行"));

        s.apply_agent_event(&AgentEvent::ToolEnd {
            id: "c1".into(),
            name: "write".into(),
            output: ToolOutput::text("0123456789abcdef"),
            duration_ms: 42,
        });
        assert_eq!(s.tools[0].status, ToolStatus::Ok);
        assert_eq!(s.tools[0].output, "0123456789");
        assert_eq!(s.tools[0].duration_ms, Some(42));
    }

    #[test]
    fn denied_approval_marks_tool_card_denied() {
        let mut s = SessionState::new();
        s.apply_agent_event(&AgentEvent::ToolStart {
            call: call("c1", "write", "{}"),
            permission: Permission::Write,
            needs_approval: true,
        });
        s.apply_agent_event(&AgentEvent::Approval {
            request: sample_request("write"),
            decision: Decision::Deny,
            source: "user".into(),
        });
        assert_eq!(s.tools[0].status, ToolStatus::Denied);
        s.apply_agent_event(&AgentEvent::ToolEnd {
            id: "c1".into(),
            name: "write".into(),
            output: ToolOutput::denied("a.md"),
            duration_ms: 1,
        });
        // 保留 Denied 状态，不降级成普通 Error
        assert_eq!(s.tools[0].status, ToolStatus::Denied);
    }

    #[tokio::test]
    async fn approval_dialog_edit_validation_and_resolution() {
        let mut s = SessionState::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        s.push_approval(ApprovalPrompt {
            request: sample_request("write"),
            reply: tx,
        });

        let dialog = s.pending_approval.as_mut().unwrap();
        dialog.enter_edit();
        assert!(dialog.is_editing());
        dialog.edit_buffer = Some("{坏 json".into());
        assert!(!s.submit_approval_edit());
        assert!(s.pending_approval.is_some());
        assert!(s.pending_approval.as_ref().unwrap().edit_error.is_some());

        s.pending_approval.as_mut().unwrap().edit_buffer = Some(r#"{"path":"b.md"}"#.into());
        assert!(s.submit_approval_edit());
        assert!(s.pending_approval.is_none());
        match rx.await.unwrap() {
            Decision::Edit(v) => assert_eq!(v["path"], "b.md"),
            other => panic!("应返回 Edit，实际 {other:?}"),
        }
    }

    #[test]
    fn session_event_reconfigure_and_reset() {
        let mut s = SessionState::new().with_provider_model("mock", "m1");
        s.begin_turn("hi", false);
        s.apply_agent_event(&AgentEvent::Usage(Usage::new(10, 20)));
        assert_eq!(s.usage.total_tokens, 30);

        s.apply_session_event(SessionEvent::Reconfigured {
            provider: "magpie".into(),
            model: "m2".into(),
        });
        assert_eq!(s.provider_label, "magpie");
        assert_eq!(s.model_label, "m2");

        s.reset(Some("已重置".into()));
        assert_eq!(s.usage.total_tokens, 0);
        assert!(s.tools.is_empty());
        assert_eq!(s.lines.len(), 1);
        assert_eq!(s.lines[0].role, LineRole::System);
        assert_eq!(s.status, SessionStatus::Idle);
    }

    #[test]
    fn summarize_args_compacts_and_truncates() {
        assert_eq!(summarize_args(r#"{"a": 1}"#, 20), r#"{"a":1}"#);
        let long = "x".repeat(50);
        let out = summarize_args(&long, 10);
        assert!(out.ends_with('…'));
        assert_eq!(out.chars().count(), 11);
    }
}
