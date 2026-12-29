//! G2 跟做教学面板：步骤侧栏、标注截图 / 操作轨迹 / 历史回放、缩放、多帧翻页与确认进度。

use std::sync::Arc;

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderImage, StatefulInteractiveElement as _, Styled as _, Window, div, img,
    prelude::FluentBuilder as _, px, relative,
};
use jojo_app::Host;
use jojo_app::work::{TeachSnapshot, WorkCommand};

use crate::app::JojoApp;
use crate::components::{
    decode_png_to_render_image, fit_image, jn_card, jn_empty, jn_pill_button, jn_progress,
    jn_small_pill_button, jn_tab, jn_tag,
};
use crate::panels::PanelAction;
use crate::theme::{JnPalette, Tone};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageView {
    #[default]
    Annotated,
    Trajectory,
    History,
}

pub type CachedImage = (Arc<RenderImage>, f32, f32);

#[derive(Default)]
pub struct Teaching {
    pub snapshot: Option<TeachSnapshot>,
    pub index: usize,
    pub view: ImageView,
    pub frame: usize,
    pub zoom: f32,
    pub texture: Option<(String, Result<CachedImage, String>)>,
    pub record_open: bool,
}

impl Teaching {
    pub fn load(&mut self, snapshot: TeachSnapshot) {
        let index = snapshot
            .next()
            .unwrap_or_else(|| snapshot.lessons.len().saturating_sub(1));
        let view = if snapshot.lessons.is_empty() {
            ImageView::History
        } else {
            ImageView::Annotated
        };
        *self = Self {
            snapshot: Some(snapshot),
            index,
            view,
            zoom: 1.0,
            ..Self::default()
        };
    }

    pub fn choose(&mut self, index: usize) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| index < s.lessons.len())
        {
            self.index = index;
            self.switch(ImageView::Annotated);
        }
    }

    pub fn switch(&mut self, view: ImageView) {
        self.view = view;
        self.frame = 0;
        self.zoom = 1.0;
    }

    pub fn zoom_by(&mut self, change: f32) {
        self.zoom = (self.zoom + change).clamp(0.5, 4.0);
    }

    pub fn images(&self) -> &[String] {
        let Some(s) = &self.snapshot else { return &[] };
        if self.view == ImageView::History {
            return &s.history;
        }
        let Some(lesson) = s.lessons.get(self.index) else {
            return &[];
        };
        if self.view == ImageView::Trajectory {
            lesson.trajectory.as_slice()
        } else {
            &lesson.screenshots
        }
    }

    pub fn can_confirm(&self) -> bool {
        self.view != ImageView::History
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.next() == Some(self.index))
    }

    fn ensure_image(&mut self, host: &Host, id: &str, file: &str) -> Result<CachedImage, String> {
        let key = format!("{id}:{file}");
        if self.texture.as_ref().is_none_or(|(k, _)| k != &key) {
            let loaded = host
                .lesson_image(id, file)
                .and_then(|bytes| decode_png_to_render_image(&bytes))
                .map_err(|e| format!("{e:#}"));
            self.texture = Some((key, loaded));
        }
        match &self.texture {
            Some((_, Ok(cached))) => Ok(cached.clone()),
            Some((_, Err(err))) => Err(err.clone()),
            None => Err("图片读取失败".into()),
        }
    }
}

/// 占位入口（保留以兼容未接线前的 `app.rs`）。
#[allow(dead_code)]
pub fn render_stub(p: &JnPalette) -> AnyElement {
    div()
        .size_full()
        .p_4()
        .child(jn_empty(
            "还没有教学步骤",
            "完成规划后，可从 plan 或 analysis 工件中的编号列表开始跟做。",
            p,
        ))
        .into_any_element()
}

