//! [`OpenAiProvider`]：OpenAI 兼容客户端（PLAN.md M0-3 / M0-4 / M1 工具调用）。
//!
//! 按职责拆分为三个子模块，对外保持 [`OpenAiProvider`] API 兼容：
//! - [`mod@self`]：HTTP 发送、重试策略与 [`Provider`] trait 实现；
//! - [`wire`]：OpenAI Chat Completions wire 协议请求/响应模型与序列化映射；
//! - [`sse`]：SSE 增量分片解析与工具调用跨片累积状态机。

mod sse;
mod wire;

#[cfg(test)]
mod tests;

use std::time::Duration;

use async_trait::async_trait;

use crate::provider::{ChatStream, Provider};
use crate::retry::RetryPolicy;
use crate::{ChatRequest, ChatResponse, LlmError};

use wire::{ChatCompletionsRequest, ChatCompletionsResponse};

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

/// OpenAI 兼容 Provider。
pub struct OpenAiProvider {
    /// 带总超时的 client（非流式 `complete`）。
    client: reqwest::Client,
    /// 只带连接超时的 client（流式：长流不能被总超时掐断）。
    stream_client: reqwest::Client,
    api_key: String,
    base_url: String,
    default_model: Option<String>,
    retry: RetryPolicy,
}

impl std::fmt::Debug for OpenAiProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiProvider")
            .field("base_url", &self.base_url)
            .field("default_model", &self.default_model)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

/// [`OpenAiProvider`] 构建器。
pub struct OpenAiProviderBuilder {
    api_key: String,
    base_url: String,
    default_model: Option<String>,
    request_timeout: Duration,
    connect_timeout: Duration,
    retry: RetryPolicy,
}

impl OpenAiProvider {
    /// 默认配置（`https://api.openai.com/v1` + 默认重试策略）。
    pub fn new(api_key: impl Into<String>) -> Result<Self, LlmError> {
        Self::builder(api_key).build()
    }

    pub fn builder(api_key: impl Into<String>) -> OpenAiProviderBuilder {
        OpenAiProviderBuilder {
            api_key: api_key.into(),
            base_url: DEFAULT_BASE_URL.to_string(),
            default_model: None,
            request_timeout: Duration::from_secs(180),
            connect_timeout: Duration::from_secs(10),
            retry: RetryPolicy::default(),
        }
    }

    pub(super) fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    /// 发一次 POST 并校验状态码。429/5xx → [`LlmError::Retryable`]，
    /// 其余 4xx → [`LlmError::Api`]（响应体已读出，随错误返回）。
    async fn send(
        &self,
        body: &ChatCompletionsRequest<'_>,
        stream: bool,
    ) -> Result<reqwest::Response, LlmError> {
        let client = if stream {
            &self.stream_client
        } else {
            &self.client
        };
        let mut req = client.post(self.endpoint());
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        let resp = req.json(body).send().await?;
        let status = resp.status();
        if !status.is_success() {
            let message = resp.text().await.unwrap_or_default();
            return Err(LlmError::from_status(status, message));
        }
        Ok(resp)
    }

    /// model 为空时回退 default_model。
    fn resolve_model(&self, req: &mut ChatRequest) -> Result<(), LlmError> {
        if req.model.is_empty() {
            req.model = self.default_model.clone().ok_or_else(|| {
                LlmError::Config("请求未指定 model，且未配置 default_model".into())
            })?;
        }
        Ok(())
    }
}

impl OpenAiProviderBuilder {
    pub fn base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// 请求未显式带 model 时的默认模型。
    pub fn default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = Some(model.into());
        self
    }

    /// 非流式请求的总超时。
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// 连接超时（流式与非流式都用）。
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    pub fn build(self) -> Result<OpenAiProvider, LlmError> {
        let client = reqwest::Client::builder()
            .timeout(self.request_timeout)
            .connect_timeout(self.connect_timeout)
            .build()?;
        let stream_client = reqwest::Client::builder()
            .connect_timeout(self.connect_timeout)
            .build()?;
        Ok(OpenAiProvider {
            client,
            stream_client,
            api_key: self.api_key,
            base_url: self.base_url,
            default_model: self.default_model,
            retry: self.retry,
        })
    }
}

#[async_trait]
impl Provider for OpenAiProvider {
    fn name(&self) -> &str {
        "openai"
    }

    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        let mut req = req.clone();
        self.resolve_model(&mut req)?;
        let body = wire::build_request(&req, false);
        let resp = self.retry.call(|| self.send(&body, false)).await?;
        let parsed: ChatCompletionsResponse = resp.json().await?;
        wire::into_chat_response(parsed)
    }

    async fn stream(&self, req: &ChatRequest) -> Result<ChatStream, LlmError> {
        let mut req = req.clone();
        self.resolve_model(&mut req)?;
        let body = wire::build_request(&req, true);
        let resp = self.retry.call(|| self.send(&body, true)).await?;
        Ok(sse::into_chat_stream(resp.bytes_stream()))
    }
}
