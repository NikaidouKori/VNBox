//! 无边框窗口的窗口外壳：顶部拖拽区与右上角窗口控制按钮组。

use gpui::{Div, Window, WindowControlArea, div, prelude::*, px};
use gpui_kit::assets::IconName;

use crate::ui::motion::TAP_SCALE_ICON;
use crate::ui::surfaces::{IconSurface, IconTone, button_group, icon_button};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

/// 窗口顶部的拖拽区高度。绘制在其上的控件必须 `.occlude()`。
pub const TOP_DRAG_REGION_HEIGHT: f32 = 48.;

pub fn top_drag_region() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(TOP_DRAG_REGION_HEIGHT))
        .window_control_area(WindowControlArea::Drag)
}

/// 最小化 / 最大化（还原）/ 关闭按钮组。
pub fn window_controls(window: &Window, p: &Palette) -> Div {
    let max_icon = if window.is_maximized() {
        IconName::Copy
    } else {
        IconName::Square
    };
    let button = |id: &'static str, icon, size, tone| {
        icon_button(id, icon, size, IconSurface::Group, tone, p)
    };
    button_group(p)
        .child(
            button("win-min", IconName::Minus, 16., IconTone::Default)
                .on_click(|_, window, _| window.minimize_window())
                .tap_scale(TAP_SCALE_ICON),
        )
        .child(
            button("win-max", max_icon, 13., IconTone::Default)
                .on_click(|_, window, _| window.zoom_window())
                .tap_scale(TAP_SCALE_ICON),
        )
        .child(
            button("win-close", IconName::X, 16., IconTone::Danger)
                .on_click(|_, window, _| window.remove_window())
                .tap_scale(TAP_SCALE_ICON),
        )
}
