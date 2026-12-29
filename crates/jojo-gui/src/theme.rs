//! Johnny-Style 主题与控件原语（参考 `Johnny-Style/src/tokens.css` 与 `style.css`）。
//!
//! 视觉基调（Steel Ball Run / Johnny Joestar）：
//! - 赛道蓝（Track Blue）、星粉（Star Pink）、马蹄金（Horseshoe Gold）
//! - 浅色模式：暖纸白底（`#FBF7EF`）+ 纯白卡片 + 骑手靛蓝主字（`#232F5E`）
//! - 深色模式：午夜靛蓝底（`#0C1530`）+ 靛蓝卡片（`#16224A`）+ 星夜亮字（`#EEF2FF`）
//! - 全圆角胶囊按钮/标签（pill）、12px 卡片圆角、4px 左/顶强调色条、★ 品牌徽章

use egui::{Color32, CornerRadius, Margin, RichText, Stroke, StrokeKind, Vec2};

/// 主题模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

impl ThemeMode {
    /// 从环境变量 `JOJO_GUI_THEME` 读取初始主题（`dark` / `light`，默认 `light`）。
    pub fn from_env() -> Self {
        match std::env::var("JOJO_GUI_THEME")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "dark" => Self::Dark,
            _ => Self::Light,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    pub fn palette(self) -> JnPalette {
        match self {
            Self::Light => JnPalette::light(),
            Self::Dark => JnPalette::dark(),
        }
    }
}

/// Johnny-Style 色板（精确取自 `tokens.css`）。
#[derive(Debug, Clone, Copy)]
pub struct JnPalette {
    pub surface_page: Color32,
    pub surface_card: Color32,
    pub surface_subtle: Color32,
    pub surface_hero: Color32,
    pub brand_blue: Color32,
    pub brand_pink: Color32,
    pub brand_gold: Color32,
    pub navy_800: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub border_default: Color32,
    pub border_strong: Color32,
    pub status_success: Color32,
    pub status_error: Color32,
    pub user_tint: Color32,
}

impl JnPalette {
    pub const fn light() -> Self {
        Self {
            surface_page: Color32::from_rgb(0xFB, 0xF7, 0xEF), // --jn-paper #fbf7ef
            surface_card: Color32::from_rgb(0xFF, 0xFF, 0xFF), // #ffffff
            surface_subtle: Color32::from_rgb(0xF7, 0xF4, 0xEE), // --jn-gray-50 #f7f4ee
            surface_hero: Color32::from_rgb(0x2E, 0x3D, 0x7D), // --jn-navy-800 #2e3d7d
            brand_blue: Color32::from_rgb(0x2F, 0xA3, 0xDE),   // --jn-blue-500 #2fa3de
            brand_pink: Color32::from_rgb(0xEE, 0x7D, 0xB5),   // --jn-pink-500 #ee7db5
            brand_gold: Color32::from_rgb(0xE2, 0xB2, 0x3C),   // --jn-gold-500 #e2b23c
            navy_800: Color32::from_rgb(0x2E, 0x3D, 0x7D),
            text_primary: Color32::from_rgb(0x23, 0x2F, 0x5E), // --jn-navy-900 #232f5e
            text_secondary: Color32::from_rgb(0x5E, 0x6D, 0xA8), // 可读中性靛蓝灰
            border_default: Color32::from_rgb(0xDC, 0xD4, 0xC4), // --jn-gray-200 #dcd4c4
            border_strong: Color32::from_rgb(0x3A, 0x4C, 0x99), // --jn-navy-700 #3a4c99
            status_success: Color32::from_rgb(0x2E, 0x9E, 0x6B), // #2e9e6b
            status_error: Color32::from_rgb(0xD8, 0x4A, 0x6B), // #d84a6b
            user_tint: Color32::from_rgb(0xEA, 0xF7, 0xFD),    // --jn-blue-50 #eaf7fd
        }
    }

