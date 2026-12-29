//! jojo-llm：LLM Provider 抽象与实现。
//!
//! - [`Provider`] trait：complete + SSE 流式（[`StreamEvent`]）
//! - [`MockProvider`]：确定性脚本化假 LLM，测试与离线开发的默认后端
//! - [`OpenAiProvider`]：OpenAI 兼容客户端（`base_url` 可配，OpenAI/DeepSeek/
//!   本地 vLLM 通吃）
//! - [`AnthropicProvider`]：原生 Messages API（文本、图片、工具、SSE）
//! - 重试（429/5xx 指数退避）与超时

mod anthropic;
mod error;
mod mock;
mod openai;
mod provider;
mod retry;
mod types;

pub use anthropic::AnthropicProvider;
pub use error::LlmError;
pub use mock::{MockProvider, MockReply};
pub use openai::OpenAiProvider;
pub use provider::{ChatStream, Provider};
pub use retry::RetryPolicy;
pub use types::{
    ChatRequest, ChatResponse, ImageContent, Message, Role, StreamEvent, ToolCall, ToolDefinition,
    Usage,
};