/// 渲染 G2 跟做教学面板。
#[allow(dead_code)] // 由集成步骤在 `app.rs` 接入
pub fn render(
    app: &mut JojoApp,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let Some(snapshot) = app.teaching.snapshot.as_ref() else {
        return div()
            .size_full()
            .p_4()
            .child(jn_empty(
                "还没有教学步骤",
                "完成规划后，可从 plan 或 analysis 工件中的编号列表开始跟做。",
                p,
            ))
            .into_any_element();
    };
    let has_steps = !snapshot.lessons.is_empty();
    if !has_steps && snapshot.history.is_empty() && snapshot.record.is_empty() {
        return div()
            .size_full()
            .p_4()
            .child(jn_empty(
                "还没有教学步骤",
                "完成规划后，可从 plan 或 analysis 工件中的编号列表开始跟做。",
                p,
            ))
            .into_any_element();
    }
    let Some(assignment_id) = app.assignment.as_ref().map(|a| a.meta.id.clone()) else {
        return div()
            .size_full()
            .p_4()
            .child(jn_empty(
                "还没有教学步骤",
                "完成规划后，可从 plan 或 analysis 工件中的编号列表开始跟做。",
                p,
            ))
            .into_any_element();
    };

    let busy = app.busy();
    let vp = window.viewport_size();
    let win_w = f32::from(vp.width);
    let win_h = f32::from(vp.height);
    let compact = (win_h - 96.0) < 485.0;

    let count = app.teaching.images().len();
    let footer_reserve = if compact { 36.0 } else { 114.0 } + if count > 1 { 40.0 } else { 0.0 };
    // 估算内容区可用宽高，保证图片容器严格落在 132..=680px 并保持等比缩放。
    let avail_h = (win_h - 54.0 - 28.0 - 110.0).max(160.0);
    let img_height = (avail_h - footer_reserve).clamp(132.0, 680.0);
    let outer_sidebar_w = if win_w < 975.0 { 0.0 } else { 204.0 };
    let content_w = (win_w - outer_sidebar_w - 40.0).max(320.0);
    let steps_w = if has_steps {
        (content_w * 0.25).clamp(185.0, 260.0)
    } else {
        0.0
    };
    let viewer_vp_w = (content_w - steps_w - if has_steps { 12.0 } else { 0.0 } - 30.0).max(240.0);

    let pad_x = if win_w > 800.0 { 20.0 } else { 12.0 };
    let pad_y = if win_h < 500.0 { 6.0 } else { 14.0 };

    let steps_col = if has_steps {
        Some(render_steps_sidebar(app, p, cx))
    } else {
        None
    };
    let viewer_col = render_viewer(
        app,
        p,
        &assignment_id,
        busy,
        compact,
        img_height,
        viewer_vp_w,
        cx,
    );

    div()
        .size_full()
        .flex()
        .flex_row()
        .gap_3()
        .px(px(pad_x))
        .py(px(pad_y))
        .overflow_hidden()
        .when_some(steps_col, |el, col| el.child(col))
        .child(viewer_col)
        .into_any_element()
}

