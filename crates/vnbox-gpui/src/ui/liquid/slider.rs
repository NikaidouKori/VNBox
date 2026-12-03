//! 液态玻璃滑块控件（`LiquidSlider`），移植并适配自
//! [Kyant0/AndroidLiquidGlass](https://github.com/Kyant0/AndroidLiquidGlass)（Apache-2.0）。

use std::rc::Rc;

use gpui::{
    App, ElementId, IntoElement, MouseButton, MouseDownEvent, RenderOnce, Window, div, prelude::*,
    px, relative,
};

use super::spring::{DampedDrag, FrameClock, THUMB_W, ThumbLens, liquid_thumb};
use super::{ChangeHandler, pointer_capture};
use crate::ui::theme::Palette;

/// 点击位置距滑块头超过该距离时视为轨道点击，直接跃迁到点击处。
const TRACK_JUMP_DISTANCE: f32 = 24.;

#[derive(Clone, Copy)]
struct Range {
    min: f32,
    max: f32,
    step: Option<f32>,
}

impl Range {
    fn quantize(self, raw: f32) -> f32 {
        let clamped = raw.clamp(self.min, self.max);
        match self.step {
            Some(s) if s > 1e-6 => {
                (self.min + ((clamped - self.min) / s).round() * s).clamp(self.min, self.max)
            }
            _ => clamped,
        }
    }
}

struct SliderRuntime {
    drag: DampedDrag,
    frame_clock: FrameClock,
    drag_clock: FrameClock,
    track_left: f32,
    track_width: f32,
    pressing: bool,
    last_x: f32,
    /// 未量化的跟手数值。
    raw_value: f32,
    /// 最近一次向外回调的量化值，也用于识别外部数值变化。
    emitted_value: f32,
}

impl SliderRuntime {
    fn new(initial: f32, min: f32, max: f32) -> Self {
        let clamped = initial.clamp(min, max);
        Self {
            drag: DampedDrag::new(clamped, min, max),
            frame_clock: FrameClock::new(),
            drag_clock: FrameClock::new(),
            track_left: 0.0,
            track_width: 220.0,
            pressing: false,
            last_x: 0.0,
            raw_value: clamped,
            emitted_value: clamped,
        }
    }

    fn sync_external(&mut self, value: f32, range: Range) {
        if (self.drag.min - range.min).abs() > 1e-6 || (self.drag.max - range.max).abs() > 1e-6 {
            self.drag.set_bounds(range.min, range.max);
        }
        let clamped = value.clamp(range.min, range.max);
        if !self.pressing && (clamped - self.emitted_value).abs() > 1e-4 {
            self.emitted_value = clamped;
            self.raw_value = clamped;
            self.drag.animate_to(clamped);
            self.frame_clock.reset();
        }
    }

    /// 量化后的值发生变化时记录并返回，供外部回调。
    fn emit(&mut self, range: Range) -> Option<f32> {
        let q = range.quantize(self.raw_value);
        ((q - self.emitted_value).abs() > 1e-5).then(|| {
            self.emitted_value = q;
            q
        })
    }

    fn thumb_center(&self, progress: f32) -> f32 {
        let min_cx = THUMB_W * 0.25;
        (self.track_width * progress).clamp(min_cx, (self.track_width - min_cx).max(min_cx))
    }

    fn on_down(&mut self, x: f32, range: Range) -> Option<f32> {
        self.pressing = true;
        self.last_x = x;
        self.frame_clock.reset();
        self.drag_clock.reset();
        self.drag.press();

        let thumb_x = self.track_left + self.thumb_center(self.drag.progress());
        if (x - thumb_x).abs() <= TRACK_JUMP_DISTANCE {
            return None;
        }
        let frac = ((x - self.track_left) / self.track_width.max(1.0)).clamp(0.0, 1.0);
        self.raw_value = range.quantize(range.min + (range.max - range.min) * frac);
        self.drag.update_value(self.raw_value);
        self.emit(range)
    }

