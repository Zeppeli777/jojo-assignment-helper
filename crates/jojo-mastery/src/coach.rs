//! 费曼教练对话（PLAN.md M3-2）。
//!
//! - **你讲、它只挑错和追问**：教练绝不代替用户讲解（提示词硬性约束）；
//! - **讲通 = LLM 结构化判定**（S5）：教练按【点评】【要点覆盖】【追问】结构回复，
//!   最后一行 `JUDGMENT: MASTERED` / `JUDGMENT: GAPS`；
//! - **追问上限用户可配、可关闭**（S4）：默认 5，`0 = 不限`；到顶强制出报告并标注未讲透；
//! - **对话全程进 ArtifactStore**：每一轮都把对话记录原地更新为工件，
//!   进程中途死掉也不丢（状态即文件）。

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use jojo_kernel::artifact::ArtifactStore;
use jojo_llm::{ChatRequest, LlmError, Message, Provider, StreamEvent};
use serde::{Deserialize, Serialize};

use crate::prompts::MasteryRenderer;

/// 对话记录工件逻辑名。
pub const TRANSCRIPT_ARTIFACT: &str = "feynman-transcript";
/// 结构化判定与轮次，前端无需从 Markdown 猜测掌握状态。
pub const PROGRESS_ARTIFACT: &str = "mastery-progress";

/// 教练会话配置。
#[derive(Debug, Clone)]
pub struct MasteryConfig {
    pub model: String,
    /// 每个概念的追问上限（S4：默认 5；**0 = 不限**）。
    pub max_followups: usize,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

impl MasteryConfig {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            max_followups: 5,
            max_tokens: None,
            temperature: None,
        }
    }

    pub fn max_followups(mut self, n: usize) -> Self {
        self.max_followups = n;
        self
    }
}

/// 教练判定（S5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judgment {
    /// 讲通了。
    Mastered,
    /// 没讲透（要点有缺失或有错误）。
    Gaps,
}

/// 对话轮次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub role: TurnRole,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnRole {
    Coach,
    User,
}

/// 一个概念的会话结局。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConceptOutcome {
    /// 讲通了（含轮数）。
    Mastered { rounds: usize },
    /// 追问到上限仍未讲透（S4：到顶强制出报告并标注）。
    Stuck { followups: usize },
    /// 用户中途离开（EOF）。
    Abandoned,
}

/// 一个概念的完整结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptResult {
    pub concept: crate::concepts::Concept,
    pub outcome: ConceptOutcome,
    pub turns: Vec<Turn>,
}

/// 当前练习的发布状态。报告与概念卡原地更新，只有本轮写完后才可一起展示。
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct MasteryProgress {
    pub concepts: Vec<crate::Concept>,
    pub results: Vec<ConceptResult>,
    pub cards_ready: bool,
    pub report_ready: bool,
}

impl MasteryProgress {
    fn save(&self, store: &mut ArtifactStore) -> Result<(), jojo_kernel::ArtifactError> {
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        store.upsert_artifact(PROGRESS_ARTIFACT, "json", &json)?;
        Ok(())
    }

    pub(crate) fn publish(
        store: &mut ArtifactStore,
        results: &[ConceptResult],
        mark: impl FnOnce(&mut Self),
    ) -> Result<(), jojo_kernel::ArtifactError> {
        if let Some((_, json)) = store.latest(PROGRESS_ARTIFACT) {
            let mut progress: Self = serde_json::from_str(&json).map_err(std::io::Error::other)?;
            if progress.results == results {
                mark(&mut progress);
                progress.save(store)?;
            }
        }
        Ok(())
    }
}

impl ConceptResult {
    /// 最后的教练点评（GAPS 时的缺口描述）。
    pub fn last_coach_text(&self) -> &str {
        self.turns
            .iter()
            .rev()
            .find(|t| t.role == TurnRole::Coach)
            .map(|t| t.text.as_str())
            .unwrap_or("")
    }

