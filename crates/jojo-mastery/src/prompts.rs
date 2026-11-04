//! 提示词模板（mastery 四件套：抽取 / 教练 / 概念卡 / 报告）。

use handlebars::Handlebars;
use jojo_kernel::PromptError;

/// 概念抽取模板。
pub const EXTRACT_TEMPLATE: &str = include_str!("templates/extract.hbs");
/// 费曼教练 system prompt。
pub const COACH_TEMPLATE: &str = include_str!("templates/coach.hbs");
/// 概念卡模板。
pub const CARD_TEMPLATE: &str = include_str!("templates/card.hbs");
/// 掌握度报告模板。
pub const REPORT_TEMPLATE: &str = include_str!("templates/report.hbs");

const EXTRACT_NAME: &str = "extract";
const COACH_NAME: &str = "coach";
const CARD_NAME: &str = "card";
const REPORT_NAME: &str = "report";

/// mastery 渲染器（strict 模式）。
pub struct MasteryRenderer {
    hb: Handlebars<'static>,
}

impl Default for MasteryRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl MasteryRenderer {
    pub fn new() -> Self {
        let mut hb = Handlebars::new();
        hb.set_strict_mode(true);
        for (name, tpl) in [
            (EXTRACT_NAME, EXTRACT_TEMPLATE),
            (COACH_NAME, COACH_TEMPLATE),
            (CARD_NAME, CARD_TEMPLATE),
            (REPORT_NAME, REPORT_TEMPLATE),
        ] {
            hb.register_template_string(name, tpl)
                .expect("内嵌 mastery 模板编译失败（开发期错误）");
        }
        Self { hb }
    }

    pub fn render_extract(&self, data: &serde_json::Value) -> Result<String, PromptError> {
        self.hb
            .render(EXTRACT_NAME, data)
            .map_err(|e| PromptError::Render(e.to_string()))
    }

    pub fn render_coach(&self, data: &serde_json::Value) -> Result<String, PromptError> {
        self.hb
            .render(COACH_NAME, data)
            .map_err(|e| PromptError::Render(e.to_string()))
    }

    pub fn render_card(&self, data: &serde_json::Value) -> Result<String, PromptError> {
        self.hb
            .render(CARD_NAME, data)
            .map_err(|e| PromptError::Render(e.to_string()))
    }

    pub fn render_report(&self, data: &serde_json::Value) -> Result<String, PromptError> {
        self.hb
            .render(REPORT_NAME, data)
            .map_err(|e| PromptError::Render(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn all_templates_render() {
        let r = MasteryRenderer::new();
        assert!(
            r.render_extract(&json!({"title": "作业", "materials": "正文"}))
                .unwrap()
                .contains("概念")
        );
        assert!(
            r.render_coach(&json!({"name": "勾股定理", "note": "三边关系", "max_followups": 5}))
                .unwrap()
                .contains("JUDGMENT")
        );
        assert!(
            r.render_card(&json!({"name": "勾股定理", "note": "三边关系", "gaps": ""}))
                .unwrap()
                .contains("自测题")
        );
        assert!(
            r.render_report(
                &json!({"title": "作业", "mastered": [], "stuck": [], "next_review": ""})
            )
            .unwrap()
            .contains("掌握度")
        );
    }
}
