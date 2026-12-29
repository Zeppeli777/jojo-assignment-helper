#[cfg(test)]
mod tests;

use egui::{RichText, Ui};
use jojo_app::work::{Checkpoint, NodeStatus, WorkCommand, WorkflowSnapshot};
use jojo_app::{Host, Phase};

use super::{document::Document, phase_name};
use crate::app::JojoApp;
use crate::theme::{self, JnPalette, Tone};

#[derive(Default)]
pub(crate) struct Workflow {
    pub doc: Document,
    pub checkpoint: Option<Checkpoint>,
    pub draft: Option<Draft>,
    pub goal: bool,
}

#[derive(Default)]
pub(crate) struct Draft {
    id: String,
    title: String,
    source: String,
}

impl Draft {
    fn command(&self, goal: bool) -> Option<WorkCommand> {
        if self.id.trim().is_empty() || self.source.trim().is_empty() {
            return None;
        }
        Some(WorkCommand::Run {
            id: self.id.trim().into(),
            title: self.title.trim().into(),
            source: self.source.clone(),
            goal,
        })
    }
}

impl Workflow {
    pub fn load(&mut self, host: &Host, snapshot: &WorkflowSnapshot) {
        self.draft = None;
        self.checkpoint = None;
        let file = snapshot
            .meta
            .checkpoint
            .as_ref()
            .map(|c| &c.artifact)
            .filter(|a| snapshot.artifacts.contains(a))
            .or_else(|| snapshot.artifacts.iter().rev().find(|a| a.name == "report"))
            .or_else(|| snapshot.artifacts.first());
        self.doc.select(host, snapshot, file);
    }

    pub fn decide(&mut self, approved: bool) -> bool {
        self.checkpoint
            .take()
            .is_some_and(|p| p.reply.send(approved).is_ok())
    }

