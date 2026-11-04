//! SearchProvider：可插拔外部搜索（PLAN.md M2-5，Q8 + 遗留②）。
//!
//! - 内置免 key 源：**DuckDuckGo**（HTML 端点，best-effort）、**SearxNG**
//!   （公共实例，best-effort）、**Wikipedia**（opensearch API，稳定）；
//! - keyed 源（Tavily/Serper）留待有 key 时按同一 trait 接入；
//! - [`MultiSearchProvider`]：按序失败自动切换下一源，可选跨源合并（去重）；
//! - 免 key 源会随页面结构变动而挂——所以永远保留切换链与 keyed 源接口。

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;

use crate::util::decode_entities;

/// 一条搜索结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// 搜索错误。
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("HTTP 请求失败: {0}")]
    Http(String),

    #[error("响应解析失败: {0}")]
    Parse(String),

    #[error("被限流或拒绝（{0}）")]
    Blocked(String),
}

/// 搜索提供方。
#[async_trait]
pub trait SearchProvider: Send + Sync {
    fn name(&self) -> &str;

    /// 搜索；`limit` 为期望条数（上限由各源自行裁剪）。
    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, SearchError>;
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(8))
        .build()
        .expect("构造 reqwest client 失败")
}

const UA: &str =
    "jojo-assignment-helper/0.1 (+https://github.com/Zeppeli777/jojo-assignment-helper)";

// ---------------------------------------------------------------- DuckDuckGo

/// DuckDuckGo HTML 端点（免 key，best-effort：页面结构变动会挂）。
pub struct DuckDuckGoProvider {
    client: reqwest::Client,
    base_url: String,
}

impl Default for DuckDuckGoProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl DuckDuckGoProvider {
    pub fn new() -> Self {
        Self::with_base_url("https://html.duckduckgo.com")
    }

    /// 自定义端点（测试 / 自建镜像）。
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        let mut url = base_url.into();
        while url.ends_with('/') {
            url.pop();
        }
        Self {
            client: http_client(),
            base_url: url,
        }
    }
}

#[async_trait]
impl SearchProvider for DuckDuckGoProvider {
    fn name(&self) -> &str {
        "duckduckgo"
    }

    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
        let resp = self
            .client
            .post(format!("{}/html/", self.base_url))
            .header(reqwest::header::USER_AGENT, UA)
            .form(&[("q", query)])
            .send()
            .await
            .map_err(|e| SearchError::Http(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(SearchError::Blocked(format!(
                "HTTP {}",
                resp.status().as_u16()
            )));
        }
        let html = resp
            .text()
            .await
            .map_err(|e| SearchError::Http(e.to_string()))?;
        parse_ddg_html(&html, limit)
    }
}

