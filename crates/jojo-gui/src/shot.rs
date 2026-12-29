//! 自截图钩子（`JOJO_GUI_SHOT=<path>`）：渲染若干帧后截屏、落盘、退出。
//!
//! 用途：**GUI 视觉验收**与未来视觉回归——用 egui 自己的 framebuffer，
//! 不受系统窗口位置/边框影响（外接窗口截图会被裁边）。
//!
//! 未设置环境变量时完全不起作用（零开销）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 截图状态。
pub struct ShotHook {
    path: Option<std::path::PathBuf>,
    /// 等这么多帧再截（让布局与字体稳定）。
    wait_frames: u32,
    frame: u32,
    requested: bool,
    done: Arc<AtomicBool>,
}

impl ShotHook {
    pub fn enabled(&self) -> bool {
        self.path.is_some()
    }

    pub fn from_env() -> Self {
        Self {
            path: std::env::var_os("JOJO_GUI_SHOT").map(std::path::PathBuf::from),
            wait_frames: std::env::var("JOJO_GUI_SHOT_FRAMES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(10),
            frame: 0,
            requested: false,
            done: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 每帧调用：到点请求截图；拿到后关闭窗口。
    pub fn tick(&mut self, ctx: &egui::Context) {
        let Some(path) = self.path.clone() else {
            return;
        };

        self.frame += 1;
        if !self.requested && self.frame >= self.wait_frames {
            self.requested = true;
            let done = self.done.clone();
            let path = path.clone();
            ctx.request_screenshot(move |image| {
                match save_color_image(&image, &path) {
                    Ok(()) => println!("GUI 截图已保存：{}", path.display()),
                    Err(e) => eprintln!("GUI 截图保存失败：{e}"),
                }
                done.store(true, Ordering::SeqCst);
            });
        }

        if self.done.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            // 回调在线程外完成，主动请求重绘以推进关闭
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
}

/// `ColorImage` → PNG 文件。
fn save_color_image(image: &egui::ColorImage, path: &std::path::Path) -> anyhow::Result<()> {
    let [w, h] = image.size;
    let mut rgba = Vec::with_capacity(w * h * 4);
    for pixel in &image.pixels {
        let [r, g, b, a] = pixel.to_array();
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    let buffer = image::RgbaImage::from_raw(w as u32, h as u32, rgba)
        .ok_or_else(|| anyhow::anyhow!("截图尺寸不匹配（{w}x{h}）"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    buffer.save(path)?;
    Ok(())
}
