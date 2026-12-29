//! JOJO_GUI_SHOT=<单图.png|目录>。
//! 完整 16 场景驱动与 Windows 客户端区域截图捕获（`PrintWindow` + `PW_RENDERFULLCONTENT`）；
//! 非 Windows 平台提供零警告编译桩。

#[allow(dead_code)] // 保持 demo.rs 原样不变；coach 供 mastery 截图场景使用
pub mod demo;
pub mod lab;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{Context, Window};
use jojo_app::work::WorkCommand;

use crate::app::JojoApp;
use crate::panels::{ImageView, Page, Panel};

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

    fn reset_scene(&mut self) {
        self.started = None;
        self.requested = false;
        self.ready = false;
        self.frame = 0;
    }
}

/// 驱动当前截图场景的状态机。返回 `true` 表示本帧仅用于准备演示材料或退出。
#[allow(dead_code)] // Phase 2B 完成后由 app.rs render() 接线调用
pub fn prepare_shot(app: &mut JojoApp, window: &mut Window, cx: &mut Context<JojoApp>) -> bool {
    if !app.shot.enabled() {
        return false;
    }

    let Some((name, output_path)) = app.shot.plan.front().cloned() else {
        window.remove_window();
        return true;
    };
    let scene = name.as_str();

    // `lab` 场景直接由纯 Rust 渲染器离线生成教学材料，无需等待额外窗口帧。
    if scene == "lab" {
        let image = lab::render();
        if let Err(e) = lab::save(&image, app.host.workspace()) {
            return fail_shot(app, window, format!("生成虚拟实验材料失败：{e:#}"));
        }
        app.shot.plan.pop_front();
        app.shot.reset_scene();
        schedule_tick(cx);
        return true;
    }

    if app.shot.started.is_none() {
        app.shot.started = Some(Instant::now());
        app.task = None; // 丢弃上个演示的事件接收端，取消挂起的卡点或练习。
        app.select(if scene.ends_with("-empty") {
            demo::EMPTY
        } else {
            demo::ID
        });
        app.panel = match scene {
            "chat-empty" => Panel::Chat,
            "chat" => {
                if app.session.lines.is_empty() && !app.session.is_busy() {
                    app.submit_text(
                        "我用 1.5 kHz 对 1 kHz 的正弦信号采样，为什么频谱主峰变成了 500 Hz？"
                            .into(),
                    );
                }
                Panel::Chat
            }
            "teach" | "teach-trajectory" | "teach-history" | "teach-zoom" | "teach-empty" => {
                if scene == "teach-zoom" {
                    app.teaching.zoom_by(0.5);
                }
                if scene == "teach-trajectory" {
                    app.teaching.switch(ImageView::Trajectory);
                }
                if scene == "teach-history" {
                    app.teaching.switch(ImageView::History);
                }
                Panel::Teach
            }
            "workflow" => {
                app.panel = Panel::Workflow;
                app.dispatch(WorkCommand::Resume {
                    id: demo::ID.into(),
                    goal: false,
                });
                Panel::Workflow
            }
            "workflow-empty" => Panel::Workflow,
            "workflow-preview" => {
                if let Some(data) = app.assignment.as_ref() {
                    let latest_report = data
                        .artifacts
                        .iter()
                        .rev()
                        .find(|a| a.name == "report")
                        .cloned();
                    app.workflow
                        .doc
                        .select(&app.host, data, latest_report.as_ref());
                }
                Panel::Workflow
            }
            "workflow-new" => {
                app.workflow.draft = Some(Default::default());
                Panel::Workflow
            }
            "mastery-card" => {
                app.mastery.page = Page::Card;
                app.mastery.selected = 1;
                Panel::Mastery
            }
            "mastery-report" => {
                app.mastery.page = Page::Report;
                Panel::Mastery
            }
            "mastery-empty" => Panel::Mastery,
            "mastery" => {
                app.panel = Panel::Mastery;
                app.host = demo::coach(app.host.workspace());
                app.dispatch(WorkCommand::Mastery {
                    id: demo::ID.into(),
                    max_followups: Some(5),
                    reextract: false,
                });
                Panel::Mastery
            }
            "settings" => Panel::Settings,
            _ => return fail_shot(app, window, format!("未知截图面板，支持 {SCENES:?}")),
        };
    }

    if app
        .shot
        .started
        .is_some_and(|t| t.elapsed() > Duration::from_secs(30))
    {
        return fail_shot(
            app,
            window,
            format!("面板 {scene} 等待超时，最近事件 {:?}", app.notice),
        );
    }

    app.shot.ready = match scene {
        "chat" => !app.session.is_busy(),
        "workflow" => {
            if let Some(cp) = &app.workflow.checkpoint
                && !app.shot.ready
                && let Some(data) = app.assignment.as_ref()
            {
                app.workflow
                    .doc
                    .open_comparison(&app.host, data, &cp.output);
            }
            app.workflow.checkpoint.is_some()
        }
        "mastery" => {
            let coach = &mut app.mastery.coach;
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

    if app.shot.ready && !app.shot.requested {
        app.shot.frame += 1;
        if app.shot.frame >= app.shot.wait_frames {
            app.shot.requested = true;
            match capture_window_client(window) {
                Ok(image) => {
                    if let Some(dir) = output_path.parent()
                        && !dir.as_os_str().is_empty()
                        && let Err(e) = std::fs::create_dir_all(dir)
                    {
                        return fail_shot(app, window, format!("创建截图目录失败：{e:#}"));
                    }
                    if let Err(e) = image.save(&output_path) {
                        return fail_shot(app, window, format!("保存截图失败：{e:#}"));
                    }
                    println!(
                        "GUI 截图已保存：{}  {}x{}",
                        output_path.display(),
                        image.width(),
                        image.height()
                    );
                    app.shot.plan.pop_front();
                    app.shot.reset_scene();
                    if app.shot.plan.is_empty() {
                        window.remove_window();
                        return true;
                    }
                }
                Err(e) => return fail_shot(app, window, format!("截图捕获失败：{e:#}")),
            }
        }
    }

    schedule_tick(cx);
    false
}

fn schedule_tick(cx: &mut Context<JojoApp>) {
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(32))
            .await;
        let _ = this.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

fn fail_shot(app: &mut JojoApp, window: &mut Window, error: String) -> bool {
    *app.shot.failure.lock().unwrap() = Some(error);
    window.remove_window();
    true
}

/// 捕获窗口客户端区域为 RGBA 图像（Windows 使用 `PrintWindow` + `PW_RENDERFULLCONTENT`）。
#[cfg(target_os = "windows")]
pub fn capture_window_client(window: &Window) -> anyhow::Result<image::RgbaImage> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, ClientToScreen, CreateCompatibleBitmap,
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC,
        SelectObject,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, PW_RENDERFULLCONTENT,
    };

    let handle = HasWindowHandle::window_handle(window)
        .map_err(|e| anyhow::anyhow!("获取窗口句柄失败：{e}"))?;
    let hwnd: HWND = match handle.as_raw() {
        RawWindowHandle::Win32(win32) => win32.hwnd.get() as HWND,
        other => anyhow::bail!("不支持的窗口句柄类型：{other:?}"),
    };

    // SAFETY: 所有 Win32 句柄均来自当前存活的 GPUI 窗口；每个 GDI 对象在返回前均成对释放。
    unsafe {
        let mut win_rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut win_rect) == 0 {
            anyhow::bail!("GetWindowRect 失败");
        }
        let mut client_rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetClientRect(hwnd, &mut client_rect) == 0 {
            anyhow::bail!("GetClientRect 失败");
        }
        let mut origin = POINT { x: 0, y: 0 };
        if ClientToScreen(hwnd, &mut origin) == 0 {
            anyhow::bail!("ClientToScreen 失败");
        }

        let win_w = win_rect.right - win_rect.left;
        let win_h = win_rect.bottom - win_rect.top;
        let client_w = client_rect.right - client_rect.left;
        let client_h = client_rect.bottom - client_rect.top;
        anyhow::ensure!(
            win_w > 0 && win_h > 0 && client_w > 0 && client_h > 0,
            "窗口尺寸无效：win=({win_w}x{win_h}), client=({client_w}x{client_h})"
        );

        let offset_x = (origin.x - win_rect.left).clamp(0, win_w - 1) as u32;
        let offset_y = (origin.y - win_rect.top).clamp(0, win_h - 1) as u32;
        let crop_w = (client_w as u32).min(win_w as u32 - offset_x);
        let crop_h = (client_h as u32).min(win_h as u32 - offset_y);

        let screen_dc = GetDC(hwnd);
        anyhow::ensure!(!screen_dc.is_null(), "GetDC 失败");
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(hwnd, screen_dc);
            anyhow::bail!("CreateCompatibleDC 失败");
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, win_w, win_h);
        if bitmap.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(hwnd, screen_dc);
            anyhow::bail!("CreateCompatibleBitmap 失败");
        }
        let prev = SelectObject(mem_dc, bitmap);

        let printed = PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: win_w,
                biHeight: -win_h, // 负高度表示自顶向下扫描行
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default(); 1],
        };
        let mut bgra = vec![0u8; (win_w as usize) * (win_h as usize) * 4];
        let lines = GetDIBits(
            mem_dc,
            bitmap,
            0,
            win_h as u32,
            bgra.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );

        SelectObject(mem_dc, prev);
        DeleteObject(bitmap);
        DeleteDC(mem_dc);
        ReleaseDC(hwnd, screen_dc);

        anyhow::ensure!(printed != 0, "PrintWindow 失败");
        anyhow::ensure!(lines == win_h, "GetDIBits 返回行数不完整：{lines}/{win_h}");

        let mut rgba = Vec::with_capacity((crop_w as usize) * (crop_h as usize) * 4);
        let stride = (win_w as usize) * 4;
        for row in 0..crop_h as usize {
            let src_y = offset_y as usize + row;
            let row_start = src_y * stride + (offset_x as usize) * 4;
            let row_end = row_start + (crop_w as usize) * 4;
            for pixel in bgra[row_start..row_end].as_chunks::<4>().0 {
                rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
        }
        image::RgbaImage::from_raw(crop_w, crop_h, rgba)
            .ok_or_else(|| anyhow::anyhow!("截图尺寸不匹配"))
    }
}

/// 非 Windows 平台占位桩（保持 Linux CI 零警告编译）。
#[cfg(not(target_os = "windows"))]
pub fn capture_window_client(_window: &Window) -> anyhow::Result<image::RgbaImage> {
    anyhow::bail!("JOJO_GUI_SHOT 窗口捕获仅在 Windows 上实现")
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
