//! 面板只保存展示选择、编辑缓冲和临时回执。业务判断、工件查询与写入走 jojo-app。
mod document;
mod mastery;
mod navigation;
mod teach;
mod workflow;

use egui::{RichText, Ui};
use jojo_app::Phase;
use jojo_app::work::{WorkCommand, WorkEvent, WorkOutcome};
use tokio::sync::mpsc::{UnboundedReceiver, error::TryRecvError};

use crate::app::JojoApp;
use crate::theme::{self, JnPalette, Tone};
pub(crate) use mastery::Mastery;
pub(crate) use mastery::Page;
pub(crate) use teach::ImageView;
pub(crate) use teach::Teaching;
pub(crate) use workflow::Workflow;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Panel {
    #[default]
    Chat,
    Teach,
    Workflow,
    Mastery,
    Settings,
}

impl Panel {
    const ALL: [Self; 5] = [
        Self::Chat,
        Self::Teach,
        Self::Workflow,
        Self::Mastery,
        Self::Settings,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Chat => "会话",
            Self::Teach => "跟做教学",
            Self::Workflow => "作业流水线",
            Self::Mastery => "概念掌握",
            Self::Settings => "设置",
        }
    }
}

pub(crate) struct Task {
    id: String,
    owner: Panel,
    events: UnboundedReceiver<WorkEvent>,
}

fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Draft => "草稿",
        Phase::Analyzing => "分析",
        Phase::Planning => "规划",
        Phase::Gathering => "资料整理",
        Phase::Generating => "解答",
        Phase::Reviewing => "审核",
        Phase::Revising => "修订",
        Phase::AwaitingApproval => "待确认",
        Phase::Archived => "已归档",
    }
}

impl JojoApp {
    fn busy(&self) -> bool {
        self.task.is_some() || self.session.is_busy()
    }

    fn refresh_assignments(&mut self) {
        match self.host.assignment_summaries() {
            Ok(items) => self.assignments = items,
            Err(e) => self.notice = Some(Err(e.to_string())),
        }
    }

    pub(crate) fn select(&mut self, id: &str) {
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

    pub(crate) fn dispatch(&mut self, cmd: WorkCommand) {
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
                })
            }
            Err(e) => self.notice = Some(Err(e.to_string())),
        }
    }

    pub(crate) fn drain_work(&mut self) {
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
                            self.mastery.page = mastery::Page::Report;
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

    pub(crate) fn render_panel(&mut self, ui: &mut Ui) {
        let p = self.theme.palette();
        let margin = if ui.available_width() > 800.0 { 20 } else { 12 };
        let vertical = if ui.available_height() < 500.0 { 6 } else { 14 };
        let frame = egui::Frame::new()
            .fill(p.surface_page)
            .inner_margin(egui::Margin::symmetric(margin, vertical));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(self.panel.title()).strong().size(21.0));
                if self.panel != Panel::Settings
                    && !(self.panel == Panel::Workflow && self.workflow.draft.is_some())
                    && let Some(data) = &self.assignment
                {
                    ui.separator();
                    ui.add(
                        egui::Label::new(
                            RichText::new(&data.meta.title)
                                .size(15.0)
                                .color(p.text_secondary),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&data.meta.title);
                }
            });
            if let Some(notice) = &self.notice {
                let (text, color) = match notice {
                    Ok(s) => (s, p.status_success),
                    Err(s) => (s, p.status_error),
                };
                let hide = ui
                    .horizontal(|ui| {
                        let hide = ui.small_button("关闭").clicked();
                        ui.add(egui::Label::new(RichText::new(text).color(color)).truncate())
                            .on_hover_text(text);
                        hide
                    })
                    .inner;
                if hide {
                    self.notice = None;
                }
            }
            ui.add_space(3.0);
            match self.panel {
                Panel::Settings => self.settings(ui, &p),
                Panel::Workflow => self.workflow(ui, &p),
                Panel::Mastery if self.assignment.is_some() => self.mastery(ui, &p),
                Panel::Teach if self.assignment.is_some() => self.teach(ui, &p),
                _ => empty(
                    ui,
                    &p,
                    "尚未选择作业",
                    "从作业列表选择一项，或新建作业开始。",
                ),
            }
        });
    }
}

fn empty(ui: &mut Ui, p: &JnPalette, title: &str, hint: &str) {
    theme::jn_card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            theme::draw_jn_mark(ui, 32.0, p);
            ui.label(RichText::new(title).size(16.0).strong());
            ui.label(RichText::new(hint).color(p.text_secondary));
            ui.add_space(24.0);
        });
    });
}

fn tab(ui: &mut Ui, p: &JnPalette, text: &str, selected: bool) -> bool {
    theme::jn_small_pill_button(ui, text, if selected { Tone::Navy } else { Tone::Ghost }, p)
        .clicked()
}

fn progress(ui: &mut Ui, p: &JnPalette, done: usize, total: usize) {
    let value = done as f32 / total.max(1) as f32;
    ui.add(
        egui::ProgressBar::new(value)
            .fill(p.brand_blue)
            .desired_height(6.0)
            .desired_width(ui.available_width()),
    );
}
