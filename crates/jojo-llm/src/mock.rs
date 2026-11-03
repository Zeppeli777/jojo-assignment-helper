//! [`MockProvider`]：脚本化确定性假 LLM（PLAN.md M0-2 / M1）。
//!
//! 两个用途：
//! - 无 API key 时的默认后端：`jojo chat --provider mock` 离线可演示；
//! - 全部单测的假 LLM：输出完全由输入决定，可做确定性断言。
//!
//! 脚本模式：
//! - [`MockProvider::with_replies`]：纯文本回复队列，耗尽后重复最后一条；
//! - [`MockProvider::with_script`]：[`MockReply`] 队列，可带工具调用
//!   （ReAct runner 的测试假 LLM）；
//! - [`MockProvider::new`]：echo 模式——复述最后一条 user 消息（空队列兜底）。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;

use crate::provider::{ChatStream, Provider};
use crate::{ChatRequest, ChatResponse, LlmError, Role, StreamEvent, ToolCall, Usage};

/// 从文本长度估算 token 数的确定性公式（mock 专用，仅保证可复现）。
fn estimate_tokens(text: &str) -> u32 {
    (text.chars().count() as u32).div_ceil(4)
}

/// 从请求的 messages 估算 prompt token（确定性）。
fn estimate_prompt_tokens(req: &ChatRequest) -> u32 {
    req.messages
        .iter()
        .map(|m| estimate_tokens(&m.content))
        .sum()
}

/// echo 模式：复述最后一条 user 消息。
fn echo_reply(req: &ChatRequest) -> String {
    req.messages
        .iter()
        .rev()
        .find(|m| m.role == Role::User)
        .map(|m| format!("[mock] {}", m.content))
        .unwrap_or_else(|| "[mock] （没有收到 user 消息）".to_string())
}

/// 一条脚本回复：纯文本，或文本 + 工具调用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockReply {
    Text(String),
    /// `text` 可为空串（纯工具调用轮）。
    Calls {
        text: String,
        calls: Vec<ToolCall>,
    },
}

impl Default for MockReply {
    /// 空文本（echo 兜底 / 未初始化脚本）。
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<String> for MockReply {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for MockReply {
    fn from(text: &str) -> Self {
        Self::Text(text.to_string())
    }
}

impl MockReply {
    fn text(&self) -> &str {
        match self {
            Self::Text(t) => t,
            Self::Calls { text, .. } => text,
        }
    }

    fn calls(&self) -> &[ToolCall] {
        match self {
            Self::Text(_) => &[],
            Self::Calls { calls, .. } => calls,
        }
    }
}

#[derive(Debug, Default)]
struct ScriptState {
    /// 剩余预置回复。
    queue: VecDeque<MockReply>,
    /// 最近一次弹出的回复（队列耗尽后重复它）。
    last: MockReply,
}

/// 确定性假 LLM。输出只取决于输入与脚本，不引入任何随机源。
pub struct MockProvider {
    name: String,
    script: Mutex<ScriptState>,
    /// 流式输出时每个分片之间的延迟（None = 不延迟，测试飞快）。
    chunk_delay: Option<Duration>,
    /// 流式输出的分片大小（字符数）。
    chunk_size: usize,
}

impl std::fmt::Debug for MockProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockProvider")
            .field("name", &self.name)
            .field("chunk_size", &self.chunk_size)
            .field("chunk_delay", &self.chunk_delay)
            .finish_non_exhaustive()
    }
}