    pub fn is_mastered(&self) -> bool {
        matches!(self.outcome, ConceptOutcome::Mastered { .. })
    }
}

/// 教练的 I/O 前端（CLI stdin/stdout / 测试脚本）。
#[async_trait]
pub trait CoachIO: Send + Sync {
    /// 可选流式前端。默认保留 CLI 的单次完整输出。
    fn streaming(&self) -> bool {
        false
    }
    async fn delta(&self, _text: &str) {}
    async fn started(&self, _index: usize) {}
    async fn evaluated(&self, _result: &ConceptResult) {}

    /// 展示教练回复（点评 + 追问 + 判定）。
    async fn show_coach(&self, text: &str);

    /// 读取用户的讲解；`None` = 用户离开（EOF）。
    async fn read_user(&self, prompt: &str) -> Option<String>;
}

/// 费曼会话：按概念逐个过，全程落盘。
pub struct FeynmanSession {
    provider: Arc<dyn Provider>,
    config: MasteryConfig,
    io: Arc<dyn CoachIO>,
    renderer: MasteryRenderer,
}

impl std::fmt::Debug for FeynmanSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FeynmanSession")
            .field("model", &self.config.model)
            .field("max_followups", &self.config.max_followups)
            .finish()
    }
}

impl FeynmanSession {
    pub fn new(provider: Arc<dyn Provider>, config: MasteryConfig, io: Arc<dyn CoachIO>) -> Self {
        Self {
            provider,
            config,
            io,
            renderer: MasteryRenderer::new(),
        }
    }

    /// 跑完整会话；每轮对话都把累计记录写回 store 的 transcript 工件（原地 upsert）。
    pub async fn run(
        &self,
        store: &mut ArtifactStore,
        concepts: &[crate::concepts::Concept],
    ) -> Result<Vec<ConceptResult>, MasteryError> {
        let mut progress = MasteryProgress {
            concepts: concepts.to_vec(),
            ..Default::default()
        };
        let mut transcript = String::from("# 费曼对话记录\n\n");
        if !concepts.is_empty() {
            progress.save(store)?;
        }
        for (index, concept) in concepts.iter().enumerate() {
            self.io.started(index).await;
            let result = self.run_concept(store, concept, &transcript).await?;
            transcript.push_str(&format_concept_turns(concept, &result.turns));
            let abandoned = matches!(result.outcome, ConceptOutcome::Abandoned);
            progress.results.push(result);
            progress.save(store)?;
            self.io.evaluated(&progress.results[index]).await;
            if abandoned {
                break;
            }
        }
        Ok(progress.results)
    }

