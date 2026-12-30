use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use jojo_mastery::{
    CARD_PREFIX, CoachIO, MasteryProgress, PROGRESS_ARTIFACT, REPORT_ARTIFACT, TRANSCRIPT_ARTIFACT,
    extract_concepts, generate_cards, generate_report,
};
use tokio::sync::oneshot;

use super::{Events, WorkEvent, WorkOutcome};
use crate::{ArtifactStore, Concept, ConceptResult, Host, Provider, Turn, TurnRole};

const CONCEPTS: &str = "concepts";

#[derive(Debug, Default, Clone)]
pub struct MasterySnapshot {
    pub concepts: Vec<Concept>,
    pub results: Vec<ConceptResult>,
    pub cards: Vec<Option<String>>,
    pub report: Option<String>,
    pub transcript: Option<String>,
}

impl MasterySnapshot {
    /// 仅为当前轮次已经发布的卡片和报告提供导出入口。
    pub fn card_name(&self, index: usize) -> Option<String> {
        self.cards.get(index)?.as_ref()?;
        Some(format!("{CARD_PREFIX}-{:02}", index + 1))
    }

    pub fn report_name(&self) -> Option<&'static str> {
        self.report.as_ref().map(|_| REPORT_ARTIFACT)
    }

    pub fn mastered(&self) -> usize {
        self.results
            .iter()
            .filter(|result| result.is_mastered())
            .count()
    }
}

pub fn load_concepts(store: &ArtifactStore) -> Option<Vec<Concept>> {
    serde_json::from_str(&store.latest(CONCEPTS)?.1).ok()
}

pub async fn resolve_concepts(
    provider: &Arc<dyn Provider>,
    store: &mut ArtifactStore,
    model: &str,
    reextract: bool,
) -> Result<Vec<Concept>> {
    if !reextract && let Some(concepts) = load_concepts(store).filter(|list| !list.is_empty()) {
        return Ok(concepts);
    }
    let concepts = extract_concepts(provider, store, model).await?;
    ensure!(!concepts.is_empty(), "没有抽取到概念，请检查作业工件");
    store.save_artifact(CONCEPTS, "json", &serde_json::to_string_pretty(&concepts)?)?;
    Ok(concepts)
}

impl Host {
    pub fn mastery_snapshot(&self, id: &str) -> Result<MasterySnapshot> {
        let store = self.open_assignment(id)?;
        let text = |name: &str| store.latest(name).map(|(_, text)| text);
        let concepts = load_concepts(&store).unwrap_or_default();
        let progress: Option<MasteryProgress> = text(PROGRESS_ARTIFACT)
            .map(|json| serde_json::from_str(&json))
            .transpose()
            .context("掌握进度损坏")?;
        // 旧版 CLI 只有 Markdown 工件。新会话只发布本轮生成的部分。
        let (results, card_count, report, transcript) = match progress {
            None => (vec![], concepts.len(), true, true),
            Some(p)
                if p.concepts == concepts
                    && p.results
                        .iter()
                        .enumerate()
                        .all(|(i, r)| concepts.get(i) == Some(&r.concept)) =>
            {
                let count = if p.cards_ready { p.results.len() } else { 0 };
                (p.results, count, p.report_ready, true)
            }
            Some(_) => (vec![], 0, false, false),
        };
        let cards = (1..=concepts.len())
            .map(|i| {
                if i <= card_count {
                    text(&format!("{CARD_PREFIX}-{i:02}"))
                } else {
                    None
                }
            })
            .collect();
        Ok(MasterySnapshot {
            concepts,
            results,
            cards,
            report: report.then(|| text(REPORT_ARTIFACT)).flatten(),
            transcript: transcript.then(|| text(TRANSCRIPT_ARTIFACT)).flatten(),
        })
    }
}

#[derive(Debug)]
pub enum CoachEvent {
    Concepts(Vec<Concept>),
    Started(usize),
    Delta(String),
    Message(String),
    Input(oneshot::Sender<Option<String>>),
    Evaluated(ConceptResult),
    Generating,
}

