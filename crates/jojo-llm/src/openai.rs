//! [`OpenAiProvider`]：OpenAI 兼容客户端（PLAN.md M0-3 / M0-4 / M1 工具调用）。
//!
//! - `base_url` 可配：任何实现了 `POST {base_url}/chat/completions` 的服务端
//!   （OpenAI / DeepSeek / 本地 vLLM…）通用；
//! - 流式用 `reqwest` + `eventsource-stream` 做 SSE 增量解析：半包、乱序分片
//!   由 eventsource-stream 的内部缓冲处理，本模块只负责把 SSE `data` 负载
//!   映射为 [`StreamEvent`]（见 [`events_from_chunk`]，纯函数、可单测）；
//! - 工具调用（M1）：wire 请求带 `tools`；流式 `delta.tool_calls` 按 `index`
//!   累积（id/name 首片给出、arguments 跨片拼接），`[DONE]` 时整条吐出；
//! - 重试只覆盖「拿到响应状态码之前」的阶段：429/5xx 指数退避；流一旦开始，
//!   中断直接报错上抛；
//! - 超时：非流式走总超时；流式只设连接超时（长流不能被总超时掐断）。

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use eventsource_stream::EventStream;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::provider::{ChatStream, Provider};
use crate::retry::RetryPolicy;
use crate::{ChatRequest, ChatResponse, LlmError, Role, StreamEvent, ToolCall, Usage};

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

// ---------------------------------------------------------------- wire 类型

/// wire 层消息（OpenAI 协议：role 小写）。
///
/// `content` 在无图片时是字符串；带图片时序列化为 parts 数组
/// （`[{"type":"text",...},{"type":"image_url",...}]`）——用 `serde_json::Value`
/// 承载两种形态。
#[derive(Debug, Serialize)]
struct WireMessage<'a> {
    role: &'a Role,
    content: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<WireToolCallOut<'a>>>,
}

/// 无图片 → 纯字符串；有图片 → text part + image parts。
fn wire_content(text: &str, images: &[crate::ImageContent]) -> Value {
    if images.is_empty() {
        return Value::String(text.to_string());
    }
    let mut parts = vec![serde_json::json!({"type": "text", "text": text})];
    for image in images {
        parts.push(serde_json::json!({
            "type": "image_url",
            "image_url": {"url": image.data_url()},
        }));
    }
    Value::Array(parts)
}

/// wire 层工具定义（function calling）。
#[derive(Debug, Serialize)]
struct WireTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunction<'a>,
}

#[derive(Debug, Serialize)]
struct WireFunction<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
}

/// 回放历史时 assistant 消息里的工具调用（wire 形状）。
#[derive(Debug, Serialize)]
struct WireToolCallOut<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireToolCallFunctionOut<'a>,
}

#[derive(Debug, Serialize)]
struct WireToolCallFunctionOut<'a> {
    name: &'a str,
    arguments: &'a str,
}

/// 让 OpenAI 兼容端在流末尾单独发一个 usage 分片。
#[derive(Debug, Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Debug, Serialize)]
struct ChatCompletionsRequest<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool<'a>>>,
}

#[derive(Debug, Deserialize)]
struct WirePromptTokensDetails {
    #[serde(default)]
    cached_tokens: u32,
}

#[derive(Debug, Deserialize)]
struct WireCompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: u32,
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
    #[serde(default)]
    total_tokens: u32,
    #[serde(default)]
    prompt_tokens_details: Option<WirePromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<WireCompletionTokensDetails>,
}

