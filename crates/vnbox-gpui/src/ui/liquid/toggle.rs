//! 液态玻璃开关控件（`LiquidToggle`），移植并适配自
//! [Kyant0/AndroidLiquidGlass](https://github.com/Kyant0/AndroidLiquidGlass)（Apache-2.0）。

use std::rc::Rc;

use gpui::{
    App, ElementId, IntoElement, MouseButton, MouseDownEvent, RenderOnce, Window, div, prelude::*,
    px,
};

use super::spring::{DampedDrag, FrameClock, THUMB_W, ThumbLens, lerp, lerp_hsla, liquid_thumb};
use super::{ChangeHandler, pointer_capture};
use crate::ui::theme::Palette;

/// 拖动 20px 走完整段行程。
const DRAG_TRAVEL: f32 = 20.;
/// 累计水平位移超过该阈值才视为拖拽（避免点击时手抖吞掉切换）。
const DRAG_THRESHOLD_PX: f32 = 3.0;

struct ToggleRuntime {
    selected: bool,
    drag: DampedDrag,
    frame_clock: FrameClock,
    drag_clock: FrameClock,
    pressing: bool,
    did_drag: bool,
    start_x: f32,
    last_x: f32,
    fraction: f32,
}

fn fraction_of(selected: bool) -> f32 {
    if selected { 1.0 } else { 0.0 }
}

impl ToggleRuntime {
    fn new(selected: bool) -> Self {
        Self {
            selected,
            drag: DampedDrag::new(fraction_of(selected), 0.0, 1.0),
            frame_clock: FrameClock::new(),
            drag_clock: FrameClock::new(),
            pressing: false,
            did_drag: false,
            start_x: 0.0,
            last_x: 0.0,
            fraction: fraction_of(selected),
        }
    }

    fn on_down(&mut self, x: f32) {
        self.pressing = true;
        self.did_drag = false;
        self.start_x = x;
        self.last_x = x;
        self.frame_clock.reset();
        self.drag_clock.reset();
        self.fraction = fraction_of(self.selected);
        self.drag.press();
    }

    fn on_move(&mut self, x: f32) {
        let dt = self.drag_clock.drag_dt();
        let dx = x - self.last_x;
        self.last_x = x;
        if (x - self.start_x).abs() > DRAG_THRESHOLD_PX {
            self.did_drag = true;
        }
        if !self.did_drag {
            return;
        }
        let delta = dx / DRAG_TRAVEL;
        self.fraction = (self.fraction + delta).clamp(0.0, 1.0);
        self.drag.update_value(self.fraction);
        self.drag.push_drag_velocity(delta, dt);
    }

    /// 松开：拖动过则按位置吸附，否则视为点击切换。返回新的选中态。
    fn on_up(&mut self) -> bool {
        self.pressing = false;
        self.selected = if self.did_drag {
            self.drag.target_value() >= 0.5
        } else {
            !self.selected
        };
        self.did_drag = false;
        self.fraction = fraction_of(self.selected);
        self.drag.update_value(self.fraction);
        self.drag.release();
        self.frame_clock.reset();
        self.selected
    }

    fn sync_external(&mut self, selected: bool) {
        if !self.pressing && self.selected != selected {
            self.selected = selected;
            self.fraction = fraction_of(selected);
            self.drag.animate_to(self.fraction);
            self.frame_clock.reset();
        }
    }
}

/// 液态玻璃开关（64×28，支持点击与拖拽切换、按压膨胀与速度拉伸）。
#[derive(IntoElement)]
pub struct LiquidToggle {
    id: ElementId,
    checked: bool,
    on_change: Option<ChangeHandler<bool>>,
}

impl LiquidToggle {
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            on_change: None,
        }
    }

    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for LiquidToggle {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::get(cx);
        let state =
            window.use_keyed_state(self.id.clone(), cx, |_, _| ToggleRuntime::new(self.checked));
        let (progress, press, scale, pressing, animating) = state.update(cx, |rt, _| {
            rt.sync_external(self.checked);
            let animating = rt.drag.step(rt.frame_clock.frame_dt());
            (
                rt.drag.progress(),
                rt.drag.press_amount(),
                rt.drag.effective_scale(14.0),
                rt.pressing,
                animating,
            )
        });
        if animating {
            window.request_animation_frame();
        }

        let center_x = lerp(2.0 + THUMB_W * 0.5, 22.0 + THUMB_W * 0.5, progress);
        let thumb = liquid_thumb(
            center_x,
            scale,
            press,
            0.22,
            ThumbLens {
                height: 6.,
                amount: 12.,
                zoom: 0.8,
                dispersion: 0.5,
                vibrancy: 1.45,
            },
        );

        let (state_move, state_up, state_down) = (state.clone(), state.clone(), state);
        let on_change = self.on_change;
        let tracker = pointer_capture(
            pressing,
            |_, _, _| {},
            move |event, window, cx| {
                let moved = state_move.update(cx, |rt, cx| {
                    rt.pressing.then(|| {
                        rt.on_move(event.position.x.as_f32());
                        cx.notify();
                    })
                });
                if moved.is_some() {
                    window.refresh();
                }
            },
            move |_, window, cx| {
                let changed = state_up.update(cx, |rt, cx| {
                    if !rt.pressing {
                        return None;
                    }
                    let prev = rt.selected;
                    let next = rt.on_up();
                    cx.notify();
                    (next != prev).then_some(next)
                });
                window.refresh();
                if let Some(next) = changed
                    && let Some(cb) = &on_change
                {
                    cb(&next, window, cx);
                }
            },
        );

        div()
            .id(self.id)
            .relative()
            .w(px(64.))
            .h(px(28.))
            .flex_shrink_0()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    state_down.update(cx, |rt, cx| {
                        rt.on_down(event.position.x.as_f32());
                        cx.notify();
                    });
                    window.refresh();
                },
            )
            .child(div().size_full().rounded_full().bg(lerp_hsla(
                p.toggle_track,
                p.toggle_accent,
                progress,
            )))
            .child(thumb)
            .child(tracker)
    }
}
