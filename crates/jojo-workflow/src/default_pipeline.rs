//! 内置默认流水线（PLAN.md M2-5）：analyze → plan → gather → generate →
//! review(loop≤2) → revise → archive。
//!
//! 卡点默认三处（Q9）：plan 后、review 后、归档前（goal 模式下只留归档终检）。

/// 默认流水线 YAML（内嵌；`jojo run` 不传定义文件时用它）。
pub const DEFAULT_PIPELINE_YAML: &str = include_str!("templates/default_pipeline.yml");

/// 解析内置默认流水线。
pub fn default_definition() -> Result<crate::WorkflowDefinition, crate::DefinitionError> {
    crate::WorkflowDefinition::from_yaml(DEFAULT_PIPELINE_YAML)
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
        assert_eq!(
            ids,
            vec![
                "analyze", "plan", "gather", "generate", "review", "revise", "archive"
            ]
        );
    }

    #[test]
    fn phases_follow_the_lifecycle() {
        let def = default_definition().unwrap();
        let phases: Vec<Phase> = def.nodes.iter().map(|n| n.phase).collect();
        assert_eq!(
            phases,
            vec![
                Phase::Analyzing,
                Phase::Planning,
                Phase::Gathering,
                Phase::Generating,
                Phase::Reviewing,
                Phase::Revising,
                Phase::AwaitingApproval,
            ]
        );
    }

    #[test]
    fn checkpoints_at_plan_review_archive() {
        let def = default_definition().unwrap();
        let checkpoint_ids: Vec<&str> = def
            .nodes
            .iter()
            .filter(|n| n.checkpoint)
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(checkpoint_ids, vec!["plan", "review", "archive"]);
        // 归档是末节点 → goal 模式下保留为终检
        let archive = def.nodes.last().unwrap();
        assert!(archive.checkpoint);
        assert!(def.is_last(def.nodes.len() - 1));
    }

    #[test]
    fn review_loops_to_revise_with_cap() {
        let def = default_definition().unwrap();
        let review = def.nodes.iter().find(|n| n.id == "review").unwrap();
        assert_eq!(review.role, Role::Reviewer);
        assert_eq!(review.loop_to.as_deref(), Some("revise"));
        assert_eq!(review.max_revisions, Some(2));
        let revise = def.nodes.iter().find(|n| n.id == "revise").unwrap();
        assert_eq!(revise.phase, Phase::Revising);
        assert_eq!(revise.loop_to.as_deref(), Some("review"));
    }

    #[test]
    fn node_tools_are_subsets_of_builtin_registry() {
        let def = default_definition().unwrap();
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

    #[test]
    fn generate_and_revise_write_draft() {
        let def = default_definition().unwrap();
        assert_eq!(
            def.nodes
                .iter()
                .find(|n| n.id == "generate")
                .unwrap()
                .main_output(),
            "draft"
        );
        assert_eq!(
            def.nodes
                .iter()
                .find(|n| n.id == "revise")
                .unwrap()
                .main_output(),
            "draft"
        );
        // plan 是 JSON 输出
        assert_eq!(
            def.nodes
                .iter()
                .find(|n| n.id == "plan")
                .unwrap()
                .output_ext,
            "json"
        );
    }
}
