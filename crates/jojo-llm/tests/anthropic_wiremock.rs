//! 只请求环回地址。wiremock 验证原生协议与跨事件 JSON 分片。
//! 另用已有的 TCP 替身在 UTF-8、换行和字段内部拆包。
mod common;

use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use jojo_llm::{
    AnthropicProvider, ChatRequest, ChatResponse, ImageContent, LlmError, Message, Provider,
    RetryPolicy, StreamEvent, ToolCall, ToolDefinition, Usage,
};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn provider(base: &str) -> AnthropicProvider {
    AnthropicProvider::builder("test-only-key")
        .base_url(base)
        .default_model("offline-model")
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

fn req() -> ChatRequest {
    ChatRequest::new("", vec![Message::user("实验")])
}

fn messages(stream: bool) -> wiremock::MockBuilder {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "test-only-key"))
        .and(header("anthropic-version", "2023-06-01"))
        .and(body_partial_json(json!({"stream":stream})))
}

fn response() -> Value {
    json!({
        "type":"message","role":"assistant",
        "content":[
            {"type":"text","text":"查"},
            {"type":"text","text":"看结果"},
            {"type":"tool_use","id":"a","name":"read","input":{"path":"实验.md"}},
            {"type":"tool_use","id":"b","name":"list","input":{}}
        ],
        "stop_reason":"tool_use",
        "usage":{"input_tokens":5,"output_tokens":11,"cache_read_input_tokens":7,"cache_creation_input_tokens":3}
    })
}

fn expected() -> ChatResponse {
    ChatResponse {
        content: "查看结果".into(),
        tool_calls: vec![
            ToolCall {
                id: "a".into(),
                name: "read".into(),
                arguments: r#"{"path":"实验.md"}"#.into(),
            },
            ToolCall {
                id: "b".into(),
                name: "list".into(),
                arguments: "{}".into(),
            },
        ],
        finish_reason: Some("tool_use".into()),
        usage: Some(Usage {
            cached_tokens: 7,
            ..Usage::new(15, 11)
        }),
    }
}

fn stream_body(events: impl IntoIterator<Item = Value>) -> String {
    events
        .into_iter()
        .map(|event| {
            format!(
                "event: {}\r\ndata: {event}\r\n\r\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

fn fragments() -> Vec<Value> {
    vec![
        json!({"type":"message_start","message":{"usage":{"input_tokens":5,"output_tokens":1,"cache_read_input_tokens":7,"cache_creation_input_tokens":3}}}),
        json!({"type":"ping"}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"查"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"看结果"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"future_event","note":"应忽略"}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"a","name":"read","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"pa"}}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"b","name":"list","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"th\":\"实"}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"验.md\"}"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{},"usage":{"output_tokens":9}}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":11}}),
        json!({"type":"message_stop"}),
    ]
}

async fn check_stream(provider: &AnthropicProvider) {
    let events: Vec<_> = provider
        .stream(&req())
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let response = expected();
    assert_eq!(
        events,
        vec![
            StreamEvent::Delta("查".into()),
            StreamEvent::Delta("看结果".into()),
            StreamEvent::ToolCall(response.tool_calls[0].clone()),
            StreamEvent::ToolCall(response.tool_calls[1].clone()),
            StreamEvent::Usage(response.usage.unwrap()),
            StreamEvent::Done {
                finish_reason: response.finish_reason
            }
        ]
    );
}

#[tokio::test]
async fn complete_and_sse_agree_with_interleaved_tool_fragments_and_cumulative_usage() {
    let mock = MockServer::start().await;
    messages(false)
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&mock)
        .await;
    messages(true)
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(stream_body(fragments())),
        )
        .expect(1)
        .mount(&mock)
        .await;
    let provider = provider(&format!("{}/v1/", mock.uri()));
    assert!(!format!("{provider:?}").contains("test-only-key"));
    assert_eq!(
        provider.complete(&req().streaming()).await.unwrap(),
        expected()
    );
    check_stream(&provider).await;
    for request in mock.received_requests().await.unwrap() {
        let body: Value = request.body_json().unwrap();
        assert_eq!(body["model"], "offline-model");
        assert_eq!(body["max_tokens"], 4096);
        assert!(!request.headers.contains_key("authorization"));
        for key in ["system", "tools", "temperature", "stream_options"] {
            assert!(body.get(key).is_none());
        }
    }
}

