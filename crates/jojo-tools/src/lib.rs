//! jojo-tools：内置工具集（PLAN.md M1-4）。
//!
//! - `read` / `write` / `patch`：fs 三件套（行号读取 / 覆盖写 / 精确替换）
//! - `shell`：Git Bash + PowerShell 双实现（默认 Git Bash，S3），UTF-8 读取 +
//!   工具层转码、超时 kill、输出截断
//! - `search`：ignore crate 内容搜索（尊重 .gitignore）
//! - `web_fetch`：URL 抓取 + HTML 转文本（Q8）
//! - `gui`：computer-use 工具集（M4：screenshot/mouse_click/type_text/key_press/ui_read，
//!   `Permission::Gui` 第四权限级；后端 trait 化，测试走录制回放替身）
//!
//! 每个工具标注 Permission，由 jojo-kernel 的 ToolRegistry 按角色挂载子集；
//! Markdown → Word 导出仅由前端显式请求，不注册为模型工具。

mod annotate;
pub mod docx;
mod gui;
mod patch;
mod read;
mod search;
mod search_provider;
mod shell;
pub mod teach;
mod util;
mod vault;
mod web_fetch;
mod web_search;
mod write;

pub use annotate::{
    AnnotateError, Annotation, CYAN, Color, INK, RED, WHITE, YELLOW, annotate_png, demo_annotations,
};
pub use gui::session::{
    ComputerUseConfig, ComputerUseSession, SessionError, StepRecord, StepSink,
    VISION_SYSTEM_TEMPLATE, base64_encode,
};
pub use gui::testing::{RecordingInputBackend, ScriptedScreenCapture, StubUiReader};
pub use gui::{
    CapturedScreen, GuiAction, GuiError, InputBackend, KeyPressTool, MouseButton, MouseClickTool,
    ScreenCapture, ScreenshotTool, TypeTextTool, UiNode, UiReadTool, UiReader,
    default_input_backend, default_screen_capture, default_ui_reader, gui_tools, parse_action,
};
pub use patch::PatchTool;
pub use read::ReadTool;
pub use search::SearchTool;
pub use search_provider::{
    DuckDuckGoProvider, MultiSearchProvider, SearchError, SearchProvider, SearchResult,
    SearxNGProvider, WikipediaProvider, parse_ddg_html,
};
pub use shell::{ShellBackend, ShellTool, resolve_git_bash};
pub use teach::{
    TEACH_PROGRESS_ARTIFACT, TEACH_RECORD_ARTIFACT, TeachError, TeachIO, TeachProgress,
    TeachSession, TeachStep, load_progress, parse_steps, save_progress,
};
pub use util::{decode_shell_output, html_to_text, truncate_head_tail, truncate_with_marker};
pub use vault::VaultListTool;
pub use web_fetch::WebFetchTool;
pub use web_search::WebSearchTool;
pub use write::WriteTool;

use std::sync::Arc;

use jojo_kernel::{ToolRegistry, Vault};

/// 注册全部内置工具（shell 后端可配置，默认 Git Bash；默认挂载空 Vault 的 `vault_list`）。
/// `web_search` 默认挂免 key 搜索链（DuckDuckGo → Wikipedia，MultiSearchProvider）。
pub fn default_registry(shell_backend: ShellBackend) -> ToolRegistry {
    default_registry_with_vault(shell_backend, Arc::new(Vault::empty()))
}

/// 注册全部内置工具并注入指定 [`Vault`]（供 `Host` 统一装配）。
pub fn default_registry_with_vault(shell_backend: ShellBackend, vault: Arc<Vault>) -> ToolRegistry {
    let mut r = ToolRegistry::new();
    r.add(ReadTool::new())
        .add(WriteTool::new())
        .add(PatchTool::new())
        .add(ShellTool::new(shell_backend))
        .add(SearchTool::new())
        .add(WebFetchTool::new())
        .add(WebSearchTool::new(Arc::new(MultiSearchProvider::keyless())))
        .add(VaultListTool::new(vault));
    r
}