fn render_steps_sidebar(app: &JojoApp, p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    let s = app.teaching.snapshot.as_ref().unwrap();
    let total = s.lessons.len();
    let completed = s.completed();
    let current = s.next();
    let can_confirm = app.teaching.can_confirm();

    let status_or_jump: AnyElement = if let Some(next_idx) = current
        && !can_confirm
    {
        jn_small_pill_button(
            "teach-jump-next",
            format!("回到第 {} 步", next_idx + 1),
            Tone::Blue,
            p,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.teaching.choose(next_idx);
            cx.notify();
        }))
        .into_any_element()
    } else {
        let status = current.map_or_else(
            || "已全部跟做".to_string(),
            |i| format!("断点在第 {} 步", i + 1),
        );
        div()
            .text_size(px(12.0))
            .text_color(p.text_secondary)
            .child(status)
            .into_any_element()
    };

    let rows: Vec<AnyElement> = s
        .lessons
        .iter()
        .enumerate()
        .map(|(i, lesson)| {
            let done = s.progress.is_done(i);
            let highlight = i == app.teaching.index && app.teaching.view != ImageView::History;
            let prefix = if done {
                "完成".to_string()
            } else {
                format!("{:02}", i + 1)
            };
            let accent = if done {
                p.status_success
            } else if current == Some(i) {
                p.brand_blue
            } else {
                p.text_secondary
            };

            div()
                .id(("teach-step-row", i))
                .w_full()
                .px(px(9.0))
                .py(px(9.0))
                .rounded(px(8.0))
                .bg(if highlight {
                    p.user_tint
                } else {
                    p.surface_subtle
                })
                .border_1()
                .border_color(if highlight {
                    p.brand_blue
                } else {
                    p.border_default
                })
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .flex()
                .flex_row()
                .items_start()
                .gap_2()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.teaching.choose(i);
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent)
                        .child(prefix),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(13.5))
                        .text_color(p.text_primary)
                        .child(lesson.step.title.clone()),
                )
                .into_any_element()
        })
        .collect();

    div()
        .id("teach-steps-scroll")
        .w(relative(0.25))
        .min_w(px(185.0))
        .max_w(px(260.0))
        .h_full()
        .flex_none()
        .overflow_y_scroll()
        .child(
            jn_card(p)
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.text_primary)
                                .child("教学步骤"),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(p.text_secondary)
                                .child(format!("{completed} / {total}")),
                        ),
                )
                .child(jn_progress(completed, total, p))
                .child(status_or_jump)
                .child(div().flex().flex_col().gap(px(6.0)).children(rows)),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_viewer(
    app: &mut JojoApp,
    p: &JnPalette,
    id: &str,
    busy: bool,
    compact: bool,
    img_height: f32,
    viewport_w: f32,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let has_steps = app
        .teaching
        .snapshot
        .as_ref()
        .is_some_and(|s| !s.lessons.is_empty());
    let has_history = app
        .teaching
        .snapshot
        .as_ref()
        .is_some_and(|s| !s.history.is_empty());
    let current_index = app.teaching.index;
    let view = app.teaching.view;
    let can_confirm = app.teaching.can_confirm();
    let zoom = app.teaching.zoom;
    let frame = app.teaching.frame;
    let images_len = app.teaching.images().len();
    let active_file = app.teaching.images().get(frame).cloned();

    let lesson_info = app
        .teaching
        .snapshot
        .as_ref()
        .and_then(|s| s.lessons.get(current_index))
        .map(|l| {
            (
                l.step.clone(),
                l.trajectory.is_some(),
                l.summary.clone(),
                app.teaching
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.progress.is_done(current_index)),
            )
        });
    let record = app
        .teaching
        .snapshot
        .as_ref()
        .map(|s| s.record.clone())
        .unwrap_or_default();

    let confirm_id = id.to_owned();
    let header = if let Some((ref step, _, _, _)) = lesson_info
        && view != ImageView::History
    {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(jn_tag(
                        format!("第 {} 步", current_index + 1),
                        Tone::Gold,
                        p,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(17.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.text_primary)
                            .child(step.title.clone()),
                    )
                    .when(compact && can_confirm, |el| {
                        let step_for_cmd = step.clone();
                        let cid = confirm_id.clone();
                        el.child(
                            jn_small_pill_button(
                                "teach-confirm-compact",
                                "我做好了",
                                Tone::Navy,
                                p,
                            )
                            .when(busy, |b| b.opacity(0.45).cursor_default())
                            .when(!busy, |b| {
                                b.on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_action(
                                        PanelAction::Dispatch(WorkCommand::ConfirmStep {
                                            id: cid.clone(),
                                            index: current_index,
                                            step: step_for_cmd.clone(),
                                        }),
                                        Some(window),
                                        cx,
                                    );
                                }))
                            }),
                        )
                    }),
            )
            .when(!step.detail.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.text_secondary)
                        .child(step.detail.clone()),
                )
            })
            .into_any_element()
    } else {
        div()
            .text_size(px(17.0))
            .font_weight(FontWeight::BOLD)
            .text_color(p.text_primary)
            .child("历史回放")
            .into_any_element()
    };

    let tabs_and_zoom = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .children(
            [
                (ImageView::Annotated, "标注截图", has_steps),
                (ImageView::Trajectory, "操作轨迹", has_steps),
                (ImageView::History, "历史回放", has_history),
            ]
            .into_iter()
            .enumerate()
            .map(|(idx, (mode, label, enabled))| {
                jn_tab(("teach-mode-tab", idx), label, view == mode, p)
                    .when(!enabled, |b| b.opacity(0.45).cursor_default())
                    .when(enabled, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.teaching.switch(mode);
                            cx.notify();
                        }))
                    })
            }),
        )
        .when(images_len > 0, |el| {
            el.child(div().w(px(1.0)).h(px(16.0)).bg(p.border_default))
                .child(
                    jn_small_pill_button("teach-zoom-out", "－", Tone::Ghost, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.teaching.zoom_by(-0.25);
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    div()
                        .min_w(px(40.0))
                        .text_size(px(12.5))
                        .text_color(p.text_primary)
                        .child(format!("{:.0}%", zoom * 100.0)),
                )
                .child(
                    jn_small_pill_button("teach-zoom-in", "＋", Tone::Ghost, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.teaching.zoom_by(0.25);
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    jn_small_pill_button("teach-zoom-fit", "适应", Tone::Ghost, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.teaching.zoom = 1.0;
                            cx.notify();
                        }),
                    ),
                )
        });

    let image_block: AnyElement = if let Some(ref file) = active_file {
        let host = app.host.clone();
        let picture = match app.teaching.ensure_image(&host, id, file) {
            Ok((render_image, nat_w, nat_h)) => {
                let (draw_w, draw_h) = fit_image((nat_w, nat_h), (viewport_w, img_height), zoom);
                let box_w = draw_w.max(viewport_w);
                let box_h = draw_h.max(img_height);
                div()
                    .id(("teach-img-scroll", zoom.to_bits() as usize))
                    .w_full()
                    .h(px(img_height))
                    .rounded(px(8.0))
                    .bg(p.surface_subtle)
                    .border_1()
                    .border_color(p.border_default)
                    .overflow_scroll()
                    .child(
                        div()
                            .w(px(box_w))
                            .h(px(box_h))
                            .min_w_full()
                            .min_h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .child(img(render_image).w(px(draw_w)).h(px(draw_h)).flex_none()),
                    )
                    .into_any_element()
            }
            Err(error) => jn_empty("图片读取失败", error, p).into_any_element(),
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(picture)
            .when(images_len > 1, |el| {
                let can_prev = frame > 0;
                let can_next = frame + 1 < images_len;
                el.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            jn_small_pill_button("teach-frame-prev", "上一帧", Tone::Ghost, p)
                                .when(!can_prev, |b| b.opacity(0.45).cursor_default())
                                .when(can_prev, |b| {
                                    b.on_click(cx.listener(|this, _, _, cx| {
                                        if this.teaching.frame > 0 {
                                            this.teaching.frame -= 1;
                                            cx.notify();
                                        }
                                    }))
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.text_primary)
                                .child(format!("{} / {images_len}", frame + 1)),
                        )
                        .child(
                            jn_small_pill_button("teach-frame-next", "下一帧", Tone::Ghost, p)
                                .when(!can_next, |b| b.opacity(0.45).cursor_default())
                                .when(can_next, |b| {
                                    b.on_click(cx.listener(|this, _, _, cx| {
                                        if this.teaching.frame + 1 < this.teaching.images().len() {
                                            this.teaching.frame += 1;
                                            cx.notify();
                                        }
                                    }))
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.text_secondary)
                                .child(file.clone()),
                        ),
                )
            })
            .into_any_element()
    } else {
        let hint = match view {
            ImageView::Trajectory => "这一步没有记录点击路径，可切换到标注截图。",
            _ => "可按文字步骤跟做，已有演示截图会显示在这里。",
        };
        jn_empty("暂无回放图片", hint, p).into_any_element()
    };

    let footer_block = if view != ImageView::History
        && let Some((step, has_trajectory, summary, is_done)) = lesson_info
    {
        let caption = if view == ImageView::Trajectory && has_trajectory {
            Some("沿青色轨迹回顾操作，黄色序号表示点击顺序。".to_string())
        } else {
            summary
        };
        let confirm_row: Option<AnyElement> = if compact && can_confirm {
            None
        } else if can_confirm {
            let cid = id.to_owned();
            Some(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        jn_pill_button("teach-confirm", "我做好了", Tone::Navy, p)
                            .when(busy, |b| b.opacity(0.45).cursor_default())
                            .when(!busy, |b| {
                                b.on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_action(
                                        PanelAction::Dispatch(WorkCommand::ConfirmStep {
                                            id: cid.clone(),
                                            index: current_index,
                                            step: step.clone(),
                                        }),
                                        Some(window),
                                        cx,
                                    );
                                }))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.text_secondary)
                            .child("确认后自动保存进度"),
                    )
                    .into_any_element(),
            )
        } else if is_done {
            Some(jn_tag("已跟做", Tone::Success, p).into_any_element())
        } else {
            Some(
                div()
                    .text_size(px(13.0))
                    .text_color(p.text_secondary)
                    .child("先完成当前步骤，再来确认这一步。")
                    .into_any_element(),
            )
        };

        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .when_some(caption, |el, text| {
                    el.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(p.text_secondary)
                            .child(text),
                    )
                })
                .when_some(confirm_row, |el, row| el.child(row)),
        )
    } else {
        None
    };

    let record_open = app.teaching.record_open;
    let record_block = if !record.is_empty() {
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .pt_1()
                .border_t_1()
                .border_color(p.border_default)
                .child(
                    div()
                        .id("teach-record-toggle")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_secondary)
                        .hover(|s| s.text_color(p.text_primary))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.teaching.record_open = !this.teaching.record_open;
                            cx.notify();
                        }))
                        .child(if record_open { "▾" } else { "▸" })
                        .child("查看教学记录"),
                )
                .when(record_open, |el| {
                    el.child(
                        div()
                            .w_full()
                            .rounded(px(8.0))
                            .bg(p.surface_subtle)
                            .border_1()
                            .border_color(p.border_default)
                            .px(px(12.0))
                            .py(px(10.0))
                            .text_size(px(13.0))
                            .text_color(p.text_primary)
                            .child(record),
                    )
                }),
        )
    } else {
        None
    };

    div()
        .id("teach-viewer-scroll")
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .overflow_y_scroll()
        .child(
            jn_card(p)
                .w_full()
                .flex()
                .flex_col()
                .gap_3()
                .child(header)
                .child(tabs_and_zoom)
                .child(image_block)
                .when_some(footer_block, |el, block| el.child(block))
                .when_some(record_block, |el, block| el.child(block)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_app::{ArtifactStore, Host};
    use jojo_llm::MockProvider;

    #[test]
    fn fit_and_zoom_preserve_both_landscape_and_portrait() {
        for (w, h, zoom, expected) in [
            (1600., 900., 1., [640., 360.]),
            (900., 1600., 1., [270., 480.]),
            (1200., 1200., 2., [960., 960.]),
            (100., 50., 0.5, [320., 160.]),
        ] {
            let (fw, fh) = fit_image((w, h), (640., 480.), zoom);
            let dx = fw - expected[0];
            let dy = fh - expected[1];
            assert!((dx * dx + dy * dy).sqrt() < 0.001);
        }
    }

    #[test]
    fn only_current_lesson_can_be_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ArtifactStore::init(dir.path(), "hw", "实验", "x").unwrap();
        store
            .save_artifact("analysis", "md", "1. 接线\n2. 测量\n3. 整理数据")
            .unwrap();
        store
            .upsert_artifact("teach-progress", "json", r#"{"completed":[0]}"#)
            .unwrap();
        let host = Host::offline(dir.path(), MockProvider::new("mock"));
        let mut teaching = Teaching::default();
        teaching.load(host.teach_snapshot("hw").unwrap());
        assert_eq!(teaching.index, 1);
        for (change, expected) in [(0.25, 1.25), (4., 4.), (-5., 0.5)] {
            teaching.zoom_by(change);
            assert_eq!(teaching.zoom, expected);
        }
        for (idx, view, enabled) in [
            (0, ImageView::Annotated, false),
            (1, ImageView::History, false),
            (1, ImageView::Trajectory, true),
            (2, ImageView::Annotated, false),
        ] {
            teaching.choose(idx);
            teaching.switch(view);
            assert_eq!(teaching.zoom, 1.);
            assert_eq!(teaching.can_confirm(), enabled);
        }
    }
}
