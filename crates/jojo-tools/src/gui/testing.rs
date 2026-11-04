//! 录制回放替身（测试与无 GUI 环境用）——**绝不碰真实桌面**。
//!
//! - [`ScriptedScreenCapture`]：返回固定尺寸的占位 PNG；
//! - [`RecordingInputBackend`]：记录全部注入动作而不执行；
//! - [`StubUiReader`]：返回空控件树。

use std::sync::Mutex;

use super::{CapturedScreen, GuiError, InputBackend, MouseButton, ScreenCapture, UiNode, UiReader};

/// 占位 PNG（1x1 透明像素，尺寸元数据由字段给出）。
fn placeholder_png() -> Vec<u8> {
    // 标准 1x1 透明 PNG
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x62, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    PNG.to_vec()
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
            png: placeholder_png(),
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
