//! 顶部操作栏与右下角导入按钮：右上角搜索、检索助手 / 设置 / 统计按钮组与窗口控制按钮组。

use gpui::{Context, Div, Window, canvas, div, prelude::*, px};
use gpui_kit::assets::IconName;

use super::LibraryView;
use crate::ui::chrome::window_controls;
use crate::ui::motion::TAP_SCALE_ICON;
use crate::ui::surfaces::{IconSurface, IconTone, button_group, glass, icon_button, spinner};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

impl LibraryView {
    pub(super) fn render_top_bar(&self, p: &Palette, window: &Window, cx: &Context<Self>) -> Div {
        let slot_origin = self.search_slot_origin.clone();
        let settings_tone = if self.settings_modal.read(cx).is_open() {
            IconTone::Active
        } else {
            IconTone::Default
        };
        let stats_tone = if self.stats_modal.read(cx).is_open() {
            IconTone::Active
        } else {
            IconTone::Default
        };

        // 搜索按钮槽位：记录坐标供搜索胶囊变形对齐；搜索展开期间按钮由胶囊接管。
        let search_slot = div()
            .relative()
            .size(px(42.))
            .flex_shrink_0()
            .child(
                canvas(
                    move |bounds, _, _| {
                        slot_origin.set(Some((bounds.origin.x.as_f32(), bounds.origin.y.as_f32())))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .when(!self.search.is_mounted(), |el| {
                el.child(
                    icon_button(
                        "topbar-search",
                        IconName::Search,
                        17.,
                        IconSurface::Glass,
                        IconTone::Default,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_search(window, cx)))
                    .tap_scale(TAP_SCALE_ICON),
                )
            });

        let app_buttons = button_group(p)
            .child(
                icon_button(
                    "topbar-assistant",
                    IconName::Astroid,
                    17.,
                    IconSurface::Group,
                    IconTone::Default,
                    p,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_search(window, cx);
                    this.settings_modal.update(cx, |m, cx| m.close(cx));
                    this.stats_modal.update(cx, |m, cx| m.close(cx));
                    this.open_assistant(cx);
                }))
                .tap_scale(TAP_SCALE_ICON),
            )
            .child(
                icon_button(
                    "topbar-settings",
                    IconName::Settings,
                    17.,
                    IconSurface::Group,
                    settings_tone,
                    p,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_search(window, cx);
                    this.stats_modal.update(cx, |m, cx| m.close(cx));
                    this.settings_modal.update(cx, |m, cx| m.toggle(window, cx));
                }))
                .tap_scale(TAP_SCALE_ICON),
            )
            .child(
                icon_button(
                    "topbar-stats",
                    IconName::ChartNoAxesCombined,
                    17.,
                    IconSurface::Group,
                    stats_tone,
                    p,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_search(window, cx);
                    this.settings_modal.update(cx, |m, cx| m.close(cx));
                    this.stats_modal.update(cx, |m, cx| m.toggle(window, cx));
                }))
                .tap_scale(TAP_SCALE_ICON),
            );

        div()
            .absolute()
            .top(px(16.))
            .right(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(search_slot)
            .child(app_buttons)
            .child(window_controls(window, p))
    }

    /// 右下角导入按钮（导入 / 解压中展示加载态并禁用重复触发）。
    pub(super) fn render_import_button(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let is_busy = self.import_flow.read(cx).is_busy();
        let btn = if is_busy {
            glass(
                div()
                    .id("import-game-busy")
                    .flex()
                    .flex_shrink_0()
                    .size(px(42.))
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .occlude()
                    .opacity(0.6)
                    .cursor_not_allowed()
                    .child(spinner("import-game-spinner", 18., p.ink)),
                p,
            )
            .into_any_element()
        } else {
            icon_button(
                "import-game",
                IconName::Plus,
                18.,
                IconSurface::Glass,
                IconTone::Default,
                p,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_search(window, cx);
                this.import_flow
                    .update(cx, |flow, cx| flow.start_import(window, cx));
            }))
            .tap_scale(TAP_SCALE_ICON)
            .into_any_element()
        };
        div().absolute().bottom(px(16.)).right(px(14.)).child(btn)
    }
}
