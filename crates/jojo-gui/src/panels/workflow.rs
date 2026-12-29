use egui::{RichText, Ui};
use jojo_app::Host;
use jojo_app::work::WorkflowSnapshot;

use super::document::Document;
use crate::app::JojoApp;
use crate::theme::{self, JnPalette};

#[derive(Default)]
pub(crate) struct Workflow {
    pub doc: Document,
}

impl Workflow {
    pub fn load(&mut self, host: &Host, snapshot: &WorkflowSnapshot) {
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
        let data = self.assignment.as_ref().unwrap();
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
    }
}