/// 解析 DDG HTML：`result__a`（标题+链接）与 `result__snippet`（摘要）成对出现。
pub fn parse_ddg_html(html: &str, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    use regex::Regex;
    let link_re =
        Regex::new(r#"(?is)<a[^>]*class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
            .map_err(|e| SearchError::Parse(e.to_string()))?;
    let snip_re = Regex::new(r#"(?is)<a[^>]*class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</a>"#)
        .map_err(|e| SearchError::Parse(e.to_string()))?;

    let snippets: Vec<String> = snip_re
        .captures_iter(html)
        .map(|c| strip_tags(&decode_entities(c.get(1).map(|m| m.as_str()).unwrap_or(""))))
        .collect();

    let mut results = Vec::new();
    for (i, caps) in link_re.captures_iter(html).enumerate() {
        if results.len() >= limit {
            break;
        }
        let href = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let title = strip_tags(&decode_entities(
            caps.get(2).map(|m| m.as_str()).unwrap_or(""),
        ));
        if title.is_empty() {
            continue;
        }
        results.push(SearchResult {
            title,
            url: decode_ddg_url(href),
            snippet: snippets.get(i).cloned().unwrap_or_default(),
        });
    }
    Ok(results)
}

/// DDG 的跳转链接 `//duckduckgo.com/l/?uddg=<encoded>` → 真实 URL。
fn decode_ddg_url(href: &str) -> String {
    if let Some(idx) = href.find("uddg=") {
        let encoded = &href[idx + 5..];
        let encoded = encoded.split('&').next().unwrap_or(encoded);
        return percent_decode(encoded);
    }
    href.to_string()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 去标签（搜索结果标题里可能带 <b> 高亮）。
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------- SearxNG

/// SearxNG 实例（免 key，best-effort：公共实例可用性与 JSON 格式支持都随缘）。
pub struct SearxNGProvider {
    client: reqwest::Client,
    base_url: String,
}

impl SearxNGProvider {
    pub fn new(base_url: impl Into<String>) -> Self {
        let mut url = base_url.into();
        while url.ends_with('/') {
            url.pop();
        }
        Self {
            client: http_client(),
            base_url: url,
        }
    }
}

#[async_trait]
impl SearchProvider for SearxNGProvider {
    fn name(&self) -> &str {
        "searxng"
    }

    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
        let resp = self
            .client
            .get(format!("{}/search", self.base_url))
            .header(reqwest::header::USER_AGENT, UA)
            .query(&[("q", query), ("format", "json")])
            .send()
            .await
            .map_err(|e| SearchError::Http(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(SearchError::Blocked(format!(
                "HTTP {}",
                resp.status().as_u16()
            )));
        }
        let body: SearxngResponse = resp
            .json()
            .await
            .map_err(|e| SearchError::Parse(e.to_string()))?;
        Ok(body
            .results
            .into_iter()
            .take(limit)
            .map(|r| SearchResult {
                title: r.title,
                url: r.url,
                snippet: r.content,
            })
            .collect())
    }
}

#[derive(Debug, Deserialize)]
struct SearxngResponse {
    #[serde(default)]
    results: Vec<SearxngResult>,
}

#[derive(Debug, Deserialize)]
struct SearxngResult {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    content: String,
}

// ---------------------------------------------------------------- Wikipedia

/// Wikipedia opensearch API（免 key，官方稳定接口）。
pub struct WikipediaProvider {
    client: reqwest::Client,
    /// API 基础地址（默认 `https://{lang}.wikipedia.org/w`，测试可指 mock）。
    api_base: String,
}

impl Default for WikipediaProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl WikipediaProvider {
    pub fn new() -> Self {
        Self::with_lang("en")
    }

    pub fn with_lang(lang: impl Into<String>) -> Self {
        Self::with_api_base(format!("https://{}.wikipedia.org/w", lang.into()))
    }

    /// 自定义 API 基础地址（测试 / 镜像）。
    pub fn with_api_base(api_base: impl Into<String>) -> Self {
        let mut url = api_base.into();
        while url.ends_with('/') {
            url.pop();
        }
        Self {
            client: http_client(),
            api_base: url,
        }
    }
}

#[async_trait]
impl SearchProvider for WikipediaProvider {
    fn name(&self) -> &str {
        "wikipedia"
    }

    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
        let resp = self
            .client
            .get(format!("{}/api.php", self.api_base))
            .header(reqwest::header::USER_AGENT, UA)
            .query(&[
                ("action", "opensearch"),
                ("search", query),
                ("limit", &limit.to_string()),
                ("format", "json"),
            ])
            .send()
            .await
            .map_err(|e| SearchError::Http(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(SearchError::Blocked(format!(
                "HTTP {}",
                resp.status().as_u16()
            )));
        }
        // opensearch 返回 [query, [titles], [snippets], [urls]]
        let body: Vec<serde_json::Value> = resp
            .json()
            .await
            .map_err(|e| SearchError::Parse(e.to_string()))?;
        let strs = |idx: usize| -> Vec<String> {
            body.get(idx)
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        let (titles, snippets, urls) = (strs(1), strs(2), strs(3));
        Ok(titles
            .into_iter()
            .enumerate()
            .map(|(i, title)| SearchResult {
                title,
                url: urls.get(i).cloned().unwrap_or_default(),
                snippet: snippets.get(i).cloned().unwrap_or_default(),
            })
            .collect())
    }
}

// ---------------------------------------------------------------- Multi

/// 多源搜索：按序失败自动切换；`merge` 时合并全部成功源（按 URL 去重）。
pub struct MultiSearchProvider {
    providers: Vec<Arc<dyn SearchProvider>>,
    merge: bool,
}

impl MultiSearchProvider {
    /// 免 key 源链：DuckDuckGo → Wikipedia（SearxNG 需实例地址，按需插入）。
    pub fn keyless() -> Self {
        Self {
            providers: vec![
                Arc::new(DuckDuckGoProvider::new()),
                Arc::new(WikipediaProvider::new()),
            ],
            merge: false,
        }
    }

    pub fn new(providers: Vec<Arc<dyn SearchProvider>>, merge: bool) -> Self {
        Self { providers, merge }
    }

    /// 在链尾追加一个提供方。
    pub fn push(&mut self, provider: Arc<dyn SearchProvider>) {
        self.providers.push(provider);
    }
}

#[async_trait]
impl SearchProvider for MultiSearchProvider {
    fn name(&self) -> &str {
        "multi"
    }

    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
        if self.providers.is_empty() {
            return Err(SearchError::Parse("搜索链为空".into()));
        }
        let mut merged: Vec<SearchResult> = Vec::new();
        let mut last_err: Option<SearchError> = None;
        for provider in &self.providers {
            match provider.search(query, limit).await {
                Ok(results) => {
                    if !self.merge {
                        return Ok(results);
                    }
                    for r in results {
                        if !merged.iter().any(|m| m.url == r.url) {
                            merged.push(r);
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!(source = provider.name(), error = %e, "搜索源失败，切换下一个");
                    last_err = Some(e);
                }
            }
        }
        if !merged.is_empty() {
            merged.truncate(limit);
            return Ok(merged);
        }
        Err(last_err.unwrap_or_else(|| SearchError::Parse("全部搜索源无结果".into())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// 永远失败的桩提供方。
    struct Failing;

    #[async_trait]
    impl SearchProvider for Failing {
        fn name(&self) -> &str {
            "failing"
        }
        async fn search(&self, _q: &str, _l: usize) -> Result<Vec<SearchResult>, SearchError> {
            Err(SearchError::Blocked("故意失败".into()))
        }
    }

    /// 固定结果的桩提供方。
    struct Stub(&'static str, Vec<SearchResult>);

    #[async_trait]
    impl SearchProvider for Stub {
        fn name(&self) -> &str {
            self.0
        }
        async fn search(&self, _q: &str, _l: usize) -> Result<Vec<SearchResult>, SearchError> {
            Ok(self.1.clone())
        }
    }

    fn result(title: &str, url: &str) -> SearchResult {
        SearchResult {
            title: title.into(),
            url: url.into(),
            snippet: format!("{title} 摘要"),
        }
    }

    // ---- DDG HTML 解析 ----

    #[test]
    fn parses_ddg_html() {
        let html = r#"
<html><body>
<div class="result results_links">
  <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa&amp;rut=1">标题 A</a>
  <a class="result__snippet" href="https://example.com/a">摘要 <b>A</b> 内容</a>
</div>
<div class="result results_links">
  <a class="result__a" href="https://example.com/b">标题 B</a>
  <a class="result__snippet">摘要 B</a>
</div>
"#;
        let results = parse_ddg_html(html, 10).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "标题 A");
        assert_eq!(results[0].url, "https://example.com/a");
        assert_eq!(results[0].snippet, "摘要 A 内容");
        assert_eq!(results[1].title, "标题 B");
        assert_eq!(results[1].url, "https://example.com/b");
        assert_eq!(results[1].snippet, "摘要 B");
    }

    #[test]
    fn parses_ddg_html_respects_limit() {
        let html = r#"<a class="result__a" href="https://a">A</a><a class="result__a" href="https://b">B</a>"#;
        assert_eq!(parse_ddg_html(html, 1).unwrap().len(), 1);
    }

    #[test]
    fn parses_ddg_html_empty_when_no_results() {
        assert!(parse_ddg_html("<html>无结果</html>", 5).unwrap().is_empty());
    }

    #[test]
    fn percent_decode_handles_utf8() {
        assert_eq!(percent_decode("https%3A%2F%2Fa%2Fb"), "https://a/b");
        assert_eq!(percent_decode("a+b"), "a b");
    }

    // ---- Wikipedia ----

    #[tokio::test]
    async fn wikipedia_parses_opensearch_via_mock() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/w/api.php"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                "rust",
                ["Rust", "Rust (programming language)"],
                ["Rust 摘要", "Rust 语言摘要"],
                [
                    "https://en.wikipedia.org/wiki/Rust",
                    "https://en.wikipedia.org/wiki/Rust_(programming_language)"
                ]
            ])))
            .mount(&server)
            .await;

        let provider = WikipediaProvider::with_api_base(format!("{}/w", server.uri()));
        let results = provider.search("rust", 5).await.unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Rust");
        assert_eq!(results[0].url, "https://en.wikipedia.org/wiki/Rust");
        assert_eq!(results[0].snippet, "Rust 摘要");
        assert_eq!(results[1].title, "Rust (programming language)");
    }

    #[tokio::test]
    async fn wikipedia_http_error_is_blocked() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/w/api.php"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let provider = WikipediaProvider::with_api_base(format!("{}/w", server.uri()));
        let err = provider.search("rust", 5).await.unwrap_err();
        assert!(matches!(err, SearchError::Blocked(_)), "实际 {err:?}");
    }

    // ---- DDG 走 mock 端到端 ----

    #[tokio::test]
    async fn ddg_search_via_mock() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/html/"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa">标题 A</a>
                   <a class="result__snippet">摘要 A</a>"#,
            ))
            .mount(&server)
            .await;
        let provider = DuckDuckGoProvider::with_base_url(server.uri());
        let results = provider.search("q", 5).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://example.com/a");
        assert_eq!(results[0].title, "标题 A");
    }

    #[tokio::test]
    async fn ddg_http_error_is_blocked() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/html/"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let provider = DuckDuckGoProvider::with_base_url(server.uri());
        let err = provider.search("q", 5).await.unwrap_err();
        assert!(matches!(err, SearchError::Blocked(_)), "实际 {err:?}");
    }

    // ---- Multi ----

    #[tokio::test]
    async fn multi_fails_over_to_next_source() {
        let multi = MultiSearchProvider::new(
            vec![
                Arc::new(Failing),
                Arc::new(Stub("stub", vec![result("A", "https://a")])),
            ],
            false,
        );
        let results = multi.search("q", 5).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "A");
    }

    #[tokio::test]
    async fn multi_merge_dedupes_by_url() {
        let multi = MultiSearchProvider::new(
            vec![
                Arc::new(Stub(
                    "s1",
                    vec![result("A", "https://a"), result("B", "https://b")],
                )),
                Arc::new(Stub(
                    "s2",
                    vec![result("A2", "https://a"), result("C", "https://c")],
                )),
            ],
            true,
        );
        let results = multi.search("q", 10).await.unwrap();
        let urls: Vec<&str> = results.iter().map(|r| r.url.as_str()).collect();
        assert_eq!(urls, vec!["https://a", "https://b", "https://c"]);
    }

    #[tokio::test]
    async fn multi_all_fail_returns_last_error() {
        let multi = MultiSearchProvider::new(vec![Arc::new(Failing), Arc::new(Failing)], false);
        let err = multi.search("q", 5).await.unwrap_err();
        assert!(matches!(err, SearchError::Blocked(_)));
    }

    #[tokio::test]
    async fn multi_empty_chain_errors() {
        let multi = MultiSearchProvider::new(vec![], false);
        assert!(multi.search("q", 5).await.is_err());
    }

    #[test]
    fn keyless_chain_has_two_sources() {
        let multi = MultiSearchProvider::keyless();
        assert_eq!(multi.providers.len(), 2);
        assert_eq!(multi.name(), "multi");
    }
}
