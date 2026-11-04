//! 概念卡（PLAN.md M3-3）：定义 / 为什么重要 / 易错点 / 自测题。
//!
//! 每个概念一张 md 卡片，落成独立工件（`NN-card-<i>.md`）；
//! 「卡住」的概念会把费曼对话里暴露的缺口喂给生成提示词。

use std::sync::Arc;

use jojo_kernel::artifact::ArtifactStore;
use jojo_llm::{ChatRequest, Message, Provider};

use crate::coach::ConceptResult;
use crate::prompts::MasteryRenderer;

/// 概念卡工件逻辑名前缀（实际名：`card-01` / `card-02` …）。
pub const CARD_PREFIX: &str = "card";

/// 卡片生成错误。
#[derive(Debug, thiserror::Error)]
pub enum CardError {
    #[error("LLM 错误: {0}")]
    Llm(#[from] jojo_llm::LlmError),

    #[error("提示词渲染失败: {0}")]
    Prompt(String),

    #[error("工件协议错误: {0}")]
    Artifact(#[from] jojo_kernel::ArtifactError),
}

/// 为全部概念生成卡片，返回（工件引用, 概念名）列表。
pub async fn generate_cards(
    provider: &Arc<dyn Provider>,
    store: &mut ArtifactStore,
    results: &[ConceptResult],
    model: &str,
) -> Result<Vec<(String, jojo_kernel::ArtifactRef)>, CardError> {
    let renderer = MasteryRenderer::new();
    let mut cards = Vec::new();
    for (i, result) in results.iter().enumerate() {
        let gaps = if result.is_mastered() {
            String::new()
        } else {
            // 把最后的教练点评喂进去（易错点优先从真实缺口来）
            result.last_coach_text().to_string()
        };
        let system = renderer
            .render_card(&serde_json::json!({
                "name": result.concept.name,
                "note": result.concept.note,
                "gaps": gaps,
            }))
            .map_err(|e| CardError::Prompt(e.to_string()))?;
        let req = ChatRequest::new(
            model,
            vec![Message::system(system), Message::user("请生成概念卡。")],
        );
        let resp = provider.complete(&req).await?;
        let name = format!("{CARD_PREFIX}-{:02}", i + 1);
        let artifact = store.save_artifact(&name, "md", &resp.content)?;
        cards.push((result.concept.name.clone(), artifact));
    }
    Ok(cards)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coach::{ConceptOutcome, Turn, TurnRole};
    use crate::concepts::Concept;
    use jojo_llm::{MockProvider, MockReply};

    fn result(name: &str, mastered: bool) -> ConceptResult {
        ConceptResult {
            concept: Concept {
                name: name.into(),
                note: "说明".into(),
            },
            outcome: if mastered {
                ConceptOutcome::Mastered { rounds: 1 }
            } else {
                ConceptOutcome::Stuck { followups: 5 }
            },
            turns: vec![Turn {
                role: TurnRole::Coach,
                text: "【要点覆盖】未讲清：适用条件".into(),
            }],
        }
    }

    #[tokio::test]
    async fn generates_one_card_per_concept() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = jojo_kernel::ArtifactStore::init(dir.path(), "hw", "作业", "x").unwrap();
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::with_script(
            "mock",
            vec![MockReply::Text("# 勾股定理\n- **定义**：…".into())],
        ));
        let cards = generate_cards(
            &provider,
            &mut store,
            &[result("勾股定理", true), result("极限", false)],
            "m",
        )
        .await
        .unwrap();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].0, "勾股定理");
        assert_eq!(cards[0].1.file_name(), "01-card-01.md");
        assert_eq!(cards[1].1.file_name(), "02-card-02.md");
        let (_, text) = store.latest("card-01").unwrap();
        assert!(text.contains("勾股定理"));
    }

    #[tokio::test]
    async fn stuck_concept_card_gets_gaps_context() {
        // 卡住的概念：最后的教练点评应进入提示词（此处只验证不报错且产出卡片）
        let dir = tempfile::tempdir().unwrap();
        let mut store = jojo_kernel::ArtifactStore::init(dir.path(), "hw", "作业", "x").unwrap();
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::with_script(
            "mock",
            vec![MockReply::Text("# 极限\n- **易错点**：适用条件".into())],
        ));
        let cards = generate_cards(&provider, &mut store, &[result("极限", false)], "m")
            .await
            .unwrap();
        assert_eq!(cards.len(), 1);
    }
}
