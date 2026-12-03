//! 游戏库主体：分组 / 搜索结果 / 空状态。

use crate::ui::icon::Icon;
use crate::ui::scroll::ScrollableElement as _;
use gpui::{
    AnimationExt as _, AnyElement, Context, Div, ElementId, FontWeight, MouseDownEvent, Pixels,
    SharedString, Size, SpringAnimation, div, prelude::*, px, radians, relative,
};
use gpui_kit::assets::IconName;
use vnbox_core::services::library::GameWithTags;

use super::card::GameCard;
use super::{LibraryView, MenuGame};
use crate::state::covers::Cover;
use crate::state::library::Section;
use crate::ui::motion::{SPRING_SECTION, TAP_SCALE_HEADER, TAP_SCALE_PILL};
use crate::ui::surfaces::{PillSize, empty_state, pill_button};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

const MAX_CONTENT_WIDTH: f32 = 1280.;

/// `grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 xl:grid-cols-6`、`gap-4 sm:gap-5`、`px-6 sm:px-8`。
struct GridLayout {
    viewport_width: f32,
    cols: u16,
    gap: f32,
    pad_x: f32,
}

impl GridLayout {
    fn for_width(width: f32) -> Self {
        let cols = match width {
            w if w >= 1280. => 6,
            w if w >= 1024. => 5,
            w if w >= 768. => 4,
            w if w >= 640. => 3,
            _ => 2,
        };
        let wide = width >= 640.;
        Self {
            viewport_width: width,
            cols,
            gap: if wide { 20. } else { 16. },
            pad_x: if wide { 32. } else { 24. },
        }
    }

    /// 估算分组网格的展开高度，用于折叠/展开弹簧的 `max_h` 插值。
    fn estimated_height(&self, item_count: usize) -> f32 {
        if item_count == 0 {
            return 0.;
        }
        let cols = self.cols.max(1) as usize;
        let content_w = (self.viewport_width.min(MAX_CONTENT_WIDTH) - self.pad_x * 2.).max(0.);
        let col_w = ((content_w - self.gap * (cols as f32 - 1.)) / cols as f32).max(0.);
        let row_h = col_w * 4. / 3. + 68.;
        let rows = item_count.div_ceil(cols);
        48. + rows as f32 * row_h + rows.saturating_sub(1) as f32 * self.gap
    }
}

/// `text-heading-section`
fn section_heading(text: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .text_size(px(18.))
        .font_weight(FontWeight::SEMIBOLD)
        .line_height(relative(1.35))
        .letter_spacing(-0.015)
        .text_color(p.ink)
        .child(text.into())
}

fn centered(el: impl IntoElement) -> Div {
    div().mt(px(6.)).flex().justify_center().child(el)
}

impl LibraryView {
    pub(super) fn render_content(
        &self,
        p: &Palette,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let layout = GridLayout::for_width(viewport.width.as_f32());
        let lib = self.library.read(cx);
        let has_active = lib.has_active_search_or_filter();

        let body: Vec<AnyElement> = if has_active {
            vec![self.render_search_results(&layout, p, cx)]
        } else {
            let sections = lib.sections();
            if sections.is_empty() {
                vec![self.render_library_empty(p, cx)]
            } else {
                sections
                    .into_iter()
                    .map(|section| self.render_section(section, &layout, p, cx))
                    .collect()
            }
        };

        div()
            .id("library-scroll")
            .absolute()
            .inset_0()
            .overflow_y_scrollbar()
            .child(
                div()
                    .mx_auto()
                    .w_full()
                    .max_w(px(MAX_CONTENT_WIDTH))
                    .px(px(layout.pad_x))
                    .pt(px(if has_active { 72. } else { 24. }))
                    .pb(px(64.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(body),
            )
    }

    /// 可折叠分组：标题（带旋转箭头）+ 网格（折叠时以 `max_h` 弹簧收起）。
    fn render_section(
        &self,
        section: Section<'_>,
        layout: &GridLayout,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = section.id;
        let collapsed = self.collapsed.contains(&id);
        let est_h = layout.estimated_height(section.games.len());
        let grid = self
            .render_grid(&format!("{id:?}"), &section.games, layout, cx)
            .with_spring(
                ElementId::Name(format!("section-body-{id:?}").into()),
                SpringAnimation::new(SPRING_SECTION).to(!collapsed),
                move |el, phase| {
                    let t = phase.clamp(0.0..=1.0).0;
                    if t >= 0.999 {
                        el
                    } else if t <= 0.002 {
                        el.overflow_hidden().h(px(0.)).opacity(0.)
                    } else {
                        el.overflow_hidden().max_h(px(est_h * t)).opacity(t)
                    }
                },
            );

        let header = section_heading(section.title, p)
            .id(ElementId::Name(format!("section-{id:?}").into()))
            .occlude()
            .flex()
            .items_center()
            .gap(px(6.))
            .py_1()
            .pr_2()
            .rounded_lg()
            .cursor_pointer()
            .hover(|s| s.opacity(0.8))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_section(id, cx)))
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(px(18.))
                    .text_color(p.ink_secondary)
                    .with_spring(
                        ElementId::Name(format!("section-chevron-{id:?}").into()),
                        SpringAnimation::new(SPRING_SECTION).to(collapsed),
                        |icon, phase| {
                            icon.rotate(radians(
                                phase.interpolate(0.0, -std::f32::consts::FRAC_PI_2),
                            ))
                        },
                    ),
            )
            .tap_scale(TAP_SCALE_HEADER);

