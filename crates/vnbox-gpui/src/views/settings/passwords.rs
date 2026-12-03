use std::time::Duration;

use crate::ui::icon::Icon;
use crate::ui::input::{Input, InputEvent, InputState, TextareaState};
use gpui::{
    ClipboardItem, Context, Div, Entity, FontWeight, Render, SharedString, Subscription, Window,
    div, prelude::*, px,
};
use gpui_kit::assets::IconName;
use vnbox_core::models::ArchivePassword;

use crate::state::settings::{AddPasswordOutcome, SettingsState};
use crate::ui::settings::{
    ActionTone, BadgeTone, Feedback, InlineIconTone, SettingsActionRow, SettingsGroup, badge,
    inline_icon_button, inline_input, inline_textarea, settings_row,
};
use crate::ui::surfaces::empty_state_compact;
use crate::ui::theme::Palette;
use crate::ui::toast::{ToastTone, toast};

const COPIED_HINT: Duration = Duration::from_millis(1400);

pub struct PasswordBookSection {
    settings: Entity<SettingsState>,
    search_input: Entity<InputState>,
    new_pwd_input: Entity<InputState>,
    new_note_input: Entity<InputState>,
    batch_textarea: Entity<TextareaState>,
    search_query: String,
    new_password: String,
    batch_open: bool,
    batch_text: String,
    feedback: Option<Feedback>,
    copied_id: Option<String>,
    confirm_clear_all: bool,
    _subscriptions: Vec<Subscription>,
}

