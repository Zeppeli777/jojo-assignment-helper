//! 设置面板（Johnny-Style GPUI 版：外观切换、模型与工作区配置、脱敏资料与凭证库）。

pub mod model;
pub mod vault;

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::app::JojoApp;
use crate::components::{jn_card, jn_tab};
use crate::panels::PanelAction;
use crate::theme::{JnPalette, ThemeMode};

/// 设置面板局部状态。
#[derive(Default)]
pub struct SettingsState {
    pub model: model::ModelWorkspaceState,
    pub vault: vault::VaultSettingsState,
}

/// 渲染完整设置面板（外观 + 模型与工作区 + 脱敏资料与凭证）。
pub fn render(
    app: &mut JojoApp,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    if !app.settings.vault.loaded {
        let v = app.host.vault();
        app.settings.vault.refresh(&v);
    }

    let theme = app.theme;
    let model_card = model::render_model_card(app, p, window, cx);
    let vault_card = vault::render_vault_card(app, p, window, cx);

    div()
        .id("settings-scroll")
        .size_full()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .p(px(20.0))
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex_none()
                .text_size(px(21.0))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text_primary)
                .child("设置"),
        )
        .child(
            jn_card(p)
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child("外观"),
                )
                .child(
                    div().flex().items_center().gap_2().children(
                        [
                            (ThemeMode::Light, "浅色纸白"),
                            (ThemeMode::Dark, "午夜靛蓝"),
                        ]
                        .into_iter()
                        .map(|(mode, label)| {
                            jn_tab(("settings-theme", mode as usize), label, theme == mode, p)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_action(
                                        PanelAction::SetTheme(mode),
                                        Some(window),
                                        cx,
                                    );
                                }))
                        }),
                    ),
                ),
        )
        .child(model_card)
        .child(vault_card)
        .into_any_element()
}
