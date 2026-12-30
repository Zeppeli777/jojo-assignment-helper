//! CLI 子命令定义与分发入口。
//!
//! 子模块划分：
//! - [`chat`]：`ask` 单次问答、`chat` 纯对话 / 工具 Agent REPL；
//! - [`tui`]：`tui` ratatui 终端前端；
//! - [`run`]：`run` / `resume` / `artifacts` 作业流水线与工件浏览；
//! - [`mastery`]：`mastery start` 费曼教练与概念掌握；
//! - [`teach`]：`teach start|replay` 手把手教学；
//! - [`vault`]：`vault` 本地加密变量库管理；
//! - [`common`]：共用参数覆盖与 CLI 审批器。

mod chat;
mod common;
mod mastery;
mod run;
mod teach;
mod tui;
mod vault;

use anyhow::Result;
use clap::{Parser, Subcommand};
use jojo_app::Config;

use mastery::MasteryCmd;
use run::ArtifactsCmd;
use teach::TeachCmd;
use vault::VaultCmd;

#[derive(Parser)]
#[command(
    name = "jojo",
    version,
    about = "既能替你写作业，又能教你掌握作业的 Rust Agent 内核"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// 本机离线 REST / WebSocket 服务（仅 MockProvider，不加载配置或凭据）
    Serve {
        /// 仅允许回环地址，例如 127.0.0.1:8787
        #[arg(long, default_value = jojo_server::DEFAULT_BIND)]
        bind: std::net::SocketAddr,
    },
    /// 单次问答（默认启用工具 + 流式输出，用完即走）
    Ask {
        /// 要问或要做的任务
        #[arg(required = true)]
        prompt: Vec<String>,
        /// LLM 后端：mock | magpie | openai | anthropic
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
        /// API 地址前缀（包含 /v1）
        #[arg(long)]
        base_url: Option<String>,
        /// system prompt
        #[arg(long)]
        system: Option<String>,
        #[arg(long)]
        max_tokens: Option<u32>,
        #[arg(long)]
        temperature: Option<f32>,
        /// 关闭工具，仅纯对话
        #[arg(long)]
        no_tools: bool,
        /// 自动放行非只读工具（黑名单仍硬拦）
        #[arg(short = 'y', long)]
        yes: bool,
        /// shell 工具后端：git-bash（默认）| powershell
        #[arg(long)]
        shell_backend: Option<String>,
    },

    /// 交互式对话 REPL（默认启用工具 + 多轮记忆 + 流式输出）
    Chat {
        /// LLM 后端：mock | magpie | openai | anthropic
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
        /// API 地址前缀（包含 /v1）
        #[arg(long)]
        base_url: Option<String>,
        /// system prompt
        #[arg(long)]
        system: Option<String>,
        #[arg(long)]
        max_tokens: Option<u32>,
        #[arg(long)]
        temperature: Option<f32>,
        /// mock 后端打字机效果的每分片延迟（毫秒，0 = 无延迟）
        #[arg(long, default_value_t = 20)]
        mock_chunk_delay_ms: u64,
        /// 兼容旧参数（默认已启用工具）
        #[arg(long, hide = true)]
        tools: bool,
        /// 关闭工具，仅纯对话
        #[arg(long)]
        no_tools: bool,
        /// 自动放行非只读工具（黑名单仍硬拦）
        #[arg(short = 'y', long)]
        yes: bool,
        /// shell 工具后端：git-bash（默认）| powershell
        #[arg(long)]
        shell_backend: Option<String>,
    },

    /// ratatui TUI 前端（会话流 / 工具卡片 / 审批弹窗）
    Tui {
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        system: Option<String>,
        #[arg(long)]
        shell_backend: Option<String>,
        /// 自动放行非只读工具（黑名单仍硬拦）
        #[arg(short = 'y', long)]
        yes: bool,
    },

    /// 跑作业流水线（默认 3 步：plan→solve→review；--fast 单步直出）
    Run {
        /// assignment.md 路径（`-` 读 stdin）
        assignment: String,
        /// 作业 id（缺省取文件名去扩展名）
        #[arg(long)]
        id: Option<String>,
        /// 作业标题（缺省取首行或文件名）
        #[arg(long)]
        title: Option<String>,
        /// 自定义 workflow YAML（缺省用内置默认流水线）
        #[arg(long)]
        workflow: Option<String>,
        /// goal 模式：自动推进全部节点，仅保留归档终检（Q9）
        #[arg(long)]
        goal: bool,
        /// 极速单步模式（1 次 LLM 调用直接出 report）
        #[arg(long)]
        fast: bool,
        /// 自动放行工具与卡点（黑名单仍硬拦）
        #[arg(short = 'y', long)]
        yes: bool,
        /// LLM 后端：mock | magpie | openai | anthropic
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
        /// API 地址前缀（包含 /v1）
        #[arg(long)]
        base_url: Option<String>,
    },

    /// 恢复暂停的作业（状态在 .jojo/assignments/<id>/，断点即文件）
    Resume {
        id: String,
        /// 初次运行时使用的自定义 workflow YAML
        #[arg(long)]
        workflow: Option<String>,
        /// goal 模式（Q9）
        #[arg(long)]
        goal: bool,
        /// 自动放行工具与卡点（黑名单仍硬拦）
        #[arg(short = 'y', long)]
        yes: bool,
        /// LLM 后端：mock | magpie | openai | anthropic
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
        /// API 地址前缀（包含 /v1）
        #[arg(long)]
        base_url: Option<String>,
    },

    /// 工件浏览（.jojo/assignments/<id>/artifacts/）
    Artifacts {
        #[command(subcommand)]
        cmd: ArtifactsCmd,
    },

    /// mastery：掌握作业（概念抽取 → 费曼教练 → 概念卡 → 掌握度报告）
    Mastery {
        #[command(subcommand)]
        cmd: MasteryCmd,
    },

    /// teach：手把手教学（agent 演示 → 你跟做 → 校验 → 下一步）
    Teach {
        #[command(subcommand)]
        cmd: TeachCmd,
    },

    /// vault：本地个人资料与网站凭证脱敏库（AES-256-GCM 加密 + 系统凭据库托管密钥）
    Vault {
        #[command(subcommand)]
        cmd: VaultCmd,
    },
}

