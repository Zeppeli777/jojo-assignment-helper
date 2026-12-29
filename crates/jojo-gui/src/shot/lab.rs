//! 纯绘制的虚拟信号分析仪（纯 Rust RGBA 缓冲渲染，零平台截图/键鼠依赖）。
//! 保持 1120×630 几何布局、精确配色、点击坐标与教学工件产出完全一致。

use std::io::Cursor;
use std::path::Path;

use image::RgbaImage;
use jojo_app::{ArtifactStore, annotate_png, demo_annotations};

pub const W: f32 = 1120.0;
pub const H: f32 = 630.0;

const INK: [u8; 4] = [225, 239, 254, 255];
const MUTED: [u8; 4] = [146, 176, 203, 255];
const ACCENT: [u8; 4] = [72, 193, 255, 255];
const WAVE: [u8; 4] = [249, 193, 71, 255];
const GRID: [u8; 4] = [40, 61, 83, 255];
const DARK: [u8; 4] = [13, 26, 43, 255];
const SURFACE: [u8; 4] = [23, 42, 64, 255];

/// 在内存中直接渲染 1120×630 的虚拟信号分析仪画面。
pub fn render() -> RgbaImage {
    let width = W as u32;
    let height = H as u32;
    let mut img = RgbaImage::from_pixel(width, height, image::Rgba(DARK));

    // 顶栏
    fill_round_rect(&mut img, 0.0, 0.0, W, 68.0, 6.0, SURFACE);
    draw_text(&mut img, 28.0, 34.0, "Signal Lab  /  Oscilloscope", 3, INK);
    draw_text(&mut img, 916.0, 34.0, "RUN  *  CH 1", 2, ACCENT);

    // 波形标题与图例
    draw_text(&mut img, 38.0, 113.0, "Time-Domain Waveform", 3, INK);
    draw_line(&mut img, 470.0, 113.0, 500.0, 113.0, 3.0, WAVE);
    draw_text(&mut img, 510.0, 113.0, "Analog 1 kHz", 2, WAVE);
    fill_circle(&mut img, 675.0, 113.0, 6.0, ACCENT);
    draw_text(&mut img, 689.0, 113.0, "Samples", 2, ACCENT);

    // 网格与刻度
    for i in 0..=10 {
        let x = 68.0 + i as f32 * 70.0;
        draw_line(&mut img, x, 158.0, x, 518.0, 1.0, GRID);
        if i % 2 == 0 {
            let label = format!("{:.1}", i as f32 / 2.0);
            draw_text(&mut img, x - 14.0, 547.0, &label, 2, MUTED);
        }
    }
    for i in 0..=8 {
        let y = 158.0 + i as f32 * 45.0;
        let color = if i == 4 { MUTED } else { GRID };
        draw_line(&mut img, 68.0, y, 768.0, y, 1.0, color);
    }
    for (value, y) in [("1 V", 203.0), ("0 V", 338.0), ("-1 V", 473.0)] {
        draw_text(&mut img, 12.0, y, value, 2, MUTED);
    }

    // 连续正弦波
    let sample = |t: f32| -> (f32, f32) {
        (
            68.0 + 140.0 * t,
            338.0 - 135.0 * (t * std::f32::consts::TAU).sin(),
        )
    };
    let steps = 960;
    let mut prev = sample(0.0);
    for i in 1..=steps {
        let cur = sample(5.0 * i as f32 / steps as f32);
        draw_line(&mut img, prev.0, prev.1, cur.0, cur.1, 3.0, WAVE);
        prev = cur;
    }

    // 8 个 1.5 kHz 采样点及垂线
    for i in 0..8 {
        let (px, py) = sample(i as f32 / 1.5);
        draw_line(&mut img, px, py, px, 338.0, 2.0, ACCENT);
        fill_circle(&mut img, px, py, 7.0, ACCENT);
    }

    // 底部轴标签
    draw_text(&mut img, 68.0, 595.0, "Time / ms", 2, MUTED);
    draw_text(&mut img, 537.0, 595.0, "Scale  0.5 ms / div", 2, MUTED);

    // 右侧控制面板
    fill_round_rect(&mut img, 814.0, 94.0, 280.0, 504.0, 6.0, SURFACE);
    for (y, label, value) in [
        (130.0, "INPUT CHANNEL", "CH 1"),
        (247.0, "SIGNAL FREQ", "1.00 kHz"),
        (364.0, "SAMPLE RATE", "1.50 kHz"),
    ] {
        draw_text(&mut img, 839.0, y, label, 2, MUTED);
        fill_round_rect(&mut img, 838.0, y + 23.0, 230.0, 56.0, 6.0, DARK);
        draw_text(&mut img, 858.0, y + 51.0, value, 3, INK);
        fill_down_triangle(&mut img, 1034.0, y + 51.0, 7.0, MUTED);
    }

    // 频谱主按钮（点击目标 953, 528）
    fill_round_rect(&mut img, 838.0, 496.0, 230.0, 66.0, 6.0, ACCENT);
    draw_text(&mut img, 881.0, 529.0, "SPECTRUM", 3, DARK);

    img
}

