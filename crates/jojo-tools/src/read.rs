//! read：读取工作区文件（带行号，超长截断）。

use async_trait::async_trait;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use serde::Deserialize;

use crate::util::truncate_with_marker;

/// read 工具。
#[derive(Debug, Clone, Default)]
pub struct ReadTool {
    max_lines: usize,
    max_chars: usize,
}

impl ReadTool {
    pub fn new() -> Self {
        Self {
            max_lines: 2000,
            max_chars: 8000,
        }
    }

    pub fn max_lines(mut self, n: usize) -> Self {
        self.max_lines = n.max(1);
        self
    }

    pub fn max_chars(mut self, n: usize) -> Self {
        self.max_chars = n.max(1);
        self
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadArgs {
    /// 相对 workspace（或 workspace 内绝对路径）的文件路径。
    pub path: String,
    /// 起始行号（1 起，含）。
    #[serde(default)]
    pub offset: Option<usize>,
    /// 最多读取的行数（默认 2000）。
    #[serde(default)]
    pub limit: Option<usize>,
}

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn description(&self) -> &str {
        "读取工作区内的文本文件，返回带行号的内容；超长自动截断"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<ReadArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::ReadOnly
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("path").and_then(|v| v.as_str()).map(String::from)
    }

    async fn run(&self, ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: ReadArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("read 参数错误: {e}")))?;
        let path = ctx.resolve(&args.path)?;
        let content = std::fs::read_to_string(&path)
            .map_err(|e| ToolError::Execution(format!("读取 {} 失败: {e}", path.display())))?;

        let offset = args.offset.unwrap_or(1).max(1);
        let limit = args.limit.unwrap_or(self.max_lines).max(1);
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        let selected: Vec<(usize, &&str)> = lines
            .iter()
            .enumerate()
            .skip(offset - 1)
            .take(limit)
            .collect();

        let mut out = String::new();
        for (i, line) in &selected {
            out.push_str(&format!("{:>6}\t{line}\n", i + 1));
        }
        let truncated = truncate_with_marker(&out, self.max_chars);
        let header = format!(
            "（{} 行，显示第 {}-{} 行）\n",
            total,
            offset,
            offset - 1 + selected.len()
        );
        Ok(ToolOutput::text(format!("{header}{truncated}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_kernel::tool::Ctx;

    fn ctx() -> (tempfile::TempDir, Ctx) {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(dir.path());
        (dir, ctx)
    }

    #[tokio::test]
    async fn reads_file_with_line_numbers() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "第一行\n第二行\n第三行").unwrap();
        let out = ReadTool::new()
            .run(&ctx, serde_json::json!({"path": "a.txt"}))
            .await
            .unwrap();
        assert!(!out.is_error);
        assert!(out.content.contains("1\t第一行"));
        assert!(out.content.contains("3\t第三行"));
        assert!(out.content.contains("共 3 行") || out.content.contains("3 行"));
    }

    #[tokio::test]
    async fn offset_and_limit() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "l1\nl2\nl3\nl4\nl5").unwrap();
        let out = ReadTool::new()
            .run(
                &ctx,
                serde_json::json!({"path": "a.txt", "offset": 2, "limit": 2}),
            )
            .await
            .unwrap();
        assert!(out.content.contains("2\tl2"));
        assert!(out.content.contains("3\tl3"));
        assert!(!out.content.contains("1\tl1"));
        assert!(!out.content.contains("4\tl4"));
    }

    #[tokio::test]
    async fn missing_file_is_error_output() {
        let (_dir, ctx) = ctx();
        let out = ReadTool::new()
            .run(&ctx, serde_json::json!({"path": "nope.txt"}))
            .await;
        assert!(out.is_err());
    }

    #[tokio::test]
    async fn path_escape_is_rejected() {
        let (_dir, ctx) = ctx();
        let out = ReadTool::new()
            .run(&ctx, serde_json::json!({"path": "../secret"}))
            .await;
        assert!(matches!(out, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn long_file_is_truncated() {
        let (dir, ctx) = ctx();
        let long: String = "x".repeat(500);
        std::fs::write(dir.path().join("big.txt"), format!("{long}\n{long}\n")).unwrap();
        let out = ReadTool::new()
            .max_chars(50)
            .run(&ctx, serde_json::json!({"path": "big.txt"}))
            .await
            .unwrap();
        assert!(out.content.contains("已截断"));
    }

    #[tokio::test]
    async fn schema_is_object() {
        let s = ReadTool::new().parameters_schema();
        assert_eq!(s["type"], "object");
        assert!(s["properties"]["path"].is_object());
    }
}
