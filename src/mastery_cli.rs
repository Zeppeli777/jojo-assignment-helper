//! M3 CLI：`jojo mastery start <id>`（PLAN.md M3-5）。
//!
//! 流程：概念抽取（已有工件则复用）→ 费曼教练对话（CLI 交互）→ 概念卡 →
//! 掌握度报告。全部落进同一个 ArtifactStore。
//!
//! 追问上限（S4）：CLI `--max-followups` > `JOJO_MASTERY_MAX_FOLLOWUPS` >
//! `jojo.toml [mastery] max_followups` > 默认 5；`0 = 不限`。

use std::io::{BufRead, Write};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use jojo_kernel::artifact::ArtifactStore;
use jojo_llm::Provider;
use jojo_mastery::{
    CoachIO, Concept, FeynmanSession, MasteryConfig, extract_concepts, generate_cards,
    generate_report,
};

use crate::build_provider;
use crate::config::Config;

/// 概念清单工件逻辑名。
const CONCEPTS_ARTIFACT: &str = "concepts";

/// CLI 版教练 I/O（stdin/stdout）。
struct CliCoachIO;

#[async_trait]
impl CoachIO for CliCoachIO {
    async fn show_coach(&self, text: &str) {
        println!("\n教练 > {text}");
    }

    async fn read_user(&self, prompt: &str) -> Option<String> {
        print!("{prompt}");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) => None, // EOF：用户离开
            Ok(_) => Some(line.trim().to_string()),
            Err(_) => None,
        }
    }
}

/// `jojo mastery start <id>`
pub async fn mastery_start(
    cfg: &Config,
    id: &str,
    max_followups: Option<usize>,
    reextract: bool,
) -> Result<()> {
    let workspace = std::env::current_dir().context("取当前目录失败")?;
    let mut store = ArtifactStore::open(&workspace, id)
        .with_context(|| format!("打开作业失败: {id}（.jojo/assignments/{id}/ 不存在？）"))?;

    let followups = max_followups.or(cfg.mastery_max_followups()).unwrap_or(5);
    let provider = build_provider(cfg, 0)?;
    let model = cfg.model_or_default();

    // 1. 概念抽取（复用已存的清单，除非 --reextract）
    let concepts: Vec<Concept> = if !reextract {
        match load_concepts(&store) {
            Some(c) if !c.is_empty() => {
                println!("复用已有概念清单（{} 个）：", c.len());
                for c in &c {
                    println!(
                        "  - {}{}",
                        c.name,
                        if c.note.is_empty() {
                            String::new()
                        } else {
                            format!("：{}", c.note)
                        }
                    );
                }
                c
            }
            _ => extract_and_save(&provider, &mut store, &model).await?,
        }
    } else {
        extract_and_save(&provider, &mut store, &model).await?
    };

    if concepts.is_empty() {
        bail!("没有抽取到概念——作业工件可能太空，先 jojo run 跑完流水线再来");
    }

    println!("\n开始费曼会话：你讲，教练只挑错和追问。Ctrl+D 随时离开。");
    println!(
        "追问上限：{}",
        if followups == 0 {
            "不限".to_string()
        } else {
            followups.to_string()
        }
    );

    // 2. 费曼会话
    let io: Arc<dyn CoachIO> = Arc::new(CliCoachIO);
    let session = FeynmanSession::new(
        provider,
        MasteryConfig::new(&model).max_followups(followups),
        io,
    );
    let results = session.run(&mut store, &concepts).await?;

    // 3. 概念卡 + 掌握度报告
    println!("\n生成概念卡与掌握度报告…");
    let provider = build_provider(cfg, 0)?;
    let cards = generate_cards(&provider, &mut store, &results, &model).await?;
    let report = generate_report(&provider, &mut store, &results, &model).await?;

    // 4. 小结
    let mastered = results.iter().filter(|r| r.is_mastered()).count();
    let stuck = results.len() - mastered;
    println!("\n✅ mastery 会话完成：讲通 {mastered} 个，未讲透 {stuck} 个");
    println!("概念卡 {} 张：", cards.len());
    for (name, artifact) in &cards {
        println!("  {} — {}", artifact.file_name(), name);
    }
    println!("\n掌握度报告（{}）：", jojo_mastery::REPORT_ARTIFACT);
    println!("{report}");
    Ok(())
}

/// 抽取并落盘概念清单。
async fn extract_and_save(
    provider: &Arc<dyn Provider>,
    store: &mut ArtifactStore,
    model: &str,
) -> Result<Vec<Concept>> {
    println!("从作业工件抽取概念…");
    let concepts = extract_concepts(provider, store, model).await?;
    let json = serde_json::to_string_pretty(&concepts).context("序列化概念清单失败")?;
    store.save_artifact(CONCEPTS_ARTIFACT, "json", &json)?;
    println!("抽到 {} 个概念：", concepts.len());
    for c in &concepts {
        println!(
            "  - {}{}",
            c.name,
            if c.note.is_empty() {
                String::new()
            } else {
                format!("：{}", c.note)
            }
        );
    }
    Ok(concepts)
}

/// 从工件读回概念清单。
fn load_concepts(store: &ArtifactStore) -> Option<Vec<Concept>> {
    let (_, text) = store.latest(CONCEPTS_ARTIFACT)?;
    serde_json::from_str(&text).ok()
}
