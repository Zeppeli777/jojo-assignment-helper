//! GUI 主界面状态与事件编排：会话状态机 / 审批弹窗 / 消息模型均复用 `jojo-app::session`。
//!
//! 这一层负责持有各面板状态、消费 `UiEvent` / `WorkEvent`（经由 GPUI `cx.spawn` 异步唤醒）、
//! 并路由 [`PanelAction`] 到具体操作。

use gpui::{
    Context, IntoElement, ParentElement as _, Render, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use jojo_app::work::{AssignmentSummary, WorkCommand, WorkEvent, WorkOutcome, WorkflowSnapshot};
use jojo_app::{AgentEvent, ApprovalPrompt, Decision, Host, SessionState};
use tokio::sync::mpsc::error::TryRecvError;

use crate::bridge::{Bridge, UiCommand, UiEvent};
use crate::panels::{self, Mastery, Panel, PanelAction, Task, Teaching, Workflow};
use crate::shot::ShotHook;
use crate::theme::{self, ThemeMode, cjk_font_family};

#[cfg(test)]
pub use jojo_app::{LineRole, ToolStatus};

/// GUI 会话默认配置：工具参数摘要 100 字，输出预览 400 字。
pub fn new_gui_session(provider: impl Into<String>, model: impl Into<String>) -> SessionState {
    SessionState::new()
        .with_provider_model(provider, model)
        .with_args_summary_limit(100)
        .with_output_preview_limit(Some(400))
}

/// GUI 主视图实体。
pub struct JojoApp {
    pub bridge: Bridge,
    pub host: Host,
    /// 与 TUI 共用的统一会话状态机（消息流 / 工具卡片 / 审批弹窗 / 用量 / 忙碌态 / 提示）。
    pub session: SessionState,
    pub panel: Panel,
    pub assignments: Vec<AssignmentSummary>,
    pub assignment: Option<WorkflowSnapshot>,
    pub teaching: Teaching,
    pub workflow: Workflow,
    pub mastery: Mastery,
    pub settings: panels::settings::SettingsState,
    pub chat: Option<panels::chat::ChatState>,
    pub compact_picker_open: bool,
    pub task: Option<Task>,
    pub notice: Option<Result<String, String>>,
    /// 下一帧滚到底部（流式输出时保持可见）。
    pub stick_to_bottom: bool,
    /// 自截图钩子（仅 `JOJO_GUI_SHOT` 设置时生效）。
    pub shot: ShotHook,
    /// 自动提交的文本（`JOJO_GUI_AUTOSUBMIT`，仅视觉验收用）。
    autosubmit: Option<String>,
    /// 启动时注入一条假审批（`JOJO_GUI_DEMO_APPROVAL`，仅视觉验收用）。
    demo_approval: bool,
    /// Johnny-Style 主题（浅色暖纸白 / 深色午夜靛蓝）。
    pub theme: ThemeMode,
}

impl JojoApp {
    pub fn new(host: Host, shot: ShotHook, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let theme = ThemeMode::from_env();
        theme::sync_component_theme(theme, Some(window), cx);

        let assignments = host.assignment_summaries().unwrap_or_default();
        let session = new_gui_session(host.provider_name(), host.model());
        let mut bridge = Bridge::start(host.clone());

        if let Some(mut event_rx) = bridge.take_events() {
            cx.spawn(async move |this, cx| {
                while let Some(event) = event_rx.recv().await {
                    let ok = this.update(cx, |app, cx| {
                        app.handle_ui_event(event);
                        cx.notify();
                    });
                    if ok.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }

        let chat = panels::chat::ChatState::new(window, cx);
        let mut app = Self {
            bridge,
            host,
            session,
            assignments,
            panel: Panel::Chat,
            assignment: None,
            teaching: Teaching::default(),
            workflow: Workflow::default(),
            mastery: Mastery::default(),
            settings: panels::settings::SettingsState::default(),
            chat: Some(chat),
            compact_picker_open: false,
            task: None,
            notice: None,
            stick_to_bottom: true,
            shot,
            autosubmit: std::env::var("JOJO_GUI_AUTOSUBMIT").ok(),
            demo_approval: std::env::var_os("JOJO_GUI_DEMO_APPROVAL").is_some(),
            theme,
        };
        if let Some(id) = app.assignments.first().map(|s| s.id.clone()) {
            app.select(&id);
        }
        if app.demo_approval && app.session.pending_approval.is_none() {
            app.demo_approval = false;
            let (reply, _rx) = tokio::sync::oneshot::channel();
            app.session.push_approval(ApprovalPrompt {
                request: jojo_kernel::approval::ApprovalRequest {
                    tool: "shell".into(),
                    target: "npm install".into(),
                    permission: jojo_kernel::Permission::Exec,
                    args: serde_json::json!({"command": "npm install"}),
                },
                reply,
            });
        }
        if let Some(text) = app.autosubmit.take() {
            app.submit_text(text);
        }
        app
    }

    pub fn busy(&self) -> bool {
        self.task.is_some() || self.session.is_busy()
    }

    pub fn handle_ui_event(&mut self, event: UiEvent) {
        if matches!(&event, UiEvent::Reconfigured { .. }) && !self.shot.enabled() {
            let prev_ws = self.host.workspace().to_path_buf();
            self.host = self.bridge.active_host.borrow().clone();
            let ws_changed = self.host.workspace() != prev_ws.as_path();
            self.settings.vault.refresh(&self.host.vault());
            self.settings.model.sync_from_host(&self.host);
            self.session.reset(None);
            self.refresh_assignments();
            if ws_changed {
                self.assignment = None;
                self.teaching = Teaching::default();
                self.workflow = Workflow::default();
                self.mastery = Mastery::default();
                if let Some(first_id) = self.assignments.first().map(|s| s.id.clone()) {
                    self.select(&first_id);
                }
            } else if let Some(id) = self.assignment.as_ref().map(|d| d.meta.id.clone()) {
                if self.assignments.iter().any(|s| s.id == id) {
                    self.select(&id);
                } else {
                    self.assignment = None;
                    self.teaching = Teaching::default();
                    self.workflow = Workflow::default();
                    self.mastery = Mastery::default();
                }
            }
        }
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

    pub fn refresh_assignments(&mut self) {
        match self.host.assignment_summaries() {
            Ok(items) => self.assignments = items,
            Err(e) => self.notice = Some(Err(e.to_string())),
        }
    }

    pub fn select(&mut self, id: &str) {
        self.notice = None;
        self.assignment = None;
        self.teaching = Teaching::default();
        self.mastery = Mastery::default();
        match self.host.workflow_snapshot(id) {
            Ok(snapshot) => {
                self.workflow.load(&self.host, &snapshot);
                self.assignment = Some(snapshot);
            }
            Err(e) => {
                self.notice = Some(Err(e.to_string()));
                return;
            }
        }
        match self.host.teach_snapshot(id) {
            Ok(snapshot) => self.teaching.load(snapshot),
            Err(e) => self.notice = Some(Err(e.to_string())),
        }
        match self.host.mastery_snapshot(id) {
            Ok(snapshot) => self.mastery.load(
                snapshot,
                self.host.config().mastery_max_followups().unwrap_or(5),
            ),
            Err(e) => self.notice = Some(Err(e.to_string())),
        }
    }

    pub fn dispatch(&mut self, cmd: WorkCommand) {
        if self.busy() {
            return;
        }
        let id = cmd.id().to_string();
        self.notice = None;
        match self.bridge.work.submit(&self.host, cmd) {
            Ok(events) => {
                self.task = Some(Task {
                    id,
                    owner: self.panel,
                    events,
                });
            }
            Err(e) => self.notice = Some(Err(e.to_string())),
        }
    }

    /// 排空当前后台 `Task` 的所有已到达 `WorkEvent`。
    pub fn drain_work(&mut self) {
        while let Some(task) = &mut self.task {
            let event = match task.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    WorkEvent::Finished(Err("后台任务已断开".into()))
                }
            };
            match event {
                WorkEvent::NodeStarted { .. } => {
                    let id = task.id.clone();
                    self.select(&id);
                    self.refresh_assignments();
                }
                WorkEvent::Checkpoint(prompt) => {
                    let id = task.id.clone();
                    self.select(&id);
                    self.workflow.checkpoint = Some(prompt);
                    self.panel = Panel::Workflow;
                    self.refresh_assignments();
                }
                WorkEvent::LessonSaved(snapshot) => self.teaching.load(snapshot),
                WorkEvent::Approval(prompt) => {
                    self.session.push_approval(prompt);
                }
                WorkEvent::Finished(result) => {
                    let owner = task.owner;
                    let id = task.id.clone();
                    self.task = None;
                    if owner == Panel::Mastery {
                        self.select(&id);
                        if result.is_ok() {
                            self.mastery.page = panels::Page::Report;
                        }
                    }
                    if owner == Panel::Workflow && (result.is_ok() || self.workflow.draft.is_none())
                    {
                        self.select(&id);
                    }
                    if owner == Panel::Teach && result.is_ok() {
                        self.assignment = self.host.workflow_snapshot(&id).ok();
                    }
                    self.refresh_assignments();
                    self.notice = Some(result.map(|outcome| match outcome {
                        WorkOutcome::Archived => "审核通过，作业已归档".into(),
                        WorkOutcome::Paused(node) => format!("已在 {node} 暂停，恢复时将重新确认"),
                        WorkOutcome::StepConfirmed => "已保存跟做进度".into(),
                        WorkOutcome::Reviewed { mastered, total } => {
                            format!("本次讲通 {mastered}/{total} 个概念")
                        }
                    }));
                }
                WorkEvent::Coach(event) => self.mastery.apply(event),
            }
        }
    }

    pub fn submit_text(&mut self, text: String) {
        if text.trim().is_empty() || self.busy() {
            return;
        }
        self.panel = Panel::Chat;
        self.session.begin_turn(&text, true);
        self.stick_to_bottom = true;
        self.bridge.submit(text);
    }

    pub fn set_theme(
        &mut self,
        mode: ThemeMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.theme != mode {
            self.theme = mode;
            theme::sync_component_theme(mode, window, cx);
            cx.notify();
        }
    }

    pub fn resolve_approval(&mut self, decision: Decision) {
        self.session.resolve_approval(decision);
    }

    /// 路由来自各面板的 [`PanelAction`]。
    pub fn apply_action(
        &mut self,
        action: PanelAction,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        match action {
            PanelAction::SwitchPanel(panel) => {
                if self.panel == Panel::Settings && panel != Panel::Settings {
                    if let Some(w) = window {
                        self.settings.model.clear_sensitive_input(Some(w), cx);
                        self.settings
                            .vault
                            .clear_sensitive_view_with_window(Some(w), cx);
                    } else {
                        self.settings.model.clear_sensitive_input(None, cx);
                        self.settings
                            .vault
                            .clear_sensitive_view_with_window(None, cx);
                    }
                } else if panel == Panel::Settings && self.panel != Panel::Settings {
                    let vault = self.host.vault();
                    self.settings.vault.refresh(&vault);
                    if !self.settings.model.dirty {
                        let host = self.host.clone();
                        self.settings.model.sync_from_host(&host);
                    }
                }
                self.panel = panel;
            }
            PanelAction::SelectAssignment(id) => {
                if !self.busy() {
                    self.compact_picker_open = false;
                    self.select(&id);
                    if matches!(self.panel, Panel::Chat | Panel::Settings) {
                        self.panel = Panel::Workflow;
                    }
                }
            }
            PanelAction::RefreshAssignments => {
                if !self.busy() {
                    let id = self.assignment.as_ref().map(|d| d.meta.id.clone());
                    self.refresh_assignments();
                    if let Some(id) = id {
                        self.select(&id);
                    }
                }
            }
            PanelAction::Dispatch(cmd) => self.dispatch(cmd),
            PanelAction::SubmitChat(text) => self.submit_text(text),
            PanelAction::ResetChat => {
                self.panel = Panel::Chat;
                self.session.reset(None);
                self.bridge.reset();
            }
            PanelAction::CancelChat => {
                self.bridge.cancel();
                self.session.cancel_turn();
            }
            PanelAction::ResolveApproval(decision) => self.resolve_approval(decision),
            PanelAction::SetTheme(mode) => self.set_theme(mode, window, cx),
            PanelAction::Reconfigure => {
                if !self.busy() && !self.shot.enabled() {
                    self.bridge.send(UiCommand::Reconfigure);
                }
            }
            PanelAction::ApplyHost { config, workspace } => {
                if !self.busy() && !self.shot.enabled() {
                    self.bridge.send(UiCommand::Apply {
                        config: Box::new(config),
                        workspace,
                    });
                }
            }
            PanelAction::DismissNotice => self.notice = None,
            PanelAction::Notice(res) => self.notice = Some(res),
        }
        cx.notify();
    }
}

impl Render for JojoApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_work();
        if self.shot.enabled() && crate::shot::prepare_shot(self, window, cx) {
            return div().into_any_element();
        }

        let p = self.theme.palette();
        let compact = panels::navigation::is_compact(window);
        let top_bar = panels::navigation::render_top_bar_with_window(self, &p, window, cx);

        let body = match self.panel {
            Panel::Chat => {
                let mut chat = self.chat.take().expect("ChatState must be initialized");
                let el = chat.render(self, &p, window, cx);
                self.chat = Some(chat);
                self.stick_to_bottom = false;
                el
            }
            Panel::Teach => panels::teach::render(self, &p, window, cx),
            Panel::Workflow => panels::workflow::render(self, &p, window, cx),
            Panel::Mastery => panels::mastery::render(self, &p, window, cx),
            Panel::Settings => panels::settings::render(self, &p, window, cx),
        };

        let approval_modal = {
            let mut chat = self.chat.take().expect("ChatState must be initialized");
            let modal = chat.render_approval_modal(self, &p, window, cx);
            self.chat = Some(chat);
            modal
        };

        let layout = if compact {
            let nav = panels::navigation::render_compact_nav(
                self,
                &p,
                self.compact_picker_open,
                |this, _, cx| {
                    this.compact_picker_open = !this.compact_picker_open;
                    cx.notify();
                },
                cx,
            );
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .child(nav)
                .child(div().flex_1().min_h(px(0.0)).w_full().child(body))
        } else {
            let sidebar = panels::navigation::render_sidebar(self, &p, cx);
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_row()
                .child(sidebar)
                .child(div().flex_1().min_w(px(0.0)).h_full().child(body))
        };

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.surface_page)
            .text_color(p.text_primary)
            .font_family(cjk_font_family())
            .child(top_bar)
            .child(layout)
            .children(gpui_component::Root::render_notification_layer(window, cx))
            .when_some(approval_modal, |el, modal| el.child(modal))
            .into_any_element()
    }
}
