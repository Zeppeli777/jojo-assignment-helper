//! Workflow 定义：YAML → 节点（PLAN.md M2-3）。
//!
//! ```yaml
//! name: default-assignment
//! nodes:
//!   - id: analyze
//!     role: analyst          # analyst|planner|gatherer|solver|reviewer|archivist
//!     phase: analyzing       # 节点执行时作业所处阶段
//!     tools: [read, search]  # 挂载的工具子集（全量表里过滤）
//!     inputs: [assignment]   # 输入工件逻辑名（assignment = 原始需求）
//!     outputs: [analysis]    # 输出工件逻辑名（第一个为主输出）
//!     output_ext: md         # 主输出扩展名（默认 md）
//!     checkpoint: true       # 节点完成后暂停等人工确认（Q9）
//!     loop_to: revise        # 审核打回时跳回的节点
//!     max_revisions: 2       # 最大打回次数
//! ```
//!
//! YAML 库选型：serde_yaml 已停止维护，选用其社区维护分支 **serde_yml**
//! （API 兼容，`from_str`/`to_string` 同语义）。

use std::path::Path;

use jojo_kernel::Phase;
use serde::{Deserialize, Serialize};

/// 节点角色（决定提示词模板与默认工具集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// 需求分析。
    Analyst,
    /// 任务规划。
    Planner,
    /// 资料收集。
    Gatherer,
    /// 解题/生成。
    Solver,
    /// 质量审核。
    Reviewer,
    /// 归档整理。
    Archivist,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Analyst => "analyst",
            Self::Planner => "planner",
            Self::Gatherer => "gatherer",
            Self::Solver => "solver",
            Self::Reviewer => "reviewer",
            Self::Archivist => "archivist",
        }
    }
}

/// 一个 workflow 节点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeDef {
    pub id: String,
    pub role: Role,
    /// 节点执行时作业所处阶段。
    pub phase: Phase,
    /// 挂载的工具名（在 engine 的全量注册表里取子集）。
    #[serde(default)]
    pub tools: Vec<String>,
    /// 输入工件逻辑名；`assignment` 特指原始需求（meta.source）。
    #[serde(default)]
    pub inputs: Vec<String>,
    /// 输出工件逻辑名（第一个为主输出）。
    #[serde(default)]
    pub outputs: Vec<String>,
    /// 主输出扩展名（默认 md）。
    #[serde(default = "default_ext")]
    pub output_ext: String,
    /// 自定义 .hbs 提示词路径（缺省用角色内置模板）。
    #[serde(default)]
    pub prompt: Option<String>,
    /// 节点完成后是否暂停等人工确认（Q9 节点卡点）。
    #[serde(default)]
    pub checkpoint: bool,
    /// GUI 执行模式（M4-3）：节点 agent 额外挂载 computer-use 工具
    /// （screenshot/mouse_click/type_text/key_press/ui_read），
    /// 在实验软件里按步骤完成操作，全程截图留证。
    #[serde(default)]
    pub gui: bool,
    /// 审核打回时跳回的节点 id（reviewer 专用）。
    #[serde(default)]
    pub loop_to: Option<String>,
    /// 最大打回次数（reviewer 专用）。
    #[serde(default)]
    pub max_revisions: Option<u32>,
}

fn default_ext() -> String {
    "md".to_string()
}

impl NodeDef {
    /// 主输出工件逻辑名（无 outputs 时用节点 id）。
    pub fn main_output(&self) -> &str {
        self.outputs
            .first()
            .map(String::as_str)
            .unwrap_or(self.id.as_str())
    }
}

/// workflow 定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowDefinition {
    pub name: String,
    pub nodes: Vec<NodeDef>,
}

/// 定义错误。
#[derive(Debug, thiserror::Error)]
pub enum DefinitionError {
    #[error("YAML 解析失败: {0}")]
    Parse(String),

    #[error("读取 {path} 失败: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },

    #[error("定义校验失败: {0}")]
    Invalid(String),
}

impl WorkflowDefinition {
    /// 从 YAML 字符串解析并校验。
    pub fn from_yaml(yaml: &str) -> Result<Self, DefinitionError> {
        let def: WorkflowDefinition =
            serde_yml::from_str(yaml).map_err(|e| DefinitionError::Parse(e.to_string()))?;
        def.validate()?;
        Ok(def)
    }

    /// 从文件解析并校验。
    pub fn from_file(path: &Path) -> Result<Self, DefinitionError> {
        let text = std::fs::read_to_string(path).map_err(|e| DefinitionError::Io {
            path: path.display().to_string(),
            source: e,
        })?;
        Self::from_yaml(&text)
    }

    /// 结构校验：id 唯一、loop_to 指向存在的节点、阶段序列合法。
    pub fn validate(&self) -> Result<(), DefinitionError> {
        if self.nodes.is_empty() {
            return Err(DefinitionError::Invalid("nodes 不能为空".into()));
        }
        let mut ids = std::collections::HashSet::new();
        for node in &self.nodes {
            if !ids.insert(node.id.clone()) {
                return Err(DefinitionError::Invalid(format!(
                    "节点 id 重复: {}",
                    node.id
                )));
            }
        }
        for node in &self.nodes {
            if let Some(target) = &node.loop_to {
                if !ids.contains(target) {
                    return Err(DefinitionError::Invalid(format!(
                        "节点 {} 的 loop_to 指向不存在的节点: {target}",
                        node.id
                    )));
                }
                // 打回决策点（reviewer）必须设上限，否则可能无限循环；
                // 其他角色的 loop_to 是无条件跳转（如 revise → review 复审）。
                if node.role == Role::Reviewer && node.max_revisions.is_none() {
                    return Err(DefinitionError::Invalid(format!(
                        "reviewer 节点 {} 有 loop_to 但未设 max_revisions",
                        node.id
                    )));
                }
            }
            for tool in &node.tools {
                if tool.trim().is_empty() {
                    return Err(DefinitionError::Invalid(format!(
                        "节点 {} 的工具名有空项",
                        node.id
                    )));
                }
            }
        }
        Ok(())
    }

