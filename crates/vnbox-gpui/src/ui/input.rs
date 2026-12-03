//! 基于 `gpui_kit::base::input` 的无框输入框与多行文本域封装（含液态玻璃右键菜单）。

use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, Context, DefiniteLength, Edges, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Pixels,
    Point, Rems, Render, RenderOnce, Role, StatefulInteractiveElement as _, StyleRefinement,
    Styled, TextAlign, Window, anchored, deferred, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::assets::IconName;
pub use gpui_kit::base::input::{InputEvent, InputState, TextareaState};
use gpui_kit::base::{
    InputBase, StyledExt as _,
    input::{Copy, Cut, InputContextMenuCapabilities, InputEditorStyle, Paste, SelectAll},
};

use crate::ui::icon::Icon;
use crate::ui::overlay::stop_mouse;
use crate::ui::surfaces::frosted_elevated;
use crate::ui::theme::Palette;

fn palette_editor_style(p: &Palette, fg_override: Option<gpui::Hsla>) -> InputEditorStyle {
    InputEditorStyle {
        foreground: fg_override.unwrap_or(p.ink),
        muted_foreground: p.ink_tertiary,
        background: gpui::transparent_black(),
        border: p.glass_border_subtle,
        selection: p.apple_blue.opacity(0.28),
        caret: p.apple_blue,
        ..Default::default()
    }
}

struct InputContextMenu {
    open: Option<(Point<Pixels>, InputContextMenuCapabilities, FocusHandle)>,
}

impl InputContextMenu {
    fn show(
        &mut self,
        pos: Point<Pixels>,
        caps: InputContextMenuCapabilities,
        target: FocusHandle,
        cx: &mut Context<Self>,
    ) {
        self.open = Some((pos, caps, target));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            cx.notify();
        }
    }
}

impl Render for InputContextMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((position, caps, target)) = self.open.clone() else {
            return div().into_any_element();
        };
        let p = Palette::get(cx);
        let editable = caps.is_editable();
        let copyable = caps.is_copyable();
        let hover_bg = p.menu_hover;
        let viewport = window.viewport_size();

        let item = |id: &'static str,
                    label: &'static str,
                    enabled: bool,
                    action: Box<dyn Action>,
                    target: FocusHandle,
                    cx: &Context<Self>| {
            let el = div()
                .id(id)
                .flex()
                .w_full()
                .items_center()
                .rounded(px(10.))
                .px_3()
                .py(px(6.))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM);
            if enabled {
                el.text_color(p.ink)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close(cx);
                        target.focus(window, cx);
                        window.dispatch_action(action.boxed_clone(), cx);
                    }))
                    .child(label)
            } else {
                el.text_color(p.ink_tertiary).opacity(0.55).child(label)
            }
        };

        let panel = frosted_elevated(
            div()
                .w(px(132.))
                .rounded(px(14.))
                .p(px(5.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, stop_mouse)
                .on_mouse_down(MouseButton::Right, stop_mouse),
            &p,
        )
        .child(item(
            "input-ctx-cut",
            "剪切",
            editable && copyable,
            Box::new(Cut),
            target.clone(),
            cx,
        ))
        .child(item(
            "input-ctx-copy",
            "复制",
            copyable,
            Box::new(Copy),
            target.clone(),
            cx,
        ))
        .child(item(
            "input-ctx-paste",
            "粘贴",
            editable,
            Box::new(Paste),
            target.clone(),
            cx,
        ))
        .child(div().my(px(2.)).mx_2().h(px(1.)).bg(p.settings_divider))
        .child(item(
            "input-ctx-select-all",
            "全选",
            !caps.is_disabled(),
            Box::new(SelectAll),
            target,
            cx,
        ));

        let close_left = cx.listener(|this, _: &MouseDownEvent, _, cx| this.close(cx));
        let close_right = cx.listener(|this, _: &MouseDownEvent, _, cx| this.close(cx));
        deferred(
            anchored().position(gpui::point(px(0.), px(0.))).child(
                div()
                    .id("input-ctx-backdrop")
                    .w(viewport.width)
                    .h(viewport.height)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, close_left)
                    .on_mouse_down(MouseButton::Right, close_right)
                    .on_scroll_wheel(cx.listener(|this, _, _, cx| this.close(cx)))
                    .child(
                        anchored()
                            .position(position)
                            .snap_to_window_with_margin(px(12.))
                            .child(panel),
                    ),
            ),
        )
        .with_priority(20)
        .into_any_element()
    }
}

fn attach_context_menu<M: gpui_kit::base::input::InputModeKind>(
    state: &Entity<gpui_kit::base::input::InputBaseState<M>>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let menu = window
        .use_keyed_state(("input-ctx-menu", state.entity_id()), cx, |_, _| {
            InputContextMenu { open: None }
        })
        .clone();
    let menu_for_cb = menu.clone();
    state.update(cx, |s, _| {
        let target = s.presentation().focus_handle().clone();
        s.on_context_menu(Rc::new(move |_, caps, pos, _, cx| {
            let target = target.clone();
            menu_for_cb.update(cx, |m, cx| m.show(pos, caps, target, cx));
        }));
    });
    menu.into_any_element()
}

