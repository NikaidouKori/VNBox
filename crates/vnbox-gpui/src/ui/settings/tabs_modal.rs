//! 左侧导航栏 + 右侧滚动内容视口的毛玻璃设置模态框外壳，
//! 供应用设置与游戏设置共用。

use crate::ui::icon::Icon;
use crate::ui::scroll::ScrollableElement as _;
use gpui::{
    AnimationExt as _, AnyElement, Context, ElementId, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, MouseButton, ScrollHandle, SpringAnimation, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;

use crate::ui::motion::{SPRING_CONTROL, TAP_SCALE_ICON};
use crate::ui::overlay::{modal_layer, pop_in, stop_mouse};
use crate::ui::surfaces::frosted_modal;
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

const TAB_HEIGHT: f32 = 40.;
const TAB_GAP: f32 = 4.;

pub struct TabsModal<'a> {
    /// 元素 ID 前缀（需在窗口内唯一）。
    pub id: &'static str,
    pub open: bool,
    pub tabs: &'a [&'static str],
    pub active: usize,
    /// 关闭按钮下方的侧边栏头部（如游戏标题）。
    pub header: Option<AnyElement>,
    pub scroll: &'a ScrollHandle,
    pub focus: &'a FocusHandle,
}

impl TabsModal<'_> {
    fn sub_id(&self, part: &str) -> ElementId {
        ElementId::Name(format!("{}-{part}", self.id).into())
    }
}

#[allow(clippy::too_many_arguments)]
pub fn tabs_modal<V: 'static>(
    mut spec: TabsModal<'_>,
    content: impl IntoElement,
    window: &Window,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_select: impl Fn(&mut V, usize, &mut Context<V>) + Copy + 'static,
    on_key: impl Fn(&mut V, &KeyDownEvent, &mut Window, &mut Context<V>) + 'static,
) -> AnyElement {
    let header = spec.header.take();
    let p = Palette::get(cx);
    let viewport = window.viewport_size();
    let modal_w = (viewport.width.as_f32() - 32.).clamp(0., 860.);
    let modal_h = (viewport.height.as_f32() - 40.).clamp(0., 660.);
    let hover_bg = p.recessed;

    let close_btn = div()
        .id(spec.sub_id("close"))
        .flex()
        .size(px(28.))
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .text_color(p.ink)
        .hover(move |s| s.bg(hover_bg))
        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
        .child(Icon::new(IconName::X).size(px(18.)))
        .tap_scale(TAP_SCALE_ICON);

    let nav = div()
        .relative()
        .flex()
        .flex_1()
        .flex_col()
        .gap(px(TAB_GAP))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .h(px(TAB_HEIGHT))
                .rounded(px(16.))
                .bg(p.apple_blue)
                .with_spring(
                    spec.sub_id("pill"),
                    SpringAnimation::new(SPRING_CONTROL).to(spec.active as f32),
                    |el, ix| el.top(px(ix * (TAB_HEIGHT + TAB_GAP))),
                ),
        )
        .children(spec.tabs.iter().enumerate().map(|(ix, label)| {
            let is_active = spec.active == ix;
            div()
                .id((spec.sub_id("tab"), ix.to_string()))
                .relative()
                .flex()
                .h(px(TAB_HEIGHT))
                .w_full()
                .items_center()
                .rounded(px(16.))
                .px_3()
                .cursor_pointer()
                .text_size(px(14.5))
                .letter_spacing(-0.01)
                .font_weight(if is_active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if is_active {
                    gpui::white()
                } else {
                    p.ink.opacity(0.82)
                })
                .when(!is_active, |el| {
                    let ink = p.ink;
                    el.hover(move |s| s.bg(hover_bg).text_color(ink))
                })
                .on_click(cx.listener(move |this, _, _, cx| on_select(this, ix, cx)))
                .child(*label)
        }));

    let sidebar = div()
        .w(px(220.))
        .flex_shrink_0()
        .h_full()
        .flex()
        .flex_col()
        .border_r_1()
        .border_color(p.settings_divider)
        .px(px(14.))
        .py_4()
        .child(div().mb_4().flex().items_center().px_1().child(close_btn))
        .children(header)
        .child(nav);

    let content_pane = div().flex_1().min_w_0().h_full().flex().flex_col().child(
        div()
            .id(spec.sub_id("scroll"))
            .track_scroll(spec.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .px_8()
            .py_8()
            .child(div().mx_auto().max_w(px(560.)).child(content)),
    );

    let panel = frosted_modal(
        div()
            .id(spec.sub_id("panel"))
            .occlude()
            .w(px(modal_w))
            .h(px(modal_h))
            .overflow_hidden()
            .rounded(px(30.))
            .flex()
            .on_mouse_down(MouseButton::Left, stop_mouse),
        &p,
    )
    .child(sidebar)
    .child(content_pane);

    modal_layer(
        spec.id,
        spec.open,
        4,
        &p,
        cx.listener(move |this, _, _, cx| on_close(this, cx)),
        |layer| {
            layer
                .p_6()
                .track_focus(spec.focus)
                .on_key_down(
                    cx.listener(move |this, event, window, cx| on_key(this, event, window, cx)),
                )
                .child(pop_in(panel, spec.sub_id("pop"), spec.open, 0.96, 10.))
        },
    )
}
