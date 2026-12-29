//! 设置面板占位 stub（Phase 2B Author D 实现）。

use gpui::{AnyElement, IntoElement, ParentElement as _, Styled as _, div};

use crate::components::jn_empty;
use crate::theme::JnPalette;

pub fn render_stub(p: &JnPalette) -> AnyElement {
    div()
        .size_full()
        .p_4()
        .child(jn_empty(
            "设置面板",
            "Phase 2B 将在此渲染外观切换、模型与工作区参数及重载配置按钮。",
            p,
        ))
        .into_any_element()
}
