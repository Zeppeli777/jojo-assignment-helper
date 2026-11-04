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
            "通读作业需求，产出结构化分析：涉及的知识点、约束条件、交付物清单、\
                    潜在难点。不要开始解题，只输出分析。"
        }
        Planner => {
            "基于分析结论，把作业拆解为可执行的任务计划：步骤顺序、每步的输入/产出、\
                   验收标准。输出为 JSON（steps 数组，每步含 id/description/acceptance）。"
        }
        Gatherer => {
            "为解题收集资料：优先读工作区已有材料，不足时用 search / web_fetch / \
                     web_search 检索。整理成「要点 + 来源 URL」清单，不要写成最终解答。"
        }
        Solver => {
            "根据计划与材料完成作业：写出完整、可直接提交的解答/代码/报告。\
                   工作区里的中间产物用 write 工具落盘；最终成果作为你的回复文本。"
        }
        Reviewer => {
            "审核当前稿件。逐条检查：正确性、完整性、格式规范、引用是否齐全。\
                     最后一行必须给出判定（格式见附加规则）。"
        }
        Archivist => {
            "整理归档：基于全部工件写出最终报告（结论 + 关键过程 + 参考文献），\
                      并指出工件清单里各文件的角色。"
        }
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

    /// 注册自定义模板（YAML 节点 `prompt:` 指向的 .hbs）。
    pub fn register_file(&mut self, path: &std::path::Path) -> Result<(), PromptError> {
        let template = std::fs::read_to_string(path)
            .map_err(|e| PromptError::Template(format!("读取 {} 失败: {e}", path.display())))?;
        self.hb
            .register_template_string(NODE_TEMPLATE_NAME, &template)
            .map_err(|e| PromptError::Template(e.to_string()))
    }

    pub fn render(&self, data: &NodePromptData) -> Result<String, PromptError> {
        self.hb
            .render(NODE_TEMPLATE_NAME, data)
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
        let out = NodePromptRenderer::new().render(&data()).unwrap();
        assert!(out.contains("/ws"));
        assert!(out.contains("generating"));
        assert!(out.contains("`read`"));
        assert!(out.contains("读文件"));
        assert!(out.contains("步骤一"));
        assert!(out.contains("draft"));
        assert!(out.contains("solver"));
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
        r.register_file(&path).unwrap();
        assert_eq!(r.render(&data()).unwrap(), "自定义角色 solver 在 /ws 干活");
    }
}
