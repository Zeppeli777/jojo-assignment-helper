//! 设置面板（Johnny-Style GPUI 版：外观切换、模型与工作区信息、重载配置）。

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use jojo_app::Host;

use crate::app::JojoApp;
use crate::components::{jn_card, jn_pill_button, jn_tab};
use crate::panels::PanelAction;
use crate::theme::{JnPalette, ThemeMode, Tone};

/// 渲染完整设置面板（外观 + 模型与工作区 + 重载配置）。
#[allow(dead_code)] // 供 Phase 2C app.rs 接入
pub fn render(app: &JojoApp, p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    let busy = app.busy();
    let disable_reload = busy || app.shot.enabled();
    let rows = settings_rows(
        &app.host,
        &app.session.provider_label,
        &app.session.model_label,
    );

    div()
        .id("settings-scroll")
        .size_full()
        .overflow_y_scroll()
        .p(px(20.0))
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .text_size(px(21.0))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text_primary)
                .child("设置"),
        )
        .child(
            jn_card(p)
                .w_full()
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
                            jn_tab(
                                ("settings-theme", mode as usize),
                                label,
                                app.theme == mode,
                                p,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.apply_action(
                                        PanelAction::SetTheme(mode),
                                        Some(window),
                                        cx,
                                    );
                                },
                            ))
                        }),
                    ),
                ),
        )
        .child(
            jn_card(p)
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child("模型与工作区"),
                )
                .children(rows.into_iter().map(|(label, value)| {
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .w(px(104.0))
                                .flex_none()
                                .text_size(px(13.5))
                                .text_color(p.text_secondary)
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(13.5))
                                .text_color(p.text_primary)
                                .child(value),
                        )
                }))
                .child(div().w_full().h(px(1.0)).my_1().bg(p.border_default))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.text_secondary)
                        .child("修改 jojo.toml 或 JOJO_* 环境变量后可重载配置。当前会话将重置。"),
                )
                .child(
                    div().flex().items_center().gap_3().child(
                        jn_pill_button("settings-reload", "重读配置并重建会话", Tone::Navy, p)
                            .when(disable_reload, |el| el.opacity(0.5))
                            .when(!disable_reload, |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.apply_action(PanelAction::Reconfigure, Some(window), cx);
                                }))
                            }),
                    ),
                )
                .when_some(app.session.notice.clone(), |el, notice| {
                    el.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(p.text_secondary)
                            .child(notice),
                    )
                }),
        )
        .into_any_element()
}

/// 构造设置页 8 行展示数据（7 项原参数 + 工作区路径）。
#[allow(dead_code)] // 供 Phase 2C app.rs 及单元测试使用
pub fn settings_rows(
    host: &Host,
    provider_label: &str,
    model_label: &str,
) -> Vec<(&'static str, String)> {
    let cfg = host.config();
    let endpoint = if cfg.provider_name() == "mock" {
        "离线运行".to_owned()
    } else {
        cfg.base_url_or_default()
    };
    let cap = cfg.mastery_max_followups().unwrap_or(5);
    vec![
        ("提供方", provider_label.to_owned()),
        ("模型", model_label.to_owned()),
        ("服务地址", endpoint),
        ("命令行", cfg.shell_backend().as_str().to_owned()),
        (
            "作业流水线",
            cfg.workflow_path().unwrap_or("内置默认流水线").to_owned(),
        ),
        (
            "工具自动批准",
            if cfg.auto_approve() {
                "开启"
            } else {
                "关闭"
            }
            .to_owned(),
        ),
        (
            "费曼追问上限",
            if cap == 0 {
                "不限".to_owned()
            } else {
                format!("每个概念 {cap} 次")
            },
        ),
        ("工作区", host.workspace().display().to_string()),
    ]
}

/// 兼容 Foundation `app.rs` 当前调用签名（Phase 2C 可直接切换为 `settings::render(self, &p, cx)`）。
pub fn render_stub(p: &JnPalette) -> AnyElement {
    jn_card(p)
        .m_4()
        .child("设置面板已就绪，待 Phase 2C 在 app.rs 接入 settings::render。")
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_llm::MockProvider;

    #[test]
    fn settings_rows_include_all_seven_fields_plus_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let host = Host::offline(dir.path(), MockProvider::new("mock"));
        let rows = settings_rows(&host, "mock", "offline");
        let labels: Vec<_> = rows.iter().map(|(l, _)| *l).collect();
        assert_eq!(
            labels,
            vec![
                "提供方",
                "模型",
                "服务地址",
                "命令行",
                "作业流水线",
                "工具自动批准",
                "费曼追问上限",
                "工作区",
            ]
        );
        assert_eq!(rows[2].1, "离线运行");
        assert!(rows[7].1.contains(&dir.path().display().to_string()));
    }
}