/// 生成 4 步教学标注截图、操作轨迹图与进度记录工件。
pub fn save(image: &RgbaImage, workspace: &Path) -> anyhow::Result<()> {
    let scale = (image.width() as f32 / W).min(image.height() as f32 / H);
    let crop_w = ((W * scale).round() as u32).clamp(1, image.width());
    let crop_h = ((H * scale).round() as u32).clamp(1, image.height());
    let crop = image::imageops::crop_imm(image, 0, 0, crop_w, crop_h).to_image();
    let mut png = Cursor::new(Vec::new());
    crop.write_to(&mut png, image::ImageFormat::Png)?;

    let mut store = ArtifactStore::open(workspace, super::demo::ID)?;
    let mut record = String::from("# 教学记录\n\n");
    let mut trail = vec![];
    for (idx, (x, y, name, note)) in [
        (1034., 181., "建立采样通道", "选中 CH 1，检查输入端。"),
        (1034., 298., "配置正弦波", "将输入信号设为 1 kHz。"),
        (
            1034.,
            415.,
            "调整采样率",
            "红圈标出采样率选择器。蓝点表示离散样本。",
        ),
        (953., 528., "读取频谱主峰", "打开频谱窗口，找到 500 Hz 峰。"),
    ]
    .into_iter()
    .enumerate()
    {
        let n = idx + 1;
        let point = ((x * scale) as i32, (y * scale) as i32);
        let annotated = annotate_png(png.get_ref(), &demo_annotations(&[], Some(point), n as u32))?;
        let path = store.save_screenshot(&annotated)?;
        trail.push(point);
        let trajectory = annotate_png(png.get_ref(), &demo_annotations(&trail, None, n as u32))?;
        let filename = format!("{n:02}-trajectory.png");
        std::fs::write(store.screenshots_dir().join(&filename), trajectory)?;
        record.push_str(&format!(
            "## {n}. {name}\n\n- 演示：{note}\n  - 截图：{}\n  - 操作轨迹图：{filename}\n\n",
            path.file_name().unwrap().to_string_lossy()
        ));
    }
    store.upsert_artifact("teaching-record", "md", &record)?;
    store.upsert_artifact("teach-progress", "json", r#"{"completed":[0,1]}"#)?;
    Ok(())
}

fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, color: [u8; 4], alpha: f32) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let a = (alpha.clamp(0.0, 1.0) * (color[3] as f32 / 255.0)).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let dst = img.get_pixel_mut(x as u32, y as u32);
    for c in 0..3 {
        let out = dst[c] as f32 * (1.0 - a) + color[c] as f32 * a;
        dst[c] = out.round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = 255;
}

