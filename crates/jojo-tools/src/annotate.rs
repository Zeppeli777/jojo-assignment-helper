//! 截图标注（M4 教学可视化）：红圈 / 虚拟光标 / 轨迹 / 序号 / 箭头。
//!
//! 纯代码绘制，不依赖字体文件或浏览器——全部用 `image` crate 在 RGBA 画布上画：
//! - [`Annotation::Circle`]：红圈标出「要点这里」；
//! - [`Annotation::Cursor`]：虚拟光标（十字准星 + 圆环），让用户看清鼠标在哪；
//! - [`Annotation::Path`]：操作轨迹折线（青色）；
//! - [`Annotation::Marker`]：带步骤序号的小圆（黄色 + 白字 3x5 点阵）；
//! - [`Annotation::Arrow`]：箭头指向目标。
//!
//! 入口 [`annotate_png`]：解码 PNG → 叠加 → 重新编码，跨平台纯函数、可单测。

use std::io::Cursor;

use image::{ImageFormat, Rgba, RgbaImage};

/// RGB 颜色（不带 alpha，绘制时统一不透明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub u8, pub u8, pub u8);

/// 教学红（标目标）。
pub const RED: Color = Color(230, 45, 45);
/// 轨迹青。
pub const CYAN: Color = Color(0, 195, 220);
/// 序号黄。
pub const YELLOW: Color = Color(255, 200, 0);
/// 描边黑（提高对比度）。
pub const INK: Color = Color(20, 20, 20);
/// 序号白字。
pub const WHITE: Color = Color(255, 255, 255);

/// 一条标注。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Annotation {
    /// 红圈：圈出要操作的位置。
    Circle { x: i32, y: i32, radius: u32 },
    /// 虚拟光标（十字准星 + 圆环）。
    Cursor { x: i32, y: i32 },
    /// 操作轨迹（折线，按点序连接）。
    Path { points: Vec<(i32, i32)> },
    /// 带序号的小圆标记（步骤编号）。
    Marker { x: i32, y: i32, index: u32 },
    /// 箭头（从 from 指向 to）。
    Arrow { from: (i32, i32), to: (i32, i32) },
}

impl Annotation {
    /// 该标注涉及的位置（画轨迹/图例时可跳过画布外的部分）。
    pub fn anchor(&self) -> Option<(i32, i32)> {
        match self {
            Self::Circle { x, y, .. } | Self::Cursor { x, y } | Self::Marker { x, y, .. } => {
                Some((*x, *y))
            }
            Self::Arrow { to, .. } => Some(*to),
            Self::Path { points } => points.last().copied(),
        }
    }
}

/// 标注错误。
#[derive(Debug, thiserror::Error)]
pub enum AnnotateError {
    #[error("图片解码失败: {0}")]
    Decode(String),

    #[error("图片编码失败: {0}")]
    Encode(String),
}

/// 在 PNG 上叠加标注，返回新 PNG 字节。
pub fn annotate_png(png: &[u8], annotations: &[Annotation]) -> Result<Vec<u8>, AnnotateError> {
    let decoded = image::load_from_memory_with_format(png, ImageFormat::Png)
        .map_err(|e| AnnotateError::Decode(e.to_string()))?;
    let mut canvas = Canvas::new(decoded.to_rgba8());
    for annotation in annotations {
        canvas.draw(annotation);
    }
    canvas.encode()
}

