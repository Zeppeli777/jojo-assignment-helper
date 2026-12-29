use egui::{RichText, Ui};
use egui_commonmark::CommonMarkCache;
use jojo_app::work::{CoachEvent, CoachState, MasterySnapshot, WorkCommand};
use jojo_app::{ConceptOutcome, Turn, TurnRole};

use super::{Panel, document::markdown, empty, progress, tab};
use crate::app::JojoApp;
use crate::theme::{self, JnPalette, Tone};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    #[default]
    Coach,
    Card,
    Report,
}

#[derive(Default)]
pub(crate) struct Mastery {
    pub snapshot: MasterySnapshot,
    pub coach: CoachState,
    pub page: Page,
    pub selected: usize,
    pub input: String,
    max_followups: usize,
    reextract: bool,
    cache: CommonMarkCache,
}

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

    fn select(&mut self, index: usize) {
        if index >= self.snapshot.concepts.len() {
            return;
        }
        self.selected = index;
        if self.page == Page::Report {
            self.page = Page::Card;
        }
    }

    fn status(&self, index: usize) -> (&'static str, Tone) {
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

    fn concepts(&mut self, ui: &mut Ui, p: &JnPalette) {
        let n = self.snapshot.concepts.len();
        let mastered = self.snapshot.mastered();
        theme::jn_card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("已讲通  {mastered} / {n}"))
                    .size(15.0)
                    .strong(),
            );
            progress(ui, p, mastered, n);
            for index in 0..n {
                let item = &self.snapshot.concepts[index];
                let selected = index == self.selected && self.page != Page::Report;
                let (label, tone) = self.status(index);
                let border = if selected {
                    p.brand_blue
                } else {
                    p.border_default
                };
                let fill = if selected {
                    p.user_tint
                } else {
                    p.surface_subtle
                };
                let response = egui::Frame::new()
                    .fill(fill)
                    .stroke(egui::Stroke::new(1.0, border))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(RichText::new(&item.name).strong().size(14.0)).wrap(),
                        );
                        theme::jn_tag(ui, label, tone, p);
                    })
                    .response
                    .interact(egui::Sense::click())
                    .on_hover_text(&item.note);
                if response.clicked() {
                    self.select(index);
                }
            }
        });
    }

    fn controls(
        &mut self,
        ui: &mut Ui,
        p: &JnPalette,
        id: &str,
        busy: bool,
        running: bool,
    ) -> Option<WorkCommand> {
        let mut start = false;
        ui.horizontal_wrapped(|ui| {
            for (page, title) in [
                (Page::Coach, "费曼教练"),
                (Page::Card, "概念卡"),
                (Page::Report, "掌握度报告"),
            ] {
                if tab(ui, p, title, self.page == page) {
                    self.page = page;
                }
            }
            ui.separator();
            if running {
                if let Some(index) = self.coach.active
                    && (self.selected != index || self.page != Page::Coach)
                    && theme::jn_small_pill_button(ui, "回到当前追问", Tone::Gold, p).clicked()
                {
                    self.page = Page::Coach;
                    self.selected = index;
                }
                let status = if self.coach.generating {
                    "正在生成概念卡"
                } else if self.coach.waiting() {
                    "等待你的讲解"
                } else if self.coach.active.is_none() {
                    "正在抽取概念"
                } else {
                    "教练正在点评"
                };
                ui.label(RichText::new(status).color(p.text_secondary));
            } else {
                ui.add_enabled_ui(!busy, |ui| {
                    let label = if self.snapshot.transcript.is_some() {
                        "新一轮练习"
                    } else {
                        "开始练习"
                    };
                    start = theme::jn_small_pill_button(ui, label, Tone::Navy, p)
                        .on_hover_text("开始后会更新本次对话记录、掌握进度与报告")
                        .clicked();
                    ui.label(RichText::new("追问上限").color(p.text_secondary));
                    ui.add(egui::DragValue::new(&mut self.max_followups).speed(0.1))
                        .on_hover_text("每个概念的追问次数，0 表示不限");
                    if !self.snapshot.concepts.is_empty() {
                        ui.checkbox(&mut self.reextract, "重新抽取");
                    }
                });
            }
        });
        start.then(|| WorkCommand::Mastery {
            id: id.to_owned(),
            max_followups: Some(self.max_followups),
            reextract: self.reextract,
        })
    }

    fn body(&mut self, ui: &mut Ui, p: &JnPalette) {
        let current = self.snapshot.concepts.get(self.selected);
        if self.page != Page::Report
            && let Some(concept) = current
        {
            ui.add(egui::Label::new(RichText::new(&concept.name).size(18.0).strong()).wrap());
            if !concept.note.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&concept.note).color(p.text_secondary)).wrap(),
                );
            }
            ui.separator();
        }
        match self.page {
            Page::Coach => self.conversation(ui, p),
            Page::Card | Page::Report => {
                let (content, title, help) = if self.page == Page::Card {
                    (
                        self.snapshot
                            .cards
                            .get(self.selected)
                            .and_then(Option::as_deref),
                        "还没有这张概念卡",
                        "练习结束后，这里会显示定义、易错点和自测题。",
                    )
                } else {
                    (
                        self.snapshot.report.as_deref(),
                        "暂无掌握度报告",
                        "完成练习或选择提前总结，即可查看讲通的概念与复习建议。",
                    )
                };
                if let Some(text) = content {
                    egui::ScrollArea::vertical()
                        .id_salt(("mastery-md", title, self.selected))
                        .show(ui, |ui| markdown(ui, &mut self.cache, text));
                } else {
                    empty(ui, p, title, help);
                }
            }
        }
    }

    fn conversation(&mut self, ui: &mut Ui, p: &JnPalette) {
        let live = self.coach.active == Some(self.selected);
        let turns = if live {
            Some(&self.coach.turns)
        } else {
            self.snapshot.results.get(self.selected).map(|r| &r.turns)
        };
        let waiting = live && self.coach.waiting();
        let height = (ui.available_height() - if waiting { 132.0 } else { 0.0 }).max(68.0);
        egui::ScrollArea::vertical()
            .id_salt(("conversation", self.selected, live))
            .max_height(height)
            .auto_shrink([false, !waiting])
            .stick_to_bottom(live)
            .show(ui, |ui| {
                if let Some(turns) = turns {
                    for turn in turns {
                        bubble(ui, p, turn);
                    }
                    if live && !self.coach.streaming.is_empty() {
                        bubble(
                            ui,
                            p,
                            &Turn {
                                role: TurnRole::Coach,
                                text: self.coach.streaming.clone(),
                            },
                        );
                    }
                } else if self.snapshot.results.is_empty()
                    && self.coach.active.is_none()
                    && let Some(transcript) = &self.snapshot.transcript
                {
                    markdown(ui, &mut self.cache, transcript);
                } else {
                    empty(
                        ui,
                        p,
                        "用自己的话讲一遍",
                        "先解释你对概念的理解，教练会指出缺口，再追问细节。",
                    );
                }
            });
        if waiting {
            ui.separator();
            let response = egui::ScrollArea::vertical()
                .id_salt("explain-input")
                .min_scrolled_height(42.0)
                .max_height(60.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.input)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .hint_text("写下你的解释，Ctrl + Enter 发送…"),
                    )
                })
                .inner;
            let shortcut = response.has_focus()
                && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
            ui.horizontal_wrapped(|ui| {
                let send = ui
                    .add_enabled_ui(!self.input.trim().is_empty(), |ui| {
                        theme::jn_pill_button(ui, "发送讲解", Tone::Navy, p)
                    })
                    .inner
                    .clicked();
                if (send || shortcut) && self.coach.reply(Some(&self.input)) {
                    self.input.clear();
                }
                if theme::jn_small_pill_button(ui, "提前总结", Tone::Ghost, p)
                    .on_hover_text("结束本轮练习，并为已练习的概念生成报告")
                    .clicked()
                {
                    self.coach.reply(None);
                }
            });
        }
    }
}

