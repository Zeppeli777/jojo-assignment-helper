//! 集成测试共享的裸 TCP HTTP 假服务器。
//!
//! wiremock 无法控制 TCP 分包粒度，SSE 的半包 / 乱序分片测试在这里做：
//! 每个 `chunk` 一次 `write_all` + flush，模拟任意字节边界的分片。

#![allow(dead_code)]

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// 启动一次性假服务器：accept 一个连接，把控制权交给 `respond`。
/// 返回形如 `http://127.0.0.1:<port>` 的 base URL。
pub async fn spawn_once<F, Fut>(respond: F) -> String
where
    F: FnOnce(TcpStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定本地端口失败");
    let addr = listener.local_addr().expect("取本地地址失败");
    tokio::spawn(async move {
        if let Ok((socket, _)) = listener.accept().await {
            respond(socket).await;
        }
    });
    format!("http://{addr}")
}

/// 读完整请求（头 + body）。
///
/// 必须把 body 也读完：否则服务器提前关闭连接时，接收缓冲区里未读的请求数据
/// 会让 OS 发 RST 而不是 FIN，客户端会丢掉已经收到的响应 body（经典竞态）。
pub async fn read_request(socket: &mut TcpStream) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    // 按 Content-Length 读掉 body
    let head = String::from_utf8_lossy(&buf).to_lowercase();
    let content_length = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let body_start = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
        .unwrap_or(buf.len());
    let mut remaining = content_length.saturating_sub(buf.len() - body_start);
    while remaining > 0 {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        remaining -= n.min(remaining);
    }
}

/// 写 HTTP 响应头。`Connection: close` 让 body 以连接关闭为结束标志，
/// 这样测试可以完全控制 body 的字节分片。
pub async fn write_head(socket: &mut TcpStream, status_line: &str) {
    let head = format!(
        "{status_line}\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n"
    );
    socket
        .write_all(head.as_bytes())
        .await
        .expect("写响应头失败");
    socket.flush().await.expect("flush 失败");
}

/// 按给定分片逐块写 body（每块一次 write_all + flush，块间可选延时），
/// 模拟半包 / 乱序分片。
pub async fn write_body_chunks(socket: &mut TcpStream, chunks: &[Vec<u8>], gap: Duration) {
    for chunk in chunks {
        socket.write_all(chunk).await.expect("写 body 分片失败");
        socket.flush().await.expect("flush 失败");
        if !gap.is_zero() {
            tokio::time::sleep(gap).await;
        }
    }
}

/// 把字符串按 `size` 字节切成块（故意不对齐 SSE 事件边界）。
pub fn split_bytes(s: &str, size: usize) -> Vec<Vec<u8>> {
    s.as_bytes().chunks(size).map(<[u8]>::to_vec).collect()
}
