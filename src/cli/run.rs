//! M2 CLI：作业流水线的 run / resume / artifacts（PLAN.md M2-6）。
//!
//! - `jojo run <assignment.md> [--goal] [--workflow wf.yml]`：建作业、跑流水线；
//! - `jojo resume <id> [--goal]`：从 `.jojo/assignments/<id>/` 的状态继续；
//! - `jojo artifacts ls|show|diff`：浏览工件（S1：归档确认的 diff 入口）；
//! - 卡点确认：CLI y/N（S1：工件清单 + 头部摘要 + diff 提示）；
//! - goal 模式只保留归档终检；「永不放行」清单任何模式硬拦。

use std::io::{BufRead, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use clap::Subcommand;
use jojo_kernel::artifact::ArtifactStore;
use jojo_kernel::react::{AgentEvent, EventBus};
use jojo_llm::Usage;
use jojo_workflow::{
    AutoConfirm, CheckpointApprover, NodeDef, RunOutcome, WorkflowDefinition, WorkflowEngine,
};

use super::common::CliApprover;
use jojo_app::{Config, EngineOptions, Host};

#[derive(Subcommand)]
pub enum ArtifactsCmd {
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

/// 从文件名推导作业 id（去扩展名，非法字符换 `_`）。
fn id_from_path(path: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "assignment".into());
    let sanitized: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let sanitized = sanitized.trim_matches('.').to_string();
    if sanitized.is_empty() {
        "assignment".into()
    } else {
        sanitized
    }
}

/// 读作业需求文本（`-` 读 stdin）。
fn read_assignment(path: &str) -> Result<String> {
    if path == "-" {
        let mut text = String::new();
        std::io::stdin()
            .lock()
            .read_to_string(&mut text)
            .context("读取 stdin 失败")?;
        return Ok(text);
    }
    std::fs::read_to_string(path).with_context(|| format!("读取作业文件失败: {path}"))
}

/// 标题：首行非空文本（去 BOM 与 `#` 标记），否则文件名。
fn title_from(source: &str, fallback: &str) -> String {
    source
        .lines()
        .map(|l| l.trim_start_matches('\u{feff}').trim())
        .find(|l| !l.is_empty())
        .map(|l| l.trim_start_matches('#').trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.chars().take(60).collect())
        .unwrap_or_else(|| fallback.to_string())
}

/// 装配引擎（run/resume 共用）——装配逻辑在 jojo-app::Host，与 TUI/GUI 共用。
fn build_engine(
    cfg: &Config,
    store: ArtifactStore,
    goal: bool,
    yes: bool,
    definition: WorkflowDefinition,
) -> Result<WorkflowEngine> {
    let mut cfg = cfg.clone();
    if yes {
        cfg.auto_approve = Some(true);
    }
    let checkpoint: Arc<dyn CheckpointApprover> = if yes || cfg.auto_approve() {
        Arc::new(AutoConfirm)
    } else {
        Arc::new(CliCheckpointApprover)
    };
    let host = Host::from_cwd(cfg)?;
    let (engine, _bus) = host.workflow_engine(
        store,
        definition,
        Box::new(CliApprover),
        EngineOptions::new(checkpoint).goal(goal),
    )?;
    Ok(engine)
}

/// 解析 workflow 定义（`--fast` > 配置 `workflow` > 内置默认流水线）。
fn load_definition(cfg: &Config, fast: bool) -> Result<WorkflowDefinition> {
    let host = Host::new(cfg.clone(), std::env::current_dir()?);
    if fast {
        host.load_fast_workflow()
    } else {
        host.load_workflow()
    }
}

/// CLI 卡点审批（S1：工件清单 + 头部摘要 + diff 入口，y/N）。
struct CliCheckpointApprover;

#[async_trait]
impl CheckpointApprover for CliCheckpointApprover {
    async fn confirm(&self, node: &NodeDef, summary: &str) -> bool {
        println!();
        println!("╭─ 卡点确认 ─────────────────────────────────────────");
        for line in summary.lines() {
            println!("│ {line}");
        }
        if node.phase == jojo_kernel::Phase::AwaitingApproval {
            println!("│");
            println!("│ 归档前终检：确认以上工件即可提交。");
            println!("│ 查看版本差异：jojo artifacts diff <id> <name>");
        }
        println!("╰────────────────────────────────────────────────────");
        print!("继续？[y]es / [N]o > ");
        std::io::stdout().flush().ok();

        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 {
            return false; // EOF：安全默认
        }
        matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
    }
}

/// 后台打印 agent 事件（节点内的工具进度 + 累计 token 用量）。
fn spawn_event_printer(bus: &EventBus, usage: Arc<Mutex<Usage>>) {
    let mut rx = bus.subscribe();
    tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            match event {
                AgentEvent::ToolStart { call, .. } => {
                    println!("  → {} {}", call.name, call.arguments);
                }
                AgentEvent::ToolEnd {
                    name,
                    output,
                    duration_ms,
                    ..
                } => {
                    let preview: String = output.content.chars().take(120).collect();
                    if output.is_error {
                        println!("  ✗ {name}（{duration_ms}ms）: {preview}");
                    } else {
                        println!("  ✓ {name}（{duration_ms}ms）: {preview}");
                    }
                }
                AgentEvent::Approval {
                    request,
                    decision,
                    source,
                } => {
                    println!(
                        "  审批[{}] {} {} → {:?}",
                        source, request.tool, request.target, decision
                    );
                }
                AgentEvent::Usage(u) => {
                    if let Ok(mut guard) = usage.lock() {
                        guard.accumulate(&u);
                    }
                }
                _ => {}
            }
        }
    });
}