    fn on_move(&mut self, x: f32, range: Range) -> Option<f32> {
        let dt = self.drag_clock.drag_dt();
        let norm_delta = (x - self.last_x) / self.track_width.max(1.0);
        self.last_x = x;
        self.raw_value =
            (self.raw_value + (range.max - range.min) * norm_delta).clamp(range.min, range.max);
        self.drag.update_value(self.raw_value);
        self.drag.push_drag_velocity(norm_delta, dt);
        self.emit(range)
    }

    fn on_up(&mut self) {
        self.pressing = false;
        self.raw_value = self.emitted_value;
        self.drag.update_value(self.emitted_value);
        self.drag.release();
        self.frame_clock.reset();
    }
}

/// 液态玻璃滑块（支持轨道点击跃迁、1:1 跟手拖拽、速度形变与液态玻璃折射）。
#[derive(IntoElement)]
pub struct LiquidSlider {
    id: ElementId,
    value: f32,
    range: Range,
    on_change: Option<ChangeHandler<f32>>,
}

impl LiquidSlider {
    pub fn new(id: impl Into<ElementId>, value: f32, min: f32, max: f32) -> Self {
        Self {
            id: id.into(),
            value,
            range: Range {
                min,
                max,
                step: None,
            },
            on_change: None,
        }
    }

    pub fn step(mut self, step: f32) -> Self {
        self.range.step = Some(step);
        self
    }

    pub fn on_change(mut self, handler: impl Fn(&f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for LiquidSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::get(cx);
        let range = self.range;
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| {
            SliderRuntime::new(self.value, range.min, range.max)
        });
        let (progress, press, scale, thumb_x, pressing, animating) = state.update(cx, |rt, _| {
            rt.sync_external(self.value, range);
            let animating = rt.drag.step(rt.frame_clock.frame_dt());
            let progress = rt.drag.progress();
            (
                progress,
                rt.drag.press_amount(),
                rt.drag.effective_scale(10.0),
                rt.thumb_center(progress),
                rt.pressing,
                animating,
            )
        });
        if animating {
            window.request_animation_frame();
        }

        let thumb = liquid_thumb(
            thumb_x,
            scale,
            press,
            0.25,
            ThumbLens {
                height: 10.,
                amount: 14.,
                zoom: 1.08,
                dispersion: -0.4,
                vibrancy: 1.5,
            },
        );

        let on_change = self.on_change;
        let emit = move |value: Option<f32>, window: &mut Window, cx: &mut App| {
            if let Some(v) = value
                && let Some(cb) = &on_change
            {
                cb(&v, window, cx);
            }
        };
        let emit_move = emit.clone();

        let (state_measure, state_move, state_up, state_down) =
            (state.clone(), state.clone(), state.clone(), state);
        let sensor = pointer_capture(
            pressing,
            move |bounds, window, cx| {
                let width = bounds.size.width.as_f32().max(40.0);
                let resized = state_measure.update(cx, |rt, _| {
                    let resized = (rt.track_width - width).abs() > 0.5;
                    rt.track_left = bounds.origin.x.as_f32();
                    rt.track_width = width;
                    resized
                });
                if resized {
                    window.request_animation_frame();
                }
            },
            move |event, window, cx| {
                let moved = state_move.update(cx, |rt, cx| {
                    rt.pressing.then(|| {
                        cx.notify();
                        rt.on_move(event.position.x.as_f32(), range)
                    })
                });
                if let Some(emitted) = moved {
                    window.refresh();
                    emit_move(emitted, window, cx);
                }
            },
            move |_, window, cx| {
                state_up.update(cx, |rt, cx| {
                    if rt.pressing {
                        rt.on_up();
                        cx.notify();
                    }
                });
                window.refresh();
            },
        );

        div()
            .id(self.id)
            .relative()
            .w_full()
            .h(px(28.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let emitted = state_down.update(cx, |rt, cx| {
                        cx.notify();
                        rt.on_down(event.position.x.as_f32(), range)
                    });
                    window.refresh();
                    emit(emitted, window, cx);
                },
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(6.))
                    .rounded_full()
                    .bg(p.toggle_track)
                    .child(
                        div()
                            .h_full()
                            .w(relative(progress))
                            .rounded_full()
                            .bg(p.slider_accent),
                    ),
            )
            .child(thumb)
            .child(sensor)
    }
}
