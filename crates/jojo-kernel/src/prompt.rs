//! 提示词模板（PLAN.md M1-6）：handlebars 渲染 system prompt（.hbs 随工具集变化）。
//!
//! - 默认模板内嵌（[`DEFAULT_REACT_TEMPLATE`]），可用 [`PromptRenderer::register_file`]
//!   挂自定义 `.hbs` 覆盖——JojoCode 的模板可零改动迁移；
//! - 模板数据由工具集推导（工具名/描述、审批红线、步数上限），换工具集即换提示词。

use handlebars::Handlebars;
use serde::Serialize;

use crate::approval::default_never_allow;
use crate::registry::ToolRegistry;
use crate::tool::ToolSchema;
use crate::vault::Vault;

/// 默认 ReAct system prompt 模板。
pub const DEFAULT_REACT_TEMPLATE: &str = include_str!("templates/react_system.hbs");

/// 模板名（默认 ReAct 模板的注册名）。
pub const REACT_TEMPLATE_NAME: &str = "react_system";

#[derive(Debug, thiserror::Error)]
pub enum PromptError {
    #[error("模板编译失败: {0}")]
    Template(String),

    #[error("模板渲染失败: {0}")]
    Render(String),
}

/// 模板数据里的工具简报。
#[derive(Debug, Clone, Serialize)]
pub struct ToolBrief {
    pub name: String,
    pub description: String,
}

/// ReAct system prompt 的模板数据。
#[derive(Debug, Clone, Serialize)]
pub struct ReactPromptData {
    pub workspace: String,
    pub tools: Vec<ToolBrief>,
    /// 永不放行清单（原样展示给 LLM，告知红线存在）。
    pub never_allow: Vec<String>,
    pub max_steps: usize,
    /// 可选 Vault 脱敏变量使用指引与元数据索引（绝不含明文）。
    pub vault_hint: String,
}

impl ReactPromptData {
    /// 从注册表 + 上下文推导模板数据。
    pub fn from_registry(registry: &ToolRegistry, workspace: &str, max_steps: usize) -> Self {
        Self {
            workspace: workspace.to_string(),
            tools: registry
                .schemas()
                .into_iter()
                .map(|s: ToolSchema| ToolBrief {
                    name: s.name,
                    description: s.description,
                })
                .collect(),
            never_allow: default_never_allow()
                .into_iter()
                .map(String::from)
                .collect(),
            max_steps,
            vault_hint: String::new(),
        }
    }

    pub fn with_vault_hint(mut self, hint: impl Into<String>) -> Self {
        self.vault_hint = hint.into();
        self
    }
}

/// handlebars 模板渲染器（strict 模式：缺字段直接报错，不让静默空渲染）。
pub struct PromptRenderer {
    hb: Handlebars<'static>,
}

impl std::fmt::Debug for PromptRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptRenderer")
            .field(
                "templates",
                &self.hb.get_templates().keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Default for PromptRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl PromptRenderer {
    /// 注册默认模板。
    pub fn new() -> Self {
        let mut hb = Handlebars::new();
        hb.set_strict_mode(true);
        hb.register_template_string(REACT_TEMPLATE_NAME, DEFAULT_REACT_TEMPLATE)
            .expect("内嵌默认模板编译失败（开发期错误）");
        Self { hb }
    }

    /// 注册/覆盖一个模板（字符串）。
    pub fn register_template(&mut self, name: &str, template: &str) -> Result<(), PromptError> {
        self.hb
            .register_template_string(name, template)
            .map_err(|e| PromptError::Template(e.to_string()))
    }

    /// 从文件注册/覆盖一个模板（.hbs）。
    pub fn register_file(&mut self, name: &str, path: &std::path::Path) -> Result<(), PromptError> {
        let template = std::fs::read_to_string(path)
            .map_err(|e| PromptError::Template(format!("读取 {} 失败: {e}", path.display())))?;
        self.register_template(name, &template)
    }

    /// 渲染 ReAct system prompt（用默认或已覆盖的模板）。
    pub fn render_react(&self, data: &ReactPromptData) -> Result<String, PromptError> {
        self.hb
            .render(REACT_TEMPLATE_NAME, data)
            .map_err(|e| PromptError::Render(e.to_string()))
    }
}

/// 便捷函数：从注册表直接产出默认 system prompt。
pub fn build_react_system_prompt(
    registry: &ToolRegistry,
    workspace: &str,
    max_steps: usize,
) -> Result<String, PromptError> {
    let data = ReactPromptData::from_registry(registry, workspace, max_steps);
    PromptRenderer::new().render_react(&data)
}

/// 便捷函数：从注册表 + Vault 产出带脱敏变量指引的 system prompt（绝不含明文）。
pub fn build_react_system_prompt_with_vault(
    registry: &ToolRegistry,
    workspace: &str,
    max_steps: usize,
    vault: &Vault,
) -> Result<String, PromptError> {
    let data = ReactPromptData::from_registry(registry, workspace, max_steps)
        .with_vault_hint(vault.prompt_hint(false));
    PromptRenderer::new().render_react(&data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{Permission, Tool};
    use async_trait::async_trait;

    struct Stub;

    #[async_trait]
    impl Tool for Stub {
        fn name(&self) -> &str {
            "read"
        }
        fn description(&self) -> &str {
            "读取工作区文件"
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        fn permission(&self) -> Permission {
            Permission::ReadOnly
        }
        async fn run(
            &self,
            _ctx: &crate::tool::Ctx,
            _args: serde_json::Value,
        ) -> Result<crate::tool::ToolOutput, crate::tool::ToolError> {
            Ok(crate::tool::ToolOutput::text("x"))
        }
    }

    fn registry() -> ToolRegistry {
        let mut r = ToolRegistry::new();
        r.add(Stub);
        r
    }

    #[test]
    fn renders_default_template_with_tools() {
        let prompt = build_react_system_prompt(&registry(), "/ws", 12).unwrap();
        assert!(prompt.contains("/ws"));
        assert!(prompt.contains("read"));
        assert!(prompt.contains("12"));
        // 精简模板不重复工具描述和完整黑名单，省 token
        assert!(!prompt.contains("读取工作区文件"));
        assert!(!prompt.contains("rm -rf"));
    }

    #[test]
    fn custom_template_overrides() {
        let mut r = PromptRenderer::new();
        r.register_template(
            "react_system",
            "自定义：{{workspace}} 的工具：{{#each tools}}{{name}} {{/each}}",
        )
        .unwrap();
        let data = ReactPromptData::from_registry(&registry(), "/x", 3);
        let out = r.render_react(&data).unwrap();
        assert_eq!(out, "自定义：/x 的工具：read ");
    }

    #[test]
    fn strict_mode_rejects_missing_field() {
        let mut r = PromptRenderer::new();
        r.register_template("react_system", "缺字段：{{nonexistent}}")
            .unwrap();
        let data = ReactPromptData::from_registry(&registry(), "/x", 3);
        assert!(r.render_react(&data).is_err());
    }

    #[test]
    fn template_file_can_be_registered() {
        let dir = std::env::temp_dir().join(format!("jojo-hbs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("custom.hbs");
        std::fs::write(&path, "文件模板 {{workspace}}").unwrap();
        let mut r = PromptRenderer::new();
        r.register_file("react_system", &path).unwrap();
        let data = ReactPromptData::from_registry(&registry(), "/from-file", 1);
        assert_eq!(r.render_react(&data).unwrap(), "文件模板 /from-file");
        std::fs::remove_dir_all(&dir).ok();
    }
}
