use egui::{RichText, TextureHandle, Ui, Vec2};
use jojo_app::Host;
use jojo_app::work::{TeachSnapshot, WorkCommand};

use super::{empty, progress, tab};
use crate::app::JojoApp;
use crate::theme::{self, JnPalette, Tone};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageView {
    #[default]
    Annotated,
    Trajectory,
    History,
}

#[derive(Default)]
pub(crate) struct Teaching {
    pub snapshot: Option<TeachSnapshot>,
    pub index: usize,
    pub view: ImageView,
    pub frame: usize,
    zoom: f32,
    texture: Option<(String, Result<TextureHandle, String>)>,
}

impl Teaching {
    pub fn load(&mut self, snapshot: TeachSnapshot) {
        let index = snapshot
            .next()
            .unwrap_or_else(|| snapshot.lessons.len().saturating_sub(1));
        let view = if snapshot.lessons.is_empty() {
            ImageView::History
        } else {
            ImageView::Annotated
        };
        *self = Self {
            snapshot: Some(snapshot),
            index,
            view,
            zoom: 1.0,
            ..Self::default()
        };
    }

    pub fn choose(&mut self, index: usize) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| index < s.lessons.len())
        {
            self.index = index;
            self.switch(ImageView::Annotated);
        }
    }

    pub fn switch(&mut self, view: ImageView) {
        self.view = view;
        self.frame = 0;
        self.zoom = 1.0;
    }

    pub fn zoom_by(&mut self, change: f32) {
        self.zoom = (self.zoom + change).clamp(0.5, 4.0);
    }

    fn images(&self) -> &[String] {
        let Some(s) = &self.snapshot else { return &[] };
        if self.view == ImageView::History {
            return &s.history;
        }
        let Some(lesson) = s.lessons.get(self.index) else {
            return &[];
        };
        if self.view == ImageView::Trajectory {
            lesson.trajectory.as_slice()
        } else {
            &lesson.screenshots
        }
    }

    fn can_confirm(&self) -> bool {
        self.view != ImageView::History
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.next() == Some(self.index))
    }

    fn steps(&mut self, ui: &mut Ui, p: &JnPalette) {
        let Some(s) = &self.snapshot else { return };
        let total = s.lessons.len();
        let mut selected = None;
        theme::jn_card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("教学步骤").size(15.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} / {total}", s.completed()))
                            .color(p.text_secondary),
                    );
                });
            });
            progress(ui, p, s.completed(), total);
            let current = s.next();
            if let Some(index) = current
                && !self.can_confirm()
            {
                let label = format!("回到第 {} 步", index + 1);
                if theme::jn_small_pill_button(ui, &label, Tone::Blue, p).clicked() {
                    selected = Some(index);
                }
            } else {
                let status = current
                    .map_or_else(|| "已全部跟做".into(), |i| format!("断点在第 {} 步", i + 1));
                ui.label(RichText::new(status).size(12.0).color(p.text_secondary));
            }
            ui.add_space(2.0);
            for (i, lesson) in s.lessons.iter().enumerate() {
                let done = s.progress.is_done(i);
                let highlight = i == self.index && self.view != ImageView::History;
                let label = if done {
                    "完成".into()
                } else {
                    format!("{:02}", i + 1)
                };
                let accent = if done {
                    p.status_success
                } else if current == Some(i) {
                    p.brand_blue
                } else {
                    p.text_secondary
                };
                let response = egui::Frame::new()
                    .fill(if highlight {
                        p.user_tint
                    } else {
                        p.surface_subtle
                    })
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(9, 9))
                    .stroke(egui::Stroke::new(
                        1.0,
                        if highlight {
                            p.brand_blue
                        } else {
                            p.border_default
                        },
                    ))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(label).color(accent).strong().size(12.0));
                            ui.add(
                                egui::Label::new(RichText::new(&lesson.step.title).size(13.5))
                                    .wrap(),
                            );
                        });
                    })
                    .response
                    .interact(egui::Sense::click());
                if response.clicked() {
                    selected = Some(i);
                }
            }
        });
        if let Some(i) = selected {
            self.choose(i);
        }
    }

    fn viewer(&mut self, ui: &mut Ui, p: &JnPalette, host: &Host, id: &str, busy: bool) -> bool {
        let mut confirmed = false;
        let Some(snapshot) = &self.snapshot else {
            return false;
        };
        let has_steps = !snapshot.lessons.is_empty();
        let has_history = !snapshot.history.is_empty();
        let compact = ui.available_height() < 485.0;
        if let Some(lesson) = snapshot.lessons.get(self.index)
            && self.view != ImageView::History
        {
            ui.horizontal_wrapped(|ui| {
                theme::jn_tag(ui, &format!("第 {} 步", self.index + 1), Tone::Gold, p);
                ui.label(RichText::new(&lesson.step.title).size(17.0).strong());
                if compact && self.can_confirm() {
                    confirmed = ui
                        .add_enabled_ui(!busy, |ui| {
                            theme::jn_small_pill_button(ui, "我做好了", Tone::Navy, p)
                        })
                        .inner
                        .on_hover_text("确认后自动保存进度")
                        .clicked();
                }
            });
            if !lesson.step.detail.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&lesson.step.detail).color(p.text_secondary))
                        .wrap(),
                );
            }
        } else {
            ui.label(RichText::new("历史回放").strong().size(17.0));
        }
        ui.horizontal_wrapped(|ui| {
            for (view, label, enabled) in [
                (ImageView::Annotated, "标注截图", has_steps),
                (ImageView::Trajectory, "操作轨迹", has_steps),
                (ImageView::History, "历史回放", has_history),
            ] {
                if ui
                    .add_enabled_ui(enabled, |ui| tab(ui, p, label, self.view == view))
                    .inner
                {
                    self.switch(view);
                }
            }
            if !self.images().is_empty() {
                ui.separator();
                if ui.small_button("－").clicked() {
                    self.zoom_by(-0.25);
                }
                ui.label(format!("{:.0}%", self.zoom * 100.0));
                if ui.small_button("＋").clicked() {
                    self.zoom_by(0.25);
                }
                if ui.small_button("适应").clicked() {
                    self.zoom = 1.0;
                }
            }
        });
        let count = self.images().len();
        let footer = if compact { 36.0 } else { 114.0 } + if count > 1 { 40.0 } else { 0.0 };
        let height = (ui.available_height() - footer).clamp(132.0, 680.0);
        if let Some(file) = self.images().get(self.frame).cloned() {
            self.picture(ui, p, host, id, &file, height);
            if count > 1 {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(self.frame > 0, egui::Button::new("上一帧"))
                        .clicked()
                    {
                        self.frame -= 1;
                    }
                    ui.label(format!("{} / {count}", self.frame + 1));
                    if ui
                        .add_enabled(self.frame + 1 < count, egui::Button::new("下一帧"))
                        .clicked()
                    {
                        self.frame += 1;
                    }
                    ui.label(RichText::new(&file).size(12.0).color(p.text_secondary));
                });
            }
        } else {
            let hint = match self.view {
                ImageView::Trajectory => "这一步没有记录点击路径，可切换到标注截图。",
                _ => "可按文字步骤跟做，已有演示截图会显示在这里。",
            };
            empty(ui, p, "暂无回放图片", hint);
        }
        let Some(snapshot) = &self.snapshot else {
            return false;
        };
        if self.view != ImageView::History
            && let Some(lesson) = snapshot.lessons.get(self.index)
        {
            if self.view == ImageView::Trajectory && lesson.trajectory.is_some() {
                ui.label(
                    RichText::new("沿青色轨迹回顾操作，黄色序号表示点击顺序。")
                        .color(p.text_secondary),
                );
            } else if let Some(summary) = &lesson.summary {
                ui.add(egui::Label::new(RichText::new(summary).color(p.text_secondary)).wrap());
            }
            ui.horizontal_wrapped(|ui| {
                if compact && self.can_confirm() {
                    return;
                }
                if self.can_confirm() {
                    confirmed = ui
                        .add_enabled_ui(!busy, |ui| {
                            theme::jn_pill_button(ui, "我做好了", Tone::Navy, p)
                        })
                        .inner
                        .clicked();
                    ui.label(
                        RichText::new("确认后自动保存进度")
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                } else if snapshot.progress.is_done(self.index) {
                    theme::jn_tag(ui, "已跟做", Tone::Success, p);
                } else {
                    ui.label(
                        RichText::new("先完成当前步骤，再来确认这一步。").color(p.text_secondary),
                    );
                }
            });
        }
        if !snapshot.record.is_empty() {
            ui.collapsing("查看教学记录", |ui| {
                ui.add(egui::Label::new(&snapshot.record).selectable(true).wrap());
            });
        }
        confirmed
    }

    fn picture(
        &mut self,
        ui: &mut Ui,
        p: &JnPalette,
        host: &Host,
        id: &str,
        file: &str,
        height: f32,
    ) {
        if self.texture.as_ref().is_none_or(|(key, _)| key != file) {
            let result = load_texture(ui.ctx(), host, id, file).map_err(|e| e.to_string());
            self.texture = Some((file.to_string(), result));
        }
        let Some((_, texture)) = &self.texture else {
            return;
        };
        let texture = match texture {
            Ok(t) => t,
            Err(error) => {
                empty(ui, p, "图片读取失败", error);
                return;
            }
        };
        let viewport = egui::vec2(ui.available_width(), height);
        let size = fit_image(texture.size_vec2(), viewport, self.zoom);
        egui::ScrollArea::both()
            .id_salt(("lesson-img", id, file, self.zoom.to_bits()))
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let (area, _) = ui.allocate_exact_size(size.max(viewport), egui::Sense::hover());
                let rect = egui::Rect::from_center_size(area.center(), size);
                ui.painter().rect_filled(area, 8, p.surface_subtle);
                ui.painter().image(
                    texture.id(),
                    rect,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            });
    }
}

