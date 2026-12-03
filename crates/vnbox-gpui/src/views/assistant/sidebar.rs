//! 独立检索页左侧会话导航栏：新建会话与历史会话列表（内联重命名与删除）。

use crate::ui::icon::Icon;
use crate::ui::input::Input;
use crate::ui::scroll::ScrollableElement as _;
use gpui::{Context, FontWeight, MouseButton, div, prelude::*, px};
use gpui_kit::assets::IconName;

use super::{AssistantView, SIDEBAR_WIDTH};
use crate::ui::motion::{TAP_SCALE_ICON, TAP_SCALE_PILL};
use crate::ui::overlay::stop_mouse;
use crate::ui::settings::{InlineIconTone, PillActionState, inline_icon_button, pill_action};
use crate::ui::surfaces::{empty_state_compact, frosted_elevated};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

const SESSION_ROW_GROUP: &str = "assistant-page-session-row";

impl AssistantView {
    pub(super) fn render_sidebar(&self, p: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let sessions = &store.history.sessions;
        let active_id = store.history.active_session_id.as_deref();
        let hover_bg = p.menu_hover;

        let header = div()
            .flex()
            .flex_shrink_0()
            .h(px(58.))
            .items_center()
            .justify_between()
            .px(px(16.))
            .border_b_1()
            .border_color(p.settings_divider)
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .letter_spacing(-0.01)
                    .text_color(p.ink)
                    .child("会话历史"),
            )
            .child(
                pill_action(
                    "assistant-sidebar-new",
                    "新建",
                    Some(IconName::Plus),
                    PillActionState::Primary,
                    p,
                )
                .on_click(cx.listener(|this, _, window, cx| this.create_new_session(window, cx)))
                .tap_scale(TAP_SCALE_PILL),
            );

        let list = if sessions.is_empty() {
            empty_state_compact("暂无历史会话", p).into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(10.))
                .children(sessions.iter().enumerate().map(|(ix, session)| {
                    let id = session.id.clone();
                    let is_active = active_id == Some(session.id.as_str());
                    let is_editing =
                        self.editing_session_id.as_deref() == Some(session.id.as_str());
                    let row_group = format!("{SESSION_ROW_GROUP}-{ix}");

                    let left = if is_editing {
                        div()
                            .min_w_0()
                            .flex_1()
                            .rounded(px(8.))
                            .bg(p.recessed)
                            .px_2()
                            .py(px(2.))
                            .on_mouse_down(MouseButton::Left, stop_mouse)
                            .child(
                                Input::new(&self.rename_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .h(px(22.))
                                    .px_0()
                                    .py_0()
                                    .text_size(px(13.))
                                    .text_color(p.ink),
                            )
                    } else {
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::MessageSquare).size(px(14.)).text_color(
                                if is_active {
                                    p.apple_blue
                                } else {
                                    p.ink_tertiary
                                },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(if is_active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if is_active { p.apple_blue } else { p.ink })
                                    .child(session.title.clone()),
                            )
                    };

                    let right = if is_editing {
                        let save_id = id.clone();
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(2.))
                            .on_mouse_down(MouseButton::Left, stop_mouse)
                            .child(
                                inline_icon_button(
                                    ("sidebar-rename-save", ix),
                                    IconName::Check,
                                    13.,
                                    InlineIconTone::Success,
                                    p,
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    let next =
                                        this.rename_input.read(cx).value().trim().to_string();
                                    this.editing_session_id = None;
                                    if !next.is_empty() {
                                        let sid = save_id.clone();
                                        this.store
                                            .update(cx, |s, cx| s.rename_session(&sid, next, cx));
                                    }
                                    this.focus_handle.focus(window, cx);
                                    cx.notify();
                                }))
                                .tap_scale(TAP_SCALE_ICON),
                            )
                            .child(
                                inline_icon_button(
                                    ("sidebar-rename-cancel", ix),
                                    IconName::X,
                                    13.,
                                    InlineIconTone::Default,
                                    p,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.editing_session_id = None;
                                    this.focus_handle.focus(window, cx);
                                    cx.notify();
                                }))
                                .tap_scale(TAP_SCALE_ICON),
                            )
                    } else {
                        let edit_id = id.clone();
                        let edit_title = session.title.clone();
                        let del_id = id.clone();
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(2.))
                            .opacity(0.)
                            .group_hover(row_group.clone(), |s| s.opacity(1.))
                            .on_mouse_down(MouseButton::Left, stop_mouse)
                            .child(
                                inline_icon_button(
                                    ("sidebar-edit", ix),
                                    IconName::Pencil,
                                    12.5,
                                    InlineIconTone::Default,
                                    p,
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.editing_session_id = Some(edit_id.clone());
                                    let title = edit_title.clone();
                                    this.rename_input.update(cx, |input, cx| {
                                        input.set_value(title, window, cx);
                                        input.focus(window, cx);
                                    });
                                    cx.notify();
                                }))
                                .tap_scale(TAP_SCALE_ICON),
                            )
                            .child(
                                inline_icon_button(
                                    ("sidebar-delete", ix),
                                    IconName::Trash,
                                    12.5,
                                    InlineIconTone::Danger,
                                    p,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let sid = del_id.clone();
                                    this.store.update(cx, |s, cx| s.delete_session(&sid, cx));
                                }))
                                .tap_scale(TAP_SCALE_ICON),
                            )
                    };

                    let select_id = id.clone();
                    div()
                        .id(("assistant-sidebar-session", ix))
                        .group(row_group)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .rounded(px(14.))
                        .px(px(11.))
                        .py(px(8.))
                        .cursor_pointer()
                        .map(|el| {
                            if is_active {
                                el.bg(p.apple_blue.opacity(0.14))
                            } else {
                                el.hover(move |s| s.bg(hover_bg))
                            }
                        })
                        .when(!is_editing, |el| {
                            el.on_click(cx.listener(move |this, _, window, cx| {
                                let sid = select_id.clone();
                                this.editing_session_id = None;
                                this.store.update(cx, |s, cx| s.select_session(sid, cx));
                                this.composer_input.update(cx, |i, cx| i.focus(window, cx));
                            }))
                        })
                        .child(left)
                        .child(right)
                }))
                .into_any_element()
        };

        frosted_elevated(
            div()
                .id("assistant-sessions-sidebar")
                .occlude()
                .w(px(SIDEBAR_WIDTH))
                .h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(28.)),
            p,
        )
        .shadow(p.shadow())
        .child(header)
        .child(
            div()
                .id("assistant-sidebar-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(list),
        )
    }
}