/// 教学演示用的标注：目标红圈 + 虚拟光标 + 箭头 + 序号。
///
/// `previous` 是之前各步的落点（画成轨迹）；
/// `current` 是本步目标（红圈 + 光标 + 箭头 + 序号）。
pub fn demo_annotations(
    previous: &[(i32, i32)],
    current: Option<(i32, i32)>,
    step_index: u32,
) -> Vec<Annotation> {
    let mut out = Vec::new();
    if previous.len() >= 2 {
        out.push(Annotation::Path {
            points: previous.to_vec(),
        });
    }
    // 历史落点按序号标记
    for (i, (x, y)) in previous.iter().enumerate() {
        out.push(Annotation::Marker {
            x: *x,
            y: *y,
            index: i as u32 + 1,
        });
    }
    if let Some((x, y)) = current {
        out.push(Annotation::Circle { x, y, radius: 26 });
        out.push(Annotation::Cursor { x, y });
        // 与上一个落点几乎重合时不再叠序号，避免标记打架
        let overlaps_previous = previous
            .last()
            .is_some_and(|(px, py)| (px - x).abs() <= 24 && (py - y).abs() <= 24);
        if !overlaps_previous {
            out.push(Annotation::Marker {
                x,
                y,
                index: step_index,
            });
        }
    }
    out
}

// ---------------------------------------------------------------- 画布

struct Canvas {
    image: RgbaImage,
}

impl Canvas {
    fn new(image: RgbaImage) -> Self {
        Self { image }
    }

    /// 自适应缩放：真实屏幕截图（1080p/4K）上标注不能按固定像素画，
    /// 否则红圈和序号小到看不见。以 640px 短边为基准放大，上限 3x。
    fn scale(&self) -> f32 {
        let short = self.image.width().min(self.image.height()) as f32;
        (short / 640.0).clamp(1.0, 3.0)
    }

    fn s(&self, v: i32) -> i32 {
        ((v as f32) * self.scale()).round() as i32
    }

    fn st(&self, v: u32) -> u32 {
        ((v as f32) * self.scale()).round().max(1.0) as u32
    }

    fn width(&self) -> i32 {
        self.image.width() as i32
    }

    fn height(&self) -> i32 {
        self.image.height() as i32
    }

    fn set(&mut self, x: i32, y: i32, color: Color) {
        if x >= 0 && y >= 0 && x < self.width() && y < self.height() {
            self.image
                .put_pixel(x as u32, y as u32, Rgba([color.0, color.1, color.2, 255]));
        }
    }

    fn draw(&mut self, annotation: &Annotation) {
        match annotation {
            Annotation::Circle { x, y, radius } => {
                // 黑色外描边 + 红色圆环，保证任何背景都看得清
                self.ring(*x, *y, self.st(*radius) + self.st(2), INK, self.st(3));
                self.ring(*x, *y, self.st(*radius), RED, self.st(3));
            }
            Annotation::Cursor { x, y } => {
                self.ring(*x, *y, self.st(12), INK, self.st(4));
                self.ring(*x, *y, self.st(12), CYAN, self.st(2));
                self.crosshair(*x, *y, self.s(20), CYAN, self.st(2));
            }
            Annotation::Path { points } => {
                for pair in points.windows(2) {
                    self.line(pair[0], pair[1], INK, self.st(5));
                }
                for pair in points.windows(2) {
                    self.line(pair[0], pair[1], CYAN, self.st(3));
                }
            }
            Annotation::Marker { x, y, index } => {
                let (mx, my) = (x + self.s(22), y - self.s(22));
                self.disc(mx, my, self.st(13), INK);
                self.disc(mx, my, self.st(11), YELLOW);
                self.number(mx, my, *index, self.s(2).max(1), INK);
            }
            Annotation::Arrow { from, to } => {
                self.arrow(*from, *to, RED);
            }
        }
    }

    /// 圆环：按角度步进画点（简单可靠，无需中点算法）。
    fn ring(&mut self, cx: i32, cy: i32, radius: u32, color: Color, thickness: u32) {
        if radius == 0 {
            return;
        }
        let r = radius as f32;
        // 角度步长随半径缩小，保证环闭合
        let steps = ((r * 6.3) as usize).max(24);
        for i in 0..steps {
            let theta = i as f32 / steps as f32 * std::f32::consts::TAU;
            let x = cx + (r * theta.cos()).round() as i32;
            let y = cy + (r * theta.sin()).round() as i32;
            self.thick_point(x, y, thickness, color);
        }
    }

