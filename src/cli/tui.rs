//! `jojo tui` 子命令：启动 ratatui 终端前端。

use anyhow::Result;
use jojo_app::{Config, Host};
use jojo_kernel::react::ReActConfig;
use tracing::info;

pub async fn run_tui(cfg: &Config) -> Result<()> {
    let host = Host::from_cwd(cfg.clone())?;
    let provider = host.provider()?;
    let model = host.model();
    let registry = host.tools();
    let system_prompt = cfg
        .system
        .clone()
        .unwrap_or_else(|| host.system_prompt_for_tools(&registry, 12));
    let backend = cfg.shell_backend();

    info!(provider = %cfg.provider_name(), model = %model, shell = backend.as_str(), "启动 TUI");
    jojo_tui::run_tui(move |approver, bus| {
        let react_cfg = ReActConfig::new(model)
            .system_prompt(system_prompt)
            .max_steps(12);
        host.chat_agent_with_config(provider, react_cfg, registry, Box::new(approver), bus)
            .expect("装配 TUI agent 失败")
    })
    .await
}
