use super::{Panel, phase_name, tab};
use crate::app::JojoApp;
use crate::bridge::UiCommand;
use crate::theme::{self, JnPalette, ThemeMode, Tone};
use egui::{Align, Color32, Layout, RichText, Ui};

impl JojoApp {
    pub(crate) fn render_top_bar(&mut self, ui: &mut Ui) {
        let p = self.theme.palette();
        let frame = egui::Frame::new()
            .fill(p.surface_card)
            .inner_margin(egui::Margin::symmetric(18, 10));
        egui::Panel::top("top")
            .exact_size(54.0)
            .frame(frame)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    theme::draw_jn_mark(ui, 30.0, &p);
                    ui.label(RichText::new("jojo").size(21.0).strong());
                    ui.label(
                        RichText::new("作业工作台")
                            .color(p.text_secondary)
                            .size(14.0),
                    );
                    ui.add_space(10.0);
                    ui.separator();
                    let label = format!(
                        "{}  ·  {}",
                        self.session.provider_label, self.session.model_label
                    );
                    ui.add_sized(
                        [180.0, 24.0],
                        egui::Label::new(RichText::new(&label).color(p.text_secondary)).truncate(),
                    )
                    .on_hover_text(&label);
                    if self.panel == Panel::Chat
                        && self.session.usage.total_tokens > 0
                        && ui.available_width() > 580.0
                    {
                        theme::jn_tag(ui, &self.session.usage.format_compact(), Tone::Gold, &p);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if self.theme == ThemeMode::Light {
                            "深色"
                        } else {
                            "浅色"
                        };
                        if theme::jn_small_pill_button(ui, label, Tone::Ghost, &p).clicked() {
                            self.set_theme(ui.ctx(), self.theme.toggle());
                        }
                        if let Some(task) = &self.task {
                            if theme::jn_small_pill_button(ui, task.owner.title(), Tone::Gold, &p)
                                .on_hover_text(&task.id)
                                .clicked()
                            {
                                self.panel = task.owner;
                            }
                            if self.workflow.checkpoint.is_none() && !self.mastery.coach.waiting() {
                                ui.spinner();
                            }
                        } else if self.session.is_busy() {
                            if theme::jn_small_pill_button(ui, "取消", Tone::Error, &p).clicked()
                            {
                                self.bridge.cancel();
                                self.session.cancel_turn();
                            }
                            ui.spinner();
                        } else if theme::jn_small_pill_button(ui, "新会话", Tone::Navy, &p)
                            .clicked()
                        {
                            self.panel = Panel::Chat;
                            self.session.reset(None);
                            self.bridge.reset();
                        }
                    });
                });
            });
    }

    pub(crate) fn render_sidebar(&mut self, ui: &mut Ui) {
        let p = self.theme.palette();
        let compact = ui.available_width() < 975.0;
        let frame = egui::Frame::new()
            .fill(p.surface_subtle)
            .inner_margin(egui::Margin::symmetric(12, if compact { 6 } else { 16 }));
        if compact {
            egui::Panel::top("compact-nav").frame(frame).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for panel in Panel::ALL {
                        if tab(ui, &p, panel.title(), panel == self.panel) {
                            self.panel = panel;
                        }
                    }
                    ui.add_enabled_ui(!self.busy(), |ui| {
                        egui::ComboBox::from_id_salt("assignment-switch")
                            .width(132.0)
                            .selected_text(
                                self.assignment
                                    .as_ref()
                                    .map_or("选择作业", |d| d.meta.id.as_str()),
                            )
                            .show_ui(ui, |ui| self.assignment_list(ui, &p));
                        if ui.button("刷新").clicked() {
                            self.reload_selection();
                        }
                    });
                });
            });
        } else {
            egui::Panel::left("navigation")
                .exact_size(204.0)
                .resizable(false)
                .frame(frame)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for panel in Panel::ALL {
                        if nav_button(ui, panel, panel == self.panel, &p) {
                            self.panel = panel;
                        }
                    }
                    ui.add_space(10.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("作业列表").size(14.0).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(!self.busy(), egui::Button::new("刷新").frame(false))
                                .clicked()
                            {
                                self.reload_selection();
                            }
                        });
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("assignments")
                        .show(ui, |ui| {
                            self.assignment_list(ui, &p);
                        });
                });
        }
    }

    fn reload_selection(&mut self) {
        let id = self.assignment.as_ref().map(|d| d.meta.id.clone());
        self.refresh_assignments();
        if let Some(id) = id {
            self.select(&id);
        }
    }

    fn assignment_list(&mut self, ui: &mut Ui, p: &JnPalette) {
        let mut clicked = None;
        for item in &self.assignments {
            let selected = self
                .assignment
                .as_ref()
                .is_some_and(|d| d.meta.id == item.id);
            let status = if item.paused {
                "待确认"
            } else {
                item.phase.map_or("无法读取", phase_name)
            };
            let bg = if selected {
                p.user_tint
            } else {
                p.surface_card
            };
            let border = if selected {
                p.brand_blue
            } else {
                p.border_default
            };
            let response = egui::Frame::new()
                .fill(bg)
                .corner_radius(9)
                .stroke(egui::Stroke::new(1.0, border))
                .inner_margin(egui::Margin::symmetric(11, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(RichText::new(&item.title).size(13.5).strong()).truncate(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{status}  ·  {}", item.id))
                                .size(12.0)
                                .color(p.text_secondary),
                        )
                        .truncate(),
                    );
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_text(format!("{}\n{}", item.title, item.id));
            if response.clicked() && !self.busy() {
                clicked = Some(item.id.clone());
            }
        }
        if let Some(id) = clicked {
            self.select(&id);
            if matches!(self.panel, Panel::Chat | Panel::Settings) {
                self.panel = Panel::Workflow;
            }
        }
        if self.assignments.is_empty() {
            ui.label(RichText::new("尚无作业记录").color(p.text_secondary));
        }
    }

    pub(super) fn settings(&mut self, ui: &mut Ui, p: &JnPalette) {
        egui::ScrollArea::vertical()
            .id_salt("settings")
            .show(ui, |ui| {
                theme::jn_card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("外观").size(16.0).strong());
                    ui.horizontal(|ui| {
                        for (mode, label) in [
                            (ThemeMode::Light, "浅色纸白"),
                            (ThemeMode::Dark, "午夜靛蓝"),
                        ] {
                            if tab(ui, p, label, self.theme == mode) {
                                self.set_theme(ui.ctx(), mode);
                            }
                        }
                    });
                });
                theme::jn_card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("模型与工作区").size(16.0).strong());
                    let cfg = self.host.config();
                    let endpoint = if cfg.provider_name() == "mock" {
                        "离线运行".into()
                    } else {
                        cfg.base_url_or_default()
                    };
                    let cap = cfg.mastery_max_followups().unwrap_or(5);
                    for (label, value) in [
                        ("提供方", self.session.provider_label.clone()),
                        ("模型", self.session.model_label.clone()),
                        ("服务地址", endpoint),
                        ("命令行", cfg.shell_backend().as_str().into()),
                        (
                            "作业流水线",
                            cfg.workflow_path().unwrap_or("内置默认流水线").into(),
                        ),
                        (
                            "工具自动批准",
                            if cfg.auto_approve() {
                                "开启"
                            } else {
                                "关闭"
                            }
                            .into(),
                        ),
                        (
                            "费曼追问上限",
                            if cap == 0 {
                                "不限".into()
                            } else {
                                format!("每个概念 {cap} 次")
                            },
                        ),
                    ] {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [104.0, 22.0],
                                egui::Label::new(RichText::new(label).color(p.text_secondary)),
                            );
                            ui.add(egui::Label::new(value).wrap().selectable(true));
                        });
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(
                            "修改 jojo.toml 或 JOJO_* 环境变量后可重载配置。当前会话将重置。",
                        )
                        .color(p.text_secondary),
                    );
                    if ui
                        .add_enabled_ui(!self.busy() && !self.shot.enabled(), |ui| {
                            theme::jn_pill_button(ui, "重读配置并重建会话", Tone::Navy, p)
                        })
                        .inner
                        .clicked()
                    {
                        self.bridge.send(UiCommand::Reconfigure);
                    }
                    if let Some(notice) = &self.session.notice {
                        ui.add(
                            egui::Label::new(RichText::new(notice).color(p.text_secondary)).wrap(),
                        );
                    }
                });
            });
    }
}

