//! 掌握度报告（PLAN.md M3-4）：讲清了什么 / 卡在哪 / 下次复习什么。

use std::sync::Arc;

use jojo_kernel::artifact::ArtifactStore;
use jojo_llm::{ChatRequest, Message, Provider};

use crate::coach::ConceptResult;
use crate::prompts::MasteryRenderer;

/// 报告工件逻辑名。
pub const REPORT_ARTIFACT: &str = "mastery-report";

/// 报告生成错误。
#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("LLM 错误: {0}")]
    Llm(#[from] jojo_llm::LlmError),

    #[error("提示词渲染失败: {0}")]
    Prompt(String),

    #[error("工件协议错误: {0}")]
    Artifact(#[from] jojo_kernel::ArtifactError),
}

/// 生成掌握度报告并落盘；返回报告文本。
pub async fn generate_report(
    provider: &Arc<dyn Provider>,
    store: &mut ArtifactStore,
    results: &[ConceptResult],
    model: &str,
) -> Result<String, ReportError> {
    let mastered: Vec<String> = results
        .iter()
        .filter(|r| r.is_mastered())
        .map(|r| format!("- {}（{} 轮讲通）", r.concept.name, rounds_of(r)))
        .collect();
    let stuck: Vec<String> = results
        .iter()
        .filter(|r| !r.is_mastered())
        .map(|r| {
            let reason = first_line(r.last_coach_text());
            format!("- {}（追问到上限未讲通{}）", r.concept.name, reason)
        })
        .collect();

    let renderer = MasteryRenderer::new();
    let system = renderer
        .render_report(&serde_json::json!({
            "title": store.meta().title,
            "mastered": if mastered.is_empty() { "（本轮没有讲通的概念）".into() } else { mastered.join("\n") },
            "stuck": if stuck.is_empty() { "（全部讲通）".into() } else { stuck.join("\n") },
            "next_review": "",   // 由 LLM 依据上面的清单生成
        }))
        .map_err(|e| ReportError::Prompt(e.to_string()))?;

    let req = ChatRequest::new(
        model,
        vec![
            Message::system(system),
            Message::user(
                "请基于上面的清单生成掌握度报告，「下次复习什么」一节要具体到概念和动作。",
            ),
        ],
    );
    let resp = provider.complete(&req).await?;
    store.save_artifact(REPORT_ARTIFACT, "md", &resp.content)?;
    Ok(resp.content)
}

fn rounds_of(r: &ConceptResult) -> usize {
    match r.outcome {
        crate::coach::ConceptOutcome::Mastered { rounds } => rounds,
        _ => 0,
    }
}

/// 取第一行非空文本（教练点评的摘要）。
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| format!("：{l}"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coach::{ConceptOutcome, Turn, TurnRole};
    use crate::concepts::Concept;
    use jojo_llm::{MockProvider, MockReply};

    fn result(name: &str, mastered: bool, coach: &str) -> ConceptResult {
        ConceptResult {
            concept: Concept {
                name: name.into(),
                note: "说明".into(),
            },
            outcome: if mastered {
                ConceptOutcome::Mastered { rounds: 2 }
            } else {
                ConceptOutcome::Stuck { followups: 5 }
            },
            turns: vec![Turn {
                role: TurnRole::Coach,
                text: coach.into(),
            }],
        }
    }

    #[tokio::test]
    async fn generates_and_saves_report() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            jojo_kernel::ArtifactStore::init(dir.path(), "hw", "数学作业", "x").unwrap();
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::with_script(
            "mock",
            vec![MockReply::Text("# 掌握度报告\n讲清了：勾股定理".into())],
        ));
        let text = generate_report(
            &provider,
            &mut store,
            &[
                result("勾股定理", true, "好"),
                result("极限", false, "【要点覆盖】未讲清：ε-δ 语言"),
            ],
            "m",
        )
        .await
        .unwrap();
        assert!(text.contains("掌握度报告"));
        let (_, saved) = store.latest(REPORT_ARTIFACT).unwrap();
        assert_eq!(saved, text);
    }

    #[tokio::test]
    async fn all_mastered_report() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = jojo_kernel::ArtifactStore::init(dir.path(), "hw", "作业", "x").unwrap();
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::with_script(
            "mock",
            vec![MockReply::Text("全部讲通".into())],
        ));
        let text = generate_report(&provider, &mut store, &[result("甲", true, "好")], "m")
            .await
            .unwrap();
        assert!(!text.is_empty());
    }
}
