//! 纯绘制的虚拟信号分析仪。只捕获自身 egui framebuffer，不启动平台截图或键鼠后端。
use egui::{Align2, Color32, FontId, Rect, Stroke, Ui};
use jojo_app::{ArtifactStore, annotate_png, demo_annotations};
use std::io::Cursor;
use std::path::Path;

const W: f32 = 1120.0;
const H: f32 = 630.0;

pub fn paint(ui: &mut Ui) {
    let screen = ui.max_rect();
    let k = (screen.width() / W).min(screen.height() / H);
    let pt = |x: f32, y: f32| screen.min + egui::vec2(x * k, y * k);
    let paint = ui.painter();
    let text = |x, y, s: &str, size, color| {
        paint.text(
            pt(x, y),
            Align2::LEFT_CENTER,
            s,
            FontId::proportional(size * k),
            color,
        );
    };
    let area = |x, y, w, h, color| {
        paint.rect_filled(
            Rect::from_min_size(pt(x, y), egui::vec2(w * k, h * k)),
            6,
            color,
        );
    };
    let ink = Color32::from_rgb(225, 239, 254);
    let muted = Color32::from_rgb(146, 176, 203);
    let accent = Color32::from_rgb(72, 193, 255);
    let wave = Color32::from_rgb(249, 193, 71);
    let grid = Color32::from_rgb(40, 61, 83);
    let dark = Color32::from_rgb(13, 26, 43);
    let surface = Color32::from_rgb(23, 42, 64);
    paint.rect_filled(screen, 0, dark);
    area(0., 0., W, 68., surface);
    text(28., 34., "Signal Lab     /     信号分析仪", 25., ink);
    text(922., 34., "运行中    ·    CH 1", 21., accent);
    text(38., 113., "时域波形", 25., ink);
    text(475., 113., "—  原始信号", 21., wave);
    text(635., 113., "●  采样点", 21., accent);
    for i in 0..=10 {
        let x = 68. + i as f32 * 70.;
        paint.line_segment([pt(x, 158.), pt(x, 518.)], Stroke::new(k, grid));
        if i % 2 == 0 {
            text(x - 7., 547., &format!("{:.1}", i as f32 / 2.), 18., muted);
        }
    }
    for i in 0..=8 {
        let y = 158. + i as f32 * 45.;
        paint.line_segment(
            [pt(68., y), pt(768., y)],
            Stroke::new(k, if i == 4 { muted } else { grid }),
        );
    }
    for (value, y) in [("1 V", 203.), ("0", 338.), ("−1 V", 473.)] {
        text(16., y, value, 17., muted);
    }
    let sample = |t: f32| {
        pt(
            68. + 140. * t,
            338. - 135. * (t * std::f32::consts::TAU).sin(),
        )
    };
    let points = (0..=960).map(|i| sample(5. * i as f32 / 960.)).collect();
    paint.add(egui::Shape::line(points, Stroke::new(k * 3., wave)));
    for i in 0..8 {
        let point = sample(i as f32 / 1.5);
        paint.line_segment(
            [point, egui::pos2(point.x, pt(0., 338.).y)],
            Stroke::new(k * 2., accent),
        );
        paint.circle_filled(point, k * 7., accent);
    }
    text(68., 595., "时间  /  ms", 19., muted);
    text(537., 595., "横轴    0.5 ms / div", 19., muted);
    area(814., 94., 280., 504., surface);
    for (y, label, value) in [
        (130., "输入通道", "CH 1"),
        (247., "信号频率", "1.00 kHz"),
        (364., "采样率", "1.50 kHz"),
    ] {
        text(839., y, label, 20., muted);
        area(838., y + 23., 230., 56., dark);
        text(858., y + 51., value, 25., ink);
        text(1028., y + 50., "▼", 20., muted);
    }
    area(838., 496., 230., 66., accent);
    text(903., 528., "查看频谱", 24., dark);
}

pub fn save(image: &egui::ColorImage, workspace: &Path) -> anyhow::Result<()> {
    let scale = (image.width() as f32 / W).min(image.height() as f32 / H);
    let crop = image.region_by_pixels([0, 0], [(W * scale) as usize, (H * scale) as usize]);
    let mut png = Cursor::new(Vec::new());
    super::rgba(&crop)?.write_to(&mut png, image::ImageFormat::Png)?;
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
