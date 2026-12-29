//! G2 跟做教学面板：纯状态逻辑与测试保留，渲染由 Phase 2B Author B 实现。

use std::sync::Arc;

use gpui::{AnyElement, IntoElement, ParentElement as _, RenderImage, Styled as _, div};
use jojo_app::work::TeachSnapshot;

use crate::components::{fit_image, jn_empty};
use crate::theme::JnPalette;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageView {
    #[default]
    Annotated,
    Trajectory,
    History,
}

pub type CachedImage = (Arc<RenderImage>, f32, f32);

#[derive(Default)]
#[allow(dead_code)] // 完整教学状态机，供 Phase 2B Author B 使用
pub struct Teaching {
    pub snapshot: Option<TeachSnapshot>,
    pub index: usize,
    pub view: ImageView,
    pub frame: usize,
    pub zoom: f32,
    pub texture: Option<(String, Result<CachedImage, String>)>,
}

#[allow(dead_code)] // 供 Phase 2B Author B 与单元测试复用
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
}

/// 占位渲染（Phase 2B Author B 替换为完整跟做教学视图）。
pub fn render_stub(p: &JnPalette) -> AnyElement {
    let _ = fit_image;
    div()
        .size_full()
        .p_4()
        .child(jn_empty(
            "跟做教学面板",
            "Phase 2B 将在此渲染步骤列表、标注截图、操作轨迹、缩放与确认进度。",
            p,
        ))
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
