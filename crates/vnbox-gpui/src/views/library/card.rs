//! 游戏卡片：3:4 封面（已通关 / 已搁置角标、悬浮放大）+ 名称与会社。

use std::path::Path;
use std::sync::Arc;

use crate::ui::icon::Icon;
use gpui::{
    AnimationExt as _, AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Hsla, IntoElement,
    MouseButton, MouseDownEvent, ObjectFit, RenderOnce, SharedString, SpringAnimation, Window, div,
    img, point, prelude::*, px, relative, rgb,
};
use gpui_kit::assets::IconName;
use vnbox_core::models::GameStatus;

use crate::state::covers::Cover;
use crate::state::library::status_label;
use crate::ui::motion::{SPRING_CONTROL, TAP_SCALE_CARD};
use crate::ui::surfaces::orb_placeholder;
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

const CARD_GROUP: &str = "game-card";

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type MouseDownHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(super) struct GameCard {
    /// 在整个游戏库页内唯一（同一游戏可能出现在多个分组中）。
    pub key: SharedString,
    pub title: SharedString,
    pub developer: SharedString,
    pub status: GameStatus,
    pub cover: Cover,
    pub default_cover: Option<Arc<Path>>,
    pub on_open: ClickHandler,
    pub on_menu: MouseDownHandler,
}

impl GameCard {
    fn spring_id(&self, part: &str) -> ElementId {
        ElementId::Name(format!("{}-{part}", self.key).into())
    }
}

/// 封面图片（加载失败时依次回退到默认封面与光斑占位）。
fn cover_media(
    cover: Cover,
    default_cover: Option<Arc<Path>>,
    shelved: bool,
    p: Palette,
) -> AnyElement {
    let dim = move |el: gpui::Img| {
        el.size_full()
            .rounded(px(16.))
            .object_fit(ObjectFit::Cover)
            .when(shelved, |el| {
                el.opacity(0.75).group_hover(CARD_GROUP, |s| s.opacity(1.))
            })
    };
    let placeholder = move |with_label: bool| {
        orb_placeholder(&p)
            .rounded(px(16.))
            .when(shelved, |el| {
                el.opacity(0.75).group_hover(CARD_GROUP, |s| s.opacity(1.))
            })
            .when(with_label, |el| {
                el.child(
                    Icon::new(IconName::Image)
                        .size(px(24.))
                        .text_color(p.ink_tertiary),
                )
                .child(
                    div()
                        .relative()
                        .text_size(px(12.))
                        .text_color(p.ink_tertiary)
                        .child("未设置封面"),
                )
            })
            .into_any_element()
    };
    let fallback = move || match default_cover.clone() {
        Some(path) => dim(img(path))
            .with_fallback(move || placeholder(true))
            .into_any_element(),
        None => placeholder(true),
    };
    match cover {
        Cover::Ready(path) => dim(img(path)).with_fallback(fallback).into_any_element(),
        Cover::Loading => placeholder(false),
        Cover::Missing => fallback(),
    }
}

/// 封面右上角的「已通关 / 已搁置」角标。
fn status_badge(status: GameStatus) -> Div {
    let finished = status == GameStatus::Finished;
    let color: Hsla = if finished {
        rgb(0x6ee7b7).into()
    } else {
        gpui::white().opacity(0.8)
    };
    div()
        .absolute()
        .top_2()
        .right_2()
        .flex()
        .items_center()
        .gap_1()
        .rounded_full()
        .bg(gpui::black().opacity(0.55))
        .border_1()
        .border_color(gpui::white().opacity(0.15))
        .backdrop_blur(px(12.))
        .px_2()
        .py(px(2.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .letter_spacing(-0.01)
        .text_color(color)
        .child(
            Icon::new(if finished {
                IconName::Check
            } else {
                IconName::Archive
            })
            .size(px(12.)),
        )
        .child(status_label(status))
}

impl RenderOnce for GameCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::get(cx);
        let hover_state = window.use_keyed_state(self.spring_id("hover-state"), cx, |_, _| false);
        let hovered = *hover_state.read(cx);
        let shelved = self.status == GameStatus::Shelved;
        let has_badge = matches!(self.status, GameStatus::Finished | GameStatus::Shelved);
        let (img_spring, lift_spring) = (self.spring_id("img"), self.spring_id("lift"));

        // GPUI 的 `overflow_hidden` 仅做矩形裁剪，若在容器内单独放大图片会把圆角裁平；
        // 改为缩放整个封面容器，使悬浮态与常态保持一致的圆角轮廓。
        let cover_box = div()
            .relative()
            .w_full()
            .aspect_ratio(3. / 4.)
            .rounded(px(16.))
            .child(cover_media(self.cover, self.default_cover, shelved, p))
            .when(has_badge, |el| el.child(status_badge(self.status)))
            .with_spring(
                img_spring,
                SpringAnimation::new(SPRING_CONTROL).to(hovered),
                |el, phase| el.layer_scale(phase.interpolate_clamped(1.0, 1.03)),
            );

        let ink = p.ink;
        let title = div()
            .text_size(px(13.5))
            .font_weight(FontWeight::SEMIBOLD)
            .line_height(relative(1.35))
            .letter_spacing(-0.01)
            .line_clamp(2)
            .map(|el| {
                if shelved {
                    el.text_color(p.ink_secondary)
                        .group_hover(CARD_GROUP, move |s| s.text_color(ink))
                } else {
                    el.text_color(ink)
                }
            })
            .child(self.title);
        let developer = div()
            .mt(px(2.))
            .truncate()
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .line_height(relative(1.25))
            .text_color(p.ink_secondary)
            .child(self.developer);

        let on_open = self.on_open;
        let on_menu = self.on_menu;
        let card = div()
            .id(ElementId::Name(self.key))
            .occlude()
            .group(CARD_GROUP)
            .relative()
            .min_w_0()
            .flex()
            .flex_col()
            .rounded(px(16.))
            .cursor_pointer()
            .on_hover(move |&is_hovered, _, cx| {
                hover_state.update(cx, |h, cx| {
                    if *h != is_hovered {
                        *h = is_hovered;
                        cx.notify();
                    }
                })
            })
            .on_click(move |event, window, cx| on_open(event, window, cx))
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                on_menu(event, window, cx);
            })
            .child(cover_box)
            .child(div().mt(px(10.)).px_1().child(title).child(developer));

        div()
            .min_w_0()
            .child(card.tap_scale(TAP_SCALE_CARD))
            .with_spring(
                lift_spring,
                SpringAnimation::new(SPRING_CONTROL).to(hovered),
                |el, phase| {
                    el.layer_translate(point(px(0.), phase.interpolate_clamped(px(0.), px(-4.))))
                },
            )
    }
}