fn fill_round_rect(img: &mut RgbaImage, x: f32, y: f32, w: f32, h: f32, r: f32, color: [u8; 4]) {
    let x0 = x.floor().max(0.0) as i32;
    let y0 = y.floor().max(0.0) as i32;
    let x1 = (x + w).ceil().min(img.width() as f32) as i32;
    let y1 = (y + h).ceil().min(img.height() as f32) as i32;
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let hx = (w * 0.5 - r).max(0.0);
    let hy = (h * 0.5 - r).max(0.0);
    for py in y0..y1 {
        for px in x0..x1 {
            let dx = (px as f32 + 0.5 - cx).abs() - hx;
            let dy = (py as f32 + 0.5 - cy).abs() - hy;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            let coverage = (0.5 - dist).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend_pixel(img, px, py, color, coverage);
            }
        }
    }
}

fn fill_circle(img: &mut RgbaImage, cx: f32, cy: f32, r: f32, color: [u8; 4]) {
    let x0 = (cx - r - 1.5).floor() as i32;
    let y0 = (cy - r - 1.5).floor() as i32;
    let x1 = (cx + r + 1.5).ceil() as i32;
    let y1 = (cy + r + 1.5).ceil() as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            let dist = (px as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy) - r;
            let coverage = (0.5 - dist).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend_pixel(img, px, py, color, coverage);
            }
        }
    }
}

fn fill_down_triangle(img: &mut RgbaImage, cx: f32, cy: f32, half_w: f32, color: [u8; 4]) {
    let top = cy - half_w * 0.5;
    let h = half_w * 1.1;
    let y0 = top.floor() as i32;
    let y1 = (top + h).ceil() as i32;
    for py in y0..=y1 {
        let t = ((py as f32 + 0.5) - top) / h;
        if !(0.0..=1.0).contains(&t) {
            continue;
        }
        let span = half_w * (1.0 - t);
        let x0 = (cx - span).floor() as i32;
        let x1 = (cx + span).ceil() as i32;
        for px in x0..=x1 {
            let d = (px as f32 + 0.5 - cx).abs() - span;
            let coverage = (0.5 - d).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend_pixel(img, px, py, color, coverage);
            }
        }
    }
}

fn draw_line(
    img: &mut RgbaImage,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    thickness: f32,
    color: [u8; 4],
) {
    let half = (thickness * 0.5).max(0.5);
    let pad = half + 1.5;
    let min_x = x0.min(x1) - pad;
    let max_x = x0.max(x1) + pad;
    let min_y = y0.min(y1) - pad;
    let max_y = y0.max(y1) + pad;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;

    for py in min_y.floor() as i32..=max_y.ceil() as i32 {
        for px in min_x.floor() as i32..=max_x.ceil() as i32 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let dist = if len_sq <= f32::EPSILON {
                (fx - x0).hypot(fy - y0)
            } else {
                let t = (((fx - x0) * dx + (fy - y0) * dy) / len_sq).clamp(0.0, 1.0);
                (fx - (x0 + t * dx)).hypot(fy - (y0 + t * dy))
            };
            let coverage = (half + 0.5 - dist).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend_pixel(img, px, py, color, coverage);
            }
        }
    }
}

/// 垂直居中的 5×7 点阵文字渲染。
fn draw_text(img: &mut RgbaImage, x: f32, center_y: f32, text: &str, scale: i32, color: [u8; 4]) {
    let scale = scale.max(1);
    let top_y = (center_y - 3.5 * scale as f32).round() as i32;
    let mut cursor_x = x.round() as i32;
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend_pixel(
                                img,
                                cursor_x + rx * scale + sx,
                                top_y + ry as i32 * scale + sy,
                                color,
                                1.0,
                            );
                        }
                    }
                }
            }
        }
        cursor_x += 6 * scale;
    }
}

/// 简洁清晰的 5×7 ASCII 点阵字模（每行低 5 位表示 5 个像素）。
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100,
        ],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        '-' | '−' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '*' | '·' => [
            0b00000, 0b00000, 0b01110, 0b01110, 0b01110, 0b00000, 0b00000,
        ],
        _ => [0; 7],
    }
}
