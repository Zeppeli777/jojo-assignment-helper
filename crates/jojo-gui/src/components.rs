//! Johnny-Style 可复用 GPUI 控件原语与图片工具。

use std::sync::Arc;

use gpui::{
    App, Bounds, Div, ElementId, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, PathBuilder, Pixels, RenderImage, SharedString, Stateful, Styled as _,
    Window, canvas, div, fill, point, prelude::FluentBuilder as _, px, size,
};
use gpui_component::text::TextView;
use image::{ImageBuffer, Rgba};
use smallvec::SmallVec;

use crate::theme::{JnPalette, Tone};

/// Johnny-Style 马蹄铁 + 星标徽章（矢量自绘，无需外部图片资源）。
pub fn jn_mark(mark_size: f32, p: &JnPalette) -> impl IntoElement {
    let navy = p.navy_800;
    let gold = p.brand_gold;
    let pink = p.brand_pink;
    let radius = (mark_size * 0.28).round();

    div()
        .w(px(mark_size))
        .h(px(mark_size))
        .flex_none()
        .rounded(px(radius))
        .bg(navy)
        .border_1()
        .border_color(gold)
        .relative()
        .child(
            canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    let s = f32::from(bounds.size.width).min(f32::from(bounds.size.height));
                    let cx = f32::from(bounds.origin.x) + s * 0.5;
                    let cy = f32::from(bounds.origin.y) + s * 0.5;
                    let r = s * 0.27;
                    let steps = 16;
                    let mut builder = PathBuilder::stroke(px((s * 0.12).max(2.0)));
                    for i in 0..=steps {
                        let t = i as f32 / steps as f32;
                        let angle = -0.25 + t * (std::f32::consts::PI + 0.50);
                        let pt = point(px(cx + r * angle.cos()), px(cy + r * angle.sin() * 0.95));
                        if i == 0 {
                            builder.move_to(pt);
                        } else {
                            builder.line_to(pt);
                        }
                    }
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, gold);
                    }
                    // 星粉角标点
                    let dot_r = (s * 0.13).max(2.5);
                    let dot_x = f32::from(bounds.origin.x) + s - s * 0.22 - dot_r;
                    let dot_y = f32::from(bounds.origin.y) + s - s * 0.22 - dot_r;
                    let dot_bounds = Bounds::new(
                        point(px(dot_x), px(dot_y)),
                        size(px(dot_r * 2.0), px(dot_r * 2.0)),
                    );
                    window.paint_quad(fill(dot_bounds, pink).corner_radii(Pixels::from(dot_r)));
                },
            )
            .size_full(),
        )
}

/// Johnny-Style 全圆角胶囊按钮（默认高度 30px）。
#[allow(dead_code)] // Phase 2B 并行面板使用
pub fn jn_pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    p: &JnPalette,
) -> Stateful<Div> {
    jn_pill_button_sized(id, label, tone, p, 30.0, 13.0, 12.0)
}

/// 紧凑胶囊按钮（顶栏 / 侧栏 / 工具条用，高度 24px）。
pub fn jn_small_pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    p: &JnPalette,
) -> Stateful<Div> {
    jn_pill_button_sized(id, label, tone, p, 24.0, 12.0, 10.0)
}

fn jn_pill_button_sized(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    p: &JnPalette,
    height: f32,
    font_size: f32,
    pad_x: f32,
) -> Stateful<Div> {
    let (bg, border, ink) = tone.colors(p);
    div()
        .id(id)
        .h(px(height))
        .px(px(pad_x))
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .rounded_full()
        .bg(bg)
        .text_color(ink)
        .text_size(px(font_size))
        .font_weight(FontWeight::BOLD)
        .cursor_pointer()
        .when_some(border, |el, c| el.border_1().border_color(c))
        .hover(|s| s.opacity(0.9))
        .child(label.into())
}