/// 解析命令行参数并分发执行对应子命令。
pub async fn dispatch() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Serve { bind } => {
            let listener = jojo_server::bind(bind).await?;
            let host = jojo_app::Host::offline(
                std::env::current_dir()?,
                // 回显会包含上游工件，合并瞬时分片，避免一次普通修订就挤满事件总线。
                jojo_llm::MockProvider::new("mock").chunk_size(128),
            );
            println!(
                "jojo serve · http://{} · 本机离线 Mock，未启用身份验证",
                listener.local_addr()?
            );
            jojo_server::serve(listener, jojo_server::router(host)).await?;
            Ok(())
        }
        Command::Ask {
            prompt,
            provider,
            model,
            base_url,
            system,
            max_tokens,
            temperature,
            no_tools,
            yes,
            shell_backend,
        } => {
            let mut cfg = Config::load_for(provider, model, base_url);
            if let Some(s) = system {
                cfg.system = Some(s);
            }
            if let Some(b) = shell_backend {
                cfg.shell_backend = Some(b);
            }
            if yes {
                cfg.auto_approve = Some(true);
            }
            chat::ask_once(&cfg, &prompt.join(" "), !no_tools, max_tokens, temperature).await
        }
        Command::Chat {
            provider,
            model,
            base_url,
            system,
            max_tokens,
            temperature,
            mock_chunk_delay_ms,
            tools: _,
            no_tools,
            yes,
            shell_backend,
        } => {
            let mut cfg = Config::load_for(provider, model, base_url);
            // CLI 参数 > 环境变量 > 配置文件
            if let Some(s) = system {
                cfg.system = Some(s);
            }
            if let Some(b) = shell_backend {
                cfg.shell_backend = Some(b);
            }
            if yes {
                cfg.auto_approve = Some(true);
            }
            if no_tools {
                chat::chat_repl(&cfg, max_tokens, temperature, mock_chunk_delay_ms).await
            } else {
                chat::agent_repl(&cfg, max_tokens, temperature).await
            }
        }
        Command::Tui {
            provider,
            model,
            base_url,
            system,
            shell_backend,
            yes,
        } => {
            let mut cfg = Config::load_for(provider, model, base_url);
            if let Some(s) = system {
                cfg.system = Some(s);
            }
            if let Some(b) = shell_backend {
                cfg.shell_backend = Some(b);
            }
            if yes {
                cfg.auto_approve = Some(true);
            }
            tui::run_tui(&cfg).await
        }
        Command::Run {
            assignment,
            id,
            title,
            workflow,
            goal,
            fast,
            yes,
            provider,
            model,
            base_url,
        } => {
            let mut cfg = Config::load_for(provider, model, base_url);
            if let Some(w) = workflow {
                cfg.workflow = Some(w);
            }
            run::run_workflow(&cfg, &assignment, id, title, goal, fast, yes).await
        }
        Command::Resume {
            id,
            workflow,
            goal,
            yes,
            provider,
            model,
            base_url,
        } => {
            let mut cfg = Config::load_for(provider, model, base_url);
            if let Some(w) = workflow {
                cfg.workflow = Some(w);
            }
            run::resume_workflow(&cfg, &id, goal, yes).await
        }
        Command::Artifacts { cmd } => run::artifacts_cmd(cmd).await,
        Command::Mastery { cmd } => match cmd {
            MasteryCmd::Start {
                id,
                max_followups,
                reextract,
                provider,
                model,
            } => {
                let cfg = Config::load_for(provider, model, None);
                mastery::mastery_start(&cfg, &id, max_followups, reextract).await
            }
        },
        Command::Teach { cmd } => match cmd {
            TeachCmd::Start {
                id,
                steps_file,
                max_demo_steps,
                no_annotate,
                provider,
                model,
            } => {
                let cfg = Config::load_for(provider, model, None);
                teach::teach(
                    &cfg,
                    &id,
                    steps_file.as_deref(),
                    max_demo_steps,
                    !no_annotate,
                )
                .await
            }
            TeachCmd::Replay { id } => teach::teach_replay(&Config::load(), &id).await,
        },
        Command::Vault { cmd } => vault::vault_cmd(cmd),
    }
}
