//! OpenAiProvider、wire 协议序列化与 SSE 解析单元测试。

use serde_json::json;

use crate::{
    ChatRequest, ImageContent, LlmError, Message, Provider, StreamEvent, ToolDefinition, Usage,
};

use super::sse::{ToolCallAccumulator, events_from_chunk};
use super::wire::build_request;
use super::*;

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
        &chunk(
            r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}}"#,
        ),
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
    let body = build_request(&req, true);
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

    let body = build_request(&req, false);
    let json = serde_json::to_value(&body).unwrap();
    assert_eq!(json["stream"], false);
    assert!(json.get("stream_options").is_none());
}

#[test]
fn tool_messages_serialize_wire_shape() {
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
    let body = build_request(&req, false);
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
    let req = ChatRequest::new(
        "gpt-4o",
        vec![Message::user_with_images(
            "这是什么",
            vec![ImageContent::png("aGk=")],
        )],
    );
    let body = build_request(&req, false);
    let json = serde_json::to_value(&body).unwrap();
    let content = &json["messages"][0]["content"];
    assert!(content.is_array(), "带图片应序列化为 parts 数组");
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], "这是什么");
    assert_eq!(content[1]["type"], "image_url");
    assert_eq!(content[1]["image_url"]["url"], "data:image/png;base64,aGk=");

    // 无图片仍是字符串
    let req = ChatRequest::new("gpt-4o", vec![Message::user("纯文本")]);
    let json = serde_json::to_value(build_request(&req, false)).unwrap();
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
