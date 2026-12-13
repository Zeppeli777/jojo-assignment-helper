//! TUI 应用状态与事件归约（纯逻辑，可脱离终端测试）。
//!
//! 会话消息流、工具卡片、审批弹窗与前后端命令协议统一下沉到 `jojo-app::session`，
//! 本模块仅叠加终端输入缓冲、光标、滚动偏移与快捷键映射。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jojo_kernel::approval::Decision;
use jojo_kernel::react::AgentEvent;

pub use jojo_app::{
    ApprovalDialog as PendingApproval, ChatLine, LineRole as Role, SessionCommand as OutboundMsg,
    SessionState, SessionStatus as AppStatus, ToolCard, ToolStatus,
};

/// TUI 应用状态。
pub struct App {
    /// 与 GUI 共享的统一会话状态机（消息流 / 工具卡片 / 审批弹窗 / 用量 / 状态）。
    pub session: SessionState,
    pub input: String,
    /// 输入光标（字符索引）。
    pub cursor: usize,
    /// 会话区滚动偏移（行）。
    pub scroll: u16,
    pub should_quit: bool,
    /// 状态变化标记（渲染节流：只有脏了才重绘）。
    pub dirty: bool,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self {
            session: SessionState::new().with_args_summary_limit(120),
            input: String::new(),
            cursor: 0,
            scroll: 0,
            should_quit: false,
            dirty: true,
        }
    }

    /// 归约一个 agent 事件（广播总线 → 统一会话状态机）。
    pub fn apply(&mut self, event: &AgentEvent) {
        self.session.apply_agent_event(event);
        self.dirty = true;
    }

    /// 终端按键 → 状态变更 / 出站消息。
    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        outbound: &tokio::sync::mpsc::UnboundedSender<OutboundMsg>,
    ) {
        // 审批弹窗优先捕获按键
        if self.session.pending_approval.is_some() {
            self.handle_approval_key(key, outbound);
            return;
        }
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.should_quit = true;
            }
            KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.should_quit = true;
            }
            KeyCode::Esc => {
                // 取消进行中的 agent 任务；空闲时忽略
                if self.session.is_busy() {
                    let _ = outbound.send(OutboundMsg::Cancel);
                }
            }
            KeyCode::Enter => {
                if !self.input.trim().is_empty() {
                    let text = std::mem::take(&mut self.input);
                    self.cursor = 0;
                    if text.trim() == "/reset" {
                        self.session.reset(Some("会话历史已重置。".to_string()));
                        self.dirty = true;
                        let _ = outbound.send(OutboundMsg::Reset);
                    } else {
                        self.session.push_user(&text);
                        self.dirty = true;
                        let _ = outbound.send(OutboundMsg::Submit(text));
                    }
                }
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let idx = self.char_index_before_cursor();
                    self.input.remove(idx);
                    self.cursor -= 1;
                    self.dirty = true;
                }
            }
            KeyCode::Delete => {
                let chars: Vec<char> = self.input.chars().collect();
                if self.cursor < chars.len() {
                    let idx = self.char_index_at_cursor();
                    self.input.remove(idx);
                    self.dirty = true;
                }
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                self.dirty = true;
            }
            KeyCode::Right => {
                if self.cursor < self.input.chars().count() {
                    self.cursor += 1;
                    self.dirty = true;
                }
            }
            KeyCode::Home => {
                self.cursor = 0;
                self.dirty = true;
            }
            KeyCode::End => {
                self.cursor = self.input.chars().count();
                self.dirty = true;
            }
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_add(5);
                self.dirty = true;
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_sub(5);
                self.dirty = true;
            }
            KeyCode::Char(c) => {
                let idx = self.char_index_at_cursor();
                self.input.insert(idx, c);
                self.cursor += 1;
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// 粘贴文本（crossterm bracketed paste）。
    pub fn paste(&mut self, text: &str) {
        let idx = self.char_index_at_cursor();
        self.input.insert_str(idx, text);
        self.cursor += text.chars().count();
        self.dirty = true;
    }

    fn handle_approval_key(
        &mut self,
        key: KeyEvent,
        outbound: &tokio::sync::mpsc::UnboundedSender<OutboundMsg>,
    ) {
        let editing = self
            .session
            .pending_approval
            .as_ref()
            .is_some_and(PendingApproval::is_editing);
        if editing {
            self.handle_edit_key(key, outbound);
            return;
        }
        let decision = match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => Some(Decision::Approve),
            KeyCode::Char('a') | KeyCode::Char('A') => Some(Decision::ApproveSession),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Some(Decision::Deny),
            KeyCode::Char('e') | KeyCode::Char('E') => {
                if let Some(pending) = self.session.pending_approval.as_mut() {
                    pending.enter_edit();
                    self.dirty = true;
                }
                None
            }
            _ => None,
        };
        if let Some(decision) = decision {
            self.resolve_approval(decision);
        }
    }

    fn handle_edit_key(
        &mut self,
        key: KeyEvent,
        outbound: &tokio::sync::mpsc::UnboundedSender<OutboundMsg>,
    ) {
        match key.code {
            KeyCode::Enter => {
                self.session.submit_approval_edit();
                self.dirty = true;
            }
            KeyCode::Esc => {
                if let Some(pending) = self.session.pending_approval.as_mut() {
                    pending.exit_edit();
                }
                self.dirty = true;
            }
            KeyCode::Backspace => {
                if let Some(pending) = self.session.pending_approval.as_mut() {
                    pending.pop_edit_char();
                }
                self.dirty = true;
            }
            KeyCode::Char(c) => {
                if let Some(pending) = self.session.pending_approval.as_mut() {
                    pending.push_edit_char(c);
                }
                self.dirty = true;
            }
            _ => {}
        }
        let _ = outbound;
    }

    /// 把审批决定通过 oneshot 送回 agent 侧，关闭弹窗。
    pub fn resolve_approval(&mut self, decision: Decision) {
        if self.session.resolve_approval(decision) {
            self.dirty = true;
        }
    }

    /// 接收一个新的审批请求（来自 TuiApprover）。
    pub fn push_approval(&mut self, pending: PendingApproval) {
        self.session.push_approval_dialog(pending);
        self.dirty = true;
    }

    /// 追加一条系统提示行（公开：终端错误等由主循环调用）。
    pub fn push_system_line(&mut self, text: String) {
        self.session.push_system(text);
        self.dirty = true;
    }

    /// 取消挂起的审批：显式回绝（Deny）并关闭弹窗。
    pub fn cancel_pending_approval(&mut self) {
        if self.session.cancel_pending_approval() {
            self.dirty = true;
        }
    }

    fn char_index_before_cursor(&self) -> usize {
        self.input
            .char_indices()
            .nth(self.cursor.saturating_sub(1))
            .map(|(i, _)| i)
            .unwrap_or(self.input.len())
    }

    fn char_index_at_cursor(&self) -> usize {
        self.input
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.input.len())
    }
}

