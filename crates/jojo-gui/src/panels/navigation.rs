//! 顶栏、侧边栏与窄屏折叠导航（Johnny-Style GPUI 版）。

use std::collections::HashSet;

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    PathBuilder, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Window, canvas, div,
    point, prelude::FluentBuilder as _, px,
};
use jojo_app::work::AssignmentSummary;

use crate::app::JojoApp;
use crate::components::{jn_mark, jn_small_pill_button, jn_tab, jn_tag};
use crate::panels::{Panel, PanelAction, phase_name};
use crate::theme::{JnPalette, ThemeMode, Tone};

/// 响应式窄屏阈值（与原 egui 版一致）。
pub const COMPACT_BREAKPOINT_PX: f32 = 975.0;

/// 判断当前窗口宽度是否应切换为紧凑导航栏。
#[allow(dead_code)] // 供 Phase 2C app.rs 集成调用
pub fn is_compact(window: &Window) -> bool {
    f32::from(window.viewport_size().width) < COMPACT_BREAKPOINT_PX
}

/// 顶栏渲染（兼容 Foundation `app.rs` 当前签名）。
pub fn render_top_bar(app: &JojoApp, p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    render_top_bar_inner(app, p, true, cx)
}

/// 顶栏渲染（传入 `Window` 以按实际视口宽度 `> 580px` 决定是否展示 token 用量徽章）。
#[allow(dead_code)] // 供 Phase 2C app.rs 集成调用
pub fn render_top_bar_with_window(
    app: &JojoApp,
    p: &JnPalette,
    window: &Window,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let show_usage = f32::from(window.viewport_size().width) > 580.0;
    render_top_bar_inner(app, p, show_usage, cx)
}

fn render_top_bar_inner(
    app: &JojoApp,
    p: &JnPalette,
    show_usage: bool,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let toggle_label = if app.theme == ThemeMode::Light {
        "深色"
    } else {
        "浅色"
    };
    let model_label = format!(
        "{}  ·  {}",
        app.session.provider_label, app.session.model_label
    );
    let busy_task = app.task.as_ref().map(|t| (t.owner, t.id.clone()));
    let chat_busy = app.session.is_busy();
    let task_waiting = app.workflow.checkpoint.is_some() || app.mastery.coach.waiting();

    let status_pill: AnyElement = if let Some((owner, _id)) = busy_task {
        let indicator = if task_waiting { "" } else { "· " };
        jn_small_pill_button(
            "top-active-task",
            format!("{indicator}{}", owner.title()),
            Tone::Gold,
            p,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.apply_action(PanelAction::SwitchPanel(owner), Some(window), cx);
        }))
        .into_any_element()
    } else if chat_busy {
        jn_small_pill_button("top-cancel", "取消", Tone::Error, p)
            .on_click(cx.listener(|this, _, window, cx| {
                this.apply_action(PanelAction::CancelChat, Some(window), cx);
            }))
            .into_any_element()
    } else {
        jn_small_pill_button("top-new-chat", "新会话", Tone::Navy, p)
            .on_click(cx.listener(|this, _, window, cx| {
                this.apply_action(PanelAction::ResetChat, Some(window), cx);
            }))
            .into_any_element()
    };

    div()
        .w_full()
        .h(px(54.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .px(px(18.0))
        .gap_3()
        .bg(p.surface_card)
        .border_b_1()
        .border_color(p.border_default)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .child(jn_mark(30.0, p))
                .child(
                    div()
                        .text_size(px(21.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .flex_none()
                        .child("jojo"),
                )
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(p.text_secondary)
                        .flex_none()
                        .child("作业工作台"),
                )
                .child(div().w(px(1.0)).h(px(18.0)).mx_1().bg(p.border_default))
                .child(
                    div()
                        .max_w(px(180.0))
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(p.text_secondary)
                        .child(model_label),
                )
                .when(
                    show_usage && app.panel == Panel::Chat && app.session.usage.total_tokens > 0,
                    |el| el.child(jn_tag(app.session.usage.format_compact(), Tone::Gold, p)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .flex_none()
                .gap_2()
                .child(status_pill)
                .child(
                    jn_small_pill_button("theme-toggle", toggle_label, Tone::Ghost, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            let next = this.theme.toggle();
                            this.apply_action(PanelAction::SetTheme(next), Some(window), cx);
                        }),
                    ),
                ),
        )
        .into_any_element()
}

/// 桌面端左侧栏（`204px` 固定宽度：5 个矢量图标导航项 + 作业列表 + 刷新）。
pub fn render_sidebar(app: &JojoApp, p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    let busy = app.busy();
    let selected_id = app.assignment.as_ref().map(|d| d.meta.id.as_str());
    let list_scroll = ScrollHandle::new();

    div()
        .w(px(204.0))
        .h_full()
        .flex()
        .flex_none()
        .flex_col()
        .gap_2()
        .px(px(12.0))
        .py(px(16.0))
        .bg(p.surface_subtle)
        .border_r_1()
        .border_color(p.border_default)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .children(Panel::ALL.into_iter().map(|panel| {
                    nav_button(panel, app.panel == panel, p).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.apply_action(PanelAction::SwitchPanel(panel), Some(window), cx);
                        },
                    ))
                })),
        )
        .child(div().w_full().h(px(1.0)).my_1().bg(p.border_default))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child("作业列表"),
                )
                .child(
                    div()
                        .id("sidebar-refresh")
                        .text_size(px(12.0))
                        .px_2()
                        .py_0p5()
                        .rounded_full()
                        .text_color(if busy {
                            p.text_secondary.opacity(0.5)
                        } else {
                            p.text_secondary
                        })
                        .when(!busy, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(p.user_tint).text_color(p.text_primary))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.apply_action(
                                        PanelAction::RefreshAssignments,
                                        Some(window),
                                        cx,
                                    );
                                }))
                        })
                        .child("刷新"),
                ),
        )
        .child(
            div()
                .id("sidebar-assignments-scroll")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .track_scroll(&list_scroll)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .children(render_assignment_cards(
                    &app.assignments,
                    selected_id,
                    busy,
                    p,
                    cx,
                )),
        )
        .into_any_element()
}

