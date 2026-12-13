//! Tool 体系（PLAN.md M1-1）：`Tool` trait、权限分级、注册表、执行上下文。
//!
//! 设计要点：
//! - `Tool` trait 与 jojo-llm 的 wire 类型解耦：schema 在这里派生，
//!   通过 [`ToolSchema::to_llm`] 转成 provider 所需的 [`jojo_llm::ToolDefinition`]；
//! - 权限分三级：`ReadOnly < Write < Exec`（M4 增加 `Gui`），不同 workflow
//!   节点（角色）只挂载工具子集（`Ord` 派生支持「权限天花板」比较）；
//! - 所有工具参数用 `schemars` 派生 JSON Schema，`fn parameters_schema` 由
//!   [`schema_for`] 一行实现。

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 工具权限级别。`Ord` 序即危险程度序（ReadOnly 最安全）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// 只读：读文件、搜索、抓 URL。不进审批队列。
    ReadOnly,
    /// 写：创建/修改工作区文件。默认进审批队列。
    Write,
    /// 执行：跑 shell 命令。默认进审批队列。
    Exec,
    /// GUI 自动化（M4 预留：截图/键鼠注入）。
    Gui,
}

impl Permission {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Write => "write",
            Self::Exec => "exec",
            Self::Gui => "gui",
        }
    }

    pub fn is_read_only(&self) -> bool {
        matches!(self, Self::ReadOnly)
    }

    /// 是否需要人工审批（非只读都要）。
    pub fn needs_approval(&self) -> bool {
        !self.is_read_only()
    }
}

/// 工具的 JSON Schema 描述（协议无关，可转 LLM wire 类型）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    /// JSON Schema（schemars 派生）。
    pub parameters: Value,
}

impl ToolSchema {
    /// 转成 jojo-llm 的 wire 定义。
    pub fn to_llm(&self) -> jojo_llm::ToolDefinition {
        jojo_llm::ToolDefinition {
            name: self.name.clone(),
            description: self.description.clone(),
            parameters: self.parameters.clone(),
        }
    }
}

/// 从类型派生 JSON Schema（配合 `#[derive(schemars::JsonSchema)]` 的参数结构体）。
/// 去掉 `$schema` 和顶层 `title`，减少每次请求的工具定义 token 开销。
pub fn schema_for<T: schemars::JsonSchema>() -> Value {
    let mut val = serde_json::to_value(schemars::schema_for!(T))
        .expect("schemars Schema 序列化为 Value 不应失败");
    if let Some(obj) = val.as_object_mut() {
        obj.remove("$schema");
        obj.remove("title");
    }
    val
}

/// 工具执行结果。`is_error` 区分「正常输出」与「失败/拒绝」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
        }
    }

    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
        }
    }

    /// 审批被拒绝时的结果（供 runner 转成 tool 消息回喂 LLM）。
    pub fn denied(target: &str) -> Self {
        Self::error(format!("审批被拒绝：{target}"))
    }
}

/// 工具执行错误。
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("参数错误: {0}")]
    InvalidArgs(String),

    #[error("工具未找到: {0}")]
    NotFound(String),

    #[error("执行失败: {0}")]
    Execution(String),

    #[error("执行超时")]
    Timeout,

    #[error("被拒绝: {0}")]
    Denied(String),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

/// 执行上下文：工作区根目录 + 路径安全解析。
#[derive(Debug, Clone)]
pub struct Ctx {
    pub workspace_root: PathBuf,
}

