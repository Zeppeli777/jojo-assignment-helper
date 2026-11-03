//! patch：精确字符串替换（唯一性校验，防误伤）。

use async_trait::async_trait;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use serde::Deserialize;

/// patch 工具。
#[derive(Debug, Clone, Default)]
pub struct PatchTool {}

impl PatchTool {
    pub fn new() -> Self {
        Self {}
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PatchArgs {
    /// 目标文件路径（相对 workspace）。
    pub path: String,
    /// 要被替换的原文（必须在文件中唯一出现，除非 replace_all）。
    pub old_string: String,
    /// 替换后的新文本。
    pub new_string: String,
    /// 替换全部出现位置（默认 false：要求唯一匹配）。
    #[serde(default)]
    pub replace_all: bool,
}

#[async_trait]
impl Tool for PatchTool {
    fn name(&self) -> &str {
        "patch"
    }

    fn description(&self) -> &str {
        "把文件中的 old_string 替换为 new_string；默认要求 old_string 唯一出现，replace_all 可全场替换"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<PatchArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::Write
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("path").and_then(|v| v.as_str()).map(String::from)
    }

    async fn run(&self, ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: PatchArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("patch 参数错误: {e}")))?;
        if args.old_string.is_empty() {
            return Err(ToolError::InvalidArgs("old_string 不能为空".into()));
        }
        if args.old_string == args.new_string {
            return Err(ToolError::InvalidArgs(
                "old_string 与 new_string 相同".into(),
            ));
        }
        let path = ctx.resolve(&args.path)?;
        let content = std::fs::read_to_string(&path)
            .map_err(|e| ToolError::Execution(format!("读取 {} 失败: {e}", path.display())))?;

        let count = content.matches(&args.old_string).count();
        if count == 0 {
            return Err(ToolError::Execution(format!(
                "old_string 在 {} 中未出现（共 0 处匹配）",
                args.path
            )));
        }
        if count > 1 && !args.replace_all {
            return Err(ToolError::Execution(format!(
                "old_string 在 {} 中出现 {} 次，不唯一；请提供更多上下文或设 replace_all=true",
                args.path, count
            )));
        }

        let new_content = if args.replace_all {
            content.replace(&args.old_string, &args.new_string)
        } else {
            content.replacen(&args.old_string, &args.new_string, 1)
        };
        std::fs::write(&path, &new_content)
            .map_err(|e| ToolError::Execution(format!("写入 {} 失败: {e}", path.display())))?;
        Ok(ToolOutput::text(format!(
            "已替换 {} 处（{}）",
            count, args.path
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
    async fn replaces_unique_match() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "你好世界").unwrap();
        let out = PatchTool::new()
            .run(
                &ctx,
                serde_json::json!({"path": "a.txt", "old_string": "世界", "new_string": "宇宙"}),
            )
            .await
            .unwrap();
        assert!(out.content.contains("1 处"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "你好宇宙"
        );
    }

    #[tokio::test]
    async fn rejects_ambiguous_match_without_replace_all() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "x x x").unwrap();
        let out = PatchTool::new()
            .run(
                &ctx,
                serde_json::json!({"path": "a.txt", "old_string": "x", "new_string": "y"}),
            )
            .await;
        assert!(out.is_err(), "多处匹配必须拒绝");
    }

    #[tokio::test]
    async fn replace_all_replaces_every_match() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "x x x").unwrap();
        PatchTool::new()
            .run(
                &ctx,
                serde_json::json!({"path": "a.txt", "old_string": "x", "new_string": "y", "replace_all": true}),
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "y y y"
        );
    }

    #[tokio::test]
    async fn missing_match_is_error() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "abc").unwrap();
        let out = PatchTool::new()
            .run(
                &ctx,
                serde_json::json!({"path": "a.txt", "old_string": "zzz", "new_string": "y"}),
            )
            .await;
        assert!(out.is_err());
    }

    #[tokio::test]
    async fn identical_strings_rejected() {
        let (dir, ctx) = ctx();
        std::fs::write(dir.path().join("a.txt"), "abc").unwrap();
        let out = PatchTool::new()
            .run(
                &ctx,
                serde_json::json!({"path": "a.txt", "old_string": "abc", "new_string": "abc"}),
            )
            .await;
        assert!(matches!(out, Err(ToolError::InvalidArgs(_))));
    }
}
