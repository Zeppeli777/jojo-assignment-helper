//! Windows 真实后端：xcap 截图 / enigo 键鼠 / UIA 读控件。
//!
//! 仅在 `cfg(windows)` 编译；Linux/macOS 用 `backends_stub`。

use super::{CapturedScreen, GuiError, InputBackend, MouseButton, ScreenCapture, UiNode, UiReader};

// ---------------------------------------------------------------- 截图（xcap）

/// xcap 截图后端（主屏）。
#[derive(Debug)]
pub struct XcapScreenCapture {
    _private: (),
}

impl Default for XcapScreenCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl XcapScreenCapture {
    pub fn new() -> Self {
        Self { _private: () }
    }
}

impl ScreenCapture for XcapScreenCapture {
    fn capture(&self) -> Result<CapturedScreen, GuiError> {
        let monitors =
            xcap::Monitor::all().map_err(|e| GuiError::Capture(format!("枚举显示器失败: {e}")))?;
        let monitor = monitors
            .first()
            .ok_or_else(|| GuiError::Capture("没有可用显示器".into()))?;
        let image = monitor
            .capture_image()
            .map_err(|e| GuiError::Capture(format!("截屏失败: {e}")))?;
        let width = image.width();
        let height = image.height();
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| GuiError::Capture(format!("PNG 编码失败: {e}")))?;
        let png = cursor.into_inner();
        Ok(CapturedScreen { png, width, height })
    }
}

// ---------------------------------------------------------------- 键鼠（enigo）

/// enigo 注入后端。
#[derive(Debug)]
pub struct EnigoInputBackend {
    _private: (),
}

impl Default for EnigoInputBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl EnigoInputBackend {
    pub fn new() -> Self {
        Self { _private: () }
    }

    fn with_enigo<T>(
        &self,
        f: impl FnOnce(&mut enigo::Enigo) -> Result<T, enigo::InputError>,
    ) -> Result<T, GuiError> {
        let mut enigo = enigo::Enigo::new(&enigo::Settings::default())
            .map_err(|e| GuiError::Input(format!("初始化输入后端失败: {e}")))?;
        f(&mut enigo).map_err(|e| GuiError::Input(e.to_string()))
    }
}

impl InputBackend for EnigoInputBackend {
    fn click(&self, x: i32, y: i32, button: MouseButton) -> Result<(), GuiError> {
        use enigo::{Button, Coordinate, Direction, Mouse};
        self.with_enigo(|enigo| {
            enigo.move_mouse(x, y, Coordinate::Abs)?;
            let button = match button {
                MouseButton::Left => Button::Left,
                MouseButton::Right => Button::Right,
                MouseButton::Middle => Button::Middle,
            };
            enigo.button(button, Direction::Click)
        })
    }

    fn type_text(&self, text: &str) -> Result<(), GuiError> {
        use enigo::Keyboard;
        self.with_enigo(|enigo| enigo.text(text))
    }

    fn key(&self, key: &str) -> Result<(), GuiError> {
        use enigo::{Direction, Keyboard};
        let key = parse_key(key)?;
        self.with_enigo(|enigo| enigo.key(key, Direction::Click))
    }

    fn screen_size(&self) -> Result<(u32, u32), GuiError> {
        let monitors =
            xcap::Monitor::all().map_err(|e| GuiError::Input(format!("枚举显示器失败: {e}")))?;
        let monitor = monitors
            .first()
            .ok_or_else(|| GuiError::Input("没有可用显示器".into()))?;
        Ok((
            monitor
                .width()
                .map_err(|e| GuiError::Input(e.to_string()))?,
            monitor
                .height()
                .map_err(|e| GuiError::Input(e.to_string()))?,
        ))
    }
}

/// 键名 → enigo Key（未知名单字符回退 Unicode）。
fn parse_key(name: &str) -> Result<enigo::Key, GuiError> {
    use enigo::Key;
    let key = match name.trim().to_lowercase().as_str() {
        "enter" | "return" => Key::Return,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "up" => Key::UpArrow,
        "down" => Key::DownArrow,
        "left" => Key::LeftArrow,
        "right" => Key::RightArrow,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Unicode(c),
                _ => return Err(GuiError::Input(format!("不认识的键名: {name}"))),
            }
        }
    };
    Ok(key)
}

// ---------------------------------------------------------------- UI 树（UIA）

/// UIA 控件树读取后端。
#[derive(Debug)]
pub struct UiaReader {
    _private: (),
}

impl Default for UiaReader {
    fn default() -> Self {
        Self::new()
    }
}

impl UiaReader {
    pub fn new() -> Self {
        Self { _private: () }
    }
}

impl UiReader for UiaReader {
    fn read(&self, max_depth: u32) -> Result<Vec<UiNode>, GuiError> {
        let automation = uiautomation::UIAutomation::new()
            .map_err(|e| GuiError::UiRead(format!("初始化 UIA 失败: {e}")))?;
        let root = automation
            .get_root_element()
            .map_err(|e| GuiError::UiRead(format!("取根元素失败: {e}")))?;
        let walker = automation
            .get_control_view_walker()
            .map_err(|e| GuiError::UiRead(format!("取 walker 失败: {e}")))?;

        let mut nodes = Vec::new();
        walk_ui(&walker, &root, 0, max_depth, &mut nodes)?;
        Ok(nodes)
    }
}

/// 深度优先遍历控件树（有深度与数量上限）。
fn walk_ui(
    walker: &uiautomation::UITreeWalker,
    element: &uiautomation::UIElement,
    depth: u32,
    max_depth: u32,
    out: &mut Vec<UiNode>,
) -> Result<(), GuiError> {
    if depth > max_depth || out.len() >= 500 {
        return Ok(());
    }
    let name = element.get_name().unwrap_or_default();
    let control_type = element
        .get_control_type()
        .map(|t| format!("{t:?}"))
        .unwrap_or_default();
    let bounds = element
        .get_bounding_rectangle()
        .ok()
        .map(|r| [r.get_left(), r.get_top(), r.get_width(), r.get_height()]);
    if !name.is_empty() || !control_type.is_empty() {
        out.push(UiNode {
            name,
            control_type,
            bounds,
            depth,
        });
    }
    if depth >= max_depth {
        return Ok(());
    }
    // UIA 语义：没有子节点/下一个兄弟时返回 Err——那是遍历终点，不是错误
    let mut child = walker.get_first_child(element).ok();
    while let Some(current) = child {
        walk_ui(walker, &current, depth + 1, max_depth, out)?;
        child = walker.get_next_sibling(&current).ok();
    }
    Ok(())
}
