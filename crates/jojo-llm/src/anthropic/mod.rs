//! Anthropic Messages。保留 2023-06-01 的可选 temperature 语义。
//! 仅建立响应前允许重试，流开始后不重放模型输出或工具调用。

mod sse;
mod wire;

use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, Url, header::HeaderValue};
use serde_json::Value;

use crate::{ChatRequest, ChatResponse, ChatStream, LlmError, Provider, RetryPolicy};

pub struct AnthropicProvider {
    client: Client,
    endpoint: Url,
    key: HeaderValue,
    default_model: Option<String>,
    request_timeout: Duration,
    retry: RetryPolicy,
}

impl std::fmt::Debug for AnthropicProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicProvider")
            .field("host", &self.endpoint.host_str())
            .field("default_model", &self.default_model)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

pub struct AnthropicProviderBuilder {
    api_key: String,
    base_url: String,
    default_model: Option<String>,
    request_timeout: Duration,
    connect_timeout: Duration,
    retry: RetryPolicy,
}

impl AnthropicProvider {
    pub const DEFAULT_BASE_URL: &'static str = "https://api.anthropic.com/v1";

    pub fn new(api_key: impl Into<String>) -> Result<Self, LlmError> {
        Self::builder(api_key).build()
    }

    pub fn builder(api_key: impl Into<String>) -> AnthropicProviderBuilder {
        AnthropicProviderBuilder {
            api_key: api_key.into(),
            base_url: Self::DEFAULT_BASE_URL.into(),
            default_model: None,
            request_timeout: Duration::from_secs(180),
            connect_timeout: Duration::from_secs(10),
            retry: RetryPolicy::default(),
        }
    }

    async fn send(&self, req: &ChatRequest, stream: bool) -> Result<reqwest::Response, LlmError> {
        let body = wire::request(req, self.default_model.as_deref(), stream)?;
        self.retry.call(|| self.post(&body, stream)).await
    }

    async fn post(&self, body: &Value, stream: bool) -> Result<reqwest::Response, LlmError> {
        let mut request = self
            .client
            .post(self.endpoint.clone())
            .header("x-api-key", self.key.clone())
            .header("anthropic-version", "2023-06-01")
            .json(body);
        if !stream {
            request = request.timeout(self.request_timeout);
        }
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let message = response.text().await.unwrap_or_default();
            let message = message.replace(self.key.to_str().unwrap_or_default(), "[redacted]");
            return Err(LlmError::from_status(status, message));
        }
        Ok(response)
    }
}

impl AnthropicProviderBuilder {
    /// 默认 /v1。显式提供路径时将其作为版本前缀，在末尾追加 /messages。
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    pub fn default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = Some(model.into());
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    pub fn retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    pub fn build(self) -> Result<AnthropicProvider, LlmError> {
        let token = self.api_key.trim();
        if token.is_empty() || !token.is_ascii() {
            return Err(LlmError::Config("Anthropic 需要有效的 API key".into()));
        }
        let mut key = HeaderValue::from_str(token)
            .map_err(|_| LlmError::Config("Anthropic API key 格式错误".into()))?;
        key.set_sensitive(true);
        let mut endpoint = Url::parse(self.base_url.trim())
            .map_err(|_| LlmError::Config("Anthropic base_url 格式错误".into()))?;
        if !matches!(endpoint.scheme(), "http" | "https")
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(LlmError::Config(
                "Anthropic 需要不含凭据、查询和片段的 HTTP(S) 地址".into(),
            ));
        }
        let path = endpoint.path().trim_end_matches('/');
        let path = if path.is_empty() { "/v1" } else { path };
        endpoint.set_path(&format!("{path}/messages"));
        let client = Client::builder()
            .connect_timeout(self.connect_timeout)
            .read_timeout(self.request_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(AnthropicProvider {
            client,
            key,
            endpoint,
            default_model: self.default_model,
            request_timeout: self.request_timeout,
            retry: self.retry,
        })
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        let response = self.send(req, false).await?;
        response.json::<wire::Response>().await?.into_chat()
    }

    async fn stream(&self, req: &ChatRequest) -> Result<ChatStream, LlmError> {
        let response = self.send(req, true).await?;
        Ok(sse::parse(response.bytes_stream()))
    }
}
