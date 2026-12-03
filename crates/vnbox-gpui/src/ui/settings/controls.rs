use crate::ui::icon::Icon;
use crate::ui::input::{Input, InputState, Textarea, TextareaState};
use gpui::{
    App, ClickEvent, Div, ElementId, Entity, FontWeight, Hsla, IntoElement, SharedString, Stateful,
    Styled, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;

use crate::ui::theme::Palette;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FeedbackTone {
    Success,
    Warning,
    Error,
    Info,
}

/// 设置分组底部的结果反馈。
#[derive(Clone)]
pub struct Feedback {
    tone: FeedbackTone,
    pub text: SharedString,
}

impl Feedback {
    fn new(tone: FeedbackTone, text: impl Into<SharedString>) -> Self {
        Self {
            tone,
            text: text.into(),
        }
    }

    pub fn success(text: impl Into<SharedString>) -> Self {
        Self::new(FeedbackTone::Success, text)
    }

    pub fn warning(text: impl Into<SharedString>) -> Self {
        Self::new(FeedbackTone::Warning, text)
    }

    pub fn error(text: impl Into<SharedString>) -> Self {
        Self::new(FeedbackTone::Error, text)
    }

    pub fn info(text: impl Into<SharedString>) -> Self {
        Self::new(FeedbackTone::Info, text)
    }

    pub fn color(&self, p: &Palette) -> Hsla {
        match self.tone {
            FeedbackTone::Success => p.success,
            FeedbackTone::Warning => p.warning,
            FeedbackTone::Error => p.apple_red,
            FeedbackTone::Info => p.ink_secondary,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Accent,
    Success,
    Neutral,
}

pub fn badge(label: impl Into<SharedString>, tone: BadgeTone, p: &Palette) -> Div {
    let (bg, fg) = match tone {
        BadgeTone::Accent => (p.apple_blue.opacity(0.12), p.apple_blue),
        BadgeTone::Success => (p.success.opacity(0.14), p.success),
        BadgeTone::Neutral => (p.recessed, p.ink_secondary),
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .rounded_full()
        .bg(bg)
        .px_2()
        .py(px(2.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InlineIconTone {
    Default,
    Danger,
    Success,
    Accent,
}

/// 设置行内 28×28 的圆形图标按钮。
pub fn inline_icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    icon_size: f32,
    tone: InlineIconTone,
    p: &Palette,
) -> Stateful<Div> {
    let (fg, hover_bg, hover_fg) = match tone {
        InlineIconTone::Default => (p.ink_tertiary, p.recessed_hover, p.ink),
        InlineIconTone::Danger => (p.ink_tertiary, p.apple_red.opacity(0.10), p.apple_red),
        InlineIconTone::Success => (p.success, p.success.opacity(0.12), p.success),
        InlineIconTone::Accent => (p.apple_blue, p.apple_blue.opacity(0.12), p.apple_blue),
    };
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .size(px(28.))
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .text_color(fg)
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .child(Icon::new(icon).size(px(icon_size)))
}

/// 设置行右侧的无框嵌入式输入框。
pub fn inline_input(
    state: &Entity<InputState>,
    monospace: bool,
    password: bool,
    p: &Palette,
) -> impl IntoElement {
    div().w_full().min_w_0().child(
        Input::new(state)
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .h(px(26.))
            .px_0()
            .py_0()
            .text_right()
            .text_color(p.ink)
            .map(|el| {
                if monospace {
                    el.font_family("Consolas").text_size(px(13.5))
                } else {
                    el.text_size(px(14.5))
                }
            })
            .when(password, |el| el.mask_toggle()),
    )
}

/// 卡片内无框多行文本编辑框。
pub fn inline_textarea(
    state: &Entity<TextareaState>,
    height_px: f32,
    monospace: bool,
    p: &Palette,
) -> impl IntoElement {
    div().w_full().min_w_0().child(
        Textarea::new(state)
            .appearance(false)
            .bordered(false)
            .h(px(height_px))
            .px_0()
            .py(px(2.))
            .text_color(p.ink)
            .map(|el| {
                if monospace {
                    el.font_family("Consolas").text_size(px(12.5))
                } else {
                    el.text_size(px(13.5))
                }
            }),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PillActionState {
    /// 蓝底白字的可执行动作。
    Primary,
    /// 绿色「已完成 / 已启用」状态，不可再点击。
    Done,
    /// 处理中（半透明、不可点击）。
    Busy,
}

/// 列表行右侧的圆角胶囊操作按钮（切换 / 选用 / 应用）。
pub fn pill_action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    state: PillActionState,
    p: &Palette,
) -> Stateful<Div> {
    let el = div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .rounded_full()
        .px_3()
        .py(px(6.))
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM);
    let el = match state {
        PillActionState::Primary => {
            let hover = p.apple_blue.opacity(0.9);
            el.bg(p.apple_blue)
                .text_color(gpui::white())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
        }
        PillActionState::Done => el.bg(p.success.opacity(0.14)).text_color(p.success),
        PillActionState::Busy => el
            .bg(p.apple_blue)
            .text_color(gpui::white())
            .opacity(0.6)
            .cursor_not_allowed(),
    };
    el.children(icon.map(|icon| Icon::new(icon).size(px(14.)).into_any_element()))
        .child(label.into())
}

/// 带删除按钮的标签胶囊。
pub fn tag_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    p: &Palette,
) -> Div {
    let (hover_bg, accent) = (p.apple_blue.opacity(0.2), p.apple_blue);
    div()
        .flex()
        .items_center()
        .gap_1()
        .rounded_full()
        .bg(p.apple_blue.opacity(0.12))
        .py(px(2.))
        .pr(px(6.))
        .pl(px(10.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(accent)
        .child(label.into())
        .child(
            div()
                .id(id)
                .flex()
                .size(px(16.))
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(on_remove)
                .child(Icon::new(IconName::X).size(px(10.))),
        )
}

/// 卡片内带凹陷底色与细边框的单行输入框。
pub fn boxed_input(state: &Entity<InputState>, p: &Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(34.))
        .flex()
        .items_center()
        .rounded(px(12.))
        .border_1()
        .border_color(p.glass_border_subtle)
        .bg(p.recessed)
        .px(px(10.))
        .child(
            Input::new(state)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .h(px(24.))
                .px_0()
                .py_0()
                .text_size(px(13.5))
                .text_color(p.ink),
        )
}