impl From<WireUsage> for Usage {
    fn from(w: WireUsage) -> Self {
        Self {
            prompt_tokens: w.prompt_tokens,
            completion_tokens: w.completion_tokens,
            total_tokens: if w.total_tokens > 0 {
                w.total_tokens
            } else {
                w.prompt_tokens + w.completion_tokens
            },
            cached_tokens: w
                .prompt_tokens_details
                .map(|d| d.cached_tokens)
                .unwrap_or(0),
            reasoning_tokens: w
                .completion_tokens_details
                .map(|d| d.reasoning_tokens)
                .unwrap_or(0),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ChatCompletionsResponse {
    choices: Vec<ResponseChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct ResponseChoice {
    message: ResponseMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ResponseMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<WireToolCallIn>>,
}

#[derive(Debug, Deserialize)]
struct WireToolCallIn {
    #[serde(default)]
    id: Option<String>,
    function: WireToolCallFunctionIn,
}

#[derive(Debug, Deserialize)]
struct WireToolCallFunctionIn {
    name: String,
    arguments: String,
}

/// 流式分片。注意 usage-only 分片 `choices` 为空数组。
#[derive(Debug, Deserialize)]
struct ChatChunk {
    #[serde(default)]
    choices: Vec<ChunkChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct ChunkChoice {
    #[serde(default)]
    delta: ChunkDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ChunkDelta {
    #[serde(default)]
    content: Option<String>,
    /// 工具调用增量：`index` 标识第几个调用，id/name 通常只在首片出现，
    /// `arguments` 跨片拼接。
    #[serde(default)]
    tool_calls: Option<Vec<WireToolCallDelta>>,
}

#[derive(Debug, Deserialize)]
struct WireToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<WireFunctionDelta>,
}

#[derive(Debug, Deserialize)]
struct WireFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

// ---------------------------------------------------------------- 工具调用累积

#[derive(Debug, Default)]
struct ToolCallEntry {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
}

/// 按 `index` 累积流式工具调用分片，`[DONE]` 时整条产出。
#[derive(Debug, Default)]
pub(crate) struct ToolCallAccumulator {
    entries: BTreeMap<usize, ToolCallEntry>,
}

impl ToolCallAccumulator {
    fn push(&mut self, delta: &WireToolCallDelta) {
        let entry = self.entries.entry(delta.index).or_default();
        if let Some(id) = &delta.id
            && !id.is_empty()
        {
            entry.id = Some(id.clone());
        }
        if let Some(f) = &delta.function {
            if let Some(name) = &f.name
                && !name.is_empty()
            {
                entry.name = Some(name.clone());
            }
            if let Some(args) = &f.arguments {
                entry.arguments.push_str(args);
            }
        }
    }

    pub(crate) fn has_entries(&self) -> bool {
        !self.entries.is_empty()
    }

    /// 按 index 顺序产出完整调用；id 缺失时用 `call_<index>` 兜底。
    pub(crate) fn finish(&mut self) -> Vec<ToolCall> {
        std::mem::take(&mut self.entries)
            .into_iter()
            .map(|(index, entry)| ToolCall {
                id: entry.id.unwrap_or_else(|| format!("call_{index}")),
                name: entry.name.unwrap_or_default(),
                arguments: entry.arguments,
            })
            .collect()
    }
}

/// 把一个 SSE `data` 负载映射为流事件（纯函数，单测覆盖）。
///
/// - 普通 chunk → 若干 [`StreamEvent::Delta`] + 可选的 [`StreamEvent::Usage`]；
///   `finish_reason` 记入 `finish_reason`；工具调用分片累积进 `acc`（由调用方
///   在 `[DONE]`/EOF 时统一吐出）；
/// - JSON 解析失败 → [`LlmError::Stream`]。
///
/// `"[DONE]"` 不在本函数处理：流循环需要先 flush 累积的工具调用再发 Done。
fn events_from_chunk(
    data: &str,
    finish_reason: &mut Option<String>,
    acc: &mut ToolCallAccumulator,
) -> Result<Vec<StreamEvent>, LlmError> {
    let chunk: ChatChunk = serde_json::from_str(data)
        .map_err(|e| LlmError::Stream(format!("无法解析 SSE 分片: {e}; data={data}")))?;
    let mut events = Vec::new();
    for choice in &chunk.choices {
        if let Some(text) = &choice.delta.content
            && !text.is_empty()
        {
            events.push(StreamEvent::Delta(text.clone()));
        }
        if let Some(deltas) = &choice.delta.tool_calls {
            for d in deltas {
                acc.push(d);
            }
        }
        if choice.finish_reason.is_some() {
            *finish_reason = choice.finish_reason.clone();
        }
    }
    if let Some(usage) = chunk.usage {
        events.push(StreamEvent::Usage(usage.into()));
    }
    Ok(events)
}

// ---------------------------------------------------------------- provider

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

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    fn build_request<'a>(&self, req: &'a ChatRequest, stream: bool) -> ChatCompletionsRequest<'a> {
        ChatCompletionsRequest {
            model: req.model.as_str(),
            messages: req
                .messages
                .iter()
                .map(|m| WireMessage {
                    role: &m.role,
                    content: wire_content(&m.content, &m.images),
                    tool_call_id: m.tool_call_id.as_deref(),
                    tool_calls: m.tool_calls.as_ref().map(|calls| {
                        calls
                            .iter()
                            .map(|c| WireToolCallOut {
                                id: c.id.as_str(),
                                kind: "function",
                                function: WireToolCallFunctionOut {
                                    name: c.name.as_str(),
                                    arguments: c.arguments.as_str(),
                                },
                            })
                            .collect()
                    }),
                })
                .collect(),
            temperature: req.temperature,
            max_tokens: req.max_tokens,
            stream,
            stream_options: stream.then_some(StreamOptions {
                include_usage: true,
            }),
            tools: req.tools.as_ref().map(|tools| {
                tools
                    .iter()
                    .map(|t| WireTool {
                        kind: "function",
                        function: WireFunction {
                            name: t.name.as_str(),
                            description: t.description.as_str(),
                            parameters: &t.parameters,
                        },
                    })
                    .collect()
            }),
        }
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

/// 流式状态机状态：SSE 流 + finish_reason + 结束标志 + 待吐事件队列 + 工具调用累积器。
struct StreamState<S> {
    sse: EventStream<S>,
    finish_reason: Option<String>,
    /// 已吐出 Done（或已报错）——流到此为止。
    done: bool,
    /// SSE 流已耗尽（用于区分「正常 EOF 收尾」与「需再次拉取」）。
    eof: bool,
    /// 待吐出事件（LIFO：逆序入队、pop 出队，保持原顺序）。
    pending: Vec<StreamEvent>,
    tool_calls: ToolCallAccumulator,
}

#[async_trait]
impl Provider for OpenAiProvider {
    fn name(&self) -> &str {
        "openai"
    }

    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        let mut req = req.clone();
        self.resolve_model(&mut req)?;
        let body = self.build_request(&req, false);
        let resp = self.retry.call(|| self.send(&body, false)).await?;
        let parsed: ChatCompletionsResponse = resp.json().await?;
        let choice = parsed
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| LlmError::Stream("响应中没有 choices".into()))?;
        let tool_calls = choice
            .message
            .tool_calls
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, c)| ToolCall {
                id: c.id.unwrap_or_else(|| format!("call_{i}")),
                name: c.function.name,
                arguments: c.function.arguments,
            })
            .collect();
        Ok(ChatResponse {
            content: choice.message.content.unwrap_or_default(),
            tool_calls,
            finish_reason: choice.finish_reason,
            usage: parsed.usage.map(Into::into),
        })
    }