    pub const fn dark() -> Self {
        Self {
            surface_page: Color32::from_rgb(0x0C, 0x15, 0x30), // #0c1530
            surface_card: Color32::from_rgb(0x16, 0x22, 0x4A), // #16224a
            surface_subtle: Color32::from_rgb(0x11, 0x1C, 0x40), // #111c40
            surface_hero: Color32::from_rgb(0x23, 0x31, 0x69),
            brand_blue: Color32::from_rgb(0x6F, 0xC9, 0xEF), // --jn-blue-300 #6fc9ef
            brand_pink: Color32::from_rgb(0xF5, 0xA9, 0xCD), // --jn-pink-300 #f5a9cd
            brand_gold: Color32::from_rgb(0xF1, 0xD3, 0x7D), // --jn-gold-300 #f1d37d
            navy_800: Color32::from_rgb(0x2E, 0x3D, 0x7D),
            text_primary: Color32::from_rgb(0xEE, 0xF2, 0xFF), // #eef2ff
            text_secondary: Color32::from_rgb(0x9F, 0xB0, 0xE0), // #9fb0e0
            border_default: Color32::from_rgb(0x26, 0x35, 0x6B), // #26356b
            border_strong: Color32::from_rgb(0x5C, 0x70, 0xC4), // #5c70c4
            status_success: Color32::from_rgb(0x4C, 0xC5, 0x8E), // #4cc58e
            status_error: Color32::from_rgb(0xF0, 0x78, 0x95), // #f07895
            user_tint: Color32::from_rgb(0x19, 0x2B, 0x5A),
        }
    }
}

/// Johnny-Style 语义色调。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Blue,
    Pink,
    Gold,
    Navy,
    Ghost,
    Success,
    Error,
}

impl Tone {
    /// 返回 `(填充色, 边框色, 文字色)`。
    pub fn colors(self, p: &JnPalette) -> (Color32, Stroke, Color32) {
        let dark_ink = Color32::from_rgb(0x17, 0x24, 0x49);
        match self {
            Self::Blue => (p.brand_blue, Stroke::NONE, dark_ink),
            Self::Pink => (p.brand_pink, Stroke::NONE, dark_ink),
            Self::Gold => (p.brand_gold, Stroke::NONE, dark_ink),
            Self::Navy => (p.navy_800, Stroke::NONE, Color32::WHITE),
            Self::Ghost => (
                p.surface_card,
                Stroke::new(1.0, p.border_strong),
                p.text_primary,
            ),
            Self::Success => (p.status_success, Stroke::NONE, dark_ink),
            Self::Error if p.surface_page == JnPalette::dark().surface_page => {
                (p.status_error, Stroke::NONE, dark_ink)
            }
            Self::Error => (p.status_error, Stroke::NONE, Color32::WHITE),
        }
    }
}

/// 将 Johnny-Style 样式应用到 egui 全局 `Visuals` 与 `Style`。
pub fn apply_visuals(ctx: &egui::Context, mode: ThemeMode) {
    let p = mode.palette();
    let (egui_theme, mut visuals) = match mode {
        ThemeMode::Light => (egui::Theme::Light, egui::Visuals::light()),
        ThemeMode::Dark => (egui::Theme::Dark, egui::Visuals::dark()),
    };

    visuals.panel_fill = p.surface_page;
    visuals.window_fill = p.surface_card;
    visuals.extreme_bg_color = p.surface_subtle;
    visuals.faint_bg_color = p.surface_subtle;
    visuals.override_text_color = Some(p.text_primary);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0, p.border_default);
    visuals.selection.bg_fill = p.brand_blue.linear_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0, p.brand_blue);

    visuals.widgets.noninteractive.bg_fill = p.surface_card;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface_subtle;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border_default);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = p.surface_subtle;
    visuals.widgets.inactive.weak_bg_fill = p.surface_subtle;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border_default);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = p.user_tint;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.brand_blue);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = p.brand_blue;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.border_strong);
    // egui 同时用 active 前景色绘制所有未指定颜色的 strong 文本。
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, p.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    ctx.set_theme(egui_theme);
    ctx.style_mut_of(egui_theme, |style| {
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
    });
}

