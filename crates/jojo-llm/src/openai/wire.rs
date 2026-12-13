//! OpenAI Chat Completions wire 协议请求/响应模型与领域类型映射。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ChatRequest, ChatResponse, ImageContent, LlmError, Role, ToolCall, Usage};

/// wire 层消息（OpenAI 协议：role 小写）。
///
/// `content` 在无图片时是字符串；带图片时序列化为 parts 数组
/// （`[{"type":"text",...},{"type":"image_url",...}]`）——用 `serde_json::Value`
/// 承载两种形态。
#[derive(Debug, Serialize)]
pub(super) struct WireMessage<'a> {
    role: &'a Role,
    content: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<WireToolCallOut<'a>>>,
}

/// 无图片 → 纯字符串；有图片 → text part + image parts。
fn wire_content(text: &str, images: &[ImageContent]) -> Value {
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
pub(super) struct ChatCompletionsRequest<'a> {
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
pub(super) struct WireUsage {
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
pub(super) struct ChatCompletionsResponse {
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
pub(super) struct ChatChunk {
    #[serde(default)]
    pub(super) choices: Vec<ChunkChoice>,
    #[serde(default)]
    pub(super) usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ChunkChoice {
    #[serde(default)]
    pub(super) delta: ChunkDelta,
    #[serde(default)]
    pub(super) finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct ChunkDelta {
    #[serde(default)]
    pub(super) content: Option<String>,
    /// 工具调用增量：`index` 标识第几个调用，id/name 通常只在首片出现，
    /// `arguments` 跨片拼接。
    #[serde(default)]
    pub(super) tool_calls: Option<Vec<WireToolCallDelta>>,
}

#[derive(Debug, Deserialize)]
pub(super) struct WireToolCallDelta {
    #[serde(default)]
    pub(super) index: usize,
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) function: Option<WireFunctionDelta>,
}

#[derive(Debug, Deserialize)]
pub(super) struct WireFunctionDelta {
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(default)]
    pub(super) arguments: Option<String>,
}

/// 将领域 [`ChatRequest`] 构造为 OpenAI wire 请求体。
pub(super) fn build_request<'a>(req: &'a ChatRequest, stream: bool) -> ChatCompletionsRequest<'a> {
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

/// 将非流式 wire 响应映射为领域 [`ChatResponse`]。
pub(super) fn into_chat_response(
    parsed: ChatCompletionsResponse,
) -> Result<ChatResponse, LlmError> {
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
