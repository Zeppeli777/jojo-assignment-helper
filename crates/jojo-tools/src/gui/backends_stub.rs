//! 非 Windows 平台的桩后端：明确报错，不静默失败。
//!（Windows 上编译但不用——按平台条件装配。）
#![allow(dead_code)]

use super::{CapturedScreen, GuiError, InputBackend, MouseButton, ScreenCapture, UiNode, UiReader};

/// 桩截图。
#[derive(Debug)]
pub struct StubScreenCapture;

impl ScreenCapture for StubScreenCapture {
    fn capture(&self) -> Result<CapturedScreen, GuiError> {
        Err(GuiError::Unsupported("截图仅支持 Windows".into()))
    }
}

/// 桩注入。
#[derive(Debug)]
pub struct StubInputBackend;

impl InputBackend for StubInputBackend {
    fn click(&self, _x: i32, _y: i32, _button: MouseButton) -> Result<(), GuiError> {
        Err(GuiError::Unsupported("键鼠注入仅支持 Windows".into()))
    }

    fn type_text(&self, _text: &str) -> Result<(), GuiError> {
        Err(GuiError::Unsupported("键鼠注入仅支持 Windows".into()))
    }

    fn key(&self, _key: &str) -> Result<(), GuiError> {
        Err(GuiError::Unsupported("键鼠注入仅支持 Windows".into()))
    }

    fn screen_size(&self) -> Result<(u32, u32), GuiError> {
        Err(GuiError::Unsupported("屏幕尺寸仅支持 Windows".into()))
    }
}

/// 桩 UI 读取。
#[derive(Debug)]
pub struct StubUiReader;

impl UiReader for StubUiReader {
    fn read(&self, _max_depth: u32) -> Result<Vec<UiNode>, GuiError> {
        Err(GuiError::Unsupported("UI 树读取仅支持 Windows".into()))
    }
}
