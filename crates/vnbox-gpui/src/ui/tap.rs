//! 按压缩放反馈：按压状态保存在元素自身的 keyed state 中，视图无需追踪。

use gpui::{
    AnimationExt as _, App, Div, ElementId, IntoElement, MouseButton, RenderOnce, SpringAnimation,
    Stateful, Window, prelude::*,
};

use crate::ui::motion::SPRING_TAP;

#[derive(IntoElement)]
pub struct Tap {
    id: ElementId,
    scale: f32,
    disabled: bool,
    el: Stateful<Div>,
}

pub trait TapExt {
    /// 为可点击元素附加按压缩放（复用元素自身的 ID 保存按压状态）。
    fn tap_scale(self, scale: f32) -> Tap;
}

impl TapExt for Stateful<Div> {
    fn tap_scale(mut self, scale: f32) -> Tap {
        let id = self
            .interactivity()
            .element_id
            .clone()
            .expect("Stateful element always has an id");
        Tap {
            id,
            scale,
            disabled: false,
            el: self,
        }
    }
}

impl Tap {
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for Tap {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let pressed = *state.read(cx) && !self.disabled;
        let set = move |value: bool| {
            let state = state.clone();
            move |cx: &mut App| {
                state.update(cx, |p, cx| {
                    if *p != value {
                        *p = value;
                        cx.notify();
                    }
                })
            }
        };
        let (press, release, release_out) = (set(true), set(false), set(false));
        let scale = self.scale;
        self.el
            .when(!self.disabled, |el| {
                el.on_mouse_down(MouseButton::Left, move |_, _, cx| press(cx))
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| release(cx))
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| release_out(cx))
            .with_spring(
                self.id,
                SpringAnimation::new(SPRING_TAP).to(pressed),
                move |el, phase| el.layer_scale(phase.interpolate_clamped(1.0, scale)),
            )
    }
}
