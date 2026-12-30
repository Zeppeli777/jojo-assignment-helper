//! G4 概念掌握面板：概念进度列表、费曼教练实时流式对话、概念卡与掌握度报告。

use gpui::{
    AnyElement, AppContext as _, Context, Entity, EntityInputHandler as _, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, relative,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::spinner::Spinner;
use gpui_component::{Sizable as _, Size};
use jojo_app::work::{CoachEvent, CoachState, MasterySnapshot, WorkCommand};
use jojo_app::{ConceptOutcome, Turn, TurnRole};

use crate::app::JojoApp;
use crate::components::{
    jn_card, jn_empty, jn_markdown, jn_pill_button, jn_progress, jn_small_pill_button, jn_tab,
    jn_tag,
};
use crate::panels::{Panel, PanelAction};
use crate::theme::{JnPalette, Tone};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    #[default]
    Coach,
    Card,
    Report,
}

#[derive(Default)]
pub struct Mastery {
    pub snapshot: MasterySnapshot,
    pub coach: CoachState,
    pub page: Page,
    pub selected: usize,
    pub input: String,
    pub max_followups: usize,
    pub reextract: bool,
    input_state: Option<Entity<InputState>>,
    input_sub: Option<Subscription>,
    clear_input_widget: bool,
}

impl Mastery {
    fn export_file<'a>(
        &self,
        files: &'a [jojo_app::ArtifactRef],
    ) -> Option<&'a jojo_app::ArtifactRef> {
        let name = match self.page {
            Page::Coach => return None,
            Page::Card => self.snapshot.card_name(self.selected)?,
            Page::Report => self.snapshot.report_name()?.into(),
        };
        files
            .iter()
            .rev()
            .find(|file| file.name == name && file.is_markdown())
    }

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
            self.clear_input_widget = true;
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

/// 剥离教练回复末尾的结构化判定后缀（保留原始记录供工件查看器审阅）。
fn coach_display_text(text: &str) -> &str {
    text.rsplit_once("\nJUDGMENT:")
        .map_or(text, |(body, _)| body)
}

fn ensure_input_state(
    app: &mut JojoApp,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> Entity<InputState> {
    let (entity, created) = if let Some(existing) = app.mastery.input_state.clone() {
        (existing, false)
    } else {
        let initial = app.mastery.input.clone();
        let state = cx.new(|cx| {
            let s = InputState::new(window, cx)
                .multi_line(true)
                .rows(2)
                .placeholder("写下你的解释，Ctrl + Enter 发送…");
            if initial.is_empty() {
                s
            } else {
                s.default_value(initial)
            }
        });
        let sub = cx.subscribe(&state, |this, entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.mastery.input = entity.read(cx).value().to_string();
                cx.notify();
            }
        });
        app.mastery.input_state = Some(state.clone());
        app.mastery.input_sub = Some(sub);
        (state, true)
    };
    if app.mastery.clear_input_widget {
        app.mastery.clear_input_widget = false;
        if !created {
            entity.update(cx, |s, cx| s.set_value("", window, cx));
        }
    }
    entity
}