/// 参数 JSON 的卡片摘要（单行、截断；委托给 `jojo_app::summarize_args`）。
pub fn summarize(args: &str) -> String {
    jojo_app::summarize_args(args, 120)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_kernel::approval::ApprovalRequest;
    use jojo_kernel::react::AgentEvent;
    use jojo_llm::ToolCall;
    use serde_json::json;

    fn outbound() -> (
        tokio::sync::mpsc::UnboundedSender<OutboundMsg>,
        tokio::sync::mpsc::UnboundedReceiver<OutboundMsg>,
    ) {
        tokio::sync::mpsc::unbounded_channel()
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn tool_call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: args.into(),
        }
    }

    #[test]
    fn tokens_accumulate_into_one_streaming_line() {
        let mut app = App::new();
        app.apply(&AgentEvent::Token("你".into()));
        app.apply(&AgentEvent::Token("好".into()));
        assert_eq!(app.session.lines.len(), 1);
        assert_eq!(app.session.lines[0].text, "你好");
        assert!(app.session.lines[0].streaming);
        // Thought 结束后定稿
        app.apply(&AgentEvent::Thought {
            text: "你好".into(),
            tool_calls: 0,
        });
        assert!(!app.session.lines[0].streaming);
        assert_eq!(app.session.status, AppStatus::Idle);
    }

    #[test]
    fn tool_lifecycle_creates_and_updates_card() {
        let mut app = App::new();
        app.apply(&AgentEvent::ToolStart {
            call: tool_call("c1", "read", r#"{"path":"a.txt"}"#),
            permission: jojo_kernel::Permission::ReadOnly,
            needs_approval: false,
        });
        assert_eq!(app.session.tools.len(), 1);
        assert_eq!(app.session.tools[0].status, ToolStatus::Running);
        assert_eq!(app.session.status, AppStatus::RunningTools);

        app.apply(&AgentEvent::ToolEnd {
            id: "c1".into(),
            name: "read".into(),
            output: jojo_kernel::ToolOutput::text("文件内容"),
            duration_ms: 12,
        });
        assert_eq!(app.session.tools[0].status, ToolStatus::Ok);
        assert_eq!(app.session.tools[0].output, "文件内容");
        assert_eq!(app.session.tools[0].duration_ms, Some(12));
    }

    #[test]
    fn failed_event_shows_system_line() {
        let mut app = App::new();
        app.apply(&AgentEvent::Failed {
            error: "超过最大步数".into(),
        });
        assert!(
            app.session
                .lines
                .iter()
                .any(|l| l.role == Role::System && l.text.contains("超过最大步数"))
        );
    }

    #[test]
    fn typing_and_submit() {
        let mut app = App::new();
        let (tx, mut rx) = outbound();
        for c in "hello".chars() {
            app.handle_key(key(KeyCode::Char(c)), &tx);
        }
        assert_eq!(app.input, "hello");
        app.handle_key(key(KeyCode::Backspace), &tx);
        assert_eq!(app.input, "hell");
        app.handle_key(key(KeyCode::Enter), &tx);
        assert_eq!(rx.try_recv().unwrap(), OutboundMsg::Submit("hell".into()));
        assert!(
            app.session
                .lines
                .iter()
                .any(|l| l.role == Role::User && l.text == "hell")
        );
    }

    #[test]
    fn chinese_input_and_backspace() {
        let mut app = App::new();
        let (tx, _rx) = outbound();
        for c in "你好".chars() {
            app.handle_key(key(KeyCode::Char(c)), &tx);
        }
        assert_eq!(app.input, "你好");
        app.handle_key(key(KeyCode::Backspace), &tx);
        assert_eq!(app.input, "你");
    }

    #[test]
    fn ctrl_c_quits() {
        let mut app = App::new();
        let (tx, _rx) = outbound();
        app.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &tx,
        );
        assert!(app.should_quit);
    }

    #[test]
    fn esc_cancels_running_task() {
        let mut app = App::new();
        let (tx, mut rx) = outbound();
        app.session.status = AppStatus::RunningTools;
        app.handle_key(key(KeyCode::Esc), &tx);
        assert_eq!(rx.try_recv().unwrap(), OutboundMsg::Cancel);
        // 空闲时 Esc 不发消息
        app.session.status = AppStatus::Idle;
        app.handle_key(key(KeyCode::Esc), &tx);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn approval_flow_approve() {
        let mut app = App::new();
        // 模拟 TuiApprover 收到请求
        let (tx, rx) = tokio::sync::oneshot::channel();
        let request = ApprovalRequest {
            tool: "write".into(),
            target: "a.md".into(),
            permission: jojo_kernel::Permission::Write,
            args: json!({"path": "a.md"}),
        };
        app.push_approval(PendingApproval::new(request, tx));
        let (out_tx, _out_rx) = outbound();
        // 按 y 批准
        app.handle_key(key(KeyCode::Char('y')), &out_tx);
        assert!(app.session.pending_approval.is_none());
        assert_eq!(rx.await.unwrap(), Decision::Approve);
    }

    #[tokio::test]
    async fn approval_flow_deny() {
        let mut app = App::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.push_approval(PendingApproval::new(
            ApprovalRequest {
                tool: "shell".into(),
                target: "rm -rf build".into(),
                permission: jojo_kernel::Permission::Exec,
                args: json!({"command": "rm -rf build"}),
            },
            tx,
        ));
        let (out_tx, _out_rx) = outbound();
        app.handle_key(key(KeyCode::Char('n')), &out_tx);
        assert_eq!(rx.await.unwrap(), Decision::Deny);
    }

    #[tokio::test]
    async fn approval_flow_edit() {
        let mut app = App::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.push_approval(PendingApproval::new(
            ApprovalRequest {
                tool: "write".into(),
                target: "a.md".into(),
                permission: jojo_kernel::Permission::Write,
                args: json!({"path": "a.md"}),
            },
            tx,
        ));
        let (out_tx, _out_rx) = outbound();
        // e 进入编辑（缓冲预填原参数）
        app.handle_key(key(KeyCode::Char('e')), &out_tx);
        assert!(
            app.session
                .pending_approval
                .as_ref()
                .unwrap()
                .edit_buffer
                .is_some()
        );
        // 清空重输（Backspace 若干次）后输入新 JSON
        {
            let pending = app.session.pending_approval.as_mut().unwrap();
            let len = pending.edit_buffer.as_ref().unwrap().chars().count();
            for _ in 0..len {
                app.handle_key(key(KeyCode::Backspace), &out_tx);
            }
        }
        for c in r#"{"path":"b.md"}"#.chars() {
            app.handle_key(key(KeyCode::Char(c)), &out_tx);
        }
        app.handle_key(key(KeyCode::Enter), &out_tx);
        match rx.await.unwrap() {
            Decision::Edit(v) => assert_eq!(v["path"], "b.md"),
            other => panic!("应得到 Edit，实际 {other:?}"),
        }
    }

    #[tokio::test]
    async fn approval_flow_edit_invalid_json_stays_open() {
        let mut app = App::new();
        let (tx, _rx) = tokio::sync::oneshot::channel();
        app.push_approval(PendingApproval::new(
            ApprovalRequest {
                tool: "write".into(),
                target: "a.md".into(),
                permission: jojo_kernel::Permission::Write,
                args: json!({"path": "a.md"}),
            },
            tx,
        ));
        let (out_tx, _out_rx) = outbound();
        app.handle_key(key(KeyCode::Char('e')), &out_tx);
        {
            let pending = app.session.pending_approval.as_mut().unwrap();
            let len = pending.edit_buffer.as_ref().unwrap().chars().count();
            for _ in 0..len {
                app.handle_key(key(KeyCode::Backspace), &out_tx);
            }
        }
        for c in "{坏".chars() {
            app.handle_key(key(KeyCode::Char(c)), &out_tx);
        }
        app.handle_key(key(KeyCode::Enter), &out_tx);
        // 解析失败：弹窗不关，显示错误
        assert!(app.session.pending_approval.is_some());
        assert!(
            app.session
                .pending_approval
                .as_ref()
                .unwrap()
                .edit_error
                .is_some()
        );
    }

    #[test]
    fn keys_are_captured_by_dialog() {
        let mut app = App::new();
        let (tx, _rx) = tokio::sync::oneshot::channel();
        app.push_approval(PendingApproval::new(
            ApprovalRequest {
                tool: "write".into(),
                target: "a.md".into(),
                permission: jojo_kernel::Permission::Write,
                args: json!({}),
            },
            tx,
        ));
        let (out_tx, _out_rx) = outbound();
        // 弹窗打开时输入框不应收到字符
        app.handle_key(key(KeyCode::Char('x')), &out_tx);
        assert_eq!(app.input, "");
    }

    #[test]
    fn summarize_truncates_long_args() {
        let long = format!("{{\"path\":\"{}\"}}", "x".repeat(200));
        let s = summarize(&long);
        assert!(s.ends_with('…'));
        assert!(s.chars().count() <= 121);
    }
}
