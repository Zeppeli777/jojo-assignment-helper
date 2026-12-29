//! 工件阅读器：纯状态逻辑保留不变，渲染由 Phase 2B Author C 实现。

use gpui::{AnyElement, IntoElement};
use jojo_app::work::{ArtifactDiff, WorkflowSnapshot};
use jojo_app::{ArtifactRef, Host};

use crate::components::jn_empty;
use crate::theme::JnPalette;

#[derive(Default, Debug, Copy, Clone, PartialEq, Eq, Hash)]
#[allow(dead_code)] // 完整阅读模式枚举，供 Phase 2B Author C 使用
pub enum Mode {
    #[default]
    Markdown,
    Text,
    Diff,
}

#[derive(Default)]
#[allow(dead_code)] // 完整文档阅读状态，供 Phase 2B Author C 使用
pub struct Document {
    pub file: Option<ArtifactRef>,
    pub mode: Mode,
    pub text: String,
    pub from: u32,
    pub to: u32,
    pub diff: Option<ArtifactDiff>,
    pub changes_only: Option<bool>,
    pub error: Option<String>,
}

impl Document {
    pub fn select(&mut self, host: &Host, data: &WorkflowSnapshot, file: Option<&ArtifactRef>) {
        self.changes_only = None;
        self.error = None;
        self.diff = None;
        self.file = file.cloned();
        self.mode = Mode::Markdown;
        self.from = 0;
        self.to = 0;
        let Some(file) = file else {
            self.text.clone_from(&data.meta.source);
            return;
        };
        self.text = host.artifact_text(&data.meta.id, file).unwrap_or_else(|e| {
            self.error = Some(e.to_string());
            String::new()
        });
        if !matches!(file.ext.as_str(), "md" | "markdown") {
            self.mode = Mode::Text;
        }
        let versions = data.versions(&file.name);
        if versions.len() >= 2 {
            let i = versions
                .iter()
                .position(|a| a.version == file.version)
                .unwrap_or(0)
                .max(1);
            self.from = versions[i - 1].version;
            self.to = versions[i].version;
        }
    }

    #[allow(dead_code)] // 供 Phase 2B 卡点审批与测试使用
    pub fn open_comparison(&mut self, host: &Host, data: &WorkflowSnapshot, preferred: &str) {
        if let Some((_, file)) = data.comparison(preferred) {
            self.select(host, data, Some(file));
            self.compare(host, data);
        }
    }

    #[allow(dead_code)] // 供 Phase 2B 版本选择器与测试使用
    pub fn compare(&mut self, host: &Host, data: &WorkflowSnapshot) {
        let Some(file) = &self.file else { return };
        self.mode = Mode::Diff;
        self.error = None;
        self.diff = host
            .artifact_diff(&data.meta.id, &file.name, self.from, self.to)
            .map_err(|e| self.error = Some(e.to_string()))
            .ok();
    }

    #[allow(dead_code)] // Phase 2B Author C 实现完整阅读器渲染
    pub fn show_stub(&self, p: &JnPalette) -> AnyElement {
        jn_empty(
            "工件阅读器",
            "Phase 2B 将在此渲染 Markdown / 原文 / 版本 Diff。",
            p,
        )
        .into_any_element()
    }
}

#[allow(dead_code)] // 供 Phase 2B 版本选择器与单元测试复用
pub fn distinct_versions(before: (u32, u32), selected: (u32, u32)) -> (u32, u32) {
    if selected.0 == selected.1 {
        (before.1, before.0)
    } else {
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_app::ArtifactStore;
    use jojo_llm::MockProvider;

    #[test]
    fn changing_either_picker_never_leaves_the_same_version_twice() {
        for (selected, expected) in [
            ((2, 2), (3, 2)),
            ((3, 3), (3, 2)),
            ((1, 3), (1, 3)),
            ((2, 1), (2, 1)),
        ] {
            assert_eq!(distinct_versions((2, 3), selected), expected);
        }
    }

    #[test]
    fn switching_files_resets_diff_and_recovers_from_missing_versions() {
        let tmp = tempfile::tempdir().unwrap();
        let host = Host::offline(tmp.path(), MockProvider::new("mock"));
        let mut store = ArtifactStore::init(tmp.path(), "hw", "实验", "# 题目").unwrap();
        let versions = ["甲", "乙", "丙"].map(|s| store.save_artifact("report", "md", s).unwrap());
        let raw = store.save_artifact("data", "json", "[]").unwrap();
        let snap = host.workflow_snapshot("hw").unwrap();
        let mut doc = Document::default();
        for (index, from, to) in [(0, 1, 2), (1, 1, 2), (2, 2, 3)] {
            doc.select(&host, &snap, Some(&versions[index]));
            assert_eq!((doc.mode, doc.from, doc.to), (Mode::Markdown, from, to));
            assert!(doc.diff.is_none());
            doc.compare(&host, &snap);
            assert_eq!(doc.mode, Mode::Diff);
            assert_eq!(doc.diff.as_ref().unwrap().added, 1);
        }
        doc.to = 99;
        doc.compare(&host, &snap);
        assert!(doc.error.is_some() && doc.diff.is_none());
        doc.select(&host, &snap, Some(&raw));
        assert_eq!((doc.mode, doc.from, doc.to), (Mode::Text, 0, 0));
        assert!(doc.error.is_none());
        doc.select(&host, &snap, None);
        assert!(doc.file.is_none());
        assert_eq!((doc.mode, doc.text.as_str()), (Mode::Markdown, "# 题目"));
    }
}
