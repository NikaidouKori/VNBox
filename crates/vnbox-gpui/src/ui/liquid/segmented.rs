use std::rc::Rc;

use crate::ui::icon::Icon;
use gpui::{
    App, BoxShadow, ElementId, FontWeight, Hsla, IntoElement, LiquidGlass, MouseButton,
    MouseDownEvent, RenderOnce, SharedString, Window, div, hsla, prelude::*, px, relative,
};
use gpui_kit::assets::IconName;

use super::spring::{DampedDrag, FrameClock};
use super::{ChangeHandler, pointer_capture};
use crate::ui::theme::Palette;

const TRACK_PADDING: f32 = 4.0;
const TRACK_HEIGHT: f32 = 36.0;
const THUMB_HEIGHT: f32 = 28.0;
const PRESS_SCALE_X: f32 = 1.06;
const PRESS_SCALE_Y: f32 = 1.32;
const VELOCITY_DIVISOR: f32 = 14.0;
const MAX_VELOCITY_DEFORM: f32 = 0.08;

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn index_to_progress(index: usize, count: usize) -> f32 {
    if count > 1 {
        (index.min(count - 1) as f32) / ((count - 1) as f32)
    } else {
        0.0
    }
}

/// 分段轨道内的水滴宽度与可移动行程。
fn measure_segments(track_width: f32, count: usize) -> (f32, f32, f32) {
    let inner_w = (track_width - TRACK_PADDING * 2.0).max(1.0);
    let thumb_w = inner_w / count.max(1) as f32;
    let travel = (inner_w - thumb_w).max(0.0);
    (inner_w, thumb_w, travel)
}

struct SegmentedRuntime {
    active: usize,
    count: usize,
    drag: DampedDrag,
    frame_clock: FrameClock,
    drag_clock: FrameClock,
    track_left: f32,
    track_width: f32,
    measured: bool,
    pressing: bool,
    did_drag: bool,
    start_x: f32,
    last_x: f32,
    grab_offset_px: f32,
    velocity_px_per_sec: f32,
}

impl SegmentedRuntime {
    fn new(active: usize, count: usize) -> Self {
        let count = count.max(1);
        let active = active.min(count - 1);
        Self {
            active,
            count,
            drag: DampedDrag::new(index_to_progress(active, count), 0.0, 1.0)
                .with_press_scale(PRESS_SCALE_X, PRESS_SCALE_Y),
            frame_clock: FrameClock::new(),
            drag_clock: FrameClock::new(),
            track_left: 0.0,
            track_width: 240.0,
            measured: false,
            pressing: false,
            did_drag: false,
            start_x: 0.0,
            last_x: 0.0,
            grab_offset_px: 0.0,
            velocity_px_per_sec: 0.0,
        }
    }

    fn sync_external(&mut self, active: usize, count: usize) {
        let count = count.max(1);
        let active = active.min(count - 1);
        let count_changed = self.count != count;
        self.count = count;
        if !self.pressing && (self.active != active || count_changed) {
            self.active = active;
            let target = index_to_progress(active, count);
            if count_changed {
                self.drag.update_value(target);
            } else {
                self.drag.animate_to(target);
            }
            self.frame_clock.reset();
        }
    }

    fn pointer_to_progress(&self, x: f32) -> f32 {
        if self.count <= 1 {
            return 0.0;
        }
        let (_, thumb_w, travel) = measure_segments(self.track_width, self.count);
        if travel <= 0.5 {
            return 0.0;
        }
        let thumb_center_rel = x - self.grab_offset_px - self.track_left;
        ((thumb_center_rel - TRACK_PADDING - thumb_w * 0.5) / travel).clamp(0.0, 1.0)
    }

    fn x_to_segment_index(&self, x: f32) -> usize {
        if self.count <= 1 {
            return 0;
        }
        let (inner_w, _, _) = measure_segments(self.track_width, self.count);
        let frac = ((x - self.track_left - TRACK_PADDING) / inner_w).clamp(0.0, 1.0);
        ((frac * self.count as f32).floor() as usize).min(self.count - 1)
    }

    fn on_down(&mut self, x: f32) {
        let (_, thumb_w, travel) = measure_segments(self.track_width, self.count);
        let thumb_left = self.track_left + TRACK_PADDING + self.drag.progress() * travel;
        let thumb_right = thumb_left + thumb_w;
        let is_inside_thumb = x >= thumb_left - 4.0 && x <= thumb_right + 4.0;
        let thumb_center = (thumb_left + thumb_right) * 0.5;

        self.pressing = true;
        self.did_drag = false;
        self.start_x = x;
        self.last_x = x;
        self.grab_offset_px = if is_inside_thumb {
            x - thumb_center
        } else {
            0.0
        };
        self.velocity_px_per_sec = 0.0;
        self.frame_clock.reset();
        self.drag_clock.reset();
        self.drag.press();

        if !is_inside_thumb && self.count > 1 {
            let target_ix = self.x_to_segment_index(x);
            self.drag
                .update_value(index_to_progress(target_ix, self.count));
        }
    }

