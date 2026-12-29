//! G3 作业流水线面板：新建作业表单、状态条与节点进度、卡点审批与工件阅读器。

#[cfg(test)]
mod tests;

use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px, relative,
};
use gpui_component::input::{Input, InputEvent, InputState};
use jojo_app::work::{Checkpoint, NodeStatus, WorkCommand, WorkflowSnapshot};
use jojo_app::{Host, Phase};

use crate::app::JojoApp;
use crate::components::{
    jn_accent_card, jn_card, jn_empty, jn_pill_button, jn_small_pill_button, jn_tag,
};
use crate::panels::document::Document;
use crate::panels::phase_name;
use crate::theme::{JnPalette, Tone};

#[derive(Default)]
pub struct Workflow {
    pub doc: Document,
    pub checkpoint: Option<Checkpoint>,
    pub draft: Option<Draft>,
    pub goal: bool,
    pub summary_open: bool,
    inputs: Option<DraftInputs>,
}

struct DraftInputs {
    id: Entity<InputState>,
    title: Entity<InputState>,
    source: Entity<InputState>,
    _subs: Vec<Subscription>,
}

#[derive(Default)]
pub struct Draft {
    pub id: String,
    pub title: String,
    pub source: String,
}

impl Draft {
    pub fn command(&self, goal: bool) -> Option<WorkCommand> {
        if self.id.trim().is_empty() || self.source.trim().is_empty() {
            return None;
        }
        Some(WorkCommand::Run {
            id: self.id.trim().into(),
            title: self.title.trim().into(),
            source: self.source.clone(),
            goal,
        })
    }
}

impl Workflow {
    pub fn load(&mut self, host: &Host, snapshot: &WorkflowSnapshot) {
        self.draft = None;
        self.checkpoint = None;
        self.summary_open = false;
        self.inputs = None;
        let file = snapshot
            .meta
            .checkpoint
            .as_ref()
            .map(|c| &c.artifact)
            .filter(|a| snapshot.artifacts.contains(a))
            .or_else(|| snapshot.artifacts.iter().rev().find(|a| a.name == "report"))
            .or_else(|| snapshot.artifacts.first());
        self.doc.select(host, snapshot, file);
    }

    pub fn decide(&mut self, approved: bool) -> bool {
        self.checkpoint
            .take()
            .is_some_and(|p| p.reply.send(approved).is_ok())
    }

    fn ensure_inputs(
        &mut self,
        short: bool,
        window: &mut Window,
        cx: &mut Context<JojoApp>,
    ) -> (Entity<InputState>, Entity<InputState>, Entity<InputState>) {
        if let Some(inputs) = &self.inputs {
            return (
                inputs.id.clone(),
                inputs.title.clone(),
                inputs.source.clone(),
            );
        }
        let draft = self.draft.get_or_insert_default();
        let initial_id = draft.id.clone();
        let initial_title = draft.title.clone();
        let initial_source = draft.source.clone();

        let id_input = cx.new(|cx| {
            let mut state =
                InputState::new(window, cx).placeholder("例如 lab-01，已有 ID 不会被覆盖");
            if !initial_id.is_empty() {
                state.set_value(initial_id, window, cx);
            }
            state
        });
        let title_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("留空时使用正文首行");
            if !initial_title.is_empty() {
                state.set_value(initial_title, window, cx);
            }
            state
        });
        let source_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .multi_line(true)
                .rows(if short { 4 } else { 8 })
                .placeholder("粘贴题目或 Markdown 原文…");
            if !initial_source.is_empty() {
                state.set_value(initial_source, window, cx);
            }
            state
        });

        let sub_id = cx.subscribe(&id_input, |this, entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let value = entity.read(cx).value().to_string();
                this.workflow.draft.get_or_insert_default().id = value;
                cx.notify();
            }
        });
        let sub_title = cx.subscribe(&title_input, |this, entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let value = entity.read(cx).value().to_string();
                this.workflow.draft.get_or_insert_default().title = value;
                cx.notify();
            }
        });
        let sub_source = cx.subscribe(&source_input, |this, entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let value = entity.read(cx).value().to_string();
                this.workflow.draft.get_or_insert_default().source = value;
                cx.notify();
            }
        });

        self.inputs = Some(DraftInputs {
            id: id_input.clone(),
            title: title_input.clone(),
            source: source_input.clone(),
            _subs: vec![sub_id, sub_title, sub_source],
        });
        (id_input, title_input, source_input)
    }
}

