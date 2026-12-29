//! JOJO_GUI_SHOT=<单图.png|目录>。只导出本应用的帧缓冲，整个生命周期使用临时目录。
//! 目录模式逐页等待业务事件及布局稳定，输出完成后自动关窗。
pub(crate) mod demo;
mod lab;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::app::JojoApp;
use crate::panels::{ImageView, Page, Panel};
use jojo_app::work::WorkCommand;

const SCENES: &[&str] = &[
    "chat-empty",
    "chat",
    "teach",
    "teach-zoom",
    "teach-trajectory",
    "teach-history",
    "teach-empty",
    "workflow-preview",
    "workflow",
    "workflow-new",
    "workflow-empty",
    "mastery-card",
    "mastery-report",
    "mastery-empty",
    "mastery",
    "settings",
];

#[derive(Default)]
pub struct ShotHook {
    plan: VecDeque<(String, PathBuf)>,
    wait_frames: u32,
    frame: u32,
    started: Option<Instant>,
    requested: bool,
    ready: bool,
    capture: Arc<Mutex<Option<egui::ColorImage>>>,
    pub failure: Arc<Mutex<Option<String>>>,
}

impl ShotHook {
    pub fn enabled(&self) -> bool {
        !self.plan.is_empty()
    }

    pub fn from_env() -> Self {
        let Some(path) = std::env::var_os("JOJO_GUI_SHOT").filter(|p| !p.is_empty()) else {
            return Self::default();
        };
        let path = PathBuf::from(path);
        let panel = std::env::var("JOJO_GUI_SHOT_PANEL").ok();
        Self {
            plan: Self::outputs(path, panel.as_deref()),
            wait_frames: std::env::var("JOJO_GUI_SHOT_FRAMES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(6)
                .max(2),
            ..Default::default()
        }
    }

    fn outputs(path: PathBuf, panel: Option<&str>) -> VecDeque<(String, PathBuf)> {
        // 一些 PowerShell 版本清空环境变量后仍会传给子进程空字符串。
        let panel = panel.map(str::trim).filter(|s| !s.is_empty());
        let mut plan = VecDeque::new();
        let single = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
        for &name in SCENES {
            let wanted = panel.map_or(!single || name == "chat", |s| s == name);
            if wanted {
                let output = if single {
                    path.clone()
                } else {
                    path.join(format!("{name}.png"))
                };
                plan.push_back((name.to_owned(), output));
            }
        }
        if plan.is_empty() {
            plan.push_back(("unknown".to_owned(), path));
        }
        if plan
            .iter()
            .any(|(name, _)| name.starts_with("teach") && name != "teach-empty")
        {
            plan.push_front(("lab".to_owned(), PathBuf::new()));
        }
        plan
    }

    pub fn window_size(&self) -> [f32; 2] {
        if self.enabled()
            && let Ok(size) = std::env::var("JOJO_GUI_SHOT_SIZE")
            && let Some((w, h)) = size.split_once('x')
            && let (Ok(w), Ok(h)) = (w.parse::<u16>(), h.parse::<u16>())
        {
            return [w.max(760) as f32, h.max(480) as f32];
        }
        [1180., 780.]
    }

    pub fn tick(&mut self, ctx: &egui::Context) {
        if !self.enabled() {
            return;
        }
        if self.ready && !self.requested {
            self.frame += 1;
            if self.frame >= self.wait_frames {
                self.requested = true;
                let capture = self.capture.clone();
                ctx.request_screenshot(move |image| {
                    *capture.lock().unwrap() = Some((*image).clone());
                });
            }
        }
        ctx.request_repaint_after(Duration::from_millis(32));
    }

    fn save(&mut self, workspace: &std::path::Path) -> anyhow::Result<()> {
        let Some(image) = self.capture.lock().unwrap().take() else {
            return Ok(());
        };
        let (name, path) = self.plan.pop_front().unwrap();
        if name == "lab" {
            lab::save(&image, workspace)?;
        } else {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            rgba(&image)?.save(&path)?;
            println!(
                "GUI 截图已保存：{}  {}x{}",
                path.display(),
                image.width(),
                image.height()
            );
        }
        self.started = None;
        self.requested = false;
        self.ready = false;
        self.frame = 0;
        Ok(())
    }
}

fn rgba(image: &egui::ColorImage) -> anyhow::Result<image::RgbaImage> {
    let pixels = image.pixels.iter().flat_map(|p| p.to_array()).collect();
    image::RgbaImage::from_raw(image.width() as u32, image.height() as u32, pixels)
        .ok_or_else(|| anyhow::anyhow!("截图尺寸不匹配"))
}

impl JojoApp {
    /// 返回 true 代表该帧只用于制作演示材料或退出。
    pub(crate) fn prepare_shot(&mut self, ui: &mut egui::Ui) -> bool {
        if let Err(e) = self.shot.save(self.host.workspace()) {
            return self.fail_shot(ui, format!("截图失败：{e:#}"));
        }
        let Some((name, _)) = self.shot.plan.front() else {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return true;
        };
        let name = name.clone();
        let scene = name.as_str();
        if self.shot.started.is_none() {
            self.shot.started = Some(Instant::now());
            self.task = None; // 丢弃上个演示的事件接收端，取消挂起的卡点或练习。
            self.select(if scene.ends_with("-empty") {
                demo::EMPTY
            } else {
                demo::ID
            });
            self.panel = match scene {
                "lab" => Panel::Teach,
                "chat-empty" => Panel::Chat,
                "chat" => {
                    if self.session.lines.is_empty() && !self.session.is_busy() {
                        self.submit_text(
                            "我用 1.5 kHz 对 1 kHz 的正弦信号采样，为什么频谱主峰变成了 500 Hz？"
                                .into(),
                        );
                    }
                    Panel::Chat
                }
                "teach" | "teach-trajectory" | "teach-history" | "teach-zoom" | "teach-empty" => {
                    if scene == "teach-zoom" {
                        self.teaching.zoom_by(0.5);
                    }
                    if scene == "teach-trajectory" {
                        self.teaching.switch(ImageView::Trajectory);
                    }
                    if scene == "teach-history" {
                        self.teaching.switch(ImageView::History);
                    }
                    Panel::Teach
                }
                "workflow" => {
                    self.panel = Panel::Workflow;
                    self.dispatch(WorkCommand::Resume {
                        id: demo::ID.into(),
                        goal: false,
                    });
                    Panel::Workflow
                }
                "workflow-empty" => Panel::Workflow,
                "workflow-preview" => {
                    let data = self.assignment.as_ref().unwrap();
                    self.workflow.doc.select(
                        &self.host,
                        data,
                        data.artifacts.iter().rev().find(|a| a.name == "report"),
                    );
                    Panel::Workflow
                }
                "workflow-new" => {
                    self.workflow.draft = Some(Default::default());
                    Panel::Workflow
                }
                "mastery-card" => {
                    self.mastery.page = Page::Card;
                    self.mastery.selected = 1;
                    Panel::Mastery
                }
                "mastery-report" => {
                    self.mastery.page = Page::Report;
                    Panel::Mastery
                }
                "mastery-empty" => Panel::Mastery,
                "mastery" => {
                    self.panel = Panel::Mastery;
                    self.host = demo::coach(self.host.workspace());
                    self.dispatch(WorkCommand::Mastery {
                        id: demo::ID.into(),
                        max_followups: Some(5),
                        reextract: false,
                    });
                    Panel::Mastery
                }
                "settings" => Panel::Settings,
                _ => return self.fail_shot(ui, format!("未知截图面板，支持 {SCENES:?}")),
            };
        }
        if self
            .shot
            .started
            .is_some_and(|t| t.elapsed() > Duration::from_secs(30))
        {
            return self.fail_shot(
                ui,
                format!("面板 {scene} 等待超时，最近事件 {:?}", self.notice),
            );
        }
        self.shot.ready = match scene {
            "chat" => !self.session.is_busy(),
            "workflow" => {
                if let Some(cp) = &self.workflow.checkpoint
                    && !self.shot.ready
                {
                    self.workflow.doc.open_comparison(
                        &self.host,
                        self.assignment.as_ref().unwrap(),
                        &cp.output,
                    );
                }
                self.workflow.checkpoint.is_some()
            }
            "mastery" => {
                let coach = &mut self.mastery.coach;
                if coach.waiting() && coach.turns.len() == 1 {
                    let answer = if coach.active == Some(0) {
                        "如果信号带宽有限，采样频率高于最高频率的两倍，就能用样本还原原信号。"
                    } else {
                        "采样率是 1.5 kHz，信号频率是 1 kHz，观察到的主峰是两者之差，也就是 500 Hz。"
                    };
                    coach.reply(Some(answer));
                }
                coach.waiting() && coach.active == Some(1) && coach.turns.len() >= 3
            }
            _ => true,
        };
        if scene == "lab" {
            lab::paint(ui);
            self.shot.tick(ui.ctx());
            return true;
        }
        false
    }

