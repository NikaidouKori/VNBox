//! 移植并适配自 [Kyant0/AndroidLiquidGlass](https://github.com/Kyant0/AndroidLiquidGlass)（Apache-2.0）
//! 的阻尼拖拽弹簧物理，以及开关 / 滑块共用的液态玻璃滑块头。

use std::time::Instant;

use gpui::{BoxShadow, Div, Hsla, LiquidGlass, Styled, div, hsla, prelude::*, px};

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn lerp_hsla(a: Hsla, b: Hsla, t: f32) -> Hsla {
    hsla(
        lerp(a.h, b.h, t),
        lerp(a.s, b.s, t),
        lerp(a.l, b.l, t),
        lerp(a.a, b.a, t),
    )
}

/// 记录上一帧时间并返回本帧步长（秒），用于逐帧推进弹簧。
#[derive(Clone, Copy)]
pub struct FrameClock(Instant);

impl FrameClock {
    pub fn new() -> Self {
        Self(Instant::now())
    }

    pub fn reset(&mut self) {
        self.0 = Instant::now();
    }

    /// 距上次调用的秒数。
    pub fn tick(&mut self) -> f32 {
        let now = Instant::now();
        let dt = now.duration_since(self.0).as_secs_f32();
        self.0 = now;
        dt
    }

    /// 渲染帧步长（上限 50ms，避免卡顿后弹簧跳变）。
    pub fn frame_dt(&mut self) -> f32 {
        self.tick().min(0.05)
    }

    /// 拖拽事件间隔（下限 1/120s，避免高频事件导致速度爆炸）。
    pub fn drag_dt(&mut self) -> f32 {
        self.tick().max(1.0 / 120.0)
    }
}

/// 匹配 Compose `spring(dampingRatio, stiffness)` 的欠阻尼/临界阻尼弹簧。
#[derive(Clone, Debug)]
struct Spring {
    value: f32,
    target: f32,
    velocity: f32,
    damping_ratio: f32,
    stiffness: f32,
    threshold: f32,
}

