//! 模态弹窗的遮罩层与面板出入场动画。

use gpui::{
    AnimationExt as _, AnyElement, App, Div, ElementId, IntoElement, MouseButton, MouseDownEvent,
    SpringAnimation, Stateful, Styled, Window, deferred, div, point, prelude::*, px,
};

use crate::ui::motion::{SPRING_CONTROL, SPRING_SECTION};
use crate::ui::theme::Palette;

/// 面板入场：渐显 + 自 `from_scale` 放大 + 自下方 `from_y` 上移。
pub fn pop_in<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    open: bool,
    from_scale: f32,
    from_y: f32,
) -> impl IntoElement {
    el.with_spring(
        id,
        SpringAnimation::new(SPRING_SECTION).to(open).from(false),
        move |el, phase| {
            let t = phase.clamp(0.0..=1.0);
            el.opacity(t.0)
                .layer_scale(t.interpolate(from_scale, 1.0))
                .layer_translate(point(px(0.), t.interpolate(px(from_y), px(0.))))
        },
    )
}

/// 全屏遮罩模态层：遮罩随 `open` 渐显渐隐，子元素居中；打开时拦截下层鼠标事件，按下遮罩触发 `on_dismiss`。
/// `build` 用于追加内边距、额外监听与面板本身。
pub fn modal_layer(
    id: &'static str,
    open: bool,
    priority: usize,
    p: &Palette,
    on_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    build: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> AnyElement {
    let scrim = p.scrim;
    let layer = div()
        .id(id)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .when(open, |el| {
            el.occlude().on_mouse_down(MouseButton::Left, on_dismiss)
        });
    deferred(build(layer).with_spring(
        ElementId::Name(format!("{id}-scrim").into()),
        SpringAnimation::new(SPRING_CONTROL).to(open).from(false),
        move |el, phase| el.bg(scrim.opacity(scrim.a * phase.clamp(0.0..=1.0).0)),
    ))
    .with_priority(priority)
    .into_any_element()
}

/// 阻止鼠标按下事件冒泡到遮罩层（面板内部点击不应关闭弹窗）。
pub fn stop_mouse(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}