fn send_explanation(app: &mut JojoApp, window: &mut Window, cx: &mut Context<JojoApp>) {
    let text = app
        .mastery
        .input_state
        .as_ref()
        .map(|s| s.read(cx).value().to_string())
        .unwrap_or_else(|| app.mastery.input.clone());
    if app.mastery.coach.reply(Some(&text)) {
        app.mastery.input.clear();
        if let Some(state) = app.mastery.input_state.clone() {
            state.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }
}

/// 渲染 G4 概念掌握面板。
pub fn render(
    app: &mut JojoApp,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let Some(id) = app.assignment.as_ref().map(|a| a.meta.id.clone()) else {
        return div()
            .size_full()
            .p_4()
            .child(jn_empty(
                "准备好讲解了吗？",
                "开始练习会从作业正文抽取概念。若还没有正文，请先运行作业流水线。",
                p,
            ))
            .into_any_element();
    };
    let busy = app.busy();
    let running = app
        .task
        .as_ref()
        .is_some_and(|task| task.owner == Panel::Mastery);

    let vp = window.viewport_size();
    let win_w = f32::from(vp.width);
    let win_h = f32::from(vp.height);
    let pad_x = if win_w > 800.0 { 20.0 } else { 12.0 };
    let pad_y = if win_h < 500.0 { 6.0 } else { 14.0 };

    let controls = render_controls(app, p, &id, busy, running, cx);
    let empty_data =
        app.mastery.snapshot.concepts.is_empty() && app.mastery.snapshot.report.is_none();

    let content: AnyElement = if empty_data {
        if running {
            jn_card(p)
                .w_full()
                .py(px(36.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(Spinner::new().with_size(Size::Large).color(p.brand_blue))
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(p.text_secondary)
                        .child("正在抽取概念"),
                )
                .into_any_element()
        } else {
            jn_empty(
                "准备好讲解了吗？",
                "开始练习会从作业正文抽取概念。若还没有正文，请先运行作业流水线。",
                p,
            )
            .into_any_element()
        }
    } else {
        let concepts_col = render_concepts_sidebar(app, p, cx);
        let body_col = render_body(app, p, window, cx);
        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_row()
            .gap_3()
            .overflow_hidden()
            .child(concepts_col)
            .child(body_col)
            .into_any_element()
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .gap_3()
        .px(px(pad_x))
        .py(px(pad_y))
        .overflow_hidden()
        .child(controls)
        .child(content)
        .into_any_element()
}

fn render_controls(
    app: &JojoApp,
    p: &JnPalette,
    id: &str,
    busy: bool,
    running: bool,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let page = app.mastery.page;
    let active = app.mastery.coach.active;
    let selected = app.mastery.selected;
    let max_followups = app.mastery.max_followups;
    let reextract = app.mastery.reextract;
    let has_concepts = !app.mastery.snapshot.concepts.is_empty();
    let has_transcript = app.mastery.snapshot.transcript.is_some();
    let export = app
        .assignment
        .as_ref()
        .filter(|_| !running)
        .and_then(|data| app.mastery.export_file(&data.artifacts))
        .map(|file| super::document::export_button(id, file, p, cx));

    let right_controls: AnyElement = if running {
        let status = if app.mastery.coach.generating {
            "正在生成概念卡"
        } else if app.mastery.coach.waiting() {
            "等待你的讲解"
        } else if active.is_none() {
            "正在抽取概念"
        } else {
            "教练正在点评"
        };
        let back_btn = active
            .filter(|&idx| selected != idx || page != Page::Coach)
            .map(|idx| {
                jn_small_pill_button("mastery-back-active", "回到当前追问", Tone::Gold, p).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.mastery.page = Page::Coach;
                        this.mastery.selected = idx;
                        cx.notify();
                    }),
                )
            });

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .when_some(back_btn, |el, btn| el.child(btn))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(p.text_secondary)
                    .child(status),
            )
            .into_any_element()
    } else {
        let start_label = if has_transcript {
            "新一轮练习"
        } else {
            "开始练习"
        };
        let start_id = id.to_owned();
        let limit_text = if max_followups == 0 {
            "0（不限）".to_string()
        } else {
            format!("{max_followups}")
        };

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                jn_small_pill_button("mastery-start", start_label, Tone::Navy, p)
                    .when(busy, |b| b.opacity(0.45).cursor_default())
                    .when(!busy, |b| {
                        b.on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_action(
                                PanelAction::Dispatch(WorkCommand::Mastery {
                                    id: start_id.clone(),
                                    max_followups: Some(this.mastery.max_followups),
                                    reextract: this.mastery.reextract,
                                }),
                                Some(window),
                                cx,
                            );
                        }))
                    }),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.text_secondary)
                    .child("追问上限"),
            )
            .child(
                jn_small_pill_button("mastery-limit-dec", "－", Tone::Ghost, p)
                    .when(busy || max_followups == 0, |b| {
                        b.opacity(0.45).cursor_default()
                    })
                    .when(!busy && max_followups > 0, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.mastery.max_followups =
                                this.mastery.max_followups.saturating_sub(1);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                div()
                    .min_w(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.text_primary)
                    .child(limit_text),
            )
            .child(
                jn_small_pill_button("mastery-limit-inc", "＋", Tone::Ghost, p)
                    .when(busy, |b| b.opacity(0.45).cursor_default())
                    .when(!busy, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.mastery.max_followups =
                                this.mastery.max_followups.saturating_add(1).min(99);
                            cx.notify();
                        }))
                    }),
            )
            .when(has_concepts, |el| {
                el.child(
                    div()
                        .id("mastery-reextract-toggle")
                        .px(px(9.0))
                        .py(px(3.0))
                        .rounded_full()
                        .border_1()
                        .border_color(if reextract {
                            p.brand_blue
                        } else {
                            p.border_default
                        })
                        .bg(if reextract {
                            p.user_tint
                        } else {
                            p.surface_card
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .text_size(px(12.0))
                        .text_color(p.text_primary)
                        .when(busy, |b| b.opacity(0.45).cursor_default())
                        .when(!busy, |b| {
                            b.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                this.mastery.reextract = !this.mastery.reextract;
                                cx.notify();
                            }))
                        })
                        .child(if reextract { "☑" } else { "☐" })
                        .child("重新抽取"),
                )
            })
            .into_any_element()
    };

    div()
        .w_full()
        .flex_none()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .children(
            [
                (Page::Coach, "费曼教练"),
                (Page::Card, "概念卡"),
                (Page::Report, "掌握度报告"),
            ]
            .into_iter()
            .enumerate()
            .map(|(idx, (target, label))| {
                jn_tab(("mastery-page-tab", idx), label, page == target, p).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.mastery.page = target;
                        cx.notify();
                    },
                ))
            }),
        )
        .children(export)
        .child(div().w(px(1.0)).h(px(16.0)).bg(p.border_default))
        .child(right_controls)
        .into_any_element()
}

