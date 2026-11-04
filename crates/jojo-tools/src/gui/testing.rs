//! 录制回放替身（测试与无 GUI 环境用）——**绝不碰真实桌面**。
//!
//! - [`ScriptedScreenCapture`]：返回固定尺寸的占位 PNG；
//! - [`RecordingInputBackend`]：记录全部注入动作而不执行；
//! - [`StubUiReader`]：返回空控件树。

use std::sync::Mutex;

use super::{CapturedScreen, GuiError, InputBackend, MouseButton, ScreenCapture, UiNode, UiReader};

/// 占位 PNG（按声明尺寸生成浅灰画布，方便标注测试真实命中像素）。
fn placeholder_png(width: u32, height: u32) -> Vec<u8> {
    use image::{ImageFormat, Rgba, RgbaImage};
    let (w, h) = (width.max(1), height.max(1));
    let img = RgbaImage::from_pixel(w, h, Rgba([240, 240, 240, 255]));
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut cursor, ImageFormat::Png)
        .expect("占位 PNG 编码不应失败");
    cursor.into_inner()
}

/// 脚本化截图：固定尺寸 + 占位 PNG。
#[derive(Debug)]
pub struct ScriptedScreenCapture {
    width: u32,
    height: u32,
}

impl ScriptedScreenCapture {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

impl ScreenCapture for ScriptedScreenCapture {
    fn capture(&self) -> Result<CapturedScreen, GuiError> {
        Ok(CapturedScreen {
            png: placeholder_png(self.width, self.height),
            width: self.width,
            height: self.height,
        })
    }
}

/// 记录型注入后端：动作进日志，不真执行。
#[derive(Debug, Default)]
pub struct RecordingInputBackend {
    actions: Mutex<Vec<String>>,
}

impl RecordingInputBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// 已记录的动作（`click(x,y,button)` / `type(text)` / `key(name)`）。
    pub fn actions(&self) -> Vec<String> {
        self.actions.lock().unwrap().clone()
    }
}

impl InputBackend for RecordingInputBackend {
    fn click(&self, x: i32, y: i32, button: MouseButton) -> Result<(), GuiError> {
        self.actions
            .lock()
            .unwrap()
            .push(format!("click({x},{y},{button:?})").to_lowercase());
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<(), GuiError> {
        self.actions.lock().unwrap().push(format!("type({text})"));
        Ok(())
    }

    fn key(&self, key: &str) -> Result<(), GuiError> {
        self.actions.lock().unwrap().push(format!("key({key})"));
        Ok(())
    }

    fn screen_size(&self) -> Result<(u32, u32), GuiError> {
        Ok((1920, 1080))
    }
}

/// 空 UI 树（替身）。
#[derive(Debug)]
pub struct StubUiReader;

impl UiReader for StubUiReader {
    fn read(&self, _max_depth: u32) -> Result<Vec<UiNode>, GuiError> {
        Ok(Vec::new())
    }
}
