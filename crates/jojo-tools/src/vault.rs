//! `vault_list`：只读发现工具，向任意模型暴露本地 Vault 可用占位符与元数据（绝不返回明文）。

use std::sync::Arc;

use async_trait::async_trait;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use jojo_kernel::vault::{Sensitivity, Vault};
use serde::Deserialize;

/// `vault_list` 工具：供任意 LLM 查询可用 `{{vault:<key>}}` 占位符。
pub struct VaultListTool {
    vault: Arc<Vault>,
}

impl VaultListTool {
    pub fn new(vault: Arc<Vault>) -> Self {
        Self { vault }
    }
}

impl std::fmt::Debug for VaultListTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultListTool")
            .field("entries", &self.vault.len())
            .finish()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct VaultListArgs {
    /// 可选：按关键词过滤（匹配键名、说明、域名或标签）。
    #[serde(default)]
    pub query: Option<String>,
    /// 可选：按敏感级别过滤（`profile` 或 `secret`）。
    #[serde(default)]
    pub sensitivity: Option<String>,
    /// 可选：按站点域名或 URL 过滤（如 `chaoxing.com`）。
    #[serde(default)]
    pub domain: Option<String>,
}

#[async_trait]
impl Tool for VaultListTool {
    fn name(&self) -> &str {
        "vault_list"
    }

    fn description(&self) -> &str {
        "查询本地脱敏变量库（Vault）中已记录的个人资料与网站凭证键名和说明（永不返回明文值）；使用时在工具参数或报告中填写对应 `{{vault:<key>}}` 占位符，系统会自动展开并保护敏感信息"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<VaultListArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::ReadOnly
    }

    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: VaultListArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("vault_list 参数错误: {e}")))?;

        let sensitivity = match args.sensitivity.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(s) => Some(Sensitivity::parse(s).ok_or_else(|| {
                ToolError::InvalidArgs(format!(
                    "无效的 sensitivity `{s}`，仅支持 `profile` 或 `secret`"
                ))
            })?),
        };

        let metas =
            self.vault
                .list_meta(args.query.as_deref(), sensitivity, args.domain.as_deref());

        if metas.is_empty() {
            let has_filter = args.query.as_deref().is_some_and(|s| !s.trim().is_empty())
                || sensitivity.is_some()
                || args.domain.as_deref().is_some_and(|s| !s.trim().is_empty());
            let msg = if has_filter {
                "未找到匹配的 Vault 变量。可不带过滤条件调用 `vault_list` 查看全部，或提示用户在终端运行 `jojo vault set <key>` 添加（密码请加 `--secret`）。"
            } else {
                "本地 Vault 暂无已记录变量。如需填写个人信息或网站账号，请提示用户在终端运行 `jojo vault init`（学生资料）或 `jojo vault site add <站点名>` / `jojo vault set <key> --secret` 录入后再继续，切勿让用户在对话中直接粘贴密码。"
            };
            return Ok(ToolOutput::text(msg));
        }

        let mut out = String::from(
            "本地 Vault 可用变量（在工具参数或作业报告中直接填写占位符，系统会在执行出口自动替换真实值；严禁询问或猜测明文）：\n",
        );
        for m in metas {
            out.push_str(&format!("- {} [{}]", m.placeholder, m.sensitivity));
            let mut attrs = Vec::new();
            if !m.domains.is_empty() {
                attrs.push(format!("domains: {}", m.domains.join(", ")));
            }
            if !m.allowed_tools.is_empty() {
                attrs.push(format!("tools: {}", m.allowed_tools.join(", ")));
            }
            if !m.tags.is_empty() {
                attrs.push(format!("tags: {}", m.tags.join(", ")));
            }
            if !attrs.is_empty() {
                out.push_str(&format!(" ({})", attrs.join("; ")));
            }
            if !m.description.is_empty() {
                out.push_str(&format!(" — {}", m.description));
            }
            out.push('\n');
        }
        Ok(ToolOutput::text(out.trim_end().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_kernel::vault::VaultEntry;
    use serde_json::json;

    #[tokio::test]
    async fn lists_metadata_with_filters_and_never_exposes_values() {
        let vault = Arc::new(
            Vault::in_memory([
                VaultEntry::profile("student.id", "2024001234").with_description("学号"),
                VaultEntry::secret("site.chaoxing.password", "SuperSecret#888")
                    .with_description("学习通登录密码")
                    .with_domains(vec!["chaoxing.com".into()])
                    .with_allowed_tools(vec!["type_text".into()]),
            ])
            .unwrap(),
        );
        let tool = VaultListTool::new(vault);
        let ctx = Ctx::new(std::env::temp_dir());

        let all = tool.run(&ctx, json!({})).await.unwrap();
        assert!(!all.is_error);
        assert!(all.content.contains("{{vault:student.id}}"));
        assert!(all.content.contains("{{vault:site.chaoxing.password}}"));
        assert!(all.content.contains("chaoxing.com"));
        assert!(all.content.contains("type_text"));
        assert!(!all.content.contains("2024001234"));
        assert!(!all.content.contains("SuperSecret#888"));

        // 按域名 + 敏感级别过滤
        let filtered = tool
            .run(
                &ctx,
                json!({"sensitivity": "secret", "domain": "https://passport2.chaoxing.com/login"}),
            )
            .await
            .unwrap();
        assert!(
            filtered
                .content
                .contains("{{vault:site.chaoxing.password}}")
        );
        assert!(!filtered.content.contains("student.id"));
    }

    #[tokio::test]
    async fn empty_vault_guides_user_to_cli_without_pasting_secrets() {
        let tool = VaultListTool::new(Arc::new(Vault::empty()));
        let ctx = Ctx::new(std::env::temp_dir());
        let out = tool.run(&ctx, json!({})).await.unwrap();
        assert!(!out.is_error);
        assert!(out.content.contains("jojo vault init"));
        assert!(out.content.contains("切勿让用户在对话中直接粘贴密码"));
    }
}
