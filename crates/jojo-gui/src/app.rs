//! GUI 主界面：会话流 + 工具卡片 + 审批弹窗 + 作业列表。
//!
//! 这一层只做两件事：把 [`UiEvent`] 归约成界面状态、把用户操作变成 [`UiCommand`]。
//! 所有业务都在 `jojo-app::Host` 里——和 CLI/TUI 是同一份。

use jojo_app::{AgentEvent, ApprovalPrompt, Decision, Host};
use jojo_kernel::ToolOutput;
use jojo_kernel::artifact::ArtifactStore;

use crate::bridge::{Bridge, UiCommand, UiEvent};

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
    assignments: Vec<String>,
    conversation: Conversation,
    approval: Option<ApprovalState>,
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
}

impl JojoApp {
    pub fn new(cc: &eframe::CreationContext<'_>, host: Host) -> Self {
        install_fonts(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);

        let assignments = list_assignments(host.workspace());
        let bridge = Bridge::start(host.clone(), cc.egui_ctx.clone());
        Self {
            bridge,
            host,
            assignments,
            conversation: Conversation::default(),
            approval: None,
            input: String::new(),
            busy: false,
            notice: None,
            stick_to_bottom: true,
            show_settings: false,
            shot: crate::shot::ShotHook::from_env(),
            autosubmit: std::env::var("JOJO_GUI_AUTOSUBMIT").ok(),
            demo_approval: std::env::var_os("JOJO_GUI_DEMO_APPROVAL").is_some(),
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
        self.input.clear();
        self.conversation.push_user(&text);
        self.conversation.clear_tools();
        self.busy = true;
        self.stick_to_bottom = true;
        self.bridge.submit(text);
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

// ---------------------------------------------------------------- 渲染

impl JojoApp {
    fn render_top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top").exact_size(34.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("jojo");
                ui.separator();
                ui.label(format!(
                    "{} · {}",
                    self.host.provider_name(),
                    self.host.model()
                ));
                ui.separator();
                ui.label(format!("工作区 {}", self.host.workspace().display()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("设置").clicked() {
                        self.show_settings = true;
                    }
                    if self.busy {
                        ui.spinner();
                        if ui.button("取消").clicked() {
                            self.bridge.cancel();
                            self.busy = false;
                        }
                    } else {
                        ui.label(egui::RichText::new("空闲").weak());
                    }
                });
            });
        });
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("assignments")
            .resizable(true)
            .default_size(220.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("作业");
                    if ui.small_button("刷新").clicked() {
                        self.refresh_assignments();
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if self.assignments.is_empty() {
                        ui.label(egui::RichText::new("（还没有作业）").weak());
                        ui.label(
                            egui::RichText::new("先跑：jojo run assignment.md")
                                .small()
                                .weak(),
                        );
                    }
                    for id in self.assignments.clone() {
                        let detail = assignment_detail(self.host.workspace(), &id);
                        let label = format!("{id}\n{detail}");
                        ui.add(egui::Label::new(label).wrap());
                        ui.separator();
                    }
                });
            });
    }

    fn render_input(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("input").show(ui, |ui| {
            ui.add_space(4.0);
            let response = ui.add(
                egui::TextEdit::multiline(&mut self.input)
                    .desired_rows(3)
                    .hint_text("输入任务，Enter 发送，Shift+Enter 换行"),
            );
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
            let ctrl_enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
            if (enter || ctrl_enter) && response.has_focus() {
                self.submit();
            }
            ui.horizontal(|ui| {
                let send = ui
                    .add_enabled(!self.busy, egui::Button::new("发送"))
                    .clicked();
                if send {
                    self.submit();
                }
                if let Some(notice) = &self.notice {
                    ui.separator();
                    ui.label(egui::RichText::new(notice).small().weak());
                }
            });
            ui.add_space(4.0);
        });
    }

    fn render_conversation(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            let stick = self.stick_to_bottom;
            egui::ScrollArea::vertical()
                .stick_to_bottom(stick)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.conversation.lines.is_empty() && self.conversation.tools.is_empty() {
                        ui.add_space(24.0);
                        ui.label(
                            egui::RichText::new("随便问点什么，或让 jojo 读文件、跑命令。").weak(),
                        );
                    }
                    for line in &self.conversation.lines {
                        let (prefix, color) = match line.role {
                            LineRole::User => ("你", egui::Color32::from_rgb(90, 160, 220)),
                            LineRole::Assistant => ("jojo", egui::Color32::from_rgb(90, 190, 130)),
                            LineRole::System => ("·", egui::Color32::from_rgb(220, 180, 80)),
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(prefix).color(color).strong());
                            ui.label(&line.text);
                        });
                        ui.add_space(6.0);
                    }
                    for card in &self.conversation.tools {
                        self.render_tool_card(ui, card);
                    }
                });
        });
    }

    fn render_tool_card(&self, ui: &mut egui::Ui, card: &ToolCard) {
        let (mark, color) = match card.status {
            ToolStatus::Running => ("⏳", egui::Color32::from_rgb(220, 180, 80)),
            ToolStatus::Ok => ("✓", egui::Color32::from_rgb(90, 190, 130)),
            ToolStatus::Error => ("✗", egui::Color32::from_rgb(220, 90, 90)),
        };
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(mark).color(color).strong());
                ui.label(egui::RichText::new(&card.name).strong());
                ui.label(egui::RichText::new(&card.args).weak().monospace());
                if let Some(ms) = card.duration_ms {
                    ui.label(egui::RichText::new(format!("{ms}ms")).weak());
                }
            });
            if !card.output.is_empty() {
                ui.label(egui::RichText::new(&card.output).monospace().small());
            }
        });
        ui.add_space(4.0);
    }

    fn render_approval(&mut self, ctx: &egui::Context) {
        let Some(state) = &self.approval else { return };
        let request = &state.prompt.request;
        // 编辑模式缓冲（与借用分离）
        let mut editing = state.edit_buffer.is_some();
        let mut buffer = state.edit_buffer.clone().unwrap_or_default();
        let mut edit_error = state.edit_error.clone();
        let mut decision: Option<Decision> = None;
        let mut close = false;

        egui::Modal::new(egui::Id::unique("approval-modal")).show(ctx, |ui| {
            ui.set_min_width(520.0);
            ui.heading("需要审批");
            ui.label(format!(
                "工具：{}（{}）",
                request.tool,
                request.permission.as_str()
            ));
            ui.label(format!("目标：{}", request.target));
            ui.separator();

            if editing {
                ui.label("编辑参数 JSON（提交后按编辑结果执行）：");
                let resp = ui.add(
                    egui::TextEdit::multiline(&mut buffer)
                        .desired_rows(8)
                        .code_editor(),
                );
                if let Some(err) = &edit_error {
                    ui.colored_label(egui::Color32::RED, err);
                }
                ui.horizontal(|ui| {
                    if ui.button("提交编辑").clicked() {
                        match serde_json::from_str::<serde_json::Value>(&buffer) {
                            Ok(v) => decision = Some(Decision::Edit(v)),
                            Err(e) => edit_error = Some(format!("JSON 无效：{e}")),
                        }
                    }
                    if ui.button("返回").clicked() {
                        editing = false;
                    }
                });
                let _ = resp;
            } else {
                ui.label(
                    egui::RichText::new(request.args.to_string())
                        .monospace()
                        .small(),
                );
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("批准").clicked() {
                        decision = Some(Decision::Approve);
                    }
                    if ui.button("拒绝").clicked() {
                        decision = Some(Decision::Deny);
                    }
                    if ui.button("编辑参数").clicked() {
                        editing = true;
                        let pretty = serde_json::to_string_pretty(&request.args)
                            .unwrap_or_else(|_| request.args.to_string());
                        buffer = pretty;
                    }
                });
            }
            if ui.button("关闭（视为拒绝）").clicked() {
                decision = Some(Decision::Deny);
            }
        });

        // 回写状态
        if let Some(state) = &mut self.approval {
            state.edit_buffer = if editing { Some(buffer) } else { None };
            state.edit_error = edit_error;
        }
        if let Some(d) = decision {
            close = true;
            self.resolve_approval(d);
        }
        let _ = close;
    }

    fn render_settings(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let mut apply = false;
        egui::Window::new("设置").open(&mut open).show(ctx, |ui| {
            let cfg = self.host.config();
            ui.label(format!("provider：{}", cfg.provider_name()));
            ui.label(format!("model：{}", cfg.model_or_default()));
            ui.label(format!("base_url：{}", cfg.base_url_or_default()));
            ui.label(format!("shell：{}", cfg.shell_backend().as_str()));
            ui.label(format!(
                "workflow：{}",
                cfg.workflow_path().unwrap_or("（内置默认流水线）")
            ));
            ui.separator();
            ui.label(
                egui::RichText::new(
                    "改配置请编辑 jojo.toml 或设置 JOJO_* 环境变量，然后重建会话。",
                )
                .small()
                .weak(),
            );
            if ui.button("重建会话").clicked() {
                apply = true;
            }
        });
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

/// 作业列表里的副标题（阶段 + 工件数）。
fn assignment_detail(workspace: &std::path::Path, id: &str) -> String {
    match ArtifactStore::open(workspace, id) {
        Ok(store) => format!("{} · {} 个工件", store.phase().as_str(), store.list().len()),
        Err(_) => "（读取失败）".to_string(),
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
