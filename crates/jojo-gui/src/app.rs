//! GUI 主界面状态与事件编排：会话状态机 / 审批弹窗 / 消息模型均复用 `jojo-app::session`。
//!
//! 这一层只做两件事：消费 [`UiEvent`] 驱动共享 [`SessionState`]、把用户操作转成 [`UiCommand`]；
//! 复杂面板与弹窗渲染拆在 [`crate::views`]。

use jojo_app::{AgentEvent, ApprovalPrompt, Decision, Host, SessionState};

use crate::bridge::{Bridge, UiEvent};
use crate::theme::{self, ThemeMode, Tone};
use crate::views;

#[cfg(test)]
pub use jojo_app::{LineRole, ToolStatus};

/// GUI 会话默认配置：工具参数摘要 100 字，输出预览 400 字。
pub fn new_gui_session(provider: impl Into<String>, model: impl Into<String>) -> SessionState {
    SessionState::new()
        .with_provider_model(provider, model)
        .with_args_summary_limit(100)
        .with_output_preview_limit(Some(400))
}

/// GUI 应用状态。
pub struct JojoApp {
    pub(crate) bridge: Bridge,
    pub(crate) host: Host,
    /// 与 TUI 共用的统一会话状态机（消息流 / 工具卡片 / 审批弹窗 / 用量 / 忙碌态 / 提示）。
    pub(crate) session: SessionState,
    pub(crate) assignments: Vec<String>,
    pub(crate) selected_assignment: Option<String>,
    pub(crate) selected_artifact: Option<(String, String)>,
    pub(crate) input: String,
    /// 下一帧滚到底部（流式输出时保持可见）。
    pub(crate) stick_to_bottom: bool,
    pub(crate) show_settings: bool,
    /// 自截图钩子（仅 `JOJO_GUI_SHOT` 设置时生效）。
    shot: crate::shot::ShotHook,
    /// 自动提交的文本（`JOJO_GUI_AUTOSUBMIT`，仅视觉验收用）。
    autosubmit: Option<String>,
    /// 启动时注入一条假审批（`JOJO_GUI_DEMO_APPROVAL`，仅视觉验收用）。
    demo_approval: bool,
    /// Johnny-Style 主题（浅色暖纸白 / 深色午夜靛蓝）。
    pub(crate) theme: ThemeMode,
}

impl JojoApp {
    pub fn new(cc: &eframe::CreationContext<'_>, host: Host) -> Self {
        views::install_fonts(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let theme = ThemeMode::from_env();
        theme::apply_visuals(&cc.egui_ctx, theme);

        let assignments = views::list_assignments(host.workspace());
        let session = new_gui_session(host.provider_name(), host.model());
        let bridge = Bridge::start(host.clone(), cc.egui_ctx.clone());
        Self {
            bridge,
            host,
            session,
            assignments,
            selected_assignment: None,
            selected_artifact: None,
            input: String::new(),
            stick_to_bottom: true,
            show_settings: false,
            shot: crate::shot::ShotHook::from_env(),
            autosubmit: std::env::var("JOJO_GUI_AUTOSUBMIT").ok(),
            demo_approval: std::env::var_os("JOJO_GUI_DEMO_APPROVAL").is_some(),
            theme,
        }
    }

    /// 归约后台事件（每帧 drain）。
    fn drain_events(&mut self) {
        while let Ok(event) = self.bridge.events.try_recv() {
            let should_scroll = matches!(
                &event,
                UiEvent::Agent(
                    AgentEvent::Token(_)
                        | AgentEvent::ToolStart { .. }
                        | AgentEvent::ToolEnd { .. }
                        | AgentEvent::Failed { .. }
                ) | UiEvent::TurnFinished { error: Some(_) }
            );
            if self.session.apply_session_event(event) && should_scroll {
                self.stick_to_bottom = true;
            }
        }
    }

    pub(crate) fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() || self.session.is_busy() {
            return;
        }
        self.submit_text(text);
    }

    pub(crate) fn submit_text(&mut self, text: String) {
        self.input.clear();
        self.selected_assignment = None;
        self.selected_artifact = None;
        self.session.begin_turn(&text, true);
        self.stick_to_bottom = true;
        self.bridge.submit(text);
    }

    pub(crate) fn set_theme(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        if self.theme != mode {
            self.theme = mode;
            theme::apply_visuals(ctx, mode);
        }
    }

    pub(crate) fn resolve_approval(&mut self, decision: Decision) {
        self.session.resolve_approval(decision);
    }

    pub(crate) fn refresh_assignments(&mut self) {
        self.assignments = views::list_assignments(self.host.workspace());
    }
}