fn render_concepts_sidebar(app: &JojoApp, p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    let n = app.mastery.snapshot.concepts.len();
    let mastered = app.mastery.snapshot.mastered();

    let items: Vec<AnyElement> = (0..n)
        .map(|index| {
            let item = &app.mastery.snapshot.concepts[index];
            let selected = index == app.mastery.selected && app.mastery.page != Page::Report;
            let (status_label, tone) = app.mastery.status(index);

            div()
                .id(("mastery-concept", index))
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(if selected {
                    p.user_tint
                } else {
                    p.surface_subtle
                })
                .border_1()
                .border_color(if selected {
                    p.brand_blue
                } else {
                    p.border_default
                })
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(5.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.mastery.select(index);
                    cx.notify();
                }))
                .child(
                    div()
                        .w_full()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child(item.name.clone()),
                )
                .child(jn_tag(status_label, tone, p))
                .into_any_element()
        })
        .collect();

    div()
        .id("mastery-concepts-scroll")
        .w(relative(0.24))
        .min_w(px(185.0))
        .max_w(px(270.0))
        .h_full()
        .flex_none()
        .overflow_y_scroll()
        .child(
            jn_card(p)
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child(format!("已讲通  {mastered} / {n}")),
                )
                .child(jn_progress(mastered, n, p))
                .child(div().flex().flex_col().gap(px(6.0)).children(items)),
        )
        .into_any_element()
}

