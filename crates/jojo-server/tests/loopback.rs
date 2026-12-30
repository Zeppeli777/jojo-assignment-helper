//! 独立 TCP 客户端，实际进行 HTTP Upgrade、掩码控制帧、推送与断连。
use std::{net::SocketAddr, time::Duration};

use jojo_app::Host;
use jojo_llm::MockProvider;
use jojo_server::{Router, bind, router, serve};
use reqwest::Client;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    task::JoinHandle,
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(8);

struct Local {
    addr: SocketAddr,
    client: Client,
    app: Router,
    server: JoinHandle<std::io::Result<()>>,
    _dir: tempfile::TempDir,
}

impl Local {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = [
            "计划草稿",
            "实验报告\n旧结果\n",
            "VERDICT: REVISE: 补全结果",
            "实验报告\n新结果\n",
            "VERDICT: PASS",
        ];
        let host = Host::offline(
            dir.path(),
            MockProvider::with_replies("mock", script.into_iter().map(String::from).collect()),
        );
        let app = router(host);
        let listener = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, app.clone()));
        Self {
            addr,
            app,
            server,
            _dir: dir,
            client: Client::builder().no_proxy().timeout(WAIT).build().unwrap(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}/api/{path}", self.addr)
    }
    async fn get(&self, path: &str) -> Value {
        self.client
            .get(self.url(path))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    async fn post(&self, path: &str, body: Value) -> u16 {
        self.client
            .post(self.url(path))
            .json(&body)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }
    async fn resolve(&self, action: &str) -> String {
        let ticket = &self.get("approvals").await[0];
        let path = format!("approvals/{}/resolve", ticket["id"].as_str().unwrap());
        assert_eq!(self.post(&path, json!({"action":action})).await, 200);
        ticket["node"].as_str().unwrap().to_owned()
    }
    async fn clients(&self, n: usize) {
        timeout(WAIT, async {
            while self.app.subscribers() != n {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("连接未释放");
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.server.abort();
    }
}

struct Ws(BufReader<TcpStream>);

impl Ws {
    async fn connect(addr: SocketAddr) -> Self {
        let mut stream = BufReader::new(TcpStream::connect(addr).await.unwrap());
        let headers = format!(
            "GET /ws/events HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await.unwrap();
        let mut result = String::new();
        timeout(WAIT, async {
            while !result.ends_with("\r\n\r\n") {
                assert!(stream.read_line(&mut result).await.unwrap() > 0);
            }
        })
        .await
        .unwrap();
        assert!(result.starts_with("HTTP/1.1 101"), "{result}");
        assert!(result.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
        Self(stream)
    }

    async fn frame(&mut self) -> (u8, Vec<u8>) {
        timeout(WAIT, async {
            let opcode = self.0.read_u8().await.unwrap();
            assert_eq!(opcode & 0xf0, 128);
            let len = self.0.read_u8().await.unwrap();
            assert!(len < 128);
            let n = match len {
                126 => self.0.read_u16().await.unwrap() as usize,
                127 => self.0.read_u64().await.unwrap() as usize,
                _ => len as usize,
            };
            assert!(n < 65536);
            let mut bytes = vec![0; n];
            self.0.read_exact(&mut bytes).await.unwrap();
            (opcode & 15, bytes)
        })
        .await
        .expect("WS 读取超时")
    }

    async fn until(&mut self, kind: &str, seen: &mut Vec<String>) {
        for _ in 0..200 {
            let (op, bytes) = self.frame().await;
            assert_eq!(op, 1);
            let event: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(event["timestamp"].is_u64());
            assert_eq!(event["workflow_id"], "lab");
            assert!(!event.to_string().contains("不广播的原文"));
            let tag = event["type"].as_str().unwrap();
            seen.push(tag.into());
            if tag == kind {
                return;
            }
        }
        panic!("未收到 {kind}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_workflow_revisions_and_live_events() {
    let local = Local::start().await;
    let mut ws = Ws::connect(local.addr).await;
    let mut other = Ws::connect(local.addr).await;
    local.clients(2).await;
    assert_eq!(
        local
            .post("workflows", json!({"id":"lab","source":"不广播的原文"}))
            .await,
        202
    );
    let mut seen = Vec::new();
    ws.until("approval:requested", &mut seen).await;
    assert!(seen.iter().any(|tag| tag == "agent:finished"));
    other.until("approval:requested", &mut Vec::new()).await;
    drop(other);
    local.clients(1).await;
    assert_eq!(local.get("workflows").await[0]["paused"], true);
    assert_eq!(local.resolve("reject").await, "plan");
    ws.until("workflow:paused", &mut seen).await;
    assert_eq!(local.post("workflows/lab/resume", json!({})).await, 202);
    for node in ["plan", "review", "review"] {
        ws.until("approval:requested", &mut seen).await;
        assert_eq!(local.resolve("approve").await, node);
    }
    ws.until("workflow:completed", &mut seen).await;
    for tag in [
        "workflow:state",
        "node:state",
        "agent:state",
        "agent:token",
        "agent:finished",
        "approval:resolved",
    ] {
        assert!(seen.iter().any(|s| s == tag), "未收到 {tag}");
    }
    let detail = local.get("workflows/lab").await;
    assert_eq!(detail["meta"]["phase"], "archived");
    assert_eq!(detail["meta"]["revision"], 1);
    assert_eq!(detail["running"], false);
    let get = |suffix: &str| {
        local
            .client
            .get(local.url(&format!("workflows/lab/{suffix}")))
    };
    let text = get("artifacts/report")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text.contains("新结果"));
    assert_eq!(
        local
            .get("workflows/lab/artifacts/report/diff?from=1&to=2")
            .await["added"],
        1
    );
    assert!(
        get("report.docx")
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .starts_with(b"PK")
    );
    assert_eq!(local.get("approvals").await, json!([]));
    ws.0.write_all(&[0x88, 0x82, 1, 2, 3, 4, 3 ^ 1, 232 ^ 2])
        .await
        .unwrap();
    assert_eq!(ws.frame().await, (8, vec![3, 232]));
    local.clients(0).await;
}

#[tokio::test]
async fn invalid_frames_and_handshakes_do_not_disturb_other_clients() {
    let local = Local::start().await;
    let raw = || local.client.get(format!("http://{}/ws/events", local.addr));
    let invalid = raw()
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Key", "invalid")
        .header("Sec-WebSocket-Version", "13")
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 400);
    assert_eq!(
        raw()
            .header("Origin", "http://outside.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let mut ws = Ws::connect(local.addr).await;
    for (frame, code) in [
        (vec![0x89, 0], 1002u16),
        (vec![0x89, 0xfe], 1002),
        (vec![0x81, 0x80, 0, 0, 0, 0], 1003),
        (vec![0x88, 0x81, 0, 0, 0, 0, 0], 1002),
        (vec![0x88, 0x83, 0, 0, 0, 0, 3, 232, 0xff], 1007),
    ] {
        let mut bad = Ws::connect(local.addr).await;
        bad.0.write_all(&frame).await.unwrap();
        assert_eq!(bad.frame().await, (8, code.to_be_bytes().to_vec()));
    }
    local.clients(1).await;
    ws.0.write_all(&[0x89, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2])
        .await
        .unwrap();
    assert_eq!(ws.frame().await, (10, b"hi".to_vec()));
    drop(ws);
    local.clients(0).await;
    let (first, second) = tokio::join!(
        local.post("workflows", json!({"id":"../lab","source":"x"})),
        local.post("workflows", json!({"id":"lab","source":""}))
    );
    assert_eq!((first, second), (400, 400));
    assert_eq!(local.get("workflows").await, json!([]));
}
