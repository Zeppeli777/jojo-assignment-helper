//! GUI 主界面：会话流 + 工具卡片 + 审批弹窗 + 作业列表。
//!
//! 这一层只做两件事：把 [`UiEvent`] 归约成界面状态、把用户操作变成 [`UiCommand`]。
//! 所有业务都在 `jojo-app::Host` 里——和 CLI/TUI 是同一份。

use jojo_app::{AgentEvent, ApprovalPrompt, Decision, Host};
use jojo_kernel::ToolOutput;
use jojo_kernel::artifact::ArtifactStore;

use crate::bridge::{Bridge, UiCommand, UiEvent};
use crate::theme::{self, JnPalette, ThemeMode, Tone};

/// 会话里的一条消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    pub role: LineRole,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRole {
    User,
    Assistant,
    System,
}

/// 工具调用卡片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCard {
    pub name: String,
    pub args: String,
    pub status: ToolStatus,
    pub output: String,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Ok,
    Error,
}

/// 会话归约层：AgentEvent -> 消息列表 + 工具卡片。
///
/// 不依赖 egui，可单测；GUI 渲染只读这份状态。
#[derive(Debug, Default)]
pub struct Conversation {
    pub lines: Vec<ChatLine>,
    pub tools: Vec<ToolCard>,
}

impl Conversation {
    pub fn push_user(&mut self, text: &str) {
        self.lines.push(ChatLine {
            role: LineRole::User,
            text: text.to_string(),
        });
    }

    pub fn push_system(&mut self, text: impl Into<String>) {
        self.lines.push(ChatLine {
            role: LineRole::System,
            text: text.into(),
        });
    }

    /// 归约一个 agent 事件；返回内容是否变化。
    pub fn apply(&mut self, event: &AgentEvent) -> bool {
        match event {
            AgentEvent::Token(t) => {
                match self.lines.last_mut() {
                    Some(last) if last.role == LineRole::Assistant => last.text.push_str(t),
                    _ => self.lines.push(ChatLine {
                        role: LineRole::Assistant,
                        text: t.clone(),
                    }),
                }
                true
            }
            AgentEvent::ToolStart { call, .. } => {
                self.tools.push(ToolCard {
                    name: call.name.clone(),
                    args: crate::summarize_args(&call.arguments),
                    status: ToolStatus::Running,
                    output: String::new(),
                    duration_ms: None,
                });
                true
            }
            AgentEvent::ToolEnd {
                name,
                output,
                duration_ms,
                ..
            } => {
                if let Some(card) = self.tools.iter_mut().rev().find(|c| c.name == *name) {
                    card.status = if output.is_error {
                        ToolStatus::Error
                    } else {
                        ToolStatus::Ok
                    };
                    card.output = preview(output, 400);
                    card.duration_ms = Some(*duration_ms);
                    return true;
                }
                false
            }
            AgentEvent::Failed { error } => {
                self.push_system(format!("失败：{error}"));
                true
            }
            _ => false,
        }
    }

    pub fn clear_tools(&mut self) {
        self.tools.clear();
    }
}

/// 审批弹窗状态。
struct ApprovalState {
    prompt: ApprovalPrompt,
    /// 编辑模式下的 JSON 缓冲；None = 普通 y/n 模式。
    edit_buffer: Option<String>,
    edit_error: Option<String>,
}

/// GUI 应用状态。
pub struct JojoApp {
    bridge: Bridge,
    host: Host,
    provider_label: String,
    model_label: String,
    assignments: Vec<String>,
    selected_assignment: Option<String>,
    selected_artifact: Option<(String, String)>,
    conversation: Conversation,
    approval: Option<ApprovalState>,
    usage: jojo_llm::Usage,
    input: String,
    busy: bool,
    notice: Option<String>,
    /// 下一帧滚到底部（流式输出时保持可见）。
    stick_to_bottom: bool,
    show_settings: bool,
    /// 自截图钩子（仅 `JOJO_GUI_SHOT` 设置时生效）。
    shot: crate::shot::ShotHook,
    /// 自动提交的文本（`JOJO_GUI_AUTOSUBMIT`，仅视觉验收用）。
    autosubmit: Option<String>,
    /// 启动时注入一条假审批（`JOJO_GUI_DEMO_APPROVAL`，仅视觉验收用）。
    demo_approval: bool,
    /// Johnny-Style 主题（浅色暖纸白 / 深色午夜靛蓝）。
    theme: ThemeMode,
}

