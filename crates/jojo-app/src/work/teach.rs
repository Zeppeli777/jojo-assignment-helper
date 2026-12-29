use anyhow::{Context, Result, ensure};
use jojo_tools::teach::{
    TEACH_PROGRESS_ARTIFACT, TEACH_RECORD_ARTIFACT, TEACH_STEPS_ARTIFACT, parse_steps,
    save_progress,
};

use crate::{ArtifactStore, Host, TeachProgress, TeachStep};

#[derive(Clone, Debug)]
pub struct Lesson {
    pub step: TeachStep,
    pub screenshots: Vec<String>,
    pub trajectory: Option<String>,
    pub summary: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TeachSnapshot {
    pub lessons: Vec<Lesson>,
    pub progress: TeachProgress,
    pub record: String,
    /// 包含旧版记录中没有步骤索引的截图。
    pub history: Vec<String>,
}

impl TeachSnapshot {
    pub fn next(&self) -> Option<usize> {
        self.progress.next_pending(self.lessons.len())
    }

    pub fn completed(&self) -> usize {
        (0..self.lessons.len())
            .filter(|i| self.progress.is_done(*i))
            .count()
    }
}

impl Host {
    pub fn teach_snapshot(&self, id: &str) -> Result<TeachSnapshot> {
        TeachSnapshot::read(&self.open_assignment(id)?)
    }

    /// 仅允许工件目录中实际存在的 PNG，绝不按 Markdown 中的绝对路径读取文件。
    pub fn lesson_image(&self, id: &str, name: &str) -> Result<Vec<u8>> {
        let store = self.open_assignment(id)?;
        let path = store
            .list_screenshots()
            .into_iter()
            .find(|p| p.file_name().and_then(|f| f.to_str()) == Some(name))
            .context("截图不存在")?;
        ensure!(!path.is_symlink(), "不读取截图目录中的符号链接");
        Ok(std::fs::read(path)?)
    }
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let (number, title) = line.strip_prefix("## ")?.split_once(". ")?;
    Some((
        number.parse::<usize>().ok()?.checked_sub(1)?,
        title.trim_end_matches("（已完成，跳过）"),
    ))
}

/// 续教优先沿用已存步骤，避免把上次 --steps-file 的进度套用到其他计划。
pub fn load_teaching_steps(store: &ArtifactStore) -> Result<Vec<TeachStep>> {
    if let Some((_, json)) = store.latest(TEACH_STEPS_ARTIFACT) {
        return serde_json::from_str(&json).context("教学步骤损坏");
    }
    for name in ["plan", "analysis"] {
        if let Some((_, text)) = store.latest(name) {
            let parsed = parse_steps(&text);
            if !parsed.is_empty() {
                return Ok(parsed);
            }
        }
    }
    Ok(Vec::new())
}

// 旧版只有记录时仍可回放。回放标题不作为自动演示的指令。
fn recorded_steps(record: &str) -> Vec<TeachStep> {
    let mut steps = vec![];
    for (idx, title) in record.lines().filter_map(heading) {
        if idx == steps.len() {
            steps.push(TeachStep {
                title: title.into(),
                detail: String::new(),
            });
        }
    }
    steps
}

impl TeachSnapshot {
    /// CLI 回放与桌面面板使用同一套步骤索引和进度校验。
    pub fn read(store: &ArtifactStore) -> Result<Self> {
        let record = store
            .latest(TEACH_RECORD_ARTIFACT)
            .map(|(_, text)| text)
            .unwrap_or_default();
        let mut steps = load_teaching_steps(store)?;
        if steps.is_empty() {
            steps = recorded_steps(&record);
        }
        let mut lessons: Vec<_> = steps
            .into_iter()
            .map(|step| Lesson {
                step,
                screenshots: Vec::new(),
                trajectory: None,
                summary: None,
            })
            .collect();
        let progress = match store.latest(TEACH_PROGRESS_ARTIFACT) {
            Some((_, json)) => serde_json::from_str(&json).context("教学进度损坏，已保留原文件")?,
            None => TeachProgress::default(),
        };
        let mut history: Vec<_> = store
            .list_screenshots()
            .into_iter()
            .filter_map(|p| p.file_name()?.to_str().map(str::to_string))
            .collect();
        history.sort_by_key(|file| {
            file.split('-')
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(usize::MAX)
        });
        let mut index = None;
        for line in record.lines() {
            if line.starts_with("## ") {
                index = heading(line).map(|(i, _)| i);
            }
            let Some(lesson) = index.and_then(|i| lessons.get_mut(i)) else {
                continue;
            };
            let line = line.trim();
            if let Some(text) = line.strip_prefix("- 演示：") {
                lesson.summary = Some(text.to_string());
            } else if let Some(path) = line.strip_prefix("- 截图：") {
                let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
                if history.iter().any(|f| f == file)
                    && !lesson.screenshots.iter().any(|f| f == file)
                {
                    lesson.screenshots.push(file.into());
                }
            }
        }
        let has_mapping = lessons.iter().any(|l| !l.screenshots.is_empty());
        for (idx, lesson) in lessons.iter_mut().enumerate() {
            let trail = format!("{:02}-trajectory.png", idx + 1);
            lesson.trajectory = history.iter().find(|f| **f == trail).cloned();
            if !has_mapping {
                let step = format!("{:02}-step.png", idx + 1);
                if history.contains(&step) {
                    lesson.screenshots.push(step);
                }
            }
        }
        // 原始截图按视觉回路计数，轨迹按教学步骤计数，两者的序号不能直接混排。
        let mut ordered = Vec::with_capacity(history.len());
        let mut seen = std::collections::HashSet::new();
        for file in lessons
            .iter()
            .flat_map(|l| l.screenshots.iter().chain(&l.trajectory))
            .chain(&history)
        {
            if seen.insert(file) {
                ordered.push(file.clone());
            }
        }
        Ok(TeachSnapshot {
            lessons,
            progress,
            record,
            history: ordered,
        })
    }
}

pub(super) fn confirm(
    store: &mut ArtifactStore,
    index: usize,
    expected: TeachStep,
) -> Result<TeachSnapshot> {
    let mut current = TeachSnapshot::read(store)?;
    ensure!(
        current.next() == Some(index) && current.lessons[index].step == expected,
        "教学步骤或进度已变更，请刷新后确认当前步骤"
    );
    current.progress.mark_done(index);
    if current.record.is_empty() {
        current.record.push_str("# 教学记录\n\n");
    }
    current.record.push_str(&format!(
        "\n## {}. {}\n\n- 用户确认：已跟做\n\n",
        index + 1,
        expected.title
    ));
    store.upsert_artifact(TEACH_RECORD_ARTIFACT, "md", &current.record)?;
    save_progress(store, &current.progress)?;
    Ok(current)
}