    fn form(
        &mut self,
        ui: &mut Ui,
        p: &JnPalette,
        busy: bool,
        can_return: bool,
    ) -> Option<WorkCommand> {
        let mut command = None;
        let mut close = false;
        let short = ui.available_height() < 470.0;
        let draft = self.draft.get_or_insert_default();
        egui::ScrollArea::vertical()
            .id_salt("new-work")
            .show(ui, |ui| {
                theme::jn_card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("新建作业").size(17.0).strong());
                    ui.columns(2, |cols| {
                        cols[0].label("作业 ID");
                        cols[0].add(
                            egui::TextEdit::singleline(&mut draft.id)
                                .desired_width(f32::INFINITY)
                                .hint_text("例如 lab-01，已有 ID 不会被覆盖"),
                        );
                        cols[1].label("标题");
                        cols[1].add(
                            egui::TextEdit::singleline(&mut draft.title)
                                .desired_width(f32::INFINITY)
                                .hint_text("留空时使用正文首行"),
                        );
                    });
                    ui.label("作业要求");
                    egui::ScrollArea::vertical()
                        .id_salt("draft-body")
                        .max_height(if short { 95.0 } else { 300.0 })
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut draft.source)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(if short { 4 } else { 8 })
                                    .hint_text("粘贴题目或 Markdown 原文…"),
                            );
                        });
                    ui.checkbox(&mut self.goal, "Goal 模式，只在归档前确认");
                    ui.horizontal_wrapped(|ui| {
                        let ready =
                            !busy && !draft.id.trim().is_empty() && !draft.source.trim().is_empty();
                        if ui
                            .add_enabled_ui(ready, |ui| {
                                theme::jn_pill_button(ui, "开始运行 · Run", Tone::Navy, p)
                            })
                            .inner
                            .clicked()
                        {
                            command = draft.command(self.goal);
                        }
                        if can_return
                            && !busy
                            && theme::jn_small_pill_button(ui, "返回作业", Tone::Ghost, p).clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        if close {
            self.draft = None;
        }
        command
    }

    fn status(
        &mut self,
        ui: &mut Ui,
        data: &WorkflowSnapshot,
        p: &JnPalette,
        busy: bool,
    ) -> Option<WorkCommand> {
        let mut command = None;
        let m = &data.meta;
        let compact_review = self.checkpoint.is_some() && ui.available_height() < 460.0;
        theme::jn_card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !compact_review {
                ui.horizontal_wrapped(|ui| {
                    let (label, tone) = if m.checkpoint.is_some() {
                        ("待确认", Tone::Gold)
                    } else if m.paused {
                        ("已暂停", Tone::Gold)
                    } else if m.phase == Phase::Archived {
                        ("已归档", Tone::Success)
                    } else {
                        (phase_name(m.phase), Tone::Blue)
                    };
                    theme::jn_tag(ui, label, tone, p);
                    ui.label(
                        RichText::new(format!(
                            "{}  ·  {} 份工件  ·  修订 {} 次",
                            m.id,
                            data.artifacts.len(),
                            m.revision
                        ))
                        .color(p.text_secondary),
                    );
                    if !busy && !m.phase.is_terminal() && data.definition_error.is_none() {
                        ui.checkbox(&mut self.goal, "Goal")
                            .on_hover_text("仅保留归档终检，已暂停的卡点仍需确认");
                        if theme::jn_small_pill_button(ui, "恢复 · Resume", Tone::Blue, p).clicked()
                        {
                            command = Some(WorkCommand::Resume {
                                id: m.id.clone(),
                                goal: self.goal,
                            });
                        }
                    }
                    if !busy
                        && theme::jn_small_pill_button(ui, "＋ 新建作业", Tone::Ghost, p).clicked()
                    {
                        self.draft = Some(Draft::default());
                    }
                });
            }
            if let Some(error) = &data.definition_error {
                ui.colored_label(p.status_error, error);
            }
            ui.horizontal_wrapped(|ui| {
                for (i, node) in data.nodes.iter().enumerate() {
                    if i > 0 {
                        ui.colored_label(p.text_secondary, "→");
                    }
                    let (prefix, color) = match node.status {
                        NodeStatus::Completed => ("●", p.status_success),
                        NodeStatus::Current => ("●", p.brand_blue),
                        NodeStatus::AwaitingApproval => ("●", p.brand_gold),
                        NodeStatus::Pending => ("○", p.text_secondary),
                        NodeStatus::Skipped => ("跳过", p.text_secondary),
                    };
                    ui.label(RichText::new(prefix).strong().color(color));
                    ui.label(
                        RichText::new(format!("{} · {}", phase_name(node.phase), node.id)).color(
                            if node.status == NodeStatus::Skipped {
                                p.text_secondary
                            } else {
                                p.text_primary
                            },
                        ),
                    );
                }
            });
        });
        command
    }

    fn approval(&mut self, ui: &mut Ui, host: &Host, data: &WorkflowSnapshot, p: &JnPalette) {
        let Some(prompt) = &self.checkpoint else {
            return;
        };
        let mut decision = None;
        let mut compare = false;
        theme::jn_accent_card(ui, p.brand_gold, p.border_default, p, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("卡点审批  ·  {}", prompt.node))
                        .size(15.0)
                        .strong(),
                );
                if theme::jn_small_pill_button(ui, "批准", Tone::Navy, p).clicked() {
                    decision = Some(true);
                }
                if theme::jn_small_pill_button(ui, "拒绝并暂停", Tone::Error, p).clicked() {
                    decision = Some(false);
                }
                let pair = data.comparison(&prompt.output);
                let tip = pair.map_or_else(
                    || "本次审批的工件没有可对比的旧版".into(),
                    |(a, b)| format!("{}  v{} → v{}", b.name, a.version, b.version),
                );
                compare = ui
                    .add_enabled_ui(pair.is_some(), |ui| {
                        theme::jn_small_pill_button(ui, "查看差异", Tone::Ghost, p)
                    })
                    .inner
                    .on_disabled_hover_text(&tip)
                    .on_hover_text(&tip)
                    .clicked();
            });
            ui.collapsing("查看卡点摘要", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("cp-summary")
                    .max_height(105.0)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(&prompt.summary).wrap());
                    });
            });
        });
        if compare {
            self.doc.open_comparison(host, data, &prompt.output);
        }
        if let Some(value) = decision {
            self.decide(value);
        }
    }

    fn files(&mut self, ui: &mut Ui, data: &WorkflowSnapshot, host: &Host, p: &JnPalette) {
        theme::jn_card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("工件与版本").strong().size(15.0));
            egui::ScrollArea::vertical()
                .id_salt(("files", &data.meta.id))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if file_row(ui, p, "原始要求", self.doc.file.is_none()) {
                        self.doc.select(host, data, None);
                    }
                    for a in &data.artifacts {
                        let name = format!("{}   v{}", a.name, a.version);
                        if file_row(ui, p, &name, self.doc.file.as_ref() == Some(a)) {
                            self.doc.select(host, data, Some(a));
                        }
                    }
                    if data.artifacts.is_empty() {
                        ui.label(
                            RichText::new("节点完成后，工件会显示在这里。").color(p.text_secondary),
                        );
                    }
                });
        });
    }
}

fn file_row(ui: &mut Ui, p: &JnPalette, name: &str, selected: bool) -> bool {
    let fill = if selected {
        p.user_tint
    } else {
        p.surface_subtle
    };
    let border = if selected {
        p.brand_blue
    } else {
        p.border_default
    };
    ui.add_sized(
        [ui.available_width(), 31.0],
        egui::Button::new(RichText::new(name).size(13.0))
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, border))
            .truncate(),
    )
    .on_hover_text(name)
    .clicked()
}

impl JojoApp {
    pub(super) fn workflow(&mut self, ui: &mut Ui, p: &JnPalette) {
        let busy = self.busy();
        if self.workflow.draft.is_some() || self.assignment.is_none() {
            if let Some(command) = self.workflow.form(ui, p, busy, self.assignment.is_some()) {
                self.dispatch(command);
            }
            return;
        }
        let data = self.assignment.as_ref().unwrap();
        let command = self.workflow.status(ui, data, p, busy);
        self.workflow.approval(ui, &self.host, data, p);
        let height = ui.available_height().max(170.0);
        egui::ScrollArea::vertical()
            .id_salt("artifact-body")
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    let left = (ui.available_width() * 0.23).clamp(175.0, 250.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(left, height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(left);
                            self.workflow.files(ui, data, &self.host, p);
                        },
                    );
                    ui.vertical(|ui| {
                        ui.set_min_height(height - 2.0);
                        ui.set_max_height(height);
                        theme::jn_card_frame(p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            self.workflow.doc.show(ui, &self.host, data, p);
                        });
                    });
                });
            });
        if let Some(command) = command {
            self.dispatch(command);
        }
    }
}