fn render_body(
    app: &mut JojoApp,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let page = app.mastery.page;
    let selected = app.mastery.selected;
    let concept_header = (page != Page::Report)
        .then(|| app.mastery.snapshot.concepts.get(selected))
        .flatten()
        .map(|concept| {
            div()
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .pb_2()
                .border_b_1()
                .border_color(p.border_default)
                .child(
                    div()
                        .text_size(px(18.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child(concept.name.clone()),
                )
                .when(!concept.note.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(p.text_secondary)
                            .child(concept.note.clone()),
                    )
                })
        });

    let inner: AnyElement = match page {
        Page::Coach => render_coach(app, p, window, cx),
        Page::Card => {
            let content = app
                .mastery
                .snapshot
                .cards
                .get(selected)
                .and_then(Option::as_deref)
                .map(str::to_owned);
            render_markdown_page(
                ("mastery-card-md", selected),
                content,
                "还没有这张概念卡",
                "练习结束后，这里会显示定义、易错点和自测题。",
                p,
                window,
                cx,
            )
        }
        Page::Report => {
            let content = app.mastery.snapshot.report.clone();
            render_markdown_page(
                ("mastery-report-md", 0usize),
                content,
                "暂无掌握度报告",
                "完成练习或选择提前总结，即可查看讲通的概念与复习建议。",
                p,
                window,
                cx,
            )
        }
    };

    jn_card(p)
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_hidden()
        .when_some(concept_header, |el, header| el.child(header))
        .child(inner)
        .into_any_element()
}

fn render_markdown_page(
    id: (&'static str, usize),
    content: Option<String>,
    empty_title: &'static str,
    empty_hint: &'static str,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let body = if let Some(text) = content {
        jn_markdown(id, text, window, cx).into_any_element()
    } else {
        jn_empty(empty_title, empty_hint, p).into_any_element()
    };

    div()
        .id((id.0, id.1 + 10_000))
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .child(body)
        .into_any_element()
}

