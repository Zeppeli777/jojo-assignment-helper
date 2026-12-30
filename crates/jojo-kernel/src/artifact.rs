//! ArtifactStore：`.jojo/assignments/<id>/` 纯文件工件协议（PLAN.md M2-1）。
//!
//! ```text
//! .jojo/assignments/<id>/
//! ├── assignment.json      # 原始需求 + 元数据（含当前 phase——状态即文件）
//! ├── artifacts/
//! │   ├── 01-analysis.md   # 序号-逻辑名[.v版本].扩展名
//! │   ├── 02-plan.json
//! │   └── 04-review.v2.md  # 修订产生的第二版
//! └── audit.log            # 审批/节点决定（JSONL 追加）
//! ```
//!
//! 约定：
//! - **纯文件无锁**：进程被杀后 `open` 即恢复全部状态（M2-7 resume 的基础）；
//! - **原子写**：`*.tmp` + rename，杜绝半截 JSON；
//! - `.jojo/` 进 git、可 diff（S2）：文件名稳定、内容纯文本；
//! - 序号按逻辑名首次出现顺序分配并持久化，版本号按重写次数递增。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::approval::now_ms;
use crate::phase::Phase;

/// 工作区内相对根目录：`.jojo/assignments/`。
pub const ASSIGNMENTS_DIR: &str = ".jojo/assignments";

/// `assignment.json`：原始需求 + 元数据 + 当前状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssignmentMeta {
    pub id: String,
    pub title: String,
    /// 原始需求全文（assignment.md 的内容）。
    pub source: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    /// 当前阶段（状态即文件）。
    pub phase: Phase,
    /// 暂停标志（引擎在节点间隙检查；不进阶段表）。
    pub paused: bool,
    /// review 打回累计次数。
    pub revision: u32,
    /// 引擎游标：下一个待执行节点的下标（断点恢复的权威位置）。
    #[serde(default)]
    pub cursor: u32,
    /// 已实际执行的节点。跳过的修订节点不能靠 cursor 判定为已完成。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub completed_nodes: Vec<String>,
    /// 工件已落盘、尚未确认的卡点。重启时继续审阅同一版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<PendingCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// 数字游标对应的节点顺序，用于识别同名 YAML 增删或重排节点。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub node_order: Vec<String>,
    /// 逻辑名 → 序号（首次保存时分配，之后稳定）。
    #[serde(default)]
    pub artifact_seq: BTreeMap<String, u32>,
}

/// 一个工件的引用（逻辑坐标，不含内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub seq: u32,
    pub name: String,
    pub ext: String,
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCheckpoint {
    pub node: String,
    pub artifact: ArtifactRef,
}

impl ArtifactRef {
    pub fn is_markdown(&self) -> bool {
        self.ext.eq_ignore_ascii_case("md") || self.ext.eq_ignore_ascii_case("markdown")
    }

    /// 文件名：`01-analysis.md` / `01-analysis.v2.md`。
    pub fn file_name(&self) -> String {
        if self.version <= 1 {
            format!("{:02}-{}.{}", self.seq, self.name, self.ext)
        } else {
            format!(
                "{:02}-{}.v{}.{}",
                self.seq, self.name, self.version, self.ext
            )
        }
    }

    pub fn path_in(&self, artifacts_dir: &Path) -> PathBuf {
        artifacts_dir.join(self.file_name())
    }
}

impl std::fmt::Display for ArtifactRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.file_name())
    }
}

/// 工件协议错误。
#[derive(Debug, thiserror::Error)]
pub enum ArtifactError {
    #[error("作业不存在: {id}（目录 {} 缺失）", .dir.display())]
    NotFound { id: String, dir: PathBuf },

    /// 作业已存在（init 不覆盖；要继续请用 `open`/resume）。
    #[error("作业 {id} 已存在（{}）；继续它请用 resume，不要重复 init", .dir.display())]
    Exists { id: String, dir: PathBuf },