#[derive(IntoElement)]
pub struct Input {
    state: Entity<InputState>,
    style: StyleRefinement,
    disabled: bool,
    readonly: bool,
    mask_toggle: bool,
}

impl Input {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            disabled: false,
            readonly: false,
            mask_toggle: false,
        }
    }

    pub fn appearance(self, _: bool) -> Self {
        self
    }

    pub fn bordered(self, _: bool) -> Self {
        self
    }

    pub fn focus_bordered(self, _: bool) -> Self {
        self
    }

    pub fn mask_toggle(mut self) -> Self {
        self.mask_toggle = true;
        self
    }
}

impl Styled for Input {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const LINE_HEIGHT: Rems = Rems(1.25);
        let p = Palette::get(cx);
        let text_align = self.style.text.text_align.unwrap_or(TextAlign::Left);
        let fg = self.style.text.color;
        let disabled = self.disabled;
        let readonly = self.readonly;
        let state = self.state;
        let menu_el = attach_context_menu(&state, window, cx);

        let (focused, masked, placeholder) = state.update(cx, |s, cx| {
            s.set_editor_style(palette_editor_style(&p, fg));
            s.set_editor_paddings(Edges::default());
            s.set_disabled(disabled, cx);
            s.set_readonly(readonly, cx);
            s.set_text_align(text_align, cx);
            let pres = s.presentation();
            let focused = !pres.is_disabled() && s.has_selection_focus(window, cx);
            let placeholder = (!pres.placeholder().is_empty()).then(|| pres.placeholder().clone());
            (focused, pres.is_masked(), placeholder)
        });

        let frame_focus = window
            .use_keyed_state(("input-frame-focus", state.entity_id()), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();

        InputBase::new(("input", state.entity_id()))
            .focused(focused || frame_focus.contains_focused(window, cx))
            .disabled(disabled)
            .track_focus(&frame_focus)
            .role(if masked {
                Role::PasswordInput
            } else {
                Role::TextInput
            })
            .when_some(placeholder, |el, ph| el.aria_placeholder(ph))
            .when(disabled, |el| {
                el.capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
            })
            .flex()
            .size_full()
            .items_center()
            .gap(px(6.))
            .line_height(LINE_HEIGHT)
            .refine_style(&self.style)
            .child(div().flex_1().min_w_0().child(state.clone()))
            .when(self.mask_toggle, |el| {
                let icon = if masked {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                };
                let (fg, hover_fg, hover_bg) = (p.ink_tertiary, p.ink, p.recessed_hover);
                el.child(
                    div()
                        .id(("input-mask-toggle", state.entity_id()))
                        .flex()
                        .flex_shrink_0()
                        .size(px(22.))
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .text_color(fg)
                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                        .on_click(move |_, window, cx| {
                            state.update(cx, |s, cx| s.toggle_masked(window, cx));
                        })
                        .child(Icon::new(icon).size(px(14.))),
                )
            })
            .child(menu_el)
    }
}

#[derive(IntoElement)]
pub struct Textarea {
    state: Entity<TextareaState>,
    style: StyleRefinement,
    height: Option<DefiniteLength>,
    disabled: bool,
    readonly: bool,
}

impl Textarea {
    pub fn new(state: &Entity<TextareaState>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            height: None,
            disabled: false,
            readonly: false,
        }
    }

    pub fn h(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.height = Some(height.into());
        self
    }

    pub fn appearance(self, _: bool) -> Self {
        self
    }

    pub fn bordered(self, _: bool) -> Self {
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for Textarea {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Textarea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const LINE_HEIGHT: Rems = Rems(1.25);
        let p = Palette::get(cx);
        let text_align = self.style.text.text_align.unwrap_or(TextAlign::Left);
        let fg = self.style.text.color;
        let disabled = self.disabled;
        let readonly = self.readonly;
        let state = self.state;
        let menu_el = attach_context_menu(&state, window, cx);

        let (focused, placeholder) = state.update(cx, |s, cx| {
            s.set_editor_style(palette_editor_style(&p, fg));
            s.set_editor_paddings(Edges::default());
            s.set_disabled(disabled, cx);
            s.set_readonly(readonly, cx);
            s.set_text_align(text_align, cx);
            let pres = s.presentation();
            let focused = !pres.is_disabled() && s.has_selection_focus(window, cx);
            let placeholder = (!pres.placeholder().is_empty()).then(|| pres.placeholder().clone());
            (focused, placeholder)
        });

        let frame_focus = window
            .use_keyed_state(("textarea-frame-focus", state.entity_id()), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();

        InputBase::new(("textarea", state.entity_id()))
            .focused(focused || frame_focus.contains_focused(window, cx))
            .disabled(disabled)
            .track_focus(&frame_focus)
            .role(Role::MultilineTextInput)
            .when_some(placeholder, |el, ph| el.aria_placeholder(ph))
            .when(disabled, |el| {
                el.capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
            })
            .flex()
            .w_full()
            .h_auto()
            .when_some(self.height, |el, h| el.h(h))
            .line_height(LINE_HEIGHT)
            .refine_style(&self.style)
            .child(div().relative().size_full().flex_1().min_w_0().child(state))
            .child(menu_el)
    }
}
