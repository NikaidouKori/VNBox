//! 顶部搜索胶囊：与右上角搜索按钮共享元素变形。

use crate::ui::icon::Icon;
use crate::ui::input::Input;
use gpui::{AnimationExt as _, Context, Div, Pixels, Size, SpringAnimation, div, prelude::*, px};
use gpui_kit::assets::IconName;

use super::LibraryView;
use crate::ui::motion::{SPRING_CONTROL, SPRING_SHARED_LAYOUT, TAP_SCALE_ICON};
use crate::ui::surfaces::{IconSurface, IconTone, clear_button, glass_morph, icon_button};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

/// 右上角静态搜索按钮左侧到窗口右边缘的距离（`right: 14` + 两组按钮组 + `gap: 10 * 2` + 42 宽）。
const CLOSED_SEARCH_RIGHT_EDGE: f32 = 320.;
impl LibraryView {
    pub(super) fn render_search(
        &self,
        p: &Palette,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let lib = self.library.read(cx);
        let open = self.search.is_open();
        let has_query = !lib.search_query.is_empty();
        let filter_active = self.filter.is_open() || lib.filters.count() > 0;

        let vw = viewport.width.as_f32();
        let container_w = (vw - 32.).min(512.);
        let open_pill_w = (container_w - 50.).clamp(42., 448.);
        let row_w = open_pill_w + 50.;
        let open_row_left = ((vw - row_w) * 0.5).max(16.);
        let (closed_left, closed_top) = self
            .search_slot_origin
            .get()
            .unwrap_or_else(|| ((vw - CLOSED_SEARCH_RIGHT_EDGE).max(16.), 17.));
        let closed_offset_x = closed_left - open_row_left;
        let closed_offset_y = closed_top - 16.;
        let inner_w = (open_pill_w - 54.).max(0.);

        let palette = *p;
        let (ink, ink_secondary) = (p.ink, p.ink_secondary);
        let pill = div()
            .id("search-pill")
            .occlude()
            .absolute()
            .top_0()
            .h(px(42.))
            .overflow_hidden()
            .rounded_full()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .child(
                        Icon::new(IconName::Search).with_spring(
                            "search-pill-icon-style",
                            SpringAnimation::new(SPRING_SHARED_LAYOUT)
                                .to(open)
                                .from(false)
                                .with_epsilon(0.0005),
                            move |icon, phase| {
                                let t = phase.clamp(0.0..=1.0);
                                icon.size(px(t.interpolate(17.0, 16.0)))
                                    .text_color(t.interpolate(ink, ink_secondary))
                            },
                        ),
                    )
                    .with_spring(
                        "search-pill-icon",
                        SpringAnimation::new(SPRING_SHARED_LAYOUT)
                            .to(open)
                            .from(false)
                            .with_epsilon(0.0005),
                        |el, phase| el.left(px(phase.clamp(0.0..=1.0).interpolate(11.5, 15.0))),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(42.))
                    .w(px(inner_w))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search_input)
                                .appearance(false)
                                .h(px(24.))
                                .px_0()
                                .py_0()
                                .text_size(px(13.5))
                                .text_color(p.ink),
                        ),
                    )
                    .child(
                        clear_button("search-clear", 24., 14., p.ink_secondary, p)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if has_query {
                                    this.clear_search_query(window, cx);
                                } else {
                                    this.close_search(window, cx);
                                }
                            }))
                            .tap_scale(0.90),
                    )
                    .with_spring(
                        "search-pill-inner",
                        SpringAnimation::new(SPRING_CONTROL).to(open).from(false),
                        |el, phase| el.opacity(((phase.0 - 0.2) / 0.6).clamp(0.0, 1.0)),
                    ),
            )
            .with_spring(
                "search-pill-morph",
                SpringAnimation::new(SPRING_SHARED_LAYOUT)
                    .to(open)
                    .from(false)
                    .with_epsilon(0.0005),
                move |el, phase| {
                    let t = phase.clamp(0.0..=1.0);
                    glass_morph(
                        el.left(px(t.interpolate(closed_offset_x, 0.0)))
                            .top(px(t.interpolate(closed_offset_y, 0.0)))
                            .w(px(t.interpolate(42., open_pill_w))),
                        t.0,
                        &palette,
                    )
                },
            );

        let filter_button = div()
            .absolute()
            .top_0()
            .right_0()
            .child(
                icon_button(
                    "search-filter",
                    IconName::SlidersHorizontal,
                    16.,
                    IconSurface::Glass,
                    if filter_active {
                        IconTone::Active
                    } else {
                        IconTone::Default
                    },
                    p,
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_filter(window, cx)))
                .tap_scale(TAP_SCALE_ICON),
            )
            .with_spring(
                "search-filter-presence",
                SpringAnimation::new(SPRING_CONTROL).to(open).from(false),
                |el, phase| {
                    let t = phase.clamp(0.0..=1.0);
                    el.opacity(t.0).layer_scale(t.interpolate(0.85, 1.0))
                },
            );

        div().absolute().top(px(16.)).left(px(open_row_left)).child(
            div()
                .id("search-overlay")
                .relative()
                .w(px(row_w))
                .flex()
                .flex_col()
                .items_end()
                .when(open, |el| {
                    el.on_mouse_down_out(
                        cx.listener(|this, _, window, cx| this.close_search(window, cx)),
                    )
                })
                .child(div().w_full().h(px(42.)).child(pill).child(filter_button))
                .when(self.filter.is_mounted(), |el| {
                    el.child(self.render_filter_popover(p, cx))
                }),
        )
    }
}