impl PasswordBookSection {
    pub fn new(
        settings: Entity<SettingsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索解压密码或备注"));
        let new_pwd_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入密码"));
        let new_note_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("选填（如：论坛 / 社团名）"));
        let batch_textarea = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .placeholder("每行一条密码，支持「密码 #备注」或分号分隔：\n终点 #终点论坛通用\n忧郁的弟弟 #合集站")
        });

        let subscriptions = vec![
            cx.observe(&settings, |_, _, cx| cx.notify()),
            cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_query = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &new_pwd_input,
                window,
                |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.new_password = input.read(cx).value().to_string();
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.add_single(window, cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &new_note_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.add_single(window, cx);
                    }
                },
            ),
            cx.subscribe(&batch_textarea, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.batch_text = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
        ];

        Self {
            settings,
            search_input,
            new_pwd_input,
            new_note_input,
            batch_textarea,
            search_query: String::new(),
            new_password: String::new(),
            batch_open: false,
            batch_text: String::new(),
            feedback: None,
            copied_id: None,
            confirm_clear_all: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn cancel_pending(&mut self, cx: &mut Context<Self>) -> bool {
        if self.confirm_clear_all {
            self.confirm_clear_all = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    fn set_feedback(&mut self, feedback: Feedback, cx: &mut Context<Self>) {
        self.feedback = Some(feedback);
        cx.notify();
    }

    fn add_single(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pwd = self.new_pwd_input.read(cx).value().to_string();
        let note = self.new_note_input.read(cx).value().to_string();
        match self
            .settings
            .update(cx, |s, cx| s.add_password(&pwd, &note, cx))
        {
            AddPasswordOutcome::Empty => {}
            AddPasswordOutcome::Duplicate => self.set_feedback(
                Feedback::warning(format!("密码「{}」已存在。", pwd.trim())),
                cx,
            ),
            AddPasswordOutcome::Added => {
                self.new_password.clear();
                for input in [&self.new_pwd_input, &self.new_note_input] {
                    input.update(cx, |s, cx| s.set_value("", window, cx));
                }
                self.set_feedback(Feedback::info("已添加解压密码。"), cx);
            }
        }
    }

    fn import_batch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.batch_textarea.read(cx).value().to_string();
        if raw.trim().is_empty() {
            return;
        }
        let task = self
            .settings
            .update(cx, |s, cx| s.batch_import_passwords(&raw, cx));
        self.batch_text.clear();
        self.batch_textarea
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.batch_open = false;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (added, skipped) = task.await;
            let feedback = if added == 0 {
                Feedback::warning(format!("未新增密码，{skipped} 条均已存在。"))
            } else if skipped > 0 {
                Feedback::info(format!("已导入 {added} 条密码，跳过 {skipped} 条重复项。"))
            } else {
                Feedback::info(format!("已导入 {added} 条密码。"))
            };
            let _ = this.update(cx, |state, cx| state.set_feedback(feedback, cx));
        })
        .detach();
    }

    fn copy_password(&mut self, entry: &ArchivePassword, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(entry.password.clone()));
        toast(cx, ToastTone::Success, "已复制密码");
        let id = entry.id.clone();
        self.copied_id = Some(id.clone());
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_HINT).await;
            let _ = this.update(cx, |state, cx| {
                if state.copied_id.as_deref() == Some(&id) {
                    state.copied_id = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 置顶优先、新建在前，再按关键字过滤密码与备注。
    fn filtered_passwords<'a>(&self, all: &'a [ArchivePassword]) -> Vec<&'a ArchivePassword> {
        let q = self.search_query.trim().to_lowercase();
        let mut list: Vec<&ArchivePassword> = all
            .iter()
            .filter(|item| {
                q.is_empty()
                    || item.password.to_lowercase().contains(&q)
                    || item.label.to_lowercase().contains(&q)
            })
            .collect();
        list.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.created_at.cmp(&a.created_at))
        });
        list
    }

    fn render_search_bar(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let ink = p.ink;
        div()
            .flex()
            .h(px(44.))
            .items_center()
            .gap(px(10.))
            .rounded_full()
            .bg(p.settings_card_bg)
            .border_1()
            .border_color(p.settings_card_border)
            .px_4()
            .child(
                Icon::new(IconName::Search)
                    .size(px(16.))
                    .text_color(p.ink_tertiary),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search_input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .h(px(24.))
                        .px_0()
                        .py_0()
                        .text_size(px(15.))
                        .text_color(p.ink),
                ),
            )
            .when(!self.search_query.is_empty(), |el| {
                el.child(
                    div()
                        .id("pwd-search-clear")
                        .flex()
                        .size(px(20.))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(p.ink_tertiary.opacity(0.25))
                        .cursor_pointer()
                        .text_color(p.ink_secondary)
                        .hover(move |s| s.text_color(ink))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.search_input
                                .update(cx, |s, cx| s.set_value("", window, cx));
                        }))
                        .child(Icon::new(IconName::X).size(px(12.))),
                )
            })
    }

    fn render_add_group(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let can_add = !self.new_password.trim().is_empty();
        let batch_editor = self.batch_open.then(|| {
            let can_import = !self.batch_text.trim().is_empty();
            div()
                .flex()
                .flex_col()
                .gap_3()
                .px_5()
                .py_4()
                .child(inline_textarea(&self.batch_textarea, 96., true, p))
                .child(
                    div().flex().items_center().pt_1().child(
                        div()
                            .id("pwd-batch-confirm")
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.apple_blue)
                            .map(|el| {
                                if can_import {
                                    el.cursor_pointer().on_click(cx.listener(
                                        |this, _, window, cx| this.import_batch(window, cx),
                                    ))
                                } else {
                                    el.opacity(0.4).cursor_not_allowed()
                                }
                            })
                            .child("确认导入"),
                    ),
                )
        });

        SettingsGroup::new()
            .title("新增密码")
            .feedback(self.feedback.as_ref())
            .row(settings_row(
                "解压密码",
                None,
                inline_input(&self.new_pwd_input, true, false, p),
                p,
            ))
            .row(settings_row(
                "备注",
                None,
                inline_input(&self.new_note_input, false, false, p),
                p,
            ))
            .row(
                SettingsActionRow::new("pwd-add-single", "添加到密码本")
                    .disabled(!can_add)
                    .build(p)
                    .when(can_add, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| this.add_single(window, cx)))
                    }),
            )
            .row(
                SettingsActionRow::new(
                    "pwd-toggle-batch",
                    if self.batch_open {
                        "收起批量导入"
                    } else {
                        "批量导入..."
                    },
                )
                .build(p)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.batch_open = !this.batch_open;
                    cx.notify();
                })),
            )
            .rows(batch_editor)
            .build(p)
    }

    fn render_entry(
        &self,
        ix: usize,
        entry: &ArchivePassword,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let is_copied = self.copied_id.as_deref() == Some(&entry.id);
        let (copy_entry, id_pin, id_del) = (entry.clone(), entry.id.clone(), entry.id.clone());

        let copy_button = inline_icon_button(
            ("pwd-copy", ix),
            if is_copied {
                IconName::Check
            } else {
                IconName::Copy
            },
            15.,
            if is_copied {
                InlineIconTone::Success
            } else {
                InlineIconTone::Default
            },
            p,
        )
        .on_click(cx.listener(move |this, _, _, cx| this.copy_password(&copy_entry, cx)));
        let pin_button = inline_icon_button(
            ("pwd-pin", ix),
            IconName::Pin,
            15.,
            if entry.pinned {
                InlineIconTone::Accent
            } else {
                InlineIconTone::Default
            },
            p,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings
                .update(cx, |s, cx| s.toggle_pin_password(id_pin.clone(), cx));
        }));
        let delete_button = inline_icon_button(
            ("pwd-del", ix),
            IconName::Trash,
            15.,
            InlineIconTone::Danger,
            p,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings
                .update(cx, |s, cx| s.remove_password(id_del.clone(), cx));
        }));

        div()
            .flex()
            .min_h(px(52.))
            .items_center()
            .justify_between()
            .gap_3()
            .px_5()
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .truncate()
                            .font_family("Consolas")
                            .text_size(px(15.))
                            .text_color(p.ink)
                            .child(SharedString::from(entry.password.clone())),
                    )
                    .when(entry.pinned, |el| {
                        el.child(badge("优先", BadgeTone::Accent, p))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .when(!entry.label.trim().is_empty(), |el| {
                        el.child(
                            div()
                                .max_w(px(128.))
                                .truncate()
                                .text_size(px(14.))
                                .text_color(p.ink_secondary)
                                .child(SharedString::from(entry.label.clone())),
                        )
                    })
                    .child(copy_button)
                    .child(pin_button)
                    .child(delete_button),
            )
    }

    /// 「清空密码本」两步确认。
    fn render_clear_group(&self, total: usize, p: &Palette, cx: &Context<Self>) -> Div {
        let row = if self.confirm_clear_all {
            let (ink, hover_bg) = (p.ink, p.recessed);
            div()
                .id("pwd-confirm-clear-row")
                .flex()
                .min_h(px(52.))
                .w_full()
                .items_center()
                .justify_between()
                .px_5()
                .py_3()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings.update(cx, |s, cx| s.clear_passwords(cx));
                    this.confirm_clear_all = false;
                    this.set_feedback(Feedback::info("已清空密码本。"), cx);
                }))
                .child(
                    div()
                        .text_size(px(15.))
                        .text_color(p.apple_red)
                        .child(format!("确认清空全部 {total} 条密码")),
                )
                .child(
                    div()
                        .id("pwd-cancel-clear")
                        .px_2()
                        .py_1()
                        .rounded_lg()
                        .text_size(px(14.))
                        .text_color(p.ink_secondary)
                        .hover(move |s| s.text_color(ink))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_clear_all = false;
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child("取消"),
                )
        } else {
            SettingsActionRow::new("pwd-clear-all", "清空密码本...")
                .tone(ActionTone::Danger)
                .build(p)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.confirm_clear_all = true;
                    cx.notify();
                }))
        };
        SettingsGroup::new().row(row).build(p)
    }
}

impl Render for PasswordBookSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let all = &self.settings.read(cx).passwords;
        let total = all.len();
        let filtered = self.filtered_passwords(all);

        let entries: Vec<Div> = if filtered.is_empty() {
            let message = if total == 0 {
                "密码本为空"
            } else {
                "没有匹配的密码或备注"
            };
            vec![empty_state_compact(message, &p)]
        } else {
            filtered
                .iter()
                .enumerate()
                .map(|(ix, entry)| self.render_entry(ix, entry, &p, cx))
                .collect()
        };
        let list_group = SettingsGroup::new()
            .title("已存密码")
            .header_right(format!("{} 项", filtered.len()))
            .footer("设为优先的密码会在解压压缩包时最先尝试。")
            .rows(entries)
            .build(&p);

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(self.render_search_bar(&p, cx))
            .child(self.render_add_group(&p, cx))
            .child(list_group)
            .when(total > 0, |el| {
                el.child(self.render_clear_group(total, &p, cx))
            })
    }
}
