//! GUI 视图渲染层（Johnny-Style）：侧边栏、会话流、审批弹窗与字体加载。

use jojo_app::{Decision, LineRole, ToolCard, ToolStatus};

use crate::app::JojoApp;
use crate::theme::{self, JnPalette, Tone};

impl JojoApp {
    pub(crate) fn render_conversation(&mut self, ui: &mut egui::Ui) {
        let p = self.theme.palette();
        let frame = egui::Frame::new()
            .fill(p.surface_page)
            .inner_margin(egui::Margin::symmetric(18, 14));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let stick = self.stick_to_bottom;
            egui::ScrollArea::vertical()
                .stick_to_bottom(stick)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.session.lines.is_empty() && self.session.tools.is_empty() {
                        self.render_hero_empty(ui, &p);
                    }
                    for line in &self.session.lines {
                        match line.role {
                            LineRole::User => {
                                egui::Frame::new()
                                    .fill(p.user_tint)
                                    .stroke(egui::Stroke::new(
                                        1.0,
                                        p.brand_blue.linear_multiply(0.45),
                                    ))
                                    .corner_radius(egui::CornerRadius::same(12))
                                    .inner_margin(egui::Margin::symmetric(14, 10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            theme::jn_tag(ui, "你", Tone::Blue, &p);
                                            ui.add_space(4.0);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&line.text)
                                                        .color(p.text_primary),
                                                )
                                                .wrap(),
                                            );
                                        });
                                    });
                            }
                            LineRole::Assistant => {
                                theme::jn_card_frame(&p).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    theme::jn_tag(ui, "★ jojo", Tone::Pink, &p);
                                    ui.add_space(6.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&line.text).color(p.text_primary),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                });
                            }
                            LineRole::System => {
                                theme::jn_accent_card(
                                    ui,
                                    p.brand_gold,
                                    p.border_default,
                                    &p,
                                    |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&line.text)
                                                    .color(p.text_secondary),
                                            )
                                            .wrap(),
                                        );
                                    },
                                );
                            }
                        }
                        ui.add_space(8.0);
                    }
                    for card in &self.session.tools {
                        self.render_tool_card(ui, card, &p);
                    }
                });
        });
    }

    fn render_hero_empty(&mut self, ui: &mut egui::Ui, p: &JnPalette) {
        egui::Frame::new()
            .fill(p.surface_hero)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(egui::CornerRadius::same(16))
            .inner_margin(egui::Margin::symmetric(24, 22))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    theme::draw_jn_mark(ui, 36.0, p);
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new("★ STEEL BALL RUN · JOJO AGENT")
                                .size(11.0)
                                .strong()
                                .color(p.brand_gold),
                        );
                        ui.label(
                            egui::RichText::new(
                                "从一道题开始，写出解答，再把思路讲清楚。",
                            )
                            .size(18.0)
                            .strong()
                            .color(egui::Color32::WHITE),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(
                        "在这里提问或查看工作区文件。选择作业后，可以跟做步骤、对比报告版本或练习讲解。",
                    )
                    .color(egui::Color32::from_rgb(0xD2, 0xDF, 0xFF)),
                );
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::jn_pill_button(ui, "★ 总结当前工作区", Tone::Gold, p).clicked()
                    {
                        self.submit_text("列出当前工作区文件并简述项目结构".into());
                    }
                    if theme::jn_pill_button(ui, "读取 Cargo.toml", Tone::Blue, p).clicked() {
                        self.submit_text("读取 Cargo.toml 并介绍各个 crate 的职责".into());
                    }
                    if theme::jn_pill_button(ui, "测试工具链状态", Tone::Pink, p).clicked() {
                        self.submit_text("用 shell 查看当前 git status 和系统环境".into());
                    }
                });
            });
    }

    fn render_tool_card(&self, ui: &mut egui::Ui, card: &ToolCard, p: &JnPalette) {
        let (mark, accent, tone) = match card.status {
            ToolStatus::Running => ("执行中", p.brand_gold, Tone::Gold),
            ToolStatus::Ok => ("完成", p.status_success, Tone::Success),
            ToolStatus::Error => ("出错", p.status_error, Tone::Error),
            ToolStatus::Denied => ("已拒绝", p.status_error, Tone::Error),
        };
        theme::jn_accent_card(ui, accent, p.border_default, p, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                theme::jn_tag(ui, &format!("{mark} {}", card.name), tone, p);
                ui.label(
                    egui::RichText::new(&card.args_summary)
                        .color(p.text_secondary)
                        .monospace()
                        .small(),
                );
                if let Some(ms) = card.duration_ms {
                    theme::jn_tag(ui, &format!("{ms}ms"), Tone::Ghost, p);
                }
            });
            if !card.output.is_empty() {
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(p.surface_subtle)
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let output = egui::RichText::new(&card.output)
                            .color(p.text_primary)
                            .monospace()
                            .small();
                        if card.output.lines().count() > 4 {
                            ui.push_id(&card.id, |ui| {
                                ui.collapsing("查看工具输出", |ui| {
                                    ui.add(egui::Label::new(output).wrap().selectable(true));
                                });
                            });
                        } else {
                            ui.add(egui::Label::new(output).wrap().selectable(true));
                        }
                    });
            }
        });
        ui.add_space(6.0);
    }

    pub(crate) fn render_approval(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.session.pending_approval.as_mut() else {
            return;
        };
        let p = self.theme.palette();
        let request = dialog.request().clone();
        let mut decision: Option<Decision> = None;
        let mut submit_edit = false;

        egui::Modal::new(egui::Id::unique("approval-modal")).show(ctx, |ui| {
            ui.set_min_width(540.0);
            theme::jn_accent_card(ui, p.brand_gold, p.border_strong, &p, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    theme::draw_jn_mark(ui, 24.0, &p);
                    ui.label(
                        egui::RichText::new("★ 需要审批")
                            .size(18.0)
                            .strong()
                            .color(p.text_primary),
                    );
                    theme::jn_tag(ui, &request.tool, Tone::Blue, &p);
                    theme::jn_tag(ui, request.permission.as_str(), Tone::Gold, &p);
                });
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!("目标：{}", request.target))
                        .strong()
                        .color(p.text_primary),
                );
            });
            ui.add_space(8.0);

            if let Some(buffer) = dialog.edit_buffer.as_mut() {
                ui.label("编辑参数 JSON（提交后按编辑结果执行）：");
                let _resp = ui.add(
                    egui::TextEdit::multiline(buffer)
                        .desired_rows(8)
                        .code_editor(),
                );
                if let Some(err) = &dialog.edit_error {
                    ui.colored_label(p.status_error, err);
                }
                ui.add_space(6.0);
                let mut exit_edit = false;
                ui.horizontal(|ui| {
                    if theme::jn_pill_button(ui, "提交编辑", Tone::Blue, &p).clicked() {
                        submit_edit = true;
                    }
                    if theme::jn_pill_button(ui, "返回", Tone::Ghost, &p).clicked() {
                        exit_edit = true;
                    }
                });
                if exit_edit {
                    dialog.exit_edit();
                }
            } else {
                egui::Frame::new()
                    .fill(p.surface_subtle)
                    .stroke(egui::Stroke::new(1.0, p.border_default))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            egui::RichText::new(request.args.to_string())
                                .color(p.text_primary)
                                .monospace()
                                .small(),
                        );
                    });
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::jn_pill_button(ui, "批准", Tone::Blue, &p).clicked() {
                        decision = Some(Decision::Approve);
                    }
                    if theme::jn_pill_button(ui, "本次会话放行", Tone::Gold, &p).clicked() {
                        decision = Some(Decision::ApproveSession);
                    }
                    if theme::jn_pill_button(ui, "编辑参数", Tone::Ghost, &p).clicked() {
                        dialog.enter_edit();
                    }
                    if theme::jn_pill_button(ui, "拒绝", Tone::Error, &p).clicked() {
                        decision = Some(Decision::Deny);
                    }
                });
            }
            ui.add_space(6.0);
            if theme::jn_small_pill_button(ui, "关闭（视为拒绝）", Tone::Ghost, &p).clicked()
            {
                decision = Some(Decision::Deny);
            }
        });

        if submit_edit {
            self.session.submit_approval_edit();
        } else if let Some(d) = decision {
            self.resolve_approval(d);
        }
    }
}

/// 装载中文字体（Windows 系统字体；找不到就退回 egui 默认，只是中文会缺字）。
pub(crate) fn install_fonts(ctx: &egui::Context) {
    const CANDIDATES: &[&str] = &[
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/msyhl.ttc",
        "C:/Windows/Fonts/simhei.ttf",
        "C:/Windows/Fonts/simsun.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    ];
    let Some(bytes) = CANDIDATES.iter().find_map(|p| std::fs::read(p).ok()) else {
        tracing::warn!("没找到中文字体，GUI 中文可能缺字");
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "cjk".to_owned(),
        std::sync::Arc::new(egui::FontData::from_owned(bytes)),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "cjk".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push("cjk".to_owned());
    ctx.set_fonts(fonts);
}