    async fn run_concept(
        &self,
        store: &mut ArtifactStore,
        concept: &crate::concepts::Concept,
        prior_transcript: &str,
    ) -> Result<ConceptResult, MasteryError> {
        let system = self
            .renderer
            .render_coach(&serde_json::json!({
                "name": concept.name,
                "note": concept.note,
                "max_followups": if self.config.max_followups == 0 {
                    "不限".to_string()
                } else {
                    self.config.max_followups.to_string()
                },
            }))
            .map_err(|e| MasteryError::Prompt(e.to_string()))?;

        let mut messages = vec![Message::system(system)];
        let mut turns: Vec<Turn> = Vec::new();
        let mut followups = 0usize;

        // 开场：教练请用户讲解（模板化，不耗一次 LLM 调用）
        let opening = format!("请用你自己的话解释「{}」。", concept.name);
        turns.push(Turn {
            role: TurnRole::Coach,
            text: opening.clone(),
        });
        self.io.show_coach(&opening).await;
        self.flush_transcript(store, prior_transcript, concept, &turns)
            .await?;

        let outcome = loop {
            // 等用户讲解
            let user_text = match self.io.read_user("你 > ").await {
                Some(t) if !t.trim().is_empty() => t,
                Some(_) => continue, // 空输入：再问
                None => break ConceptOutcome::Abandoned,
            };
            turns.push(Turn {
                role: TurnRole::User,
                text: user_text.clone(),
            });
            messages.push(Message::user(user_text));
            self.flush_transcript(store, prior_transcript, concept, &turns)
                .await?;

            // 教练判定
            let mut req = ChatRequest::new(&self.config.model, messages.clone());
            if let Some(t) = self.config.temperature {
                req = req.temperature(t);
            }
            if let Some(m) = self.config.max_tokens {
                req = req.max_tokens(m);
            }
            let content = self.reply(&req).await?;
            turns.push(Turn {
                role: TurnRole::Coach,
                text: content.clone(),
            });
            messages.push(Message::assistant(content.clone()));
            self.io.show_coach(&content).await;
            self.flush_transcript(store, prior_transcript, concept, &turns)
                .await?;

            match parse_judgment(&content) {
                Some(Judgment::Mastered) => {
                    break ConceptOutcome::Mastered {
                        rounds: turns.len() / 2,
                    };
                }
                Some(Judgment::Gaps) | None => {
                    followups += 1;
                    if self.config.max_followups > 0 && followups >= self.config.max_followups {
                        break ConceptOutcome::Stuck { followups };
                    }
                    // 继续等用户回答追问
                }
            }
        };

        Ok(ConceptResult {
            concept: concept.clone(),
            outcome,
            turns,
        })
    }

    async fn reply(&self, req: &ChatRequest) -> Result<String, MasteryError> {
        if !self.io.streaming() {
            return Ok(self.provider.complete(req).await?.content);
        }
        let mut stream = self.provider.stream(req).await?;
        let mut text = String::new();
        while let Some(event) = stream.next().await {
            match event? {
                StreamEvent::Delta(piece) => {
                    text.push_str(&piece);
                    self.io.delta(&piece).await;
                }
                StreamEvent::Done { .. } => return Ok(text),
                StreamEvent::Usage(_) | StreamEvent::ToolCall(_) => {}
            }
        }
        Err(LlmError::Stream("教练回复意外中断".into()).into())
    }

    /// 把累计对话记录原地写回 transcript 工件（崩溃无损，且不膨胀 `.vN` 文件）。
    async fn flush_transcript(
        &self,
        store: &mut ArtifactStore,
        prior_transcript: &str,
        concept: &crate::concepts::Concept,
        turns: &[Turn],
    ) -> Result<(), MasteryError> {
        let mut text = prior_transcript.to_string();
        text.push_str(&format_concept_turns(concept, turns));
        store.upsert_artifact(TRANSCRIPT_ARTIFACT, "md", &text)?;
        Ok(())
    }
}

fn format_concept_turns(concept: &crate::concepts::Concept, turns: &[Turn]) -> String {
    let mut text = format!("## {}\n\n", concept.name);
    for turn in turns {
        let who = match turn.role {
            TurnRole::Coach => "教练",
            TurnRole::User => "你",
        };
        text.push_str(&format!("**{who}**：{}\n\n", turn.text));
    }
    text
}

/// 从教练回复解析判定（从后往前找含 `JUDGMENT:` 的行；协议违反时按 GAPS 处理）。
pub fn parse_judgment(text: &str) -> Option<Judgment> {
    const MARKER: &str = "JUDGMENT:";
    for line in text.lines().rev() {
        if let Some(idx) = line.find(MARKER) {
            let rest = line[idx + MARKER.len()..].trim().to_uppercase();
            return Some(if rest.starts_with("MASTERED") {
                Judgment::Mastered
            } else {
                Judgment::Gaps
            });
        }
    }
    None
}

