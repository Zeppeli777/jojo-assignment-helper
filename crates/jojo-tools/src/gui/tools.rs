//! GUI 工具（PLAN.md M4-1）：screenshot / mouse_click / type_text / key_press / ui_read。
//!
//! 全部 `Permission::Gui`（第四权限级，默认进审批网关）。
//! 后端由构造参数注入——真实桌面后端（Windows）或录制回放替身（测试）。

use std::sync::Arc;

use async_trait::async_trait;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use serde::Deserialize;

use super::{GuiError, InputBackend, MouseButton, ScreenCapture, UiReader};

/// 构造 GUI 工具集（后端注入）。
pub fn gui_tools(
    capture: Arc<dyn ScreenCapture>,
    input: Arc<dyn InputBackend>,
    reader: Arc<dyn UiReader>,
    screenshot_dir: Option<std::path::PathBuf>,
) -> jojo_kernel::ToolRegistry {
    let mut r = jojo_kernel::ToolRegistry::new();
    r.add(ScreenshotTool::new(capture, screenshot_dir))
        .add(MouseClickTool::new(input.clone()))
        .add(TypeTextTool::new(input.clone()))
        .add(KeyPressTool::new(input))
        .add(UiReadTool::new(reader));
    r
}

// ---------------------------------------------------------------- screenshot

/// 截图工具：保存 PNG 到配置目录并回报尺寸。
pub struct ScreenshotTool {
    capture: Arc<dyn ScreenCapture>,
    save_dir: Option<std::path::PathBuf>,
}

impl ScreenshotTool {
    pub fn new(capture: Arc<dyn ScreenCapture>, save_dir: Option<std::path::PathBuf>) -> Self {
        Self { capture, save_dir }
    }
}

impl std::fmt::Debug for ScreenshotTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenshotTool")
            .field("save_dir", &self.save_dir)
            .finish()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ScreenshotArgs {
    /// 截图文件名（不含目录；缺省 step-<时间戳>.png）
    #[serde(default)]
    pub name: Option<String>,
}

#[async_trait]
impl Tool for ScreenshotTool {
    fn name(&self) -> &str {
        "screenshot"
    }

    fn description(&self) -> &str {
        "截取当前屏幕（PNG）；配置了保存目录时同时落盘并返回文件路径"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<ScreenshotArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::Gui
    }

    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: ScreenshotArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("screenshot 参数错误: {e}")))?;
        let shot = self.capture.capture().map_err(gui_to_tool_error)?;
        let mut msg = format!(
            "已截图 {}x{}（PNG {} 字节）",
            shot.width,
            shot.height,
            shot.png.len()
        );
        if let Some(dir) = &self.save_dir {
            let name = args.name.unwrap_or_else(|| {
                format!(
                    "step-{}.png",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                )
            });
            let path = dir.join(&name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| ToolError::Execution(format!("创建截图目录失败: {e}")))?;
            }
            std::fs::write(&path, &shot.png)
                .map_err(|e| ToolError::Execution(format!("保存截图失败: {e}")))?;
            msg.push_str(&format!("；文件：{}", path.display()));
        }
        Ok(ToolOutput::text(msg))
    }
}

// ---------------------------------------------------------------- 注入三件套

/// 鼠标点击。
pub struct MouseClickTool {
    input: Arc<dyn InputBackend>,
}

impl MouseClickTool {
    pub fn new(input: Arc<dyn InputBackend>) -> Self {
        Self { input }
    }
}

impl std::fmt::Debug for MouseClickTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MouseClickTool").finish()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MouseClickArgs {
    /// 屏幕 X 坐标（像素）。
    pub x: i32,
    /// 屏幕 Y 坐标（像素）。
    pub y: i32,
    /// 按键：left（默认）/ right / middle。
    #[serde(default)]
    pub button: Option<MouseButton>,
}

#[async_trait]
impl Tool for MouseClickTool {
    fn name(&self) -> &str {
        "mouse_click"
    }

    fn description(&self) -> &str {
        "在屏幕坐标 (x, y) 点击鼠标"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<MouseClickArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::Gui
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        Some(format!(
            "mouse_click({}, {})",
            args.get("x").and_then(|v| v.as_i64()).unwrap_or(-1),
            args.get("y").and_then(|v| v.as_i64()).unwrap_or(-1)
        ))
    }

    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: MouseClickArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("mouse_click 参数错误: {e}")))?;
        let button = args.button.unwrap_or(MouseButton::Left);
        self.input
            .click(args.x, args.y, button)
            .map_err(gui_to_tool_error)?;
        Ok(ToolOutput::text(format!(
            "已点击 ({}, {}) {:?}",
            args.x, args.y, button
        )))
    }
}

/// 文本输入。
pub struct TypeTextTool {
    input: Arc<dyn InputBackend>,
}

impl TypeTextTool {
    pub fn new(input: Arc<dyn InputBackend>) -> Self {
        Self { input }
    }
}

impl std::fmt::Debug for TypeTextTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypeTextTool").finish()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TypeTextArgs {
    /// 要键入的文本（逐字符输入到当前焦点）。
    pub text: String,
}

#[async_trait]
impl Tool for TypeTextTool {
    fn name(&self) -> &str {
        "type_text"
    }

    fn description(&self) -> &str {
        "在当前焦点处输入文本"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<TypeTextArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::Gui
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("text").and_then(|v| v.as_str()).map(String::from)
    }

    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: TypeTextArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("type_text 参数错误: {e}")))?;
        self.input
            .type_text(&args.text)
            .map_err(gui_to_tool_error)?;
        Ok(ToolOutput::text(format!(
            "已输入 {} 字符",
            args.text.chars().count()
        )))
    }
}