impl eframe::App for JojoApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_events();
        if self.demo_approval && self.session.pending_approval.is_none() {
            self.demo_approval = false;
            let (reply, _rx) = tokio::sync::oneshot::channel();
            self.session.push_approval(ApprovalPrompt {
                request: jojo_kernel::approval::ApprovalRequest {
                    tool: "shell".into(),
                    target: "npm install".into(),
                    permission: jojo_kernel::Permission::Exec,
                    args: serde_json::json!({"command": "npm install"}),
                },
                reply,
            });
        }
        if let Some(text) = self.autosubmit.take() {
            self.input = text;
            self.submit();
        }
        self.render_top_bar(ui);
        self.render_sidebar(ui);
        self.render_input(ui);
        self.render_conversation(ui);
        // 弹窗类以 Context 为载体（egui 0.37：Window/Modal::show(ctx, ..)）
        let ctx = ui.ctx().clone();
        self.render_approval(&ctx);
        self.render_settings(&ctx);

        if self.stick_to_bottom {
            self.stick_to_bottom = false;
        }
        self.shot.tick(&ui.ctx().clone());
    }
}

impl JojoApp {
    fn render_top_bar(&mut self, ui: &mut egui::Ui) {
        let p = self.theme.palette();
        let frame = egui::Frame::new()
            .fill(p.surface_card)
            .stroke(egui::Stroke::new(1.0, p.border_default))
            .inner_margin(egui::Margin::symmetric(14, 8));
        egui::Panel::top("top")
            .exact_size(46.0)
            .frame(frame)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    theme::draw_jn_mark(ui, 26.0, &p);
                    ui.label(
                        egui::RichText::new("jojo")
                            .size(18.0)
                            .strong()
                            .color(p.text_primary),
                    );
                    theme::jn_tag(
                        ui,
                        &format!(
                            "★ {} · {}",
                            self.session.provider_label, self.session.model_label
                        ),
                        Tone::Blue,
                        &p,
                    );
                    let ws_name = self
                        .host
                        .workspace()
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("workspace");
                    ui.label(
                        egui::RichText::new(format!("工作区 {ws_name}"))
                            .small()
                            .color(p.text_secondary),
                    );
                    if self.session.usage.total_tokens > 0 {
                        theme::jn_tag(ui, &self.session.usage.format_compact(), Tone::Gold, &p);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let theme_label = match self.theme {
                            ThemeMode::Light => "深色",
                            ThemeMode::Dark => "浅色",
                        };
                        if theme::jn_small_pill_button(ui, theme_label, Tone::Ghost, &p).clicked() {
                            let next = self.theme.toggle();
                            let ctx = ui.ctx().clone();
                            self.set_theme(&ctx, next);
                        }
                        if theme::jn_small_pill_button(ui, "设置", Tone::Ghost, &p).clicked() {
                            self.show_settings = true;
                        }
                        if theme::jn_small_pill_button(ui, "新会话", Tone::Ghost, &p).clicked() {
                            self.session.reset(None);
                            self.bridge.reset();
                        }
                        if self.session.is_busy() {
                            if theme::jn_small_pill_button(ui, "取消", Tone::Error, &p).clicked()
                            {
                                self.bridge.cancel();
                                self.session.cancel_turn();
                            }
                            theme::jn_tag(ui, "思考中…", Tone::Gold, &p);
                            ui.spinner();
                        } else {
                            theme::jn_tag(ui, "空闲", Tone::Ghost, &p);
                        }
                    });
                });
            });
    }

    fn render_input(&mut self, ui: &mut egui::Ui) {
        let p = self.theme.palette();
        let frame = egui::Frame::new()
            .fill(p.surface_card)
            .stroke(egui::Stroke::new(1.0, p.border_default))
            .inner_margin(egui::Margin::symmetric(14, 10));
        egui::Panel::bottom("input").frame(frame).show(ui, |ui| {
            let response = ui.add_sized(
                [ui.available_width(), 64.0],
                egui::TextEdit::multiline(&mut self.input)
                    .desired_rows(3)
                    .hint_text("输入任务，Enter 发送，Shift+Enter 换行…"),
            );
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
            let ctrl_enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
            if (enter || ctrl_enter) && response.has_focus() {
                self.submit();
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let cta_tone = match self.theme {
                    ThemeMode::Light => Tone::Navy,
                    ThemeMode::Dark => Tone::Gold,
                };
                if ui
                    .add_enabled_ui(!self.session.is_busy(), |ui| {
                        theme::jn_pill_button(ui, "★ 发送", cta_tone, &p)
                    })
                    .inner
                    .clicked()
                {
                    self.submit();
                }
                if let Some(notice) = &self.session.notice {
                    ui.add_space(8.0);
                    theme::jn_tag(ui, notice, Tone::Pink, &p);
                }
            });
        });
    }
}