impl Spring {
    fn new(initial: f32, damping_ratio: f32, stiffness: f32, threshold: f32) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            damping_ratio,
            stiffness,
            threshold,
        }
    }

    fn is_settled(&self) -> bool {
        (self.value - self.target).abs() <= self.threshold
            && self.velocity.abs() <= self.threshold * 10.0
    }

    /// 推进一帧，返回是否仍在运动。
    fn step(&mut self, dt: f32) -> bool {
        if !self.is_settled() {
            const SUBSTEPS: usize = 4;
            let h = dt.clamp(0.0, 0.05) / SUBSTEPS as f32;
            let c = 2.0 * self.damping_ratio * self.stiffness.sqrt();
            for _ in 0..SUBSTEPS {
                let force = -self.stiffness * (self.value - self.target) - c * self.velocity;
                self.velocity += force * h;
                self.value += self.velocity * h;
            }
        }
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

/// 移植自 `AndroidLiquidGlass` 的 `DampedDragAnimation`：数值弹簧 + 按压膨胀 + 速度挤压拉伸。
#[derive(Clone, Debug)]
pub struct DampedDrag {
    pub min: f32,
    pub max: f32,
    press_scale: (f32, f32),
    value: Spring,
    drag_velocity: Spring,
    press_progress: Spring,
    scale_x: Spring,
    scale_y: Spring,
    pending_release: bool,
}

const PRESSED_SCALE: f32 = 1.5;

impl DampedDrag {
    pub fn new(initial: f32, min: f32, max: f32) -> Self {
        let span = (max - min).abs().max(1e-4);
        Self {
            min,
            max,
            press_scale: (PRESSED_SCALE, PRESSED_SCALE),
            value: Spring::new(initial.clamp(min, max), 1.0, 1000.0, span * 0.001),
            drag_velocity: Spring::new(0.0, 0.5, 300.0, 0.01),
            press_progress: Spring::new(0.0, 1.0, 1000.0, 0.001),
            scale_x: Spring::new(1.0, 0.6, 250.0, 0.001),
            scale_y: Spring::new(1.0, 0.7, 250.0, 0.001),
            pending_release: false,
        }
    }

    pub fn with_press_scale(mut self, sx: f32, sy: f32) -> Self {
        self.press_scale = (sx, sy);
        self
    }

    pub fn set_bounds(&mut self, min: f32, max: f32) {
        self.min = min;
        self.max = max;
        self.value.threshold = (max - min).abs().max(1e-4) * 0.001;
        self.value.value = self.value.value.clamp(min, max);
        self.value.target = self.value.target.clamp(min, max);
    }

    pub fn progress(&self) -> f32 {
        ((self.value.value - self.min) / (self.max - self.min).max(1e-4)).clamp(0.0, 1.0)
    }

    pub fn press_amount(&self) -> f32 {
        self.press_progress.value
    }

    pub fn target_value(&self) -> f32 {
        self.value.target
    }

    pub fn press(&mut self) {
        self.pending_release = false;
        self.press_progress.target = 1.0;
        self.scale_x.target = self.press_scale.0;
        self.scale_y.target = self.press_scale.1;
    }

    pub fn release(&mut self) {
        self.pending_release = true;
        self.drag_velocity.target = 0.0;
    }

    pub fn update_value(&mut self, target: f32) {
        self.value.target = target.clamp(self.min, self.max);
    }

    /// 外部数值变化时播放一次完整的「按下 → 移动 → 松开」动画。
    pub fn animate_to(&mut self, target: f32) {
        self.press();
        self.update_value(target);
        self.release();
    }

    pub fn push_drag_velocity(&mut self, normalized_delta: f32, dt: f32) {
        if dt > 1e-4 {
            self.drag_velocity.target = (normalized_delta / dt).clamp(-20.0, 20.0);
        }
    }

    /// 推进一帧，返回是否仍有动画进行中。
    pub fn step(&mut self, dt: f32) -> bool {
        let mut active = self.value.step(dt);
        active |= self.drag_velocity.step(dt);

        if self.pending_release {
            let threshold = (self.max - self.min).abs() * 0.025;
            if (self.value.value - self.value.target).abs() <= threshold {
                self.pending_release = false;
                self.press_progress.target = 0.0;
                self.scale_x.target = 1.0;
                self.scale_y.target = 1.0;
            } else {
                active = true;
            }
        }

        active |= self.press_progress.step(dt);
        active |= self.scale_x.step(dt);
        active |= self.scale_y.step(dt);
        active
    }

    /// 以位置弹簧自身的瞬时速度驱动速度形变并推进一帧。
    pub fn step_with_value_velocity(&mut self, dt: f32) -> bool {
        self.drag_velocity.target = self.value.velocity.clamp(-20.0, 20.0);
        self.step(dt)
    }

    /// 叠加拖拽速度形变后的 `(scale_x, scale_y)`。
    pub fn effective_scale(&self, velocity_divisor: f32) -> (f32, f32) {
        let v = self.drag_velocity.value / velocity_divisor;
        let sx = self.scale_x.value / (1.0 - (v * 0.75).clamp(-0.2, 0.2));
        let sy = self.scale_y.value * (1.0 - (v * 0.25).clamp(-0.2, 0.2));
        (sx, sy)
    }

    /// 双向对称的速度形变：无论左右移动均沿运动方向拉伸。
    pub fn effective_scale_symmetric(&self, velocity_divisor: f32, max_deform: f32) -> (f32, f32) {
        let v = self.drag_velocity.value.abs() / velocity_divisor;
        let sx = self.scale_x.value / (1.0 - (v * 0.75).clamp(0.0, max_deform));
        let sy = self.scale_y.value * (1.0 - (v * 0.25).clamp(0.0, max_deform));
        (sx, sy)
    }
}

pub const THUMB_W: f32 = 40.;
pub const THUMB_H: f32 = 24.;
/// 控件高度的一半：滑块头垂直居中位置。
pub const THUMB_CENTER_Y: f32 = 14.;

/// 按压时的液态玻璃透镜参数。
pub struct ThumbLens {
    pub height: f32,
    pub amount: f32,
    pub zoom: f32,
    pub dispersion: f32,
    pub vibrancy: f32,
}

/// 以 `center_x` 为中心绘制滑块头：常态为白色药丸，按压时逐渐透明并切换为液态玻璃透镜。
pub fn liquid_thumb(
    center_x: f32,
    (sx, sy): (f32, f32),
    press: f32,
    shadow_alpha: f32,
    lens: ThumbLens,
) -> Div {
    let (w, h) = (THUMB_W * sx, THUMB_H * sy);
    let thumb = div()
        .absolute()
        .left(px(center_x - w * 0.5))
        .top(px(THUMB_CENTER_Y - h * 0.5))
        .w(px(w))
        .h(px(h))
        .rounded_full()
        .bg(Hsla::white().opacity((1.0 - press).clamp(0.08, 1.0)))
        .shadow(vec![
            BoxShadow::new(px(0.), px(2.), hsla(0., 0., 0., shadow_alpha)).blur_radius(px(6.)),
        ]);
    if press <= 0.01 {
        return thumb;
    }
    let blur = 6.0 * (1.0 - press);
    thumb
        .when(blur > 0.2, |el| el.backdrop_blur(px(blur)))
        .liquid_glass(
            LiquidGlass::default()
                .refraction_height(px(lens.height * press))
                .refraction_amount(px(lens.amount * press))
                .zoom(lerp(1.0, lens.zoom, press))
                .chromatic_aberration(lens.dispersion * press)
                .vibrancy(lens.vibrancy)
                .highlight_intensity(0.9 * press)
                .highlight_width(px(1.5)),
        )
}
