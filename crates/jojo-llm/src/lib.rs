//! jojo-llm：LLM Provider 抽象与实现。
//!
//! - [`Provider`] trait：complete + SSE 流式（[`StreamEvent`]）
//! - [`MockProvider`]：确定性脚本化假 LLM，测试与离线开发的默认后端
//! - [`OpenAiProvider`]：OpenAI 兼容客户端（`base_url` 可配，OpenAI/DeepSeek/
//!   本地 vLLM 通吃）；Anthropic 后续另做（M1-7），trait 已按多协议抽象
//! - 重试（429/5xx 指数退避）与超时

mod error;
mod mock;
mod openai;
mod provider;
mod retry;
mod types;

pub use error::LlmError;
pub use mock::{MockProvider, MockReply};
pub use openai::OpenAiProvider;
pub use provider::{ChatStream, Provider};
pub use retry::RetryPolicy;
pub use types::{
    ChatRequest, ChatResponse, ImageContent, Message, Role, StreamEvent, ToolCall, ToolDefinition,
    Usage,
};
