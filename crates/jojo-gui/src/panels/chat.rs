//! 会话面板与审批弹窗占位 stub（Phase 2B Author A 实现）。

use gpui::{AnyElement, IntoElement, ParentElement as _, Styled as _, div};

use crate::components::jn_empty;
use crate::theme::JnPalette;

/// 渲染会话流 + 输入框占位视图。
pub fn render_stub(p: &JnPalette) -> AnyElement {
    div()
        .size_full()
        .p_4()
        .child(jn_empty(
            "会话面板",
            "Phase 2B 将在此渲染流式消息、工具卡片、审批弹窗与多行输入框。",
            p,
        ))
        .into_any_element()
}