fn render_coach(
    app: &mut JojoApp,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let selected = app.mastery.selected;
    let live = app.mastery.coach.active == Some(selected);
    let waiting = live && app.mastery.coach.waiting();

    let turns: Option<Vec<Turn>> = if live {
        Some(app.mastery.coach.turns.clone())
    } else {
        app.mastery
            .snapshot
            .results
            .get(selected)
            .map(|r| r.turns.clone())
    };
    let streaming = if live && !app.mastery.coach.streaming.is_empty() {
        Some(app.mastery.coach.streaming.clone())
    } else {
        None
    };
    let fallback_transcript = if turns.is_none()
        && app.mastery.snapshot.results.is_empty()
        && app.mastery.coach.active.is_none()
    {
        app.mastery.snapshot.transcript.clone()
    } else {
        None
    };

    let vp = window.viewport_size();
    let short = f32::from(vp.height) < 520.0;
    let input_h = if short { 52.0 } else { 72.0 };
    let win_w = f32::from(vp.width);
    let pad_x = if win_w > 800.0 { 20.0 } else { 12.0 };
    let panel_w = (win_w
        - if crate::panels::navigation::is_compact(window) {
            0.0
        } else {
            204.0
        })
    .max(0.0);
    let content_w = (panel_w - pad_x * 2.0).max(0.0);
    let sidebar_w = (content_w * 0.24).clamp(185.0, 270.0);
    let coach_w = (content_w - 12.0 - sidebar_w - 30.0).max(0.0);

    let messages_content: AnyElement = if let Some(turns) = turns {
        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(if short { 6.0 } else { 8.0 }))
            .children(turns.iter().map(|turn| render_bubble(turn, short, p)))
            .when_some(streaming, |el, text| {
                el.child(render_bubble(
                    &Turn {
                        role: TurnRole::Coach,
                        text,
                    },
                    short,
                    p,
                ))
            })
            .into_any_element()
    } else if let Some(transcript) = fallback_transcript {
        jn_markdown(("mastery-transcript-md", selected), transcript, window, cx).into_any_element()
    } else {
        jn_empty(
            "用自己的话讲一遍",
            "先解释你对概念的理解，教练会指出缺口，再追问细节。",
            p,
        )
        .into_any_element()
    };

    let input_area = if waiting {
        let input_entity = ensure_input_state(app, window, cx);
        let input_for_key = input_entity.clone();
        let can_send = !app.mastery.input.trim().is_empty();

        Some(
            div()
                .w(px(coach_w))
                .min_w(px(0.0))
                .flex_none()
                .overflow_hidden()
                .pt(px(if short { 6.0 } else { 8.0 }))
                .border_t_1()
                .border_color(p.border_default)
                .flex()
                .flex_col()
                .gap(px(if short { 6.0 } else { 8.0 }))
                .child(
                    div()
                        .w(px(coach_w))
                        .min_w(px(0.0))
                        .h(px(input_h))
                        .flex()
                        .flex_col()
                        .rounded(px(8.0))
                        .capture_key_down(cx.listener(
                            move |this, ev: &KeyDownEvent, window, cx| {
                                let ks = &ev.keystroke;
                                let ctrl_or_cmd = ks.modifiers.control || ks.modifiers.platform;
                                if ks.key == "enter" && ctrl_or_cmd {
                                    // IME 组合输入期间绝不触发发送，避免误提交候选词。
                                    let composing = input_for_key.update(cx, |state, cx| {
                                        state.marked_text_range(window, cx).is_some()
                                    });
                                    if !composing {
                                        cx.stop_propagation();
                                        send_explanation(this, window, cx);
                                    }
                                }
                            },
                        ))
                        .child(Input::new(&input_entity).h(px(input_h))),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            jn_pill_button("mastery-send", "发送讲解", Tone::Navy, p)
                                .when(!can_send, |b| b.opacity(0.45).cursor_default())
                                .when(can_send, |b| {
                                    b.on_click(cx.listener(|this, _, window, cx| {
                                        send_explanation(this, window, cx);
                                    }))
                                }),
                        )
                        .child(
                            jn_small_pill_button(
                                "mastery-finish-early",
                                "提前总结",
                                Tone::Ghost,
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mastery.coach.reply(None);
                                cx.notify();
                            })),
                        ),
                ),
        )
    } else {
        None
    };

    div()
        .flex_1()
        .min_h(px(0.0))
        .w(px(coach_w))
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(if short { 6.0 } else { 8.0 }))
        .overflow_hidden()
        .child(
            div()
                .id(("mastery-conversation-scroll", selected))
                .flex_1()
                .min_h(px(0.0))
                .w(px(coach_w))
                .min_w(px(0.0))
                .overflow_y_scroll()
                .child(div().w(px(coach_w)).min_w(px(0.0)).child(messages_content)),
        )
        .when_some(input_area, |el, area| el.child(area))
        .into_any_element()
}

fn render_bubble(turn: &Turn, short: bool, p: &JnPalette) -> AnyElement {
    let user = turn.role == TurnRole::User;
    let role_label = if user { "你" } else { "费曼教练" };
    let text = if user {
        turn.text.as_str()
    } else {
        coach_display_text(&turn.text)
    };

    div()
        .w_full()
        .min_w(px(0.0))
        .rounded(px(10.0))
        .bg(if user { p.user_tint } else { p.surface_subtle })
        .px(px(if short { 10.0 } else { 14.0 }))
        .py(px(if short { 6.0 } else { 10.0 }))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text_secondary)
                .child(role_label),
        )
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(px(14.0))
                .text_color(p.text_primary)
                .child(text.to_owned()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_app::{Concept, ConceptResult};

    #[test]
    fn export_targets_only_published_card_or_report() {
        let (host, _dir) = crate::shot::demo::workspace().unwrap();
        let id = crate::shot::demo::ID;
        let files = host.workflow_snapshot(id).unwrap().artifacts;
        let mut model = Mastery::default();
        model.load(host.mastery_snapshot(id).unwrap(), 5);
        assert!(model.export_file(&files).is_none());
        model.page = Page::Report;
        assert_eq!(model.export_file(&files).unwrap().name, "mastery-report");
        model.select(1);
        assert_eq!(model.export_file(&files).unwrap().name, "card-02");
        model.snapshot.cards[1] = None;
        assert!(model.export_file(&files).is_none());
    }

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