    fn on_move(&mut self, x: f32) {
        let dt = self.drag_clock.drag_dt();
        let inst_vel = (x - self.last_x) / dt;
        self.velocity_px_per_sec = self.velocity_px_per_sec * 0.4 + inst_vel * 0.6;
        self.last_x = x;

        if (x - self.start_x).abs() > 2.0 {
            self.did_drag = true;
        }
        if self.did_drag && self.count > 1 {
            let next = self.pointer_to_progress(x);
            self.drag.update_value(next);
        }
    }

    /// 松开：拖拽过则结合水平惯性投射吸附到最近分段，否则选中点击所在分段。
    fn on_up(&mut self, x: f32) -> Option<usize> {
        self.pressing = false;
        if self.count <= 1 {
            self.drag.update_value(0.0);
            self.drag.release();
            self.frame_clock.reset();
            return None;
        }

        let target_index = if self.did_drag {
            let (_, _, travel) = measure_segments(self.track_width, self.count);
            let projected_delta = if travel > 0.5 {
                (self.velocity_px_per_sec * 0.06) / travel
            } else {
                0.0
            };
            let projected = (self.drag.progress() + projected_delta).clamp(0.0, 1.0);
            ((projected * (self.count - 1) as f32).round() as usize).min(self.count - 1)
        } else {
            self.x_to_segment_index(x)
        };

        self.did_drag = false;
        let prev = self.active;
        self.active = target_index;
        self.drag
            .update_value(index_to_progress(target_index, self.count));
        self.drag.release();
        self.frame_clock.reset();
        (target_index != prev).then_some(target_index)
    }
}

/// 分段选择器的单个选项：支持纯文本，或附加图标与数字徽章。
pub struct SegmentedItem {
    label: SharedString,
    icon: Option<IconName>,
    badge: usize,
}

impl SegmentedItem {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            badge: 0,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn badge(mut self, count: usize) -> Self {
        self.badge = count;
        self
    }
}

impl<S: Into<SharedString>> From<S> for SegmentedItem {
    fn from(label: S) -> Self {
        Self::new(label)
    }
}

/// 液态玻璃分段选择器：
/// 静止时为柔和选中胶囊，按压与拖拽时切换为覆盖在标签文字上方的 `.liquid_glass()` 透镜，
/// 支持跟手拖拽、松手惯性吸附、按压膨胀与速度拉伸。
#[derive(IntoElement)]
pub struct SegmentedControl {
    id: ElementId,
    items: Vec<SegmentedItem>,
    active: usize,
    on_change: Option<ChangeHandler<usize>>,
}

impl SegmentedControl {
    pub fn new(
        id: impl Into<ElementId>,
        items: impl IntoIterator<Item = impl Into<SegmentedItem>>,
        active: usize,
    ) -> Self {
        Self {
            id: id.into(),
            items: items.into_iter().map(Into::into).collect(),
            active,
            on_change: None,
        }
    }

    pub fn on_change(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for SegmentedControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::get(cx);
        let count = self.items.len().max(1);
        let active = self.active.min(count - 1);

        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| {
            SegmentedRuntime::new(active, count)
        });
        let (progress, press, (sx, sy), track_width, measured, pressing, animating) =
            state.update(cx, |rt, _| {
                rt.sync_external(active, count);
                let animating = rt.drag.step_with_value_velocity(rt.frame_clock.frame_dt());
                (
                    rt.drag.progress(),
                    rt.drag.press_amount(),
                    rt.drag
                        .effective_scale_symmetric(VELOCITY_DIVISOR, MAX_VELOCITY_DEFORM),
                    rt.track_width,
                    rt.measured,
                    rt.pressing,
                    animating,
                )
            });
        if animating {
            window.request_animation_frame();
        }

        let (_, thumb_w, travel) = measure_segments(track_width, count);
        let scaled_w = thumb_w * sx;
        let scaled_h = THUMB_HEIGHT * sy;
        let center_x = TRACK_PADDING + progress * travel + thumb_w * 0.5;
        let center_y = TRACK_HEIGHT * 0.5;
        let thumb_left = center_x - scaled_w * 0.5;
        let thumb_top = center_y - scaled_h * 0.5;

