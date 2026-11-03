//! SSE 流式协议集成测试：wiremock 回放（PLAN.md M0-6 / M1 工具调用）。
//!
//! 覆盖：正常流（Delta/Usage/Done）、工具调用分片累积、[DONE] 前的 usage
//! 分片、Bearer 鉴权头、429→200 重试、5xx 重试耗尽、401 不重试、非流式 complete。

use futures::StreamExt;
use jojo_llm::{
    ChatRequest, LlmError, Message, OpenAiProvider, Provider, RetryPolicy, StreamEvent, Usage,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 完整的 SSE 流：两个 Delta、finish_reason、usage-only 分片、[DONE]。
fn sse_body() -> String {
    [
        r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#,
        r#"data: {"choices":[{"delta":{"content":"，世界"}}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        r#"data: {"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}}"#,
        "data: [DONE]",
        "",
    ]
    .join("\n\n")
}

/// 带工具调用的 SSE 流：文本 + 两个调用（arguments 跨片拼接）。
fn sse_tool_body() -> String {
    [
        r#"data: {"choices":[{"delta":{"content":"我查一下"}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"read","arguments":"{\"pa"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.txt\"}"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","function":{"name":"search","arguments":"{}"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "data: [DONE]",
        "",
    ]
    .join("\n\n")
}

fn chat_req() -> ChatRequest {
    ChatRequest::new("mock-model", vec![Message::user("hi")])
}

async fn collect(
    mut stream: jojo_llm::ChatStream,
) -> (
    String,
    Vec<jojo_llm::ToolCall>,
    Option<Usage>,
    Option<String>,
) {
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut usage = None;
    let mut finish = None;
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamEvent::Delta(t) => text.push_str(&t),
            StreamEvent::ToolCall(c) => calls.push(c),
            StreamEvent::Usage(u) => usage = Some(u),
            StreamEvent::Done { finish_reason } => finish = finish_reason,
        }
    }
    (text, calls, usage, finish)
}

fn fast_retry(max_retries: u32) -> RetryPolicy {
    RetryPolicy {
        max_retries,
        base_delay: std::time::Duration::from_millis(1),
        max_delay: std::time::Duration::from_millis(2),
    }
}

#[tokio::test]
async fn stream_happy_path() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse_body()),
        )
        .mount(&server)
        .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(format!("{}/v1", server.uri()))
        .retry(fast_retry(2))
        .build()
        .unwrap();

    let (text, calls, usage, finish) = collect(p.stream(&chat_req()).await.unwrap()).await;
    assert_eq!(text, "你好，世界");
    assert!(calls.is_empty());
    assert_eq!(usage, Some(Usage::new(5, 2)));
    assert_eq!(finish.as_deref(), Some("stop"));

    // 鉴权头与请求体抽查
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        "Bearer test-key"
    );
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["messages"][0]["role"], "user");
}

#[tokio::test]
async fn stream_tool_calls_are_accumulated() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse_tool_body()),
        )
        .mount(&server)
        .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(format!("{}/v1", server.uri()))
        .retry(fast_retry(0))
        .build()
        .unwrap();

    let (text, calls, _usage, finish) = collect(p.stream(&chat_req()).await.unwrap()).await;
    assert_eq!(text, "我查一下");
    assert_eq!(finish.as_deref(), Some("tool_calls"));
    // 两个调用按 index 序拼合完整
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].id, "call_a");
    assert_eq!(calls[0].name, "read");
    assert_eq!(calls[0].arguments, r#"{"path":"a.txt"}"#);
    assert_eq!(calls[0].parse_arguments().unwrap()["path"], "a.txt");
    assert_eq!(calls[1].id, "call_b");
    assert_eq!(calls[1].name, "search");
}

#[tokio::test]
async fn complete_happy_path() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "完整回复"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 3, "completion_tokens": 4, "total_tokens": 7}
        })))
        .mount(&server)
        .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(format!("{}/v1", server.uri()))
        .retry(fast_retry(2))
        .build()
        .unwrap();

    let resp = p.complete(&chat_req()).await.unwrap();
    assert_eq!(resp.content, "完整回复");
    assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
    assert_eq!(resp.usage, Some(Usage::new(3, 4)));
}

#[tokio::test]
async fn retries_on_429_then_succeeds() {
    let server = MockServer::start().await;
    // 第一次请求 429，第二次 200
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(429).set_body_string("rate limited"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "重试后成功"}}]
        })))
        .mount(&server)
        .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(format!("{}/v1", server.uri()))
        .retry(fast_retry(3))
        .build()
        .unwrap();

    let resp = p.complete(&chat_req()).await.unwrap();
    assert_eq!(resp.content, "重试后成功");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn gives_up_after_retries_on_5xx() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(503).set_body_string("unavailable"))
        .mount(&server)
        .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(format!("{}/v1", server.uri()))
        .retry(fast_retry(1))
        .build()
        .unwrap();

    let err = p.complete(&chat_req()).await.unwrap_err();
    assert!(
        matches!(err, LlmError::Retryable { status: 503, .. }),
        "实际: {err:?}"
    );
    // 首次 + 1 次重试
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn does_not_retry_on_401() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_string("bad key"))
        .mount(&server)
        .await;

    let p = OpenAiProvider::builder("bad")
        .base_url(format!("{}/v1", server.uri()))
        .retry(fast_retry(3))
        .build()
        .unwrap();

    let err = p.complete(&chat_req()).await.unwrap_err();
    assert!(
        matches!(err, LlmError::Api { status: 401, .. }),
        "实际: {err:?}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn stream_retries_before_first_byte() {
    // 流式请求本身（拿到 200 之前）也走重试
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse_body()),
        )
        .mount(&server)
        .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(format!("{}/v1", server.uri()))
        .retry(fast_retry(2))
        .build()
        .unwrap();

    let (text, _calls, usage, finish) = collect(p.stream(&chat_req()).await.unwrap()).await;
    assert_eq!(text, "你好，世界");
    assert_eq!(usage, Some(Usage::new(5, 2)));
    assert_eq!(finish.as_deref(), Some("stop"));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn malformed_sse_chunk_surfaces_stream_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("data: {不是 json}\n\ndata: [DONE]\n\n"),
        )
        .mount(&server)
        .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(format!("{}/v1", server.uri()))
        .retry(fast_retry(0))
        .build()
        .unwrap();

    let mut stream = p.stream(&chat_req()).await.unwrap();
    let err = stream.next().await.unwrap().unwrap_err();
    assert!(matches!(err, LlmError::Stream(_)), "实际: {err:?}");
}
