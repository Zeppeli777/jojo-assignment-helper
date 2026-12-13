//! jojo 二进制入口。
//!
//! - M0：`jojo chat` —— 读一行 → 流式打字机输出（PLAN.md M0-5）：
//!   `--provider mock|openai`；key/base_url 走环境变量（`JOJO_*`）+ `jojo.toml`；
//!   界面常显本会话 token 累计用量，用户自行决定何时终止（Q7：不做熔断）。
//! - M1：`jojo chat --tools` —— ReAct agent + 内置工具 + CLI 审批（y/n/e）；
//!   `jojo tui` —— ratatui 前端（会话流 / 工具卡片 / 审批弹窗 y/n/edit）。

mod mastery_cli;
mod teach_cli;
mod vault_cli;
mod workflow_cli;

use std::io::{BufRead, Write};

use anyhow::{Context, Result};
use async_trait::async_trait;
use clap::{Parser, Subcommand};
use futures::StreamExt;
use jojo_kernel::approval::{ApprovalRequest, Approver, Decision};
use jojo_kernel::react::{AgentEvent, EventBus, ReActAgent, ReActConfig};
use jojo_llm::{ChatRequest, Message, Provider, StreamEvent, Usage};
use tracing::info;

use crate::mastery_cli::mastery_start;
use crate::teach_cli::{teach, teach_replay};
use crate::vault_cli::{VaultCmd, vault_cmd};
use crate::workflow_cli::{artifacts_cmd, resume_workflow, run_workflow};
use jojo_app::{Config, Host, build_provider};

