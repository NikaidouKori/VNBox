use std::rc::Rc;

use crate::ui::icon::Icon;
use gpui::{
    App, Div, ElementId, FontWeight, MouseButton, SharedString, Stateful, Window, div, prelude::*,
    px,
};
use gpui_kit::assets::IconName;

use crate::ui::surfaces::frosted_elevated;
use crate::ui::theme::Palette;

#[derive(Clone, Copy)]
pub struct SelectOption {
    pub value: &'static str,
    pub label: &'static str,
    pub description: Option<&'static str>,
}

/// 下拉菜单中的一项（运行时构造，支持动态选项）。
#[derive(Clone)]
pub struct PopoverItem {
    pub value: SharedString,
    pub label: SharedString,
    pub description: Option<SharedString>,
}

impl PopoverItem {
    pub fn new(value: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            description: None,
        }
    }

    pub fn described(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }
}

impl From<&SelectOption> for PopoverItem {
    fn from(opt: &SelectOption) -> Self {
        Self {
            value: opt.value.into(),
            label: opt.label.into(),
            description: opt.description.map(Into::into),
        }
    }
}

/// Apple 设置行右侧「当前值 >」无框下拉触发按钮。
pub fn select_trigger(
    id: impl Into<ElementId>,
    current_label: impl Into<SharedString>,
    open: bool,
    p: &Palette,
) -> Stateful<Div> {
    let ink = p.ink;
    div()
        .id(id)
        .flex()
        .min_w_0()
        .items_center()
        .gap_1()
        .rounded_lg()
        .py_1()
        .pl_2()
        .cursor_pointer()
        .text_size(px(15.))
        .text_color(p.ink_secondary)
        .hover(move |s| s.text_color(ink))
        .child(div().min_w_0().truncate().child(current_label.into()))
        .child(
            Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .size(px(16.))
            .text_color(p.ink_tertiary),
        )
}

/// 毛玻璃下拉选项菜单列表（配合 `anchored()` 或绝对定位浮层使用）。
pub fn popover_list(
    id: impl Into<ElementId>,
    items: &[PopoverItem],
    selected: &str,
    p: &Palette,
    on_pick: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
) -> Div {
    let id: ElementId = id.into();
    let menu_hover = p.menu_hover;
    let on_pick = Rc::new(on_pick);
    frosted_elevated(
        div()
            .occlude()
            .min_w(px(208.))
            .max_w(px(360.))
            .rounded(px(20.))
            .p(px(6.))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        p,
    )
    .children(items.iter().enumerate().map(|(ix, item)| {
        let is_selected = item.value.as_ref() == selected;
        let value = item.value.clone();
        let on_pick = on_pick.clone();
        div()
            .id((id.clone(), ix.to_string()))
            .flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .rounded(px(14.))
            .px_3()
            .py_2()
            .cursor_pointer()
            .hover(move |s| s.bg(menu_hover))
            .on_click(move |_, window, cx| on_pick(&value, window, cx))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(if is_selected {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(p.ink)
                            .child(item.label.clone()),
                    )
                    .when_some(item.description.clone(), |el, desc| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(p.ink_secondary)
                                .child(desc),
                        )
                    }),
            )
            .child(
                Icon::new(IconName::Check)
                    .size(px(16.))
                    .text_color(p.apple_blue)
                    .when(!is_selected, |el| el.opacity(0.)),
            )
    }))
}
