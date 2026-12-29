//! 会话面板与审批弹窗（Johnny-Style GPUI 版）。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, EntityInputHandler as _, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
    rgb,
};
use gpui_component::input::{Input, InputState};
use jojo_app::{Decision, LineRole, ToolCard, ToolStatus};

use crate::app::JojoApp;
use crate::components::{
    jn_accent_card, jn_card, jn_mark, jn_markdown, jn_pill_button, jn_small_pill_button, jn_tag,
};
use crate::panels::PanelAction;
use crate::theme::{JnPalette, ThemeMode, Tone};

/// 会话面板的局部 UI 状态（输入框实体、审批 JSON 编辑器、滚动句柄、折叠工具卡集合）。
#[allow(dead_code)] // 供 Phase 2C app.rs 持有并驱动
pub struct ChatState {
    pub input: Entity<InputState>,
    pub approval_edit: Entity<InputState>,
    pub scroll: ScrollHandle,
    pub expanded_tools: Rc<RefCell<HashSet<String>>>,
    last_edit_active: bool,
}

#[allow(dead_code)] // 供 Phase 2C app.rs 集成调用
impl ChatState {
    pub fn new(window: &mut Window, cx: &mut Context<JojoApp>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(3)
                .placeholder("输入任务，Enter 发送，Shift+Enter 换行…")
        });
        let approval_edit = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(8)
                .placeholder("编辑参数 JSON…")
        });
        Self {
            input,
            approval_edit,
            scroll: ScrollHandle::new(),
            expanded_tools: Rc::new(RefCell::new(HashSet::new())),
            last_edit_active: false,
        }
    }

    /// 清空并重置主输入框。
    pub fn clear_input(&mut self, window: &mut Window, cx: &mut Context<JojoApp>) {
        self.input
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    /// 聚焦主输入框。
    pub fn focus_input(&self, window: &mut Window, cx: &mut Context<JojoApp>) {
        self.input.update(cx, |state, cx| state.focus(window, cx));
    }

    /// 同步外部状态（审批参数编辑缓冲、自动滚到底部）。
    pub fn sync_from_app(&mut self, app: &JojoApp, window: &mut Window, cx: &mut Context<JojoApp>) {
        if app.stick_to_bottom {
            self.scroll.scroll_to_bottom();
        }
        let edit_buf = app
            .session
            .pending_approval
            .as_ref()
            .and_then(|d| d.edit_buffer.as_deref());
        match (self.last_edit_active, edit_buf) {
            (false, Some(buf)) => {
                let text = buf.to_owned();
                self.approval_edit
                    .update(cx, |state, cx| state.set_value(text, window, cx));
                self.last_edit_active = true;
            }
            (true, None) => {
                self.last_edit_active = false;
            }
            _ => {}
        }
    }

    /// 渲染完整会话面板（对话流 + 工具卡 + 底部多行输入区）。
    pub fn render(
        &mut self,
        app: &JojoApp,
        p: &JnPalette,
        window: &mut Window,
        cx: &mut Context<JojoApp>,
    ) -> AnyElement {
        self.sync_from_app(app, window, cx);
        let short = f32::from(window.viewport_size().height) < 520.0;
        let panel_w = (f32::from(window.viewport_size().width)
            - if crate::panels::navigation::is_compact(window) {
                0.0
            } else {
                204.0
            })
        .max(0.0);
        let conversation = self.render_conversation(app, p, short, panel_w, window, cx);
        let input_bar = self.render_input_bar(app, p, short, panel_w, cx);

        div()
            .w(px(panel_w))
            .h_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(p.surface_page)
            .child(conversation)
            .child(input_bar)
            .into_any_element()
    }

    fn render_conversation(
        &mut self,
        app: &JojoApp,
        p: &JnPalette,
        short: bool,
        panel_w: f32,
        window: &mut Window,
        cx: &mut Context<JojoApp>,
    ) -> AnyElement {
        let empty = app.session.lines.is_empty() && app.session.tools.is_empty();
        let mut children: Vec<AnyElement> = Vec::new();
        if empty {
            children.push(render_hero_empty(p, cx));
        }
        for (idx, line) in app.session.lines.iter().enumerate() {
            let el: AnyElement = match line.role {
                LineRole::User => div()
                    .w_full()
                    .rounded(px(12.0))
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(p.user_tint)
                    .border_1()
                    .border_color(p.brand_blue.opacity(0.45))
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(jn_tag("你", Tone::Blue, p))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(14.0))
                            .text_color(p.text_primary)
                            .child(line.text.clone()),
                    )
                    .into_any_element(),
                LineRole::Assistant => jn_card(p)
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(div().flex().child(jn_tag("★ jojo", Tone::Pink, p)))
                    .child(jn_markdown(
                        ("chat-msg", idx),
                        line.text.clone(),
                        window,
                        cx,
                    ))
                    .into_any_element(),
                LineRole::System => jn_accent_card(p.brand_gold, p.border_default, p)
                    .w_full()
                    .text_size(px(13.5))
                    .text_color(p.text_secondary)
                    .child(line.text.clone())
                    .into_any_element(),
            };
            children.push(el);
        }
        for (idx, card) in app.session.tools.iter().enumerate() {
            let expanded = self.expanded_tools.borrow().contains(&card.id);
            children.push(render_tool_card(
                idx,
                card,
                expanded,
                Rc::clone(&self.expanded_tools),
                p,
                cx,
            ));
        }

        let pad_x = if short { 12.0 } else { 18.0 };
        let pad_y = if short { 8.0 } else { 14.0 };
        div()
            .id("chat-scroll")
            .w(px(panel_w))
            .min_w(px(0.0))
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .w(px(panel_w))
                    .min_w(px(0.0))
                    .px(px(pad_x))
                    .py(px(pad_y))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(children),
            )
            .into_any_element()
    }

    fn render_input_bar(
        &self,
        app: &JojoApp,
        p: &JnPalette,
        short: bool,
        panel_w: f32,
        cx: &mut Context<JojoApp>,
    ) -> AnyElement {
        let disabled = app.session.is_busy() || app.task.is_some();
        let cta_tone = match app.theme {
            ThemeMode::Light => Tone::Navy,
            ThemeMode::Dark => Tone::Gold,
        };
        let input_entity = self.input.clone();
        let input_for_click = self.input.clone();
        let input_h = if short { 52.0 } else { 64.0 };
        let pad_x = if short { 12.0 } else { 14.0 };
        let pad_y = if short { 8.0 } else { 10.0 };

        div()
            .w(px(panel_w))
            .min_w(px(0.0))
            .flex_none()
            .overflow_hidden()
            .bg(p.surface_card)
            .border_t_1()
            .border_color(p.border_default)
            .px(px(pad_x))
            .py(px(pad_y))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .w(px((panel_w - pad_x * 2.0).max(0.0)))
                    .min_w(px(0.0))
                    .h(px(input_h))
                    .flex()
                    .flex_col()
                    .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        let composing = input_entity
                            .update(cx, |s, cx| s.marked_text_range(window, cx).is_some());
                        let ks = &ev.keystroke;
                        if should_submit_on_enter(
                            ks.key.as_str(),
                            ks.modifiers.shift,
                            ks.modifiers.control,
                            ks.modifiers.platform,
                            composing,
                        ) {
                            cx.stop_propagation();
                            let text = input_entity.read(cx).value().to_string();
                            let trimmed = text.trim().to_owned();
                            if !trimmed.is_empty() && !this.session.is_busy() && this.task.is_none()
                            {
                                input_entity.update(cx, |s, cx| s.set_value("", window, cx));
                                this.apply_action(
                                    PanelAction::SubmitChat(trimmed),
                                    Some(window),
                                    cx,
                                );
                            }
                        }
                    }))
                    .child(Input::new(&self.input).h(px(input_h)).disabled(disabled)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        jn_pill_button("chat-send", "★ 发送", cta_tone, p)
                            .when(disabled, |el| el.opacity(0.5))
                            .when(!disabled, |el| {
                                el.on_click(cx.listener(move |this, _, window, cx| {
                                    let text = input_for_click.read(cx).value().to_string();
                                    let trimmed = text.trim().to_owned();
                                    if !trimmed.is_empty() {
                                        input_for_click
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this.apply_action(
                                            PanelAction::SubmitChat(trimmed),
                                            Some(window),
                                            cx,
                                        );
                                    }
                                }))
                            }),
                    )
                    .when_some(app.session.notice.clone(), |el, notice| {
                        el.child(jn_tag(notice, Tone::Pink, p))
                    }),
            )
            .into_any_element()
    }

    /// 渲染审批弹窗（若无待审批项则返回 `None`）。
    pub fn render_approval_modal(
        &mut self,
        app: &JojoApp,
        p: &JnPalette,
        window: &mut Window,
        cx: &mut Context<JojoApp>,
    ) -> Option<AnyElement> {
        let dialog = app.session.pending_approval.as_ref()?;
        self.sync_from_app(app, window, cx);
        let request = dialog.request().clone();
        let editing = dialog.edit_buffer.is_some();
        let edit_error = dialog.edit_error.clone();
        let editor_entity = self.approval_edit.clone();

        let body: AnyElement =
            if editing {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(p.text_primary)
                            .child("编辑参数 JSON（提交后按编辑结果执行）："),
                    )
                    .child(Input::new(&self.approval_edit).h(px(180.0)))
                    .when_some(edit_error, |el, err| {
                        el.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.status_error)
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                jn_pill_button("approval-submit-edit", "提交编辑", Tone::Blue, p)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let text = editor_entity.read(cx).value().to_string();
                                        if let Some(d) = this.session.pending_approval.as_mut() {
                                            d.edit_buffer = Some(text);
                                        }
                                        this.session.submit_approval_edit();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                jn_pill_button("approval-exit-edit", "返回", Tone::Ghost, p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(d) = this.session.pending_approval.as_mut() {
                                            d.exit_edit();
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("approval-args-scroll")
                            .w_full()
                            .max_h(px(220.0))
                            .overflow_y_scroll()
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .bg(p.surface_subtle)
                            .border_1()
                            .border_color(p.border_default)
                            .text_size(px(12.5))
                            .text_color(p.text_primary)
                            .child(request.args.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                jn_pill_button("approval-approve", "批准", Tone::Blue, p).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.apply_action(
                                            PanelAction::ResolveApproval(Decision::Approve),
                                            Some(window),
                                            cx,
                                        );
                                    }),
                                ),
                            )
                            .child(
                                jn_pill_button("approval-session", "本次会话放行", Tone::Gold, p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.apply_action(
                                            PanelAction::ResolveApproval(Decision::ApproveSession),
                                            Some(window),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                jn_pill_button("approval-edit", "编辑参数", Tone::Ghost, p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(d) = this.session.pending_approval.as_mut() {
                                            d.enter_edit();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                jn_pill_button("approval-deny", "拒绝", Tone::Error, p).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.apply_action(
                                            PanelAction::ResolveApproval(Decision::Deny),
                                            Some(window),
                                            cx,
                                        );
                                    }),
                                ),
                            ),
                    )
                    .into_any_element()
            };

        Some(
            div()
                .id("approval-backdrop")
                .absolute()
                .inset_0()
                .bg(gpui::rgba(0x00_00_00_78))
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .child(
                    div()
                        .min_w(px(540.0))
                        .max_w(px(680.0))
                        .rounded(px(14.0))
                        .bg(p.surface_card)
                        .border_1()
                        .border_color(p.border_strong)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            jn_accent_card(p.brand_gold, p.border_strong, p)
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(jn_mark(24.0, p))
                                        .child(
                                            div()
                                                .text_size(px(18.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(p.text_primary)
                                                .child("★ 需要审批"),
                                        )
                                        .child(jn_tag(request.tool.clone(), Tone::Blue, p))
                                        .child(jn_tag(
                                            request.permission.as_str().to_owned(),
                                            Tone::Gold,
                                            p,
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(p.text_primary)
                                        .child(format!("目标：{}", request.target)),
                                ),
                        )
                        .child(body)
                        .child(
                            div().flex().child(
                                jn_small_pill_button(
                                    "approval-close-deny",
                                    "关闭（视为拒绝）",
                                    Tone::Ghost,
                                    p,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.apply_action(
                                            PanelAction::ResolveApproval(Decision::Deny),
                                            Some(window),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn render_hero_empty(p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    let white: gpui::Hsla = rgb(0xFF_FF_FF).into();
    let subtitle: gpui::Hsla = rgb(0xD2_DF_FF).into();

    div()
        .w_full()
        .rounded(px(16.0))
        .bg(p.surface_hero)
        .border_1()
        .border_color(p.border_strong)
        .px(px(24.0))
        .py(px(22.0))
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(jn_mark(36.0, p))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.brand_gold)
                                .child("★ STEEL BALL RUN · JOJO AGENT"),
                        )
                        .child(
                            div()
                                .text_size(px(18.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(white)
                                .child("从一道题开始，写出解答，再把思路讲清楚。"),
                        ),
                ),
        )
        .child(div().text_size(px(13.5)).text_color(subtitle).child(
            "在这里提问或查看工作区文件。选择作业后，可以跟做步骤、对比报告版本或练习讲解。",
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    jn_pill_button("hero-summary", "★ 总结当前工作区", Tone::Gold, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.apply_action(
                                PanelAction::SubmitChat("列出当前工作区文件并简述项目结构".into()),
                                Some(window),
                                cx,
                            );
                        }),
                    ),
                )
                .child(
                    jn_pill_button("hero-cargo", "读取 Cargo.toml", Tone::Blue, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.apply_action(
                                PanelAction::SubmitChat(
                                    "读取 Cargo.toml 并介绍各个 crate 的职责".into(),
                                ),
                                Some(window),
                                cx,
                            );
                        }),
                    ),
                )
                .child(
                    jn_pill_button("hero-toolchain", "测试工具链状态", Tone::Pink, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.apply_action(
                                PanelAction::SubmitChat(
                                    "用 shell 查看当前 git status 和系统环境".into(),
                                ),
                                Some(window),
                                cx,
                            );
                        }),
                    ),
                ),
        )
        .into_any_element()
}

