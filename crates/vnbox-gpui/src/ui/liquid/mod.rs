//! 液态玻璃开关、滑块与分段选择器（移植并适配自
//! [Kyant0/AndroidLiquidGlass](https://github.com/Kyant0/AndroidLiquidGlass)，Apache-2.0）：
//! 阻尼弹簧物理、按压膨胀、速度挤压拉伸与实时 GPUI `.liquid_glass()` 透镜折射。

mod segmented;
mod slider;
mod spring;
mod toggle;

use std::rc::Rc;

use gpui::{
    App, Bounds, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, Styled,
    Window, canvas,
};

pub use self::segmented::{SegmentedControl, SegmentedItem};
pub use self::slider::LiquidSlider;
pub use self::toggle::LiquidToggle;

type ChangeHandler<T> = Rc<dyn Fn(&T, &mut Window, &mut App)>;

/// 覆盖控件的透明画布：`measure` 在 prepaint 阶段拿到控件边界；
/// `active` 时在窗口级监听鼠标移动 / 左键松开，使拖拽在指针离开控件后仍能继续。
/// 若指针在窗口外松开左键后重新移回，`MouseMoveEvent` 检测到左键未按下也会自动触发释放。
fn pointer_capture(
    active: bool,
    measure: impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static,
    on_move: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    on_up: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(measure, move |_, _, window, _| {
        if !active {
            return;
        }
        let on_up = Rc::new(on_up);
        let on_up_fallback = on_up.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if !phase.bubble() {
                return;
            }
            if event.pressed_button != Some(MouseButton::Left) {
                on_up_fallback(event.position, window, cx);
            } else {
                on_move(event, window, cx);
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase.bubble() && event.button == MouseButton::Left {
                on_up(event.position, window, cx);
            }
        });
    })
    .absolute()
    .inset_0()
}
