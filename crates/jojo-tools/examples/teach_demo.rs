//! 跑一遍「带标注的手把手教学」，产出真实工件供人工验收。
//!
//! ```bash
//! cargo run -p jojo-tools --example teach_demo -- /tmp/teach-demo
//! ```
//!
//! 用假界面 + 脚本化后端（不碰真实桌面）：演示两步操作，
//! 落盘标注版截图与操作轨迹图。

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use image::{ImageFormat, Rgba, RgbaImage};
use jojo_kernel::ArtifactStore;
use jojo_llm::{MockProvider, MockReply};
use jojo_tools::teach::{TeachIO, TeachProgress, TeachSession, TeachStep, parse_steps};
use jojo_tools::{ComputerUseConfig, InputBackend, MouseButton, ScreenCapture};

/// 假界面：带输入框和运行按钮。
fn fake_ui(width: u32, height: u32) -> RgbaImage {
    let mut img = RgbaImage::from_pixel(width, height, Rgba([246, 247, 249, 255]));
    let k = width.max(1) / 800;
    let s = |v: u32| v * k.max(1);
    let mut fill = |x0: u32, y0: u32, x1: u32, y1: u32, c: [u8; 3]| {
        for y in y0..y1.min(height) {
            for x in x0..x1.min(width) {
                img.put_pixel(x, y, Rgba([c[0], c[1], c[2], 255]));
            }
        }
    };
    fill(0, 0, width, s(40), [52, 78, 120]); // 标题栏
    fill(0, s(40), s(160), height, [228, 232, 238]); // 左侧面板
    fill(s(200), s(100), s(560), s(140), [255, 255, 255]); // 输入框
    fill(s(200), s(190), s(320), s(226), [66, 140, 96]); // 按钮 1
    fill(s(360), s(190), s(480), s(226), [190, 120, 60]); // 按钮 2
    img
}

/// 假截图后端：返回带界面的 PNG。
struct FakeScreen(u32, u32);

impl ScreenCapture for FakeScreen {
    fn capture(&self) -> Result<jojo_tools::CapturedScreen, jojo_tools::GuiError> {
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(fake_ui(self.0, self.1))
            .write_to(&mut cursor, ImageFormat::Png)
            .unwrap();
        Ok(jojo_tools::CapturedScreen {
            png: cursor.into_inner(),
            width: self.0,
            height: self.1,
        })
    }
}

/// 只记录不真执行的注入后端。
#[derive(Default)]
struct DryInput {
    actions: std::sync::Mutex<Vec<String>>,
}

impl InputBackend for DryInput {
    fn click(&self, x: i32, y: i32, _b: MouseButton) -> Result<(), jojo_tools::GuiError> {
        self.actions.lock().unwrap().push(format!("click({x},{y})"));
        Ok(())
    }
    fn type_text(&self, t: &str) -> Result<(), jojo_tools::GuiError> {
        self.actions.lock().unwrap().push(format!("type({t})"));
        Ok(())
    }
    fn key(&self, k: &str) -> Result<(), jojo_tools::GuiError> {
        self.actions.lock().unwrap().push(format!("key({k})"));
        Ok(())
    }
    fn screen_size(&self) -> Result<(u32, u32), jojo_tools::GuiError> {
        Ok((800, 450))
    }
}

/// 自动确认跟做的教学 I/O。
struct VerboseIO;

#[async_trait]
impl TeachIO for VerboseIO {
    async fn announce(&self, idx: usize, total: usize, step: &TeachStep) {
        println!("▶ 第 {}/{} 步：{}", idx + 1, total, step.title);
    }
    async fn demo_note(&self, text: &str) {
        println!("  🤖 {text}");
    }
    async fn screenshot_saved(&self, path: &std::path::Path) {
        println!("  📸 {}", path.display());
    }
    async fn confirm_followed(&self, _step: &TeachStep) -> bool {
        true
    }
    async fn notice(&self, text: &str) {
        println!("  {text}");
    }
}

#[tokio::main]
async fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "teach-demo".into());
    let _ = std::fs::remove_dir_all(&out_dir);
    std::fs::create_dir_all(&out_dir).unwrap();

    // 演示脚本：第一步点「新建」再输入文件名；第二步点「运行」
    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Text(r#"{"action":"click","x":260,"y":208}"#.into()),
            MockReply::Text(r#"{"action":"type","text":"experiment-01"}"#.into()),
            MockReply::Text(r#"{"action":"done","summary":"新建了文件并命名"}"#.into()),
            MockReply::Text(r#"{"action":"click","x":420,"y":208}"#.into()),
            MockReply::Text(r#"{"action":"done","summary":"点击运行，实验开始"}"#.into()),
        ],
    ));

    let session = TeachSession::new(
        provider,
        ComputerUseConfig::new("mock-model").step_delay(Duration::ZERO),
        Arc::new(FakeScreen(800, 450)),
        Arc::new(DryInput::default()),
        Arc::new(VerboseIO),
    );

    let mut store =
        ArtifactStore::init(std::path::Path::new(&out_dir), "demo", "实验演示", "x").unwrap();
    let steps =
        parse_steps("1. 新建实验文件：点击「新建」并输入文件名\n2. 运行实验：点击「运行」按钮");
    let mut progress = TeachProgress::default();
    session
        .run(&mut store, &steps, &mut progress)
        .await
        .unwrap();

    println!("\n工件目录：{}", store.root().display());
    println!("截图清单：");
    for path in store.list_screenshots() {
        println!("  {}", path.display());
    }
    for (i, s) in steps.iter().enumerate() {
        println!("步骤 {}：{}", i + 1, s.title);
    }
}
