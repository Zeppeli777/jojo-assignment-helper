//! 回环地址上的作业 API。工作流状态、工具策略、卡点和工件均归共享内核管理。

mod api;
mod jobs;
mod ws;

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Body, Bytes},
    header,
};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use jojo_app::Host;
use tokio::{net::TcpListener, sync::watch, task::JoinSet, time::timeout};
use tower::Service;

use api::{ApiError, Reply};
use jobs::Hub;

pub const DEFAULT_BIND: &str = "127.0.0.1:8787";
const MAX_BODY: usize = 256 * 1024;

#[derive(Clone)]
pub struct Router {
    host: Arc<Host>,
    hub: Arc<Hub>,
    // 最后一个服务句柄释放时，终止等待人工输入的任务。卡点早已落盘。
    lifetime: watch::Sender<()>,
}

pub fn router(host: Host) -> Router {
    Router {
        host: Arc::new(host.for_offline_dashboard()),
        hub: Arc::new(Hub::default()),
        lifetime: watch::channel(()).0,
    }
}

impl Router {
    pub fn subscribers(&self) -> usize {
        self.hub.events.receiver_count()
    }

    async fn handle<B>(self, mut request: Request<B>) -> Result<Reply, ApiError>
    where
        B: Body<Data = Bytes> + Send + 'static,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        api::check_origin(request.headers())?;
        if request.uri().path() == "/ws/events" {
            return ws::upgrade(&mut request, &self.hub.events);
        }
        let (parts, body) = request.into_parts();
        let body = timeout(
            Duration::from_secs(10),
            Limited::new(body, MAX_BODY).collect(),
        )
        .await
        .map_err(|_| ApiError(StatusCode::REQUEST_TIMEOUT, "请求超时"))?
        .map_err(|_| ApiError(StatusCode::PAYLOAD_TOO_LARGE, "请求体过大或传输失败"))?
        .to_bytes();
        // 文件协议是同步的，Diff/压缩也可能耗时。留出异步线程处理审批和慢连接。
        tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(self.route(parts, body))
        })
        .await
        .map_err(|_| ApiError::INTERNAL)?
    }
}

impl<B> Service<Request<B>> for Router
where
    B: Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    type Response = Response<Full<Bytes>>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Reply, Infallible>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<B>) -> Self::Future {
        let app = self.clone();
        Box::pin(async move {
            let mut response = app.handle(req).await.unwrap_or_else(ApiError::response);
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
            response.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                header::HeaderValue::from_static("nosniff"),
            );
            Ok(response)
        })
    }
}

fn loopback(addr: SocketAddr) -> io::Result<()> {
    if !addr.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "jojo serve 仅允许回环地址",
        ));
    }
    Ok(())
}

pub async fn bind(addr: SocketAddr) -> io::Result<TcpListener> {
    loopback(addr)?;
    TcpListener::bind(addr).await
}

pub async fn serve(listener: TcpListener, app: Router) -> io::Result<()> {
    loopback(listener.local_addr()?)?;
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            incoming = listener.accept(), if connections.len() < 128 => {
                let (stream, addr) = incoming?;
                if !addr.ip().is_loopback() { continue; }
                let service = TowerToHyperService::new(app.clone());
                connections.spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(10))
                        .serve_connection(TokioIo::new(stream), service)
                        .with_upgrades()
                        .await;
                });
            }
        }
    }
}
