//! `jojo ask` 与 `jojo chat` 子命令：单次问答、纯对话 REPL 与多轮工具 Agent REPL。

use std::io::{BufRead, Write};

use anyhow::{Context, Result};
use futures::StreamExt;
use jojo_app::{Config, Host, build_provider};
use jojo_kernel::react::{AgentEvent, EventBus, ReActAgent, ReActConfig};
use jojo_llm::{ChatRequest, Message, Provider, StreamEvent, Usage};
use tracing::info;

use super::common::CliApprover;

// ---------------------------------------------------------------- 纯对话 REPL（--no-tools）

pub async fn chat_repl(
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

// ---------------------------------------------------------------- Agent REPL / ask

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

pub async fn ask_once(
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

pub async fn agent_repl(
    cfg: &Config,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
) -> Result<()> {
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
