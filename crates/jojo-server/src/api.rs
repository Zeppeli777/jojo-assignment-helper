use std::net::IpAddr;

use http::{HeaderMap, Method, Response, StatusCode, header, request::Parts, uri::Authority};
use http_body_util::Full;
use hyper::body::Bytes;
use jojo_app::{
    ArtifactRef, ArtifactStore,
    work::{WorkCommand, artifact_docx},
};
use jojo_kernel::ArtifactError;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use crate::Router;

pub(crate) type Reply = Response<Full<Bytes>>;
type Result<T> = std::result::Result<T, ApiError>;

#[derive(Debug)]
pub(crate) struct ApiError(pub StatusCode, pub &'static str);

impl ApiError {
    pub const BAD: Self = Self(StatusCode::BAD_REQUEST, "请求参数无效");
    pub const NOT_FOUND: Self = Self(StatusCode::NOT_FOUND, "作业、工件或版本不存在");
    pub const INTERNAL: Self = Self(StatusCode::INTERNAL_SERVER_ERROR, "处理请求失败");
    pub const CONFLICT: Self = Self(StatusCode::CONFLICT, "作业已存在、正在运行或无法恢复");
    pub const METHOD: Self = Self(StatusCode::METHOD_NOT_ALLOWED, "请求方法不支持");
    const FORBIDDEN: Self = Self(StatusCode::FORBIDDEN, "仅允许本机同源请求");
    const INVALID: Self = Self(StatusCode::UNPROCESSABLE_ENTITY, "无法读取此作业或工件");

    pub fn response(self) -> Reply {
        json_response(self.0, json!({"error":self.1}))
    }
}

impl From<ArtifactError> for ApiError {
    fn from(err: ArtifactError) -> Self {
        match err {
            ArtifactError::NotFound { .. } => Self::NOT_FOUND,
            ArtifactError::Exists { .. } => Self::CONFLICT,
            ArtifactError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                Self::FORBIDDEN
            }
            _ => Self::INVALID,
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        err.downcast::<ArtifactError>()
            .map(Into::into)
            .unwrap_or(Self::CONFLICT)
    }
}

fn json_response(code: StatusCode, value: impl Serialize) -> Reply {
    let mut response = Response::new(Full::from(serde_json::to_vec(&value).expect("JSON 响应")));
    *response.status_mut() = code;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

/// 浏览器的同源校验也用于 WS 握手。拒绝 DNS 重绑定、跨站表单与多值 Host/Origin。
pub(crate) fn check_origin(headers: &HeaderMap) -> Result<()> {
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .ok_or(ApiError::FORBIDDEN)?;
    let authority: Authority = host.parse().map_err(|_| ApiError::FORBIDDEN)?;
    let name = authority.host().trim_matches(['[', ']']);
    let local = name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !local
        || host.contains('@')
        || headers.get_all(header::HOST).iter().count() != 1
        || headers.get_all(header::ORIGIN).iter().count() > 1
        || headers
            .get(header::ORIGIN)
            .is_some_and(|o| o.as_bytes() != format!("http://{host}").as_bytes())
        || headers
            .get("sec-fetch-site")
            .is_some_and(|s| s != "same-origin" && s != "none")
    {
        return Err(ApiError::FORBIDDEN);
    }
    Ok(())
}

fn decode(segment: &str) -> Result<String> {
    for (i, b) in segment.bytes().enumerate() {
        if b == b'%'
            && !segment
                .as_bytes()
                .get(i + 1..i + 3)
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        {
            return Err(ApiError::BAD);
        }
    }
    let value = percent_decode_str(segment)
        .decode_utf8()
        .map_err(|_| ApiError::BAD)?;
    ArtifactStore::validate_id(&value).map_err(|_| ApiError::BAD)?;
    Ok(value.into_owned())
}

fn artifacts(files: &[ArtifactRef]) -> serde_json::Value {
    files
        .iter()
        .map(|file| {
            let mut item = json!(file);
            item["file_name"] = json!(file.file_name());
            item
        })
        .collect()
}

fn json_body<T: DeserializeOwned>(parts: &Parts, body: &Bytes) -> Result<T> {
    let media_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.split(';').next());
    if !media_type.is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json")) {
        return Err(ApiError(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "请发送 application/json",
        ));
    }
    serde_json::from_slice(body).map_err(|_| ApiError::BAD)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    id: String,
    source: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    goal: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    #[serde(default)]
    goal: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Versions {
    from: u32,
    to: u32,
}

impl Router {
    pub(super) async fn route(&self, parts: Parts, body: Bytes) -> Result<Reply> {
        let path = parts.uri.path().split('/').skip(1).collect::<Vec<_>>();
        let method = &parts.method;
        let ok = |value| Ok(json_response(StatusCode::OK, value));
        match path.as_slice() {
            ["api", "workflows"] if method == Method::GET => {
                // 先采样运行态再读磁盘：作业结束时先落盘再从 Hub 移除，反过来会读到旧状态与 running=false。
                let running = self.hub.running_ids();
                let items = self
                    .host
                    .assignment_summaries()?
                    .into_iter()
                    .map(|item| {
                        let mut summary = json!(item);
                        summary["running"] = json!(running.contains(&item.id));
                        summary
                    })
                    .collect::<Vec<_>>();
                ok(json!(items))
            }
            ["api", "workflows"] if method == Method::POST => {
                let Run {
                    id,
                    source,
                    title,
                    goal,
                } = json_body(&parts, &body)?;
                ArtifactStore::validate_id(&id).map_err(|_| ApiError::BAD)?;
                if source.trim().is_empty() || id.len() > 180 || title.len() > 1024 {
                    return Err(ApiError::BAD);
                }
                self.start(WorkCommand::Run {
                    id: id.clone(),
                    title,
                    source,
                    goal,
                })?;
                Ok(json_response(StatusCode::ACCEPTED, json!({"id":id})))
            }
            ["api", "workflows", id, "resume"] if method == Method::POST => {
                let id = decode(id)?;
                let resume: Resume = if body.is_empty() {
                    Resume::default()
                } else {
                    json_body(&parts, &body)?
                };
                self.start(WorkCommand::Resume {
                    id: id.clone(),
                    goal: resume.goal,
                })?;
                Ok(json_response(StatusCode::ACCEPTED, json!({"id":id})))
            }
            ["api", "approvals"] | ["api", "approvals", "pending"] if method == Method::GET => {
                ok(json!(self.hub.pending()))
            }
            ["api", "approvals", ticket, "resolve"] if method == Method::POST => {
                self.hub.resolve(ticket, json_body(&parts, &body)?)?;
                ok(json!({"id":ticket, "resolved":true}))
            }
            ["api", "workflows", id] if method == Method::GET => {
                let id = decode(id)?;
                // 先采样运行态再读磁盘，避免任务刚好落盘退出后返回陈旧 phase + running=false。
                let running = self.hub.running(&id);
                let mut snapshot = self.host.workflow_snapshot(&id)?;
                // 定义错误可能含本地路径或自定义 YAML 原文。
                if snapshot.definition_error.is_some() {
                    snapshot.definition_error = Some("无法使用当前流水线恢复此作业".into());
                }
                let mut value = json!(snapshot);
                value["artifacts"] = artifacts(&snapshot.artifacts);
                value["running"] = json!(running);
                ok(value)
            }
            ["api", "workflows", id, tail @ ..] if method == Method::GET => {
                let id = decode(id)?;
                let store = ArtifactStore::open(self.host.workspace(), &id)?;
                let select = |s: &str| store.resolve(&decode(s)?).ok_or(ApiError::NOT_FOUND);
                match tail {
                    ["artifacts"] => ok(artifacts(&store.list())),
                    ["artifacts", name] => {
                        let file = select(name)?;
                        let text = self
                            .host
                            .artifact_text(&id, &file)
                            .map_err(|_| ApiError::INVALID)?;
                        Ok(Response::builder()
                            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                            .body(Full::from(text))
                            .expect("静态响应头"))
                    }
                    ["artifacts", name, "diff"] => {
                        let name = decode(name)?;
                        let Versions { from, to } =
                            serde_urlencoded::from_str(parts.uri.query().unwrap_or_default())
                                .map_err(|_| ApiError::BAD)?;
                        if from == to || from == 0 || to == 0 {
                            return Err(ApiError::BAD);
                        }
                        let diff = self
                            .host
                            .artifact_diff(&id, &name, from, to)
                            .map_err(|_| ApiError::NOT_FOUND)?;
                        ok(json!(diff))
                    }
                    ["report.docx"] => download(&store, select("report")?).await,
                    ["artifacts", name, "docx"] => download(&store, select(name)?).await,
                    ["resume"] => Err(ApiError::METHOD),
                    _ => Err(ApiError::NOT_FOUND),
                }
            }
            ["api", "workflows" | "approvals", ..] => Err(ApiError::METHOD),
            _ => Err(ApiError::NOT_FOUND),
        }
    }
}

async fn download(store: &ArtifactStore, file: ArtifactRef) -> Result<Reply> {
    let bytes = artifact_docx(store, &file)
        .await
        .map_err(|_| ApiError::INVALID)?;
    let name = file.file_name();
    let stem = name.rsplit_once('.').ok_or(ApiError::INVALID)?.0;
    let encoded = utf8_percent_encode(stem, NON_ALPHANUMERIC);
    Response::builder()
        .header(
            header::CONTENT_TYPE,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        )
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"report.docx\"; filename*=UTF-8''{encoded}.docx"),
        )
        .body(Full::from(bytes))
        .map_err(|_| ApiError::INTERNAL)
}
