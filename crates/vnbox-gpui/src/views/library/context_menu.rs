//! 卡片右键菜单。

use std::rc::Rc;

use crate::ui::icon::Icon;
use gpui::{
    AnimationExt as _, AnyElement, App, ClickEvent, Context, Div, FontWeight, Hsla, MouseButton,
    MouseDownEvent, SharedString, SpringAnimation, Stateful, Window, anchored, deferred, div,
    point, prelude::*, px,
};
use gpui_kit::assets::IconName;
use vnbox_core::models::GameStatus;

use super::{LibraryView, MenuGame};
use crate::state::library::MediaKind;
use crate::ui::motion::SPRING_CONTROL;
use crate::ui::overlay::stop_mouse;
use crate::ui::surfaces::frosted_elevated;
use crate::ui::theme::Palette;

struct MenuItem {
    id: &'static str,
    icon: IconName,
    label: SharedString,
    /// 勾选型菜单项：`Some((checked, 勾选色))`
    check: Option<(bool, Hsla)>,
    danger: bool,
    disabled: bool,
}

impl MenuItem {
    fn new(id: &'static str, icon: IconName, label: impl Into<SharedString>) -> Self {
        Self {
            id,
            icon,
            label: label.into(),
            check: None,
            danger: false,
            disabled: false,
        }
    }

    fn render(self, p: &Palette) -> Stateful<Div> {
        let checked = self.check.is_some_and(|(c, _)| c);
        let check_color = self.check.map(|(_, color)| color).unwrap_or(p.ink);
        let icon_color = if checked {
            Some(check_color)
        } else if !self.danger {
            Some(p.ink_secondary)
        } else {
            None
        };
        let (menu_hover, red_hover) = (p.menu_hover, p.apple_red.opacity(0.12));
        div()
            .id(self.id)
            .flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .rounded(px(14.))
            .px_3()
            .py_2()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .map(|el| {
                if self.disabled {
                    el.text_color(p.ink_tertiary)
                        .opacity(0.5)
                        .cursor_not_allowed()
                } else if self.danger {
                    el.text_color(p.apple_red)
                        .cursor_pointer()
                        .hover(move |s| s.bg(red_hover))
                } else {
                    el.text_color(p.ink)
                        .cursor_pointer()
                        .hover(move |s| s.bg(menu_hover))
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        Icon::new(self.icon)
                            .size(px(16.))
                            .when_some(icon_color, |icon, color| icon.text_color(color)),
                    )
                    .child(self.label),
            )
            .when(checked, |el| {
                el.child(
                    Icon::new(IconName::Check)
                        .size(px(14.))
                        .text_color(check_color),
                )
            })
    }
}

fn menu_separator(p: &Palette) -> Div {
    div().mx(px(10.)).my_1().h(px(1.)).bg(p.settings_divider)
}

/// 关闭菜单后再对目标游戏执行操作。
fn menu_action(
    game: &Rc<MenuGame>,
    cx: &Context<LibraryView>,
    action: impl Fn(&mut LibraryView, Rc<MenuGame>, &mut Context<LibraryView>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let game = game.clone();
    cx.listener(move |this, _, _, cx| {
        this.close_menu(cx);
        action(this, game.clone(), cx);
    })
}

impl LibraryView {
    pub(super) fn render_context_menu(
        &self,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.menu.value()?;
        let open = self.menu.is_open();
        let game = &menu.game;
        let finished = game.status == GameStatus::Finished;
        let shelved = game.status == GameStatus::Shelved;
        let can_delete_from_disk = !game.install_dir.is_empty();

        let panel = frosted_elevated(
            div()
                .id("game-context-menu")
                .occlude()
                .min_w(px(192.))
                .rounded(px(20.))
                .p(px(6.))
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, stop_mouse)
                .on_mouse_down(MouseButton::Right, stop_mouse),
            p,
        )
        .child(
            MenuItem {
                check: Some((finished, p.success)),
                ..MenuItem::new(
                    "menu-finished",
                    IconName::CircleCheck,
                    if finished {
                        "取消已通关"
                    } else {
                        "标记为已通关"
                    },
                )
            }
            .render(p)
            .on_click(menu_action(game, cx, |this, g, cx| {
                this.set_status(&g, GameStatus::Finished, cx)
            })),
        )
        .child(
            MenuItem {
                check: Some((shelved, p.ink)),
                ..MenuItem::new(
                    "menu-shelved",
                    IconName::Archive,
                    if shelved {
                        "取消搁置"
                    } else {
                        "标记为已搁置"
                    },
                )
            }
            .render(p)
            .on_click(menu_action(game, cx, |this, g, cx| {
                this.set_status(&g, GameStatus::Shelved, cx)
            })),
        )
        .child(menu_separator(p))
        .child(
            MenuItem::new("menu-cover", IconName::Image, "更换封面")
                .render(p)
                .on_click(menu_action(game, cx, |this, g, cx| {
                    this.change_media(g, MediaKind::Cover, cx)
                })),
        )
        .child(
            MenuItem::new("menu-background", IconName::Wallpaper, "更换横幅图")
                .render(p)
                .on_click(menu_action(game, cx, |this, g, cx| {
                    this.change_media(g, MediaKind::Background, cx)
                })),
        )
        .child(menu_separator(p))
        .child(
            MenuItem::new("menu-delete", IconName::Trash, "从库中移除")
                .render(p)
                .on_click(menu_action(game, cx, |this, g, cx| {
                    this.request_delete(g, false, cx)
                })),
        )
        .child(
            MenuItem {
                danger: true,
                disabled: !can_delete_from_disk,
                ..MenuItem::new("menu-delete-disk", IconName::FolderX, "删除本地文件")
            }
            .render(p)
            .when(can_delete_from_disk, |el| {
                el.on_click(menu_action(game, cx, |this, g, cx| {
                    this.request_delete(g, true, cx)
                }))
            }),
        )
        .with_spring(
            "game-context-menu-spring",
            SpringAnimation::new(SPRING_CONTROL).to(open).from(false),
            |el, phase| {
                let t = phase.clamp(0.0..=1.0);
                el.opacity(t.0)
                    .layer_scale_origin(point(0.0, 0.0))
                    .layer_scale(t.interpolate(0.94, 1.0))
                    .layer_translate(point(px(0.), t.interpolate(px(-4.), px(0.))))
            },
        );

        let close = cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_menu(cx));
        let close_right = cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_menu(cx));
        Some(
            deferred(
                div()
                    .id("game-context-menu-overlay")
                    .absolute()
                    .inset_0()
                    .when(open, |el| {
                        el.occlude()
                            .on_mouse_down(MouseButton::Left, close)
                            .on_mouse_down(MouseButton::Right, close_right)
                            .on_scroll_wheel(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                    })
                    .child(
                        anchored()
                            .position(menu.position)
                            .snap_to_window_with_margin(px(12.))
                            .child(panel),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}
