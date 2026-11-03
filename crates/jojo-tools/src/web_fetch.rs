//! web fetch：抓取 URL 并转成可读文本（Q8：内置免 key 抓取）。

use std::time::Duration;

use async_trait::async_trait;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use serde::Deserialize;

use crate::util::{decode_shell_output, html_to_text, truncate_with_marker};

const USER_AGENT: &str =
    "jojo-assignment-helper/0.1 (+https://github.com/Zeppeli777/jojo-assignment-helper)";

/// web fetch 工具。
#[derive(Debug, Clone)]
pub struct WebFetchTool {
    client: reqwest::Client,
    max_chars: usize,
}

impl Default for WebFetchTool {
    fn default() -> Self {
        Self::new()
    }
}

impl WebFetchTool {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("构造 reqwest client 失败");
        Self {
            client,
            max_chars: 20_000,
        }
    }

    pub fn max_chars(mut self, n: usize) -> Self {
        self.max_chars = n.max(1);
        self
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WebFetchArgs {
    /// http/https URL。
    pub url: String,
    /// 最多返回的字符数（默认 20000）。
    #[serde(default)]
    pub max_chars: Option<usize>,
}

#[async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "web_fetch"
    }

    fn description(&self) -> &str {
        "抓取 http/https 网页并转成纯文本（去 script/style/标签），供阅读与摘录"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<WebFetchArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::ReadOnly
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("url").and_then(|v| v.as_str()).map(String::from)
    }

    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: WebFetchArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("web_fetch 参数错误: {e}")))?;
        if !args.url.starts_with("http://") && !args.url.starts_with("https://") {
            return Err(ToolError::InvalidArgs(format!(
                "仅支持 http/https URL，收到: {}",
                args.url
            )));
        }

        let resp = self
            .client
            .get(&args.url)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .send()
            .await
            .map_err(|e| ToolError::Execution(format!("请求失败: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Ok(ToolOutput::error(format!(
                "HTTP {}: {}",
                status.as_u16(),
                args.url
            )));
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ToolError::Execution(format!("读取响应体失败: {e}")))?;

        let raw = decode_shell_output(&bytes);
        let text = if content_type.contains("html") || looks_like_html(&raw) {
            html_to_text(&raw)
        } else {
            raw
        };
        let max = args.max_chars.unwrap_or(self.max_chars);
        Ok(ToolOutput::text(truncate_with_marker(&text, max)))
    }
}

/// content-type 缺失时的粗略判断。
fn looks_like_html(text: &str) -> bool {
    let head = &text
        .chars()
        .take(512)
        .collect::<String>()
        .to_ascii_lowercase();
    head.contains("<html") || head.contains("<!doctype html") || head.contains("<body")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header_regex, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn ctx() -> Ctx {
        Ctx::new(std::env::temp_dir())
    }

    #[tokio::test]
    async fn fetches_html_and_strips_tags() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/page"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/html; charset=utf-8")
                    .set_body_string("<html><body><h1>标题</h1><p>正文内容</p><script>evil()</script></body></html>"),
            )
            .mount(&server)
            .await;

        let out = WebFetchTool::new()
            .run(
                &ctx(),
                serde_json::json!({"url": format!("{}/page", server.uri())}),
            )
            .await
            .unwrap();
        assert!(!out.is_error);
        assert!(out.content.contains("标题"));
        assert!(out.content.contains("正文内容"));
        assert!(!out.content.contains("evil()"));
    }

    #[tokio::test]
    async fn fetches_plain_text_as_is() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/raw"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/plain")
                    .set_body_string("纯文本内容"),
            )
            .mount(&server)
            .await;

        let out = WebFetchTool::new()
            .run(
                &ctx(),
                serde_json::json!({"url": format!("{}/raw", server.uri())}),
            )
            .await
            .unwrap();
        assert_eq!(out.content, "纯文本内容");
    }

    #[tokio::test]
    async fn sends_user_agent() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ua"))
            .and(header_regex("user-agent", "jojo-assignment-helper/0\\.1.*"))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&server)
            .await;

        let out = WebFetchTool::new()
            .run(
                &ctx(),
                serde_json::json!({"url": format!("{}/ua", server.uri())}),
            )
            .await
            .unwrap();
        assert_eq!(out.content, "ok");
    }

    #[tokio::test]
    async fn http_error_is_error_output() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/missing"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let out = WebFetchTool::new()
            .run(
                &ctx(),
                serde_json::json!({"url": format!("{}/missing", server.uri())}),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(out.content.contains("404"));
    }

    #[tokio::test]
    async fn non_http_scheme_rejected() {
        let out = WebFetchTool::new()
            .run(&ctx(), serde_json::json!({"url": "file:///etc/passwd"}))
            .await;
        assert!(matches!(out, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn truncates_long_pages() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/long"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/plain")
                    .set_body_string("x".repeat(5000)),
            )
            .mount(&server)
            .await;

        let out = WebFetchTool::new()
            .run(
                &ctx(),
                serde_json::json!({"url": format!("{}/long", server.uri()), "max_chars": 100}),
            )
            .await
            .unwrap();
        assert!(out.content.contains("已截断"));
    }
}
