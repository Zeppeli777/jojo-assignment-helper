//! 仅用于服务端推送的 WebSocket。客户端只可发送 RFC 6455 控制帧，审批走 HTTP。
use std::{io, sync::Arc, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use http::{Method, Request, Response, StatusCode, Version, header};
use http_body_util::Full;
use hyper_util::rt::TokioIo;
use jojo_kernel::approval::now_ms;
use serde_json::json;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::broadcast,
    time::{interval, timeout},
};

use crate::api::{ApiError, Reply};

const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

pub fn upgrade<B>(
    request: &mut Request<B>,
    events: &broadcast::Sender<Arc<str>>,
) -> Result<Reply, ApiError> {
    if request.method() != Method::GET {
        return Err(ApiError::METHOD);
    }
    let h = request.headers();
    let upgrade = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|s| s.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|s| s.trim().eq_ignore_ascii_case("upgrade"));
    let key = h.get(header::SEC_WEBSOCKET_KEY).ok_or(ApiError::BAD)?;
    if request.version() != Version::HTTP_11
        || !upgrade
        || !h
            .get(header::UPGRADE)
            .is_some_and(|s| s.as_bytes().eq_ignore_ascii_case(b"websocket"))
        || !h
            .get(header::SEC_WEBSOCKET_VERSION)
            .is_some_and(|s| s == "13")
        || h.get_all(header::SEC_WEBSOCKET_KEY).iter().count() != 1
        || key.len() != 24
        || !STANDARD.decode(key).is_ok_and(|k| k.len() == 16)
    {
        return Err(ApiError::BAD);
    }
    if events.receiver_count() >= 64 {
        return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, "事件连接已满"));
    }
    // RFC 6455 §4.2.2 的握手摘要，仅用于协议识别，不作为鉴权。
    let mut hash = sha1_smol::Sha1::from(key.as_bytes());
    hash.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let accept = STANDARD.encode(hash.digest().bytes());
    let upgraded = hyper::upgrade::on(request);
    // 在返回 101 之前订阅，首个事件不依赖任务调度顺序。
    let rx = events.subscribe();
    tokio::spawn(async move {
        if let Ok(Ok(socket)) = timeout(Duration::from_secs(5), upgraded).await {
            let _ = push(TokioIo::new(socket), rx).await;
        }
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_ACCEPT, accept)
        .body(Full::default())
        .map_err(|_| ApiError::INTERNAL)
}

async fn send(
    writer: &mut (impl AsyncWrite + Unpin),
    opcode: u8,
    payload: &[u8],
) -> io::Result<()> {
    let mut frame = Vec::with_capacity(10 + payload.len());
    frame.push(0x80 | opcode);
    match payload.len() {
        n @ 0..=125 => frame.push(n as u8),
        n @ 126..=65535 => {
            frame.push(126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(payload);
    timeout(Duration::from_secs(5), writer.write_all(&frame)).await?
}

async fn control(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<(u8, Vec<u8>)> {
    let close = |code: u16| Ok((CLOSE, code.to_be_bytes().to_vec()));
    let mut h = [0; 2];
    reader.read_exact(&mut h).await?;
    let opcode = h[0] & 15;
    let len = (h[1] & 127) as usize;
    if h[0] & 0xf0 != 0x80 || h[1] & 128 == 0 {
        return close(1002);
    }
    if len > 125 {
        return close(1002);
    }
    // Windows 在仍有未读数据时关闭 socket 会发 RST。先读完有界的小帧再回关闭码。
    let mut mask = [0; 4];
    reader.read_exact(&mut mask).await?;
    let mut payload = vec![0; len];
    reader.read_exact(&mut payload).await?;
    if matches!(opcode, 1 | 2) {
        return close(1003);
    }
    if !matches!(opcode, CLOSE | PING | PONG) {
        return close(1002);
    }
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    if opcode == CLOSE && len != 0 {
        if len == 1
            || !matches!(u16::from_be_bytes([payload[0],payload[1]]),1000..=1003|1007..=1014|3000..=4999)
        {
            return close(1002);
        }
        if std::str::from_utf8(&payload[2..]).is_err() {
            return close(1007);
        }
    }
    Ok((opcode, payload))
}

async fn push(
    socket: impl AsyncRead + AsyncWrite,
    mut rx: broadcast::Receiver<Arc<str>>,
) -> io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(socket);
    let mut heartbeat = interval(Duration::from_secs(20));
    heartbeat.tick().await;
    let mut awaiting_pong = false;
    loop {
        // 事件或心跳先到时保留读进度，避免分段控制帧在 select! 取消时丢字节。
        let incoming = control(&mut reader);
        tokio::pin!(incoming);
        loop {
            tokio::select! {
                result = &mut incoming => {
                    let (opcode,payload) = result?;
                    match opcode {
                        PING => send(&mut writer,PONG,&payload).await?,
                        PONG => awaiting_pong = false,
                        _ => return send(&mut writer,CLOSE,&payload).await,
                    }
                    break;
                }
                _ = heartbeat.tick() => {
                    if awaiting_pong {return send(&mut writer,CLOSE,&1001u16.to_be_bytes()).await;}
                    send(&mut writer,PING,b"").await?;
                    awaiting_pong = true;
                }
                event = rx.recv() => {
                    let message = match event {
                        Ok(text) => text,
                        Err(broadcast::error::RecvError::Lagged(n)) => json!({
                            "type":"stream:lagged","timestamp":now_ms(),"workflow_id":null,"data":{"skipped":n}
                        }).to_string().into(),
                        Err(broadcast::error::RecvError::Closed) => return send(&mut writer,CLOSE,&1001u16.to_be_bytes()).await,
                    };
                    send(&mut writer,1,message.as_bytes()).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lag_notifies_the_client_then_resumes_and_closes_with_the_bus() {
        let (tx, rx) = broadcast::channel(1);
        tx.send(Arc::<str>::from("lost")).unwrap();
        tx.send(Arc::<str>::from("last")).unwrap();
        drop(tx);
        let (socket, mut peer) = tokio::io::duplex(1024);
        timeout(Duration::from_secs(2), push(socket, rx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(peer.read_u8().await.unwrap(), 0x81);
        let mut first = vec![0; peer.read_u8().await.unwrap() as usize];
        peer.read_exact(&mut first).await.unwrap();
        let event: serde_json::Value = serde_json::from_slice(&first).unwrap();
        assert_eq!(event["type"], "stream:lagged");
        assert_eq!(event["data"]["skipped"], 1);
        let mut rest = Vec::new();
        peer.read_to_end(&mut rest).await.unwrap();
        assert_eq!(&rest, b"\x81\x04last\x88\x02\x03\xe9");
    }
}