/// `jojo run`
pub async fn run_workflow(
    cfg: &Config,
    assignment_path: &str,
    id: Option<String>,
    title: Option<String>,
    goal: bool,
    fast: bool,
    yes: bool,
) -> Result<()> {
    let source = read_assignment(assignment_path)?;
    if source.trim().is_empty() {
        bail!("作业内容为空：{assignment_path}");
    }
    let id = id.unwrap_or_else(|| id_from_path(assignment_path));
    let title = title.unwrap_or_else(|| title_from(&source, &id));
    let definition = load_definition(cfg, fast)?;
    let workspace = std::env::current_dir().context("取当前目录失败")?;

    let store = match ArtifactStore::init(&workspace, &id, &title, &source) {
        Ok(s) => s,
        Err(jojo_kernel::ArtifactError::Exists { .. }) => {
            bail!("作业 {id:?} 已存在。继续它：jojo resume {id}");
        }
        Err(e) => return Err(e.into()),
    };

    println!("作业 {id}（{title}）已建立");
    println!(
        "  定义: {}（{} 节点）",
        definition.name,
        definition.nodes.len()
    );
    println!("  目录: {}", store.root().display());
    if goal || fast || yes {
        println!(
            "  模式: goal={} fast={} auto_approve={}",
            goal,
            fast,
            yes || cfg.auto_approve()
        );
    }

    let usage = Arc::new(Mutex::new(Usage::default()));
    let mut engine = build_engine(cfg, store, goal, yes, definition)?;
    spawn_event_printer(engine.bus(), Arc::clone(&usage));
    let outcome = engine.run().await?;
    tokio::task::yield_now().await;
    let total_usage = *usage.lock().expect("usage 锁中毒");
    print_outcome(&id, &outcome, engine.store(), &total_usage);
    Ok(())
}

/// `jojo resume`
pub async fn resume_workflow(cfg: &Config, id: &str, goal: bool, yes: bool) -> Result<()> {
    let workspace = std::env::current_dir().context("取当前目录失败")?;
    let mut store = ArtifactStore::open(&workspace, id)
        .with_context(|| format!("打开作业失败: {id}（.jojo/assignments/{id}/ 不存在？）"))?;

    if store.phase().is_terminal() {
        println!("作业 {id} 已归档（{}）。", store.phase().as_str());
        println!("工件：jojo artifacts ls {id}");
        return Ok(());
    }
    store.set_paused(false)?;
    let definition = load_definition(cfg, false)?;

    println!(
        "恢复作业 {id}：阶段 {} → 游标 {}",
        store.phase().as_str(),
        store.meta().cursor
    );
    let usage = Arc::new(Mutex::new(Usage::default()));
    let mut engine = build_engine(cfg, store, goal, yes, definition)?;
    spawn_event_printer(engine.bus(), Arc::clone(&usage));
    let outcome = engine.run().await?;
    tokio::task::yield_now().await;
    let total_usage = *usage.lock().expect("usage 锁中毒");
    print_outcome(id, &outcome, engine.store(), &total_usage);
    Ok(())
}