/// 完整作业流水线面板渲染入口（供 `app.rs` 集成调用）。
#[allow(dead_code)] // Phase 2B 完成后由 app.rs 接线替换 render_stub
pub fn render(
    app: &mut JojoApp,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let busy = app.busy();
    let viewport = window.viewport_size();
    let pad_x = if f32::from(viewport.width) > 800.0 {
        20.0
    } else {
        12.0
    };
    let pad_y = if f32::from(viewport.height) < 500.0 {
        6.0
    } else {
        14.0
    };

    if app.workflow.draft.is_some() || app.assignment.is_none() {
        let can_return = app.assignment.is_some();
        let short = f32::from(viewport.height) < 470.0;
        let (id_input, title_input, source_input) = app.workflow.ensure_inputs(short, window, cx);
        let ready = !busy
            && app
                .workflow
                .draft
                .as_ref()
                .is_some_and(|d| !d.id.trim().is_empty() && !d.source.trim().is_empty());
        let goal = app.workflow.goal;
        return div()
            .id("new-work")
            .size_full()
            .px(px(pad_x))
            .py(px(pad_y))
            .overflow_y_scroll()
            .child(render_draft_form(
                id_input,
                title_input,
                source_input,
                goal,
                ready,
                can_return && !busy,
                short,
                p,
                cx,
            ))
            .into_any_element();
    }

    let data = app.assignment.as_ref().unwrap();
    let compact_review = app.workflow.checkpoint.is_some() && f32::from(viewport.height) < 460.0;

    let status_card = render_status_card(data, app.workflow.goal, busy, compact_review, p, cx);
    let approval_card = app
        .workflow
        .checkpoint
        .as_ref()
        .map(|cp| render_approval_card(cp, data, app.workflow.summary_open, p, cx));
    let files_card = render_files_card(data, app.workflow.doc.file.as_ref(), p, cx);
    let doc_view = app.workflow.doc.render(data, p, window, cx);

    div()
        .size_full()
        .px(px(pad_x))
        .py(px(pad_y))
        .flex()
        .flex_col()
        .gap_2()
        .child(status_card)
        .when_some(approval_card, |el, card| el.child(card))
        .child(
            div()
                .flex_1()
                .min_h(px(170.0))
                .w_full()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    div()
                        .w(relative(0.23))
                        .min_w(px(175.0))
                        .max_w(px(250.0))
                        .h_full()
                        .flex_none()
                        .child(files_card),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .child(jn_card(p).size_full().child(doc_view)),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_draft_form(
    id_input: Entity<InputState>,
    title_input: Entity<InputState>,
    source_input: Entity<InputState>,
    goal: bool,
    ready: bool,
    show_return: bool,
    short: bool,
    p: &JnPalette,
    cx: &mut Context<JojoApp>,
) -> Div {
    let source_height = if short { 95.0 } else { 220.0 };

    let mut actions = div().flex().flex_wrap().items_center().gap_2();
    let run_btn = jn_pill_button("wf-run-btn", "开始运行 · Run", Tone::Navy, p)
        .when(!ready, |el| el.opacity(0.45).cursor_default())
        .when(ready, |el| {
            el.on_click(cx.listener(|this, _, _, cx| {
                let cmd = this
                    .workflow
                    .draft
                    .as_ref()
                    .and_then(|d| d.command(this.workflow.goal));
                if let Some(cmd) = cmd {
                    this.dispatch(cmd);
                    cx.notify();
                }
            }))
        });
    actions = actions.child(run_btn);

    if show_return {
        actions = actions.child(
            jn_small_pill_button("wf-return-btn", "返回作业", Tone::Ghost, p).on_click(
                cx.listener(|this, _, _, cx| {
                    this.workflow.draft = None;
                    this.workflow.inputs = None;
                    cx.notify();
                }),
            ),
        );
    }

    jn_card(p)
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .text_size(px(17.0))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text_primary)
                .child("新建作业"),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(p.text_primary)
                                .child("作业 ID"),
                        )
                        .child(Input::new(&id_input)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(p.text_primary)
                                .child("标题"),
                        )
                        .child(Input::new(&title_input)),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.text_primary)
                        .child("作业要求"),
                )
                .child(Input::new(&source_input).h(px(source_height))),
        )
        .child(render_checkbox(
            "wf-draft-goal",
            "Goal 模式，只在归档前确认",
            goal,
            p,
            cx.listener(|this, _, _, cx| {
                this.workflow.goal = !this.workflow.goal;
                cx.notify();
            }),
        ))
        .child(actions)
}