#[tokio::test]
async fn system_images_and_parallel_results_use_native_blocks() {
    let mock = MockServer::start().await;
    messages(false)
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&mock)
        .await;
    let provider = provider(&mock.uri());
    let history = vec![
        Message::system("教练"),
        Message::system("用中文"),
        Message::user_with_images("分析", vec![ImageContent::png("AQID")]),
        Message::assistant_with_tool_calls("", expected().tool_calls),
        Message::tool_result("a", "实验数据"),
        Message::tool_result("b", "清单"),
        Message::user("继续"),
    ];
    let request = ChatRequest::new("specified", history)
        .temperature(0.5)
        .max_tokens(321)
        .tools(vec![ToolDefinition {
            name: "read".into(),
            description: "读".into(),
            parameters: json!({"type":"object"}),
        }]);
    provider.complete(&request).await.unwrap();
    let body: Value = mock.received_requests().await.unwrap()[0]
        .body_json()
        .unwrap();
    assert_eq!(
        body,
        json!({
            "model":"specified","max_tokens":321,"stream":false,"temperature":0.5,
            "system":"教练\n\n用中文",
            "messages":[
                {"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AQID"}},{"type":"text","text":"分析"}]},
                {"role":"assistant","content":[{"type":"tool_use","id":"a","name":"read","input":{"path":"实验.md"}},{"type":"tool_use","id":"b","name":"list","input":{}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"实验数据"},{"type":"tool_result","tool_use_id":"b","content":"清单"},{"type":"text","text":"继续"}]},
            ],
            "tools":[{"name":"read","description":"读","input_schema":{"type":"object"}}]
        })
    );
}

#[tokio::test]
async fn tcp_splits_inside_utf8_json_and_sse_boundaries() {
    let body = stream_body(fragments());
    let start = body.find('查').unwrap();
    let mut chunks = common::split_bytes(&body[..start], 13);
    chunks.extend(common::split_bytes(&body[start..], 1).into_iter().take(3));
    chunks.extend(common::split_bytes(&body[start + 3..], 19));
    let base = common::spawn_once(move |mut socket| async move {
        common::read_request(&mut socket).await;
        common::write_head(&mut socket, "HTTP/1.1 200 OK").await;
        common::write_body_chunks(&mut socket, &chunks, Duration::from_millis(1)).await;
    })
    .await;
    check_stream(&provider(&base)).await;
}

