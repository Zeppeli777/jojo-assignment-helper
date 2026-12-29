//! M4-4/5 CLI：`jojo teach <id>` 手把手教学 + `jojo teach replay <id>` 回放。
//!
//! - 步骤来源：`--steps-file`（markdown）> 已存步骤 > plan 工件 > analysis 工件；
//! - 演示由视觉回路自主完成（Windows 真实后端；每步截图落
//!   `artifacts/screenshots/`）；用户跟做后确认，进度落 `teach-progress.json`，
//!   随时中断随时 `jojo teach <id>` 续教；
//! - `replay` 打印教学记录 + 截图清单（回放材料就是这些文件）。

use std::io::{BufRead, Write};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use clap::Subcommand;
use jojo_kernel::artifact::ArtifactStore;
use jojo_tools::TeachError;
use jojo_tools::teach::{
    TEACH_RECORD_ARTIFACT, TeachIO, TeachStep, load_progress, parse_steps, save_progress,
};

use jojo_app::work::{TeachSnapshot, load_teaching_steps};
use jojo_app::{Config, Host, TeachOptions};

#[derive(Subcommand)]
pub enum TeachCmd {
    /// 对已归档作业开一场手把手教学
    Start {
        id: String,
        /// markdown 步骤文件（编号列表；缺省沿用已存步骤或从 plan/analysis 工件解析）
        #[arg(long)]
        steps_file: Option<String>,
        /// 单步演示的最大视觉回路步数（默认 20）
        #[arg(long)]
        max_demo_steps: Option<usize>,
        /// 截图不加教学标注（红圈/虚拟光标/轨迹），只留原图
        #[arg(long)]
        no_annotate: bool,
        /// LLM 后端：mock | magpie | openai | anthropic
        #[arg(long)]
        provider: Option<String>,
        /// 模型名
        #[arg(long)]
        model: Option<String>,
    },
    /// 回放教学过程（教学记录 + 截图清单）
    Replay { id: String },
}

/// CLI 教学 I/O。
struct CliTeachIO;

#[async_trait]
impl TeachIO for CliTeachIO {
    async fn announce(&self, idx: usize, total: usize, step: &TeachStep) {
        println!(
            "\n════════ 第 {}/{} 步：{} ════════",
            idx + 1,
            total,
            step.title
        );
        if !step.detail.is_empty() {
            println!("{}", step.detail);
        }
    }

    async fn demo_note(&self, text: &str) {
        println!("\n🤖 {text}");
    }

    async fn screenshot_saved(&self, path: &std::path::Path) {
        println!("   📸 截图已保存：{}", path.display());
    }

    async fn confirm_followed(&self, step: &TeachStep) -> bool {
        print!("\n你已经自己做完「{}」了吗？[y]es / [N]o > ", step.title);
        std::io::stdout().flush().ok();
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) => false, // EOF：按未确认处理（进度不推进）
            Ok(_) => matches!(line.trim().to_lowercase().as_str(), "y" | "yes"),
            Err(_) => false,
        }
    }

    async fn notice(&self, text: &str) {
        println!("{text}");
    }
}

/// `jojo teach <id>`
pub async fn teach(
    cfg: &Config,
    id: &str,
    steps_file: Option<&str>,
    max_demo_steps: Option<usize>,
    annotate: bool,
) -> Result<()> {
    let workspace = std::env::current_dir().context("取当前目录失败")?;
    let mut store = ArtifactStore::open(&workspace, id)
        .with_context(|| format!("打开作业失败: {id}（.jojo/assignments/{id}/ 不存在？）"))?;

    // 1. 步骤来源
    let steps: Vec<TeachStep> = match steps_file {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("读取步骤文件失败: {path}"))?;
            parse_steps(&text)
        }
        None => load_teaching_steps(&store)?,
    };
    if steps.is_empty() {
        bail!(
            "没有解析到步骤。用 --steps-file 指定 markdown 步骤文件（编号列表），\
             或先 jojo run 跑出 plan/analysis 工件"
        );
    }

    let mut progress = load_progress(&store);
    if let Some(next) = progress.next_pending(steps.len()) {
        println!("从第 {} 步继续（共 {} 步）。", next + 1, steps.len());
    } else {
        println!(
            "全部 {} 步都已完成。重读请删除 teach-progress 工件。",
            steps.len()
        );
        return Ok(());
    }

    // 2. 教学会话（真实后端；装配逻辑在 Host，与 GUI 共用）
    let host = Host::from_cwd(cfg.clone())?;
    let session = host.teach_session(
        Arc::new(CliTeachIO),
        TeachOptions {
            max_demo_steps,
            annotate,
        },
    )?;

    println!("手把手教学：agent 先演示，你跟做，然后确认。Ctrl+D 随时中断（进度已落盘）。");
    match session.run(&mut store, &steps, &mut progress).await {
        Ok(()) => {}
        Err(TeachError::NoSteps) => bail!("没有可教的步骤"),
        Err(e) => {
            // 进度先落盘再报错（中断也不能丢）
            save_progress(&mut store, &progress).ok();
            return Err(e.into());
        }
    }
    save_progress(&mut store, &progress)?;

    let done = progress.completed.len();
    println!("\n✅ 教学进度：{done}/{} 步已完成。", steps.len());
    if done < steps.len() {
        println!("继续：jojo teach start {id}");
    }
    println!("回放：jojo teach replay {id}");
    Ok(())
}

/// `jojo teach replay <id>`：打印教学记录 + 截图清单。
pub async fn teach_replay(cfg: &Config, id: &str) -> Result<()> {
    let _ = cfg;
    let workspace = std::env::current_dir().context("取当前目录失败")?;
    let store = ArtifactStore::open(&workspace, id)
        .with_context(|| format!("打开作业失败: {id}（.jojo/assignments/{id}/ 不存在？）"))?;

    let screenshots = store.list_screenshots();
    println!("作业 {id} 的教学回放材料：");
    println!("  截图 {} 张：", screenshots.len());
    for path in &screenshots {
        println!("    {}", path.display());
    }

    match store.latest(TEACH_RECORD_ARTIFACT) {
        Some((artifact, text)) => {
            println!("\n教学记录（{}）：\n", artifact.file_name());
            print!("{text}");
            if !text.ends_with('\n') {
                println!();
            }
        }
        None => {
            println!("\n（还没有教学记录。jojo teach start {id} 开始）");
        }
    }

    let lesson = TeachSnapshot::read(&store)?;
    let total = lesson.lessons.len();
    if total == 0 {
        println!("\n进度：暂无教学步骤。");
    } else if let Some(next) = lesson.next() {
        println!(
            "\n进度：已完成 {}/{total} 步，从第 {} 步继续。",
            lesson.completed(),
            next + 1
        );
    } else {
        println!("\n进度：全部步骤已完成。共 {total} 步。");
    }
    Ok(())
}
