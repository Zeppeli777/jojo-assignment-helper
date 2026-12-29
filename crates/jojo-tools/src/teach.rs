//! 手把手教学（PLAN.md M4-4）：与「代做」分开的交互模式。
//!
//! 流程（每一步）：
//! 1. **演示**：agent 通过视觉回路在实验软件里完成这一步（全程截图留证）；
//! 2. **跟做**：用户自己动手做同一件事；
//! 3. **校验**：用户确认做完了（截图比对留待 M4-5 增强）；
//! 4. **下一步**：进度落 `teach-progress.json`，随时中断随时续。
//!
//! 教学记录（`NN-teaching-record.md`）+ 截图（`artifacts/screenshots/`）
//! 就是事后回放的材料（M4-5）。

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use jojo_kernel::artifact::ArtifactStore;
use jojo_llm::Provider;

use crate::gui::session::{ComputerUseConfig, ComputerUseSession, StepRecord, StepSink};
use crate::gui::{InputBackend, ScreenCapture, default_input_backend, default_screen_capture};

/// 教学记录工件逻辑名。
pub const TEACH_RECORD_ARTIFACT: &str = "teaching-record";
/// 进度工件逻辑名。
pub const TEACH_PROGRESS_ARTIFACT: &str = "teach-progress";
pub const TEACH_STEPS_ARTIFACT: &str = "teach-steps";

/// 一个教学步骤。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TeachStep {
    pub title: String,
    pub detail: String,
}

/// 从文本解析步骤（markdown 有序列表 / 标题 / 无序列表）。
///
/// 认这些形式：
/// - `1. 打开 MATLAB，新建脚本`
/// - `## 第二步：绘图`
/// - `- 步骤：xxx`
///
/// 非列表/标题行忽略；`标题：详情` 会拆开。
pub fn parse_steps(text: &str) -> Vec<TeachStep> {
    let mut steps = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        // 一级标题（`# 标题`）是文档名，不是步骤；二级及以下才是
        if line.starts_with("# ") || line == "#" {
            continue;
        }
        // 只收列表行与标题行
        if !line.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '*' || c == '#') {
            continue;
        }
        let rest = line
            .trim_start_matches('#')
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start_matches(['.', ')', ' ', '\t'])
            .trim_start_matches(['-', '*', ' ', '\t'])
            .trim();
        if rest.is_empty() {
            continue;
        }
        let (title, detail) = match rest.split_once('：').or_else(|| rest.split_once(':')) {
            Some((t, d)) => (t.trim().to_string(), d.trim().to_string()),
            None => (rest.to_string(), String::new()),
        };
        steps.push(TeachStep { title, detail });
    }
    steps
}

/// 教学进度（落盘，断点续教）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TeachProgress {
    /// 已完成步骤下标（0 起）。
    #[serde(default)]
    pub completed: Vec<usize>,
}

impl TeachProgress {
    pub fn is_done(&self, idx: usize) -> bool {
        self.completed.contains(&idx)
    }

    pub fn mark_done(&mut self, idx: usize) {
        if !self.is_done(idx) {
            self.completed.push(idx);
            self.completed.sort_unstable();
        }
    }

    /// 下一个未完成步骤（没有则 None）。
    pub fn next_pending(&self, total: usize) -> Option<usize> {
        (0..total).find(|i| !self.is_done(*i))
    }
}

/// 教学 I/O 前端（CLI 交互 / 测试脚本）。
#[async_trait]
pub trait TeachIO: Send + Sync {
    /// 步骤开始公告。
    async fn announce(&self, idx: usize, total: usize, step: &TeachStep);
    /// 演示说明（agent 做了什么）。
    async fn demo_note(&self, text: &str);
    /// 截图已保存。
    async fn screenshot_saved(&self, path: &std::path::Path);
    /// 用户跟做了吗（校验）。
    async fn confirm_followed(&self, step: &TeachStep) -> bool;
    /// 提示信息。
    async fn notice(&self, text: &str);
}