impl JojoApp {
    pub fn new(cc: &eframe::CreationContext<'_>, host: Host) -> Self {
        install_fonts(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let theme = ThemeMode::from_env();
        theme::apply_visuals(&cc.egui_ctx, theme);

        let assignments = list_assignments(host.workspace());
        let provider_label = host.provider_name().to_string();
        let model_label = host.model();
        let bridge = Bridge::start(host.clone(), cc.egui_ctx.clone());
        Self {
            bridge,
            host,
            provider_label,
            model_label,
            assignments,
            selected_assignment: None,
            selected_artifact: None,
            conversation: Conversation::default(),
            approval: None,
            usage: jojo_llm::Usage::default(),
            input: String::new(),
            busy: false,
            notice: None,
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
            match event {
                UiEvent::Agent(ev) => self.apply_agent_event(ev),
                UiEvent::Approval(prompt) => {
                    self.approval = Some(ApprovalState {
                        prompt,
                        edit_buffer: None,
                        edit_error: None,
                    });
                }
                UiEvent::TurnFinished { error } => {
                    self.busy = false;
                    if let Some(err) = error {
                        self.push_system(format!("出错：{err}"));
                    }
                }
                UiEvent::Reconfigured { provider, model } => {
                    self.provider_label = provider;
                    self.model_label = model;
                }
                UiEvent::Notice(text) => self.notice = Some(text),
            }
        }
    }

    fn apply_agent_event(&mut self, event: AgentEvent) {
        if self.conversation.apply(&event) {
            self.stick_to_bottom = true;
        }
        match &event {
            AgentEvent::Failed { .. } | AgentEvent::Finished { .. } => self.busy = false,
            AgentEvent::Usage(u) => self.usage.accumulate(u),
            AgentEvent::Approval {
                request,
                decision,
                source,
            } => {
                self.notice = Some(format!(
                    "审批[{}] {} -> {}",
                    source,
                    request.target,
                    match decision {
                        Decision::Approve => "批准".to_string(),
                        Decision::ApproveSession => "本次会话放行".to_string(),
                        Decision::Deny => "拒绝".to_string(),
                        Decision::Edit(_) => "编辑后批准".to_string(),
                    }
                ));
            }
            _ => {}
        }
    }

    fn push_system(&mut self, text: String) {
        self.conversation.push_system(text);
        self.stick_to_bottom = true;
    }

    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() || self.busy {
            return;
        }
        self.submit_text(text);
    }

    fn submit_text(&mut self, text: String) {
        self.input.clear();
        self.selected_assignment = None;
        self.selected_artifact = None;
        self.conversation.push_user(&text);
        self.conversation.clear_tools();
        self.busy = true;
        self.stick_to_bottom = true;
        self.bridge.submit(text);
    }

    fn set_theme(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        if self.theme != mode {
            self.theme = mode;
            theme::apply_visuals(ctx, mode);
        }
    }

    fn resolve_approval(&mut self, decision: Decision) {
        if let Some(state) = self.approval.take() {
            let _ = state.prompt.reply.send(decision);
        }
    }

    fn refresh_assignments(&mut self) {
        self.assignments = list_assignments(self.host.workspace());
    }
}

