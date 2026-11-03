//! write：创建/覆盖工作区文件（自动建父目录）。

use async_trait::async_trait;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use serde::Deserialize;

/// write 工具。
#[derive(Debug, Clone, Default)]
pub struct WriteTool {}

impl WriteTool {
    pub fn new() -> Self {
        Self {}
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WriteArgs {
    /// 目标文件路径（相对 workspace）。
    pub path: String,
    /// 完整文件内容（覆盖写）。
    pub content: String,
}

#[async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }

    fn description(&self) -> &str {
        "把完整内容写入工作区文件（覆盖写，自动创建父目录）"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<WriteArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::Write
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("path").and_then(|v| v.as_str()).map(String::from)
    }

    async fn run(&self, ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: WriteArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("write 参数错误: {e}")))?;
        let path = ctx.resolve(&args.path)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                ToolError::Execution(format!("创建目录 {} 失败: {e}", parent.display()))
            })?;
        }
        let bytes = args.content.len();
        std::fs::write(&path, &args.content)
            .map_err(|e| ToolError::Execution(format!("写入 {} 失败: {e}", path.display())))?;
        Ok(ToolOutput::text(format!(
            "已写入 {}（{bytes} 字符）",
            args.path
        )))
    }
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
    async fn writes_file_and_creates_parents() {
        let (dir, ctx) = ctx();
        let out = WriteTool::new()
            .run(
                &ctx,
                serde_json::json!({"path": "notes/deep/a.md", "content": "内容"}),
            )
            .await
            .unwrap();
        assert!(!out.is_error);
        let written = std::fs::read_to_string(dir.path().join("notes/deep/a.md")).unwrap();
        assert_eq!(written, "内容");
    }

    #[tokio::test]
    async fn overwrites_existing() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "旧").unwrap();
        WriteTool::new()
            .run(&ctx, serde_json::json!({"path": "a.txt", "content": "新"}))
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "新"
        );
    }

    #[tokio::test]
    async fn path_escape_is_rejected() {
        let (_dir, ctx) = ctx();
        let out = WriteTool::new()
            .run(
                &ctx,
                serde_json::json!({"path": "../evil.txt", "content": "x"}),
            )
            .await;
        assert!(matches!(out, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn missing_content_is_invalid_args() {
        let (_dir, ctx) = ctx();
        let out = WriteTool::new()
            .run(&ctx, serde_json::json!({"path": "a.txt"}))
            .await;
        assert!(matches!(out, Err(ToolError::InvalidArgs(_))));
    }
}