/// 教学错误。
#[derive(Debug, thiserror::Error)]
pub enum TeachError {
    #[error("工件协议错误: {0}")]
    Artifact(#[from] jojo_kernel::ArtifactError),

    #[error("视觉回路错误: {0}")]
    Session(#[from] crate::gui::session::SessionError),

    #[error("没有可教的步骤")]
    NoSteps,
}

/// 教学会话。
pub struct TeachSession {
    session: ComputerUseSession,
    io: Arc<dyn TeachIO>,
}

impl std::fmt::Debug for TeachSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeachSession").finish_non_exhaustive()
    }
}

/// 演示期的 step sink：截图落盘（优先标注版）+ 记录动作 + 累积操作轨迹。
struct DemoSink<'a> {
    store: &'a ArtifactStore,
    notes: Vec<String>,
    screenshots: Vec<PathBuf>,
    /// 全程点击落点（跨教学步骤累积，画整条操作轨迹）。
    clicks: &'a mut Vec<(i32, i32)>,
    /// 本步最后一张原图（生成轨迹图用）。
    last_png: Option<Vec<u8>>,
}

impl StepSink for DemoSink<'_> {
    fn on_step(&mut self, record: &StepRecord) {
        self.notes.push(format!(
            "{}. {}{}",
            record.index,
            record.action.summary(),
            if record.ok { "" } else { "（失败）" }
        ));
        // 教学留证优先存标注版（红圈/光标/轨迹/序号），没有则存原图
        let png = record
            .annotated_png
            .as_ref()
            .unwrap_or(&record.screenshot_png);
        match self.store.save_screenshot(png) {
            Ok(path) => self.screenshots.push(path),
            Err(e) => tracing::warn!(error = %e, "截图落盘失败"),
        }
        if let crate::GuiAction::Click { x, y, .. } = record.action {
            self.clicks.push((x, y));
        }
        self.last_png = Some(record.screenshot_png.clone());
    }
}

impl DemoSink<'_> {
    /// 在本步最后一张截图上画全程操作轨迹（整段教学的可视化总结）。
    fn save_trajectory(&self, store: &ArtifactStore, step_no: u32) -> Option<PathBuf> {
        let base = self.last_png.as_ref()?;
        if self.clicks.is_empty() {
            return None;
        }
        let annotations = crate::annotate::demo_annotations(self.clicks, None, step_no);
        let annotated = crate::annotate::annotate_png(base, &annotations).ok()?;
        let dir = store.screenshots_dir();
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("{step_no:02}-trajectory.png"));
        std::fs::write(&path, annotated).ok()?;
        Some(path)
    }
}

impl TeachSession {
    /// 用真实后端构造（Windows）。
    pub fn with_real_backends(
        provider: Arc<dyn Provider>,
        config: ComputerUseConfig,
        io: Arc<dyn TeachIO>,
    ) -> Self {
        Self {
            session: ComputerUseSession::new(
                provider,
                default_screen_capture(),
                default_input_backend(),
                config,
            ),
            io,
        }
    }

    /// 注入后端（测试 / 无 GUI 环境）。
    pub fn new(
        provider: Arc<dyn Provider>,
        config: ComputerUseConfig,
        capture: Arc<dyn ScreenCapture>,
        input: Arc<dyn InputBackend>,
        io: Arc<dyn TeachIO>,
    ) -> Self {
        Self {
            session: ComputerUseSession::new(provider, capture, input, config),
            io,
        }
    }

    /// 挂载本地脱敏变量库（演示键入时瞬态展开，教学记录与回放严格保留占位符）。
    pub fn with_vault(mut self, vault: Arc<jojo_kernel::Vault>) -> Self {
        self.session = self.session.with_vault(vault);
        self
    }

