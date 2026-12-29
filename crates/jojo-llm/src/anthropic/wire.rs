//! Provider 通用类型与 Messages JSON 的映射。
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{ChatRequest, ChatResponse, LlmError, Role, ToolCall, Usage};

pub(super) fn request(
    req: &ChatRequest,
    default: Option<&str>,
    stream: bool,
) -> Result<Value, LlmError> {
    let model = if req.model.trim().is_empty() {
        default
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| LlmError::Config("Anthropic 请求缺少模型名".into()))?
    } else {
        req.model.as_str()
    };
    let limit = req.max_tokens.unwrap_or(4096);
    if limit == 0 {
        return Err(LlmError::Config("max_tokens 必须为正数".into()));
    }
    let mut system = vec![];
    let mut messages = vec![];
    let mut results = vec![];
    for m in &req.messages {
        if m.role == Role::System {
            if !m.content.is_empty() {
                system.push(m.content.as_str());
            }
            continue;
        }
        if m.role == Role::Tool {
            let id = m
                .tool_call_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| LlmError::Config("工具结果缺少 tool_call_id".into()))?;
            results.push(json!({"type":"tool_result", "tool_use_id":id, "content":m.content}));
            continue;
        }
        // 并行工具的全部结果必须在同一条 user 消息开头。
        if m.role == Role::Assistant && !results.is_empty() {
            messages.push(json!({"role":"user", "content":results}));
            results.clear();
        }
        let mut blocks = std::mem::take(&mut results);
        for image in &m.images {
            blocks.push(json!({"type":"image", "source":{
                "type":"base64", "media_type":image.media_type, "data":image.data_base64
            }}));
        }
        if !m.content.is_empty() {
            blocks.push(json!({"type":"text", "text":m.content}));
        }
        for call in m.tool_calls.iter().flatten() {
            let input = call.parse_arguments()?;
            if !input.is_object() || call.id.is_empty() || call.name.is_empty() {
                return Err(LlmError::Config("工具调用需要 id、名称和对象参数".into()));
            }
            blocks.push(json!({"type":"tool_use", "id":call.id, "name":call.name, "input":input}));
        }
        if !blocks.is_empty() {
            messages.push(json!({"role":m.role,"content":blocks}));
        }
    }
    if !results.is_empty() {
        messages.push(json!({"role":"user", "content":results}));
    }
    if messages.is_empty() {
        return Err(LlmError::Config("Anthropic 请求缺少消息".into()));
    }
    let mut body = json!({"model":model, "max_tokens":limit, "stream":stream});
    body["messages"] = Value::Array(messages);
    if !system.is_empty() {
        body["system"] = Value::String(system.join("\n\n"));
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(tools) = req.tools.as_ref().filter(|tools| !tools.is_empty()) {
        body["tools"] = Value::Array(tools.iter().map(|tool| json!({
            "name":tool.name, "description":tool.description, "input_schema":tool.parameters,
        })).collect());
    }
    Ok(body)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Block {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(other)]
    Other,
}

pub(super) fn tool_call(id: String, name: String, input: Value) -> Result<ToolCall, LlmError> {
    if id.is_empty() || name.is_empty() || !input.is_object() {
        return Err(LlmError::Api {
            status: 200,
            message: "Anthropic 工具调用缺少 id、名称或对象参数".into(),
        });
    }
    Ok(ToolCall {
        id,
        name,
        arguments: input.to_string(),
    })
}

#[derive(Default, Deserialize)]
pub(super) struct Tokens {
    input_tokens: Option<u32>,
    output_tokens: Option<u32>,
    cache_read_input_tokens: Option<u32>,
    cache_creation_input_tokens: Option<u32>,
}

impl Tokens {
    /// message_delta 提供累计值，缺省字段沿用 message_start 的读数。
    pub(super) fn update(&mut self, next: Self) {
        self.input_tokens = next.input_tokens.or(self.input_tokens);
        self.output_tokens = next.output_tokens.or(self.output_tokens);
        self.cache_read_input_tokens = next
            .cache_read_input_tokens
            .or(self.cache_read_input_tokens);
        self.cache_creation_input_tokens = next
            .cache_creation_input_tokens
            .or(self.cache_creation_input_tokens);
    }

    pub(super) fn usage(self) -> Usage {
        let cached = self.cache_read_input_tokens.unwrap_or_default();
        let prompt = self
            .input_tokens
            .unwrap_or_default()
            .saturating_add(cached)
            .saturating_add(self.cache_creation_input_tokens.unwrap_or_default());
        let output = self.output_tokens.unwrap_or_default();
        Usage {
            prompt_tokens: prompt,
            completion_tokens: output,
            total_tokens: prompt.saturating_add(output),
            cached_tokens: cached,
            reasoning_tokens: 0,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Response {
    content: Vec<Block>,
    stop_reason: Option<String>,
    usage: Option<Tokens>,
}

impl Response {
    pub(super) fn into_chat(self) -> Result<ChatResponse, LlmError> {
        let mut content = String::new();
        let mut tool_calls = vec![];
        for block in self.content {
            match block {
                Block::Text { text } => content.push_str(&text),
                Block::ToolUse { id, name, input } => tool_calls.push(tool_call(id, name, input)?),
                Block::Other => {}
            }
        }
        Ok(ChatResponse {
            content,
            tool_calls,
            finish_reason: self.stop_reason,
            usage: self.usage.map(Tokens::usage),
        })
    }
}