        // 常态胶囊（绘制在标签下方，按压时平滑淡出为透明透镜）
        let resting_opacity = (1.0 - press * 1.15).clamp(0.0, 1.0);
        let resting_pill = (resting_opacity > 0.005).then(|| {
            let resting_shadow: Vec<BoxShadow> = p
                .shadow()
                .into_iter()
                .map(|mut s| {
                    s.color = s.color.opacity(s.color.a * resting_opacity);
                    s
                })
                .collect();
            let base = div()
                .rounded_full()
                .bg(p
                    .segment_active
                    .opacity(p.segment_active.a * resting_opacity))
                .shadow(resting_shadow);

            if measured {
                base.absolute()
                    .left(px(thumb_left))
                    .top(px(thumb_top))
                    .w(px(scaled_w))
                    .h(px(scaled_h))
                    .into_any_element()
            } else {
                // 首帧尚未完成 prepaint 测量时使用百分比定位，避免尺寸跳动
                let count_f = count as f32;
                let offset = progress * (count_f - 1.0) / count_f;
                div()
                    .absolute()
                    .inset_0()
                    .p_1()
                    .child(
                        div().relative().size_full().child(
                            base.absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(offset))
                                .w(relative(1.0 / count_f)),
                        ),
                    )
                    .into_any_element()
            }
        });

        // 按压/滑动时的液态玻璃透镜（绘制在标签上方，实时折射并放大下方文字）
        let glass_lens = (press > 0.004 && measured).then(|| {
            let lens_alpha = smoothstep(0.0, 0.65, press);
            let refract_ease = smoothstep(0.0, 0.55, press);
            let min_dim = scaled_w.min(scaled_h);
            let raw_refract_h: f32 = 7.0;
            let eff_refract_h = raw_refract_h.min(min_dim * 0.24);
            let eff_refract_amount = 8.0 * (eff_refract_h / raw_refract_h) * refract_ease;
            let tint_alpha = if p.dark { 0.12 } else { 0.26 };
            let shadow_alpha = if p.dark { 0.34 } else { 0.16 };

            div()
                .absolute()
                .left(px(thumb_left))
                .top(px(thumb_top))
                .w(px(scaled_w))
                .h(px(scaled_h))
                .rounded_full()
                .bg(Hsla::white().opacity(tint_alpha * lens_alpha))
                .shadow(vec![
                    BoxShadow::new(px(0.), px(4.), hsla(0., 0., 0., shadow_alpha * lens_alpha))
                        .blur_radius(px(12.)),
                ])
                .liquid_glass(
                    LiquidGlass::default()
                        .refraction_height(px(eff_refract_h * refract_ease))
                        .refraction_amount(px(eff_refract_amount))
                        .chromatic_aberration(0.55 * lens_alpha)
                        .vibrancy(1.3)
                        .highlight_intensity(0.0)
                        .highlight_width(px(0.)),
                )
        });

        let options = self.items.into_iter().enumerate().map(|(ix, item)| {
            let is_active = ix == active;
            let has_decoration = item.icon.is_some() || item.badge > 0;
            div()
                .flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded_full()
                .text_size(if has_decoration { px(12.5) } else { px(13.) })
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_active { p.ink } else { p.ink_secondary })
                .when_some(item.icon, |el, icon| {
                    el.child(Icon::new(icon).size(px(14.)))
                })
                .child(item.label)
                .when(item.badge > 0, |el| {
                    el.child(
                        div()
                            .flex()
                            .h(px(16.))
                            .min_w(px(16.))
                            .px_1()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(p.accent_subtle)
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.accent_ink)
                            .child(item.badge.to_string()),
                    )
                })
        });

        let on_change = self.on_change;
        let (state_measure, state_move, state_up, state_down) =
            (state.clone(), state.clone(), state.clone(), state);
        let sensor = pointer_capture(
            pressing,
            move |bounds, window, cx| {
                let width = bounds.size.width.as_f32().max(40.0);
                let left = bounds.origin.x.as_f32();
                let needs_refresh = state_measure.update(cx, |rt, _| {
                    let changed = !rt.measured || (rt.track_width - width).abs() > 0.5;
                    rt.track_left = left;
                    rt.track_width = width;
                    rt.measured = true;
                    changed
                });
                if needs_refresh {
                    window.request_animation_frame();
                }
            },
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
            move |position, window, cx| {
                let changed = state_up.update(cx, |rt, cx| {
                    if !rt.pressing {
                        return None;
                    }
                    let next = rt.on_up(position.x.as_f32());
                    cx.notify();
                    next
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
            .w_full()
            .h(px(TRACK_HEIGHT))
            .rounded_full()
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
            // 1. 凹陷轨道底色
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .bg(p.segment_track),
            )
            // 2. 常态选中胶囊（在标签下方）
            .children(resting_pill)
            // 3. 标签文字层
            .child(div().relative().flex().size_full().p_1().children(options))
            // 4. 按压/拖拽时的液态玻璃透镜（覆盖在标签上方以折射文字）
            .children(glass_lens)
            // 5. 透明测量与窗口级拖拽捕获层
            .child(sensor)
    }
}
