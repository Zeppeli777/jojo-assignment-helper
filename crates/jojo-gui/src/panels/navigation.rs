//! 顶栏与侧栏导航占位 stub（Phase 2B Author A 实现）。

use gpui::{
    AnyElement, Context, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, div, px,
};

use crate::app::JojoApp;
use crate::components::{jn_mark, jn_small_pill_button, jn_tab, jn_tag};
use crate::panels::Panel;
use crate::theme::{JnPalette, ThemeMode, Tone};

/// 基础顶栏（供 Foundation 验收启动与主题切换，Phase 2B Author A 可完整替换）。
pub fn render_top_bar(app: &JojoApp, p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    let toggle_label = if app.theme == ThemeMode::Light {
        "深色"
    } else {
        "浅色"
    };
    let model_label = format!(
        "{}  ·  {}",
        app.session.provider_label, app.session.model_label
    );

    div()
        .w_full()
        .h(px(54.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .px(px(18.0))
        .bg(p.surface_card)
        .border_b_1()
        .border_color(p.border_default)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(jn_mark(30.0, p))
                .child(
                    div()
                        .text_size(px(20.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child("jojo"),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.text_secondary)
                        .child("作业工作台"),
                )
                .child(jn_tag(model_label, Tone::Ghost, p)),
        )
        .child(div().flex().items_center().gap_2().child(
            jn_small_pill_button("theme-toggle", toggle_label, Tone::Ghost, p).on_click(
                cx.listener(|this, _, window, cx| {
                    this.set_theme(this.theme.toggle(), Some(window), cx);
                }),
            ),
        ))
        .into_any_element()
}

/// 基础侧栏（供 Foundation 验收面板切换，Phase 2B Author A 可完整替换）。
pub fn render_sidebar(app: &JojoApp, p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    div()
        .w(px(204.0))
        .h_full()
        .flex()
        .flex_none()
        .flex_col()
        .gap_2()
        .p_3()
        .bg(p.surface_subtle)
        .border_r_1()
        .border_color(p.border_default)
        .children(Panel::ALL.into_iter().map(|panel| {
            jn_tab(
                ("nav", panel as usize),
                panel.title(),
                app.panel == panel,
                p,
            )
            .w_full()
            .justify_start()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.panel = panel;
                cx.notify();
            }))
        }))
        .into_any_element()
}