fn nav_button(ui: &mut Ui, panel: Panel, selected: bool, p: &JnPalette) -> bool {
    let (r, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 39.0), egui::Sense::click());
    let painter = ui.painter();
    let (fg, bg) = if selected {
        (Color32::WHITE, p.navy_800)
    } else if response.hovered() {
        (p.text_primary, p.user_tint)
    } else {
        (p.text_primary, Color32::TRANSPARENT)
    };
    painter.rect_filled(r, 9, bg);
    let c = egui::pos2(r.left() + 21.0, r.center().y);
    let stroke = egui::Stroke::new(
        1.6,
        if selected {
            p.brand_gold
        } else {
            p.text_secondary
        },
    );
    let at = |x, y| c + egui::vec2(x, y);
    let line = |a, b| {
        painter.line_segment([a, b], stroke);
    };
    match panel {
        Panel::Chat => {
            painter.rect_stroke(
                egui::Rect::from_min_max(at(-8., -7.), at(8., 5.)),
                3,
                stroke,
                egui::StrokeKind::Inside,
            );
            line(at(-2., 4.), at(-5., 8.));
            line(at(-4., -1.), at(4., -1.));
        }
        Panel::Teach => {
            painter.circle_stroke(c, 8.0, stroke);
            painter.add(egui::Shape::convex_polygon(
                vec![at(-2., -4.), at(4., 0.), at(-2., 4.)],
                stroke.color,
                egui::Stroke::NONE,
            ));
        }
        Panel::Workflow => {
            for y in [-6., 0., 6.] {
                painter.circle_filled(at(-6., y), 1.7, stroke.color);
                line(at(-1., y), at(8., y));
            }
        }
        Panel::Mastery => {
            for dx in [-8., 0.] {
                painter.rect_stroke(
                    egui::Rect::from_min_max(at(dx, -6.), at(dx + 8., 7.)),
                    2,
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
        }
        Panel::Settings => {
            for (x, y) in [(-3., -4.), (4., 4.)] {
                line(at(-8., y), at(8., y));
                painter.circle_filled(at(x, y), 2.8, stroke.color);
            }
        }
    }
    painter.text(
        at(21., 0.),
        egui::Align2::LEFT_CENTER,
        panel.title(),
        egui::FontId::proportional(15.0),
        fg,
    );
    response.clicked()
}