    /// 实心圆。
    fn disc(&mut self, cx: i32, cy: i32, radius: u32, color: Color) {
        let r = radius as i32;
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r {
                    self.set(cx + dx, cy + dy, color);
                }
            }
        }
    }

    /// 十字准星（中间留空，不遮住目标点）。
    fn crosshair(&mut self, cx: i32, cy: i32, size: i32, color: Color, thickness: u32) {
        self.line_sized((cx - size, cy), (cx - 6, cy), color, thickness);
        self.line_sized((cx + 6, cy), (cx + size, cy), color, thickness);
        self.line_sized((cx, cy - size), (cx, cy - 6), color, thickness);
        self.line_sized((cx, cy + 6), (cx, cy + size), color, thickness);
    }

    /// 粗线（先黑后彩，两次调用）。
    fn line(&mut self, from: (i32, i32), to: (i32, i32), color: Color, thickness: u32) {
        self.line_sized(from, to, color, thickness);
    }

    fn line_sized(&mut self, from: (i32, i32), to: (i32, i32), color: Color, thickness: u32) {
        let (x0, y0) = from;
        let (x1, y1) = to;
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        let (mut x, mut y) = (x0, y0);
        loop {
            self.thick_point(x, y, thickness, color);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    /// 以 (x, y) 为中心画 thickness×thickness 的方块（粗线的基础笔触）。
    fn thick_point(&mut self, x: i32, y: i32, thickness: u32, color: Color) {
        let half = (thickness / 2) as i32;
        for dy in -half..=half {
            for dx in -half..=half {
                self.set(x + dx, y + dy, color);
            }
        }
    }

    /// 箭头（主线 + 两条箭头边）。
    ///
    /// 主线在距目标 `head_gap` 处收住，箭头不遮住红圈里的目标点；
    /// 两条边从箭尖向后张开 ~35°（真箭头形状，不是勾）。
    fn arrow(&mut self, from: (i32, i32), to: (i32, i32), color: Color) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let len = ((dx * dx + dy * dy) as f32).sqrt().max(1.0);
        let (ux, uy) = (dx as f32 / len, dy as f32 / len);

        // 箭尖退一点，别压住目标
        let gap = self.s(12) as f32;
        let tip = (to.0 - (ux * gap) as i32, to.1 - (uy * gap) as i32);
        self.line(from, tip, INK, self.st(5));
        self.line(from, tip, color, self.st(3));

        let head = self.s(14) as f32;
        let angle = 0.62_f32; // ~35.5°
        for sign in [-1.0_f32, 1.0] {
            // 从箭尖沿反方向旋转张开
            let (cos, sin) = (
                (std::f32::consts::PI + sign * angle).cos(),
                (std::f32::consts::PI + sign * angle).sin(),
            );
            let bx = ux * cos - uy * sin;
            let by = ux * sin + uy * cos;
            // 旋转后的方向要按「指向箭尖外侧」修正符号：bx,by 已是反向单位向量
            let barb = (tip.0 + (bx * head) as i32, tip.1 + (by * head) as i32);
            self.line(tip, barb, INK, self.st(4));
            self.line(tip, barb, color, self.st(2));
        }
    }

    /// 画数字（3x5 点阵，居中于 (cx, cy)）。
    fn number(&mut self, cx: i32, cy: i32, value: u32, scale: i32, color: Color) {
        let text = value.to_string();
        let glyph_w = 3 * scale;
        let gap = scale;
        let total_w =
            text.chars().count() as i32 * glyph_w + (text.chars().count() as i32 - 1) * gap;
        let total_h = 5 * scale;
        let mut x = cx - total_w / 2;
        let y = cy - total_h / 2;
        for ch in text.chars() {
            if let Some(digit) = ch.to_digit(10) {
                self.digit(x, y, digit, scale, color);
            }
            x += glyph_w + gap;
        }
    }

    /// 3x5 点阵数字。
    fn digit(&mut self, x: i32, y: i32, digit: u32, scale: i32, color: Color) {
        const GLYPHS: [[u8; 5]; 10] = [
            [0b111, 0b101, 0b101, 0b101, 0b111], // 0
            [0b010, 0b110, 0b010, 0b010, 0b111], // 1
            [0b111, 0b001, 0b111, 0b100, 0b111], // 2
            [0b111, 0b001, 0b111, 0b001, 0b111], // 3
            [0b101, 0b101, 0b111, 0b001, 0b001], // 4
            [0b111, 0b100, 0b111, 0b001, 0b111], // 5
            [0b111, 0b100, 0b111, 0b101, 0b111], // 6
            [0b111, 0b001, 0b001, 0b001, 0b001], // 7
            [0b111, 0b101, 0b111, 0b101, 0b111], // 8
            [0b111, 0b101, 0b111, 0b001, 0b111], // 9
        ];
        let glyph = GLYPHS[(digit as usize).min(9)];
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..3 {
                // 最高位在左
                if bits & (1 << (2 - col)) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            self.set(x + col * scale + sx, y + row as i32 * scale + sy, color);
                        }
                    }
                }
            }
        }
    }

    fn encode(&self) -> Result<Vec<u8>, AnnotateError> {
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(self.image.clone())
            .write_to(&mut cursor, ImageFormat::Png)
            .map_err(|e| AnnotateError::Encode(e.to_string()))?;
        Ok(cursor.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成纯色测试图。
    fn blank_png(width: u32, height: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(width, height, Rgba([255, 255, 255, 255]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    fn decode(png: &[u8]) -> RgbaImage {
        image::load_from_memory_with_format(png, ImageFormat::Png)
            .unwrap()
            .to_rgba8()
    }

    fn changed_pixels(before: &RgbaImage, after: &RgbaImage) -> usize {
        before
            .pixels()
            .zip(after.pixels())
            .filter(|(a, b)| a != b)
            .count()
    }

    #[test]
    fn no_annotations_keeps_image_intact() {
        let png = blank_png(32, 32);
        let out = annotate_png(&png, &[]).unwrap();
        let before = decode(&png);
        let after = decode(&out);
        assert_eq!(before.dimensions(), after.dimensions());
        assert_eq!(changed_pixels(&before, &after), 0);
    }

    #[test]
    fn circle_marks_pixels_red() {
        let png = blank_png(80, 80);
        let before = decode(&png);
        let out = annotate_png(
            &png,
            &[Annotation::Circle {
                x: 40,
                y: 40,
                radius: 20,
            }],
        )
        .unwrap();
        let after = decode(&out);
        assert!(changed_pixels(&before, &after) > 50, "红圈应改变若干像素");
        // 圆环上（右侧 radius 处）应是红色系
        let p = after.get_pixel(60, 40);
        assert!(p[0] > 150 && p[1] < 120, "圆环像素应偏红，实际 {p:?}");
        // 圆心保持原色（只画环不填空）
        assert_eq!(after.get_pixel(40, 40), before.get_pixel(40, 40));
    }

    #[test]
    fn cursor_draws_crosshair_not_center() {
        let png = blank_png(80, 80);
        let out = annotate_png(&png, &[Annotation::Cursor { x: 40, y: 40 }]).unwrap();
        let after = decode(&out);
        // 十字臂上有绘制
        assert!(changed_pixels(&decode(&png), &after) > 20);
        // 正中心留空（不遮挡目标）
        assert_eq!(after.get_pixel(40, 40)[0], 255);
    }

    #[test]
    fn path_connects_points() {
        let png = blank_png(80, 80);
        let out = annotate_png(
            &png,
            &[Annotation::Path {
                points: vec![(10, 10), (70, 70)],
            }],
        )
        .unwrap();
        let after = decode(&out);
        // 线段中点应被绘制
        assert_ne!(after.get_pixel(40, 40)[0], 255);
    }

    #[test]
    fn marker_draws_number_glyphs() {
        let png = blank_png(80, 80);
        let before = decode(&png);
        let out = annotate_png(
            &png,
            &[Annotation::Marker {
                x: 40,
                y: 40,
                index: 12,
            }],
        )
        .unwrap();
        let after = decode(&out);
        assert!(changed_pixels(&before, &after) > 100, "标记应画圆+两位数字");
    }

    #[test]
    fn out_of_bounds_is_harmless() {
        let png = blank_png(32, 32);
        let annotations = vec![
            Annotation::Circle {
                x: -50,
                y: -50,
                radius: 10,
            },
            Annotation::Cursor { x: 500, y: 500 },
            Annotation::Marker {
                x: -1,
                y: 9999,
                index: 3,
            },
            Annotation::Arrow {
                from: (-100, -100),
                to: (999, 999),
            },
            Annotation::Path {
                points: vec![(-5, -5), (500, 20)],
            },
        ];
        // 不 panic 即为通过
        assert!(annotate_png(&png, &annotations).is_ok());
    }

    #[test]
    fn non_png_input_errors() {
        let err = annotate_png(b"not a png", &[]).unwrap_err();
        assert!(matches!(err, AnnotateError::Decode(_)));
    }

    #[test]
    fn demo_annotations_build_expected_set() {
        let anns = demo_annotations(&[(10, 10), (30, 30)], Some((90, 90)), 3);
        // 轨迹 + 两个历史标记 + 红圈 + 光标 + 当前标记
        assert_eq!(anns.len(), 6);
        assert!(matches!(anns[0], Annotation::Path { .. }));
        assert!(anns.iter().any(|a| matches!(a, Annotation::Circle { .. })));
        assert!(
            anns.iter()
                .any(|a| matches!(a, Annotation::Cursor { x: 90, y: 90 }))
        );
    }

    #[test]
    fn demo_annotations_without_previous() {
        let anns = demo_annotations(&[], Some((5, 5)), 1);
        assert_eq!(anns.len(), 3);
        assert!(!anns.iter().any(|a| matches!(a, Annotation::Path { .. })));
    }

    #[test]
    fn demo_annotations_skip_overlapping_marker() {
        let anns = demo_annotations(&[(10, 10), (100, 100)], Some((105, 100)), 3);
        // 与上一个落点重合 → 不再叠序号（轨迹 + 2 历史标记 + 红圈 + 光标）
        assert_eq!(anns.len(), 5);
    }

    #[test]
    fn large_image_scales_annotations_up() {
        // 1080p 图上红圈应明显比 320p 图大（自适应缩放）
        let small = blank_png(320, 240);
        let large = blank_png(1920, 1080);
        let ann = [Annotation::Circle {
            x: 100,
            y: 100,
            radius: 20,
        }];
        let small_changed = changed_pixels(
            &decode(&small),
            &decode(&annotate_png(&small, &ann).unwrap()),
        );
        let large_changed = changed_pixels(
            &decode(&large),
            &decode(&annotate_png(&large, &ann).unwrap()),
        );
        assert!(
            large_changed > small_changed * 2,
            "大图标注像素数应显著更多：small={small_changed} large={large_changed}"
        );
    }

    #[test]
    fn demo_annotations_without_current() {
        // 演示结束（无当前目标）：只留历史轨迹与标记
        let anns = demo_annotations(&[(1, 1), (2, 2), (3, 3)], None, 4);
        assert_eq!(anns.len(), 4); // path + 3 markers
    }

    #[test]
    fn annotation_anchor_reports_target() {
        assert_eq!(
            Annotation::Circle {
                x: 1,
                y: 2,
                radius: 3
            }
            .anchor(),
            Some((1, 2))
        );
        assert_eq!(Annotation::Cursor { x: 4, y: 5 }.anchor(), Some((4, 5)));
        assert_eq!(
            Annotation::Marker {
                x: 6,
                y: 7,
                index: 1
            }
            .anchor(),
            Some((6, 7))
        );
        assert_eq!(
            Annotation::Arrow {
                from: (0, 0),
                to: (9, 9)
            }
            .anchor(),
            Some((9, 9))
        );
        assert_eq!(
            Annotation::Path {
                points: vec![(1, 1), (2, 2)]
            }
            .anchor(),
            Some((2, 2))
        );
    }
}