fn render_status_card(
    data: &WorkflowSnapshot,
    goal: bool,
    busy: bool,
    compact_review: bool,
    p: &JnPalette,
    cx: &mut Context<JojoApp>,
) -> Div {
    let m = &data.meta;
    let (label, tone) = if m.checkpoint.is_some() {
        ("待确认", Tone::Gold)
    } else if m.paused {
        ("已暂停", Tone::Gold)
    } else if m.phase == Phase::Archived {
        ("已归档", Tone::Success)
    } else {
        (phase_name(m.phase), Tone::Blue)
    };

    let mut card = jn_card(p).w_full().flex_none().flex().flex_col().gap_2();

    if !compact_review {
        let mut top = div().w_full().flex().flex_wrap().items_center().gap_2();
        top = top.child(jn_tag(label, tone, p)).child(
            div()
                .text_size(px(13.0))
                .text_color(p.text_secondary)
                .child(format!(
                    "{}  ·  {} 份工件  ·  修订 {} 次",
                    m.id,
                    data.artifacts.len(),
                    m.revision
                )),
        );
        if !busy && !m.phase.is_terminal() && data.definition_error.is_none() {
            let resume_id = m.id.clone();
            top = top
                .child(render_checkbox(
                    "wf-resume-goal",
                    "Goal",
                    goal,
                    p,
                    cx.listener(|this, _, _, cx| {
                        this.workflow.goal = !this.workflow.goal;
                        cx.notify();
                    }),
                ))
                .child(
                    jn_small_pill_button("wf-resume-btn", "恢复 · Resume", Tone::Blue, p).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.dispatch(WorkCommand::Resume {
                                id: resume_id.clone(),
                                goal: this.workflow.goal,
                            });
                            cx.notify();
                        }),
                    ),
                );
        }
        if !busy {
            top = top.child(
                jn_small_pill_button("wf-new-btn", "＋ 新建作业", Tone::Ghost, p).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.workflow.draft = Some(Draft::default());
                        this.workflow.inputs = None;
                        cx.notify();
                    }),
                ),
            );
        }
        card = card.child(top);
    }

    if let Some(error) = &data.definition_error {
        card = card.child(
            div()
                .text_size(px(13.0))
                .text_color(p.status_error)
                .child(error.clone()),
        );
    }

    let mut strip = div().w_full().flex().flex_wrap().items_center().gap_2();
    for (i, node) in data.nodes.iter().enumerate() {
        if i > 0 {
            strip = strip.child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.text_secondary)
                    .child("→"),
            );
        }
        let (prefix, color) = match node.status {
            NodeStatus::Completed => ("●", p.status_success),
            NodeStatus::Current => ("●", p.brand_blue),
            NodeStatus::AwaitingApproval => ("●", p.brand_gold),
            NodeStatus::Pending => ("○", p.text_secondary),
            NodeStatus::Skipped => ("跳过", p.text_secondary),
        };
        let text_color = if node.status == NodeStatus::Skipped {
            p.text_secondary
        } else {
            p.text_primary
        };
        strip = strip.child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(color)
                        .child(prefix),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(text_color)
                        .child(format!("{} · {}", phase_name(node.phase), node.id)),
                ),
        );
    }
    card.child(strip)
}