fn bubble(ui: &mut Ui, p: &JnPalette, turn: &Turn) {
    let user = turn.role == TurnRole::User;
    egui::Frame::new()
        .fill(if user { p.user_tint } else { p.surface_subtle })
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(if user { "你" } else { "费曼教练" })
                    .strong()
                    .size(12.5)
                    .color(p.text_secondary),
            );
            // 结构化判定属于协议，保留原始记录供工件查看器审阅。
            let text = if user {
                &turn.text
            } else {
                turn.text
                    .rsplit_once("\nJUDGMENT:")
                    .map_or(turn.text.as_str(), |(body, _)| body)
            };
            ui.add(
                egui::Label::new(RichText::new(text).size(14.0))
                    .wrap()
                    .selectable(true),
            );
        });
}

impl JojoApp {
    pub(super) fn mastery(&mut self, ui: &mut Ui, p: &JnPalette) {
        let data = self.assignment.as_ref().unwrap();
        let running = self
            .task
            .as_ref()
            .is_some_and(|task| task.owner == Panel::Mastery);
        let command = self
            .mastery
            .controls(ui, p, &data.meta.id, self.busy(), running);
        let h = ui.available_height();
        if self.mastery.snapshot.concepts.is_empty() && self.mastery.snapshot.report.is_none() {
            if running {
                ui.spinner();
            } else {
                empty(
                    ui,
                    p,
                    "准备好讲解了吗？",
                    "开始练习会从作业正文抽取概念。若还没有正文，请先运行作业流水线。",
                );
            }
        } else {
            ui.horizontal_top(|ui| {
                let width = (ui.available_width() * 0.24).clamp(185., 270.);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width);
                        egui::ScrollArea::vertical()
                            .id_salt("concepts")
                            .show(ui, |ui| self.mastery.concepts(ui, p));
                    },
                );
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("mastery-body")
                        .show(ui, |ui| {
                            theme::jn_card_frame(p).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                self.mastery.body(ui, p);
                            });
                        });
                });
            });
        }
        if let Some(command) = command {
            self.dispatch(command);
        }
    }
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
