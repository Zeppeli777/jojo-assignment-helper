//! jojo-gui 入口：桌面窗口（egui/eframe）。
//!
//! 与 CLI/TUI 完全共用 `jojo-app::Host`：这里只负责开窗、装字体、跑事件循环。

mod app;
mod bridge;
mod shot;
#[cfg(test)]
mod tests;
mod theme;

fn main() -> eframe::Result {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let config = jojo_app::Config::load();
    let host = jojo_app::Host::from_cwd(config)
        .map_err(|e| eframe::Error::AppCreation(Box::new(std::io::Error::other(e.to_string()))))?;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([760.0, 480.0])
            .with_title("jojo"),
        ..Default::default()
    };

    eframe::run_native(
        "jojo",
        options,
        Box::new(move |cc| Ok(Box::new(app::JojoApp::new(cc, host)))),
    )
}

/// 工具参数摘要（单行、截断），工具卡片用。
pub(crate) fn summarize_args(args: &str) -> String {
    let compact: String = args
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(100)
        .collect();
    if args.chars().count() > 100 {
        format!("{compact}…")
    } else {
        compact
    }
}
