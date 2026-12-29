//! 概念抽取（PLAN.md M3-1）：从作业工件抽概念清单。
//!
//! - 专业名词**原样保留**，不用通俗说法替换（抽取提示词硬性要求）；
//! - 工件直接从 ArtifactStore 读（不绕 agent 工具调用，确定性优先）；
//! - 解析器宽容：`- 名：说明` / `1. 名 - 说明` / `名：说明` 都认。

use std::sync::Arc;

use jojo_kernel::artifact::ArtifactStore;
use jojo_llm::{ChatRequest, Message, Provider};
use jojo_tools::truncate_with_marker;
use serde::{Deserialize, Serialize};

use crate::prompts::MasteryRenderer;

/// 一个待掌握概念。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Concept {
    pub name: String,
    /// 一句话说明（抽取时附带，可空）。
    #[serde(default)]
    pub note: String,
}

/// 单工件喂给 LLM 的截断字符数。
const PER_ARTIFACT_LIMIT: usize = 4000;
/// 材料总截断。
const TOTAL_LIMIT: usize = 8_000;

/// 抽取错误。
#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    #[error("LLM 错误: {0}")]
    Llm(#[from] jojo_llm::LlmError),

    #[error("提示词渲染失败: {0}")]
    Prompt(String),

    #[error("工件协议错误: {0}")]
    Artifact(#[from] jojo_kernel::ArtifactError),

    #[error("没有可抽取的材料（作业还没有工件）")]
    NoMaterials,
}

/// 从 store 的全部工件抽取概念（一次 complete 调用）。
pub async fn extract_concepts(
    provider: &Arc<dyn Provider>,
    store: &ArtifactStore,
    model: &str,
) -> Result<Vec<Concept>, ExtractError> {
    let materials = collect_materials(store);
    if materials.trim().is_empty() {
        return Err(ExtractError::NoMaterials);
    }
    let renderer = MasteryRenderer::new();
    let system = renderer
        .render_extract(&serde_json::json!({
            "title": store.meta().title,
            "materials": truncate_with_marker(&materials, TOTAL_LIMIT),
        }))
        .map_err(|e| ExtractError::Prompt(e.to_string()))?;

    let req = ChatRequest::new(
        model,
        vec![Message::system(system), Message::user("请输出概念清单。")],
    );
    let resp = provider.complete(&req).await?;
    let concepts = parse_concepts(&resp.content);
    Ok(concepts)
}

/// 汇总 store 里的核心内容工件（仅取最新版，过滤元信息/过程工件）；若无正文工件且有原始需求则回退 `source`。
pub fn collect_materials(store: &ArtifactStore) -> String {
    const CONTENT_NAMES: &[&str] = &["report", "draft", "analysis", "materials"];
    let mut out = String::new();
    for name in CONTENT_NAMES {
        if let Some((artifact, text)) = store.latest(name) {
            out.push_str(&format!(
                "## {}\n{}\n\n",
                artifact.file_name(),
                truncate_with_marker(&text, PER_ARTIFACT_LIMIT)
            ));
        }
    }
    if out.is_empty() {
        // 兜底：自定义 workflow 用了非默认工件名时，取非过程/非 mastery 的最新版工件
        let mut seen = std::collections::HashSet::new();
        for artifact in store.list().into_iter().rev() {
            if is_ignored_artifact(&artifact.name) || !seen.insert(artifact.name.clone()) {
                continue;
            }
            if let Ok(text) = store.read(&artifact) {
                out.push_str(&format!(
                    "## {}\n{}\n\n",
                    artifact.file_name(),
                    truncate_with_marker(&text, PER_ARTIFACT_LIMIT)
                ));
            }
        }
    }
    out
}

fn is_ignored_artifact(name: &str) -> bool {
    name == "feynman-transcript"
        || name == "concepts"
        || name.starts_with("mastery-")
        || name == "teaching-record"
        || name == "review"
        || name == "plan"
        || name.starts_with("card-")
        || name.starts_with("teach-")
}

/// 宽容解析概念清单。
///
/// 认这些形式：
/// - `- 勾股定理：直角三角形三边关系`
/// - `1. 勾股定理 - 三边关系`
/// - `勾股定理：三边关系`
/// - `* **勾股定理** —— 三边关系`
pub fn parse_concepts(text: &str) -> Vec<Concept> {
    let mut concepts = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // 去掉列表符号 / 序号 / 加粗标记
        let stripped = line
            .trim_start_matches(|c: char| c == '-' || c == '*' || c == '+' || c.is_ascii_digit())
            .trim_start_matches(['.', ')', ' ', '\t'])
            .replace("**", "")
            .trim()
            .to_string();
        if stripped.is_empty() {
            continue;
        }
        let (name, note) = match split_concept(&stripped) {
            Some(pair) => pair,
            None => (stripped, String::new()),
        };
        if name.is_empty() {
            continue;
        }
        // 去重（同名只收第一条）
        if concepts.iter().any(|c: &Concept| c.name == name) {
            continue;
        }
        concepts.push(Concept { name, note });
    }
    concepts
}