/// Johnny-Style 胶囊标签（`JnTag`）。
pub fn jn_tag(label: impl Into<SharedString>, tone: Tone, p: &JnPalette) -> Div {
    let (bg, border, ink) = tone.colors(p);
    div()
        .px(px(9.0))
        .py(px(3.0))
        .flex()
        .items_center()
        .flex_none()
        .rounded_full()
        .bg(bg)
        .text_color(ink)
        .text_size(px(11.0))
        .font_weight(FontWeight::BOLD)
        .when_some(border, |el, c| el.border_1().border_color(c))
        .child(label.into())
}

/// Johnny-Style 标准卡片容器（12px 圆角 + 1px 边框）。
pub fn jn_card(p: &JnPalette) -> Div {
    div()
        .bg(p.surface_card)
        .border_1()
        .border_color(p.border_default)
        .rounded(px(12.0))
        .px(px(14.0))
        .py(px(10.0))
}

/// Johnny-Style 带左侧 4px 强调条的卡片容器（用于工具卡片、系统提示、卡点审批）。
#[allow(dead_code)] // Phase 2B 并行面板使用
pub fn jn_accent_card(accent: Hsla, border: Hsla, p: &JnPalette) -> Div {
    div()
        .bg(p.surface_card)
        .border_1()
        .border_color(border)
        .rounded(px(10.0))
        .pl(px(14.0))
        .pr(px(12.0))
        .py(px(9.0))
        .relative()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(4.0))
                .rounded_tl(px(10.0))
                .rounded_bl(px(10.0))
                .bg(accent),
        )
}

/// 空状态占位卡片。
pub fn jn_empty(
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    p: &JnPalette,
) -> Div {
    jn_card(p)
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .py(px(28.0))
        .child(jn_mark(32.0, p))
        .child(
            div()
                .text_size(px(16.0))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text_primary)
                .child(title.into()),
        )
        .child(
            div()
                .text_size(px(13.0))
                .text_color(p.text_secondary)
                .child(hint.into()),
        )
}

/// 6px 蓝色圆角进度条。
#[allow(dead_code)] // Phase 2B 并行面板使用
pub fn jn_progress(done: usize, total: usize, p: &JnPalette) -> Div {
    let ratio = if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    };
    div()
        .w_full()
        .h(px(6.0))
        .rounded_full()
        .bg(p.surface_subtle)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(p.brand_blue)
                .w(gpui::relative(ratio)),
        )
}

/// 胶囊切换页签（选中 `Navy` / 未选中 `Ghost`）。
pub fn jn_tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    p: &JnPalette,
) -> Stateful<Div> {
    jn_small_pill_button(
        id,
        label,
        if selected { Tone::Navy } else { Tone::Ghost },
        p,
    )
}

/// Markdown 渲染辅助（基于 `gpui-component 0.5.1` 的 `TextView::markdown`）。
#[allow(dead_code)] // Phase 2B 并行面板使用
pub fn jn_markdown(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> TextView {
    TextView::markdown(id, text, window, cx).selectable(true)
}

/// 将内存 PNG 字节解码为 GPUI `RenderImage`（GPUI 内部使用 BGRA 像素序）。
#[allow(dead_code)] // Phase 2B 教学面板使用
pub fn decode_png_to_render_image(bytes: &[u8]) -> anyhow::Result<(Arc<RenderImage>, f32, f32)> {
    let rgba = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)?.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let buf = ImageBuffer::<Rgba<u8>, _>::from_raw(w, h, bgra)
        .ok_or_else(|| anyhow::anyhow!("PNG 像素缓冲尺寸不匹配"))?;
    let frame = image::Frame::new(buf);
    let render_image = Arc::new(RenderImage::new(SmallVec::from_elem(frame, 1)));
    Ok((render_image, w as f32, h as f32))
}

/// 等比适配 + 缩放（保留横图与竖图纵横比）。
pub fn fit_image(image_size: (f32, f32), avail: (f32, f32), zoom: f32) -> (f32, f32) {
    let (nw, nh) = image_size;
    let (vw, vh) = avail;
    let fit = (vw / nw).min(vh / nh);
    (nw * fit * zoom, nh * fit * zoom)
}
