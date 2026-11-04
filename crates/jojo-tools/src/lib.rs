//! jojo-tools：内置工具集（PLAN.md M1-4）。
//!
//! - `read` / `write` / `patch`：fs 三件套（行号读取 / 覆盖写 / 精确替换）
//! - `shell`：Git Bash + PowerShell 双实现（默认 Git Bash，S3），UTF-8 读取 +
//!   工具层转码、超时 kill、输出截断
//! - `search`：ignore crate 内容搜索（尊重 .gitignore）
//! - `web_fetch`：URL 抓取 + HTML 转文本（Q8）
//!
//! 每个工具标注 Permission，由 jojo-kernel 的 ToolRegistry 按角色挂载子集；
//! md & docx 导出随 mastery 模块（M3）落地。

mod patch;
mod read;
mod search;
mod search_provider;
mod shell;
mod util;
mod web_fetch;
mod web_search;
mod write;

pub use patch::PatchTool;
pub use read::ReadTool;
pub use search::SearchTool;
pub use search_provider::{
    DuckDuckGoProvider, MultiSearchProvider, SearchError, SearchProvider, SearchResult,
    SearxNGProvider, WikipediaProvider, parse_ddg_html,
};
pub use shell::{ShellBackend, ShellTool};
pub use util::{decode_shell_output, html_to_text, truncate_with_marker};
pub use web_fetch::WebFetchTool;
pub use web_search::WebSearchTool;
pub use write::WriteTool;

use jojo_kernel::ToolRegistry;

/// 注册全部内置工具（shell 后端可配置，默认 Git Bash）。
/// `web_search` 默认挂免 key 搜索链（DuckDuckGo → Wikipedia，MultiSearchProvider）。
pub fn default_registry(shell_backend: ShellBackend) -> ToolRegistry {
    let mut r = ToolRegistry::new();
    r.add(ReadTool::new())
        .add(WriteTool::new())
        .add(PatchTool::new())
        .add(ShellTool::new(shell_backend))
        .add(SearchTool::new())
        .add(WebFetchTool::new())
        .add(WebSearchTool::new(std::sync::Arc::new(
            MultiSearchProvider::keyless(),
        )));
    r
}
