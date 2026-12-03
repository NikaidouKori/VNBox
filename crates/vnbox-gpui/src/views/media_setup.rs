//! 首次启动或缺少默认封面 / 默认 Fanart 时弹出的引导选择弹窗。

use std::path::Path;
use std::sync::Arc;

use crate::ui::icon::Icon;
use gpui::{
    Context, Div, Entity, ExternalPaths, FontWeight, MouseButton, ObjectFit, Render, Subscription,
    Window, div, img, prelude::*, px, relative,
};
use gpui_kit::assets::IconName;
use vnbox_core::services::app_settings::AppearanceAssetKind;

use crate::state::appearance::AppearanceState;
use crate::ui::overlay::{modal_layer, pop_in, stop_mouse};
use crate::ui::settings::{BadgeTone, badge};
use crate::ui::surfaces::frosted_modal;
use crate::ui::theme::Palette;

const CARD_GROUP: &str = "setup-media-card";

pub struct DefaultMediaSetupModal {
    appearance: Entity<AppearanceState>,
    _subscription: Subscription,
}

struct SetupMediaCard {
    kind: AppearanceAssetKind,
    title: &'static str,
    description: &'static str,
    preview_path: Option<Arc<Path>>,
    width_px: Option<f32>,
}

impl DefaultMediaSetupModal {
    pub fn new(appearance: Entity<AppearanceState>, cx: &mut Context<Self>) -> Self {
        let _subscription = cx.observe(&appearance, |_, _, cx| cx.notify());
        Self {
            appearance,
            _subscription,
        }
    }

    fn close(&self, cx: &mut Context<Self>) {
        self.appearance.update(cx, |a, cx| a.close_setup_modal(cx));
    }

    fn render_picker_card(&self, card: SetupMediaCard, p: &Palette, cx: &Context<Self>) -> Div {
        let kind = card.kind;
        let is_set = card.preview_path.is_some();
        let drag_bg = p.apple_blue.opacity(0.10);
        let hover_bg = p.apple_blue.opacity(0.04);
        let border_default = if is_set {
            p.glass_border_subtle
        } else {
            p.ink_tertiary.opacity(0.35)
        };

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(2.))
            .child(
                div()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.ink)
                            .child(card.title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.ink_secondary)
                            .child(card.description),
                    ),
            )
            .child(badge(
                if is_set { "已设置" } else { "未设置" },
                if is_set {
                    BadgeTone::Success
                } else {
                    BadgeTone::Neutral
                },
                p,
            ));

        let palette = *p;
        let box_el = div()
            .id(("setup-media-box", kind as usize))
            .group(CARD_GROUP)
            .relative()
            .flex()
            .w_full()
            .h(px(224.))
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(16.))
            .border_1()
            .border_color(border_default)
            .bg(if is_set { p.canvas } else { p.recessed })
            .cursor_pointer()
            .when(!is_set, |el| {
                let blue_border = p.apple_blue.opacity(0.6);
                el.hover(move |s| s.bg(hover_bg).border_color(blue_border))
            })
            .drag_over::<ExternalPaths>(move |s, _, _, _| {
                s.bg(drag_bg).border_color(palette.apple_blue)
            })
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                if let Some(first) = paths.paths().first().cloned() {
                    this.appearance
                        .update(cx, |a, cx| a.set_asset_from_path(kind, first, cx));
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.appearance.update(cx, |a, cx| a.pick_asset(kind, cx));
            }))
            .map(|el| match card.preview_path {
                Some(path) => el
                    .child(
                        img(path)
                            .size_full()
                            .rounded(px(15.))
                            .object_fit(ObjectFit::Cover),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(15.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(gpui::black().opacity(0.0))
                            .opacity(0.)
                            .group_hover(CARD_GROUP, |s| {
                                s.bg(gpui::black().opacity(0.35)).opacity(1.)
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .rounded_full()
                                    .bg(gpui::black().opacity(0.65))
                                    .px_3()
                                    .py(px(6.))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(gpui::white())
                                    .child(Icon::new(IconName::Upload).size(px(14.)))
                                    .child("更换图片"),
                            ),
                    ),
                None => el.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .px_4()
                        .child(
                            div()
                                .flex()
                                .size(px(36.))
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(p.recessed_hover)
                                .text_color(p.ink_secondary)
                                .group_hover(CARD_GROUP, move |s| {
                                    s.bg(palette.apple_blue.opacity(0.12))
                                        .text_color(palette.apple_blue)
                                })
                                .child(Icon::new(IconName::Image).size(px(18.))),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.ink)
                                .child("点击选择或拖放图片"),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.ink_tertiary)
                                .child("支持常见图片格式"),
                        ),
                ),
            });

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .map(|el| match card.width_px {
                Some(w) => el.w(px(w)).flex_shrink_0(),
                None => el.flex_1().min_w_0(),
            })
            .child(header)
            .child(box_el)
    }
}