impl MockProvider {
    /// echo 模式（等价于 `with_replies(Vec::new())`）。
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            script: Mutex::new(ScriptState::default()),
            chunk_delay: None,
            chunk_size: 8,
        }
    }

    /// 脚本模式：按顺序返回预置文本回复；耗尽后重复最后一条。
    /// 传空列表等价于 echo 模式。
    pub fn with_replies(name: impl Into<String>, replies: Vec<String>) -> Self {
        Self::with_script(name, replies.into_iter().map(MockReply::Text).collect())
    }

    /// 脚本模式（可带工具调用）。
    pub fn with_script(name: impl Into<String>, script: Vec<MockReply>) -> Self {
        let last = script.last().cloned().unwrap_or_default();
        let state = ScriptState {
            queue: script.into(),
            last,
        };
        Self {
            name: name.into(),
            script: Mutex::new(state),
            chunk_delay: None,
            chunk_size: 8,
        }
    }

    /// 流式分片之间的延迟（CLI 里设为几十毫秒即有打字机效果）。
    pub fn chunk_delay(mut self, delay: Duration) -> Self {
        self.chunk_delay = Some(delay);
        self
    }

    /// 流式分片大小（字符数，默认 8）。
    pub fn chunk_size(mut self, size: usize) -> Self {
        self.chunk_size = size.max(1);
        self
    }

    /// 取出本次请求的完整回复（推进脚本状态）。
    fn next_reply(&self, req: &ChatRequest) -> MockReply {
        let mut state = self.script.lock().expect("MockProvider script 锁中毒");
        if let Some(reply) = state.queue.pop_front() {
            state.last = reply.clone();
            return reply;
        }
        if state.last != MockReply::Text(String::new()) {
            return state.last.clone();
        }
        MockReply::Text(echo_reply(req))
    }

    /// 按 `chunk_size` 把文本切成字符分片。
    fn chunks(&self, text: &str) -> Vec<String> {
        text.chars()
            .collect::<Vec<_>>()
            .chunks(self.chunk_size)
            .map(|c| c.iter().collect())
            .collect()
    }

    fn usage_for(&self, req: &ChatRequest, reply: &MockReply) -> Usage {
        Usage::new(estimate_prompt_tokens(req), estimate_tokens(reply.text()))
    }
}

