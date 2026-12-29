//! [`Provider`] trait：所有 LLM 后端的统一抽象。
//!
//! 实现方：[`crate::MockProvider`]（测试/离线）、[`crate::OpenAiProvider`]
//! （OpenAI 兼容端点）、[`crate::AnthropicProvider`]（原生 Messages API）。

use async_trait::async_trait;
use futures::Stream;
use std::pin::Pin;

use crate::{ChatRequest, ChatResponse, LlmError, StreamEvent};

/// 流式补全返回的事件流。
pub type ChatStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, LlmError>> + Send>>;

/// LLM 后端抽象。
///
/// 约定：
/// - `complete` 非流式，`stream` 流式；两者对同一 [`ChatRequest`] 产出的文本
///   必须一致（mock 与真实实现共用同一套回归断言）。
/// - 流以 [`StreamEvent::Done`] 或 [`LlmError`] 结束。
#[async_trait]
pub trait Provider: Send + Sync {
    /// 后端名称（日志与 CLI 展示用）。
    fn name(&self) -> &str;

    /// 非流式补全。
    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError>;

    /// 流式补全。
    async fn stream(&self, req: &ChatRequest) -> Result<ChatStream, LlmError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChatResponse, Message, StreamEvent, Usage};

    /// 验证 trait 可对象化（REPL 需要 `Box<dyn Provider>` 在两种后端间切换）。
    struct Dummy;

    #[async_trait]
    impl Provider for Dummy {
        fn name(&self) -> &str {
            "dummy"
        }

        async fn complete(&self, _req: &ChatRequest) -> Result<ChatResponse, LlmError> {
            Ok(ChatResponse {
                content: "ok".into(),
                tool_calls: Vec::new(),
                finish_reason: Some("stop".into()),
                usage: Some(Usage::new(1, 1)),
            })
        }

        async fn stream(&self, _req: &ChatRequest) -> Result<ChatStream, LlmError> {
            let events = vec![
                Ok(StreamEvent::Delta("o".into())),
                Ok(StreamEvent::Delta("k".into())),
                Ok(StreamEvent::Done {
                    finish_reason: Some("stop".into()),
                }),
            ];
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    #[tokio::test]
    async fn trait_is_object_safe() {
        let p: Box<dyn Provider> = Box::new(Dummy);
        let req = ChatRequest::new("m", vec![Message::user("hi")]);
        assert_eq!(p.name(), "dummy");
        let resp = p.complete(&req).await.unwrap();
        assert_eq!(resp.content, "ok");

        let mut stream = p.stream(&req).await.unwrap();
        let mut text = String::new();
        let mut done = false;
        while let Some(ev) = futures::StreamExt::next(&mut stream).await {
            match ev.unwrap() {
                StreamEvent::Delta(t) => text.push_str(&t),
                StreamEvent::ToolCall(_) => {}
                StreamEvent::Usage(_) => {}
                StreamEvent::Done { .. } => done = true,
            }
        }
        assert_eq!(text, "ok");
        assert!(done);
    }
}