/// 按键。
pub struct KeyPressTool {
    input: Arc<dyn InputBackend>,
}

impl KeyPressTool {
    pub fn new(input: Arc<dyn InputBackend>) -> Self {
        Self { input }
    }
}

impl std::fmt::Debug for KeyPressTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyPressTool").finish()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct KeyPressArgs {
    /// 键名：enter / tab / esc / f4 / backspace …
    pub key: String,
}

#[async_trait]
impl Tool for KeyPressTool {
    fn name(&self) -> &str {
        "key_press"
    }

    fn description(&self) -> &str {
        "按一个键（enter/tab/esc/f4…）"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<KeyPressArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::Gui
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("key")
            .and_then(|v| v.as_str())
            .map(|k| format!("key:{k}"))
    }

    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: KeyPressArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("key_press 参数错误: {e}")))?;
        self.input.key(&args.key).map_err(gui_to_tool_error)?;
        Ok(ToolOutput::text(format!("已按 {}", args.key)))
    }
}

// ---------------------------------------------------------------- ui_read

/// 读取 UI 控件树（Windows UIA）。
pub struct UiReadTool {
    reader: Arc<dyn UiReader>,
}

impl UiReadTool {
    pub fn new(reader: Arc<dyn UiReader>) -> Self {
        Self { reader }
    }
}

impl std::fmt::Debug for UiReadTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiReadTool").finish()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UiReadArgs {
    /// 最大深度（默认 6）。
    #[serde(default)]
    pub max_depth: Option<u32>,
}

#[async_trait]
impl Tool for UiReadTool {
    fn name(&self) -> &str {
        "ui_read"
    }

    fn description(&self) -> &str {
        "读取当前窗口的控件树（名称/类型/位置），用于定位界面元素"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<UiReadArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::Gui
    }

    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: UiReadArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("ui_read 参数错误: {e}")))?;
        let depth = args.max_depth.unwrap_or(6).clamp(1, 20);
        let nodes = self.reader.read(depth).map_err(gui_to_tool_error)?;
        if nodes.is_empty() {
            return Ok(ToolOutput::text("（没有读到控件）"));
        }
        let mut out = String::new();
        for n in &nodes {
            let indent = "  ".repeat(n.depth as usize);
            let bounds = n
                .bounds
                .map(|b| format!(" [{},{},{}x{}]", b[0], b[1], b[2], b[3]))
                .unwrap_or_default();
            out.push_str(&format!(
                "{indent}{} ({}){}\n",
                n.name, n.control_type, bounds
            ));
        }
        Ok(ToolOutput::text(out))
    }
}

/// GuiError → ToolError。
fn gui_to_tool_error(e: GuiError) -> ToolError {
    ToolError::Execution(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::testing::{RecordingInputBackend, ScriptedScreenCapture, StubUiReader};
    use serde_json::json;

    fn ctx() -> Ctx {
        Ctx::new(std::env::temp_dir())
    }

    fn registry() -> jojo_kernel::ToolRegistry {
        gui_tools(
            Arc::new(ScriptedScreenCapture::new(64, 48)),
            Arc::new(RecordingInputBackend::new()),
            Arc::new(StubUiReader),
            None,
        )
    }

    #[tokio::test]
    async fn screenshot_returns_dimensions() {
        let out = registry()
            .get("screenshot")
            .unwrap()
            .run(&ctx(), json!({}))
            .await
            .unwrap();
        assert!(out.content.contains("64x48"));
    }

    #[tokio::test]
    async fn screenshot_saves_file_when_dir_configured() {
        let dir = tempfile::tempdir().unwrap();
        let r = gui_tools(
            Arc::new(ScriptedScreenCapture::new(8, 8)),
            Arc::new(RecordingInputBackend::new()),
            Arc::new(StubUiReader),
            Some(dir.path().to_path_buf()),
        );
        let out = r
            .get("screenshot")
            .unwrap()
            .run(&ctx(), json!({"name": "s1.png"}))
            .await
            .unwrap();
        assert!(out.content.contains("s1.png"));
        assert!(dir.path().join("s1.png").exists());
    }

    #[tokio::test]
    async fn injection_tools_record_actions() {
        let backend = Arc::new(RecordingInputBackend::new());
        let r = gui_tools(
            Arc::new(ScriptedScreenCapture::new(8, 8)),
            backend.clone(),
            Arc::new(StubUiReader),
            None,
        );
        r.get("mouse_click")
            .unwrap()
            .run(&ctx(), json!({"x": 1, "y": 2}))
            .await
            .unwrap();
        r.get("type_text")
            .unwrap()
            .run(&ctx(), json!({"text": "hi"}))
            .await
            .unwrap();
        r.get("key_press")
            .unwrap()
            .run(&ctx(), json!({"key": "enter"}))
            .await
            .unwrap();
        let log = backend.actions();
        assert_eq!(log, vec!["click(1,2,left)", "type(hi)", "key(enter)"]);
    }

    #[tokio::test]
    async fn all_gui_tools_are_gui_permission() {
        let r = registry();
        assert_eq!(r.len(), 5);
        for name in [
            "screenshot",
            "mouse_click",
            "type_text",
            "key_press",
            "ui_read",
        ] {
            let tool = r.get(name).unwrap();
            assert_eq!(tool.permission(), Permission::Gui, "{name} 应为 Gui 权限");
            assert!(tool.permission().needs_approval(), "{name} 应默认进审批");
        }
    }

    #[tokio::test]
    async fn schemas_are_objects() {
        let r = registry();
        for name in r.names() {
            let s = r.get(name).unwrap().parameters_schema();
            assert_eq!(s["type"], "object", "{name} schema 应为 object");
        }
    }
}
