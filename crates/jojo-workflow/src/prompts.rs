//! 角色提示词模板（PLAN.md M1-6 / M2-5）：handlebars 渲染。
//!
//! 一个共享骨架 + 每角色的任务指令；节点可在 YAML 里用 `prompt:` 挂自定义
//! .hbs 完全覆盖。

use handlebars::Handlebars;
use jojo_kernel::{PromptError, ToolBrief};

/// 共享骨架（`{{role}}` / `{{instruction}}` / `{{inputs_block}}` 等由引擎填）。
pub const NODE_TEMPLATE: &str = include_str!("templates/node_system.hbs");

/// 模板名。
pub const NODE_TEMPLATE_NAME: &str = "node_system";

/// 渲染节点 system prompt 的数据。
#[derive(Debug, Clone, serde::Serialize)]
pub struct NodePromptData {
    pub role: String,
    pub workspace: String,
    pub phase: String,
    pub tools: Vec<ToolBrief>,
    /// 输入材料文本（引擎预渲染，含工件名与内容）。
    pub inputs_block: String,
    /// 角色任务指令。
    pub instruction: String,
    /// 附加规则（审核者的 VERDICT 协议、生成声明等）。
    pub extra_rules: String,
    /// 主输出工件名（告诉 LLM 最终文本会存成它）。
    pub output_name: String,
}

/// 角色任务指令。
pub fn role_instruction(role: crate::Role) -> &'static str {
    use crate::Role::*;
    match role {
        Analyst => {
            "通读作业需求，精炼产出分析：核心知识点、约束条件、交付物清单与难点。只做分析不解题。"
        }
        Planner => {
            "直接根据「输入材料」用 Markdown 编号列表制定可执行计划（每步含目标、要点与验收标准）。仅当输入明确引用工作区文件时才用 read/search，否则不要探索目录，直接输出计划。"
        }
        Gatherer => {
            "优先读工作区已有材料，不足时用 search / web_fetch / web_search 检索。整理「要点 + 来源 URL」清单。"
        }
        Solver => {
            "直接根据「输入材料」产出完整、可直接提交的 Markdown 解答或报告；仅当题目要求写代码或需要实验验证时才调用 write/shell（合并为 1~2 次调用，勿拆过多小脚本或扫描无关文件）。"
        }
        Reviewer => {
            "对照原始需求审核当前成果：仅列具体缺陷（正确性/完整性/引用/格式），无问题则简述通过理由。最后一行必须给出 VERDICT 判定。"
        }
        Archivist => "汇总已有工件，整理出可直接提交的最终报告（结论 + 关键过程 + 参考文献）。",
    }
}

/// 审核者的 VERDICT 协议（Q5：提交就绪检查 + 打回机制）。
pub const REVIEWER_VERDICT_RULES: &str = "\
## 判定协议（必须遵守）
- 全部检查通过：回复最后一行写 `VERDICT: PASS`
- 需要修改：最后一行写 `VERDICT: REVISE: <一句话原因>`（原因写最关键的问题）
- 「提交就绪」检查项：格式符合要求、内容完整无占位符、引用/来源齐全、\
  无明显知识性错误。任一不满足即 REVISE。
- 只判定一次，不要在 VERDICT 行前后再加解释。";

/// 生成声明（Q5：配置项，默认关）。
pub fn disclaimer_rule(enabled: bool) -> String {
    if enabled {
        "\n## 生成声明\n在报告开头注明：本文由 jojo-assignment-helper 辅助生成，请核对后提交。"
            .to_string()
    } else {
        String::new()
    }
}

/// 渲染器（strict 模式 + 自定义模板可覆盖）。
pub struct NodePromptRenderer {
    hb: Handlebars<'static>,
}

impl Default for NodePromptRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl NodePromptRenderer {
    pub fn new() -> Self {
        let mut hb = Handlebars::new();
        hb.set_strict_mode(true);
        hb.register_template_string(NODE_TEMPLATE_NAME, NODE_TEMPLATE)
            .expect("内嵌节点模板编译失败（开发期错误）");
        Self { hb }
    }

    /// 按指定模板名注册自定义模板（避免某节点的自定义模板污染后续节点）。
    pub fn register_file_as(
        &mut self,
        name: &str,
        path: &std::path::Path,
    ) -> Result<(), PromptError> {
        let template = std::fs::read_to_string(path)
            .map_err(|e| PromptError::Template(format!("读取 {} 失败: {e}", path.display())))?;
        self.hb
            .register_template_string(name, &template)
            .map_err(|e| PromptError::Template(e.to_string()))
    }

    pub fn render_named(&self, name: &str, data: &NodePromptData) -> Result<String, PromptError> {
        self.hb
            .render(name, data)
            .map_err(|e| PromptError::Render(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Role;

    fn data() -> NodePromptData {
        NodePromptData {
            role: "solver".into(),
            workspace: "/ws".into(),
            phase: "generating".into(),
            tools: vec![ToolBrief {
                name: "read".into(),
                description: "读文件".into(),
            }],
            inputs_block: "### plan\n步骤一".into(),
            instruction: role_instruction(Role::Solver).into(),
            extra_rules: String::new(),
            output_name: "draft".into(),
        }
    }

    #[test]
    fn renders_skeleton_with_data() {
        let out = NodePromptRenderer::new()
            .render_named(NODE_TEMPLATE_NAME, &data())
            .unwrap();
        assert!(out.contains("/ws"));
        assert!(out.contains("generating"));
        assert!(out.contains("read"));
        assert!(out.contains("draft"));
        assert!(out.contains("solver"));
        // system 模板不再重复 inputs_block 和冗长工具描述
        assert!(!out.contains("步骤一"));
        assert!(!out.contains("读文件"));
    }

    #[test]
    fn reviewer_rules_mention_verdict() {
        assert!(REVIEWER_VERDICT_RULES.contains("VERDICT: PASS"));
        assert!(REVIEWER_VERDICT_RULES.contains("VERDICT: REVISE"));
        assert!(REVIEWER_VERDICT_RULES.contains("提交就绪"));
    }

    #[test]
    fn disclaimer_defaults_off() {
        assert!(disclaimer_rule(false).is_empty());
        assert!(disclaimer_rule(true).contains("辅助生成"));
    }

    #[test]
    fn every_role_has_instruction() {
        for role in [
            Role::Analyst,
            Role::Planner,
            Role::Gatherer,
            Role::Solver,
            Role::Reviewer,
            Role::Archivist,
        ] {
            assert!(!role_instruction(role).is_empty(), "{role:?} 缺指令");
        }
    }

    #[test]
    fn custom_template_file_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("custom.hbs");
        std::fs::write(&path, "自定义角色 {{role}} 在 {{workspace}} 干活").unwrap();
        let mut r = NodePromptRenderer::new();
        r.register_file_as(NODE_TEMPLATE_NAME, &path).unwrap();
        assert_eq!(
            r.render_named(NODE_TEMPLATE_NAME, &data()).unwrap(),
            "自定义角色 solver 在 /ws 干活"
        );
    }
}