impl eframe::App for JojoApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_events();
        if self.demo_approval && self.approval.is_none() {
            self.demo_approval = false;
            let (reply, _rx) = tokio::sync::oneshot::channel();
            self.approval = Some(ApprovalState {
                prompt: jojo_app::ApprovalPrompt {
                    request: jojo_kernel::approval::ApprovalRequest {
                        tool: "shell".into(),
                        target: "npm install".into(),
                        permission: jojo_kernel::Permission::Exec,
                        args: serde_json::json!({"command": "npm install"}),
                    },
                    reply,
                },
                edit_buffer: None,
                edit_error: None,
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

// ---------------------------------------------------------------- 渲染（Johnny-Style）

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
                        &format!("★ {} · {}", self.provider_label, self.model_label),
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
                    if self.usage.total_tokens > 0 {
                        theme::jn_tag(ui, &self.usage.format_compact(), Tone::Gold, &p);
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
                            self.conversation = Conversation::default();
                            self.usage = jojo_llm::Usage::default();
                            self.busy = false;
                            self.bridge.reset();
                        }
                        if self.busy {
                            if theme::jn_small_pill_button(ui, "取消", Tone::Error, &p).clicked()
                            {
                                self.bridge.cancel();
                                self.busy = false;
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

    fn render_sidebar(&mut self, ui: &mut egui::Ui) {
        let p = self.theme.palette();
        let frame = egui::Frame::new()
            .fill(p.surface_subtle)
            .stroke(egui::Stroke::new(1.0, p.border_default))
            .inner_margin(egui::Margin::symmetric(12, 12));
        egui::Panel::left("assignments")
            .resizable(true)
            .default_size(240.0)
            .frame(frame)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("ASSIGNMENTS")
                        .size(10.0)
                        .strong()
                        .color(p.text_secondary),
                );
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("作业列表")
                            .size(16.0)
                            .strong()
                            .color(p.text_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::jn_small_pill_button(ui, "刷新", Tone::Ghost, &p).clicked() {
                            self.refresh_assignments();
                        }
                    });
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if self.assignments.is_empty() {
                        theme::jn_card_frame(&p).show(ui, |ui| {
                            ui.label(
                                egui::RichText::new("还没有作业记录")
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.label(
                                egui::RichText::new("运行：jojo run assignment.md")
                                    .small()
                                    .color(p.text_secondary),
                            );
                        });
                    }
                    for id in self.assignments.clone() {
                        let (phase_str, count) = assignment_summary(self.host.workspace(), &id);
                        let accent = match phase_str.as_str() {
                            "archived" => p.status_success,
                            "draft" => p.brand_blue,
                            _ => p.brand_gold,
                        };
                        let selected = self.selected_assignment.as_deref() == Some(id.as_str());
                        let border = if selected {
                            p.brand_blue
                        } else {
                            p.border_default
                        };
                        let mut clicked = false;
                        theme::jn_accent_card(ui, accent, border, &p, |ui| {
                            ui.set_width(ui.available_width());
                            let resp = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&id)
                                        .strong()
                                        .size(13.5)
                                        .color(p.text_primary),
                                )
                                .sense(egui::Sense::click()),
                            );
                            let sub = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!("{phase_str} · {count} 个工件"))
                                        .small()
                                        .color(p.text_secondary),
                                )
                                .sense(egui::Sense::click()),
                            );
                            if resp.clicked() || sub.clicked() {
                                clicked = true;
                            }
                        });
                        if clicked {
                            if selected {
                                self.selected_assignment = None;
                                self.selected_artifact = None;
                            } else {
                                self.selected_assignment = Some(id);
                                self.selected_artifact = None;
                            }
                        }
                        ui.add_space(6.0);
                    }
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
                    .add_enabled_ui(!self.busy, |ui| {
                        theme::jn_pill_button(ui, "★ 发送", cta_tone, &p)
                    })
                    .inner
                    .clicked()
                {
                    self.submit();
                }
                if let Some(notice) = &self.notice {
                    ui.add_space(8.0);
                    theme::jn_tag(ui, notice, Tone::Pink, &p);
                }
            });
        });
    }

    fn render_conversation(&mut self, ui: &mut egui::Ui) {
        let p = self.theme.palette();
        let frame = egui::Frame::new()
            .fill(p.surface_page)
            .inner_margin(egui::Margin::symmetric(18, 14));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            if let Some(id) = self.selected_assignment.clone() {
                self.render_assignment_viewer(ui, &id, &p);
                return;
            }
            let stick = self.stick_to_bottom;
            egui::ScrollArea::vertical()
                .stick_to_bottom(stick)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.conversation.lines.is_empty() && self.conversation.tools.is_empty() {
                        self.render_hero_empty(ui, &p);
                    }
                    for line in &self.conversation.lines {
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
                    for card in &self.conversation.tools {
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
                                "把赛道的蓝、星星的粉与马蹄铁的金带进你的作业工作台",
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
                        "直接提问、读写工作区文件、跑命令验证，或在左侧点选已跑完的作业浏览工件。",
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

    fn render_assignment_viewer(&mut self, ui: &mut egui::Ui, id: &str, p: &JnPalette) {
        ui.horizontal(|ui| {
            if theme::jn_small_pill_button(ui, "← 返回对话", Tone::Ghost, p).clicked() {
                self.selected_assignment = None;
                self.selected_artifact = None;
                return;
            }
            ui.label(
                egui::RichText::new(format!("作业：{id}"))
                    .size(18.0)
                    .strong()
                    .color(p.text_primary),
            );
        });
        ui.add_space(6.0);

        let Ok(store) = ArtifactStore::open(self.host.workspace(), id) else {
            ui.label("无法读取该作业。");
            return;
        };
        ui.horizontal_wrapped(|ui| {
            theme::jn_tag(ui, store.phase().as_str(), Tone::Gold, p);
            theme::jn_tag(
                ui,
                &format!("修订 {} 次", store.meta().revision),
                Tone::Ghost,
                p,
            );
            ui.label(
                egui::RichText::new(&store.meta().title)
                    .strong()
                    .color(p.text_secondary),
            );
        });
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            for a in store.list() {
                let fname = a.file_name();
                let active = self
                    .selected_artifact
                    .as_ref()
                    .is_some_and(|(n, _)| n == &fname);
                let tone = if active { Tone::Navy } else { Tone::Ghost };
                if theme::jn_small_pill_button(ui, &fname, tone, p).clicked() {
                    let content = store.read(&a).unwrap_or_else(|e| format!("读取失败：{e}"));
                    self.selected_artifact = Some((fname, content));
                }
            }
        });
        ui.add_space(8.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                theme::jn_card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some((fname, content)) = &self.selected_artifact {
                        theme::jn_tag(ui, fname, Tone::Blue, p);
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(egui::RichText::new(content).color(p.text_primary))
                                .wrap()
                                .selectable(true),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new("点击上方工件胶囊查看具体内容。")
                                .color(p.text_secondary),
                        );
                    }
                });
            });
    }

    fn render_tool_card(&self, ui: &mut egui::Ui, card: &ToolCard, p: &JnPalette) {
        let (mark, accent, tone) = match card.status {
            ToolStatus::Running => ("⏳", p.brand_gold, Tone::Gold),
            ToolStatus::Ok => ("✓", p.status_success, Tone::Success),
            ToolStatus::Error => ("✗", p.status_error, Tone::Error),
        };
        theme::jn_accent_card(ui, accent, p.border_default, p, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                theme::jn_tag(ui, &format!("{mark} {}", card.name), tone, p);
                ui.label(
                    egui::RichText::new(&card.args)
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
                        ui.label(
                            egui::RichText::new(&card.output)
                                .color(p.text_primary)
                                .monospace()
                                .small(),
                        );
                    });
            }
        });
        ui.add_space(6.0);
    }

    fn render_approval(&mut self, ctx: &egui::Context) {
        let Some(state) = &self.approval else { return };
        let p = self.theme.palette();
        let request = &state.prompt.request;
        // 编辑模式缓冲（与借用分离）
        let mut editing = state.edit_buffer.is_some();
        let mut buffer = state.edit_buffer.clone().unwrap_or_default();
        let mut edit_error = state.edit_error.clone();
        let mut decision: Option<Decision> = None;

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

            if editing {
                ui.label("编辑参数 JSON（提交后按编辑结果执行）：");
                let resp = ui.add(
                    egui::TextEdit::multiline(&mut buffer)
                        .desired_rows(8)
                        .code_editor(),
                );
                if let Some(err) = &edit_error {
                    ui.colored_label(p.status_error, err);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if theme::jn_pill_button(ui, "提交编辑", Tone::Blue, &p).clicked() {
                        match serde_json::from_str::<serde_json::Value>(&buffer) {
                            Ok(v) => decision = Some(Decision::Edit(v)),
                            Err(e) => edit_error = Some(format!("JSON 无效：{e}")),
                        }
                    }
                    if theme::jn_pill_button(ui, "返回", Tone::Ghost, &p).clicked() {
                        editing = false;
                    }
                });
                let _ = resp;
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
                        editing = true;
                        let pretty = serde_json::to_string_pretty(&request.args)
                            .unwrap_or_else(|_| request.args.to_string());
                        buffer = pretty;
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

        // 回写状态
        if let Some(state) = &mut self.approval {
            state.edit_buffer = if editing { Some(buffer) } else { None };
            state.edit_error = edit_error;
        }
        if let Some(d) = decision {
            self.resolve_approval(d);
        }
    }

    fn render_settings(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let p = self.theme.palette();
        let mut open = true;
        let mut apply = false;
        let mut next_theme = self.theme;
        egui::Window::new("★ 设置").open(&mut open).show(ctx, |ui| {
            theme::jn_card_frame(&p).show(ui, |ui| {
                let cfg = self.host.config();
                ui.label(format!("provider：{}", self.provider_label));
                ui.label(format!("model：{}", self.model_label));
                ui.label(format!("base_url：{}", cfg.base_url_or_default()));
                ui.label(format!("shell：{}", cfg.shell_backend().as_str()));
                ui.label(format!(
                    "workflow：{}",
                    cfg.workflow_path().unwrap_or("（内置默认流水线）")
                ));
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("主题外观：");
                let light_tone = if self.theme == ThemeMode::Light {
                    Tone::Navy
                } else {
                    Tone::Ghost
                };
                let dark_tone = if self.theme == ThemeMode::Dark {
                    Tone::Gold
                } else {
                    Tone::Ghost
                };
                if theme::jn_small_pill_button(ui, "浅色纸白", light_tone, &p).clicked() {
                    next_theme = ThemeMode::Light;
                }
                if theme::jn_small_pill_button(ui, "午夜靛蓝", dark_tone, &p).clicked() {
                    next_theme = ThemeMode::Dark;
                }
            });
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(
                    "改配置请编辑 jojo.toml 或设置 JOJO_* 环境变量，然后重建会话。",
                )
                .small()
                .color(p.text_secondary),
            );
            ui.add_space(6.0);
            if theme::jn_pill_button(ui, "重读配置并重建会话", Tone::Blue, &p).clicked() {
                apply = true;
            }
        });
        if next_theme != self.theme {
            self.set_theme(ctx, next_theme);
        }
        if apply {
            self.bridge.send(UiCommand::Reconfigure);
        }
        if !open {
            self.show_settings = false;
        }
    }
}

// ---------------------------------------------------------------- 工具函数

/// 列出 `.jojo/assignments` 下的作业 id。
fn list_assignments(workspace: &std::path::Path) -> Vec<String> {
    ArtifactStore::list_ids(workspace).unwrap_or_default()
}

/// 作业列表摘要（阶段 + 工件数）。
fn assignment_summary(workspace: &std::path::Path, id: &str) -> (String, usize) {
    match ArtifactStore::open(workspace, id) {
        Ok(store) => (store.phase().as_str().to_string(), store.list().len()),
        Err(_) => ("未知".to_string(), 0),
    }
}

fn preview(output: &ToolOutput, max_chars: usize) -> String {
    output.content.chars().take(max_chars).collect()
}

/// 装载中文字体（Windows 系统字体；找不到就退回 egui 默认，只是中文会缺字）。
fn install_fonts(ctx: &egui::Context) {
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