/// 紧凑顶部导航栏（视口宽度 `< 975px` 时替代左侧栏）。
#[allow(dead_code)] // 供 Phase 2C app.rs 响应式集成调用
pub fn render_compact_nav(
    app: &JojoApp,
    p: &JnPalette,
    picker_open: bool,
    on_toggle_picker: impl Fn(&mut JojoApp, &mut Window, &mut Context<JojoApp>) + 'static,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let busy = app.busy();
    let selected_id = app.assignment.as_ref().map(|d| d.meta.id.as_str());
    let picker_label = selected_id.unwrap_or("选择作业").to_owned();

    div()
        .w_full()
        .flex()
        .flex_none()
        .flex_col()
        .gap_2()
        .px(px(12.0))
        .py(px(6.0))
        .bg(p.surface_subtle)
        .border_b_1()
        .border_color(p.border_default)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .children(Panel::ALL.into_iter().map(|panel| {
                    jn_tab(
                        ("compact-nav", panel as usize),
                        panel.title(),
                        app.panel == panel,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_action(PanelAction::SwitchPanel(panel), Some(window), cx);
                    }))
                }))
                .child(
                    jn_small_pill_button(
                        "compact-assignment-toggle",
                        format!("{picker_label} ▾"),
                        Tone::Ghost,
                        p,
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .when(!busy, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            on_toggle_picker(this, window, cx);
                        }))
                    }),
                )
                .child(
                    jn_small_pill_button("compact-refresh", "刷新", Tone::Ghost, p)
                        .when(busy, |el| el.opacity(0.5))
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, window, cx| {
                                this.apply_action(
                                    PanelAction::RefreshAssignments,
                                    Some(window),
                                    cx,
                                );
                            }))
                        }),
                ),
        )
        .when(picker_open && !busy, |el| {
            el.child(
                div()
                    .id("compact-picker-scroll")
                    .w_full()
                    .max_h(px(180.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p_2()
                    .rounded(px(8.0))
                    .bg(p.surface_card)
                    .border_1()
                    .border_color(p.border_default)
                    .children(render_assignment_cards(
                        &app.assignments,
                        selected_id,
                        busy,
                        p,
                        cx,
                    )),
            )
        })
        .into_any_element()
}

fn render_assignment_cards(
    items: &[AssignmentSummary],
    selected_id: Option<&str>,
    busy: bool,
    p: &JnPalette,
    cx: &mut Context<JojoApp>,
) -> Vec<AnyElement> {
    if items.is_empty() {
        return vec![
            div()
                .text_size(px(12.5))
                .text_color(p.text_secondary)
                .px_1()
                .py_2()
                .child("尚无作业记录")
                .into_any_element(),
        ];
    }

    let mut seen = HashSet::with_capacity(items.len());
    items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let selected = selected_id == Some(item.id.as_str());
            let status = assignment_status_label(item);
            let bg = if selected {
                p.user_tint
            } else {
                p.surface_card
            };
            let border = if selected {
                p.brand_blue
            } else {
                p.border_default
            };
            let item_id = item.id.clone();
            let unique_ix = if seen.insert(item.id.as_str()) {
                idx
            } else {
                idx + items.len()
            };

            div()
                .id(("assignment-card", unique_ix))
                .w_full()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .px(px(11.0))
                .py(px(9.0))
                .rounded(px(9.0))
                .bg(bg)
                .border_1()
                .border_color(border)
                .when(!busy, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.border_color(p.brand_blue))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_action(
                                PanelAction::SelectAssignment(item_id.clone()),
                                Some(window),
                                cx,
                            );
                        }))
                })
                .when(busy, |el| el.opacity(0.65))
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child(item.title.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(p.text_secondary)
                        .child(format!("{status}  ·  {}", item.id)),
                )
                .into_any_element()
        })
        .collect()
}