fn load_texture(
    ctx: &egui::Context,
    host: &Host,
    id: &str,
    name: &str,
) -> anyhow::Result<TextureHandle> {
    let bytes = host.lesson_image(id, name)?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Ok(ctx.load_texture(name, pixels, egui::TextureOptions::LINEAR))
}

fn fit_image(native: Vec2, viewport: Vec2, zoom: f32) -> Vec2 {
    let fit = (viewport.x / native.x).min(viewport.y / native.y);
    native * (fit * zoom)
}

impl JojoApp {
    pub(super) fn teach(&mut self, ui: &mut Ui, p: &JnPalette) {
        let Some(s) = &self.teaching.snapshot else {
            return;
        };
        let has_steps = !s.lessons.is_empty();
        if !has_steps && s.history.is_empty() && s.record.is_empty() {
            empty(
                ui,
                p,
                "还没有教学步骤",
                "完成规划后，可从 plan 或 analysis 工件中的编号列表开始跟做。",
            );
            return;
        }
        let id = self.assignment.as_ref().unwrap().meta.id.clone();
        let busy = self.busy();
        let mut confirm = false;
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            if has_steps {
                let width = (ui.available_width() * 0.25).clamp(185.0, 260.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width);
                        egui::ScrollArea::vertical()
                            .id_salt("steps")
                            .show(ui, |ui| self.teaching.steps(ui, p));
                    },
                );
            }
            ui.vertical(|ui| {
                egui::ScrollArea::vertical()
                    .id_salt("lesson-body")
                    .show(ui, |ui| {
                        theme::jn_card_frame(p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            confirm = self.teaching.viewer(ui, p, &self.host, &id, busy);
                        });
                    });
            });
        });
        if confirm {
            let index = self.teaching.index;
            let step = self.teaching.snapshot.as_ref().unwrap().lessons[index]
                .step
                .clone();
            self.dispatch(WorkCommand::ConfirmStep { id, index, step });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_app::ArtifactStore;
    use jojo_llm::MockProvider;

    #[test]
    fn fit_and_zoom_preserve_both_landscape_and_portrait() {
        for (w, h, zoom, expected) in [
            (1600., 900., 1., [640., 360.]),
            (900., 1600., 1., [270., 480.]),
            (1200., 1200., 2., [960., 960.]),
            (100., 50., 0.5, [320., 160.]),
        ] {
            let size = fit_image(egui::vec2(w, h), egui::vec2(640., 480.), zoom);
            assert!((size - egui::vec2(expected[0], expected[1])).length() < 0.001);
        }
    }

    #[test]
    fn only_current_lesson_can_be_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ArtifactStore::init(dir.path(), "hw", "实验", "x").unwrap();
        store
            .save_artifact("analysis", "md", "1. 接线\n2. 测量\n3. 整理数据")
            .unwrap();
        store
            .upsert_artifact("teach-progress", "json", r#"{"completed":[0]}"#)
            .unwrap();
        let host = Host::offline(dir.path(), MockProvider::new("mock"));
        let mut teaching = Teaching::default();
        teaching.load(host.teach_snapshot("hw").unwrap());
        assert_eq!(teaching.index, 1);
        for (change, expected) in [(0.25, 1.25), (4., 4.), (-5., 0.5)] {
            teaching.zoom_by(change);
            assert_eq!(teaching.zoom, expected);
        }
        for (idx, view, enabled) in [
            (0, ImageView::Annotated, false),
            (1, ImageView::History, false),
            (1, ImageView::Trajectory, true),
            (2, ImageView::Annotated, false),
        ] {
            teaching.choose(idx);
            teaching.switch(view);
            assert_eq!(teaching.zoom, 1.);
            assert_eq!(teaching.can_confirm(), enabled);
        }
    }
}
