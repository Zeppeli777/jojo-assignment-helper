//! computer-use 后端抽象（PLAN.md M4-1）。
//!
//! 设计要点：
//! - **后端全部走 trait**：Windows 真实实现（xcap 截图 / enigo 键鼠 / UIA 读控件），
//!   测试用录制回放替身（`testing` 模块）——**测试绝不碰真实桌面**；
//! - 工具权限统一 `Permission::Gui`（与 ReadOnly/Write/Exec 并列的第四级），
//!   默认进审批网关；
//! - 动作协议（[`parse_action`]）供视觉回路消费：LLM 每回合回一个 JSON 动作。

use std::sync::Arc;

use serde::{Deserialize, Serialize};

mod backends_stub;
#[cfg(windows)]
mod backends_windows;
pub mod session;
pub mod testing;
mod tools;

pub use tools::{
    KeyPressTool, MouseClickTool, ScreenshotTool, TypeTextTool, UiReadTool, gui_tools,
};

/// GUI 错误。
#[derive(Debug, thiserror::Error)]
pub enum GuiError {
    #[error("平台不支持：{0}（GUI 工具仅 Windows）")]
    Unsupported(String),

    #[error("截图失败: {0}")]
    Capture(String),

    #[error("输入注入失败: {0}")]
    Input(String),

    #[error("读取 UI 树失败: {0}")]
    UiRead(String),

    #[error("动作 JSON 解析失败: {0}")]
    ActionParse(String),
}

/// 一次截图。
#[derive(Debug, Clone)]
pub struct CapturedScreen {
    /// PNG 字节。
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 截图后端。
pub trait ScreenCapture: Send + Sync {
    /// 捕获主屏。
    fn capture(&self) -> Result<CapturedScreen, GuiError>;
}

/// 鼠标键。
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// 键鼠注入后端（真实实现会动用户的鼠标键盘——测试必须用替身）。
pub trait InputBackend: Send + Sync {
    fn click(&self, x: i32, y: i32, button: MouseButton) -> Result<(), GuiError>;
    fn type_text(&self, text: &str) -> Result<(), GuiError>;
    fn key(&self, key: &str) -> Result<(), GuiError>;
    /// 屏幕尺寸（提示词里告诉 LLM 坐标系范围）。
    fn screen_size(&self) -> Result<(u32, u32), GuiError>;
}

/// UI 树节点（UIA 读取结果的扁平化）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiNode {
    pub name: String,
    pub control_type: String,
    /// [x, y, w, h]；读不到为 None。
    pub bounds: Option<[i32; 4]>,
    pub depth: u32,
}

/// UI 读取后端（Windows UIA）。
pub trait UiReader: Send + Sync {
    fn read(&self, max_depth: u32) -> Result<Vec<UiNode>, GuiError>;
}

// ---------------------------------------------------------------- 动作协议

/// 视觉回路的动作（LLM 每回合输出一个 JSON）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum GuiAction {
    /// 点击屏幕坐标。
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        button: MouseButton,
    },
    /// 输入文本（聚焦处键入）。
    Type { text: String },
    /// 按键（enter/tab/esc/f4…）。
    Key { key: String },
    /// 等待（等界面响应）。
    Wait { ms: u64 },
    /// 任务完成。
    Done { summary: String },
}

impl GuiAction {
    /// 人类可读的一行摘要（日志/教学记录用）。
    pub fn summary(&self) -> String {
        match self {
            Self::Click { x, y, button } => {
                format!(
                    "点击 ({x}, {y}){}",
                    match button {
                        MouseButton::Left => "",
                        MouseButton::Right => "（右键）",
                        MouseButton::Middle => "（中键）",
                    }
                )
            }
            Self::Type { text } => {
                let preview: String = text.chars().take(40).collect();
                format!("输入「{preview}」")
            }
            Self::Key { key } => format!("按键 {key}"),
            Self::Wait { ms } => format!("等待 {ms}ms"),
            Self::Done { summary } => format!("完成：{summary}"),
        }
    }
}

