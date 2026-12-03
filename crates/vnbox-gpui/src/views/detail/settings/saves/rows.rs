//! 「存档管理」页的列表行：存档位与候选存档目录。

use gpui::{App, ClickEvent, Div, FontWeight, SharedString, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use vnbox_core::models::{SaveSlot, SaveSlotSource};
use vnbox_core::save_finder::SaveDirCandidate;

use crate::ui::settings::{
    BadgeTone, InlineIconTone, InlineNoteEditor, PillActionState, badge, inline_icon_button,
    pill_action,
};
use crate::ui::theme::Palette;
use crate::utils::{format_bytes, format_short_datetime, unix_to_iso};

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// 存档位行的 `group` 名称，用于悬停显示备注编辑按钮。
pub fn slot_group(index: usize) -> SharedString {
    format!("slot-row-{index}").into()
}

fn short_time(secs: i64) -> String {
    format_short_datetime(Some(&unix_to_iso(secs)))
}

fn detail_line(p: &Palette) -> Div {
    div()
        .mt(px(2.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(6.))
        .text_size(px(11.5))
        .text_color(p.ink_tertiary)
}

fn mono(text: impl Into<SharedString>) -> Div {
    div().font_family("Consolas").child(text.into())
}

pub struct SlotRow {
    pub index: usize,
    pub slot: SaveSlot,
    pub switching: bool,
    pub removing: bool,
    pub confirming_remove: bool,
    pub disabled: bool,
    pub note: InlineNoteEditor,
    pub on_switch: Handler,
    pub on_request_remove: Handler,
    pub on_cancel_remove: Handler,
    pub on_confirm_remove: Handler,
}

impl SlotRow {
    pub fn render(self, p: &Palette) -> Div {
        let (slot, ix) = (&self.slot, self.index);
        let is_active = slot.is_active;

        let title = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .truncate()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::MEDIUM)
                    .letter_spacing(-0.01)
                    .text_color(p.ink)
                    .child(slot.name.clone()),
            )
            .when(is_active, |el| {
                el.child(badge("当前使用", BadgeTone::Success, p))
            })
            .when(slot.source == SaveSlotSource::Auto, |el| {
                el.child(badge("自动", BadgeTone::Neutral, p))
            })
            .when(slot.source == SaveSlotSource::Import, |el| {
                el.child(badge("导入", BadgeTone::Accent, p))
            });

        let size = format_bytes(slot.size_bytes);
        let details = detail_line(p)
            .child(mono(short_time(slot.created_at)))
            .children(size.map(|size| div().flex().gap(px(6.)).child("·").child(mono(size))));

        let actions = if self.confirming_remove && !self.disabled {
            let (ink, danger_bg, danger_hover) = (p.ink, p.apple_red, p.apple_red.opacity(0.88));
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id(("slot-cancel-remove", ix))
                        .px_2()
                        .py_1()
                        .rounded_lg()
                        .cursor_pointer()
                        .text_size(px(13.))
                        .text_color(p.ink_secondary)
                        .hover(move |s| s.text_color(ink))
                        .on_click(self.on_cancel_remove)
                        .child("取消"),
                )
                .child(
                    div()
                        .id(("slot-confirm-remove", ix))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded_full()
                        .bg(danger_bg)
                        .px_3()
                        .py(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .hover(move |s| s.bg(danger_hover))
                        .on_click(self.on_confirm_remove)
                        .child("确认删除"),
                )
        } else {
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child({
                    let btn = inline_icon_button(
                        ("slot-remove", ix),
                        if self.removing {
                            IconName::LoaderCircle
                        } else {
                            IconName::Trash
                        },
                        14.,
                        InlineIconTone::Danger,
                        p,
                    );
                    if self.disabled {
                        btn.opacity(0.45).cursor_not_allowed()
                    } else {
                        btn.on_click(self.on_request_remove)
                    }
                })
                .child({
                    let (label, icon, state) = if self.switching {
                        ("切换中...", None, PillActionState::Busy)
                    } else if is_active {
                        ("使用中", Some(IconName::Check), PillActionState::Done)
                    } else if self.disabled {
                        (
                            "切换",
                            Some(IconName::ArrowLeftRight),
                            PillActionState::Busy,
                        )
                    } else {
                        (
                            "切换",
                            Some(IconName::ArrowLeftRight),
                            PillActionState::Primary,
                        )
                    };
                    let button = pill_action(("slot-switch", ix), label, icon, state, p);
                    if is_active || self.disabled {
                        button
                    } else {
                        button.on_click(self.on_switch)
                    }
                })
        };

        div()
            .group(slot_group(ix))
            .flex()
            .min_h(px(64.))
            .items_center()
            .justify_between()
            .gap_3()
            .px_5()
            .py_3()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(title)
                    .child(details)
                    .child(div().mt(px(4.)).child(self.note)),
            )
            .child(actions)
    }
}

pub struct CandidateRow {
    pub index: usize,
    pub candidate: SaveDirCandidate,
    pub selected: bool,
    pub on_select: Handler,
    pub on_open: Handler,
}

impl CandidateRow {
    pub fn render(self, p: &Palette) -> Div {
        let (cand, ix) = (&self.candidate, self.index);
        let percent = (cand.score * 100.0).round() as i32;
        let (tone, score_label) = if cand.score >= 0.75 {
            (BadgeTone::Success, format!("推荐 {percent}%"))
        } else if cand.score >= 0.45 {
            (BadgeTone::Accent, format!("匹配 {percent}%"))
        } else {
            (BadgeTone::Neutral, format!("匹配 {percent}%"))
        };

        let badges = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(badge(score_label, tone, p))
            .child(badge(cand.location_label.clone(), BadgeTone::Neutral, p))
            .when(cand.matched_after_play, |el| {
                el.child(badge("最近有更新", BadgeTone::Accent, p))
            });

        let files = if cand.file_count > 0 {
            format!("{} 个文件", cand.file_count)
        } else {
            "空文件夹".into()
        };
        let details = detail_line(p)
            .child(cand.reason.clone())
            .child("·")
            .child(mono(files))
            .children(
                format_bytes(i64::try_from(cand.total_size_bytes).unwrap_or(i64::MAX))
                    .map(|size| div().flex().gap(px(6.)).child("·").child(mono(size))),
            )
            .children(cand.modified_at.map(|secs| {
                div()
                    .flex()
                    .gap(px(6.))
                    .child("·")
                    .child(mono(format!("更新于 {}", short_time(secs))))
            }));

        let select = {
            let (label, icon, state) = if self.selected {
                ("已选用", Some(IconName::Check), PillActionState::Done)
            } else {
                ("选用", None, PillActionState::Primary)
            };
            let button = pill_action(("cand-select", ix), label, icon, state, p);
            if self.selected {
                button
            } else {
                button.on_click(self.on_select)
            }
        };

        div()
            .flex()
            .min_h(px(62.))
            .items_center()
            .justify_between()
            .gap_3()
            .px_5()
            .py_3()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(badges)
                    .child(
                        div()
                            .mt_1()
                            .truncate()
                            .font_family("Consolas")
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.ink)
                            .child(cand.path.clone()),
                    )
                    .child(details),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .child(
                        inline_icon_button(
                            ("cand-open", ix),
                            IconName::ExternalLink,
                            14.,
                            InlineIconTone::Default,
                            p,
                        )
                        .on_click(self.on_open),
                    )
                    .child(select),
            )
    }
}