    async fn stream(&self, req: &ChatRequest) -> Result<ChatStream, LlmError> {
        let mut req = req.clone();
        self.resolve_model(&mut req)?;
        let body = self.build_request(&req, true);
        let resp = self.retry.call(|| self.send(&body, true)).await?;

        let state = StreamState {
            sse: EventStream::new(resp.bytes_stream()),
            finish_reason: None,
            done: false,
            eof: false,
            pending: Vec::new(),
            tool_calls: ToolCallAccumulator::default(),
        };

        let stream = futures::stream::unfold(state, |mut st| async move {
            loop {
                // 先吐完待发事件
                if let Some(event) = st.pending.pop() {
                    if matches!(event, StreamEvent::Done { .. }) {
                        st.done = true;
                    }
                    return Some((Ok(event), st));
                }
                if st.done || st.eof {
                    return None;
                }
                match st.sse.next().await {
                    // SSE 流结束：见过 finish_reason 或攒到工具调用 → 正常收尾
                    // （先 flush 工具调用再发 Done）；否则算断流，报错上抛（M0-4）
                    None => {
                        st.eof = true;
                        if st.finish_reason.is_some() || st.tool_calls.has_entries() {
                            let mut events: Vec<StreamEvent> = st
                                .tool_calls
                                .finish()
                                .into_iter()
                                .map(StreamEvent::ToolCall)
                                .collect();
                            events.push(StreamEvent::Done {
                                finish_reason: st.finish_reason.take(),
                            });
                            st.pending.extend(events.into_iter().rev());
                        } else {
                            return Some((
                                Err(LlmError::Stream(
                                    "SSE 流在 [DONE] 之前结束（连接被中断？）".into(),
                                )),
                                st,
                            ));
                        }
                    }
                    Some(Err(e)) => {
                        st.eof = true;
                        return Some((Err(LlmError::Stream(format!("SSE 流中断: {e}"))), st));
                    }
                    Some(Ok(event)) => {
                        if event.data.trim() == "[DONE]" {
                            // 先 flush 累积的工具调用，再发 Done
                            let mut events: Vec<StreamEvent> = st
                                .tool_calls
                                .finish()
                                .into_iter()
                                .map(StreamEvent::ToolCall)
                                .collect();
                            events.push(StreamEvent::Done {
                                finish_reason: st.finish_reason.take(),
                            });
                            st.pending.extend(events.into_iter().rev());
                        } else {
                            match events_from_chunk(
                                &event.data,
                                &mut st.finish_reason,
                                &mut st.tool_calls,
                            ) {
                                Ok(events) => {
                                    st.pending.extend(events.into_iter().rev());
                                }
                                Err(e) => {
                                    st.eof = true;
                                    return Some((Err(e), st));
                                }
                            }
                        }
                    }
                }
            }
        });
        Ok(Box::pin(stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChatRequest, Message, Provider, ToolDefinition};
    use serde_json::json;

    fn chunk(json: &str) -> String {
        json.to_string()
    }

    fn delta_chunk(content: &str) -> String {
        chunk(&format!(
            r#"{{"choices":[{{"delta":{{"content":"{content}"}}}}]}}"#
        ))
    }

    #[test]
    fn chunk_with_delta_and_finish() {
        let mut acc = ToolCallAccumulator::default();
        let mut finish = None;
        let events = events_from_chunk(&delta_chunk("你好"), &mut finish, &mut acc).unwrap();
        assert_eq!(events, vec![StreamEvent::Delta("你好".into())]);
        assert_eq!(finish, None);
        assert!(!acc.has_entries());

        let events = events_from_chunk(
            &chunk(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#),
            &mut finish,
            &mut acc,
        )
        .unwrap();
        assert_eq!(events, vec![]);
        assert_eq!(finish.as_deref(), Some("stop"));
    }

    #[test]
    fn usage_only_chunk() {
        let mut acc = ToolCallAccumulator::default();
        let mut finish = None;
        let events = events_from_chunk(
            &chunk(r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}}"#),
            &mut finish,
            &mut acc,
        )
        .unwrap();
        assert_eq!(events, vec![StreamEvent::Usage(Usage::new(3, 4))]);
    }

    #[test]
    fn malformed_chunk_is_stream_error() {
        let mut acc = ToolCallAccumulator::default();
        let err = events_from_chunk("not-json", &mut None, &mut acc).unwrap_err();
        assert!(matches!(err, LlmError::Stream(_)));
    }

    #[test]
    fn empty_delta_content_is_skipped() {
        let mut acc = ToolCallAccumulator::default();
        let events = events_from_chunk(&delta_chunk(""), &mut None, &mut acc).unwrap();
        assert_eq!(events, vec![]);
    }

    // ---- 工具调用累积 ----

    #[test]
    fn tool_call_deltas_accumulate_across_chunks() {
        let mut acc = ToolCallAccumulator::default();
        let mut finish = None;
        // 首片：id + name + 参数开头
        events_from_chunk(
            &chunk(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"read","arguments":"{\"pa"}}]}}]}"#),
            &mut finish,
            &mut acc,
        )
        .unwrap();
        // 后续片：只有 arguments 拼接
        events_from_chunk(
            &chunk(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.txt\"}"}}]}}]}"#),
            &mut finish,
            &mut acc,
        )
        .unwrap();
        let calls = acc.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_a");
        assert_eq!(calls[0].name, "read");
        assert_eq!(calls[0].arguments, r#"{"path":"a.txt"}"#);
        assert_eq!(calls[0].parse_arguments().unwrap()["path"], "a.txt");
    }

    #[test]
    fn multiple_tool_calls_keep_index_order() {
        let mut acc = ToolCallAccumulator::default();
        events_from_chunk(
            &chunk(r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c1","function":{"name":"b","arguments":"{}"}},{"index":0,"id":"c0","function":{"name":"a","arguments":"{}"}}]}}]}"#),
            &mut None,
            &mut acc,
        )
        .unwrap();
        let calls = acc.finish();
        assert_eq!(
            calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn tool_call_id_falls_back_to_index() {
        let mut acc = ToolCallAccumulator::default();
        events_from_chunk(
            &chunk(r#"{"choices":[{"delta":{"tool_calls":[{"index":2,"function":{"name":"x","arguments":"{}"}}]}}]}"#),
            &mut None,
            &mut acc,
        )
        .unwrap();
        assert_eq!(acc.finish()[0].id, "call_2");
    }

    #[test]
    fn request_body_shape() {
        // wire 协议：role 小写、stream_options 仅在流式时出现、tools 透传
        let p = OpenAiProvider::builder("k").build().unwrap();
        let req = ChatRequest::new(
            "deepseek-chat",
            vec![
                Message::system("sys"),
                Message::user("hi"),
                Message::assistant("prev"),
            ],
        )
        .temperature(0.5)
        .max_tokens(64)
        .tools(vec![ToolDefinition {
            name: "read".into(),
            description: "读文件".into(),
            parameters: json!({"type": "object"}),
        }]);
        let body = p.build_request(&req, true);
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(json["model"], "deepseek-chat");
        assert_eq!(json["messages"][0]["role"], "system");
        assert_eq!(json["messages"][1]["role"], "user");
        assert_eq!(json["messages"][2]["role"], "assistant");
        assert_eq!(json["messages"][1]["content"], "hi");
        assert_eq!(json["stream"], true);
        assert_eq!(json["stream_options"]["include_usage"], true);
        assert_eq!(json["temperature"], 0.5);
        assert_eq!(json["max_tokens"], 64);
        assert_eq!(json["tools"][0]["type"], "function");
        assert_eq!(json["tools"][0]["function"]["name"], "read");

        let body = p.build_request(&req, false);
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(json["stream"], false);
        assert!(json.get("stream_options").is_none());
    }

    #[test]
    fn tool_messages_serialize_wire_shape() {
        let p = OpenAiProvider::builder("k").build().unwrap();
        let call = crate::ToolCall {
            id: "call_1".into(),
            name: "read".into(),
            arguments: r#"{"path":"a"}"#.into(),
        };
        let req = ChatRequest::new(
            "m",
            vec![
                Message::user("读一下"),
                Message::assistant_with_tool_calls("", vec![call]),
                Message::tool_result("call_1", "文件内容"),
            ],
        );
        let body = p.build_request(&req, false);
        let json = serde_json::to_value(&body).unwrap();
        // assistant 消息带 tool_calls（wire 形状）
        assert_eq!(json["messages"][1]["tool_calls"][0]["id"], "call_1");
        assert_eq!(json["messages"][1]["tool_calls"][0]["type"], "function");
        assert_eq!(
            json["messages"][1]["tool_calls"][0]["function"]["name"],
            "read"
        );
        assert_eq!(
            json["messages"][1]["tool_calls"][0]["function"]["arguments"],
            r#"{"path":"a"}"#
        );
        // tool 消息带 tool_call_id
        assert_eq!(json["messages"][2]["role"], "tool");
        assert_eq!(json["messages"][2]["tool_call_id"], "call_1");
        // 纯文本消息不带 tool 字段
        assert!(json["messages"][0].get("tool_call_id").is_none());
    }

    #[test]
    fn images_serialize_as_content_parts() {
        let p = OpenAiProvider::builder("k").build().unwrap();
        let req = ChatRequest::new(
            "gpt-4o",
            vec![Message::user_with_images(
                "这是什么",
                vec![crate::ImageContent::png("aGk=")],
            )],
        );
        let body = p.build_request(&req, false);
        let json = serde_json::to_value(&body).unwrap();
        let content = &json["messages"][0]["content"];
        assert!(content.is_array(), "带图片应序列化为 parts 数组");
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "这是什么");
        assert_eq!(content[1]["type"], "image_url");
        assert_eq!(content[1]["image_url"]["url"], "data:image/png;base64,aGk=");

        // 无图片仍是字符串
        let req = ChatRequest::new("gpt-4o", vec![Message::user("纯文本")]);
        let json = serde_json::to_value(p.build_request(&req, false)).unwrap();
        assert_eq!(json["messages"][0]["content"], "纯文本");
    }

    #[tokio::test]
    async fn empty_model_without_default_is_config_error() {
        let p = OpenAiProvider::builder("k").build().unwrap();
        let req = ChatRequest::new("", vec![Message::user("hi")]);
        let err = p.complete(&req).await.unwrap_err();
        assert!(matches!(err, LlmError::Config(_)));
    }

    #[test]
    fn endpoint_joins_base_url() {
        let p = OpenAiProvider::builder("k")
            .base_url("https://api.deepseek.com/v1/")
            .build()
            .unwrap();
        assert_eq!(p.endpoint(), "https://api.deepseek.com/v1/chat/completions");
    }

    #[test]
    fn parses_magpie_usage_details() {
        let mut acc = ToolCallAccumulator::default();
        let events = events_from_chunk(
            &chunk(
                r#"{"choices":[],"usage":{"prompt_tokens":430,"completion_tokens":36,"total_tokens":466,"prompt_tokens_details":{"cached_tokens":128,"cache_write_tokens":0},"completion_tokens_details":{"reasoning_tokens":10}}}"#,
            ),
            &mut None,
            &mut acc,
        )
        .unwrap();
        assert_eq!(
            events,
            vec![StreamEvent::Usage(Usage {
                prompt_tokens: 430,
                completion_tokens: 36,
                total_tokens: 466,
                cached_tokens: 128,
                reasoning_tokens: 10,
            })]
        );
        if let StreamEvent::Usage(u) = &events[0] {
            assert_eq!(
                u.format_compact(),
                "prompt=430(cached=128) completion=36(reasoning=10) total=466"
            );
        }
    }

    #[tokio::test]
    async fn empty_api_key_omits_auth_header() {
        use wiremock::matchers::{header_exists, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]
            })))
            .mount(&server)
            .await;
        // 若收到 authorization 头则返回 401（更高优先级）
        Mock::given(method("POST"))
            .and(header_exists("authorization"))
            .respond_with(ResponseTemplate::new(401))
            .with_priority(1)
            .mount(&server)
            .await;

        let p = OpenAiProvider::builder("")
            .base_url(server.uri())
            .default_model("m")
            .build()
            .unwrap();
        let resp = p
            .complete(&ChatRequest::new("", vec![Message::user("hi")]))
            .await
            .unwrap();
        assert_eq!(resp.content, "ok");
    }
}