#[derive(Parser)]
#[command(
    name = "jojo",
    version,
    about = "既能替你写作业，又能教你掌握作业的 Rust Agent 内核"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 单次问答（默认启用工具 + 流式输出，用完即走）
    Ask {
        /// 要问或要做的任务
        #[arg(required = true)]
        prompt: Vec<String>,
        /// LLM 后端：mock | magpie | openai
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
        /// OpenAI 兼容 base_url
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
        /// LLM 后端：mock | magpie | openai
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
        /// OpenAI 兼容 base_url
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
        /// LLM 后端：mock | magpie | openai
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
        /// OpenAI 兼容 base_url
        #[arg(long)]
        base_url: Option<String>,
    },

    /// 恢复暂停的作业（状态在 .jojo/assignments/<id>/，断点即文件）
    Resume {
        id: String,
        /// goal 模式（Q9）
        #[arg(long)]
        goal: bool,
        /// 自动放行工具与卡点（黑名单仍硬拦）
        #[arg(short = 'y', long)]
        yes: bool,
        /// LLM 后端：mock | magpie | openai
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
        /// OpenAI 兼容 base_url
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

#[derive(Subcommand)]
enum TeachCmd {
    /// 对已归档作业开一场手把手教学
    Start {
        id: String,
        /// markdown 步骤文件（编号列表；缺省从 plan/analysis 工件解析）
        #[arg(long)]
        steps_file: Option<String>,
        /// 单步演示的最大视觉回路步数（默认 20）
        #[arg(long)]
        max_demo_steps: Option<usize>,
        /// 截图不加教学标注（红圈/虚拟光标/轨迹），只留原图
        #[arg(long)]
        no_annotate: bool,
        /// LLM 后端：mock | openai
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
    },
    /// 回放教学过程（教学记录 + 截图清单）
    Replay { id: String },
}

#[derive(Subcommand)]
enum MasteryCmd {
    /// 对已归档作业开一场费曼会话
    Start {
        id: String,
        /// 每个概念的追问上限（S4：默认 5，0 = 不限）
        #[arg(long)]
        max_followups: Option<usize>,
        /// 强制重新抽取概念（忽略已存清单）
        #[arg(long)]
        reextract: bool,
        /// LLM 后端：mock | openai
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
    },
}

#[derive(Subcommand)]
enum ArtifactsCmd {
    /// 列出全部作业，或某作业的工件
    Ls {
        /// 作业 id（缺省列出全部作业）
        id: Option<String>,
    },
    /// 打印工件内容（最新版，或指定文件名）
    Show {
        id: String,
        /// 工件逻辑名（analysis）或文件名（01-analysis.md）
        artifact: String,
    },
    /// 对比工件的相邻版本
    Diff {
        id: String,
        /// 工件逻辑名（analysis）
        name: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    let cli = Cli::parse();
    match cli.command {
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
            let mut cfg = Config::load();
            apply_provider_overrides(&mut cfg, provider, model, base_url);
            if let Some(s) = system {
                cfg.system = Some(s);
            }
            if let Some(b) = shell_backend {
                cfg.shell_backend = Some(b);
            }
            if yes {
                cfg.auto_approve = Some(true);
            }
            ask_once(&cfg, &prompt.join(" "), !no_tools, max_tokens, temperature).await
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
            let mut cfg = Config::load();
            // CLI 参数 > 环境变量 > 配置文件
            apply_provider_overrides(&mut cfg, provider, model, base_url);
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
                chat_repl(&cfg, max_tokens, temperature, mock_chunk_delay_ms).await
            } else {
                agent_repl(&cfg, max_tokens, temperature).await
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
            let mut cfg = Config::load();
            apply_provider_overrides(&mut cfg, provider, model, base_url);
            if let Some(s) = system {
                cfg.system = Some(s);
            }
            if let Some(b) = shell_backend {
                cfg.shell_backend = Some(b);
            }
            if yes {
                cfg.auto_approve = Some(true);
            }
            run_tui(&cfg).await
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
            let mut cfg = Config::load();
            if let Some(w) = workflow {
                cfg.workflow = Some(w);
            }
            apply_provider_overrides(&mut cfg, provider, model, base_url);
            run_workflow(&cfg, &assignment, id, title, goal, fast, yes).await
        }
        Command::Resume {
            id,
            goal,
            yes,
            provider,
            model,
            base_url,
        } => {
            let mut cfg = Config::load();
            apply_provider_overrides(&mut cfg, provider, model, base_url);
            resume_workflow(&cfg, &id, goal, yes).await
        }
        Command::Artifacts { cmd } => {
            let cfg = Config::load();
            artifacts_cmd(&cfg, cmd).await
        }
        Command::Mastery { cmd } => {
            let mut cfg = Config::load();
            match cmd {
                MasteryCmd::Start {
                    id,
                    max_followups,
                    reextract,
                    provider,
                    model,
                } => {
                    apply_provider_overrides(&mut cfg, provider, model, None);
                    mastery_start(&cfg, &id, max_followups, reextract).await
                }
            }
        }
        Command::Teach { cmd } => {
            let mut cfg = Config::load();
            match cmd {
                TeachCmd::Start {
                    id,
                    steps_file,
                    max_demo_steps,
                    no_annotate,
                    provider,
                    model,
                } => {
                    apply_provider_overrides(&mut cfg, provider, model, None);
                    teach(
                        &cfg,
                        &id,
                        steps_file.as_deref(),
                        max_demo_steps,
                        !no_annotate,
                    )
                    .await
                }
                TeachCmd::Replay { id } => teach_replay(&cfg, &id).await,
            }
        }
        Command::Vault { cmd } => vault_cmd(cmd),
    }
}

/// CLI 的 provider 三件套覆盖（chat/tui/run/resume 共用）。
fn apply_provider_overrides(
    cfg: &mut Config,
    provider: Option<String>,
    model: Option<String>,
    base_url: Option<String>,
) {
    if let Some(p) = provider {
        cfg.provider = Some(p);
    }
    if let Some(m) = model {
        cfg.model = Some(m);
    }
    if let Some(u) = base_url {
        cfg.base_url = Some(u);
    }
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    // RUST_LOG 未设置时默认 info：重试/请求概况可见；debug 可看请求细节
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
}

// ---------------------------------------------------------------- provider 装配

// ---------------------------------------------------------------- M0：纯对话 REPL

async fn chat_repl(
    cfg: &Config,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    mock_chunk_delay_ms: u64,
) -> Result<()> {
    let provider_name = cfg.provider_name().to_string();
    let provider = build_provider(cfg, mock_chunk_delay_ms)?;
    let model = cfg.model_or_default();
    info!(provider = %provider_name, model = %model, "启动 chat REPL");

    println!("jojo chat --no-tools — provider={provider_name} model={model}");
    if provider_name == "openai" || provider_name == "magpie" {
        println!("端点: {}", cfg.base_url_or_default());
    }
    println!("输入消息开始对话；/help 查看命令，Ctrl+D 或 /exit 退出。");

    let mut history: Vec<Message> = Vec::new();
    if let Some(sys) = &cfg.system {
        history.push(Message::system(sys.clone()));
    }
    let mut usage_total = Usage::default();

    let stdin = std::io::stdin();
    loop {
        print!("\n你 > ");
        std::io::stdout().flush().ok();

        let mut line = String::new();
        let n = stdin.lock().read_line(&mut line).context("读取输入失败")?;
        if n == 0 {
            break; // EOF（Ctrl+D / Ctrl+Z）
        }
        let input = line.trim();
        if input.is_empty() {
            continue;
        }
        match input {
            "/exit" | "/quit" => break,
            "/reset" => {
                history.clear();
                if let Some(sys) = &cfg.system {
                    history.push(Message::system(sys.clone()));
                }
                usage_total = Usage::default();
                println!("会话已重置。");
                continue;
            }
            "/usage" => {
                println!(
                    "累计 token 用量：prompt={} completion={} total={}",
                    usage_total.prompt_tokens,
                    usage_total.completion_tokens,
                    usage_total.total_tokens
                );
                continue;
            }
            "/help" => {
                print_help();
                continue;
            }
            _ => {}
        }

        history.push(Message::user(input.to_string()));
        let mut req = ChatRequest::new(&model, history.clone()).streaming();
        if let Some(t) = temperature {
            req = req.temperature(t);
        }
        if let Some(m) = max_tokens {
            req = req.max_tokens(m);
        }

        match stream_turn(provider.as_ref(), &req, &mut usage_total).await {
            Ok(reply) => history.push(Message::assistant(reply)),
            Err(e) => {
                eprintln!("出错了：{e:#}");
                // 丢掉这条 user 消息，避免失败的上下文污染后续对话
                history.pop();
            }
        }
    }

    println!(
        "\n退出。本次会话累计 token：prompt={} completion={} total={}",
        usage_total.prompt_tokens, usage_total.completion_tokens, usage_total.total_tokens
    );
    Ok(())
}

/// 流式输出一轮对话，返回完整回复文本；累计用量写入 `total`。
async fn stream_turn(
    provider: &dyn Provider,
    req: &ChatRequest,
    total: &mut Usage,
) -> Result<String> {
    let mut stream = provider.stream(req).await?;
    let mut reply = String::new();
    let mut turn_usage: Option<Usage> = None;

    print!("jojo> ");
    std::io::stdout().flush().ok();
    while let Some(event) = stream.next().await {
        match event? {
            StreamEvent::Delta(text) => {
                print!("{text}");
                std::io::stdout().flush().ok();
                reply.push_str(&text);
            }
            StreamEvent::ToolCall(call) => {
                println!("\n[工具调用] {} {}", call.name, call.arguments);
            }
            StreamEvent::Usage(u) => turn_usage = Some(u),
            StreamEvent::Done { .. } => {}
        }
    }
    println!();

    match turn_usage {
        Some(u) => {
            total.accumulate(&u);
            println!(
                "[tokens] 本轮 {}｜累计 {}",
                u.format_compact(),
                total.format_compact()
            );
        }
        None => println!("[tokens] 本轮未上报用量｜累计 {}", total.format_compact()),
    }
    Ok(reply)
}

// ---------------------------------------------------------------- M1：agent REPL / ask（Host 统一装配 + 流式 + 多轮记忆）

/// CLI 审批器：stdin 上问 y/a/n/e。
struct CliApprover;

#[async_trait]
impl Approver for CliApprover {
    async fn request(&self, req: &ApprovalRequest) -> Decision {
        println!();
        println!("┌─ 审批请求 ─────────────────────────────");
        println!("│ 工具:   {}（{}）", req.tool, req.permission.as_str());
        println!("│ 目标:   {}", req.target);
        println!("│ 参数:   {}", req.args);
        println!("└────────────────────────────────────────");
        print!("批准？[y] 批准 / [a] 本次会话放行此类工具 / [n] 拒绝 / [e] 编辑参数 > ");
        std::io::stdout().flush().ok();

        let stdin = std::io::stdin();
        loop {
            let mut line = String::new();
            if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
                return Decision::Deny; // EOF：安全默认
            }
            match line.trim() {
                "y" | "Y" => return Decision::Approve,
                "a" | "A" => return Decision::ApproveSession,
                "n" | "N" => return Decision::Deny,
                "e" | "E" => {
                    print!("请输入新的参数 JSON > ");
                    std::io::stdout().flush().ok();
                    let mut edited = String::new();
                    if stdin.lock().read_line(&mut edited).unwrap_or(0) == 0 {
                        return Decision::Deny;
                    }
                    match serde_json::from_str(edited.trim()) {
                        Ok(value) => return Decision::Edit(value),
                        Err(e) => {
                            eprintln!("JSON 解析失败：{e}，请重试（y/a/n/e）");
                            continue;
                        }
                    }
                }
                _ => {
                    print!("请输入 y / a / n / e > ");
                    std::io::stdout().flush().ok();
                }
            }
        }
    }
}

