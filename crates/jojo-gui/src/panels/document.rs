//! 工件阅读器。切换文件或版本时查询一次，重绘时复用文本与 Diff。

use gpui::{
    AnyElement, App, AppContext as _, Context, Div, ElementId, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{WindowExt as _, notification::Notification};
use jojo_app::work::{ArtifactDiff, ChangeKind, WorkflowSnapshot};
use jojo_app::{ArtifactRef, ArtifactStore, Host};

use crate::app::JojoApp;
use crate::components::{jn_empty, jn_markdown, jn_small_pill_button, jn_tab};
use crate::theme::{JnPalette, Tone};

/// 固定点击时的作业和版本，导出期间仍可审阅、切换工件和处理卡点。
pub(super) fn export_button(
    assignment: &str,
    file: &ArtifactRef,
    p: &JnPalette,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let id = assignment.to_owned();
    let file = file.clone();
    jn_small_pill_button("export-docx", "导出 Word", Tone::Blue, p)
        .on_click(cx.listener(move |this, _, window, cx| {
            let workspace = this.host.workspace().to_owned();
            let (id, file) = (id.clone(), file.clone());
            let job = cx.background_spawn(async move {
                let store = ArtifactStore::open(&workspace, &id)?;
                jojo_app::work::export_docx(&store, &file, None).await
            });
            window
                .spawn(cx, async move |cx| {
                    let note = match job.await {
                        Ok(path) => Notification::success(format!("已导出 {}", path.display())),
                        Err(e) => Notification::error(format!("导出失败：{e:#}")),
                    };
                    let _ = cx.update(|window, cx| window.push_notification(note, cx));
                })
                .detach();
        }))
        .into_any_element()
}

#[derive(Default, Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Markdown,
    Text,
    Diff,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DiffPicker {
    From,
    To,
}

#[derive(Default)]
pub struct Document {
    pub file: Option<ArtifactRef>,
    pub mode: Mode,
    pub text: String,
    pub from: u32,
    pub to: u32,
    pub diff: Option<ArtifactDiff>,
    pub changes_only: Option<bool>,
    pub error: Option<String>,
    pub picker_open: Option<DiffPicker>,
}

impl Document {
    pub fn select(&mut self, host: &Host, data: &WorkflowSnapshot, file: Option<&ArtifactRef>) {
        self.changes_only = None;
        self.error = None;
        self.diff = None;
        self.picker_open = None;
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
        if !file.is_markdown() {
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

    #[allow(dead_code)] // 供 Phase 2B 集成与卡点审批/截图复用
    pub fn open_comparison(&mut self, host: &Host, data: &WorkflowSnapshot, preferred: &str) {
        if let Some((_, file)) = data.comparison(preferred) {
            self.select(host, data, Some(file));
            self.compare(host, data);
        }
    }

    pub fn compare(&mut self, host: &Host, data: &WorkflowSnapshot) {
        let Some(file) = &self.file else { return };
        self.mode = Mode::Diff;
        self.error = None;
        self.picker_open = None;
        self.diff = host
            .artifact_diff(&data.meta.id, &file.name, self.from, self.to)
            .map_err(|e| self.error = Some(e.to_string()))
            .ok();
    }

    /// 完整工件阅读器渲染（Markdown / 原文 / 版本 Diff）。
    #[allow(dead_code)] // 供 workflow::render 与 Phase 2B 集成使用
    pub fn render(
        &self,
        data: &WorkflowSnapshot,
        p: &JnPalette,
        window: &mut Window,
        cx: &mut Context<JojoApp>,
    ) -> AnyElement {
        let filename: String = self
            .file
            .as_ref()
            .map_or_else(|| "原始要求".into(), ArtifactRef::file_name);
        let md = self.file.as_ref().is_none_or(ArtifactRef::is_markdown);
        let data_for_diff = data.clone();

        let mut tabs = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .flex_none();
        if md {
            tabs = tabs.child(
                jn_tab("doc-tab-md", "预览", self.mode == Mode::Markdown, p).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.workflow.doc.mode = Mode::Markdown;
                        this.workflow.doc.picker_open = None;
                        cx.notify();
                    },
                )),
            );
        }
        tabs = tabs.child(
            jn_tab("doc-tab-text", "原文", self.mode == Mode::Text, p).on_click(cx.listener(
                |this, _, _, cx| {
                    this.workflow.doc.mode = Mode::Text;
                    this.workflow.doc.picker_open = None;
                    cx.notify();
                },
            )),
        );
        if self.from != 0 {
            let snap = data_for_diff.clone();
            tabs = tabs.child(
                jn_tab("doc-tab-diff", "版本 Diff", self.mode == Mode::Diff, p).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.workflow.doc.compare(&this.host, &snap);
                        cx.notify();
                    }),
                ),
            );
        }
        if let Some(file) = self.file.as_ref().filter(|f| f.is_markdown())
            && self.mode != Mode::Diff
            && self.error.is_none()
            && !self.text.trim().is_empty()
        {
            tabs = tabs.child(export_button(&data.meta.id, file, p, cx));
        }
        tabs = tabs.child(
            div()
                .text_size(px(12.0))
                .text_color(p.text_secondary)
                .child(filename.clone()),
        );

        let body_key = SharedString::from(format!(
            "doc:{}:{}:{:?}:{}:{}",
            data.meta.id, filename, self.mode, self.from, self.to
        ));
        let body = if let Some(message) = &self.error {
            div()
                .text_size(px(13.0))
                .text_color(p.status_error)
                .child(message.clone())
                .into_any_element()
        } else if self.text.is_empty() && self.mode != Mode::Diff {
            jn_empty("工件为空", "当前文件没有可显示的内容。", p).into_any_element()
        } else {
            match self.mode {
                Mode::Markdown => {
                    let md_id = ElementId::Name(SharedString::from(format!(
                        "{}:md:{}",
                        body_key,
                        self.text.len()
                    )));
                    jn_markdown(md_id, self.text.clone(), window, cx).into_any_element()
                }
                Mode::Text => {
                    let raw_id = ElementId::Name(SharedString::from(format!(
                        "{}:raw:{}",
                        body_key,
                        self.text.len()
                    )));
                    render_selectable_raw(raw_id, &self.text, p, window, cx)
                }
                Mode::Diff => match &self.diff {
                    Some(diff) => {
                        let short = f32::from(window.viewport_size().height) < 520.0;
                        let changes_only = self.changes_only.unwrap_or(short);
                        diff_rows(diff, p, changes_only).into_any_element()
                    }
                    None => div().into_any_element(),
                },
            }
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(tabs)
            .when(self.mode == Mode::Diff, |el| {
                el.child(self.version_picker(data, p, window, cx))
            })
            .child(div().w_full().h(px(1.0)).bg(p.border_default).flex_none())
            .child(
                div()
                    .id(ElementId::Name(body_key))
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    fn version_picker(
        &self,
        data: &WorkflowSnapshot,
        p: &JnPalette,
        window: &Window,
        cx: &mut Context<JojoApp>,
    ) -> Div {
        let Some(file) = &self.file else {
            return div();
        };
        let versions: Vec<u32> = data
            .versions(&file.name)
            .into_iter()
            .map(|v| v.version)
            .collect();
        let short = f32::from(window.viewport_size().height) < 520.0;
        let changes_only = self.changes_only.unwrap_or(short);

        let mut row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .flex_none();

        for (picker, label, current) in [
            (DiffPicker::From, "旧版", self.from),
            (DiffPicker::To, "新版", self.to),
        ] {
            let is_open = self.picker_open == Some(picker);
            let menu_id = match picker {
                DiffPicker::From => "doc-picker-from",
                DiffPicker::To => "doc-picker-to",
            };
            let trigger = div()
                .id(menu_id)
                .h(px(26.0))
                .min_w(px(58.0))
                .px(px(9.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .rounded(px(8.0))
                .bg(p.surface_subtle)
                .border_1()
                .border_color(if is_open {
                    p.brand_blue
                } else {
                    p.border_default
                })
                .text_size(px(12.5))
                .text_color(p.text_primary)
                .cursor_pointer()
                .hover(|s| s.border_color(p.brand_blue))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.workflow.doc.picker_open = if this.workflow.doc.picker_open == Some(picker)
                    {
                        None
                    } else {
                        Some(picker)
                    };
                    cx.notify();
                }))
                .child(format!("v{current}"))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(p.text_secondary)
                        .child("▼"),
                );

            let mut menu_wrap = div().relative().flex().items_center().gap_1();
            menu_wrap = menu_wrap
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.text_secondary)
                        .child(label),
                )
                .child(trigger);

            if is_open {
                let mut list = div()
                    .absolute()
                    .top(px(30.0))
                    .left(px(30.0))
                    .min_w(px(64.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(p.surface_card)
                    .border_1()
                    .border_color(p.border_strong)
                    .flex()
                    .flex_col();
                for &ver in &versions {
                    let snap = data.clone();
                    let active = ver == current;
                    let item_id = (
                        match picker {
                            DiffPicker::From => "doc-ver-from",
                            DiffPicker::To => "doc-ver-to",
                        },
                        ver as usize,
                    );
                    list = list.child(
                        div()
                            .id(item_id)
                            .px(px(10.0))
                            .py(px(4.0))
                            .text_size(px(12.5))
                            .cursor_pointer()
                            .bg(if active { p.user_tint } else { p.surface_card })
                            .text_color(if active {
                                p.text_primary
                            } else {
                                p.text_secondary
                            })
                            .hover(|s| s.bg(p.user_tint).text_color(p.text_primary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let doc = &mut this.workflow.doc;
                                let before = (doc.from, doc.to);
                                let selected = match picker {
                                    DiffPicker::From => (ver, doc.to),
                                    DiffPicker::To => (doc.from, ver),
                                };
                                (doc.from, doc.to) = distinct_versions(before, selected);
                                doc.compare(&this.host, &snap);
                                cx.notify();
                            }))
                            .child(format!("v{ver}")),
                    );
                }
                menu_wrap = menu_wrap.child(list);
            }
            row = row.child(menu_wrap);
        }

        if let Some(diff) = &self.diff {
            row = row
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.status_success)
                        .child(format!("+{}", diff.added)),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.status_error)
                        .child(format!("−{}", diff.removed)),
                );
        }

        row.child(render_checkbox(
            "doc-changes-only",
            "仅看改动",
            changes_only,
            p,
            cx.listener(move |this, _, _, cx| {
                let current = this.workflow.doc.changes_only.unwrap_or(short);
                this.workflow.doc.changes_only = Some(!current);
                cx.notify();
            }),
        ))
    }
}

