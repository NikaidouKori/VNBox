//! 导入流程中的全部弹窗：解压进度、解压密码、元数据刮削与错误提示。

use std::time::Duration;

use crate::ui::icon::Icon;
use crate::ui::input::{Input, InputState};
use crate::ui::scroll::ScrollableElement as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Context, Div, Entity, FontWeight,
    IntoElement as _, MouseButton, ObjectFit, SharedString, SpringAnimation, div, img, prelude::*,
    px, relative,
};
use gpui_kit::assets::IconName;
use vnbox_core::extractor::{ExtractProgress, ExtractStage};
use vnbox_core::scraper::ScrapedMetadata;

use super::GameImportFlow;
use crate::state::covers::Cover;
use crate::ui::alert::{AlertDialog, note_block};
use crate::ui::motion::{SPRING_CONTROL, TAP_SCALE_PILL};
use crate::ui::overlay::{modal_layer, pop_in, stop_mouse};
use crate::ui::settings::{BadgeTone, badge};
use crate::ui::surfaces::{DialogTone, dialog_button, frosted_alert, spinner};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

fn format_stage_label(progress: Option<&ExtractProgress>) -> String {
    match progress.map(|p| p.stage) {
        Some(ExtractStage::Extracting) => "正在解压".into(),
        Some(ExtractStage::ExtractingNested) => format!(
            "正在解压内层压缩包（第 {} 层）",
            progress.map_or(1, |p| p.depth)
        ),
        Some(ExtractStage::Completed) => "解压完成".into(),
        _ => "正在检查压缩包".into(),
    }
}

fn dialog_header(
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    p: &Palette,
) -> Div {
    div()
        .child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(relative(1.32))
                .letter_spacing(-0.018)
                .text_color(p.ink)
                .child(title.into()),
        )
        .child(
            div()
                .mt(px(6.))
                .text_size(px(13.5))
                .line_height(relative(1.48))
                .text_color(p.ink_secondary)
                .child(subtitle.into()),
        )
}