#[async_trait]
impl CoachIO for Events {
    fn streaming(&self) -> bool {
        true
    }

    async fn started(&self, index: usize) {
        self.send(WorkEvent::Coach(CoachEvent::Started(index)));
    }

    async fn delta(&self, text: &str) {
        self.send(WorkEvent::Coach(CoachEvent::Delta(text.to_owned())));
    }

    async fn show_coach(&self, text: &str) {
        self.send(WorkEvent::Coach(CoachEvent::Message(text.to_owned())));
    }

    async fn read_user(&self, _: &str) -> Option<String> {
        self.ask(|tx| WorkEvent::Coach(CoachEvent::Input(tx)))
            .await
            .flatten()
    }

    async fn evaluated(&self, result: &ConceptResult) {
        self.send(WorkEvent::Coach(CoachEvent::Evaluated(result.clone())));
    }
}

pub(super) async fn run(
    host: &Host,
    store: &mut ArtifactStore,
    max_followups: Option<usize>,
    reextract: bool,
    events: &Events,
) -> Result<WorkOutcome> {
    let provider = host.provider()?;
    let model = host.model();
    let concepts = resolve_concepts(&provider, store, &model, reextract).await?;
    events.send(WorkEvent::Coach(CoachEvent::Concepts(concepts.clone())));
    let session = host.mastery_session(Arc::new(events.clone()), max_followups)?;
    let results = session.run(store, &concepts).await?;
    events.send(WorkEvent::Coach(CoachEvent::Generating));
    // 本地报告先落盘，卡片服务失败时也能查看已完成的判定。
    generate_report(store, &results)?;
    generate_cards(&provider, store, &results, &model).await?;
    Ok(WorkOutcome::Reviewed {
        mastered: results.iter().filter(|result| result.is_mastered()).count(),
        total: concepts.len(),
    })
}

/// 费曼会话的前端状态机。增量只属于当前回复，提交完整轮次时替换而非重复追加。
#[derive(Debug, Default)]
pub struct CoachState {
    pub active: Option<usize>,
    pub turns: Vec<Turn>,
    pub streaming: String,
    pub generating: bool,
    input: Option<oneshot::Sender<Option<String>>>,
}

impl CoachState {
    pub fn apply(&mut self, event: CoachEvent, snapshot: &mut MasterySnapshot) {
        match event {
            CoachEvent::Concepts(concepts) => {
                *self = Self::default();
                *snapshot = MasterySnapshot {
                    cards: vec![None; concepts.len()],
                    concepts,
                    ..Default::default()
                };
            }
            CoachEvent::Started(i) => {
                self.active = Some(i);
                self.turns.clear();
                self.streaming.clear();
                self.input = None;
            }
            CoachEvent::Delta(piece) => self.streaming.push_str(&piece),
            CoachEvent::Message(text) => {
                self.streaming.clear();
                self.turns.push(Turn {
                    role: TurnRole::Coach,
                    text,
                });
            }
            CoachEvent::Input(tx) => self.input = Some(tx),
            CoachEvent::Evaluated(result) => {
                self.input = None;
                snapshot.results.push(result);
            }
            CoachEvent::Generating => {
                self.input = None;
                self.generating = true;
            }
        }
    }

    pub fn waiting(&self) -> bool {
        self.input.as_ref().is_some_and(|tx| !tx.is_closed())
    }

    /// None 表示提前结束并为已练习的概念生成报告。
    pub fn reply(&mut self, answer: Option<&str>) -> bool {
        let answer = answer.map(str::trim);
        if answer == Some("") {
            return false;
        }
        let Some(tx) = self.input.take() else {
            return false;
        };
        if tx.send(answer.map(str::to_string)).is_err() {
            return false;
        }
        if let Some(text) = answer {
            self.turns.push(Turn {
                role: TurnRole::User,
                text: text.into(),
            });
        }
        true
    }
}