        div()
            .child(div().flex().items_center().child(header))
            .child(grid)
            .into_any_element()
    }

    fn render_grid(
        &self,
        key: &str,
        games: &[&GameWithTags],
        layout: &GridLayout,
        cx: &Context<Self>,
    ) -> Div {
        let covers = self.covers.read(cx);
        let default_cover = self.appearance.read(cx).default_cover_path.clone();
        div()
            .grid()
            .grid_cols(layout.cols)
            .gap(px(layout.gap))
            .pt_4()
            .pb_8()
            .children(games.iter().map(|item| {
                let game = &item.game;
                let open_id = game.id.clone();
                let menu_game = MenuGame::from(item);
                GameCard {
                    key: format!("card-{key}-{}", game.id).into(),
                    title: game.title.clone().into(),
                    developer: game.developer.clone().unwrap_or_default().into(),
                    status: game.status,
                    cover: game
                        .cover_path
                        .as_deref()
                        .map_or(Cover::Missing, |src| covers.get(src)),
                    default_cover: default_cover.clone(),
                    on_open: Box::new(
                        cx.listener(move |this, _, _, cx| this.open_game(open_id.clone(), cx)),
                    ),
                    on_menu: Box::new(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.open_menu(menu_game.clone(), event.position, cx)
                    })),
                }
            }))
    }

    /// 搜索 / 筛选结果，右侧「清除」与无结果时的「清除搜索与筛选」。
    fn render_search_results(
        &self,
        layout: &GridLayout,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let results = self.library.read(cx).search_results();
        let clear = |id: &'static str, label: &'static str, size, muted| {
            pill_button(id, label, size, muted, p)
                .on_click(
                    cx.listener(|this, _, window, cx| this.clear_search_and_filters(window, cx)),
                )
                .tap_scale(TAP_SCALE_PILL)
        };

        let header = div()
            .flex()
            .h(px(36.))
            .py_1()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(section_heading("搜索结果", p))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.ink_secondary)
                            .child(format!("{} 项", results.len())),
                    ),
            )
            .child(clear("clear-search", "清除", PillSize::Sm, true));

        div()
            .child(header)
            .map(|el| {
                if results.is_empty() {
                    el.child(empty_state("没有找到符合条件的游戏", p))
                        .child(centered(clear(
                            "clear-all",
                            "清除搜索与筛选",
                            PillSize::Md,
                            false,
                        )))
                } else {
                    el.child(self.render_grid("search", &results, layout, cx))
                }
            })
            .into_any_element()
    }

    /// 游戏库为空 / 加载中 / 加载失败。
    fn render_library_empty(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let lib = self.library.read(cx);
        let message = if lib.loading {
            "正在加载游戏库...".to_string()
        } else if let Some(err) = &lib.error {
            format!("加载游戏库失败：{err}")
        } else {
            "游戏库还是空的，点击导入添加第一部游戏".to_string()
        };
        let has_error = lib.error.is_some();
        let action = (!lib.loading).then(|| {
            let label = if has_error { "重试" } else { "导入游戏" };
            centered(
                pill_button("empty-action", label, PillSize::Md, false, p)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if has_error {
                            this.library.update(cx, |s, cx| s.reload(cx));
                        } else {
                            this.close_search(window, cx);
                            this.import_flow
                                .update(cx, |flow, cx| flow.start_import(window, cx));
                        }
                    }))
                    .tap_scale(TAP_SCALE_PILL),
            )
        });
        div()
            .child(empty_state(message, p))
            .children(action)
            .into_any_element()
    }
}
