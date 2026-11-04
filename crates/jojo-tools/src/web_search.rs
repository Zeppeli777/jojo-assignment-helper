//! web_search 工具：把 [`SearchProvider`] 包成 Tool（ReadOnly）。

use std::sync::Arc;

use async_trait::async_trait;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use serde::Deserialize;

use crate::search_provider::{MultiSearchProvider, SearchProvider};
use crate::util::truncate_with_marker;

/// web_search 工具。
#[derive(Clone)]
pub struct WebSearchTool {
    provider: Arc<dyn SearchProvider>,
    max_chars: usize,
}

impl std::fmt::Debug for WebSearchTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSearchTool")
            .field("provider", &self.provider.name())
            .field("max_chars", &self.max_chars)
            .finish()
    }
}

impl WebSearchTool {
    /// 默认挂免 key 搜索链（DuckDuckGo → Wikipedia）。
    pub fn with_keyless_chain() -> Self {
        Self::new(Arc::new(MultiSearchProvider::keyless()))
    }

    pub fn new(provider: Arc<dyn SearchProvider>) -> Self {
        Self {
            provider,
            max_chars: 8000,
        }
    }

    pub fn max_chars(mut self, n: usize) -> Self {
        self.max_chars = n.max(1);
        self
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WebSearchArgs {
    /// 搜索关键词。
    pub query: String,
    /// 期望结果条数（默认 5）。
    #[serde(default)]
    pub limit: Option<usize>,
}

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "联网搜索（多源自动切换）：返回标题 + URL + 摘要，供资料收集"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<WebSearchArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::ReadOnly
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("query").and_then(|v| v.as_str()).map(String::from)
    }

    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: WebSearchArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("web_search 参数错误: {e}")))?;
        if args.query.trim().is_empty() {
            return Err(ToolError::InvalidArgs("query 不能为空".into()));
        }
        let limit = args.limit.unwrap_or(5).clamp(1, 20);
        let results = self
            .provider
            .search(&args.query, limit)
            .await
            .map_err(|e| ToolError::Execution(format!("搜索失败: {e}")))?;

        if results.is_empty() {
            return Ok(ToolOutput::text("（无搜索结果）"));
        }
        let mut text = String::new();
        for (i, r) in results.iter().enumerate() {
            text.push_str(&format!(
                "{}. {}\n   {}\n   {}\n",
                i + 1,
                r.title,
                r.url,
                r.snippet
            ));
        }
        Ok(ToolOutput::text(truncate_with_marker(
            &text,
            self.max_chars,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_provider::{SearchError, SearchResult};
    use async_trait::async_trait;

    struct Stub(Vec<SearchResult>);

    #[async_trait]
    impl SearchProvider for Stub {
        fn name(&self) -> &str {
            "stub"
        }
        async fn search(&self, _q: &str, _l: usize) -> Result<Vec<SearchResult>, SearchError> {
            Ok(self.0.clone())
        }
    }

    struct Failing;

    #[async_trait]
    impl SearchProvider for Failing {
        fn name(&self) -> &str {
            "failing"
        }
        async fn search(&self, _q: &str, _l: usize) -> Result<Vec<SearchResult>, SearchError> {
            Err(SearchError::Blocked("挂".into()))
        }
    }

    fn ctx() -> Ctx {
        Ctx::new(std::env::temp_dir())
    }

    #[tokio::test]
    async fn formats_results() {
        let tool = WebSearchTool::new(std::sync::Arc::new(Stub(vec![SearchResult {
            title: "Rust".into(),
            url: "https://rust-lang.org".into(),
            snippet: "Rust 官网".into(),
        }])));
        let out = tool
            .run(&ctx(), serde_json::json!({"query": "rust"}))
            .await
            .unwrap();
        assert!(!out.is_error);
        assert!(out.content.contains("1. Rust"));
        assert!(out.content.contains("https://rust-lang.org"));
        assert!(out.content.contains("Rust 官网"));
    }

    #[tokio::test]
    async fn empty_results_marked() {
        let tool = WebSearchTool::new(std::sync::Arc::new(Stub(vec![])));
        let out = tool
            .run(&ctx(), serde_json::json!({"query": "x"}))
            .await
            .unwrap();
        assert!(out.content.contains("无搜索结果"));
    }

    #[tokio::test]
    async fn provider_error_becomes_tool_error() {
        let tool = WebSearchTool::new(std::sync::Arc::new(Failing));
        let out = tool.run(&ctx(), serde_json::json!({"query": "x"})).await;
        assert!(out.is_err());
    }

    #[tokio::test]
    async fn empty_query_is_invalid_args() {
        let tool = WebSearchTool::with_keyless_chain();
        let out = tool.run(&ctx(), serde_json::json!({"query": "  "})).await;
        assert!(matches!(out, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn limit_clamped() {
        let tool = WebSearchTool::new(std::sync::Arc::new(Stub(vec![])));
        // limit 超过上限不报错（内部裁剪）
        let out = tool
            .run(&ctx(), serde_json::json!({"query": "x", "limit": 999}))
            .await;
        assert!(out.is_ok());
    }

    #[test]
    fn schema_and_permission() {
        let tool = WebSearchTool::with_keyless_chain();
        assert_eq!(tool.permission(), Permission::ReadOnly);
        let s = tool.parameters_schema();
        assert_eq!(s["type"], "object");
        assert!(s["properties"]["query"].is_object());
    }
}
