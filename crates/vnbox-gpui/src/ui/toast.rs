use std::time::Duration;

use crate::ui::icon::Icon;
use gpui::{
    AnimationExt as _, App, AppContext as _, Context, Entity, FontWeight, Global, Hsla,
    IntoElement, Render, SharedString, SpringAnimation, Window, div, point, prelude::*, px,
};
use gpui_kit::assets::IconName;

use crate::ui::motion::{SPRING_TOAST, exit_wait};
use crate::ui::surfaces::glass_popover;
use crate::ui::theme::Palette;

const MAX_VISIBLE_TOASTS: usize = 3;

#[derive(Clone, Copy)]
pub enum ToastTone {
    Success,
    Info,
    Error,
}

impl ToastTone {
    fn duration(self) -> Duration {
        Duration::from_millis(match self {
            Self::Success | Self::Info => 2600,
            Self::Error => 5200,
        })
    }

    fn icon(self) -> IconName {
        match self {
            Self::Success => IconName::CircleCheck,
            Self::Info => IconName::Info,
            Self::Error => IconName::CircleX,
        }
    }

    fn color(self, p: &Palette) -> Hsla {
        match self {
            Self::Success => p.success,
            Self::Info => p.ink_secondary,
            Self::Error => p.apple_red,
        }
    }
}

struct Toast {
    id: usize,
    tone: ToastTone,
    text: SharedString,
    visible: bool,
}

/// 底部居中的液态玻璃轻提示，点击或到时自动关闭。
#[derive(Default)]
pub struct Toaster {
    items: Vec<Toast>,
    next_id: usize,
}

struct GlobalToaster(Entity<Toaster>);

impl Global for GlobalToaster {}

impl Toaster {
    /// 创建全局提示容器，交由根视图渲染。
    pub fn install(cx: &mut App) -> Entity<Self> {
        let toaster = cx.new(|_| Self::default());
        cx.set_global(GlobalToaster(toaster.clone()));
        toaster
    }

    fn push(&mut self, tone: ToastTone, text: SharedString, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Toast {
            id,
            tone,
            text,
            visible: true,
        });
        let visible_count = self.items.iter().filter(|t| t.visible).count();
        if visible_count > MAX_VISIBLE_TOASTS
            && let Some(oldest_id) = self.items.iter().find(|t| t.visible).map(|t| t.id)
        {
            self.dismiss(oldest_id, cx);
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(tone.duration()).await;
            let _ = this.update(cx, |this, cx| this.dismiss(id, cx));
        })
        .detach();
    }

    fn dismiss(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.iter_mut().find(|t| t.id == id && t.visible) else {
            return;
        };
        item.visible = false;
        cx.notify();
        let wait = exit_wait(SPRING_TOAST, 0.01, Duration::from_millis(450));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.items.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
    }
}

/// 推送一条轻提示。
pub fn toast(cx: &mut App, tone: ToastTone, text: impl Into<SharedString>) {
    let Some(toaster) = cx.try_global::<GlobalToaster>().map(|g| g.0.clone()) else {
        return;
    };
    let text = text.into();
    toaster.update(cx, |t, cx| t.push(tone, text, cx));
}

impl Render for Toaster {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .children(self.items.iter().map(|item| {
                let id = item.id;
                let visible = item.visible;
                glass_popover(
                    div()
                        .id(("toast", id))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .min_h(px(44.))
                        .max_w(px(440.))
                        .rounded(px(22.))
                        .py(px(10.))
                        .pl(px(14.))
                        .pr(px(18.))
                        .cursor_pointer()
                        .occlude()
                        .on_click(cx.listener(move |this, _, _, cx| this.dismiss(id, cx))),
                    &p,
                )
                .child(
                    Icon::new(item.tone.icon())
                        .size(px(18.))
                        .text_color(item.tone.color(&p)),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .letter_spacing(-0.01)
                        .text_color(p.ink)
                        .child(item.text.clone()),
                )
                .with_spring(
                    ("toast-spring", id),
                    SpringAnimation::new(SPRING_TOAST).to(visible).from(false),
                    |el, phase| {
                        let t = phase.clamp(0.0..=1.0);
                        el.opacity(t.0)
                            .layer_translate(point(px(0.), t.interpolate(px(36.), px(0.))))
                            .layer_scale(t.interpolate(0.92, 1.0))
                    },
                )
            }))
    }
}