/// mastery 错误。
#[derive(Debug, thiserror::Error)]
pub enum MasteryError {
    #[error("LLM 错误: {0}")]
    Llm(#[from] jojo_llm::LlmError),

    #[error("提示词渲染失败: {0}")]
    Prompt(String),

    #[error("工件协议错误: {0}")]
    Artifact(#[from] jojo_kernel::ArtifactError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::concepts::Concept;
    use jojo_llm::{MockProvider, MockReply};
    use tokio::sync::Mutex as AsyncMutex;

    /// 脚本化 I/O：预置用户回答，记录教练输出。
    struct ScriptedIO {
        answers: AsyncMutex<std::collections::VecDeque<String>>,
        coach_lines: Arc<AsyncMutex<Vec<String>>>,
    }

    impl ScriptedIO {
        fn new(answers: Vec<&str>) -> (Arc<Self>, Arc<AsyncMutex<Vec<String>>>) {
            let lines = Arc::new(AsyncMutex::new(Vec::new()));
            let io = Arc::new(Self {
                answers: AsyncMutex::new(answers.into_iter().map(String::from).collect()),
                coach_lines: lines.clone(),
            });
            (io, lines)
        }
    }

    #[async_trait]
    impl CoachIO for ScriptedIO {
        async fn show_coach(&self, text: &str) {
            self.coach_lines.lock().await.push(text.to_string());
        }
        async fn read_user(&self, _prompt: &str) -> Option<String> {
            self.answers.lock().await.pop_front()
        }
    }

    fn concept(name: &str) -> Concept {
        Concept {
            name: name.into(),
            note: "说明".into(),
        }
    }

    fn store() -> (tempfile::TempDir, ArtifactStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::init(dir.path(), "hw", "作业", "x").unwrap();
        (dir, store)
    }

    fn session(
        script: Vec<MockReply>,
        max_followups: usize,
        io: Arc<dyn CoachIO>,
    ) -> FeynmanSession {
        FeynmanSession::new(
            Arc::new(MockProvider::with_script("mock", script)),
            MasteryConfig::new("m").max_followups(max_followups),
            io,
        )
    }

    #[test]
    fn judgment_parsing() {
        assert_eq!(
            parse_judgment("点评...\nJUDGMENT: MASTERED"),
            Some(Judgment::Mastered)
        );
        assert_eq!(parse_judgment("JUDGMENT: GAPS"), Some(Judgment::Gaps));
        assert_eq!(
            parse_judgment("JUDGMENT: mastered"),
            Some(Judgment::Mastered)
        );
        // 无判定行 → None（调用方按 GAPS 处理）
        assert_eq!(parse_judgment("没有判定"), None);
        // 取最后一行（中间出现旧判定不影响）
        assert_eq!(
            parse_judgment("JUDGMENT: MASTERED\n重新看：JUDGMENT: GAPS"),
            Some(Judgment::Gaps)
        );
    }

    #[tokio::test]
    async fn mastered_on_first_answer() {
        let (_g, mut store) = store();
        let (io, _lines) = ScriptedIO::new(vec!["勾股定理是直角三角形三边关系…"]);
        let coach_output = io.coach_lines.clone();
        let s = session(
            vec![MockReply::Text("讲得好。\nJUDGMENT: MASTERED".into())],
            5,
            io,
        );
        let results = s.run(&mut store, &[concept("勾股定理")]).await.unwrap();
        assert_eq!(results.len(), 1);
        assert!(results[0].is_mastered());
        assert_eq!(results[0].turns.len(), 3); // 开场 + 用户 + 教练
        // 对话记录落盘
        let (_, transcript) = store.latest(TRANSCRIPT_ARTIFACT).unwrap();
        assert!(transcript.contains("费曼对话记录"));
        assert!(transcript.contains("勾股定理"));
        assert_eq!(coach_output.lock().await.len(), 2); // 开场 + 判定
    }

    #[tokio::test]
    async fn stuck_at_followup_limit() {
        let (_g, mut store) = store();
        let (io, _lines) = ScriptedIO::new(vec!["第一次讲解", "第二次讲解", "第三次讲解"]);
        // 教练永远打回 → 第 2 次追问后到顶（max=2）
        let s = session(
            vec![MockReply::Text("不对。\nJUDGMENT: GAPS".into())],
            2,
            io,
        );
        let results = s.run(&mut store, &[concept("极限")]).await.unwrap();
        match &results[0].outcome {
            ConceptOutcome::Stuck { followups } => assert_eq!(*followups, 2),
            other => panic!("应 Stuck，实际 {other:?}"),
        }
        // 用户轮数：开场后 2 次回答（第 3 次没轮到）
        let user_turns = results[0]
            .turns
            .iter()
            .filter(|t| t.role == TurnRole::User)
            .count();
        assert_eq!(user_turns, 2);
    }

    #[tokio::test]
    async fn unlimited_followups_when_zero() {
        let (_g, mut store) = store();
        let (io, _lines) = ScriptedIO::new(vec!["一", "二", "三"]);
        // max=0（不限）：第 3 次回答后讲通
        let s = session(
            vec![
                MockReply::Text("还差。\nJUDGMENT: GAPS".into()),
                MockReply::Text("还差。\nJUDGMENT: GAPS".into()),
                MockReply::Text("可以了。\nJUDGMENT: MASTERED".into()),
            ],
            0,
            io,
        );
        let results = s.run(&mut store, &[concept("积分")]).await.unwrap();
        assert!(results[0].is_mastered(), "0 = 不限，第 3 次应讲通");
    }

    #[tokio::test]
    async fn eof_marks_abandoned_and_stops() {
        let (_g, mut store) = store();
        let (io, _lines) = ScriptedIO::new(vec![]); // 立刻 EOF
        let s = session(vec![MockReply::Text("不会走到".into())], 5, io);
        let results = s
            .run(&mut store, &[concept("甲"), concept("乙")])
            .await
            .unwrap();
        // 第一个概念就 EOF → 只有一条记录，第二个不再跑
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].outcome, ConceptOutcome::Abandoned);
    }