fn modal_input_box(
    input: &Entity<InputState>,
    monospace: bool,
    leading_icon: Option<IconName>,
    p: &Palette,
) -> Div {
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .h(px(40.))
        .items_center()
        .gap_2()
        .rounded(px(14.))
        .border_1()
        .border_color(p.glass_border_subtle)
        .bg(p.recessed)
        .px(px(14.))
        .children(leading_icon.map(|icon| Icon::new(icon).size(px(16.)).text_color(p.ink_tertiary)))
        .child(
            div().flex_1().min_w_0().child(
                Input::new(input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .h(px(24.))
                    .px_0()
                    .py_0()
                    .text_color(p.ink)
                    .map(|el| {
                        if monospace {
                            el.font_family("Consolas").text_size(px(13.5))
                        } else {
                            el.text_size(px(13.5))
                        }
                    }),
            ),
        )
}

fn error_banner(message: impl Into<SharedString>, p: &Palette) -> Div {
    note_block(p)
        .mt_0()
        .rounded(px(12.))
        .bg(p.apple_red.opacity(0.12))
        .text_color(p.apple_red)
        .child(message.into())
}

impl GameImportFlow {
    /// 压缩包解压进度弹窗（不可手动关闭）。
    pub(super) fn render_extract_progress_dialog(&self, p: &Palette) -> Option<AnyElement> {
        let state = self.extract_progress.value()?;
        let open = self.extract_progress.is_open();
        let progress = state.progress.as_ref();

        let archive_name = progress
            .map(|pr| pr.archive_name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&state.archive_name)
            .to_string();
        let bar_fraction = progress.map(|pr| f32::from(pr.percent.clamp(4, 100)) / 100.);
        let is_completed = matches!(progress.map(|pr| pr.stage), Some(ExtractStage::Completed));
        let current_file = progress
            .and_then(|pr| pr.current_file.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| match progress.map(|pr| pr.stage) {
                Some(ExtractStage::Extracting | ExtractStage::ExtractingNested) => {
                    "正在准备文件...".into()
                }
                Some(ExtractStage::Completed) => "解压完成".into(),
                _ => "正在检查压缩包与常用密码...".into(),
            });

        let indicator: AnyElement = match progress {
            Some(pr) => div()
                .flex_shrink_0()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.ink_secondary)
                .child(format!("{}%", pr.percent))
                .into_any_element(),
            None => spinner("import-extract-spinner", 16., p.apple_blue).into_any_element(),
        };

        let panel = frosted_alert(
            div()
                .id("import-extract-panel")
                .occlude()
                .w(px(380.))
                .max_w_full()
                .p_6()
                .rounded(px(32.))
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, stop_mouse),
            p,
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .line_height(relative(1.3))
                                .letter_spacing(-0.015)
                                .text_color(p.ink)
                                .child(format_stage_label(progress)),
                        )
                        .child(
                            div()
                                .mt_1()
                                .truncate()
                                .text_size(px(12.5))
                                .line_height(relative(1.35))
                                .text_color(p.ink_secondary)
                                .child(archive_name),
                        ),
                )
                .child(indicator),
        )
        .child(
            div()
                .relative()
                .mt_4()
                .h(px(8.))
                .w_full()
                .overflow_hidden()
                .rounded_full()
                .bg(p.toggle_track)
                .child(match bar_fraction {
                    Some(fraction) => div()
                        .relative()
                        .h_full()
                        .overflow_hidden()
                        .rounded_full()
                        .bg(p.apple_blue)
                        .when(!is_completed, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .w(relative(0.35))
                                    .rounded_full()
                                    .bg(gpui::white().opacity(0.28))
                                    .with_animation(
                                        "import-extract-bar-shimmer",
                                        Animation::new(Duration::from_millis(1400)).repeat(),
                                        |el, delta| {
                                            let eased = delta * delta * (3.0 - 2.0 * delta);
                                            el.left(relative(-0.35 + eased * 1.35))
                                        },
                                    ),
                            )
                        })
                        .with_spring(
                            "import-extract-bar-fill",
                            SpringAnimation::new(SPRING_CONTROL)
                                .to(fraction)
                                .from(0.04)
                                .with_epsilon(0.001),
                            |el, frac| el.w(relative(frac.clamp(0.0, 1.0))),
                        )
                        .into_any_element(),
                    None => div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(relative(0.32))
                        .rounded_full()
                        .bg(p.apple_blue)
                        .with_animation(
                            "import-extract-bar-indeterminate",
                            Animation::new(Duration::from_millis(1250)).repeat(),
                            |el, delta| {
                                let eased = delta * delta * (3.0 - 2.0 * delta);
                                el.left(relative(-0.32 + eased * 1.32))
                            },
                        )
                        .into_any_element(),
                }),
        )
        .child(
            div()
                .mt_3()
                .min_h(px(18.))
                .truncate()
                .font_family("Consolas")
                .text_size(px(11.5))
                .line_height(relative(1.4))
                .text_color(p.ink_tertiary)
                .child(current_file),
        );

        Some(modal_layer(
            "import-extract-dialog",
            open,
            3,
            p,
            |_, _, _| {},
            move |layer| {
                layer
                    .p_4()
                    .child(pop_in(panel, "import-extract-spring", open, 0.94, 8.))
            },
        ))
    }

    /// 解压密码输入与添加到密码本弹窗。
    pub(super) fn render_password_prompt_dialog(
        &self,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.password_prompt.value()?;
        let open = self.password_prompt.is_open();
        let save_to_book = prompt.save_to_book;
        let can_submit = !self.password_input.read(cx).value().trim().is_empty();

        let checkbox = div()
            .id("import-pwd-save-toggle")
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_save_password(cx)))
            .child(
                div()
                    .flex()
                    .size(px(18.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.5))
                    .border_1()
                    .map(|el| {
                        if save_to_book {
                            el.border_color(p.apple_blue)
                                .bg(p.apple_blue)
                                .text_color(gpui::white())
                                .child(Icon::new(IconName::Check).size(px(12.)))
                        } else {
                            el.border_color(p.ink_tertiary.opacity(0.45)).bg(p.recessed)
                        }
                    }),
            )
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(relative(1.35))
                    .text_color(p.ink)
                    .child("添加到密码本"),
            );

        let panel = frosted_alert(
            div()
                .id("import-pwd-panel")
                .occlude()
                .w(px(368.))
                .max_w_full()
                .p_6()
                .rounded(px(32.))
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, stop_mouse),
            p,
        )
        .child(dialog_header(
            "需要解压密码",
            format!("「{}」已加密，请输入解压密码。", prompt.archive_name),
            p,
        ))
        .child(
            div()
                .mt_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(modal_input_box(&self.password_input, true, None, p))
                .children(prompt.error_message.clone().map(|msg| error_banner(msg, p)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(checkbox)
                        .when(save_to_book, |el| {
                            el.child(modal_input_box(&self.note_input, false, None, p))
                        }),
                ),
        )
        .child(
            div()
                .mt_5()
                .flex()
                .gap_3()
                .child(
                    dialog_button("import-pwd-cancel", "取消", DialogTone::Secondary, false, p)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_password_prompt(cx)))
                        .tap_scale(TAP_SCALE_PILL),
                )
                .child(
                    dialog_button(
                        "import-pwd-confirm",
                        "确认解压",
                        DialogTone::Primary,
                        !can_submit,
                        p,
                    )
                    .when(can_submit, |el| {
                        el.on_click(
                            cx.listener(|this, _, window, cx| this.submit_password(window, cx)),
                        )
                    })
                    .tap_scale(TAP_SCALE_PILL),
                ),
        );

        Some(modal_layer(
            "import-pwd-dialog",
            open,
            3,
            p,
            |_, _, _| {},
            move |layer| {
                layer
                    .p_4()
                    .child(pop_in(panel, "import-pwd-spring", open, 0.94, 8.))
            },
        ))
    }

    fn candidate_cover(&self, candidate: &ScrapedMetadata, p: &Palette, cx: &Context<Self>) -> Div {
        let fallback = {
            let (bg, color) = (p.recessed, p.ink_tertiary);
            move || {
                div()
                    .flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .bg(bg)
                    .child(Icon::new(IconName::Globe).size(px(18.)).text_color(color))
                    .into_any_element()
            }
        };
        let cover = candidate
            .cover_url
            .as_deref()
            .map(|url| self.covers.read(cx).get(url));
        div()
            .flex()
            .flex_shrink_0()
            .w(px(44.))
            .h(px(60.))
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(12.))
            .bg(p.recessed)
            .child(match cover {
                Some(Cover::Ready(path)) => img(path)
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(fallback)
                    .into_any_element(),
                _ => fallback(),
            })
    }

    fn candidate_option(
        &self,
        ix: usize,
        candidate: &ScrapedMetadata,
        is_selected: bool,
        disabled: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let meta_line = [
            candidate.developer.as_deref(),
            candidate.release_date.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");

        let id_for_click = candidate.id.clone();
        let hover_bg = p.recessed_hover;
        let original_title = candidate
            .original_title
            .as_deref()
            .map(str::trim)
            .filter(|orig| !orig.is_empty() && *orig != candidate.title)
            .map(str::to_string);

        div()
            .id(("import-scrape-candidate", ix))
            .flex()
            .w_full()
            .items_center()
            .gap_3()
            .rounded(px(16.))
            .p(px(10.))
            .border_1()
            .map(|el| {
                if is_selected {
                    el.bg(p.apple_blue.opacity(0.10))
                        .border_color(p.apple_blue.opacity(0.70))
                } else {
                    el.bg(p.recessed)
                        .border_color(gpui::transparent_black())
                        .when(!disabled, |el| el.hover(move |s| s.bg(hover_bg)))
                }
            })
            .map(|el| {
                if disabled {
                    el.opacity(0.6).cursor_not_allowed()
                } else {
                    el.cursor_pointer().on_click(cx.listener(
                        move |this, event: &ClickEvent, _, cx| {
                            if event.click_count() >= 2 {
                                this.apply_candidate(Some(id_for_click.clone()), cx);
                            } else {
                                this.select_candidate(id_for_click.clone(), cx);
                            }
                        },
                    ))
                }
            })
            .child(self.candidate_cover(candidate, p, cx))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.35))
                            .text_color(p.ink)
                            .child(candidate.title.clone()),
                    )
                    .when_some(original_title, |el, orig| {
                        el.child(
                            div()
                                .mt(px(2.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(p.ink_tertiary)
                                .child(orig),
                        )
                    })
                    .child(
                        div()
                            .mt_1()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.5))
                            .text_color(p.ink_secondary)
                            .child(badge(candidate.source.name(), BadgeTone::Accent, p))
                            .when(!meta_line.is_empty(), |el| {
                                el.child(div().truncate().child(meta_line))
                            })
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_size(px(11.))
                                    .text_color(p.ink_tertiary)
                                    .child(format!("{}%", candidate.match_score)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .size(px(20.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .map(|el| {
                        if is_selected {
                            el.border_color(p.apple_blue)
                                .bg(p.apple_blue)
                                .text_color(gpui::white())
                                .child(Icon::new(IconName::Check).size(px(12.)))
                        } else {
                            el.border_color(p.ink_tertiary.opacity(0.4))
                        }
                    }),
            )
    }

    /// 导入后元数据刮削弹窗。
    pub(super) fn render_scrape_prompt_dialog(
        &self,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.scrape_prompt.value()?;
        let open = self.scrape_prompt.is_open();
        let searching = prompt.searching;
        let applying = prompt.applying;
        let query_non_empty = !self.scrape_query_input.read(cx).value().trim().is_empty();
        let can_search = !searching && !applying && query_non_empty;
        let can_apply = !searching && !applying && prompt.selected_id.is_some();

        let search_btn_hover = p.dialog_secondary_hover;
        let search_btn = div()
            .id("import-scrape-search-btn")
            .flex()
            .flex_shrink_0()
            .h(px(40.))
            .px(px(14.))
            .items_center()
            .justify_center()
            .rounded(px(14.))
            .bg(p.dialog_secondary)
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.ink)
            .map(|el| {
                if can_search {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(search_btn_hover))
                        .on_click(cx.listener(|this, _, _, cx| this.search_metadata(cx)))
                } else {
                    el.opacity(0.45).cursor_not_allowed()
                }
            })
            .child(if searching {
                spinner("import-scrape-btn-spinner", 16., p.ink).into_any_element()
            } else {
                "搜索".into_any_element()
            })
            .tap_scale(TAP_SCALE_PILL);

        let body: AnyElement = if searching {
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .rounded(px(16.))
                .bg(p.recessed)
                .py(px(40.))
                .text_color(p.ink_secondary)
                .child(spinner("import-scrape-body-spinner", 20., p.apple_blue))
                .child(div().text_size(px(13.)).child("正在搜索游戏资料..."))
                .into_any_element()
        } else if !prompt.candidates.is_empty() {
            div()
                .id("import-scrape-list")
                .max_h(px(276.))
                .overflow_y_scrollbar()
                .child(div().flex().flex_col().gap_2().pr(px(2.)).children(
                    prompt.candidates.iter().enumerate().map(|(ix, candidate)| {
                        let selected = prompt.selected_id.as_deref() == Some(&candidate.id);
                        self.candidate_option(ix, candidate, selected, applying, p, cx)
                    }),
                ))
                .into_any_element()
        } else {
            let msg = prompt
                .error_message
                .clone()
                .unwrap_or_else(|| "未找到匹配的游戏资料，可修改关键词重试或跳过。".into());
            div()
                .rounded(px(16.))
                .bg(p.recessed)
                .px_4()
                .py(px(28.))
                .text_center()
                .text_size(px(13.))
                .line_height(relative(1.5))
                .text_color(p.ink_secondary)
                .child(msg)
                .into_any_element()
        };

        let panel = frosted_alert(
            div()
                .id("import-scrape-panel")
                .occlude()
                .w(px(440.))
                .max_w_full()
                .p_6()
                .rounded(px(32.))
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, stop_mouse),
            p,
        )
        .child(dialog_header(
            "获取游戏资料",
            format!(
                "「{}」已加入游戏库，选择对应作品以补全封面、简介与标签。",
                prompt.game.game.title
            ),
            p,
        ))
        .child(
            div()
                .mt_4()
                .flex()
                .items_center()
                .gap_2()
                .child(modal_input_box(
                    &self.scrape_query_input,
                    false,
                    Some(IconName::Search),
                    p,
                ))
                .child(search_btn),
        )
        .child(
            div()
                .mt(px(14.))
                .child(body)
                .when(!prompt.candidates.is_empty(), |el| {
                    el.children(
                        prompt
                            .error_message
                            .clone()
                            .map(|msg| error_banner(msg, p).mt(px(10.))),
                    )
                }),
        )
        .child(
            div()
                .mt_5()
                .flex()
                .gap_3()
                .child(
                    dialog_button(
                        "import-scrape-skip",
                        "跳过",
                        DialogTone::Secondary,
                        applying,
                        p,
                    )
                    .when(!applying, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.skip_scrape(cx)))
                    })
                    .tap_scale(TAP_SCALE_PILL),
                )
                .child(
                    dialog_button(
                        "import-scrape-apply",
                        if applying {
                            "应用中..."
                        } else {
                            "应用资料"
                        },
                        DialogTone::Primary,
                        !can_apply,
                        p,
                    )
                    .when(can_apply, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.apply_candidate(None, cx)))
                    })
                    .tap_scale(TAP_SCALE_PILL),
                ),
        );

        Some(modal_layer(
            "import-scrape-dialog",
            open,
            3,
            p,
            |_, _, _| {},
            move |layer| {
                layer
                    .p_4()
                    .child(pop_in(panel, "import-scrape-spring", open, 0.94, 8.))
            },
        ))
    }

    /// 导入错误提示弹窗。
    pub(super) fn render_error_dialog(
        &self,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let error = self.error_dialog.value()?;
        let buttons = vec![
            dialog_button(
                "import-error-close",
                "关闭",
                DialogTone::Secondary,
                false,
                p,
            )
            .on_click(cx.listener(|this, _, _, cx| this.dismiss_error(cx)))
            .tap_scale(TAP_SCALE_PILL)
            .into_any_element(),
            dialog_button("import-error-ok", "知道了", DialogTone::Primary, false, p)
                .on_click(cx.listener(|this, _, _, cx| this.dismiss_error(cx)))
                .tap_scale(TAP_SCALE_PILL)
                .into_any_element(),
        ];

        Some(
            AlertDialog {
                id: "import-error-dialog",
                open: self.error_dialog.is_open(),
                priority: 4,
                title: error.title.clone().into(),
                description: error.message.clone().into(),
                extra: Vec::new(),
                buttons,
            }
            .render(p, cx.listener(|this, _, _, cx| this.dismiss_error(cx))),
        )
    }
}