#[async_trait]
impl Provider for MockProvider {
    fn name(&self) -> &str {
        &self.name
    }

    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        let reply = self.next_reply(req);
        let usage = self.usage_for(req, &reply);
        Ok(ChatResponse {
            content: reply.text().to_string(),
            tool_calls: reply.calls().to_vec(),
            finish_reason: Some("stop".into()),
            usage: Some(usage),
        })
    }

    async fn stream(&self, req: &ChatRequest) -> Result<ChatStream, LlmError> {
        let reply = self.next_reply(req);
        let usage = self.usage_for(req, &reply);
        let mut events: Vec<StreamEvent> = self
            .chunks(reply.text())
            .into_iter()
            .map(StreamEvent::Delta)
            .collect();
        events.extend(reply.calls().iter().cloned().map(StreamEvent::ToolCall));
        events.push(StreamEvent::Usage(usage));
        events.push(StreamEvent::Done {
            finish_reason: Some("stop".into()),
        });

        let delay = self.chunk_delay;
        let stream = futures::stream::iter(events).then(move |event| {
            let delay = delay;
            async move {
                if let Some(d) = delay {
                    tokio::time::sleep(d).await;
                }
                Ok(event)
            }
        });
        Ok(Box::pin(stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChatRequest, Message, Provider, StreamEvent};
    use futures::StreamExt;

    fn user_req(text: &str) -> ChatRequest {
        ChatRequest::new("mock-model", vec![Message::user(text)])
    }

    async fn collect(
        mut stream: ChatStream,
    ) -> (String, Vec<ToolCall>, Option<Usage>, Option<String>) {
        let mut text = String::new();
        let mut calls = Vec::new();
        let mut usage = None;
        let mut finish = None;
        while let Some(ev) = stream.next().await {
            match ev.unwrap() {
                StreamEvent::Delta(t) => text.push_str(&t),
                StreamEvent::ToolCall(c) => calls.push(c),
                StreamEvent::Usage(u) => usage = Some(u),
                StreamEvent::Done { finish_reason } => finish = finish_reason,
            }
        }
        (text, calls, usage, finish)
    }

    #[tokio::test]
    async fn script_mode_returns_in_order_then_repeats_last() {
        let p = MockProvider::with_replies("mock", vec!["第一".into(), "第二".into()]);
        assert_eq!(p.complete(&user_req("a")).await.unwrap().content, "第一");
        assert_eq!(p.complete(&user_req("b")).await.unwrap().content, "第二");
        // 队列耗尽 → 重复最后一条
        assert_eq!(p.complete(&user_req("c")).await.unwrap().content, "第二");
        assert_eq!(p.complete(&user_req("d")).await.unwrap().content, "第二");
    }

    #[tokio::test]
    async fn echo_mode_is_deterministic() {
        let p = MockProvider::new("mock");
        let req = user_req("你好");
        let first = p.complete(&req).await.unwrap().content;
        let second = p.complete(&req).await.unwrap().content;
        assert_eq!(first, second);
        assert_eq!(first, "[mock] 你好");
    }

    #[tokio::test]
    async fn echo_mode_uses_last_user_message() {
        let p = MockProvider::new("mock");
        let req = ChatRequest::new(
            "m",
            vec![
                Message::system("sys"),
                Message::user("问题一"),
                Message::assistant("答一"),
                Message::user("问题二"),
            ],
        );
        assert_eq!(p.complete(&req).await.unwrap().content, "[mock] 问题二");
    }

    #[tokio::test]
    async fn stream_concatenates_to_same_text_as_complete() {
        let p =
            MockProvider::with_replies("mock", vec!["一二三四五六七八九十".into()]).chunk_size(3);
        let req = user_req("x");
        let complete_text = p.complete(&req).await.unwrap().content;

        let p2 =
            MockProvider::with_replies("mock", vec!["一二三四五六七八九十".into()]).chunk_size(3);
        let (stream_text, calls, usage, finish) = collect(p2.stream(&req).await.unwrap()).await;
        assert_eq!(stream_text, complete_text);
        assert!(calls.is_empty());
        assert_eq!(finish.as_deref(), Some("stop"));
        // 用量公式确定：prompt=1("x") → ceil(1/4)=1；completion=10 → ceil(10/4)=3
        assert_eq!(usage, Some(Usage::new(1, 3)));
    }

    #[tokio::test]
    async fn complete_reports_usage() {
        let p = MockProvider::with_replies("mock", vec!["回复内容".into()]);
        let resp = p.complete(&user_req("输入")).await.unwrap();
        assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
        assert!(resp.tool_calls.is_empty());
        // prompt = ceil(2/4)=1；completion = ceil(4/4)=1
        assert_eq!(resp.usage, Some(Usage::new(1, 1)));
    }

    #[tokio::test]
    async fn chunk_size_one_yields_one_delta_per_char() {
        let p = MockProvider::with_replies("mock", vec!["abc".into()]).chunk_size(1);
        let (text, _, _, _) = collect(p.stream(&user_req("q")).await.unwrap()).await;
        assert_eq!(text, "abc");
    }

    #[tokio::test]
    async fn name_is_preserved() {
        assert_eq!(MockProvider::new("mock-demo").name(), "mock-demo");
    }

    // ---- M1：脚本化工具调用 ----

    fn call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: args.into(),
        }
    }

    #[tokio::test]
    async fn script_can_emit_tool_calls_in_stream() {
        let p = MockProvider::with_script(
            "mock",
            vec![MockReply::Calls {
                text: "我先读一下".into(),
                calls: vec![call("c1", "read", r#"{"path":"a.txt"}"#)],
            }],
        );
        let (text, calls, _, finish) = collect(p.stream(&user_req("读文件")).await.unwrap()).await;
        assert_eq!(text, "我先读一下");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "c1");
        assert_eq!(calls[0].name, "read");
        assert_eq!(calls[0].parse_arguments().unwrap()["path"], "a.txt");
        assert_eq!(finish.as_deref(), Some("stop"));
    }

    #[tokio::test]
    async fn script_tool_calls_via_complete() {
        let p = MockProvider::with_script(
            "mock",
            vec![MockReply::Calls {
                text: String::new(),
                calls: vec![call("c1", "shell", r#"{"command":"ls"}"#)],
            }],
        );
        let resp = p.complete(&user_req("跑一下")).await.unwrap();
        assert_eq!(resp.content, "");
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "shell");
    }

    #[tokio::test]
    async fn multi_turn_script_drives_react_loop() {
        // 第一轮：工具调用；第二轮：纯文本收尾（耗尽后重复最后一条）
        let p = MockProvider::with_script(
            "mock",
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![call("c1", "read", "{}")],
                },
                MockReply::Text("读完了，结论是……".into()),
            ],
        );
        let (text1, calls1, _, _) = collect(p.stream(&user_req("q1")).await.unwrap()).await;
        assert_eq!(calls1.len(), 1);
        assert_eq!(text1, "");
        let (text2, calls2, _, _) = collect(p.stream(&user_req("q2")).await.unwrap()).await;
        assert_eq!(text2, "读完了，结论是……");
        assert!(calls2.is_empty());
    }
}