    #[tokio::test]
    async fn multiple_concepts_each_get_transcript() {
        let (_g, mut store) = store();
        let (io, _lines) = ScriptedIO::new(vec!["答一", "答二"]);
        let s = session(
            vec![MockReply::Text("好。\nJUDGMENT: MASTERED".into())],
            5,
            io,
        );
        let results = s
            .run(&mut store, &[concept("甲"), concept("乙")])
            .await
            .unwrap();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| r.is_mastered()));
        // 同一份 transcript 工件原地更新，包含全部概念（不产生 v2/v3 碎片）
        let (_, transcript) = store.latest(TRANSCRIPT_ARTIFACT).unwrap();
        assert!(transcript.contains("## 甲"));
        assert!(transcript.contains("## 乙"));
        assert_eq!(store.versions(TRANSCRIPT_ARTIFACT).len(), 1);
    }

    #[tokio::test]
    async fn empty_user_input_is_reprompted() {
        let (_g, mut store) = store();
        let (io, _lines) = ScriptedIO::new(vec!["", "  ", "正儿八经的回答"]);
        let s = session(
            vec![MockReply::Text("好。\nJUDGMENT: MASTERED".into())],
            5,
            io,
        );
        let results = s.run(&mut store, &[concept("甲")]).await.unwrap();
        assert!(results[0].is_mastered());
        let user_turns = results[0]
            .turns
            .iter()
            .filter(|t| t.role == TurnRole::User)
            .count();
        assert_eq!(user_turns, 1, "空输入不入记录");
    }

    #[tokio::test]
    async fn missing_judgment_treated_as_gaps() {
        let (_g, mut store) = store();
        let (io, _lines) = ScriptedIO::new(vec!["答"]);
        // 教练不按协议给判定 → 按 GAPS 处理，追问计数照走
        let s = session(
            vec![MockReply::Text("我觉得你还行（忘了写判定）".into())],
            1,
            io,
        );
        let results = s.run(&mut store, &[concept("甲")]).await.unwrap();
        assert!(matches!(results[0].outcome, ConceptOutcome::Stuck { .. }));
    }
}
