//! [`ToolRegistry`]：工具注册表，按名字/权限过滤工具子集（PLAN.md M1-1）。
//!
//! workflow 节点（角色）只挂载工具子集：分析角色只读，生成角色可写工作区，
//! 执行角色可跑 shell——过滤粒度到「名字清单」与「权限天花板」两种。

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::tool::{Permission, Tool, ToolSchema, schema_of};

/// 线程安全的工具注册表。
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册具体工具。
    pub fn add<T: Tool + 'static>(&mut self, tool: T) -> &mut Self {
        let name = tool.name().to_string();
        self.tools.insert(name, Arc::new(tool));
        self
    }

    /// 注册已装箱的工具。
    pub fn add_arc(&mut self, tool: Arc<dyn Tool>) -> &mut Self {
        self.tools.insert(tool.name().to_string(), tool);
        self
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.tools.contains_key(name)
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// 全部工具名（字典序，保证 prompt 渲染确定性）。
    pub fn names(&self) -> Vec<&str> {
        self.tools.keys().map(String::as_str).collect()
    }

    /// 全部 schema（字典序）。
    pub fn schemas(&self) -> Vec<ToolSchema> {
        self.tools.values().map(|t| schema_of(t.as_ref())).collect()
    }

    /// 按名字取子集；名字不存在时忽略并在 debug 构建下告警。
    pub fn subset(&self, names: &[&str]) -> Self {
        let mut out = Self::new();
        for name in names {
            match self.tools.get(*name) {
                Some(t) => {
                    out.tools.insert((*name).to_string(), t.clone());
                }
                None => tracing::warn!(tool = name, "subset 中指定的工具不存在，已跳过"),
            }
        }
        out
    }

    /// 权限不高于 `ceiling` 的工具子集（「权限天花板」过滤）。
    pub fn with_max_permission(&self, ceiling: Permission) -> Self {
        let mut out = Self::new();
        for (name, tool) in &self.tools {
            if tool.permission() <= ceiling {
                out.tools.insert(name.clone(), tool.clone());
            }
        }
        out
    }

    /// 合并另一个注册表（同名覆盖；M4-3：GUI 节点追加 computer-use 工具）。
    pub fn extend(&mut self, other: ToolRegistry) {
        for (name, tool) in other.tools {
            self.tools.insert(name, tool);
        }
    }

    /// 全表最高权限（无工具时为 `ReadOnly`）。
    pub fn max_permission(&self) -> Permission {
        self.tools
            .values()
            .map(|t| t.permission())
            .max()
            .unwrap_or(Permission::ReadOnly)
    }
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRegistry")
            .field("tools", &self.names())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Ctx;
    use async_trait::async_trait;
    use serde_json::json;

    struct Stub {
        name: &'static str,
        permission: Permission,
    }

    #[async_trait]
    impl Tool for Stub {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "桩工具"
        }
        fn parameters_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn permission(&self) -> Permission {
            self.permission
        }
        async fn run(
            &self,
            _ctx: &Ctx,
            _args: serde_json::Value,
        ) -> Result<crate::tool::ToolOutput, crate::tool::ToolError> {
            Ok(crate::tool::ToolOutput::text("stub"))
        }
    }

    fn registry() -> ToolRegistry {
        let mut r = ToolRegistry::new();
        r.add(Stub {
            name: "read",
            permission: Permission::ReadOnly,
        })
        .add(Stub {
            name: "search",
            permission: Permission::ReadOnly,
        })
        .add(Stub {
            name: "write",
            permission: Permission::Write,
        })
        .add(Stub {
            name: "shell",
            permission: Permission::Exec,
        });
        r
    }

    #[test]
    fn register_get_contains() {
        let r = registry();
        assert_eq!(r.len(), 4);
        assert!(r.contains("read"));
        assert!(!r.contains("nope"));
        assert!(r.get("shell").is_some());
    }

    #[test]
    fn names_are_sorted_for_determinism() {
        let r = registry();
        assert_eq!(r.names(), vec!["read", "search", "shell", "write"]);
    }

    #[test]
    fn subset_by_names_skips_missing() {
        let r = registry();
        let sub = r.subset(&["read", "write", "ghost"]);
        assert_eq!(sub.names(), vec!["read", "write"]);
    }

    #[test]
    fn with_max_permission_filters_by_ceiling() {
        let r = registry();
        let ro = r.with_max_permission(Permission::ReadOnly);
        assert_eq!(ro.names(), vec!["read", "search"]);
        let rw = r.with_max_permission(Permission::Write);
        assert_eq!(rw.names(), vec!["read", "search", "write"]);
        assert_eq!(r.max_permission(), Permission::Exec);
    }

    #[test]
    fn schemas_carry_name_and_parameters() {
        let r = registry();
        let schemas = r.schemas();
        assert_eq!(schemas.len(), 4);
        let read = schemas.iter().find(|s| s.name == "read").unwrap();
        assert_eq!(read.parameters["type"], "object");
    }

    #[tokio::test]
    async fn subset_tools_still_runnable() {
        let r = registry();
        let sub = r.subset(&["read"]);
        let ctx = Ctx::new("/ws");
        let out = sub.get("read").unwrap().run(&ctx, json!({})).await.unwrap();
        assert_eq!(out.content, "stub");
    }
}
