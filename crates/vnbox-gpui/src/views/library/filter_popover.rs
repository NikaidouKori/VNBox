//! 搜索筛选浮层：标签 / 会社 / 状态三栏分段筛选。

use crate::ui::icon::Icon;
use gpui::{
    AnimationExt as _, Context, ElementId, FontWeight, SpringAnimation, div, point, prelude::*, px,
};
use gpui_kit::assets::IconName;
use vnbox_core::search::TextQuery;

use super::{FilterTab, LibraryView};
use crate::state::library::{STATUS_ORDER, status_label};
use crate::ui::liquid::{SegmentedControl, SegmentedItem};
use crate::ui::motion::SPRING_CONTROL;
use crate::ui::surfaces::{empty_state_compact, filter_chip, glass_frosted, recessed_search_field};
use crate::ui::theme::Palette;

impl LibraryView {
    pub(super) fn render_filter_popover(
        &self,
        p: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let lib = self.library.read(cx);
        let filters = &lib.filters;
        let tab = self.filter_tab;
        let query = self.filter_query.trim();

        let header = div()
            .mb(px(10.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .letter_spacing(-0.01)
                    .text_color(p.ink)
                    .child("筛选"),
            )
            .when(filters.count() > 0, |el| {
                let (hover_bg, ink) = (p.recessed_hover, p.ink);
                el.child(
                    div()
                        .id("filter-reset")
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded_full()
                        .px_2()
                        .py(px(2.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.ink_secondary)
                        .hover(move |s| s.bg(hover_bg).text_color(ink))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.library.update(cx, |s, cx| s.clear_filters(cx))
                        }))
                        .child(Icon::new(IconName::RotateCcw).size(px(12.)))
                        .child("重置"),
                )
            });

        let tab_index = match tab {
            FilterTab::Tags => 0,
            FilterTab::Developers => 1,
            FilterTab::Statuses => 2,
        };
        let segmented = div().mb(px(10.)).flex_shrink_0().child(
            SegmentedControl::new(
                "filter-tabs",
                [
                    SegmentedItem::new("标签")
                        .icon(IconName::Tag)
                        .badge(filters.tags.len()),
                    SegmentedItem::new("会社")
                        .icon(IconName::Building2)
                        .badge(filters.developers.len()),
                    SegmentedItem::new("状态")
                        .icon(IconName::CircleDot)
                        .badge(filters.statuses.len()),
                ],
                tab_index,
            )
            .on_change(cx.listener(|this, &ix: &usize, window, cx| {
                let next = match ix {
                    0 => FilterTab::Tags,
                    1 => FilterTab::Developers,
                    _ => FilterTab::Statuses,
                };
                this.set_filter_tab(next, window, cx);
            })),
        );

        let search_box = (tab != FilterTab::Statuses).then(|| {
            recessed_search_field(
                &self.filter_input,
                "filter-search-clear",
                !self.filter_query.is_empty(),
                cx.listener(|this, _, window, cx| this.clear_filter_query(window, cx)),
                p,
            )
            .mb_3()
        });

        let chips = div().flex().flex_wrap().gap(px(6.));
        let list = match tab {
            FilterTab::Statuses => chips
                .children(STATUS_ORDER.iter().map(|&status| {
                    filter_chip(
                        ElementId::Name(format!("filter-status-{status:?}").into()),
                        status_label(status),
                        filters.statuses.contains(&status),
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.library.update(cx, |s, cx| s.toggle_status(status, cx))
                    }))
                }))
                .into_any_element(),
            FilterTab::Tags | FilterTab::Developers => {
                let is_tags = tab == FilterTab::Tags;
                let (source, selected) = if is_tags {
                    (lib.available_tags(), &filters.tags)
                } else {
                    (lib.available_developers(), &filters.developers)
                };
                let items: Vec<String> = if query.is_empty() {
                    source
                } else {
                    let query = TextQuery::new(query);
                    let mut scored: Vec<_> = source
                        .into_iter()
                        .filter_map(|item| query.score_str(&item).map(|score| (item, score)))
                        .collect();
                    scored.sort_by_key(|(_, score)| *score);
                    scored.into_iter().map(|(item, _)| item).collect()
                };
                if items.is_empty() {
                    empty_state_compact(
                        if is_tags {
                            "未找到匹配的标签"
                        } else {
                            "未找到匹配的会社"
                        },
                        p,
                    )
                    .into_any_element()
                } else {
                    chips
                        .children(items.into_iter().enumerate().map(|(ix, item)| {
                            let is_selected = selected.contains(&item);
                            filter_chip(("filter-item", ix), item.clone(), is_selected, p).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let item = item.clone();
                                    this.library.update(cx, |s, cx| {
                                        if is_tags {
                                            s.toggle_tag(item, cx)
                                        } else {
                                            s.toggle_developer(item, cx)
                                        }
                                    })
                                }),
                            )
                        }))
                        .into_any_element()
                }
            }
        };

        let filter_open = self.filter.is_open();
        glass_frosted(
            div()
                .id("filter-popover")
                .occlude()
                .mt(px(10.))
                .w(px(340.))
                .max_h(px(380.))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(22.))
                .p(px(14.)),
            p,
        )
        .child(header)
        .child(segmented)
        .children(search_box)
        .child(
            div()
                .id("filter-list")
                .flex_shrink_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(list),
        )
        .with_spring(
            "filter-popover-spring",
            SpringAnimation::new(SPRING_CONTROL)
                .to(filter_open)
                .from(false),
            |el, phase| {
                let t = phase.clamp(0.0..=1.0);
                el.opacity(t.0)
                    .layer_scale_origin(point(1.0, 0.0))
                    .layer_scale(t.interpolate(0.96, 1.0))
                    .layer_translate(point(px(0.), t.interpolate(px(-8.), px(0.))))
            },
        )
    }
}