fn render_approval_card(
    prompt: &Checkpoint,
    data: &WorkflowSnapshot,
    summary_open: bool,
    p: &JnPalette,
    cx: &mut Context<JojoApp>,
) -> Div {
    let has_pair = data.comparison(&prompt.output).is_some();
    let output_name = prompt.output.clone();
    let snap = data.clone();

    let compare_btn = jn_small_pill_button("cp-diff-btn", "查看差异", Tone::Ghost, p)
        .when(!has_pair, |el| el.opacity(0.45).cursor_default())
        .when(has_pair, |el| {
            el.on_click(cx.listener(move |this, _, _, cx| {
                this.workflow
                    .doc
                    .open_comparison(&this.host, &snap, &output_name);
                cx.notify();
            }))
        });

    let toggle_label = if summary_open {
        "▾ 查看卡点摘要"
    } else {
        "▸ 查看卡点摘要"
    };

    jn_accent_card(p.brand_gold, p.border_default, p)
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child(format!("卡点审批  ·  {}", prompt.node)),
                )
                .child(
                    jn_small_pill_button("cp-approve-btn", "批准", Tone::Navy, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.workflow.decide(true);
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    jn_small_pill_button("cp-deny-btn", "拒绝并暂停", Tone::Error, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.workflow.decide(false);
                            cx.notify();
                        }),
                    ),
                )
                .child(compare_btn),
        )
        .child(
            div()
                .id("cp-summary-toggle")
                .text_size(px(12.5))
                .text_color(p.text_secondary)
                .cursor_pointer()
                .hover(|s| s.text_color(p.text_primary))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.workflow.summary_open = !this.workflow.summary_open;
                    cx.notify();
                }))
                .child(toggle_label),
        )
        .when(summary_open, |el| {
            el.child(
                div()
                    .id("cp-summary")
                    .w_full()
                    .max_h(px(105.0))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(p.surface_subtle)
                    .text_size(px(12.5))
                    .text_color(p.text_primary)
                    .child(prompt.summary.clone()),
            )
        })
}

fn render_files_card(
    data: &WorkflowSnapshot,
    selected: Option<&jojo_app::ArtifactRef>,
    p: &JnPalette,
    cx: &mut Context<JojoApp>,
) -> Div {
    let snap_raw = data.clone();
    let mut list = div()
        .id(gpui::ElementId::Name(SharedString::from(format!(
            "wf-files:{}",
            data.meta.id
        ))))
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            file_row("wf-file-raw", "原始要求", selected.is_none(), p).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.workflow.doc.select(&this.host, &snap_raw, None);
                    cx.notify();
                },
            )),
        );

    for (idx, artifact) in data.artifacts.iter().enumerate() {
        let label = format!("{}   v{}", artifact.name, artifact.version);
        let is_selected = selected == Some(artifact);
        let snap = data.clone();
        let artifact_ref = artifact.clone();
        list = list.child(
            file_row(("wf-file", idx), label, is_selected, p).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.workflow
                        .doc
                        .select(&this.host, &snap, Some(&artifact_ref));
                    cx.notify();
                },
            )),
        );
    }

    if data.artifacts.is_empty() {
        list = list.child(
            div()
                .pt_2()
                .text_size(px(12.5))
                .text_color(p.text_secondary)
                .child("节点完成后，工件会显示在这里。"),
        );
    }

    jn_card(p)
        .size_full()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text_primary)
                .child("工件与版本"),
        )
        .child(list)
}

fn file_row(
    id: impl Into<gpui::ElementId>,
    name: impl Into<SharedString>,
    selected: bool,
    p: &JnPalette,
) -> gpui::Stateful<Div> {
    let fill = if selected {
        p.user_tint
    } else {
        p.surface_subtle
    };
    let border = if selected {
        p.brand_blue
    } else {
        p.border_default
    };
    div()
        .id(id)
        .w_full()
        .h(px(31.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .flex_none()
        .rounded(px(8.0))
        .bg(fill)
        .border_1()
        .border_color(border)
        .text_size(px(13.0))
        .text_color(p.text_primary)
        .overflow_hidden()
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.border_color(p.brand_blue))
        .child(name.into())
}

fn render_checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
    p: &JnPalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .w(px(15.0))
                .h(px(15.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(if checked { p.navy_800 } else { p.surface_card })
                .border_1()
                .border_color(if checked { p.navy_800 } else { p.border_strong })
                .text_size(px(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(gpui::rgb(0xFF_FF_FF))
                .when(checked, |el| el.child("✓")),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.text_primary)
                .child(label),
        )
}

/// 占位渲染（保留至 `app.rs` 集成阶段切换为 [`render`]）。
pub fn render_stub(p: &JnPalette) -> AnyElement {
    div()
        .size_full()
        .p_4()
        .child(jn_empty(
            "作业流水线面板",
            "Phase 2B 将在此渲染新建作业表单、节点状态、卡点审批与工件阅读器。",
            p,
        ))
        .into_any_element()
}