fn build_cli_agent(
    cfg: &Config,
    with_tools: bool,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
) -> Result<(Host, ReActAgent, EventBus)> {
    let host = Host::from_cwd(cfg.clone())?;
    let provider = host.provider()?;
    let tools = if with_tools {
        host.tools()
    } else {
        jojo_kernel::ToolRegistry::new()
    };
    let system_prompt = cfg
        .system
        .clone()
        .unwrap_or_else(|| host.system_prompt_for_tools(&tools, 12));
    let mut react_cfg = ReActConfig::new(host.model())
        .system_prompt(system_prompt)
        .max_steps(12);
    react_cfg.temperature = temperature;
    react_cfg.max_tokens = max_tokens;

    let bus = EventBus::default();
    let agent = host.chat_agent_with_config(
        provider,
        react_cfg,
        tools,
        Box::new(CliApprover),
        bus.clone(),
    )?;
    Ok((host, agent, bus))
}

/// 跑一轮 `agent.run(input)` 并实时流式打印 token / 工具卡片 / 用量（零竞态）。
async fn run_agent_turn_streaming(
    agent: &ReActAgent,
    bus: &EventBus,
    input: &str,
    total_usage: &mut Usage,
) -> Result<String, jojo_kernel::ReactError> {
    let mut rx = bus.subscribe();
    let mut turn_usage = Usage::default();
    let mut printing_tokens = false;
    let mut run_fut = std::pin::pin!(agent.run(input));

    let handle_event = |ev: AgentEvent, printing_tokens: &mut bool, turn_usage: &mut Usage| match ev
    {
        AgentEvent::Token(t) => {
            if !*printing_tokens {
                print!("\njojo> ");
                *printing_tokens = true;
            }
            print!("{t}");
            std::io::stdout().flush().ok();
        }
        AgentEvent::ToolStart { call, .. } => {
            if *printing_tokens {
                println!();
                *printing_tokens = false;
            }
            println!("  → 调用 {} {}", call.name, call.arguments);
        }
        AgentEvent::ToolEnd {
            name,
            output,
            duration_ms,
            ..
        } => {
            let preview: String = output.content.chars().take(160).collect();
            if output.is_error {
                println!("  ✗ {name}（{duration_ms}ms）: {preview}");
            } else {
                println!("  ✓ {name}（{duration_ms}ms）: {preview}");
            }
        }
        AgentEvent::Usage(u) => turn_usage.accumulate(&u),
        AgentEvent::Failed { error } => {
            if *printing_tokens {
                println!();
                *printing_tokens = false;
            }
            println!("  ✗ {error}");
        }
        _ => {}
    };

    let res = loop {
        tokio::select! {
            biased;
            ev = rx.recv() => {
                if let Ok(event) = ev {
                    handle_event(event, &mut printing_tokens, &mut turn_usage);
                }
            }
            out = &mut run_fut => {
                while let Ok(event) = rx.try_recv() {
                    handle_event(event, &mut printing_tokens, &mut turn_usage);
                }
                break out;
            }
        }
    };
    if printing_tokens {
        println!();
    }
    if turn_usage.total_tokens > 0 {
        total_usage.accumulate(&turn_usage);
        println!(
            "[tokens] 本轮 {}｜累计 {}",
            turn_usage.format_compact(),
            total_usage.format_compact()
        );
    }
    res
}

