//! jojo-llm：LLM Provider 抽象与实现。
//!
//! 规划内容：
//! - `Provider` trait：complete + SSE 流式（StreamEvent）
//! - `MockProvider`：确定性脚本化假 LLM，测试与离线开发的默认后端
//! - OpenAI 兼容客户端（base_url 可配，OpenAI/DeepSeek/本地 vLLM 通吃）与 Anthropic 客户端
//! - 重试（429/5xx 指数退避）与超时
