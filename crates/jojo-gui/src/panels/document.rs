//! 工件阅读器。切换文件或版本时查询一次，重绘时复用文本与 Diff。
use egui::{RichText, Ui};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use jojo_app::work::{ArtifactDiff, ChangeKind, WorkflowSnapshot};
use jojo_app::{ArtifactRef, Host};

use super::{empty, tab};
use crate::theme::JnPalette;

#[derive(Default, Debug, Copy, Clone, PartialEq, Eq, Hash)]
enum Mode {
    #[default]
    Markdown,
    Text,
    Diff,
}

#[derive(Default)]
pub(crate) struct Document {
    pub file: Option<ArtifactRef>,
    mode: Mode,
    text: String,
    from: u32,
    to: u32,
    diff: Option<ArtifactDiff>,
    changes_only: Option<bool>,
    error: Option<String>,
    cache: CommonMarkCache,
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

    pub fn open_comparison(&mut self, host: &Host, data: &WorkflowSnapshot, preferred: &str) {
        if let Some((_, file)) = data.comparison(preferred) {
            self.select(host, data, Some(file));
            self.compare(host, data);
        }
    }

    fn compare(&mut self, host: &Host, data: &WorkflowSnapshot) {
        let Some(file) = &self.file else { return };
        self.mode = Mode::Diff;
        self.error = None;
        self.diff = host
            .artifact_diff(&data.meta.id, &file.name, self.from, self.to)
            .map_err(|e| self.error = Some(e.to_string()))
            .ok();
    }

    pub fn show(&mut self, ui: &mut Ui, host: &Host, data: &WorkflowSnapshot, p: &JnPalette) {
        let filename = self
            .file
            .as_ref()
            .map_or_else(|| "原始要求".into(), ArtifactRef::file_name);
        let md = self
            .file
            .as_ref()
            .is_none_or(|a| matches!(a.ext.as_str(), "md" | "markdown"));
        ui.horizontal_wrapped(|ui| {
            if md && tab(ui, p, "预览", self.mode == Mode::Markdown) {
                self.mode = Mode::Markdown;
            }
            if tab(ui, p, "原文", self.mode == Mode::Text) {
                self.mode = Mode::Text;
            }
            if self.from != 0 && tab(ui, p, "版本 Diff", self.mode == Mode::Diff) {
                self.compare(host, data);
            }
            ui.add(
                egui::Label::new(RichText::new(&filename).size(12.0).color(p.text_secondary))
                    .wrap(),
            );
        });
        if self.mode == Mode::Diff {
            self.version_picker(ui, host, data, p);
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt((
                "doc",
                &data.meta.id,
                filename,
                self.mode,
                self.from,
                self.to,
            ))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if let Some(message) = &self.error {
                    ui.colored_label(p.status_error, message);
                    return;
                }
                if self.text.is_empty() && self.mode != Mode::Diff {
                    empty(ui, p, "工件为空", "当前文件没有可显示的内容。");
                    return;
                }
                match self.mode {
                    Mode::Markdown => markdown(ui, &mut self.cache, &self.text),
                    Mode::Text => {
                        ui.add(
                            egui::Label::new(RichText::new(&self.text).monospace())
                                .wrap()
                                .selectable(true),
                        );
                    }
                    Mode::Diff => {
                        if let Some(diff) = &self.diff {
                            diff_rows(ui, diff, p, self.changes_only.unwrap_or(false));
                        }
                    }
                }
            });
    }

    fn version_picker(&mut self, ui: &mut Ui, host: &Host, data: &WorkflowSnapshot, p: &JnPalette) {
        let Some(file) = &self.file else { return };
        let versions = data.versions(&file.name);
        let before = (self.from, self.to);
        let short = ui.available_height() < 240.0;
        ui.horizontal_wrapped(|ui| {
            for (label, slot) in [("旧版", &mut self.from), ("新版", &mut self.to)] {
                ui.label(label);
                egui::ComboBox::from_id_salt(label)
                    .width(58.0)
                    .selected_text(format!("v{slot}"))
                    .show_ui(ui, |ui| {
                        for v in &versions {
                            ui.selectable_value(slot, v.version, format!("v{}", v.version));
                        }
                    });
            }
            if let Some(diff) = &self.diff {
                ui.label(
                    RichText::new(format!("+{}", diff.added))
                        .strong()
                        .color(p.status_success),
                );
                ui.label(
                    RichText::new(format!("−{}", diff.removed))
                        .strong()
                        .color(p.status_error),
                );
            }
            ui.checkbox(self.changes_only.get_or_insert(short), "仅看改动");
        });
        if before != (self.from, self.to) {
            (self.from, self.to) = distinct_versions(before, (self.from, self.to));
            self.compare(host, data);
        }
    }
}

fn distinct_versions(before: (u32, u32), selected: (u32, u32)) -> (u32, u32) {
    if selected.0 == selected.1 {
        (before.1, before.0)
    } else {
        selected
    }
}

fn diff_rows(ui: &mut Ui, diff: &ArtifactDiff, p: &JnPalette, changes_only: bool) {
    if diff.added == 0 && diff.removed == 0 {
        empty(ui, p, "版本内容一致", "两版之间没有文本变化。");
        return;
    }
    ui.spacing_mut().item_spacing.y = 1.0;
    for line in &diff.lines {
        if changes_only && line.kind == ChangeKind::Equal {
            continue;
        }
        let (sign, color, fill) = match line.kind {
            ChangeKind::Equal => (" ", p.text_secondary, p.surface_subtle),
            ChangeKind::Insert => ("+", p.status_success, p.status_success.gamma_multiply(0.13)),
            ChangeKind::Delete => ("−", p.status_error, p.status_error.gamma_multiply(0.13)),
        };
        let number = |n: Option<usize>| n.map(|i| i.to_string()).unwrap_or_default();
        let label = format!(
            "{:>3} {:>3}  {sign}",
            number(line.old_line),
            number(line.new_line)
        );
        egui::Frame::new()
            .fill(fill)
            .inner_margin(egui::Margin::symmetric(5, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new(label).monospace().size(12.0).color(color));
                    let body = line
                        .text
                        .strip_suffix('\n')
                        .map_or_else(|| format!("{} 〔无末尾换行〕", line.text), str::to_owned);
                    ui.add(
                        egui::Label::new(RichText::new(body).size(13.5))
                            .wrap()
                            .selectable(true),
                    );
                });
            });
    }
}

pub(super) fn markdown(ui: &mut Ui, cache: &mut CommonMarkCache, text: &str) {
    let width = ui.available_width().max(1.0) as usize;
    CommonMarkViewer::new()
        .default_width(Some(width))
        .max_image_width(Some(width))
        .indentation_spaces(2)
        .show(ui, cache, text);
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
