//! 协议无关的消息与流式事件类型（PLAN.md M0-1）。
//!
//! 设计约束：
//! - 类型层从第一天按多协议设计：[`Role`]/[`Message`]/[`ChatRequest`]/
//!   [`ChatResponse`] 不绑定任何 provider，OpenAI / Anthropic / 本地 vLLM
//!   共用同一套类型，协议差异全部收敛在各 provider 实现内部。
//! - 多模态（图片输入，遗留③）留到 M4 再升级 `Message.content`，
//!   不影响其余类型与调用方。
//! - 工具调用（M1）：[`ToolCall`]/[`ToolDefinition`] 为 wire 层形状，
//!   jojo-kernel 的 `ToolSchema` 负责协议无关描述，两者经 `to_llm()` 转换。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 对话角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    /// 工具结果消息（OpenAI `role: "tool"`，需带 `tool_call_id`）。
    Tool,
}

/// 一张图片（base64 data，M4 视觉回路用；多模态端点默认支持——遗留③）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageContent {
    /// MIME 类型，如 `image/png`。
    pub media_type: String,
    /// base64 编码的图片字节。
    pub data_base64: String,
}

impl ImageContent {
    pub fn png(data_base64: impl Into<String>) -> Self {
        Self {
            media_type: "image/png".into(),
            data_base64: data_base64.into(),
        }
    }

    /// data URL 形式（OpenAI wire 的 `image_url` 接受它）。
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.media_type, self.data_base64)
    }
}

/// 一条对话消息。`content` 为纯文本；图片走 `images`（M4 视觉回路）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// `role = Tool` 时必填：对应 assistant 消息发起的调用 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// `role = Assistant` 时携带本消息发起的工具调用（回放历史时需要）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    /// 随消息附带的图片（与 content 同时出现时，wire 层转成多 part 内容）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageContent>,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self::plain(Role::System, content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::plain(Role::User, content)
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::plain(Role::Assistant, content)
    }

    /// 发起工具调用的 assistant 消息（`content` 可为空串）。
    pub fn assistant_with_tool_calls(content: impl Into<String>, calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Some(calls),
            images: Vec::new(),
        }
    }

    /// 工具结果消息。
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: None,
            images: Vec::new(),
        }
    }

    /// 带图片的消息（视觉回路：截图 + 指令）。
    pub fn user_with_images(content: impl Into<String>, images: Vec<ImageContent>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_call_id: None,
            tool_calls: None,
            images,
        }
    }

    fn plain(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_call_id: None,
            tool_calls: None,
            images: Vec::new(),
        }
    }
}

/// LLM wire 层工具定义（OpenAI function calling 形状）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    /// 参数 JSON Schema。
    pub parameters: Value,
}

/// 一次工具调用（LLM 产出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// 参数 JSON 字符串。LLM 可能产出不完整/非法 JSON，由调用方容错解析。
    pub arguments: String,
}

impl ToolCall {
    /// 解析参数；失败时返回带上下文的错误（调用方转成 tool 错误消息回喂 LLM）。
    pub fn parse_arguments(&self) -> Result<Value, serde_json::Error> {
        if self.arguments.trim().is_empty() {
            return Ok(Value::Object(Default::default()));
        }
        serde_json::from_str(&self.arguments)
    }
}

/// 一次补全请求（协议无关）。
#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<Message>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// 是否流式。[`crate::Provider::stream`] 会忽略该字段并强制为 true。
    pub stream: bool,
    /// 可用工具定义；`None` = 不启用工具调用。
    pub tools: Option<Vec<ToolDefinition>>,
}

impl ChatRequest {
    pub fn new(model: impl Into<String>, messages: Vec<Message>) -> Self {
        Self {
            model: model.into(),
            messages,
            temperature: None,
            max_tokens: None,
            stream: false,
            tools: None,
        }
    }

    pub fn temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    pub fn max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// 标记为流式请求。
    pub fn streaming(mut self) -> Self {
        self.stream = true;
        self
    }

    /// 挂载工具定义（启用 function calling）。
    pub fn tools(mut self, tools: Vec<ToolDefinition>) -> Self {
        self.tools = Some(tools);
        self
    }
}

/// 非流式补全结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatResponse {
    pub content: String,
    /// LLM 同时发起的工具调用（可能为空）。
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    /// provider 支持时才上报。
    pub usage: Option<Usage>,
}

/// token 用量。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    /// 命中 prompt cache 的 token 数（provider 上报时记录）。
    #[serde(default)]
    pub cached_tokens: u32,
    /// 思考/推理 token 数（reasoning 模型上报时记录）。
    #[serde(default)]
    pub reasoning_tokens: u32,
}

impl Usage {
    pub fn new(prompt_tokens: u32, completion_tokens: u32) -> Self {
        Self {
            prompt_tokens,
            completion_tokens,
            total_tokens: prompt_tokens + completion_tokens,
            cached_tokens: 0,
            reasoning_tokens: 0,
        }
    }

