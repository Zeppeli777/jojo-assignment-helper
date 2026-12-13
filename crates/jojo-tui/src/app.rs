//! TUI 应用状态与事件归约（纯逻辑，可脱离终端测试）。
//!
//! 渲染（`ui` 模块）只读这份状态；终端按键经 [`App::handle_key`] 转成
//! [`OutboundMsg`]（提交/取消）或直接改状态（输入框、滚动、审批决定）。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jojo_kernel::approval::{ApprovalRequest, Decision};
use jojo_kernel::react::AgentEvent;
use jojo_llm::Usage;

/// 会话里的一行消息。
#[derive(Debug, Clone)]
pub struct ChatLine {
    pub role: Role,
    pub text: String,
    /// 是否仍在流式追加（assistant 行）。
    pub streaming: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    /// 系统提示（错误/取消等）。
    System,
}

/// 工具调用卡片状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Ok,
    Error,
    Denied,
}

/// 工具调用卡片（一个调用一张）。
#[derive(Debug, Clone)]
pub struct ToolCard {
    pub id: String,
    pub name: String,
    pub args_summary: String,
    pub status: ToolStatus,
    pub output: String,
    pub duration_ms: Option<u64>,
    pub needs_approval: bool,
}

/// 待审批弹窗状态。
#[derive(Debug)]
pub struct PendingApproval {
    pub request: ApprovalRequest,
    pub tx: tokio::sync::oneshot::Sender<Decision>,
    /// edit 模式下的参数编辑缓冲。
    pub edit_buffer: Option<String>,
    /// edit 模式下的解析错误提示。
    pub edit_error: Option<String>,
}

/// 应用整体状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppStatus {
    Idle,
    /// 等待 LLM 首包/流式中。
    Thinking,
    /// 工具执行中。
    RunningTools,
}

/// UI → agent 侧的消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboundMsg {
    /// 提交一轮用户输入。
    Submit(String),
    /// 取消当前 agent 任务。
    Cancel,
    /// 重置多轮对话历史。
    Reset,
}