fn render_tool_card(
    idx: usize,
    card: &ToolCard,
    expanded: bool,
    expanded_tools: Rc<RefCell<HashSet<String>>>,
    p: &JnPalette,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let (mark, accent, tone) = tool_status_meta(card.status, p);
    let long_output = card.output.lines().count() > 4;
    let card_id = card.id.clone();

    jn_accent_card(accent, p.border_default, p)
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(jn_tag(format!("{mark} {}", card.name), tone, p))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.text_secondary)
                        .child(card.args_summary.clone()),
                )
                .when_some(card.duration_ms, |el, ms| {
                    el.child(jn_tag(format!("{ms}ms"), Tone::Ghost, p))
                }),
        )
        .when(!card.output.is_empty(), |el| {
            let output_text = card.output.clone();
            el.child(
                div()
                    .w_full()
                    .rounded(px(6.0))
                    .bg(p.surface_subtle)
                    .px(px(8.0))
                    .py(px(6.0))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(long_output, |box_el| {
                        let toggle_label = if expanded {
                            "▾ 收起工具输出"
                        } else {
                            "▸ 查看工具输出"
                        };
                        let id_for_toggle = card_id.clone();
                        let set_for_toggle = Rc::clone(&expanded_tools);
                        box_el.child(
                            div()
                                .id(("tool-toggle", idx))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.text_secondary)
                                .cursor_pointer()
                                .hover(|s| s.text_color(p.text_primary))
                                .child(toggle_label)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let mut set = set_for_toggle.borrow_mut();
                                    if !set.remove(&id_for_toggle) {
                                        set.insert(id_for_toggle.clone());
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!long_output || expanded, |box_el| {
                        box_el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.text_primary)
                                .child(output_text),
                        )
                    }),
            )
        })
        .into_any_element()
}

