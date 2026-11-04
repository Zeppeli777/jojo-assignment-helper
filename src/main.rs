//! jojo 二进制入口。
//!
//! - M0：`jojo chat` —— 读一行 → 流式打字机输出（PLAN.md M0-5）：
//!   `--provider mock|openai`；key/base_url 走环境变量（`JOJO_*`）+ `jojo.toml`；
//!   界面常显本会话 token 累计用量，用户自行决定何时终止（Q7：不做熔断）。
//! - M1：`jojo chat --tools` —— ReAct agent + 内置工具 + CLI 审批（y/n/e）；
//!   `jojo tui` —— ratatui 前端（会话流 / 工具卡片 / 审批弹窗 y/n/edit）。

mod config;
mod mastery_cli;
mod teach_cli;
mod workflow_cli;

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use clap::{Parser, Subcommand};
use futures::StreamExt;
use jojo_kernel::approval::{ApprovalGateway, ApprovalRequest, Approver, AuditLog, Decision};
use jojo_kernel::react::{AgentEvent, EventBus, ReActAgent, ReActConfig};
use jojo_kernel::tool::Ctx;
use jojo_kernel::{ToolRegistry, build_react_system_prompt};
use jojo_llm::{ChatRequest, Message, MockProvider, OpenAiProvider, Provider, StreamEvent, Usage};
use jojo_tools::default_registry;
use tracing::info;

use crate::config::Config;
use crate::mastery_cli::mastery_start;
use crate::teach_cli::{teach, teach_replay};
use crate::workflow_cli::{artifacts_cmd, resume_workflow, run_workflow};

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
    /// 交互式对话 REPL（流式输出）
    Chat {
        /// LLM 后端：mock（离线演示/测试）或 openai（任何 OpenAI 兼容端点）
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（openai 后端默认 gpt-4o-mini）
        #[arg(long)]
        model: Option<String>,
        /// OpenAI 兼容 base_url，如 https://api.deepseek.com/v1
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
        /// 启用工具（ReAct agent 模式：read/write/patch/shell/search/web_fetch + 审批）
        #[arg(long)]
        tools: bool,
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
    },

    /// 跑作业流水线（默认 analyze→plan→gather→generate→review→archive）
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
        /// LLM 后端：mock | openai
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
        /// LLM 后端：mock | openai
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
        Command::Chat {
            provider,
            model,
            base_url,
            system,
            max_tokens,
            temperature,
            mock_chunk_delay_ms,
            tools,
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
            if tools {
                agent_repl(&cfg, max_tokens, temperature).await
            } else {
                chat_repl(&cfg, max_tokens, temperature, mock_chunk_delay_ms).await
            }
        }
        Command::Tui {
            provider,
            model,
            base_url,
            system,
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
            run_tui(&cfg).await
        }
        Command::Run {
            assignment,
            id,
            title,
            workflow,
            goal,
            provider,
            model,
            base_url,
        } => {
            let mut cfg = Config::load();
            if let Some(w) = workflow {
                cfg.workflow = Some(w);
            }
            apply_provider_overrides(&mut cfg, provider, model, base_url);
            run_workflow(&cfg, &assignment, id, title, goal).await
        }
        Command::Resume {
            id,
            goal,
            provider,
            model,
            base_url,
        } => {
            let mut cfg = Config::load();
            apply_provider_overrides(&mut cfg, provider, model, base_url);
            resume_workflow(&cfg, &id, goal).await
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

fn build_provider(cfg: &Config, mock_chunk_delay_ms: u64) -> Result<Arc<dyn Provider>> {
    match cfg.provider_name() {
        "mock" => {
            let mock =
                MockProvider::new("mock").chunk_delay(Duration::from_millis(mock_chunk_delay_ms));
            Ok(Arc::new(mock))
        }
        "openai" => {
            let api_key = cfg.api_key.clone().ok_or_else(|| {
                anyhow::anyhow!("openai 后端需要 API key：设置环境变量 JOJO_API_KEY，或在 jojo.toml 中配置 api_key")
            })?;
            let provider = OpenAiProvider::builder(api_key)
                .base_url(cfg.base_url_or_default())
                .default_model(cfg.model_or_default())
                .build()?;
            Ok(Arc::new(provider))
        }
        other => bail!("未知 provider：{other:?}（可选：mock | openai）"),
    }
}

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

    println!("jojo chat — provider={provider_name} model={model}");
    if provider_name == "openai" {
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
                "[tokens] 本轮 prompt={} completion={}｜累计 total={}",
                u.prompt_tokens, u.completion_tokens, total.total_tokens
            );
        }
        None => println!("[tokens] 本轮未上报用量｜累计 total={}", total.total_tokens),
    }
    Ok(reply)
}

// ---------------------------------------------------------------- M1：agent REPL（CLI 审批）