/// 渲染可选中的等宽原文（使用长度足够的反引号围栏避免误解析内嵌 Markdown）。
fn render_selectable_raw(
    id: ElementId,
    text: &str,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(longest.max(3) + 1);
    let fenced = format!("{fence}text\n{text}\n{fence}");
    div()
        .w_full()
        .text_size(px(13.0))
        .text_color(p.text_primary)
        .child(jn_markdown(id, fenced, window, cx))
        .into_any_element()
}

fn render_checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
    p: &JnPalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .w(px(15.0))
                .h(px(15.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(if checked { p.navy_800 } else { p.surface_card })
                .border_1()
                .border_color(if checked { p.navy_800 } else { p.border_strong })
                .text_size(px(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(gpui::rgb(0xFF_FF_FF))
                .when(checked, |el| el.child("✓")),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.text_primary)
                .child(label),
        )
}

fn diff_rows(diff: &ArtifactDiff, p: &JnPalette, changes_only: bool) -> Div {
    if diff.added == 0 && diff.removed == 0 {
        return jn_empty("版本内容一致", "两版之间没有文本变化。", p);
    }
    let mut container = div().w_full().flex().flex_col().gap(px(1.0));
    for line in &diff.lines {
        if changes_only && line.kind == ChangeKind::Equal {
            continue;
        }
        let (sign, color, fill) = match line.kind {
            ChangeKind::Equal => (" ", p.text_secondary, p.surface_subtle),
            ChangeKind::Insert => ("+", p.status_success, p.status_success.opacity(0.13)),
            ChangeKind::Delete => ("−", p.status_error, p.status_error.opacity(0.13)),
        };
        let number = |n: Option<usize>| n.map(|i| i.to_string()).unwrap_or_default();
        let label = format!(
            "{:>3} {:>3}  {sign}",
            number(line.old_line),
            number(line.new_line)
        );
        let body = line
            .text
            .strip_suffix('\n')
            .map_or_else(|| format!("{} 〔无末尾换行〕", line.text), str::to_owned);
        container = container.child(
            div()
                .w_full()
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(3.0))
                .bg(fill)
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .font_family(mono_font_family())
                        .text_size(px(12.0))
                        .text_color(color)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(13.5))
                        .text_color(p.text_primary)
                        .child(body),
                ),
        );
    }
    container
}

fn mono_font_family() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "monospace"
    }
}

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