impl Ctx {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
        }
    }

    /// 当前目录为默认工作区。
    pub fn cwd() -> std::io::Result<Self> {
        Ok(Self {
            workspace_root: std::env::current_dir()?,
        })
    }

    /// 把工具参数里的路径解析为 workspace 内绝对路径。
    ///
    /// 规则：相对路径基于 `workspace_root`；绝对路径原样采用；
    /// `..` 段被规范化展开，展开后越出 workspace 的一律拒绝
    /// （不解析符号链接——防逃逸的完整性保证留给 M2 的工件协议）。
    pub fn resolve(&self, rel: &str) -> Result<PathBuf, ToolError> {
        if rel.trim().is_empty() {
            return Err(ToolError::InvalidArgs("路径为空".into()));
        }
        let joined = if Path::new(rel).is_absolute() {
            PathBuf::from(rel)
        } else {
            self.workspace_root.join(rel)
        };
        let mut normalized = PathBuf::new();
        for comp in joined.components() {
            match comp {
                Component::ParentDir => {
                    if !normalized.pop() {
                        return Err(ToolError::InvalidArgs(format!("路径越出 workspace：{rel}")));
                    }
                }
                other => normalized.push(other.as_os_str()),
            }
        }
        let ws = normalize_path(&self.workspace_root);
        if !normalized.starts_with(&ws) {
            return Err(ToolError::InvalidArgs(format!("路径越出 workspace：{rel}")));
        }
        Ok(normalized)
    }
}

/// 纯 lexical 规范化（不解符号链接，仅折叠 `.`/`..`）。
pub(crate) fn normalize_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 工具 trait。实现方只需关心「做什么」，审批与审计由 runner/网关负责。
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;

    fn description(&self) -> &str;

    /// 参数 JSON Schema（通常为 `schema_for::<ArgsType>()`）。
    fn parameters_schema(&self) -> Value;

    fn permission(&self) -> Permission;

    /// 审批目标字符串（如文件路径 / shell 命令）。
    /// 默认 `None`：用整个 args JSON 作为目标。
    fn approval_target(&self, args: &Value) -> Option<String> {
        let _ = args;
        None
    }

    async fn run(&self, ctx: &Ctx, args: Value) -> Result<ToolOutput, ToolError>;
}

/// 从具体工具取 schema 的便捷方法（trait 对象的统一入口）。
pub fn schema_of(tool: &dyn Tool) -> ToolSchema {
    ToolSchema {
        name: tool.name().to_string(),
        description: tool.description().to_string(),
        parameters: tool.parameters_schema(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_ordering_is_danger_order() {
        assert!(Permission::ReadOnly < Permission::Write);
        assert!(Permission::Write < Permission::Exec);
        assert!(Permission::Exec < Permission::Gui);
        assert!(!Permission::ReadOnly.needs_approval());
        assert!(Permission::Write.needs_approval());
    }

    #[test]
    fn resolve_relative_and_reject_escape() {
        // 用绝对路径的临时目录做 workspace（Windows/Linux 语义一致）
        let ws = std::env::temp_dir().join("jojo-ctx-test");
        let ctx = Ctx::new(&ws);
        // 相对路径 → workspace 内
        assert_eq!(ctx.resolve("a/b.txt").unwrap(), ws.join("a/b.txt"));
        // .. 规范化后仍在 workspace 内：允许
        assert_eq!(ctx.resolve("a/../b.txt").unwrap(), ws.join("b.txt"));
        // workspace 内的绝对路径：原样采用
        assert_eq!(
            ctx.resolve(ws.join("x.txt").to_str().unwrap()).unwrap(),
            ws.join("x.txt")
        );
        // 逃逸：拒绝
        assert!(ctx.resolve("../evil").is_err());
        assert!(ctx.resolve("a/../../evil").is_err());
        assert!(ctx.resolve("").is_err());
        // workspace 外的绝对路径：拒绝
        let outside = std::env::temp_dir().join("jojo-ctx-other/x.txt");
        assert!(ctx.resolve(outside.to_str().unwrap()).is_err());
    }

    #[test]
    fn tool_output_helpers() {
        assert!(!ToolOutput::text("ok").is_error);
        assert!(ToolOutput::error("boom").is_error);
        assert!(ToolOutput::denied("rm -rf /").is_error);
    }

    #[test]
    fn schema_for_generates_object_schema() {
        #[derive(schemars::JsonSchema)]
        #[allow(dead_code)]
        struct Args {
            path: String,
            limit: Option<u32>,
        }
        let schema = schema_for::<Args>();
        assert_eq!(schema["type"], "object");
        assert!(schema.get("$schema").is_none(), "应去掉冗余 $schema");
        assert!(schema.get("title").is_none(), "应去掉冗余顶层 title");
        let props = schema["properties"].as_object().unwrap();
        assert!(props.contains_key("path"));
        assert!(props.contains_key("limit"));
    }
}
