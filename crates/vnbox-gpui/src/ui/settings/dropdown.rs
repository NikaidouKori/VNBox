use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, ElementId, IntoElement, MouseButton, Pixels, Point, RenderOnce,
    SharedString, Window, anchored, deferred, div, point, prelude::*, px,
};

use super::select::{PopoverItem, popover_list, select_trigger};
use crate::ui::theme::Palette;

/// 自带展开状态的下拉选择：点击触发按钮在点击处弹出毛玻璃菜单，状态保存在元素自身的 keyed state 中。
#[derive(IntoElement)]
pub struct Dropdown {
    id: ElementId,
    items: Vec<PopoverItem>,
    value: SharedString,
    on_change: Option<ChangeHandler>,
}

impl Dropdown {
    pub fn new(
        id: impl Into<ElementId>,
        items: Vec<PopoverItem>,
        value: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            items,
            value: value.into(),
            on_change: None,
        }
    }

    pub fn on_change(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

type ChangeHandler = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;
type OpenState = Option<Point<Pixels>>;

impl RenderOnce for Dropdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::get(cx);
        let open = window.use_keyed_state(self.id.clone(), cx, |_, _| OpenState::None);
        let anchor_at = *open.read(cx);
        let label = self
            .items
            .iter()
            .find(|item| item.value == self.value)
            .or(self.items.first())
            .map(|item| item.label.clone())
            .unwrap_or_default();

        let trigger = select_trigger((self.id.clone(), "trigger"), label, anchor_at.is_some(), &p)
            .on_click({
                let open = open.clone();
                move |event, _, cx| {
                    let position = event.position();
                    open.update(cx, |state, cx| {
                        *state = Some(position);
                        cx.notify();
                    });
                }
            });

        div()
            .min_w_0()
            .child(trigger)
            .children(anchor_at.map(|position| self.render_menu(position, open, window, &p)))
    }
}

impl Dropdown {
    fn render_menu(
        &self,
        position: Point<Pixels>,
        open: gpui::Entity<OpenState>,
        window: &Window,
        p: &Palette,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let close = {
            let open = open.clone();
            Rc::new(move |cx: &mut App| {
                open.update(cx, |state, cx| {
                    *state = None;
                    cx.notify();
                });
            })
        };
        let on_change = self.on_change.clone();
        let list = popover_list(
            (self.id.clone(), "list"),
            &self.items,
            self.value.as_ref(),
            p,
            {
                let close = close.clone();
                move |value, window, cx| {
                    close(cx);
                    if let Some(on_change) = &on_change {
                        on_change(value, window, cx);
                    }
                }
            },
        );
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id((self.id.clone(), "backdrop"))
                    .occlude()
                    .w(viewport.width)
                    .h(viewport.height)
                    .on_mouse_down(MouseButton::Left, {
                        let close = close.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            close(cx);
                        }
                    })
                    .on_mouse_down(MouseButton::Right, {
                        let close = close.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            close(cx);
                        }
                    })
                    .on_scroll_wheel(move |_, _, cx| close(cx))
                    .child(
                        anchored()
                            .position(position)
                            .anchor(Anchor::TopRight)
                            .snap_to_window_with_margin(px(12.))
                            .child(list),
                    ),
            ),
        )
        .with_priority(8)
        .into_any_element()
    }
}