    fn fail_shot(&mut self, ui: &egui::Ui, error: String) -> bool {
        *self.shot.failure.lock().unwrap() = Some(error);
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_outputs_and_teaching_prerequisites() {
        for (path, panel, scene, lab) in [
            ("one.png", None, "chat", false),
            ("one.png", Some(""), "chat", false),
            ("one.png", Some(" teach "), "teach", true),
            ("one.PNG", Some("settings"), "settings", false),
            ("one.png", Some("teach"), "teach", true),
            ("one.png", Some("teach-empty"), "teach-empty", false),
            ("one.png", Some("invalid"), "unknown", false),
        ] {
            let plan = ShotHook::outputs(path.into(), panel);
            assert_eq!(plan.len(), 1 + usize::from(lab));
            assert_eq!(plan[0].0 == "lab", lab);
            assert_eq!(
                plan.back().unwrap(),
                &(scene.to_string(), PathBuf::from(path))
            );
        }
    }

    #[test]
    fn directory_plan_covers_every_panel_once_and_never_writes_lab_frame() {
        let tmp = tempfile::tempdir().unwrap();
        let mut plan = ShotHook::outputs(tmp.path().into(), None);
        assert_eq!(plan, ShotHook::outputs(tmp.path().into(), Some("  ")));
        assert_eq!(
            plan.pop_front().unwrap(),
            ("lab".to_owned(), PathBuf::new())
        );
        assert_eq!(plan.len(), SCENES.len());
        for panel in ["chat", "teach", "workflow", "mastery", "settings"] {
            assert_eq!(plan.iter().filter(|(s, _)| s == panel).count(), 1);
        }
        for (name, file) in plan {
            assert_eq!(file, tmp.path().join(format!("{name}.png")));
        }
    }
}
