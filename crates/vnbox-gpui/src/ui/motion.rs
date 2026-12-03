//! 全局统一的弹簧动画预设、出入场生命周期与交互反馈辅助。

use std::f32::consts::TAU;
use std::time::Duration;

use gpui::{Context, SpringConfig, SpringState};

/// 按 Apple 临界阻尼规范（`bounce: 0`）将感知时长转换为 `SpringConfig`（`mass = 1`）。
const fn critical_spring(duration_secs: f32) -> SpringConfig {
    let omega = TAU / duration_secs;
    SpringConfig::new(omega * omega, 2.0 * omega, 1.0)
}

/// 轻点与按压回弹（0.20s）。
pub const SPRING_TAP: SpringConfig = critical_spring(0.20);
/// 常规控件、卡片悬浮、浮层弹出（0.24s）。
pub const SPRING_CONTROL: SpringConfig = critical_spring(0.24);
/// 分组展开/折叠、模态确认弹窗（0.28s）。
pub const SPRING_SECTION: SpringConfig = critical_spring(0.28);
/// 共享元素变形（搜索按钮 ↔ 顶部搜索胶囊，0.36s）。
pub const SPRING_SHARED_LAYOUT: SpringConfig = critical_spring(0.36);
/// 底部轻提示入场/退场（0.42s）。
pub const SPRING_TOAST: SpringConfig = critical_spring(0.42);

/// 按压缩放比例。
pub const TAP_SCALE_ICON: f32 = 0.93;
pub const TAP_SCALE_PILL: f32 = 0.95;
pub const TAP_SCALE_CARD: f32 = 0.97;
pub const TAP_SCALE_HEADER: f32 = 0.98;

/// 弹簧从 `1.0` 回落到 `0.0` 附近（误差 `epsilon`）所需的时间，并以 `max` 封顶，避免极小残余拖延卸载。
pub fn exit_wait(config: SpringConfig, epsilon: f32, max: Duration) -> Duration {
    config
        .settle_time(
            SpringState {
                position: 1.0,
                velocity: 0.0,
            },
            0.0,
            epsilon,
        )
        .min(max)
}

/// 显隐生命周期状态机：
/// 打开时立即挂载并驱动弹簧向 `1.0` 运动；关闭时保留节点驱动弹簧回到 `0.0`，待稳定后再卸载。
pub struct Presence<T> {
    value: Option<T>,
    open: bool,
    generation: u64,
}

impl<T> Default for Presence<T> {
    fn default() -> Self {
        Self::closed()
    }
}

impl<T> Presence<T> {
    pub const fn closed() -> Self {
        Self {
            value: None,
            open: false,
            generation: 0,
        }
    }

    /// 逻辑上是否处于打开状态（作为 `with_spring` 的目标值）。
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 视图树中是否仍需挂载（含正在播放退场动画的阶段）。
    pub fn is_mounted(&self) -> bool {
        self.value.is_some()
    }

    /// 获取已挂载的数据（打开中或退场中均有值）。
    pub fn value(&self) -> Option<&T> {
        self.value.as_ref()
    }

    /// 获取已挂载数据的可变引用。
    pub fn value_mut(&mut self) -> Option<&mut T> {
        self.value.as_mut()
    }

    /// 仅在逻辑打开时返回数据（退场期间返回 `None`）。
    pub fn open_value(&self) -> Option<&T> {
        self.open.then_some(self.value.as_ref()).flatten()
    }

    /// 进入打开态（若正在退场则会取消待卸载任务，弹簧无缝反向）。
    pub fn enter(&mut self, value: T) {
        self.value = Some(value);
        self.open = true;
        self.generation = self.generation.wrapping_add(1);
    }

    /// 触发退场动画并在弹簧稳定后自动卸载；返回是否发生了状态变更。
    pub fn exit_with<V: 'static>(
        &mut self,
        config: SpringConfig,
        cx: &mut Context<V>,
        accessor: fn(&mut V) -> &mut Self,
    ) -> bool
    where
        T: 'static,
    {
        if !self.open {
            return false;
        }
        self.open = false;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let wait = exit_wait(config, 0.001, Duration::from_millis(650));
        cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let _ = this.update(cx, |view, cx| {
                let presence = accessor(view);
                if presence.generation == generation && !presence.open {
                    presence.value = None;
                    cx.notify();
                }
            });
        })
        .detach();
        true
    }
}