    /// 累加另一轮用量（用于 REPL 的会话累计显示，PLAN.md M0-5）。
    pub fn accumulate(&mut self, other: &Usage) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.total_tokens += other.total_tokens;
        self.cached_tokens += other.cached_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
    }

    /// 紧凑格式：`prompt=430(cached=128) completion=36(reasoning=10) total=466`。
    pub fn format_compact(&self) -> String {
        let mut s = format!("prompt={}", self.prompt_tokens);
        if self.cached_tokens > 0 {
            s.push_str(&format!("(cached={})", self.cached_tokens));
        }
        s.push_str(&format!(" completion={}", self.completion_tokens));
        if self.reasoning_tokens > 0 {
            s.push_str(&format!("(reasoning={})", self.reasoning_tokens));
        }
        s.push_str(&format!(" total={}", self.total_tokens));
        s
    }
}

/// 流式事件。
///
/// 一个正常的流以若干 [`StreamEvent::Delta`] 开始，随后是若干
/// [`StreamEvent::ToolCall`]（本轮发起的调用），可选 [`StreamEvent::Usage`]，
/// 以 [`StreamEvent::Done`] 结束。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// 增量文本片段。
    Delta(String),
    /// 一个完整的工具调用（参数分片已由 provider 拼合）。
    ToolCall(ToolCall),
    /// 本轮用量（provider 支持时才给）。
    Usage(Usage),
    /// 流正常结束（收到 `[DONE]` / `finish_reason`）。
    Done { finish_reason: Option<String> },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_request_builder() {
        let req = ChatRequest::new("gpt-4o-mini", vec![Message::user("hi")])
            .temperature(0.5)
            .max_tokens(128)
            .streaming()
            .tools(vec![ToolDefinition {
                name: "read".into(),
                description: "读文件".into(),
                parameters: serde_json::json!({"type": "object"}),
            }]);
        assert_eq!(req.model, "gpt-4o-mini");
        assert_eq!(req.messages.len(), 1);
        assert_eq!(req.temperature, Some(0.5));
        assert_eq!(req.max_tokens, Some(128));
        assert!(req.stream);
        assert_eq!(req.tools.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn message_constructors_set_tool_fields() {
        let m = Message::user("hi");
        assert_eq!(m.role, Role::User);
        assert_eq!(m.tool_call_id, None);
        assert_eq!(m.tool_calls, None);

        let call = ToolCall {
            id: "1".into(),
            name: "read".into(),
            arguments: "{}".into(),
        };
        let a = Message::assistant_with_tool_calls("", vec![call.clone()]);
        assert_eq!(a.tool_calls, Some(vec![call]));

        let t = Message::tool_result("1", "结果");
        assert_eq!(t.role, Role::Tool);
        assert_eq!(t.tool_call_id.as_deref(), Some("1"));
    }

    #[test]
    fn tool_result_message_serializes_wire_shape() {
        let m = Message::tool_result("call_1", "ok");
        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(json["role"], "tool");
        assert_eq!(json["tool_call_id"], "call_1");
        // 纯文本消息不带 tool 字段
        let u = serde_json::to_value(Message::user("hi")).unwrap();
        assert!(u.get("tool_call_id").is_none());
        assert!(u.get("tool_calls").is_none());
    }

    #[test]
    fn tool_call_parses_arguments() {
        let call = ToolCall {
            id: "1".into(),
            name: "read".into(),
            arguments: r#"{"path":"a"}"#.into(),
        };
        assert_eq!(call.parse_arguments().unwrap()["path"], "a");
        // 空参数按空对象处理（LLM 常省略）
        let empty = ToolCall {
            id: "2".into(),
            name: "read".into(),
            arguments: "".into(),
        };
        assert_eq!(empty.parse_arguments().unwrap(), serde_json::json!({}));
        // 非法 JSON 报错
        let bad = ToolCall {
            id: "3".into(),
            name: "read".into(),
            arguments: "{oops".into(),
        };
        assert!(bad.parse_arguments().is_err());
    }

    #[test]
    fn usage_accumulate() {
        let mut total = Usage::default();
        total.accumulate(&Usage::new(10, 20));
        total.accumulate(&Usage::new(1, 2));
        assert_eq!(total, Usage::new(11, 22));
        assert_eq!(total.total_tokens, 33);
    }

    #[test]
    fn role_serializes_lowercase() {
        // wire 协议要求小写角色名
        let json = serde_json::to_string(&Role::Assistant).unwrap();
        assert_eq!(json, "\"assistant\"");
        assert_eq!(serde_json::to_string(&Role::Tool).unwrap(), "\"tool\"");
    }

    #[test]
    fn user_with_images_roundtrip() {
        let m = Message::user_with_images("看这张图", vec![ImageContent::png("aGVsbG8=")]);
        assert_eq!(m.role, Role::User);
        assert_eq!(m.images.len(), 1);
        assert_eq!(m.images[0].media_type, "image/png");
        assert_eq!(m.images[0].data_url(), "data:image/png;base64,aGVsbG8=");
        // 序列化：images 非空才出现
        let json = serde_json::to_value(&m).unwrap();
        assert!(json["images"].is_array());
        // 纯文本消息不带 images 字段
        let u = serde_json::to_value(Message::user("hi")).unwrap();
        assert!(u.get("images").is_none());
    }

    #[test]
    fn usage_roundtrip_json() {
        let json = r#"{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}"#;
        let u: Usage = serde_json::from_str(json).unwrap();
        assert_eq!(u, Usage::new(3, 4));
    }
}