#[tokio::test]
async fn text_reaches_the_caller_before_the_server_can_finish() {
    let (ack, notified) = tokio::sync::oneshot::channel();
    let base = common::spawn_once(move |mut socket| async move {
        common::read_request(&mut socket).await;
        common::write_head(&mut socket, "HTTP/1.1 200 OK").await;
        let first = stream_body([
            json!({"type":"message_start","message":{"usage":{"input_tokens":2}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"第一段"}}),
        ]);
        common::write_body_chunks(&mut socket, &[first.into_bytes()],Duration::ZERO).await;
        // 先让消费方拿到实际增量，否则就无法进入收尾分支。
        if notified.await.is_err() { return; }
        let end = stream_body([
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}),
            json!({"type":"message_stop"}),
        ]);
        common::write_body_chunks(&mut socket, &[end.into_bytes()],Duration::ZERO).await;
    }).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut stream = provider(&base).stream(&req()).await.unwrap();
        assert_eq!(
            stream.next().await.unwrap().unwrap(),
            StreamEvent::Delta("第一段".into())
        );
        ack.send(()).unwrap();
        let rest: Vec<_> = stream.try_collect().await.unwrap();
        assert_eq!(
            rest,
            vec![
                StreamEvent::Usage(Usage::new(2, 5)),
                StreamEvent::Done {
                    finish_reason: Some("end_turn".into())
                }
            ]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn malformed_and_truncated_streams_do_not_release_tools_or_signal_success() {
    let events = fragments();
    for (end, extra) in [
        (
            0,
            stream_body([json!({"type":"error","error":{"message":"overloaded"}})]),
        ),
        (4, "data: broken\n\n".to_string()),
        (
            5,
            stream_body([json!({"type":"content_block_stop","index":0})]),
        ),
        (7, stream_body([json!({"type":"message_stop"})])),
        (
            8,
            stream_body([json!({"type":"content_block_stop","index":1})]),
        ),
        (15, String::new()),
    ] {
        let mock = MockServer::start().await;
        let body = stream_body(events[..end].iter().cloned()) + &extra;
        messages(true)
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .expect(1)
            .mount(&mock)
            .await;
        let mut stream = provider(&mock.uri()).stream(&req()).await.unwrap();
        loop {
            match stream.next().await {
                Some(Ok(StreamEvent::Delta(_))) => {}
                Some(Err(LlmError::Stream(_))) => break,
                other => panic!("unexpected event at {end}: {other:?}"),
            }
        }
        assert!(stream.next().await.is_none());
    }
}

#[tokio::test]
async fn retries_only_transient_http_errors_and_never_follows_redirects() {
    for (code, count) in [(429, 2), (529, 2), (401, 1), (307, 1)] {
        let mock = MockServer::start().await;
        messages(false)
            .respond_with(
                ResponseTemplate::new(code)
                    .insert_header("location", "/unexpected")
                    .set_body_string("error test-only-key"),
            )
            .expect(count)
            .mount(&mock)
            .await;
        let provider = AnthropicProvider::builder("test-only-key")
            .base_url(mock.uri())
            .default_model("offline-model")
            .retry(RetryPolicy {
                max_retries: 1,
                ..RetryPolicy::none()
            })
            .build()
            .unwrap();
        let err = provider.complete(&req()).await.unwrap_err();
        assert!(
            matches!(err, LlmError::Api { status, .. } | LlmError::Retryable { status, .. }
            if status == code),
            "HTTP {code}: {err:?}"
        );
        assert_eq!(err.is_retryable(), count == 2, "{err:?}");
        assert!(!err.to_string().contains("test-only-key"));
        assert_eq!(
            mock.received_requests().await.unwrap().len(),
            count as usize
        );
    }
}

#[tokio::test]
async fn retries_before_stream_start_but_never_after_a_delta() {
    for interrupted in [false, true] {
        let mock = MockServer::start().await;
        let body = if interrupted {
            stream_body(fragments().into_iter().take(4))
        } else {
            stream_body(fragments())
        };
        messages(true)
            .respond_with(ResponseTemplate::new(429))
            .up_to_n_times(1)
            .expect(1)
            .mount(&mock)
            .await;
        messages(true)
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .expect(1)
            .mount(&mock)
            .await;
        let client = AnthropicProvider::builder("test-only-key")
            .base_url(mock.uri())
            .default_model("offline-model")
            .retry(RetryPolicy {
                max_retries: 2,
                ..RetryPolicy::none()
            })
            .build()
            .unwrap();
        if interrupted {
            let mut stream = client.stream(&req()).await.unwrap();
            for text in ["查", "看结果"] {
                assert_eq!(
                    stream.next().await.unwrap().unwrap(),
                    StreamEvent::Delta(text.into())
                );
            }
            assert!(matches!(
                stream.next().await,
                Some(Err(LlmError::Stream(_)))
            ));
            assert!(stream.next().await.is_none());
        } else {
            check_stream(&client).await;
        }
        assert_eq!(mock.received_requests().await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn invalid_configuration_and_arguments_fail_before_transport() {
    for key in ["", "   ", "bad\nheader"] {
        assert!(AnthropicProvider::new(key).is_err());
    }
    let mock = MockServer::start().await;
    let provider = AnthropicProvider::builder("test-only-key")
        .base_url(mock.uri())
        .build()
        .unwrap();
    assert!(matches!(
        provider.complete(&req()).await,
        Err(LlmError::Config(_))
    ));
    for args in ["[1,2]", "{", "false"] {
        let call = ToolCall {
            id: "bad".into(),
            name: "x".into(),
            arguments: args.into(),
        };
        let request = ChatRequest::new(
            "specified",
            vec![
                Message::user("hi"),
                Message::assistant_with_tool_calls("", vec![call]),
            ],
        );
        assert!(provider.stream(&request).await.is_err());
    }
    assert!(mock.received_requests().await.unwrap().is_empty());
}
