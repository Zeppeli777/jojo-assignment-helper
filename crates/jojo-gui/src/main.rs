//! jojo-gui 入口：桌面窗口（GPUI）。
//!
//! 与 CLI/TUI 完全共用 `jojo-app::Host`：这里只负责开窗、初始化组件库与运行事件循环。

mod app;
mod bridge;
mod components;
mod panels;
mod shot;
#[cfg(test)]
mod tests;
mod theme;

use gpui::{App, AppContext as _, Application, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;

fn main() -> anyhow::Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let shot = shot::ShotHook::from_env();
    let (host, _workspace) = if shot.enabled() {
        let (host, dir) = shot::demo::workspace()?;
        (host, Some(dir))
    } else {
        (
            jojo_app::Host::from_config_or_cwd(jojo_app::Config::load())?,
            None,
        )
    };

    let [w, h] = shot.window_size();
    let active = !shot.enabled();
    let failure = shot.failure.clone();
    let failure_cb = failure.clone();

    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.), px(480.))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("jojo".into()),
                    ..Default::default()
                }),
                focus: active,
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| app::JojoApp::new(host, shot, window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        );
        if let Err(err) = result {
            tracing::error!("打开窗口失败：{err:#}");
            *failure_cb.lock().unwrap() = Some(format!("{err:#}"));
            cx.quit();
        }
    });

    if let Some(error) = failure.lock().unwrap().take() {
        anyhow::bail!(error);
    }
    Ok(())
}

/// 工具参数摘要（单行、截断；委托给 `jojo-app::summarize_args`）。
#[cfg(test)]
pub(crate) fn summarize_args(args: &str) -> String {
    jojo_app::summarize_args(args, 100)
}