/// 作业状态文本（复用纯函数，便于单元测试）。
pub fn assignment_status_label(item: &AssignmentSummary) -> &'static str {
    if item.paused {
        "待确认"
    } else {
        item.phase.map_or("无法读取", phase_name)
    }
}

fn nav_button(panel: Panel, selected: bool, p: &JnPalette) -> gpui::Stateful<gpui::Div> {
    let white: gpui::Hsla = gpui::rgb(0xFF_FF_FF).into();
    let fg = if selected { white } else { p.text_primary };
    let bg = if selected {
        p.navy_800
    } else {
        gpui::transparent_black()
    };
    let icon_color = if selected {
        p.brand_gold
    } else {
        p.text_secondary
    };

    div()
        .id(("nav-item", panel as usize))
        .w_full()
        .h(px(39.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(11.0))
        .rounded(px(9.0))
        .bg(bg)
        .text_color(fg)
        .text_size(px(15.0))
        .cursor_pointer()
        .when(!selected, |el| el.hover(|s| s.bg(p.user_tint)))
        .child(nav_icon(panel, icon_color))
        .child(panel.title())
}

fn nav_icon(panel: Panel, color: gpui::Hsla) -> impl IntoElement {
    div().w(px(18.0)).h(px(18.0)).flex_none().child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                let at = |x: f32, y: f32| point(px(cx + x), px(cy + y));
                let mut stroke = |mut b: PathBuilder, segments: &[(f32, f32, f32, f32)]| {
                    for &(x1, y1, x2, y2) in segments {
                        b.move_to(at(x1, y1));
                        b.line_to(at(x2, y2));
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, color);
                    }
                };
                match panel {
                    Panel::Chat => {
                        stroke(
                            PathBuilder::stroke(px(1.6)),
                            &[
                                (-7., -6., 7., -6.),
                                (7., -6., 7., 4.),
                                (7., 4., -2., 4.),
                                (-2., 4., -5., 7.),
                                (-5., 7., -5., 4.),
                                (-5., 4., -7., 4.),
                                (-7., 4., -7., -6.),
                                (-4., -1., 4., -1.),
                            ],
                        );
                    }
                    Panel::Teach => {
                        let mut circle = PathBuilder::stroke(px(1.6));
                        let steps = 16;
                        for i in 0..=steps {
                            let a = std::f32::consts::TAU * i as f32 / steps as f32;
                            let pt = at(a.cos() * 7.2, a.sin() * 7.2);
                            if i == 0 {
                                circle.move_to(pt);
                            } else {
                                circle.line_to(pt);
                            }
                        }
                        if let Ok(path) = circle.build() {
                            window.paint_path(path, color);
                        }
                        let mut tri = PathBuilder::fill();
                        tri.move_to(at(-2.0, -3.5));
                        tri.line_to(at(3.5, 0.0));
                        tri.line_to(at(-2.0, 3.5));
                        tri.close();
                        if let Ok(path) = tri.build() {
                            window.paint_path(path, color);
                        }
                    }
                    Panel::Workflow => {
                        stroke(
                            PathBuilder::stroke(px(1.6)),
                            &[
                                (-7., -5., -5., -5.),
                                (-2., -5., 7., -5.),
                                (-7., 0., -5., 0.),
                                (-2., 0., 7., 0.),
                                (-7., 5., -5., 5.),
                                (-2., 5., 7., 5.),
                            ],
                        );
                    }
                    Panel::Mastery => {
                        stroke(
                            PathBuilder::stroke(px(1.6)),
                            &[
                                (-7., -5., 0., -5.),
                                (0., -5., 0., 6.),
                                (0., 6., -7., 6.),
                                (-7., 6., -7., -5.),
                                (0., -5., 7., -5.),
                                (7., -5., 7., 6.),
                                (7., 6., 0., 6.),
                            ],
                        );
                    }
                    Panel::Settings => {
                        stroke(
                            PathBuilder::stroke(px(1.6)),
                            &[
                                (-7., -4., 7., -4.),
                                (-3., -6.5, -3., -1.5),
                                (-7., 4., 7., 4.),
                                (3., 1.5, 3., 6.5),
                            ],
                        );
                    }
                }
            },
        )
        .size_full(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_app::Phase;

    #[test]
    fn assignment_status_prioritizes_paused_then_phase_then_fallback() {
        let paused = AssignmentSummary {
            id: "a".into(),
            title: "t".into(),
            phase: Some(Phase::Archived),
            paused: true,
        };
        assert_eq!(assignment_status_label(&paused), "待确认");
        let active = AssignmentSummary {
            paused: false,
            phase: Some(Phase::Reviewing),
            ..paused.clone()
        };
        assert_eq!(assignment_status_label(&active), "审核");
        let broken = AssignmentSummary {
            paused: false,
            phase: None,
            ..paused
        };
        assert_eq!(assignment_status_label(&broken), "无法读取");
    }
}