/// CLI 审批器：stdin 上问 y/n/e（PLAN.md M1-3：CLI y/n 先行）。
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
        print!("批准？[y] 批准 / [n] 拒绝 / [e] 编辑参数后批准 > ");
        std::io::stdout().flush().ok();

        let stdin = std::io::stdin();
        loop {
            let mut line = String::new();
            if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
                return Decision::Deny; // EOF：安全默认
            }
            match line.trim() {
                "y" | "Y" => return Decision::Approve,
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
                            eprintln!("JSON 解析失败：{e}，请重试（y/n/e）");
                            continue;
                        }
                    }
                }
                _ => {
                    print!("请输入 y / n / e > ");
                    std::io::stdout().flush().ok();
                }
            }
        }
    }
}

async fn agent_repl(cfg: &Config, max_tokens: Option<u32>, temperature: Option<f32>) -> Result<()> {
    let provider_name = cfg.provider_name().to_string();
    let provider = build_provider(cfg, 0)?;
    let model = cfg.model_or_default();
    let backend = cfg.shell_backend();

    let registry: ToolRegistry = default_registry(backend);
    let workspace = std::env::current_dir().context("取当前目录失败")?;
    let ctx = Ctx::new(&workspace);
    let system_prompt = cfg.system.clone().unwrap_or_else(|| {
        build_react_system_prompt(&registry, &workspace.display().to_string(), 12).unwrap_or_else(
            |e| {
                eprintln!("警告：system prompt 渲染失败：{e}");
                String::new()
            },
        )
    });

    std::fs::create_dir_all(".jojo").ok();
    let audit = AuditLog::file(".jojo/audit.log").context("打开 audit log 失败")?;

    let bus = EventBus::default();
    let gateway = ApprovalGateway::builder(Box::new(CliApprover))
        .audit(audit)
        .events(bus.sender())
        .build();

    let mut config = ReActConfig::new(&model)
        .system_prompt(system_prompt)
        .max_steps(12);
    if let Some(t) = temperature {
        config.temperature = Some(t);
    }
    if let Some(m) = max_tokens {
        config.max_tokens = Some(m);
    }

    let agent = ReActAgent::builder(provider, config)
        .tools(registry)
        .approval(gateway)
        .ctx(ctx)
        .bus(bus.clone())
        .build();

    // 后台打印 agent 事件（工具进度）
    let mut rx = bus.subscribe();
    tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            match event {
                AgentEvent::ToolStart { call, .. } => {
                    println!("→ 调用 {} {}", call.name, call.arguments);
                }
                AgentEvent::ToolEnd { name, output, .. } => {
                    let preview: String = output.content.chars().take(160).collect();
                    if output.is_error {
                        println!("✗ {name} 失败: {preview}");
                    } else {
                        println!("✓ {name}: {preview}");
                    }
                }
                AgentEvent::Failed { error } => println!("✗ {error}"),
                _ => {}
            }
        }
    });

    println!(
        "jojo chat --tools — provider={provider_name} model={model} shell={}",
        backend.as_str()
    );
    println!("工具: read / write / patch / shell / search / web_fetch；危险操作会问你 y/n/e。");
    println!("输入任务开始；/help 查看命令，Ctrl+D 或 /exit 退出。");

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
            "/tools" => {
                println!("已挂载: {}", agent.tools().names().join(", "));
                continue;
            }
            _ => {}
        }

        match agent.run(input).await {
            Ok(reply) => {
                println!("\njojo> {reply}");
            }
            Err(e) => eprintln!("\n出错了：{e:#}"),
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- M1：TUI

async fn run_tui(cfg: &Config) -> Result<()> {
    let provider = build_provider(cfg, 0)?;
    let model = cfg.model_or_default();
    let backend = cfg.shell_backend();

    let registry = default_registry(backend);
    let workspace = std::env::current_dir().context("取当前目录失败")?;
    let system_prompt = cfg.system.clone().unwrap_or_else(|| {
        build_react_system_prompt(&registry, &workspace.display().to_string(), 12)
            .unwrap_or_default()
    });

    std::fs::create_dir_all(".jojo").ok();
    let audit = AuditLog::file(".jojo/audit.log").context("打开 audit log 失败")?;

    info!(provider = %cfg.provider_name(), model = %model, shell = backend.as_str(), "启动 TUI");
    jojo_tui::run_tui(move |approver, bus| {
        let gateway = ApprovalGateway::builder(Box::new(approver))
            .audit(audit)
            .events(bus.sender())
            .build();
        ReActAgent::builder(
            provider,
            ReActConfig::new(model)
                .system_prompt(system_prompt)
                .max_steps(12),
        )
        .tools(registry)
        .approval(gateway)
        .ctx(Ctx::new(&workspace))
        .bus(bus)
        .build()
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
         /tools   查看已挂载工具\n  \
         /exit    退出（Ctrl+D 同效）\n\
         审批：y 批准 / n 拒绝 / e 编辑参数后批准\n\
         进行中的任务：Ctrl+C 中断"
    );
}