fn print_outcome(id: &str, outcome: &RunOutcome, store: &ArtifactStore, usage: &Usage) {
    match outcome {
        RunOutcome::Completed => {
            println!("\n✅ 作业 {id} 已归档（{}）。", store.phase().as_str());
            print_artifact_list(store);
            println!("提交前请过目：jojo artifacts show {id} report");
        }
        RunOutcome::Paused { node } => {
            println!(
                "\n⏸  作业 {id} 在节点 {node} 处暂停（阶段 {}）。",
                store.phase().as_str()
            );
            print_artifact_list(store);
            println!("继续：jojo resume {id}");
        }
    }
    if usage.total_tokens > 0 {
        println!("[tokens] 累计 {}", usage.format_compact());
    }
}

fn print_artifact_list(store: &ArtifactStore) {
    let artifacts = store.list();
    if artifacts.is_empty() {
        return;
    }
    println!("工件清单：");
    for a in &artifacts {
        println!("  {}", a.file_name());
    }
}

/// `jojo artifacts`
pub async fn artifacts_cmd(cfg: &Config, cmd: ArtifactsCmd) -> Result<()> {
    let _ = cfg;
    let workspace = std::env::current_dir().context("取当前目录失败")?;
    match cmd {
        ArtifactsCmd::Ls { id } => match id {
            None => {
                let ids = ArtifactStore::list_ids(&workspace)?;
                if ids.is_empty() {
                    println!("（还没有作业。jojo run <assignment.md> 创建一个）");
                    return Ok(());
                }
                for id in &ids {
                    let store = ArtifactStore::open(&workspace, id)?;
                    let meta = store.meta();
                    println!(
                        "{id}\t{}\t{} 个工件\t{}",
                        meta.title,
                        store.list().len(),
                        meta.phase.as_str()
                    );
                }
            }
            Some(id) => {
                let store = ArtifactStore::open(&workspace, &id)?;
                let meta = store.meta();
                println!(
                    "{id} — {}（阶段 {}，打回 {} 次）",
                    meta.title,
                    meta.phase.as_str(),
                    meta.revision
                );
                for a in store.list() {
                    let marker = if a.version > 1 {
                        format!("（v{}）", a.version)
                    } else {
                        String::new()
                    };
                    println!("  {}{marker}", a.file_name());
                }
            }
        },
        ArtifactsCmd::Show { id, artifact } => {
            let store = ArtifactStore::open(&workspace, &id)?;
            let text = resolve_artifact_text(&store, &artifact)?;
            print!("{text}");
            if !text.ends_with('\n') {
                println!();
            }
        }
        ArtifactsCmd::Diff { id, name } => {
            let store = ArtifactStore::open(&workspace, &id)?;
            diff_artifact(&store, &name)?;
        }
    }
    Ok(())
}

/// 按逻辑名（取最新版）或文件名解析工件内容。
fn resolve_artifact_text(store: &ArtifactStore, artifact: &str) -> Result<String> {
    if artifact.contains('-') && artifact.contains('.') {
        // 看起来是文件名：直接在目录里找
        let path = store.artifacts_dir().join(artifact);
        if path.exists() {
            return std::fs::read_to_string(&path)
                .with_context(|| format!("读取工件失败: {}", path.display()));
        }
    }
    store
        .latest(artifact)
        .map(|(_, text)| text)
        .with_context(|| format!("作业 {} 没有工件 {artifact:?}", store.id()))
}

/// 对比工件的相邻版本（git diff --no-index；git 不在则退化提示）。
fn diff_artifact(store: &ArtifactStore, name: &str) -> Result<()> {
    let versions = store.versions(name);
    if versions.len() < 2 {
        bail!(
            "工件 {name:?} 只有 {} 个版本，无可对比（写过至少两版才有 diff）",
            versions.len()
        );
    }
    let old = versions[versions.len() - 2].path_in(&store.artifacts_dir());
    let new = versions[versions.len() - 1].path_in(&store.artifacts_dir());
    println!("--- {} → {}", old.display(), new.display());

    let output = std::process::Command::new("git")
        .args(["diff", "--no-index", "--"])
        .arg(&old)
        .arg(&new)
        .output();
    match output {
        Ok(out) if out.status.code() != Some(129) => {
            // git diff 有差异时退出码为 1，属正常
            print!("{}", String::from_utf8_lossy(&out.stdout));
        }
        _ => {
            // git 缺失/不兼容：退化为并排提示
            println!("（git 不可用，退化为原文提示）");
            for (label, path) in [("旧版", &old), ("新版", &new)] {
                println!("== {label} {} ==", path.display());
                print!("{}", std::fs::read_to_string(path).unwrap_or_default());
            }
        }
    }
    Ok(())
}
