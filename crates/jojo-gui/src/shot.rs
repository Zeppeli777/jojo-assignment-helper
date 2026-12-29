//! JOJO_GUI_SHOT=<单图.png|目录>。纯场景规划与环境解析逻辑保留；
//! 窗口帧捕获与 16 场景驱动由 Phase 2B Author D 接入（Windows `PrintWindow` + `lab.rs`）。
#[allow(dead_code)] // 保持 demo.rs 原样不变；coach 供 Phase 2B mastery 截图场景使用
pub mod demo;
pub mod lab;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[allow(dead_code)] // 16 场景名表，供 Phase 2B Author D 驱动
pub const SCENES: &[&str] = &[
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
#[allow(dead_code)] // 截图钩子字段，供 Phase 2B Author D 驱动
pub struct ShotHook {
    pub plan: VecDeque<(String, PathBuf)>,
    pub wait_frames: u32,
    pub frame: u32,
    pub started: Option<Instant>,
    pub requested: bool,
    pub ready: bool,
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

    pub fn outputs(path: PathBuf, panel: Option<&str>) -> VecDeque<(String, PathBuf)> {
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