/// 「 - 」分隔符判定：前后都是空白（或行首行尾）。
fn is_spaced_hyphen(line: &str, i: usize) -> bool {
    let before_ok = line[..i].is_empty() || line[..i].ends_with(' ');
    let after_ok = line[i + 1..].is_empty() || line[i + 1..].starts_with(' ');
    before_ok && after_ok
}

/// 在第一个分隔符处切开（中英文冒号 / 破折号 / 空连字符）。
fn split_concept(line: &str) -> Option<(String, String)> {
    let separators = ['：', ':', '—', '–', '－'];
    let mut best: Option<(usize, usize)> = None; // (字节位, 分隔符字符数)
    for (i, ch) in line.char_indices() {
        let width = if separators.contains(&ch) {
            ch.len_utf8()
        } else if ch == '-' && is_spaced_hyphen(line, i) {
            // 只认「 - 」形式：不切碎 well-known 这类连字符名字
            1
        } else {
            continue;
        };
        // 分隔符不能在开头
        if i == 0 {
            continue;
        }
        match best {
            Some((pos, _)) if pos <= i => {}
            _ => best = Some((i, width)),
        }
        break;
    }
    let (pos, width) = best?;
    let name = line[..pos].trim().to_string();
    // 吃掉连续分隔符与空白：`——` / `： ` / ` - ` 都只算一个分隔
    let mut rest = pos + width;
    while let Some(ch) = line[rest..].chars().next() {
        let is_sep = separators.contains(&ch)
            || (ch == '-' && is_spaced_hyphen(line, rest))
            || ch.is_whitespace();
        if is_sep {
            rest += ch.len_utf8();
        } else {
            break;
        }
    }
    let note = line[rest..].trim().to_string();
    if name.is_empty() {
        return None;
    }
    Some((name, note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dash_bullet_format() {
        let text = "- 勾股定理：直角三角形三边关系\n- 线积分：沿曲线的积分";
        let concepts = parse_concepts(text);
        assert_eq!(concepts.len(), 2);
        assert_eq!(concepts[0].name, "勾股定理");
        assert_eq!(concepts[0].note, "直角三角形三边关系");
        assert_eq!(concepts[1].name, "线积分");
    }

    #[test]
    fn parses_numbered_and_plain_formats() {
        let text =
            "1. 牛顿第一定律 - 惯性定律\n2. 动量守恒：系统总动量不变\n三角函数：正弦余弦关系";
        let concepts = parse_concepts(text);
        assert_eq!(concepts.len(), 3);
        assert_eq!(concepts[0].name, "牛顿第一定律");
        assert_eq!(concepts[0].note, "惯性定律");
        assert_eq!(concepts[1].name, "动量守恒");
        assert_eq!(concepts[2].name, "三角函数");
        assert_eq!(concepts[2].note, "正弦余弦关系");
    }

    #[test]
    fn parses_bold_and_star_bullets() {
        let text = "* **勾股定理** —— 三边关系\n* **极限** —— 趋近";
        let concepts = parse_concepts(text);
        assert_eq!(concepts.len(), 2);
        assert_eq!(concepts[0].name, "勾股定理");
        assert_eq!(concepts[0].note, "三边关系");
    }

    #[test]
    fn skips_headings_and_blanks() {
        let text = "# 概念清单\n\n- 甲：1\n\n## 第二部分\n- 乙：2";
        let concepts = parse_concepts(text);
        assert_eq!(concepts.len(), 2);
    }

    #[test]
    fn dedupes_same_name() {
        let text = "- 极限：说法一\n- 极限：说法二";
        let concepts = parse_concepts(text);
        assert_eq!(concepts.len(), 1);
        assert_eq!(concepts[0].note, "说法一");
    }

    #[test]
    fn name_without_note_is_kept() {
        let concepts = parse_concepts("- 勾股定理");
        assert_eq!(concepts.len(), 1);
        assert_eq!(concepts[0].name, "勾股定理");
        assert_eq!(concepts[0].note, "");
    }

    #[test]
    fn english_concepts_keep_hyphenated_names() {
        // 「REST」这类无名无注的；连字符名字（well-known）不被当分隔符切碎
        let concepts = parse_concepts("- well-known: 众所周知的");
        assert_eq!(concepts[0].name, "well-known");
        assert_eq!(concepts[0].note, "众所周知的");
    }

    #[tokio::test]
    async fn extract_uses_mock_provider() {
        use jojo_llm::{MockProvider, MockReply};
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            jojo_kernel::ArtifactStore::init(dir.path(), "hw", "数学作业", "证明勾股定理").unwrap();
        store
            .save_artifact("draft", "md", "本文讲解勾股定理与三角函数。")
            .unwrap();

        let provider: Arc<dyn Provider> = Arc::new(MockProvider::with_script(
            "mock",
            vec![MockReply::Text(
                "- 勾股定理：直角三角形三边关系\n- 三角函数：正弦余弦".into(),
            )],
        ));
        let concepts = extract_concepts(&provider, &store, "m").await.unwrap();
        assert_eq!(concepts.len(), 2);
        assert_eq!(concepts[0].name, "勾股定理");
    }

    #[tokio::test]
    async fn extract_without_materials_errors() {
        use jojo_llm::MockProvider;
        let dir = tempfile::tempdir().unwrap();
        let store = jojo_kernel::ArtifactStore::init(dir.path(), "hw", "空作业", "x").unwrap();
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::new("mock"));
        let err = extract_concepts(&provider, &store, "m").await.unwrap_err();
        assert!(matches!(err, ExtractError::NoMaterials));
    }

    #[test]
    fn collect_materials_prefers_latest_content_and_skips_noise() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = jojo_kernel::ArtifactStore::init(dir.path(), "hw", "作业", "x").unwrap();
        store.save_artifact("plan", "md", "计划步骤").unwrap();
        store.save_artifact("report", "md", "第一版报告").unwrap();
        store.save_artifact("report", "md", "最终报告内容").unwrap();
        store.save_artifact("review", "md", "审核意见").unwrap();
        store
            .save_artifact("feynman-transcript", "md", "旧费曼对话")
            .unwrap();
        store.save_artifact("card-01", "md", "旧卡片").unwrap();

        let m = collect_materials(&store);
        assert!(m.contains("最终报告内容"));
        assert!(!m.contains("第一版报告"), "只应取最新版");
        assert!(!m.contains("旧费曼对话"), "不应回喂 transcript");
        assert!(!m.contains("旧卡片"), "不应回喂旧卡片");
        assert!(!m.contains("审核意见"), "不应取 review 过程工件");
    }
}
