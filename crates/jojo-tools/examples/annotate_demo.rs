//! 生成一张标注样图，用于人工验收视觉效果。
//!
//! ```bash
//! cargo run -p jojo-tools --example annotate_demo -- /tmp/annotated.png
//! ```

use std::io::Cursor;

use image::{ImageFormat, Rgba, RgbaImage};
use jojo_tools::{Annotation, CYAN, Color, RED, YELLOW, annotate_png, demo_annotations};

/// 画一个假的「实验软件」界面当背景（比纯色更能看出对比度）。
fn fake_ui(width: u32, height: u32) -> Vec<u8> {
    let base = width.max(1) / 800;
    let s = |v: u32| v * base;
    let mut img = RgbaImage::from_pixel(width, height, Rgba([245, 246, 248, 255]));
    let mut put = |x: u32, y: u32, c: [u8; 3]| {
        if x < width && y < height {
            img.put_pixel(x, y, Rgba([c[0], c[1], c[2], 255]));
        }
    };
    // 标题栏
    for y in 0..s(40) {
        for x in 0..width {
            put(x, y, [52, 78, 120]);
        }
    }
    // 左侧面板
    for y in s(40)..height {
        for x in 0..s(160) {
            put(x, y, [228, 232, 238]);
        }
    }
    // 主区网格线
    for y in (s(80)..height).step_by(s(40).max(1) as usize) {
        for x in s(160)..width {
            put(x, y, [214, 219, 226]);
        }
    }
    // 按钮「运行」（红圈目标）
    for y in s(300)..s(340) {
        for x in s(420)..s(540) {
            put(x, y, [66, 140, 96]);
        }
    }
    // 输入框
    for y in s(120)..s(160) {
        for x in s(200)..s(480) {
            put(x, y, [255, 255, 255]);
        }
    }
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut cursor, ImageFormat::Png)
        .unwrap();
    cursor.into_inner()
}

fn main() {
    let out_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "annotated-demo.png".into());
    let width: u32 = std::env::args()
        .nth(2)
        .and_then(|v| v.parse().ok())
        .unwrap_or(800);
    let height = width * 9 / 16;
    let png = fake_ui(width, height);
    // 坐标按尺寸等比换算（假界面按 800x450 设计）
    let k = width as i32 / 800;
    let sx = |v: i32| v * k;

    // 场景一：单步演示（红圈 + 光标 + 序号）
    let single = annotate_png(
        &png,
        &[
            Annotation::Circle {
                x: sx(480),
                y: sx(320),
                radius: sx(42) as u32,
            },
            Annotation::Cursor {
                x: sx(480),
                y: sx(320),
            },
            Annotation::Marker {
                x: sx(480),
                y: sx(320),
                index: 3,
            },
            Annotation::Arrow {
                from: (sx(620), sx(250)),
                to: (sx(540), sx(300)),
            },
        ],
    )
    .unwrap();
    std::fs::write(&out_path, &single).unwrap();
    println!("已生成 {}（单步标注）", out_path);

    // 场景二：多步轨迹（历史落点 + 轨迹线 + 当前目标）
    let trail = annotate_png(
        &png,
        &demo_annotations(
            &[
                (sx(240), sx(140)),
                (sx(300), sx(140)),
                (sx(420), sx(320)),
                (sx(470), sx(320)),
            ],
            Some((sx(480), sx(320))),
            5,
        ),
    )
    .unwrap();
    let trail_path = format!("{out_path}.trail.png");
    std::fs::write(&trail_path, &trail).unwrap();
    println!("已生成 {trail_path}（轨迹标注）");

    // 顺带验证颜色常量可用（编译期检查）
    let _: Color = RED;
    let _ = (CYAN, YELLOW);
}
