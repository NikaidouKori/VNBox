use gpui::{
    AnyElement, Div, ElementId, FontWeight, IntoElement, SharedString, Stateful, Styled, div,
    prelude::*, px, relative,
};

use super::Feedback;
use crate::ui::surfaces::spinner;
use crate::ui::theme::Palette;

const CARD_RADIUS: f32 = 24.;
/// 卡片内侧圆角（减去 1px 边框），用于首尾行贴合卡片圆角（GPUI `overflow_hidden` 仅做矩形裁剪）。
pub(crate) const CARD_INNER_RADIUS: f32 = CARD_RADIUS - 1.;

type RowBuilder = Box<dyn FnOnce(bool, bool) -> AnyElement>;

/// 分组岛屿卡片：可选标题 / 右侧统计 + 圆角卡片 + 行间分隔线 + 底部说明（反馈优先于说明）。
#[derive(Default)]
pub struct SettingsGroup {
    title: Option<SharedString>,
    header_right: Option<SharedString>,
    footer: Option<SharedString>,
    feedback: Option<Feedback>,
    rows: Vec<RowBuilder>,
}

impl SettingsGroup {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn header_right(mut self, text: impl Into<SharedString>) -> Self {
        self.header_right = Some(text.into());
        self
    }

    pub fn footer(mut self, text: impl Into<SharedString>) -> Self {
        self.footer = Some(text.into());
        self
    }

    pub fn feedback(mut self, feedback: Option<&Feedback>) -> Self {
        self.feedback = feedback.cloned();
        self
    }

    pub fn row(mut self, row: impl Styled + IntoElement + 'static) -> Self {
        self.rows.push(Box::new(move |is_first, is_last| {
            row.when(is_first, |el| el.rounded_t(px(CARD_INNER_RADIUS)))
                .when(is_last, |el| el.rounded_b(px(CARD_INNER_RADIUS)))
                .into_any_element()
        }));
        self
    }

    pub fn rows<E: Styled + IntoElement + 'static>(
        mut self,
        rows: impl IntoIterator<Item = E>,
    ) -> Self {
        for row in rows {
            self = self.row(row);
        }
        self
    }

    pub fn build(self, p: &Palette) -> Div {
        let divider = p.settings_divider;
        let len = self.rows.len();
        let card = div()
            .w_full()
            .overflow_hidden()
            .rounded(px(CARD_RADIUS))
            .bg(p.settings_card_bg)
            .border_1()
            .border_color(p.settings_card_border)
            .children(
                self.rows
                    .into_iter()
                    .enumerate()
                    .flat_map(|(ix, build_row)| {
                        let sep =
                            (ix > 0).then(|| div().mx_5().h(px(1.)).bg(divider).into_any_element());
                        let row = build_row(ix == 0, ix + 1 == len);
                        sep.into_iter().chain(Some(row))
                    }),
            );

        let header = (self.title.is_some() || self.header_right.is_some()).then(|| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_5()
                .child(
                    div()
                        .text_size(px(13.))
                        .letter_spacing(-0.005)
                        .text_color(p.ink_secondary)
                        .children(self.title),
                )
                .children(self.header_right.map(|right| {
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(p.ink_tertiary)
                        .child(right)
                }))
        });

        let footer = match (self.feedback, self.footer) {
            (Some(fb), _) => Some((fb.color(p), fb.text)),
            (None, Some(text)) => Some((p.ink_secondary, text)),
            (None, None) => None,
        }
        .map(|(color, text)| {
            div()
                .px_5()
                .pt(px(2.))
                .text_size(px(12.5))
                .line_height(relative(1.48))
                .text_color(color)
                .child(text)
        });

        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(header)
            .child(card)
            .children(footer)
    }
}

/// `text-[15px]` 行标题。
fn row_title(title: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .text_size(px(15.))
        .letter_spacing(-0.01)
        .text_color(p.ink)
        .child(title.into())
}

/// 标准设置行：左侧标题（可选副标题），右侧控件右对齐。
pub fn settings_row(
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    right: impl IntoElement,
    p: &Palette,
) -> Div {
    div()
        .flex()
        .min_h(px(52.))
        .items_center()
        .justify_between()
        .gap_4()
        .px_5()
        .py_3()
        .child(
            div()
                .flex_shrink_0()
                .min_w_0()
                .child(row_title(title, p))
                .children(subtitle.map(|sub| {
                    div()
                        .mt(px(2.))
                        .text_size(px(12.))
                        .text_color(p.ink_secondary)
                        .child(sub)
                })),
        )
        .child(
            div()
                .flex()
                .min_w_0()
                .flex_1()
                .items_center()
                .justify_end()
                .gap_2()
                .child(right),
        )
}

/// 纵向设置行：标题（右侧可选当前值）在上，控件主体在下。
pub fn settings_row_vertical(
    title: impl Into<SharedString>,
    right_value: Option<SharedString>,
    body: impl IntoElement,
    p: &Palette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .px_5()
        .py(px(14.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(row_title(title, p))
                .children(right_value.map(|val| {
                    div()
                        .flex_shrink_0()
                        .text_size(px(14.))
                        .text_color(p.ink_secondary)
                        .child(val)
                })),
        )
        .child(body)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum ActionTone {
    #[default]
    Accent,
    Danger,
}

/// 整行可点击的操作行（蓝色 / 红色文字，可显示加载中与右侧附注）。
pub struct SettingsActionRow {
    id: ElementId,
    label: SharedString,
    tone: ActionTone,
    loading: bool,
    disabled: bool,
    trailing: Option<SharedString>,
}

impl SettingsActionRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            tone: ActionTone::Accent,
            loading: false,
            disabled: false,
            trailing: None,
        }
    }

    pub fn tone(mut self, tone: ActionTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn trailing(mut self, trailing: impl Into<SharedString>) -> Self {
        self.trailing = Some(trailing.into());
        self
    }

    pub fn build(self, p: &Palette) -> Stateful<Div> {
        let color = match self.tone {
            ActionTone::Accent => p.apple_blue,
            ActionTone::Danger => p.apple_red,
        };
        let hover_bg = p.recessed;
        let spinner_id = ElementId::Name(format!("{}-spinner", self.id).into());
        div()
            .id(self.id)
            .flex()
            .min_h(px(52.))
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_5()
            .py_3()
            .text_size(px(15.))
            .font_weight(FontWeight::NORMAL)
            .letter_spacing(-0.01)
            .text_color(color)
            .map(|el| {
                if self.disabled || self.loading {
                    el.opacity(0.45).cursor_not_allowed()
                } else {
                    el.cursor_pointer().hover(move |s| s.bg(hover_bg))
                }
            })
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .when(self.loading, |el| el.child(spinner(spinner_id, 16., color)))
                    .child(div().truncate().child(self.label)),
            )
            .children(self.trailing.map(|text| {
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(14.))
                    .text_color(p.ink_tertiary)
                    .child(text)
            }))
    }
}