/// 从 LLM 回复解析动作。
///
/// 宽容处理：剥 ```json 围栏、截取首个 `{` 到末个 `}` 之间的内容。
pub fn parse_action(text: &str) -> Result<GuiAction, GuiError> {
    let cleaned = text.trim();
    let json_src = if let Some(start) = cleaned.find('{') {
        let end = cleaned.rfind('}').unwrap_or(cleaned.len() - 1);
        &cleaned[start..=end.min(cleaned.len() - 1)]
    } else {
        return Err(GuiError::ActionParse(format!(
            "回复里没有 JSON 对象: {cleaned}"
        )));
    };
    serde_json::from_str(json_src)
        .map_err(|e| GuiError::ActionParse(format!("动作 JSON 无效: {e}; src={json_src}")))
}

/// 默认后端工厂：Windows 真实实现，其他平台返回错误桩。
pub fn default_screen_capture() -> Arc<dyn ScreenCapture> {
    #[cfg(windows)]
    {
        Arc::new(backends_windows::XcapScreenCapture::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(backends_stub::StubScreenCapture)
    }
}

/// 默认注入后端工厂。
pub fn default_input_backend() -> Arc<dyn InputBackend> {
    #[cfg(windows)]
    {
        Arc::new(backends_windows::EnigoInputBackend::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(backends_stub::StubInputBackend)
    }
}

/// 默认 UI 读取后端工厂。
pub fn default_ui_reader() -> Arc<dyn UiReader> {
    #[cfg(windows)]
    {
        Arc::new(backends_windows::UiaReader::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(backends_stub::StubUiReader)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_json_action() {
        let a = parse_action(r#"{"action":"click","x":10,"y":20}"#).unwrap();
        assert_eq!(
            a,
            GuiAction::Click {
                x: 10,
                y: 20,
                button: MouseButton::Left
            }
        );
    }

    #[test]
    fn parses_fenced_and_prose_wrapped_json() {
        let text = "我决定点击登录按钮：\n```json\n{\"action\":\"click\",\"x\":1,\"y\":2,\"button\":\"right\"}\n```\n以上。";
        let a = parse_action(text).unwrap();
        assert_eq!(
            a,
            GuiAction::Click {
                x: 1,
                y: 2,
                button: MouseButton::Right
            }
        );
    }

    #[test]
    fn parses_type_key_wait_done() {
        assert_eq!(
            parse_action(r#"{"action":"type","text":"hello"}"#).unwrap(),
            GuiAction::Type {
                text: "hello".into()
            }
        );
        assert_eq!(
            parse_action(r#"{"action":"key","key":"enter"}"#).unwrap(),
            GuiAction::Key {
                key: "enter".into()
            }
        );
        assert_eq!(
            parse_action(r#"{"action":"wait","ms":500}"#).unwrap(),
            GuiAction::Wait { ms: 500 }
        );
        assert_eq!(
            parse_action(r#"{"action":"done","summary":"装完了"}"#).unwrap(),
            GuiAction::Done {
                summary: "装完了".into()
            }
        );
    }

    #[test]
    fn rejects_non_json() {
        assert!(parse_action("我要点击按钮").is_err());
        assert!(parse_action(r#"{"action":"click","x":"notint"}"#).is_err());
        assert!(parse_action(r#"{"action":"teleport"}"#).is_err());
    }

    #[test]
    fn action_summaries() {
        assert!(
            GuiAction::Click {
                x: 1,
                y: 2,
                button: MouseButton::Left
            }
            .summary()
            .contains("(1, 2)")
        );
        assert!(
            GuiAction::Type { text: "abc".into() }
                .summary()
                .contains("abc")
        );
        assert!(
            GuiAction::Done {
                summary: "好".into()
            }
            .summary()
            .contains("好")
        );
    }
}