/// Johnny-Style 马蹄铁 + 星标徽章（矢量自绘，无需外部图片资源）。
pub fn draw_jn_mark(ui: &mut egui::Ui, size: f32, p: &JnPalette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let painter = ui.painter_at(rect);

    // 骑手靛蓝底牌
    let radius = (size * 0.28).round() as u8;
    painter.rect_filled(rect, CornerRadius::same(radius), p.navy_800);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0, p.brand_gold),
        StrokeKind::Inside,
    );

    // 马蹄金 U 形弧（开口朝上）
    let center = rect.center();
    let r = size * 0.27;
    let steps = 16;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        // 从右上方 ~-20° 顺时针绕到底部再到左上方 ~200°（屏幕坐标 y 向下）
        let t = i as f32 / steps as f32;
        let angle = -0.25 + t * (std::f32::consts::PI + 0.50);
        pts.push(egui::pos2(
            center.x + r * angle.cos(),
            center.y + r * angle.sin() * 0.95,
        ));
    }
    painter.add(egui::Shape::line(
        pts,
        Stroke::new((size * 0.12).max(2.0), p.brand_gold),
    ));

    // 星粉角标点
    let star_pos = egui::pos2(rect.right() - size * 0.22, rect.bottom() - size * 0.22);
    painter.circle_filled(star_pos, (size * 0.13).max(2.5), p.brand_pink);
}

/// Johnny-Style 全圆角胶囊按钮（默认高度 32px）。
pub fn jn_pill_button(ui: &mut egui::Ui, label: &str, tone: Tone, p: &JnPalette) -> egui::Response {
    jn_pill_button_sized(ui, label, tone, p, 30.0, 13.0)
}

/// 紧凑胶囊按钮（顶栏 / 侧栏用）。
pub fn jn_small_pill_button(
    ui: &mut egui::Ui,
    label: &str,
    tone: Tone,
    p: &JnPalette,
) -> egui::Response {
    jn_pill_button_sized(ui, label, tone, p, 24.0, 12.0)
}

fn jn_pill_button_sized(
    ui: &mut egui::Ui,
    label: &str,
    tone: Tone,
    p: &JnPalette,
    height: f32,
    font_size: f32,
) -> egui::Response {
    let (fill, stroke, ink) = tone.colors(p);
    let btn = egui::Button::new(RichText::new(label).color(ink).size(font_size).strong())
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(255))
        .min_size(Vec2::new(0.0, height));
    ui.add(btn)
}

/// Johnny-Style 胶囊标签（`JnTag`）。
pub fn jn_tag(ui: &mut egui::Ui, label: &str, tone: Tone, p: &JnPalette) {
    let (fill, stroke, ink) = tone.colors(p);
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(label).color(ink).size(11.0).strong());
        });
}

/// Johnny-Style 标准卡片容器（12px 圆角 + 边框）。
pub fn jn_card_frame(p: &JnPalette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface_card)
        .stroke(Stroke::new(1.0, p.border_default))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 10))
}

/// Johnny-Style 带左侧 4px 强调条的卡片容器（用于工具卡片、系统提示、侧栏作业卡）。
pub fn jn_accent_card(
    ui: &mut egui::Ui,
    accent: Color32,
    border: Color32,
    p: &JnPalette,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let resp = egui::Frame::new()
        .fill(p.surface_card)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin {
            left: 14,
            right: 12,
            top: 9,
            bottom: 9,
        })
        .show(ui, add_contents);

    let r = resp.response.rect;
    let bar = egui::Rect::from_min_max(r.min, egui::pos2(r.min.x + 4.0, r.max.y));
    ui.painter().rect_filled(
        bar,
        CornerRadius {
            nw: 10,
            sw: 10,
            ne: 0,
            se: 0,
        },
        accent,
    );
}