async fn ask_once(
    cfg: &Config,
    prompt: &str,
    with_tools: bool,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
) -> Result<()> {
    let (_host, agent, bus) = build_cli_agent(cfg, with_tools, max_tokens, temperature)?;
    let mut total_usage = Usage::default();
    run_agent_turn_streaming(&agent, &bus, prompt, &mut total_usage)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(())
}

async fn agent_repl(cfg: &Config, max_tokens: Option<u32>, temperature: Option<f32>) -> Result<()> {
    let (host, agent, bus) = build_cli_agent(cfg, true, max_tokens, temperature)?;
    let model = host.model();
    let backend = cfg.shell_backend();

    println!(
        "jojo chat — provider={} model={} shell={}",
        host.provider_name(),
        model,
        backend.as_str()
    );
    if host.provider_name() != "mock" {
        println!("端点: {}", cfg.base_url_or_default());
    }
    println!(
        "工具: {}；危险操作审批 y/a/n/e（或 --yes 自动放行）。",
        agent.tools().names().join(" / ")
    );
    println!("输入任务开始（保留多轮记忆）；/help 查看命令，Ctrl+D 或 /exit 退出。");

    let mut total_usage = Usage::default();
    let stdin = std::io::stdin();
    loop {
        print!("\n你 > ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).context("读取输入失败")? == 0 {
            break;
        }
        let input = line.trim();
        if input.is_empty() {
            continue;
        }
        match input {
            "/exit" | "/quit" => break,
            "/help" => {
                print_agent_help();
                continue;
            }
            "/reset" => {
                agent.reset().await;
                total_usage = Usage::default();
                println!("会话历史与用量已重置。");
                continue;
            }
            "/usage" => {
                println!("累计 token 用量：{}", total_usage.format_compact());
                continue;
            }
            "/tools" => {
                println!("已挂载: {}", agent.tools().names().join(", "));
                continue;
            }
            _ => {}
        }

        if let Err(e) = run_agent_turn_streaming(&agent, &bus, input, &mut total_usage).await {
            eprintln!("\n出错了：{e:#}");
        }
    }
    if total_usage.total_tokens > 0 {
        println!("\n退出。本次会话累计 {}", total_usage.format_compact());
    }
    Ok(())
}

// ---------------------------------------------------------------- M1：TUI

async fn run_tui(cfg: &Config) -> Result<()> {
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

fn print_help() {
    println!(
        "命令：\n  \
         /help    显示本帮助\n  \
         /reset   清空会话历史与累计用量\n  \
         /usage   查看本会话累计 token 用量\n  \
         /exit    退出（Ctrl+D 同效）"
    );
}

fn print_agent_help() {
    println!(
        "命令：\n  \
         /help    显示本帮助\n  \
         /reset   清空多轮会话历史与用量\n  \
         /usage   查看本会话累计 token 用量\n  \
         /tools   查看已挂载工具\n  \
         /exit    退出（Ctrl+D 同效）\n\
         审批：y 批准 / a 本次会话放行此类工具 / n 拒绝 / e 编辑参数\n\
         进行中的任务：Ctrl+C 中断"
    );
}
