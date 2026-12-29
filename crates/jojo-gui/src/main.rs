//! jojo-gui 入口：桌面窗口（egui/eframe）。
//!
//! 与 CLI/TUI 完全共用 `jojo-app::Host`：这里只负责开窗、装字体、跑事件循环。

mod app;
mod bridge;
mod panels;
mod shot;
#[cfg(test)]
mod tests;
mod theme;
mod views;

fn main() -> eframe::Result {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let shot = shot::ShotHook::from_env();
    let (host, _workspace) = if shot.enabled() {
        let (host, dir) = shot::demo::workspace().map_err(app_error)?;
        (host, Some(dir))
    } else {
        (
            jojo_app::Host::from_cwd(jojo_app::Config::load()).map_err(app_error)?,
            None,
        )
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(shot.window_size())
            .with_active(!shot.enabled())
            .with_min_inner_size([760.0, 480.0])
            .with_title("jojo"),
        ..Default::default()
    };

    let failure = shot.failure.clone();
    eframe::run_native(
        "jojo",
        options,
        Box::new(move |cc| Ok(Box::new(app::JojoApp::new(cc, host, shot)))),
    )?;
    if let Some(error) = failure.lock().unwrap().take() {
        return Err(app_error(anyhow::anyhow!(error)));
    }
    Ok(())
}

fn app_error(e: anyhow::Error) -> eframe::Error {
    eframe::Error::AppCreation(Box::new(std::io::Error::other(format!("{e:#}"))))
}

/// 工具参数摘要（单行、截断；委托给 `jojo-app::summarize_args`）。
#[cfg(test)]
pub(crate) fn summarize_args(args: &str) -> String {
    jojo_app::summarize_args(args, 100)
}
