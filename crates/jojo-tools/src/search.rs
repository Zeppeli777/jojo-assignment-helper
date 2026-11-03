//! search：工作区内容搜索（ignore crate，尊重 .gitignore）。

use async_trait::async_trait;
use ignore::WalkBuilder;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use regex::Regex;
use serde::Deserialize;

use crate::util::truncate_with_marker;

/// search 工具。
#[derive(Debug, Clone)]
pub struct SearchTool {
    max_results: usize,
}

impl Default for SearchTool {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchTool {
    pub fn new() -> Self {
        Self { max_results: 50 }
    }

    pub fn max_results(mut self, n: usize) -> Self {
        self.max_results = n.max(1);
        self
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchArgs {
    /// 正则表达式（匹配文件内容行）。
    pub pattern: String,
    /// 搜索子目录（相对 workspace，默认整个 workspace）。
    #[serde(default)]
    pub path: Option<String>,
    /// 文件名 glob 过滤（如 `*.rs`）。
    #[serde(default)]
    pub glob: Option<String>,
    /// 最多返回的匹配数（默认 50）。
    #[serde(default)]
    pub max_results: Option<usize>,
}

#[async_trait]
impl Tool for SearchTool {
    fn name(&self) -> &str {
        "search"
    }

    fn description(&self) -> &str {
        "用正则搜索工作区文件内容（尊重 .gitignore），返回 文件:行号: 内容"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<SearchArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::ReadOnly
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("path").and_then(|v| v.as_str()).map(String::from)
    }

    async fn run(&self, ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: SearchArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("search 参数错误: {e}")))?;
        let re = Regex::new(&args.pattern)
            .map_err(|e| ToolError::InvalidArgs(format!("正则无效: {e}")))?;
        let root = match &args.path {
            Some(p) => ctx.resolve(p)?,
            None => ctx.workspace_root.clone(),
        };
        let max = args.max_results.unwrap_or(self.max_results).max(1);

        // 目录遍历是同步 IO，丢到 blocking 线程避免占住 async worker
        let root_clone = root.clone();
        let glob = args.glob.clone();
        let matches = tokio::task::spawn_blocking(move || {
            search_files(&root_clone, &re, glob.as_deref(), max)
        })
        .await
        .map_err(|e| ToolError::Execution(format!("搜索任务失败: {e}")))??;

        if matches.is_empty() {
            return Ok(ToolOutput::text("（无匹配）"));
        }
        let text = matches.join("\n");
        Ok(ToolOutput::text(truncate_with_marker(&text, 20_000)))
    }
}

/// 同步搜索实现（在 blocking 线程跑）。
fn search_files(
    root: &std::path::Path,
    re: &Regex,
    glob: Option<&str>,
    max: usize,
) -> Result<Vec<String>, ToolError> {
    let mut builder = WalkBuilder::new(root);
    builder.standard_filters(true).hidden(true);
    if let Some(g) = glob {
        let mut overrides = ignore::overrides::OverrideBuilder::new(root);
        overrides
            .add(g)
            .map_err(|e| ToolError::InvalidArgs(format!("glob 无效: {e}")))?;
        builder.overrides(overrides.build().unwrap());
    }

    let mut matches = Vec::new();
    'outer: for entry in builder.build() {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue, // 单文件不可读不致命
        };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        // 只读文本文件：读失败（二进制/无权限）跳过
        let Ok(content) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        for (i, line) in content.lines().enumerate() {
            if re.is_match(line) {
                let rel = entry.path().strip_prefix(root).unwrap_or(entry.path());
                matches.push(format!("{}:{}:{}", rel.display(), i + 1, line.trim()));
                if matches.len() >= max {
                    break 'outer;
                }
            }
        }
    }
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> (tempfile::TempDir, Ctx) {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(dir.path());
        (dir, ctx)
    }

    #[tokio::test]
    async fn finds_matches_with_line_numbers() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "foo\nbar\nfoobar").unwrap();
        std::fs::write(dir.path().join("b.txt"), "nothing here").unwrap();
        let out = SearchTool::new()
            .run(&ctx, serde_json::json!({"pattern": "foo"}))
            .await
            .unwrap();
        assert!(out.content.contains("a.txt:1:foo"));
        assert!(out.content.contains("a.txt:3:foobar"));
        assert!(!out.content.contains("b.txt"));
    }

    #[tokio::test]
    async fn respects_gitignore_in_git_repo() {
        // ignore crate 语义：.gitignore 只在 git 仓库内生效（有 .git 目录）
        let (dir, ctx) = ctx();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(dir.path().join("ignored.txt"), "secret-foo").unwrap();
        std::fs::write(dir.path().join("kept.txt"), "foo-kept").unwrap();
        let out = SearchTool::new()
            .run(&ctx, serde_json::json!({"pattern": "foo"}))
            .await
            .unwrap();
        assert!(out.content.contains("kept.txt"));
        assert!(!out.content.contains("ignored.txt"), ".gitignore 应生效");
    }

    #[tokio::test]
    async fn respects_dot_ignore_anywhere() {
        // .ignore 不依赖 git 仓库，任何目录都生效
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join(".ignore"), "ignored.txt\n").unwrap();
        std::fs::write(dir.path().join("ignored.txt"), "secret-foo").unwrap();
        std::fs::write(dir.path().join("kept.txt"), "foo-kept").unwrap();
        let out = SearchTool::new()
            .run(&ctx, serde_json::json!({"pattern": "foo"}))
            .await
            .unwrap();
        assert!(out.content.contains("kept.txt"));
        assert!(!out.content.contains("ignored.txt"), ".ignore 应生效");
    }

    #[tokio::test]
    async fn glob_filters_files() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.rs"), "fn foo()").unwrap();
        std::fs::write(dir.path().join("b.md"), "foo md").unwrap();
        let out = SearchTool::new()
            .run(&ctx, serde_json::json!({"pattern": "foo", "glob": "*.rs"}))
            .await
            .unwrap();
        assert!(out.content.contains("a.rs"));
        assert!(!out.content.contains("b.md"));
    }

    #[tokio::test]
    async fn subdir_search() {
        let (dir, ctx) = ctx();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/a.txt"), "foo").unwrap();
        std::fs::write(dir.path().join("top.txt"), "foo").unwrap();
        let out = SearchTool::new()
            .run(&ctx, serde_json::json!({"pattern": "foo", "path": "sub"}))
            .await
            .unwrap();
        assert!(out.content.contains("a.txt"));
        assert!(!out.content.contains("top.txt"));
    }

    #[tokio::test]
    async fn invalid_regex_is_invalid_args() {
        let (_dir, ctx) = ctx();
        let out = SearchTool::new()
            .run(&ctx, serde_json::json!({"pattern": "([unclosed"}))
            .await;
        assert!(matches!(out, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn no_match_returns_marker() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "abc").unwrap();
        let out = SearchTool::new()
            .run(&ctx, serde_json::json!({"pattern": "zzz"}))
            .await
            .unwrap();
        assert!(out.content.contains("无匹配"));
    }

    #[tokio::test]
    async fn max_results_caps_output() {
        let (dir, ctx) = ctx();
        std::fs::write(
            dir.path().join("a.txt"),
            (0..100).map(|i| format!("foo{i}\n")).collect::<String>(),
        )
        .unwrap();
        let out = SearchTool::new()
            .run(
                &ctx,
                serde_json::json!({"pattern": "foo", "max_results": 5}),
            )
            .await
            .unwrap();
        assert_eq!(out.content.lines().count(), 5);
    }
}