    /// 按 id 找节点下标。
    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }

    /// 是否最后一个节点（goal 模式下只有末节点的 checkpoint 保留）。
    pub fn is_last(&self, idx: usize) -> bool {
        idx + 1 == self.nodes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
name: demo
nodes:
  - id: analyze
    role: analyst
    phase: analyzing
    tools: [read, search]
    inputs: [assignment]
    outputs: [analysis]
  - id: plan
    role: planner
    phase: planning
    inputs: [analysis]
    outputs: [plan]
    output_ext: json
    checkpoint: true
  - id: review
    role: reviewer
    phase: reviewing
    inputs: [draft]
    outputs: [review]
    loop_to: revise
    max_revisions: 2
  - id: revise
    role: solver
    phase: revising
    inputs: [draft, review]
    outputs: [draft]
    loop_to: review
"#;

    #[test]
    fn parses_yaml() {
        let def = WorkflowDefinition::from_yaml(SAMPLE).unwrap();
        assert_eq!(def.name, "demo");
        assert_eq!(def.nodes.len(), 4);
        let plan = &def.nodes[1];
        assert_eq!(plan.role, Role::Planner);
        assert_eq!(plan.phase, Phase::Planning);
        assert!(plan.checkpoint);
        assert_eq!(plan.output_ext, "json");
        assert_eq!(plan.inputs, vec!["analysis"]);
        assert_eq!(def.nodes[0].tools, vec!["read", "search"]);
    }

    #[test]
    fn defaults_applied() {
        let yaml = r#"
name: mini
nodes:
  - id: only
    role: solver
    phase: generating
"#;
        let def = WorkflowDefinition::from_yaml(yaml).unwrap();
        let node = &def.nodes[0];
        assert!(node.tools.is_empty());
        assert!(node.inputs.is_empty());
        assert_eq!(node.output_ext, "md");
        assert!(!node.checkpoint);
        assert_eq!(node.main_output(), "only");
    }

    #[test]
    fn rejects_duplicate_ids() {
        let yaml = r#"
name: bad
nodes:
  - {id: a, role: solver, phase: generating}
  - {id: a, role: solver, phase: reviewing}
"#;
        let err = WorkflowDefinition::from_yaml(yaml).unwrap_err();
        assert!(err.to_string().contains("重复"), "实际 {err}");
    }

    #[test]
    fn rejects_dangling_loop_to() {
        let yaml = r#"
name: bad
nodes:
  - {id: a, role: reviewer, phase: reviewing, loop_to: ghost, max_revisions: 1}
"#;
        let err = WorkflowDefinition::from_yaml(yaml).unwrap_err();
        assert!(err.to_string().contains("ghost"), "实际 {err}");
    }

    #[test]
    fn reviewer_loop_to_requires_max_revisions() {
        let yaml = r#"
name: bad
nodes:
  - {id: a, role: reviewer, phase: reviewing, loop_to: a}
"#;
        let err = WorkflowDefinition::from_yaml(yaml).unwrap_err();
        assert!(err.to_string().contains("max_revisions"), "实际 {err}");
    }

    #[test]
    fn non_reviewer_loop_to_needs_no_cap() {
        // solver 的无条件跳转（revise → review）合法
        let yaml = r#"
name: ok
nodes:
  - {id: a, role: solver, phase: revising, loop_to: b}
  - {id: b, role: reviewer, phase: reviewing}
"#;
        assert!(WorkflowDefinition::from_yaml(yaml).is_ok());
    }

    #[test]
    fn rejects_empty_nodes() {
        let err = WorkflowDefinition::from_yaml("name: empty\nnodes: []").unwrap_err();
        assert!(err.to_string().contains("不能为空"), "实际 {err}");
    }

    #[test]
    fn rejects_broken_yaml() {
        let err = WorkflowDefinition::from_yaml("name: [unclosed").unwrap_err();
        assert!(matches!(err, DefinitionError::Parse(_)));
    }

    #[test]
    fn index_of_and_is_last() {
        let def = WorkflowDefinition::from_yaml(SAMPLE).unwrap();
        assert_eq!(def.index_of("plan"), Some(1));
        assert_eq!(def.index_of("ghost"), None);
        assert!(!def.is_last(0));
        assert!(def.is_last(3));
    }

    #[test]
    fn from_file_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf.yml");
        std::fs::write(&path, SAMPLE).unwrap();
        let def = WorkflowDefinition::from_file(&path).unwrap();
        assert_eq!(def.name, "demo");
        // 序列化回 YAML 再解析应等价（serde 双向）
        let yaml = serde_yml::to_string(&def).unwrap();
        let again = WorkflowDefinition::from_yaml(&yaml).unwrap();
        assert_eq!(def, again);
    }

    #[test]
    fn from_file_missing_is_io_error() {
        let err = WorkflowDefinition::from_file(Path::new("/nope/nope.yml")).unwrap_err();
        assert!(matches!(err, DefinitionError::Io { .. }));
    }
}
