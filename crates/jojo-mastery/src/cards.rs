//! 概念卡（PLAN.md M3-3）：定义 / 为什么重要 / 易错点 / 自测题。
//!
//! 批量一次 LLM 调用为全部概念生成卡片，各自存为 `NN-card-<i>.md`（原地 upsert）；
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

/// 为全部概念一次批量生成卡片，返回（概念名, 工件引用）列表。
pub async fn generate_cards(
    provider: &Arc<dyn Provider>,
    store: &mut ArtifactStore,
    results: &[ConceptResult],
    model: &str,
) -> Result<Vec<(String, jojo_kernel::ArtifactRef)>, CardError> {
    if results.is_empty() {
        return Ok(Vec::new());
    }

    let mut items = String::new();
    for (i, result) in results.iter().enumerate() {
        items.push_str(&format!("{}. **{}**", i + 1, result.concept.name));
        if !result.concept.note.is_empty() {
            items.push_str(&format!("：{}", result.concept.note));
        }
        items.push('\n');
        if !result.is_mastered() {
            let gaps = result.last_coach_text();
            if !gaps.trim().is_empty() {
                items.push_str(&format!("   讲解暴露的问题：{}\n", gaps.trim()));
            }
        }
    }

    let renderer = MasteryRenderer::new();
    let system = renderer
        .render_card(&serde_json::json!({ "items": items }))
        .map_err(|e| CardError::Prompt(e.to_string()))?;
    let req = ChatRequest::new(
        model,
        vec![Message::system(system), Message::user("请生成全部概念卡。")],
    );
    let resp = provider.complete(&req).await?;
    let contents = split_cards(&resp.content, results);

    let mut cards = Vec::with_capacity(results.len());
    for (i, (result, body)) in results.iter().zip(contents).enumerate() {
        let name = format!("{CARD_PREFIX}-{:02}", i + 1);
        let artifact = store.upsert_artifact(&name, "md", &body)?;
        cards.push((result.concept.name.clone(), artifact));
    }
    crate::MasteryProgress::publish(store, results, |progress| progress.cards_ready = true)?;
    Ok(cards)
}

/// 解析批量输出 `=== CARD: <name> ===` 为逐概念卡片；缺标时按 `# <name>` 或整体兜底。
fn split_cards(raw: &str, results: &[ConceptResult]) -> Vec<String> {
    const PREFIX: &str = "=== CARD:";
    let mut parsed: Vec<(String, String)> = Vec::new();
    let mut current_name: Option<String> = None;
    let mut buf = String::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(PREFIX) {
            if let Some(prev) = current_name.take() {
                parsed.push((prev, buf.trim().to_string()));
                buf.clear();
            }
            let title = rest.trim_end_matches('=').trim().to_string();
            current_name = Some(title);
            continue;
        }
        if current_name.is_some() {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if let Some(last) = current_name.take() {
        parsed.push((last, buf.trim().to_string()));
    }

    // 把解析段按概念名或顺序对齐到 results
    if !parsed.is_empty() {
        return results
            .iter()
            .enumerate()
            .map(|(idx, r)| {
                if let Some((_, body)) = parsed
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(&r.concept.name))
                {
                    return body.clone();
                }
                if let Some((_, body)) = parsed.get(idx) {
                    return body.clone();
                }
                raw.trim().to_string()
            })
            .collect();
    }

    // 兜底：若模型没输出 === CARD: ===，尝试按 `# <概念>` 切分
    if results.len() == 1 {
        return vec![raw.trim().to_string()];
    }
    let mut by_h1: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in raw.lines() {
        if line.starts_with("# ") && !cur.trim().is_empty() {
            by_h1.push(cur.trim().to_string());
            cur.clear();
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        by_h1.push(cur.trim().to_string());
    }
    (0..results.len())
        .map(|i| {
            by_h1
                .get(i)
                .cloned()
                .unwrap_or_else(|| raw.trim().to_string())
        })
        .collect()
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
    async fn generates_all_cards_in_one_llm_call() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = jojo_kernel::ArtifactStore::init(dir.path(), "hw", "作业", "x").unwrap();
        let batch_reply = "\
=== CARD: 勾股定理 ===
# 勾股定理
- **定义**：a²+b²=c²

=== CARD: 极限 ===
# 极限
- **定义**：ε-δ 定义
- **易错点**：适用条件";
        // 只配 1 条回复，验证确实只发起 1 次 LLM 调用
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Text(batch_reply.into()),
                MockReply::Text("不应该走到第二次调用".into()),
            ],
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
        let (_, text1) = store.latest("card-01").unwrap();
        let (_, text2) = store.latest("card-02").unwrap();
        assert!(text1.contains("勾股定理"));
        assert!(!text1.contains("极限"));
        assert!(text2.contains("ε-δ"));
    }

    #[tokio::test]
    async fn empty_results_skips_llm_call() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = jojo_kernel::ArtifactStore::init(dir.path(), "hw", "作业", "x").unwrap();
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::new("mock"));
        let cards = generate_cards(&provider, &mut store, &[], "m")
            .await
            .unwrap();
        assert!(cards.is_empty());
    }
}
