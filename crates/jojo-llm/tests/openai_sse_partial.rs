//! SSE 增量解析集成测试：半包 / 乱序分片 / 流中断（PLAN.md M0-6）。
//!
//! wiremock 一次性给出整个 body，无法制造任意 TCP 分包；这里用裸 TCP 假服务器，
//! 把 SSE 正文按 3 字节一块强行写穿（不对齐事件边界、跨 `data:` 行与空行），
//! 验证 eventsource-stream 的增量缓冲 + 本模块的事件映射在真实网络分片下正确。

mod common;

use common::{read_request, spawn_once, split_bytes, write_body_chunks, write_head};
use futures::StreamExt;
use jojo_llm::{
    ChatRequest, LlmError, Message, OpenAiProvider, Provider, RetryPolicy, StreamEvent, Usage,
};
use std::time::Duration;

const SSE_BODY: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n\
     data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n\
     data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
     data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2,\"total_tokens\":7}}\n\n\
     data: [DONE]\n\n";

fn chat_req() -> ChatRequest {
    ChatRequest::new("mock-model", vec![Message::user("hi")])
}

async fn collect(mut stream: jojo_llm::ChatStream) -> (String, Option<Usage>, Option<String>) {
    let mut text = String::new();
    let mut usage = None;
    let mut finish = None;
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamEvent::Delta(t) => text.push_str(&t),
            StreamEvent::ToolCall(_) => {}
            StreamEvent::Usage(u) => usage = Some(u),
            StreamEvent::Done { finish_reason } => finish = finish_reason,
        }
    }
    (text, usage, finish)
}

/// 把 SSE 正文按 3 字节一块写穿：分片横跨 `data:` 前缀、JSON 内部、事件边界。
#[tokio::test]
async fn half_packet_and_out_of_order_chunks() {
    let chunks = split_bytes(SSE_BODY, 3);
    let base = spawn_once(move |mut socket| async move {
        read_request(&mut socket).await;
        write_head(&mut socket, "HTTP/1.1 200 OK").await;
        write_body_chunks(&mut socket, &chunks, Duration::from_millis(2)).await;
    })
    .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(&base)
        .retry(RetryPolicy::none())
        .build()
        .unwrap();

    let (text, usage, finish) = collect(p.stream(&chat_req()).await.unwrap()).await;
    assert_eq!(text, "Hello world");
    assert_eq!(usage, Some(Usage::new(5, 2)));
    assert_eq!(finish.as_deref(), Some("stop"));
}

/// 每个字节一块——最极端的分片。
#[tokio::test]
async fn one_byte_chunks() {
    let chunks = split_bytes(SSE_BODY, 1);
    let base = spawn_once(move |mut socket| async move {
        read_request(&mut socket).await;
        write_head(&mut socket, "HTTP/1.1 200 OK").await;
        write_body_chunks(&mut socket, &chunks, Duration::ZERO).await;
    })
    .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(&base)
        .retry(RetryPolicy::none())
        .build()
        .unwrap();

    let (text, _, _) = collect(p.stream(&chat_req()).await.unwrap()).await;
    assert_eq!(text, "Hello world");
}

/// 整个 body 一次写完（一个 TCP 段里塞多个 SSE 事件）。
#[tokio::test]
async fn whole_body_in_one_chunk() {
    let chunks = vec![SSE_BODY.as_bytes().to_vec()];
    let base = spawn_once(move |mut socket| async move {
        read_request(&mut socket).await;
        write_head(&mut socket, "HTTP/1.1 200 OK").await;
        write_body_chunks(&mut socket, &chunks, Duration::ZERO).await;
    })
    .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(&base)
        .retry(RetryPolicy::none())
        .build()
        .unwrap();

    let (text, _, _) = collect(p.stream(&chat_req()).await.unwrap()).await;
    assert_eq!(text, "Hello world");
}

/// 流在 [DONE] 之前被掐断 → 报错上抛（PLAN.md M0-4 简单策略）。
#[tokio::test]
async fn premature_eof_is_error() {
    let partial = "data: {\"choices\":[{\"delta\":{\"content\":\"半句话\"}}]}\n\n";
    let chunks = vec![partial.as_bytes().to_vec()];
    let base = spawn_once(move |mut socket| async move {
        read_request(&mut socket).await;
        write_head(&mut socket, "HTTP/1.1 200 OK").await;
        write_body_chunks(&mut socket, &chunks, Duration::ZERO).await;
        // 不写 [DONE]，直接关闭连接
    })
    .await;

    let p = OpenAiProvider::builder("test-key")
        .base_url(&base)
        .retry(RetryPolicy::none())
        .build()
        .unwrap();

    let mut stream = p.stream(&chat_req()).await.unwrap();
    // 第一个事件正常到达
    assert!(matches!(
        stream.next().await.unwrap().unwrap(),
        StreamEvent::Delta(t) if t == "半句话"
    ));
    // 随后流中断：要么直接是 Err，要么先耗尽再 Err
    let mut saw_error = false;
    while let Some(ev) = stream.next().await {
        if let Err(e) = ev {
            assert!(matches!(e, LlmError::Stream(_)), "实际: {e:?}");
            saw_error = true;
            break;
        }
    }
    assert!(saw_error, "流在 [DONE] 前结束必须报错");
}
