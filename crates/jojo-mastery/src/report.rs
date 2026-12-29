//! 掌握度报告（PLAN.md M3-4）：讲清了什么 / 卡在哪 / 下次复习什么。
//!
//! 零 token 确定性生成：所有判定、轮数与缺口已在费曼对话阶段产出，直接本地汇总落盘。

use jojo_kernel::artifact::ArtifactStore;

use crate::coach::{ConceptOutcome, ConceptResult};

/// 报告工件逻辑名。
pub const REPORT_ARTIFACT: &str = "mastery-report";

/// 报告生成错误。
#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("工件协议错误: {0}")]
    Artifact(#[from] jojo_kernel::ArtifactError),
}

/// 确定性生成掌握度报告并落盘（零 LLM 调用）；返回报告文本。
pub fn generate_report(
    store: &mut ArtifactStore,
    results: &[ConceptResult],
) -> Result<String, ReportError> {
    let mastered: Vec<String> = results
        .iter()
        .filter(|r| r.is_mastered())
        .map(|r| format!("- **{}**（{} 轮讲通）", r.concept.name, rounds_of(r)))
        .collect();

    let stuck_items: Vec<(usize, &ConceptResult)> = results
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.is_mastered())
        .collect();

    let stuck: Vec<String> = stuck_items
        .iter()
        .map(|(_, r)| {
            let reason = first_line(r.last_coach_text());
            let status = match r.outcome {
                ConceptOutcome::Abandoned => "中途退出未讲完",
                _ => "追问到上限未讲透",
            };
            format!("- **{}**（{status}{reason}）", r.concept.name)
        })
        .collect();

    let next_review = if stuck_items.is_empty() {
        "- 全部概念已讲通！建议 3 天后做一次概念卡自测题巩固长时记忆。".to_string()
    } else {
        stuck_items
            .iter()
            .map(|(idx, r)| {
                format!(
                    "- 重读概念卡 `card-{:02}`（**{}**）的易错点，然后用自己的话再讲一遍并完成自测题。",
                    idx + 1,
                    r.concept.name
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let report = format!(
        "# 掌握度报告——{}\n\n\
         ## 讲清了什么（{} 个）\n{}\n\n\
         ## 卡在哪（{} 个）\n{}\n\n\
         ## 下次复习什么\n{}\n",
        store.meta().title,
        mastered.len(),
        if mastered.is_empty() {
            "（本轮没有讲通的概念）".to_string()
        } else {
            mastered.join("\n")
        },
        stuck.len(),
        if stuck.is_empty() {
            "（全部讲通）".to_string()
        } else {
            stuck.join("\n")
        },
        next_review,
    );

    store.upsert_artifact(REPORT_ARTIFACT, "md", &report)?;
    crate::MasteryProgress::publish(store, results, |progress| progress.report_ready = true)?;
    Ok(report)
}

fn rounds_of(r: &ConceptResult) -> usize {
    match r.outcome {
        ConceptOutcome::Mastered { rounds } => rounds,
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

    #[test]
    fn generates_and_saves_report_without_llm() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            jojo_kernel::ArtifactStore::init(dir.path(), "hw", "数学作业", "x").unwrap();
        let text = generate_report(
            &mut store,
            &[
                result("勾股定理", true, "好"),
                result("极限", false, "【要点覆盖】未讲清：ε-δ 语言"),
            ],
        )
        .unwrap();
        assert!(text.contains("掌握度报告——数学作业"));
        assert!(text.contains("勾股定理"));
        assert!(text.contains("极限"));
        assert!(text.contains("card-02"));
        let (_, saved) = store.latest(REPORT_ARTIFACT).unwrap();
        assert_eq!(saved, text);
    }

    #[test]
    fn all_mastered_report() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = jojo_kernel::ArtifactStore::init(dir.path(), "hw", "作业", "x").unwrap();
        let text = generate_report(&mut store, &[result("甲", true, "好")]).unwrap();
        assert!(text.contains("全部讲通"));
        assert!(text.contains("自测题"));
    }
}
