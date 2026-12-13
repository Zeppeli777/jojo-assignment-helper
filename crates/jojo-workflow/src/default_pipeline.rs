//! 内置默认流水线（精简版 4 节点：plan → solve → review(loop≤1) → revise）
//! 以及极速单步模式（`--fast`：单节点直接出 report）。
//!
//! 正常通过路径仅 3 次 LLM 调用（`--fast` 仅 1 次），大幅节省 token 与耗时。

/// 默认流水线 YAML（内嵌；`jojo run` 不传定义文件时用它）。
pub const DEFAULT_PIPELINE_YAML: &str = include_str!("templates/default_pipeline.yml");

/// 极速单节点流水线 YAML（`jojo run --fast`）。
pub const FAST_PIPELINE_YAML: &str = r#"
name: fast-assignment
nodes:
  - id: solve
    role: solver
    phase: generating
    tools: [read, write, patch, shell, search, web_fetch, web_search, vault_list]
    inputs: [assignment]
    outputs: [report]
    checkpoint: true
"#;

/// 解析内置默认流水线。
pub fn default_definition() -> Result<crate::WorkflowDefinition, crate::DefinitionError> {
    crate::WorkflowDefinition::from_yaml(DEFAULT_PIPELINE_YAML)
}

/// 解析极速单节点流水线。
pub fn fast_definition() -> Result<crate::WorkflowDefinition, crate::DefinitionError> {
    crate::WorkflowDefinition::from_yaml(FAST_PIPELINE_YAML)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Role;
    use jojo_kernel::Phase;

    #[test]
    fn default_pipeline_parses_and_validates() {
        let def = default_definition().unwrap();
        assert_eq!(def.name, "default-assignment");
        let ids: Vec<&str> = def.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["plan", "solve", "review", "revise"]);
    }

    #[test]
    fn phases_follow_the_lifecycle() {
        let def = default_definition().unwrap();
        let phases: Vec<Phase> = def.nodes.iter().map(|n| n.phase).collect();
        assert_eq!(
            phases,
            vec![
                Phase::Planning,
                Phase::Generating,
                Phase::Reviewing,
                Phase::Revising,
            ]
        );
    }

    #[test]
    fn checkpoints_at_plan_and_review() {
        let def = default_definition().unwrap();
        let checkpoint_ids: Vec<&str> = def
            .nodes
            .iter()
            .filter(|n| n.checkpoint)
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(checkpoint_ids, vec!["plan", "review"]);
    }

    #[test]
    fn review_loops_to_revise_with_cap() {
        let def = default_definition().unwrap();
        let review = def.nodes.iter().find(|n| n.id == "review").unwrap();
        assert_eq!(review.role, Role::Reviewer);
        assert_eq!(review.loop_to.as_deref(), Some("revise"));
        assert_eq!(review.max_revisions, Some(1));
        let revise = def.nodes.iter().find(|n| n.id == "revise").unwrap();
        assert_eq!(revise.phase, Phase::Revising);
        assert_eq!(revise.loop_to.as_deref(), Some("review"));
    }

    #[test]
    fn node_tools_are_subsets_of_builtin_registry() {
        for def in [default_definition().unwrap(), fast_definition().unwrap()] {
            let registry = jojo_tools::default_registry(jojo_tools::ShellBackend::GitBash);
            for node in &def.nodes {
                for tool in &node.tools {
                    assert!(
                        registry.contains(tool),
                        "节点 {} 引用了不存在的工具 {tool}",
                        node.id
                    );
                }
            }
        }
    }

    #[test]
    fn solve_and_revise_write_report_and_plan_is_md() {
        let def = default_definition().unwrap();
        assert_eq!(
            def.nodes
                .iter()
                .find(|n| n.id == "solve")
                .unwrap()
                .main_output(),
            "report"
        );
        assert_eq!(
            def.nodes
                .iter()
                .find(|n| n.id == "revise")
                .unwrap()
                .main_output(),
            "report"
        );
        assert_eq!(
            def.nodes
                .iter()
                .find(|n| n.id == "plan")
                .unwrap()
                .output_ext,
            "md"
        );
    }

    #[test]
    fn fast_pipeline_has_single_solve_node() {
        let def = fast_definition().unwrap();
        assert_eq!(def.nodes.len(), 1);
        assert_eq!(def.nodes[0].id, "solve");
        assert_eq!(def.nodes[0].main_output(), "report");
        assert!(def.nodes[0].checkpoint);
    }
}