    /// 跑完整教学（从进度断点继续）。
    pub async fn run(
        &self,
        store: &mut ArtifactStore,
        steps: &[TeachStep],
        progress: &mut TeachProgress,
    ) -> Result<(), TeachError> {
        if steps.is_empty() {
            return Err(TeachError::NoSteps);
        }
        let json = serde_json::to_string_pretty(steps).map_err(|e| {
            jojo_kernel::ArtifactError::Corrupt {
                id: store.id().into(),
                reason: e.to_string(),
            }
        })?;
        store.upsert_artifact(TEACH_STEPS_ARTIFACT, "json", &json)?;
        let mut record = store
            .latest(TEACH_RECORD_ARTIFACT)
            .map(|(_, text)| text)
            .unwrap_or_else(|| "# 教学记录\n\n".into());
        // 全程操作轨迹（跨教学步骤累积）
        let mut trail: Vec<(i32, i32)> = Vec::new();
        for (idx, step) in steps.iter().enumerate() {
            if progress.is_done(idx) {
                if !record.contains(&format!("## {}. ", idx + 1)) {
                    record.push_str(&format!(
                        "## {}. {}（已完成，跳过）\n\n",
                        idx + 1,
                        step.title
                    ));
                }
                continue;
            }
            self.io.announce(idx, steps.len(), step).await;

            // 1. 演示（agent 自主完成这一步，全程截图）
            let mut sink = DemoSink {
                store,
                notes: Vec::new(),
                screenshots: Vec::new(),
                clicks: &mut trail,
                last_png: None,
            };
            let task = if step.detail.is_empty() {
                step.title.clone()
            } else {
                format!("{}（{}）", step.title, step.detail)
            };
            let demo = self.session.run(&task, &mut sink).await;
            let demo_summary = match &demo {
                Ok(summary) => {
                    self.io.demo_note(&format!("演示完成：{summary}")).await;
                    summary.clone()
                }
                Err(e) => {
                    self.io.demo_note(&format!("演示失败：{e}")).await;
                    format!("演示失败：{e}")
                }
            };
            let trajectory = sink.save_trajectory(store, idx as u32 + 1);
            for path in &sink.screenshots {
                self.io.screenshot_saved(path).await;
            }
            if let Some(path) = &trajectory {
                self.io.screenshot_saved(path).await;
            }

            // 2+3. 用户跟做并确认
            let followed = self.io.confirm_followed(step).await;
            if followed {
                progress.mark_done(idx);
                self.io.notice(&format!("第 {} 步完成。", idx + 1)).await;
            } else {
                self.io
                    .notice("标记为未完成，下次 resume 会重来这一步。")
                    .await;
            }

            // 4. 记录（每步重写，崩溃无损）
            record.push_str(&format!("## {}. {}\n\n", idx + 1, step.title));
            if !step.detail.is_empty() {
                record.push_str(&format!("{}\n\n", step.detail));
            }
            record.push_str(&format!("- 演示：{demo_summary}\n"));
            record.push_str(&format!(
                "- 用户确认：{}\n",
                if followed { "已跟做" } else { "未确认" }
            ));
            for note in &sink.notes {
                record.push_str(&format!("  - {note}\n"));
            }
            for shot in &sink.screenshots {
                record.push_str(&format!("  - 截图：{}\n", shot.display()));
            }
            if let Some(path) = &trajectory {
                record.push_str(&format!("  - 操作轨迹图：{}\n", path.display()));
            }
            record.push('\n');
            store.upsert_artifact(TEACH_RECORD_ARTIFACT, "md", &record)?;
            save_progress(store, progress)?;
        }
        Ok(())
    }
}