    #[error("作业 {id} 的 assignment.json 损坏: {reason}")]
    Corrupt { id: String, reason: String },

    #[error("作业需要流水线 {expected}，当前为 {actual}")]
    WorkflowMismatch { expected: String, actual: String },

    #[error("流水线 {0} 的节点顺序已变化，请使用作业原始定义恢复")]
    NodeOrderChanged(String),

    /// 阶段转移非法（来自 [`crate::phase`]）。
    #[error("阶段转移非法: {0}")]
    IllegalPhase(#[from] crate::phase::IllegalPhaseTransition),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

/// 工件存储。
pub struct ArtifactStore {
    /// `<workspace>/.jojo/assignments/<id>`。
    root: PathBuf,
    meta: AssignmentMeta,
}

impl std::fmt::Debug for ArtifactStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArtifactStore")
            .field("id", &self.meta.id)
            .field("phase", &self.meta.phase)
            .field("paused", &self.meta.paused)
            .finish()
    }
}

fn reject_link(path: &Path) -> std::io::Result<()> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT，含 junction
    };
    #[cfg(not(windows))]
    let linked = meta.is_symlink();
    if linked {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "作业路径不接受链接",
        ));
    }
    Ok(())
}

/// 原子写：`*.tmp` + rename。
fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_file_name(format!(
        "{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    reject_link(&tmp)?;
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl ArtifactStore {
    pub fn validate_id(id: &str) -> Result<(), ArtifactError> {
        if id.trim().is_empty()
            || id.ends_with(['.', ' '])
            || id.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
            || id.chars().any(char::is_control)
            || id.contains("..")
        {
            return Err(ArtifactError::Corrupt {
                id: id.to_string(),
                reason: "id 为空或含非法路径字符".into(),
            });
        }
        Ok(())
    }

    /// 每一层分别验证，避免已有目录联接、文件链接将读写引到另一个作业或工作区外。
    fn checked_root(workspace: &Path, id: Option<&str>) -> Result<PathBuf, ArtifactError> {
        let mut root = workspace.to_owned();
        for part in [".jojo", "assignments"].into_iter().chain(id) {
            root.push(part);
            reject_link(&root)?;
        }
        if id.is_some() {
            for name in [
                "assignment.json",
                "assignment.json.tmp",
                "artifacts",
                "audit.log",
            ] {
                reject_link(&root.join(name))?;
            }
        }
        Ok(root)
    }

    /// 新建作业：建目录、写 assignment.json。
    pub fn init(
        workspace: &Path,
        id: &str,
        title: &str,
        source: &str,
    ) -> Result<Self, ArtifactError> {
        Self::validate_id(id)?;
        let root = Self::checked_root(workspace, Some(id))?;
        if root.join("assignment.json").exists() {
            return Err(ArtifactError::Exists {
                id: id.to_string(),
                dir: root,
            });
        }
        std::fs::create_dir_all(root.join("artifacts"))?;
        let meta = AssignmentMeta {
            id: id.to_string(),
            title: title.to_string(),
            source: source.to_string(),
            created_ms: now_ms(),
            updated_ms: now_ms(),
            phase: Phase::Draft,
            paused: false,
            revision: 0,
            cursor: 0,
            completed_nodes: Vec::new(),
            checkpoint: None,
            workflow: None,
            node_order: Vec::new(),
            artifact_seq: BTreeMap::new(),
        };
        let mut store = Self { root, meta };
        store.flush_meta()?;
        Ok(store)
    }

    /// 打开既有作业（进程重启/恢复的入口：状态全从文件读）。
    pub fn open(workspace: &Path, id: &str) -> Result<Self, ArtifactError> {
        Self::validate_id(id)?;
        let root = Self::checked_root(workspace, Some(id))?;
        let meta_path = root.join("assignment.json");
        if !meta_path.exists() {
            return Err(ArtifactError::NotFound {
                id: id.to_string(),
                dir: root,
            });
        }
        let meta = Self::read_meta(&meta_path, id)?;
        Ok(Self { root, meta })
    }

    fn read_meta(path: &Path, id: &str) -> Result<AssignmentMeta, ArtifactError> {
        let text = std::fs::read_to_string(path)?;
        let meta: AssignmentMeta =
            serde_json::from_str(&text).map_err(|e| ArtifactError::Corrupt {
                id: id.to_string(),
                reason: e.to_string(),
            })?;
        if meta.id != id {
            return Err(ArtifactError::Corrupt {
                id: id.into(),
                reason: "目录与元数据中的作业 ID 不一致".into(),
            });
        }
        Ok(meta)
    }

    /// 列出全部作业 id（字典序）。
    pub fn list_ids(workspace: &Path) -> Result<Vec<String>, ArtifactError> {
        let dir = Self::checked_root(workspace, None)?;
        let mut ids = Vec::new();
        if !dir.exists() {
            return Ok(ids);
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Some(name) = entry.file_name().to_str()
            {
                ids.push(name.to_string());
            }
        }
        ids.sort();
        Ok(ids)
    }

    // ---------------------------------------------------------------- 访问器

    pub fn id(&self) -> &str {
        &self.meta.id
    }

    pub fn meta(&self) -> &AssignmentMeta {
        &self.meta
    }

    pub fn phase(&self) -> Phase {
        self.meta.phase
    }

    pub fn is_paused(&self) -> bool {
        self.meta.paused
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn artifacts_dir(&self) -> PathBuf {
        self.root.join("artifacts")
    }

    pub fn audit_path(&self) -> PathBuf {
        self.root.join("audit.log")
    }

    pub fn assignment_path(&self) -> PathBuf {
        self.root.join("assignment.json")
    }

    // ---------------------------------------------------------------- 状态变更（落盘）

    /// 设置阶段并持久化。
    pub fn set_phase(&mut self, phase: Phase) -> Result<(), ArtifactError> {
        self.meta.phase = phase;
        self.flush_meta()
    }

    /// 走一次阶段转移（非法转移返回错误且不落盘）。
    pub fn advance(&mut self, event: crate::phase::PhaseEvent) -> Result<Phase, ArtifactError> {
        let next = self.meta.phase.transition(event)?;
        self.meta.phase = next;
        self.flush_meta()?;
        Ok(next)
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<(), ArtifactError> {
        self.meta.paused = paused;
        self.flush_meta()
    }

    /// 设置引擎游标（下一个待执行节点下标）。
    pub fn set_cursor(&mut self, cursor: u32) -> Result<(), ArtifactError> {
        self.meta.cursor = cursor;
        self.flush_meta()
    }

    /// 首个节点执行前就记录定义，避免它中途退出后丢失极速或自定义流程。
    pub fn bind_workflow(
        &mut self,
        workflow: &str,
        nodes: Vec<String>,
    ) -> Result<(), ArtifactError> {
        if let Some(name) = &self.meta.workflow {
            if name != workflow {
                return Err(ArtifactError::WorkflowMismatch {
                    expected: name.clone(),
                    actual: workflow.into(),
                });
            }
            if !self.meta.node_order.is_empty() {
                if self.meta.node_order != nodes {
                    return Err(ArtifactError::NodeOrderChanged(workflow.to_owned()));
                }
                return Ok(());
            }
        }
        self.meta.workflow = Some(workflow.to_owned());
        self.meta.node_order = nodes;
        self.flush_meta()
    }

    /// 游标、执行记录与待审批版本必须在同一次元数据写入中更新。
    pub fn finish_node(
        &mut self,
        node: &str,
        next: u32,
        checkpoint: Option<ArtifactRef>,
    ) -> Result<(), ArtifactError> {
        if !self.meta.completed_nodes.iter().any(|n| n == node) {
            self.meta.completed_nodes.push(node.to_owned());
        }
        self.meta.cursor = next;
        self.meta.checkpoint = checkpoint.map(|artifact| PendingCheckpoint {
            node: node.to_owned(),
            artifact,
        });
        self.meta.paused = self.meta.checkpoint.is_some();
        self.flush_meta()
    }

    /// 等待审批时，其他前端也可能保存进度。允许新增无关工件，但旧窗口
    /// 不得覆盖已更新的要求、游标或其他窗口完成的审批。
    pub fn approve_checkpoint(&mut self) -> Result<bool, ArtifactError> {
        let current = Self::read_meta(&self.assignment_path(), self.id())?;
        let mut expected = self.meta.clone();
        expected.updated_ms = current.updated_ms;
        expected.artifact_seq.clone_from(&current.artifact_seq);
        if current.checkpoint.is_none() || current != expected {
            return Ok(false);
        }
        self.meta = current;
        self.meta.checkpoint = None;
        self.meta.paused = false;
        self.flush_meta()?;
        Ok(true)
    }

    pub fn bump_revision(&mut self) -> Result<u32, ArtifactError> {
        self.meta.revision += 1;
        self.flush_meta()?;
        Ok(self.meta.revision)
    }

    fn flush_meta(&mut self) -> Result<(), ArtifactError> {
        self.meta.updated_ms = now_ms();
        let text =
            serde_json::to_string_pretty(&self.meta).map_err(|e| ArtifactError::Corrupt {
                id: self.meta.id.clone(),
                reason: e.to_string(),
            })?;
        atomic_write(&self.assignment_path(), &text)?;
        Ok(())
    }

    // ---------------------------------------------------------------- 工件

    /// 保存一个工件（按逻辑名分配/复用序号，版本号递增）。
    pub fn save_artifact(
        &mut self,
        name: &str,
        ext: &str,
        content: &str,
    ) -> Result<ArtifactRef, ArtifactError> {
        let artifacts_dir = self.artifacts_dir();
        std::fs::create_dir_all(&artifacts_dir)?;

        // 序号：首次出现的逻辑名分配下一个
        let seq = match self.meta.artifact_seq.get(name) {
            Some(s) => *s,
            None => {
                let next = self.meta.artifact_seq.values().copied().max().unwrap_or(0) + 1;
                self.meta.artifact_seq.insert(name.to_string(), next);
                next
            }
        };
        // 版本：扫描已有文件取最大版本 + 1
        let mut version = 0u32;
        for entry in std::fs::read_dir(&artifacts_dir)? {
            let entry = entry?;
            if let Some(found) = parse_artifact_file_name(&entry.file_name().to_string_lossy())
                && found.name == name
            {
                version = version.max(found.version);
            }
        }
        let artifact = ArtifactRef {
            seq,
            name: name.to_string(),
            ext: ext.to_string(),
            version: version + 1,
        };
        atomic_write(&artifact.path_in(&artifacts_dir), content)?;
        self.flush_meta()?;
        Ok(artifact)
    }

    /// 覆盖写一个工件（保持 `version = 1` 原地原子更新，不膨胀 `.v2/.v3` 文件）。
    /// 适合教学进度、对话记录等频繁刷新的状态性工件。
    pub fn upsert_artifact(
        &mut self,
        name: &str,
        ext: &str,
        content: &str,
    ) -> Result<ArtifactRef, ArtifactError> {
        let artifacts_dir = self.artifacts_dir();
        std::fs::create_dir_all(&artifacts_dir)?;

        let seq = match self.meta.artifact_seq.get(name) {
            Some(s) => *s,
            None => {
                let next = self.meta.artifact_seq.values().copied().max().unwrap_or(0) + 1;
                self.meta.artifact_seq.insert(name.to_string(), next);
                next
            }
        };
        let artifact = ArtifactRef {
            seq,
            name: name.to_string(),
            ext: ext.to_string(),
            version: 1,
        };
        atomic_write(&artifact.path_in(&artifacts_dir), content)?;
        self.flush_meta()?;
        Ok(artifact)
    }

    /// 全部工件（按序号排序）。
    pub fn list(&self) -> Vec<ArtifactRef> {
        let mut refs = Vec::new();
        if let Ok(entries) = std::fs::read_dir(self.artifacts_dir()) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_file())
                    && let Some(found) =
                        parse_artifact_file_name(&entry.file_name().to_string_lossy())
                    && entry.file_name() == std::ffi::OsStr::new(&found.file_name())
                {
                    refs.push(found);
                }
            }
        }
        refs.sort_by_key(|r| (r.seq, r.version));
        refs
    }

    /// 某逻辑名的全部版本（按版本升序）。
    pub fn versions(&self, name: &str) -> Vec<ArtifactRef> {
        self.list().into_iter().filter(|r| r.name == name).collect()
    }

    /// 仅匹配清单中的完整文件名或逻辑名，不把前端传入的字符串拼进路径。
    pub fn resolve(&self, selector: &str) -> Option<ArtifactRef> {
        let files = self.list();
        files
            .iter()
            .find(|a| a.file_name() == selector)
            .cloned()
            .or_else(|| files.into_iter().rev().find(|a| a.name == selector))
    }

    /// 某逻辑名的最新版本内容。
    pub fn latest(&self, name: &str) -> Option<(ArtifactRef, String)> {
        let artifact = self.versions(name).pop()?;
        let text = std::fs::read_to_string(artifact.path_in(&self.artifacts_dir())).ok()?;
        Some((artifact, text))
    }

    /// 读一个工件的内容。
    pub fn read(&self, artifact: &ArtifactRef) -> Result<String, ArtifactError> {
        Ok(std::fs::read_to_string(
            artifact.path_in(&self.artifacts_dir()),
        )?)
    }

    /// 截图目录（`artifacts/screenshots/`）。
    pub fn screenshots_dir(&self) -> PathBuf {
        self.artifacts_dir().join("screenshots")
    }

    /// 保存一张截图（PNG 字节）到 `artifacts/screenshots/NN-step.png`。
    /// 跟随最大帧号递增，忽略轨迹图，缺帧时也不会覆盖已有截图。
    pub fn save_screenshot(&self, png: &[u8]) -> Result<PathBuf, ArtifactError> {
        let dir = self.screenshots_dir();
        std::fs::create_dir_all(&dir)?;
        let last = std::fs::read_dir(&dir)?
            .filter_map(|e| {
                e.ok()?
                    .file_name()
                    .to_str()?
                    .strip_suffix("-step.png")?
                    .parse::<u64>()
                    .ok()
            })
            .max()
            .unwrap_or(0);
        let next = last
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("截图序号超出范围"))?;
        let path = dir.join(format!("{next:02}-step.png"));
        std::io::Write::write_all(&mut std::fs::File::create_new(&path)?, png)?;
        Ok(path)
    }

    /// 全部截图（按文件名排序）。
    pub fn list_screenshots(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(self.screenshots_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|x| x == "png") {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }
}

/// 解析 `NN-name[.vN].ext` 文件名（`tmp` 文件与杂项忽略）。
pub fn parse_artifact_file_name(file_name: &str) -> Option<ArtifactRef> {
    if file_name.ends_with(".tmp") {
        return None;
    }
    let (seq_part, rest) = file_name.split_once('-')?;
    let seq: u32 = seq_part.parse().ok()?;
    // rest = name[.vN].ext
    let (stem, ext) = rest.rsplit_once('.')?;
    if let Some((name, ver)) = stem.rsplit_once(".v") {
        let version: u32 = ver.parse().ok()?;
        Some(ArtifactRef {
            seq,
            name: name.to_string(),
            ext: ext.to_string(),
            version,
        })
    } else {
        Some(ArtifactRef {
            seq,
            name: stem.to_string(),
            ext: ext.to_string(),
            version: 1,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase::{Phase, PhaseEvent};

    #[test]
    fn selectors_never_interpret_paths_or_temporary_files() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = ArtifactStore::init(tmp.path(), "中文-作业", "a", "b").unwrap();
        let v1 = store.save_artifact("report", "md", "一").unwrap();
        let v2 = store.save_artifact("report", "md", "二").unwrap();
        assert_eq!(store.resolve("report").unwrap(), v2);
        assert_eq!(store.resolve(&v1.file_name()).unwrap(), v1);
        std::fs::write(store.artifacts_dir().join("01-report.v3.md.tmp"), "tmp").unwrap();
        std::fs::create_dir(store.artifacts_dir().join("01-report.v4.md")).unwrap();
        assert_eq!(store.list(), [v1, v2]);
        for id in ["x/../z", r"x\z", "Z:", "a.", "b ", "q\0q"] {
            assert!(ArtifactStore::validate_id(id).is_err());
            assert!(store.resolve(id).is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn linked_store_or_artifacts_directory_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ArtifactStore::init(tmp.path(), "a", "t", "s").unwrap();
        std::os::unix::fs::symlink(store.root(), store.root().with_file_name("b")).unwrap();
        assert!(ArtifactStore::open(tmp.path(), "b").is_err());
        std::fs::remove_dir(store.artifacts_dir()).unwrap();
        std::os::unix::fs::symlink(tmp.path(), store.artifacts_dir()).unwrap();
        assert!(ArtifactStore::open(tmp.path(), "a").is_err());
    }

    fn ws() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        (dir, path)
    }

    #[test]
    fn stale_approval_never_rewinds_another_window_or_discards_unrelated_artifacts() {
        let (_guard, path) = ws();
        let mut pending = ArtifactStore::init(&path, "hw", "实验", "题目").unwrap();
        let report = pending.save_artifact("report", "md", "正文").unwrap();
        pending.finish_node("solve", 1, Some(report)).unwrap();
        let open = || ArtifactStore::open(&path, "hw").unwrap();
        let mut second_window = open();
        let card = open().save_artifact("card-01", "md", "复习卡").unwrap();
        assert!(pending.approve_checkpoint().unwrap());
        pending.set_phase(Phase::Archived).unwrap();
        let saved = open();
        assert_eq!(saved.meta().artifact_seq.get("card-01"), Some(&card.seq));
        assert!(!second_window.approve_checkpoint().unwrap());
        assert_eq!(open().meta(), saved.meta());
    }

    #[test]
    fn assignment_id_must_match_its_directory() {
        let (_guard, path) = ws();
        let a = ArtifactStore::init(&path, "a", "实验一", "x").unwrap();
        let b = ArtifactStore::init(&path, "b", "实验二", "y").unwrap();
        std::fs::copy(a.assignment_path(), b.assignment_path()).unwrap();
        assert!(matches!(
            ArtifactStore::open(&path, "b"),
            Err(ArtifactError::Corrupt { .. })
        ));
    }

    #[test]
    fn screenshot_sequence_ignores_trajectories_and_preserves_frames_after_gaps() {
        let (_guard, path) = ws();
        let store = ArtifactStore::init(&path, "hw", "实验", "题目").unwrap();
        store.save_screenshot(b"first").unwrap();
        let dir = store.screenshots_dir();
        std::fs::write(dir.join("01-trajectory.png"), b"trail").unwrap();
        assert_eq!(
            store.save_screenshot(b"next").unwrap(),
            dir.join("02-step.png")
        );
        std::fs::write(dir.join("05-step.png"), b"keep").unwrap();
        assert_eq!(
            store.save_screenshot(b"later").unwrap(),
            dir.join("06-step.png")
        );
        assert_eq!(std::fs::read(dir.join("05-step.png")).unwrap(), b"keep");
    }

    #[test]
    fn init_creates_protocol_layout() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业一", "证明勾股定理").unwrap();
        assert!(store.assignment_path().exists());
        assert!(store.artifacts_dir().is_dir());
        assert_eq!(store.phase(), Phase::Draft);
        assert_eq!(store.meta().title, "作业一");
        assert_eq!(store.meta().source, "证明勾股定理");

        // 目录协议
        let root = ws.join(ASSIGNMENTS_DIR).join("hw1");
        assert!(root.join("artifacts").is_dir());
        assert_eq!(store.audit_path(), root.join("audit.log"));
    }

    #[test]
    fn init_rejects_bad_id() {
        let (_g, ws) = ws();
        assert!(ArtifactStore::init(&ws, "../evil", "t", "s").is_err());
        assert!(ArtifactStore::init(&ws, "a/b", "t", "s").is_err());
        assert!(ArtifactStore::init(&ws, "", "t", "s").is_err());
    }

    #[test]
    fn save_artifact_assigns_seq_and_bumps_version() {
        let (_g, ws) = ws();
        let mut store = ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();

        let a1 = store.save_artifact("analysis", "md", "第一版分析").unwrap();
        assert_eq!(a1.file_name(), "01-analysis.md");
        assert_eq!(a1.seq, 1);
        assert_eq!(a1.version, 1);

        // 新逻辑名 → 新序号
        let plan = store.save_artifact("plan", "json", "{}").unwrap();
        assert_eq!(plan.file_name(), "02-plan.json");

        // 重写 → 版本递增，序号稳定
        let a2 = store.save_artifact("analysis", "md", "第二版分析").unwrap();
        assert_eq!(a2.seq, 1);
        assert_eq!(a2.version, 2);
        assert_eq!(a2.file_name(), "01-analysis.v2.md");

        // latest / versions / read
        let (latest, text) = store.latest("analysis").unwrap();
        assert_eq!(latest.version, 2);
        assert_eq!(text, "第二版分析");
        assert_eq!(store.versions("analysis").len(), 2);
        assert_eq!(store.read(&a1).unwrap(), "第一版分析");

        // list 按 (seq, version) 排序
        let names: Vec<String> = store.list().iter().map(|r| r.file_name()).collect();
        assert_eq!(
            names,
            vec!["01-analysis.md", "01-analysis.v2.md", "02-plan.json"]
        );
    }

    #[test]
    fn seq_survives_reopen() {
        let (_g, ws) = ws();
        let mut store = ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();
        store.save_artifact("analysis", "md", "x").unwrap();
        drop(store);

        let mut reopened = ArtifactStore::open(&ws, "hw1").unwrap();
        let next = reopened.save_artifact("draft", "md", "y").unwrap();
        assert_eq!(next.seq, 2, "序号分配应持久化");
        assert_eq!(next.file_name(), "02-draft.md");
    }

    #[test]
    fn state_is_files_phase_survives_reopen() {
        let (_g, ws) = ws();
        let mut store = ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();
        store.advance(PhaseEvent::Start).unwrap();
        store.advance(PhaseEvent::Analyzed).unwrap();
        store.set_paused(true).unwrap();
        store.bump_revision().unwrap();
        drop(store);

        let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
        assert_eq!(reopened.phase(), Phase::Planning);
        assert!(reopened.is_paused());
        assert_eq!(reopened.meta().revision, 1);
    }

    #[test]
    fn illegal_advance_does_not_persist() {
        let (_g, ws) = ws();
        let mut store = ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();
        let err = store.advance(PhaseEvent::Generated).unwrap_err();
        match err {
            ArtifactError::IllegalPhase(t) => assert_eq!(t.from, Phase::Draft),
            other => panic!("应得到 IllegalPhase，实际 {other:?}"),
        }
        assert_eq!(store.phase(), Phase::Draft);
        // 重开后仍是 Draft（没写坏状态）
        drop(store);
        assert_eq!(
            ArtifactStore::open(&ws, "hw1").unwrap().phase(),
            Phase::Draft
        );
    }

    #[test]
    fn init_refuses_to_overwrite_existing() {
        let (_g, ws) = ws();
        ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();
        let err = ArtifactStore::init(&ws, "hw1", "t2", "s2").unwrap_err();
        assert!(matches!(err, ArtifactError::Exists { .. }), "实际 {err:?}");
        // 原作业未被污染
        let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
        assert_eq!(reopened.meta().title, "t");
        assert_eq!(reopened.meta().source, "s");
    }

    #[test]
    fn open_missing_is_not_found() {
        let (_g, ws) = ws();
        let err = ArtifactStore::open(&ws, "nope").unwrap_err();
        assert!(matches!(err, ArtifactError::NotFound { .. }));
    }

    #[test]
    fn corrupt_assignment_json_is_reported() {
        let (_g, ws) = ws();
        ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();
        std::fs::write(ws.join(ASSIGNMENTS_DIR).join("hw1/assignment.json"), "{坏").unwrap();
        let err = ArtifactStore::open(&ws, "hw1").unwrap_err();
        assert!(matches!(err, ArtifactError::Corrupt { .. }), "实际 {err:?}");
    }

    #[test]
    fn list_ids_sorted() {
        let (_g, ws) = ws();
        ArtifactStore::init(&ws, "b", "t", "s").unwrap();
        ArtifactStore::init(&ws, "a", "t", "s").unwrap();
        assert_eq!(ArtifactStore::list_ids(&ws).unwrap(), vec!["a", "b"]);
        assert!(
            ArtifactStore::list_ids(Path::new("/definitely/not/here"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn meta_is_atomic_no_tmp_left() {
        let (_g, ws) = ws();
        let mut store = ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();
        store.set_phase(Phase::Analyzing).unwrap();
        store.save_artifact("a", "md", "x").unwrap();
        let leftovers: Vec<String> = std::fs::read_dir(store.root())
            .unwrap()
            .chain(std::fs::read_dir(store.artifacts_dir()).unwrap())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不应残留 tmp 文件: {leftovers:?}");
    }

    #[test]
    fn screenshots_saved_and_listed() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();
        let p1 = store.save_screenshot(b"png-bytes-1").unwrap();
        let p2 = store.save_screenshot(b"png-bytes-2").unwrap();
        assert_eq!(p1.file_name().unwrap(), "01-step.png");
        assert_eq!(p2.file_name().unwrap(), "02-step.png");
        assert!(p1.exists());
        // 重启后序号延续（按现存文件数）
        drop(store);
        let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
        let p3 = reopened.save_screenshot(b"png-bytes-3").unwrap();
        assert_eq!(p3.file_name().unwrap(), "03-step.png");
        assert_eq!(reopened.list_screenshots().len(), 3);
    }

    #[test]
    fn file_name_parsing_roundtrip() {
        let r = parse_artifact_file_name("01-analysis.md").unwrap();
        assert_eq!(
            (r.seq, r.name.as_str(), r.ext.as_str(), r.version),
            (1, "analysis", "md", 1)
        );
        let r = parse_artifact_file_name("12-plan.v3.json").unwrap();
        assert_eq!(
            (r.seq, r.name.as_str(), r.ext.as_str(), r.version),
            (12, "plan", "json", 3)
        );
        assert!(parse_artifact_file_name("01-analysis.md.tmp").is_none());
        assert!(parse_artifact_file_name("README.md").is_none());
        assert!(parse_artifact_file_name("audit.log").is_none());
    }

    #[test]
    fn upsert_artifact_overwrites_in_place_without_version_bloat() {
        let (_g, ws) = ws();
        let mut store = ArtifactStore::init(&ws, "hw1", "t", "s").unwrap();
        let a1 = store.upsert_artifact("progress", "json", "v1").unwrap();
        let a2 = store.upsert_artifact("progress", "json", "v2").unwrap();
        assert_eq!(a1.file_name(), "01-progress.json");
        assert_eq!(a2.file_name(), "01-progress.json");
        assert_eq!(store.versions("progress").len(), 1);
        let (_, content) = store.latest("progress").unwrap();
        assert_eq!(content, "v2");
    }
}
