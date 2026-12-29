//! G4 概念掌握面板：纯状态逻辑与测试保留，渲染由 Phase 2B Author D 实现。

use gpui::{AnyElement, IntoElement, ParentElement as _, Styled as _, div};
use jojo_app::ConceptOutcome;
use jojo_app::work::{CoachEvent, CoachState, MasterySnapshot};

use crate::components::jn_empty;
use crate::theme::{JnPalette, Tone};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    #[default]
    Coach,
    Card,
    Report,
}

#[derive(Default)]
#[allow(dead_code)] // 完整掌握度面板状态，供 Phase 2B Author D 使用
pub struct Mastery {
    pub snapshot: MasterySnapshot,
    pub coach: CoachState,
    pub page: Page,
    pub selected: usize,
    pub input: String,
    pub max_followups: usize,
    pub reextract: bool,
}

#[allow(dead_code)] // 供 Phase 2B Author D 与单元测试复用
impl Mastery {
    pub fn load(&mut self, snapshot: MasterySnapshot, limit: usize) {
        *self = Self {
            snapshot,
            max_followups: limit,
            ..Self::default()
        };
    }

    pub fn apply(&mut self, event: CoachEvent) {
        if let CoachEvent::Started(index) = &event {
            self.selected = *index;
            self.page = Page::Coach;
            self.input.clear();
        }
        self.coach.apply(event, &mut self.snapshot);
    }

    pub fn select(&mut self, index: usize) {
        if index >= self.snapshot.concepts.len() {
            return;
        }
        self.selected = index;
        if self.page == Page::Report {
            self.page = Page::Card;
        }
    }

    pub fn status(&self, index: usize) -> (&'static str, Tone) {
        if self.coach.active == Some(index) && index >= self.snapshot.results.len() {
            return ("讲解中", Tone::Blue);
        }
        match self.snapshot.results.get(index).map(|r| &r.outcome) {
            Some(ConceptOutcome::Mastered { .. }) => ("已讲通", Tone::Success),
            Some(ConceptOutcome::Stuck { .. }) => ("待复习", Tone::Gold),
            Some(ConceptOutcome::Abandoned) => ("未讲完", Tone::Pink),
            None => ("待练习", Tone::Ghost),
        }
    }
}

/// 占位渲染（Phase 2B Author D 替换为完整概念掌握视图）。
pub fn render_stub(p: &JnPalette) -> AnyElement {
    div()
        .size_full()
        .p_4()
        .child(jn_empty(
            "概念掌握面板",
            "Phase 2B 将在此渲染概念列表、费曼教练对话、概念卡与掌握度报告。",
            p,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_app::{Concept, ConceptResult};

    #[test]
    fn mastery_states_and_concept_switching() {
        let (host, _dir) = crate::shot::demo::workspace().unwrap();
        let snapshot = host.mastery_snapshot(crate::shot::demo::ID).unwrap();
        let mut model = Mastery::default();
        model.load(snapshot, 5);
        for (idx, status, keyword) in [
            (0, "已讲通", "带限"),
            (1, "待复习", "易错点"),
            (2, "已讲通", "频点间距"),
        ] {
            model.page = Page::Report;
            model.select(idx);
            assert_eq!(model.page, Page::Card);
            assert_eq!(model.status(idx).0, status);
            assert!(
                model.snapshot.cards[model.selected]
                    .as_ref()
                    .unwrap()
                    .contains(keyword)
            );
        }
        model.select(100);
        assert_eq!(model.selected, 2);
        assert!(model.snapshot.report.unwrap().contains("2 个"));
    }

    #[test]
    fn coach_follows_active_concept_without_duplicate_chunk_or_stale_input() {
        let mut model = Mastery::default();
        let concept = Concept {
            name: "频率".into(),
            note: String::new(),
        };
        model.apply(CoachEvent::Concepts(vec![concept.clone(), concept.clone()]));
        model.apply(CoachEvent::Started(0));
        assert_eq!(model.status(0).0, "讲解中");
        assert_eq!(model.status(1).0, "待练习");
        for piece in ["请", "解释"] {
            model.apply(CoachEvent::Delta(piece.into()));
        }
        assert_eq!(model.coach.streaming, "请解释");
        model.apply(CoachEvent::Message("请解释".into()));
        assert_eq!(model.coach.turns.len(), 1);
        assert!(model.coach.streaming.is_empty());
        model.apply(CoachEvent::Evaluated(ConceptResult {
            concept,
            outcome: ConceptOutcome::Abandoned,
            turns: vec![],
        }));
        assert_eq!(model.status(0).0, "未讲完");
        model.input = "不应发送到下一问".into();
        model.apply(CoachEvent::Started(1));
        assert!(model.input.is_empty());
        assert_eq!(model.selected, 1);
        assert_eq!(model.page, Page::Coach);
    }
}