/// 读取进度（无则空进度）。
pub fn load_progress(store: &ArtifactStore) -> TeachProgress {
    store
        .latest(TEACH_PROGRESS_ARTIFACT)
        .and_then(|(_, text)| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// 保存进度。
pub fn save_progress(
    store: &mut ArtifactStore,
    progress: &TeachProgress,
) -> Result<(), jojo_kernel::ArtifactError> {
    let json = serde_json::to_string_pretty(progress).map_err(|e| {
        jojo_kernel::ArtifactError::Corrupt {
            id: store.id().to_string(),
            reason: e.to_string(),
        }
    })?;
    store.upsert_artifact(TEACH_PROGRESS_ARTIFACT, "json", &json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::session::ComputerUseConfig;
    use crate::gui::testing::{RecordingInputBackend, ScriptedScreenCapture};
    use jojo_llm::{MockProvider, MockReply};
    use std::time::Duration;

    /// 脚本化教学 I/O：全部确认跟做。
    struct ScriptedIO {
        announced: std::sync::Mutex<Vec<String>>,
        confirms: std::sync::atomic::AtomicUsize,
    }

    impl ScriptedIO {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                announced: std::sync::Mutex::new(Vec::new()),
                confirms: std::sync::atomic::AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl TeachIO for ScriptedIO {
        async fn announce(&self, idx: usize, total: usize, step: &TeachStep) {
            self.announced
                .lock()
                .unwrap()
                .push(format!("{idx}/{total} {}", step.title));
        }
        async fn demo_note(&self, _text: &str) {}
        async fn screenshot_saved(&self, _path: &std::path::Path) {}
        async fn confirm_followed(&self, _step: &TeachStep) -> bool {
            self.confirms
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }
        async fn notice(&self, _text: &str) {}
    }

    fn steps() -> Vec<TeachStep> {
        parse_steps("1. 打开软件\n2. 新建工程：选空白模板\n3. 运行")
    }

    fn session(io: Arc<dyn TeachIO>) -> TeachSession {
        TeachSession::new(
            Arc::new(MockProvider::with_script(
                "mock",
                vec![MockReply::Text(
                    r#"{"action":"done","summary":"这一步演示完了"}"#.into(),
                )],
            )),
            ComputerUseConfig::new("m").step_delay(Duration::ZERO),
            Arc::new(ScriptedScreenCapture::new(16, 16)),
            Arc::new(RecordingInputBackend::new()),
            io,
        )
    }

    #[test]
    fn parses_numbered_and_detailed_steps() {
        let steps = steps();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].title, "打开软件");
        assert_eq!(steps[1].title, "新建工程");
        assert_eq!(steps[1].detail, "选空白模板");
        assert_eq!(steps[2].title, "运行");
    }

    #[test]
    fn skips_document_title_h1() {
        let steps = parse_steps(
            "# 物理实验报告

1. 打开软件
2. 搭电路",
        );
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].title, "打开软件");
    }

    #[test]
    fn parses_heading_and_bullet_steps() {
        let steps = parse_steps("## 第二步：绘图\n- 步骤：保存\n普通文字行不算");
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].title, "第二步");
        assert_eq!(steps[0].detail, "绘图");
        assert_eq!(steps[1].title, "步骤");
        assert_eq!(steps[1].detail, "保存");
    }

    #[test]
    fn progress_roundtrip_and_resume() {
        let mut p = TeachProgress::default();
        p.mark_done(0);
        p.mark_done(0); // 幂等
        p.mark_done(2);
        assert_eq!(p.completed, vec![0, 2]);
        assert!(p.is_done(0));
        assert!(!p.is_done(1));
        assert_eq!(p.next_pending(3), Some(1));
        // total=1 时只有下标 0（已完成）→ 无待办
        assert_eq!(p.next_pending(1), None);

        let json = serde_json::to_string(&p).unwrap();
        let back: TeachProgress = serde_json::from_str(&json).unwrap();
        assert_eq!(back, p);
    }

    #[tokio::test]
    async fn full_teach_run_records_everything() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            jojo_kernel::ArtifactStore::init(dir.path(), "hw", "实验作业", "x").unwrap();
        let io = ScriptedIO::new();
        let s = session(io.clone());
        let mut progress = TeachProgress::default();

        s.run(&mut store, &steps(), &mut progress).await.unwrap();

        assert_eq!(progress.completed, vec![0, 1, 2]);
        assert_eq!(io.announced.lock().unwrap().len(), 3);
        assert_eq!(io.confirms.load(std::sync::atomic::Ordering::SeqCst), 3);
        let (_, record) = store.latest(TEACH_RECORD_ARTIFACT).unwrap();
        assert!(record.contains("教学记录"));
        assert!(record.contains("打开软件"));
        assert!(record.contains("已跟做"));
        assert!(record.contains("演示：这一步演示完了"));
        // 每步一张截图
        assert_eq!(store.list_screenshots().len(), 3);
        // 进度落盘可恢复
        save_progress(&mut store, &progress).unwrap();
        assert_eq!(load_progress(&store).completed, vec![0, 1, 2]);
    }

    #[tokio::test]
    async fn resume_skips_completed_steps() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            jojo_kernel::ArtifactStore::init(dir.path(), "hw", "实验作业", "x").unwrap();
        let io = ScriptedIO::new();
        let s = session(io.clone());
        let mut progress = TeachProgress::default();
        progress.mark_done(0);

        s.run(&mut store, &steps(), &mut progress).await.unwrap();

        let announced = io.announced.lock().unwrap();
        assert_eq!(announced.len(), 2);
        assert!(announced[0].contains("新建工程"));
        let (_, record) = store.latest(TEACH_RECORD_ARTIFACT).unwrap();
        assert!(record.contains("已完成，跳过"));
    }

    #[tokio::test]
    async fn unconfirmed_step_not_marked_done() {
        struct DeclineIO;

        #[async_trait]
        impl TeachIO for DeclineIO {
            async fn announce(&self, _i: usize, _t: usize, _s: &TeachStep) {}
            async fn demo_note(&self, _t: &str) {}
            async fn screenshot_saved(&self, _p: &std::path::Path) {}
            async fn confirm_followed(&self, _s: &TeachStep) -> bool {
                false
            }
            async fn notice(&self, _t: &str) {}
        }
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            jojo_kernel::ArtifactStore::init(dir.path(), "hw", "实验作业", "x").unwrap();
        let s = session(Arc::new(DeclineIO));
        let mut progress = TeachProgress::default();
        s.run(&mut store, &steps(), &mut progress).await.unwrap();
        assert!(progress.completed.is_empty(), "未确认的步骤不应标记完成");
        let (_, record) = store.latest(TEACH_RECORD_ARTIFACT).unwrap();
        assert!(record.contains("未确认"));
    }

    #[tokio::test]
    async fn trajectory_image_is_written() {
        // 演示中有两次点击 → 应产出 NN-trajectory.png（整段轨迹图）
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            jojo_kernel::ArtifactStore::init(dir.path(), "hw", "实验作业", "x").unwrap();
        let io = ScriptedIO::new();
        let s = TeachSession::new(
            Arc::new(MockProvider::with_script(
                "mock",
                vec![
                    MockReply::Text(r#"{"action":"click","x":10,"y":10}"#.into()),
                    MockReply::Text(r#"{"action":"click","x":60,"y":40}"#.into()),
                    MockReply::Text(r#"{"action":"done","summary":"演示完"}"#.into()),
                ],
            )),
            ComputerUseConfig::new("m").step_delay(Duration::ZERO),
            Arc::new(ScriptedScreenCapture::new(120, 90)),
            Arc::new(RecordingInputBackend::new()),
            io,
        );
        let mut progress = TeachProgress::default();
        s.run(&mut store, &steps(), &mut progress).await.unwrap();

        let dir_path = store.screenshots_dir();
        let names: Vec<String> = std::fs::read_dir(&dir_path)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().any(|n| n.ends_with("-trajectory.png")),
            "应生成轨迹图，实际文件：{names:?}"
        );
        // 教学记录里引用了轨迹图
        let (_, record) = store.latest(TEACH_RECORD_ARTIFACT).unwrap();
        assert!(record.contains("操作轨迹图"), "记录应引用轨迹图");
    }

    #[tokio::test]
    async fn no_steps_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            jojo_kernel::ArtifactStore::init(dir.path(), "hw", "实验作业", "x").unwrap();
        let s = session(ScriptedIO::new());
        let mut progress = TeachProgress::default();
        let err = s.run(&mut store, &[], &mut progress).await.unwrap_err();
        assert!(matches!(err, TeachError::NoSteps));
    }
}