/// TUI 应用状态。
pub struct App {
    pub lines: Vec<ChatLine>,
    pub tools: Vec<ToolCard>,
    pub input: String,
    /// 输入光标（字符索引）。
    pub cursor: usize,
    /// 会话区滚动偏移（行）。
    pub scroll: u16,
    pub pending_approval: Option<PendingApproval>,
    pub status: AppStatus,
    pub usage: Usage,
    pub should_quit: bool,
    /// 状态变化标记（渲染节流：只有脏了才重绘）。
    pub dirty: bool,
    ///  transient 提示（如「已取消」）。
    pub notice: Option<String>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self {
            lines: Vec::new(),
            tools: Vec::new(),
            input: String::new(),
            cursor: 0,
            scroll: 0,
            pending_approval: None,
            status: AppStatus::Idle,
            usage: Usage::default(),
            should_quit: false,
            dirty: true,
            notice: None,
        }
    }

    /// 归约一个 agent 事件（广播总线 → UI）。
    pub fn apply(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::Token(t) => {
                self.append_assistant(t);
                self.dirty = true;
            }
            AgentEvent::Thought { tool_calls, .. } => {
                self.finish_assistant();
                if *tool_calls > 0 {
                    self.status = AppStatus::RunningTools;
                } else {
                    self.status = AppStatus::Idle;
                }
                self.dirty = true;
            }
            AgentEvent::ToolStart {
                call,
                permission,
                needs_approval,
            } => {
                self.finish_assistant();
                self.status = AppStatus::RunningTools;
                self.tools.push(ToolCard {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    args_summary: summarize(&call.arguments),
                    status: ToolStatus::Running,
                    output: String::new(),
                    duration_ms: None,
                    needs_approval: *needs_approval,
                });
                let _ = permission;
                self.dirty = true;
            }
            AgentEvent::ToolEnd {
                id,
                output,
                duration_ms,
                ..
            } => {
                if let Some(card) = self.tools.iter_mut().find(|c| c.id == *id) {
                    card.status = if output.is_error {
                        ToolStatus::Error
                    } else {
                        ToolStatus::Ok
                    };
                    card.output = output.content.clone();
                    card.duration_ms = Some(*duration_ms);
                }
                self.dirty = true;
            }
            AgentEvent::Approval {
                request, decision, ..
            } => {
                // 卡片上标注审批结果（弹窗此时已关闭）
                if let Some(card) = self.tools.iter_mut().find(|c| c.name == request.tool)
                    && decision.is_approved()
                {
                    card.needs_approval = false;
                }
                self.dirty = true;
            }
            AgentEvent::Usage(u) => {
                self.usage.accumulate(u);
                self.dirty = true;
            }
            AgentEvent::Finished { .. } => {
                self.finish_assistant();
                self.status = AppStatus::Idle;
                self.dirty = true;
            }
            AgentEvent::Failed { error } => {
                self.finish_assistant();
                self.push_system(format!("出错了：{error}"));
                self.status = AppStatus::Idle;
                self.dirty = true;
            }
            AgentEvent::State { .. } => {
                self.dirty = true;
            }
        }
    }

    /// 终端按键 → 状态变更 / 出站消息。
    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        outbound: &tokio::sync::mpsc::UnboundedSender<OutboundMsg>,
    ) {
        // 审批弹窗优先捕获按键
        if self.pending_approval.is_some() {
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
                if self.status != AppStatus::Idle {
                    let _ = outbound.send(OutboundMsg::Cancel);
                }
            }
            KeyCode::Enter => {
                if !self.input.trim().is_empty() {
                    let text = std::mem::take(&mut self.input);
                    self.cursor = 0;
                    if text.trim() == "/reset" {
                        self.lines.clear();
                        self.tools.clear();
                        self.usage = Usage::default();
                        self.push_system("会话历史已重置。".to_string());
                        let _ = outbound.send(OutboundMsg::Reset);
                    } else {
                        self.push_user(&text);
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
            .pending_approval
            .as_ref()
            .is_some_and(|p| p.edit_buffer.is_some());
        if editing {
            self.handle_edit_key(key, outbound);
            return;
        }
        let decision = match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => Some(Decision::Approve),
            KeyCode::Char('a') | KeyCode::Char('A') => Some(Decision::ApproveSession),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Some(Decision::Deny),
            KeyCode::Char('e') | KeyCode::Char('E') => {
                // 进入 edit 模式：缓冲预填原参数（美化 JSON）
                if let Some(pending) = self.pending_approval.as_mut() {
                    let pretty = serde_json::to_string_pretty(&pending.request.args)
                        .unwrap_or_else(|_| pending.request.args.to_string());
                    pending.edit_buffer = Some(pretty);
                    pending.edit_error = None;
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
                // 提交编辑：解析 JSON → Edit 决定
                let buffer = self
                    .pending_approval
                    .as_ref()
                    .and_then(|p| p.edit_buffer.clone())
                    .unwrap_or_default();
                match serde_json::from_str::<serde_json::Value>(&buffer) {
                    Ok(value) => self.resolve_approval(Decision::Edit(value)),
                    Err(e) => {
                        if let Some(pending) = self.pending_approval.as_mut() {
                            pending.edit_error = Some(format!("JSON 解析失败：{e}"));
                        }
                        self.dirty = true;
                    }
                }
            }
            KeyCode::Esc => {
                // 退出 edit 模式回到 y/n
                if let Some(pending) = self.pending_approval.as_mut() {
                    pending.edit_buffer = None;
                    pending.edit_error = None;
                }
                self.dirty = true;
            }
            KeyCode::Backspace => {
                if let Some(pending) = self.pending_approval.as_mut()
                    && let Some(buf) = pending.edit_buffer.as_mut()
                {
                    buf.pop();
                }
                self.dirty = true;
            }
            KeyCode::Char(c) => {
                if let Some(pending) = self.pending_approval.as_mut()
                    && let Some(buf) = pending.edit_buffer.as_mut()
                {
                    buf.push(c);
                }
                self.dirty = true;
            }
            _ => {}
        }
        let _ = outbound;
    }

    /// 把审批决定通过 oneshot 送回 agent 侧，关闭弹窗。
    pub fn resolve_approval(&mut self, decision: Decision) {
        if let Some(pending) = self.pending_approval.take() {
            let _ = pending.tx.send(decision);
            self.dirty = true;
        }
    }

    /// 接收一个新的审批请求（来自 TuiApprover）。
    pub fn push_approval(&mut self, pending: PendingApproval) {
        self.pending_approval = Some(pending);
        self.dirty = true;
    }

    fn append_assistant(&mut self, text: &str) {
        if let Some(last) = self.lines.last_mut()
            && last.role == Role::Assistant
            && last.streaming
        {
            last.text.push_str(text);
            return;
        }
        self.lines.push(ChatLine {
            role: Role::Assistant,
            text: text.to_string(),
            streaming: true,
        });
    }

    fn finish_assistant(&mut self) {
        if let Some(last) = self.lines.last_mut()
            && last.role == Role::Assistant
        {
            last.streaming = false;
        }
    }

    fn push_user(&mut self, text: &str) {
        self.lines.push(ChatLine {
            role: Role::User,
            text: text.to_string(),
            streaming: false,
        });
        self.dirty = true;
    }

    /// 追加一条系统提示行（公开：终端错误等由主循环调用）。
    pub fn push_system_line(&mut self, text: String) {
        self.lines.push(ChatLine {
            role: Role::System,
            text,
            streaming: false,
        });
        self.dirty = true;
    }

    /// 取消挂起的审批：显式回绝（Deny）并关闭弹窗。
    pub fn cancel_pending_approval(&mut self) {
        if let Some(pending) = self.pending_approval.take() {
            let _ = pending.tx.send(Decision::Deny);
            self.dirty = true;
        }
    }

    fn push_system(&mut self, text: String) {
        self.lines.push(ChatLine {
            role: Role::System,
            text,
            streaming: false,
        });
        self.dirty = true;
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

/// 参数 JSON 的卡片摘要（单行、截断）。
pub fn summarize(args: &str) -> String {
    let compact: String = args
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(120)
        .collect();
    if args.chars().count() > 120 {
        format!("{compact}…")
    } else {
        compact
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(app.lines.len(), 1);
        assert_eq!(app.lines[0].text, "你好");
        assert!(app.lines[0].streaming);
        // Thought 结束后定稿
        app.apply(&AgentEvent::Thought {
            text: "你好".into(),
            tool_calls: 0,
        });
        assert!(!app.lines[0].streaming);
        assert_eq!(app.status, AppStatus::Idle);
    }

    #[test]
    fn tool_lifecycle_creates_and_updates_card() {
        let mut app = App::new();
        app.apply(&AgentEvent::ToolStart {
            call: tool_call("c1", "read", r#"{"path":"a.txt"}"#),
            permission: jojo_kernel::Permission::ReadOnly,
            needs_approval: false,
        });
        assert_eq!(app.tools.len(), 1);
        assert_eq!(app.tools[0].status, ToolStatus::Running);
        assert_eq!(app.status, AppStatus::RunningTools);

        app.apply(&AgentEvent::ToolEnd {
            id: "c1".into(),
            name: "read".into(),
            output: jojo_kernel::ToolOutput::text("文件内容"),
            duration_ms: 12,
        });
        assert_eq!(app.tools[0].status, ToolStatus::Ok);
        assert_eq!(app.tools[0].output, "文件内容");
        assert_eq!(app.tools[0].duration_ms, Some(12));
    }

    #[test]
    fn failed_event_shows_system_line() {
        let mut app = App::new();
        app.apply(&AgentEvent::Failed {
            error: "超过最大步数".into(),
        });
        assert!(
            app.lines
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
            app.lines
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
        app.status = AppStatus::RunningTools;
        app.handle_key(key(KeyCode::Esc), &tx);
        assert_eq!(rx.try_recv().unwrap(), OutboundMsg::Cancel);
        // 空闲时 Esc 不发消息
        app.status = AppStatus::Idle;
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
        app.push_approval(PendingApproval {
            request,
            tx,
            edit_buffer: None,
            edit_error: None,
        });
        let (out_tx, _out_rx) = outbound();
        // 按 y 批准
        app.handle_key(key(KeyCode::Char('y')), &out_tx);
        assert!(app.pending_approval.is_none());
        assert_eq!(rx.await.unwrap(), Decision::Approve);
    }

    #[tokio::test]
    async fn approval_flow_deny() {
        let mut app = App::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.push_approval(PendingApproval {
            request: ApprovalRequest {
                tool: "shell".into(),
                target: "rm -rf build".into(),
                permission: jojo_kernel::Permission::Exec,
                args: json!({"command": "rm -rf build"}),
            },
            tx,
            edit_buffer: None,
            edit_error: None,
        });
        let (out_tx, _out_rx) = outbound();
        app.handle_key(key(KeyCode::Char('n')), &out_tx);
        assert_eq!(rx.await.unwrap(), Decision::Deny);
    }

    #[tokio::test]
    async fn approval_flow_edit() {
        let mut app = App::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.push_approval(PendingApproval {
            request: ApprovalRequest {
                tool: "write".into(),
                target: "a.md".into(),
                permission: jojo_kernel::Permission::Write,
                args: json!({"path": "a.md"}),
            },
            tx,
            edit_buffer: None,
            edit_error: None,
        });
        let (out_tx, _out_rx) = outbound();
        // e 进入编辑（缓冲预填原参数）
        app.handle_key(key(KeyCode::Char('e')), &out_tx);
        assert!(app.pending_approval.as_ref().unwrap().edit_buffer.is_some());
        // 清空重输（Backspace 若干次）后输入新 JSON
        {
            let pending = app.pending_approval.as_mut().unwrap();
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
        app.push_approval(PendingApproval {
            request: ApprovalRequest {
                tool: "write".into(),
                target: "a.md".into(),
                permission: jojo_kernel::Permission::Write,
                args: json!({"path": "a.md"}),
            },
            tx,
            edit_buffer: None,
            edit_error: None,
        });
        let (out_tx, _out_rx) = outbound();
        app.handle_key(key(KeyCode::Char('e')), &out_tx);
        {
            let pending = app.pending_approval.as_mut().unwrap();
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
        assert!(app.pending_approval.is_some());
        assert!(app.pending_approval.as_ref().unwrap().edit_error.is_some());
    }

    #[test]
    fn keys_are_captured_by_dialog() {
        let mut app = App::new();
        let (tx, _rx) = tokio::sync::oneshot::channel();
        app.push_approval(PendingApproval {
            request: ApprovalRequest {
                tool: "write".into(),
                target: "a.md".into(),
                permission: jojo_kernel::Permission::Write,
                args: json!({}),
            },
            tx,
            edit_buffer: None,
            edit_error: None,
        });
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