/// 工具状态 → `(中文标记, 强调色, 色调)`。
pub fn tool_status_meta(status: ToolStatus, p: &JnPalette) -> (&'static str, gpui::Hsla, Tone) {
    match status {
        ToolStatus::Running => ("执行中", p.brand_gold, Tone::Gold),
        ToolStatus::Ok => ("完成", p.status_success, Tone::Success),
        ToolStatus::Error => ("出错", p.status_error, Tone::Error),
        ToolStatus::Denied => ("已拒绝", p.status_error, Tone::Error),
    }
}

/// 判断按键事件是否应触发聊天发送（`Enter` 无 Shift、`Ctrl/Cmd+Enter` 发送；IME 组合态绝不发送）。
pub fn should_submit_on_enter(
    key: &str,
    shift: bool,
    control: bool,
    platform: bool,
    ime_composing: bool,
) -> bool {
    if ime_composing || key != "enter" {
        return false;
    }
    !shift || control || platform
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_submit_respects_shift_modifiers_and_ime() {
        assert!(should_submit_on_enter("enter", false, false, false, false));
        assert!(!should_submit_on_enter("enter", true, false, false, false));
        assert!(should_submit_on_enter("enter", false, true, false, false));
        assert!(should_submit_on_enter("enter", false, false, true, false));
        assert!(should_submit_on_enter("enter", true, true, false, false));
        // 中文 IME 候选确认回车绝不误发
        assert!(!should_submit_on_enter("enter", false, false, false, true));
        assert!(!should_submit_on_enter("enter", false, true, false, true));
        assert!(!should_submit_on_enter("a", false, false, false, false));
    }

    #[test]
    fn tool_status_meta_maps_all_variants() {
        let p = JnPalette::light();
        assert_eq!(tool_status_meta(ToolStatus::Running, &p).0, "执行中");
        assert_eq!(tool_status_meta(ToolStatus::Ok, &p).0, "完成");
        assert_eq!(tool_status_meta(ToolStatus::Error, &p).0, "出错");
        assert_eq!(tool_status_meta(ToolStatus::Denied, &p).0, "已拒绝");
    }
}