impl Render for DefaultMediaSetupModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.appearance.read(cx);
        if !state.setup_modal.is_mounted() {
            return div().into_any_element();
        }
        let open = state.setup_modal.is_open();
        let cover_path = state.default_cover_path.clone();
        let fanart_path = state.default_fanart_path.clone();
        let all_ready = state.default_media_ready();

        let p = Palette::get(cx);
        let vw = window.viewport_size().width.as_f32();
        let panel_w = (vw - 32.).min(580.);
        let hover_bg = p.recessed_hover;
        let ink = p.ink;

        let panel = frosted_modal(
            div()
                .id("default-media-setup-modal")
                .occlude()
                .w(px(panel_w))
                .rounded(px(28.))
                .p_6()
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, stop_mouse),
            &p,
        )
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.ink)
                                .child("设置默认封面与横幅"),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(relative(1.5))
                                .text_color(p.ink_secondary)
                                .child("游戏缺少封面或横幅时，将显示此处设置的默认图片。"),
                        ),
                )
                .when(all_ready, |el| {
                    el.child(
                        div()
                            .id("setup-modal-close")
                            .flex()
                            .flex_shrink_0()
                            .size(px(32.))
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .text_color(p.ink_secondary)
                            .hover(move |s| s.bg(hover_bg).text_color(ink))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                            .child(Icon::new(IconName::X).size(px(16.))),
                    )
                }),
        )
        .child(
            div()
                .mt_5()
                .flex()
                .gap_5()
                .child(self.render_picker_card(
                    SetupMediaCard {
                        kind: AppearanceAssetKind::Cover,
                        title: "默认封面",
                        description: "建议 3:4 竖图",
                        preview_path: cover_path,
                        width_px: Some(176.),
                    },
                    &p,
                    cx,
                ))
                .child(self.render_picker_card(
                    SetupMediaCard {
                        kind: AppearanceAssetKind::Fanart,
                        title: "默认横幅",
                        description: "建议 16:9 横图",
                        preview_path: fanart_path,
                        width_px: None,
                    },
                    &p,
                    cx,
                )),
        )
        .child(
            div()
                .mt_6()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .border_t_1()
                .border_color(p.settings_divider)
                .pt_4()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.ink_tertiary)
                        .child(if all_ready {
                            "之后可在「设置」中随时修改"
                        } else {
                            "请先设置默认封面与横幅"
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .id("setup-done")
                                .rounded_full()
                                .px_5()
                                .py(px(6.))
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .map(|el| {
                                    if all_ready {
                                        let blue_hover = p.apple_blue.opacity(0.9);
                                        el.bg(p.apple_blue)
                                            .text_color(gpui::white())
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(blue_hover))
                                            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                                    } else {
                                        el.bg(p.recessed)
                                            .text_color(p.ink_tertiary)
                                            .cursor_not_allowed()
                                    }
                                })
                                .child("完成"),
                        ),
                ),
        );

        modal_layer(
            "setup-modal-scrim",
            open,
            5,
            &p,
            cx.listener(|this, _, _, cx| this.close(cx)),
            |layer| {
                layer
                    .p_4()
                    .child(pop_in(panel, "setup-modal-panel-spring", open, 0.96, 10.))
            },
        )
    }
}
