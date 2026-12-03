//! 独立检索页宽幅消息视口：用户消息气泡、工具调用胶囊与宽幅 Markdown 表格/富文本渲染。

use chrono::{Local, TimeZone};
use gpui::{
    AnimationExt as _, AnyElement, ClipboardItem, Context, ElementId, FontWeight, MouseButton,
    MouseDownEvent, Overflow, Pixels, Point, SpringAnimation, StyleRefinement, Window, anchored,
    deferred, div, point, prelude::*, px, relative, rems,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::text::{
    MarkdownExtensions, MarkdownNode, TextView, TextViewStyle, markdown_ast,
};
use gpui_kit::base::{SelectableText, TextSelection};
use serde_json::Value;

use super::{AssistantView, MAX_CHAT_COLUMN_WIDTH};
use crate::ui::icon::Icon;
use crate::ui::motion::SPRING_CONTROL;
use crate::ui::overlay::stop_mouse;
use crate::ui::scroll::ScrollableElement as _;
use crate::ui::surfaces::{frosted_elevated, glass_popover, spinner};
use crate::ui::theme::Palette;
use crate::ui::toast::{ToastTone, toast};
use vnbox_core::data_files::ManagedDatabase;
use vnbox_core::vn_search::{ChatMessage, ChatRole, ToolCallInfo, ToolCallStatus};

pub(super) struct MessageMenuState {
    text: String,
    position: Point<Pixels>,
}

fn right_click_copy_handler(
    cx: &Context<AssistantView>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(|this, event: &MouseDownEvent, window, cx| {
        let selected = TextSelection::selected_text(window, cx).trim().to_string();
        if selected.is_empty() {
            return;
        }
        cx.stop_propagation();
        this.open_message_menu(selected, event.position, cx);
    })
}

fn format_time(timestamp_ms: i64) -> String {
    Local
        .timestamp_millis_opt(timestamp_ms)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

fn tool_badge_label(tc: &ToolCallInfo) -> String {
    let parsed = serde_json::from_str::<Value>(&tc.arguments).ok();
    match tc.name.as_str() {
        "search_entities" | "find_name" => {
            let query = parsed
                .as_ref()
                .and_then(|v| {
                    v.get("query")
                        .or_else(|| v.get("name"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("")
                .trim();
            if query.is_empty() {
                "检索实体".to_string()
            } else {
                let short: String = query.chars().take(20).collect();
                let ellipsis = if query.chars().count() > 20 {
                    "…"
                } else {
                    ""
                };
                format!("检索实体 · {short}{ellipsis}")
            }
        }
        "search_vns" => "筛选作品".to_string(),
        "search_chars" => "筛选角色".to_string(),
        "get_vn_details" => "获取作品详情".to_string(),
        "get_char_details" => "获取角色详情".to_string(),
        "vn_stats" => "统计分析".to_string(),
        "query" => "查询数据库".to_string(),
        other => other.to_string(),
    }
}

fn markdown_style(p: &Palette) -> TextViewStyle {
    let mut table = StyleRefinement::default().rounded(px(6.));
    table.overflow.x = Some(Overflow::Scroll);

    let mut code_block = StyleRefinement::default().max_h(px(320.)).rounded(px(6.));
    code_block.overflow.y = Some(Overflow::Scroll);

    let table_head = StyleRefinement::default()
        .bg(p.recessed)
        .text_color(p.ink_secondary);

    let base_px = 14.5_f32;
    TextViewStyle::default()
        .with_foreground(p.ink)
        .with_muted_foreground(p.ink_secondary)
        .with_link(p.apple_blue)
        .with_selection(p.apple_blue.opacity(0.28))
        .with_code_background(p.recessed)
        .with_border(p.settings_divider)
        .with_paragraph_gap(rems(0.65))
        .with_heading(move |level| {
            let scale = match level {
                1 => 1.5,
                2 => 1.3,
                3 => 1.15,
                4 => 1.05,
                _ => 1.0,
            };
            StyleRefinement::default()
                .text_size(px(base_px * scale))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .with_code_block(code_block)
        .with_table(table)
        .with_table_head(table_head)
        .with_inline_code(gpui::HighlightStyle {
            background_color: Some(p.recessed),
            ..Default::default()
        })
        .with_dark(p.dark)
}

/// 用半透明毛玻璃分割线替换默认的实色灰色 `---` 水平线，使其在浅/深色毛玻璃卡片上更自然。
fn markdown_extensions(p: &Palette) -> MarkdownExtensions {
    let divider = p.settings_divider;
    MarkdownExtensions::default()
        .parser_revision(1)
        .block_parser(|node, _| {
            matches!(node, markdown_ast::Node::ThematicBreak(_))
                .then(|| MarkdownNode::new("vnbox-hr", ()).markdown("---"))
        })
        .block_renderer("vnbox-hr", move |_, _, _| {
            div()
                .w_full()
                .py(px(4.))
                .child(div().w_full().h(px(1.)).rounded_full().bg(divider))
        })
}

fn render_timestamp(time_str: String, p: &Palette) -> impl IntoElement {
    glass_popover(
        div()
            .rounded_full()
            .px_2()
            .py(px(1.5))
            .text_size(px(11.))
            .text_color(p.ink_secondary)
            .child(time_str),
        p,
    )
    .shadow_none()
}

impl AssistantView {
    fn render_missing_db_banner(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let slot = self.data_files.read(cx).slot(ManagedDatabase::VnSearch);
        let downloading = slot.downloading;
        let btn_label = slot
            .progress_label()
            .unwrap_or_else(|| "下载检索数据库".to_string());
        let feedback = slot.feedback.clone();
        let primary_hover = p.apple_blue.opacity(0.88);
        let secondary_hover = p.recessed_hover;

        div()
            .mx_auto()
            .w_full()
            .max_w(px(MAX_CHAT_COLUMN_WIDTH))
            .px_7()
            .pt_6()
            .child(
                frosted_elevated(
                    div()
                        .w_full()
                        .rounded(px(22.))
                        .p(px(20.))
                        .flex()
                        .flex_col()
                        .gap_3(),
                    p,
                )
                .shadow(p.shadow())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.ink)
                        .child("尚未下载 VNDB 检索数据库"),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(relative(1.5))
                        .text_color(p.ink_secondary)
                        .child("下载本地 VNDB 检索数据库后，即可通过 AI 检索助手查询作品、角色、声优与标签。"),
                )
                .children(feedback.map(|fb| {
                    div()
                        .text_size(px(12.5))
                        .line_height(relative(1.45))
                        .text_color(fb.color(p))
                        .child(fb.text)
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pt_1()
                        .child(
                            div()
                                .id("assistant-download-db-btn")
                                .flex()
                                .items_center()
                                .gap_2()
                                .rounded_full()
                                .px_4()
                                .py(px(7.))
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .bg(p.apple_blue)
                                .text_color(gpui::white())
                                .map(|el| {
                                    if downloading {
                                        el.opacity(0.65).cursor_not_allowed()
                                    } else {
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(primary_hover))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.data_files.update(cx, |df, cx| {
                                                    df.start_update(ManagedDatabase::VnSearch, cx);
                                                });
                                            }))
                                    }
                                })
                                .child(if downloading {
                                    spinner("assistant-db-download-spinner", 13., gpui::white())
                                        .into_any_element()
                                } else {
                                    Icon::new(IconName::ArrowDown)
                                        .size(px(14.))
                                        .into_any_element()
                                })
                                .child(btn_label),
                        )
                        .child(
                            div()
                                .id("assistant-open-ai-settings-btn")
                                .flex()
                                .items_center()
                                .rounded_full()
                                .px_4()
                                .py(px(7.))
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .bg(p.recessed)
                                .text_color(p.ink)
                                .cursor_pointer()
                                .hover(move |s| s.bg(secondary_hover))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_ai_settings(window, cx);
                                }))
                                .child("打开设置"),
                        ),
                ),
            )
            .into_any_element()
    }

    pub(super) fn render_messages_viewport(
        &self,
        p: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let is_generating = store.is_generating;
        let db_missing = !self
            .data_files
            .read(cx)
            .slot(ManagedDatabase::VnSearch)
            .status
            .is_available();

        let messages_content: Option<AnyElement> = match store.history.active() {
            Some(session) if !session.messages.is_empty() => {
                Some(self.render_message_list(&session.messages, is_generating, p, cx))
            }
            _ => None,
        };

        let content = div()
            .w_full()
            .flex()
            .flex_col()
            .when(db_missing, |el| {
                el.child(self.render_missing_db_banner(p, cx))
            })
            .children(messages_content);

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("assistant-chat-scroll")
                    .size_full()
                    .track_scroll(&self.scroll_handle)
                    .overflow_y_scroll()
                    .child(content),
            )
            .vertical_scrollbar(&self.scroll_handle)
    }

    fn render_message_list(
        &self,
        messages: &[ChatMessage],
        is_generating: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let show_pending_bubble = is_generating
            && messages.last().is_some_and(|last| match last.role {
                ChatRole::User => true,
                ChatRole::Assistant => {
                    last.content.trim().is_empty()
                        && last.reasoning_content.is_none()
                        && last
                            .tool_calls
                            .iter()
                            .all(|tc| tc.status != ToolCallStatus::Calling)
                }
            });

        div()
            .mx_auto()
            .w_full()
            .max_w(px(MAX_CHAT_COLUMN_WIDTH))
            .px_7()
            .py_6()
            .flex()
            .flex_col()
            .gap(px(18.))
            .children(
                messages
                    .iter()
                    .map(|msg| self.render_message_item(msg, p, cx)),
            )
            .when(show_pending_bubble, |el| {
                el.child(
                    div().flex().items_start().child(
                        frosted_elevated(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .rounded(px(18.))
                                .rounded_tl(px(5.))
                                .px(px(14.))
                                .py(px(10.)),
                            p,
                        )
                        .child(spinner("assistant-pending-spinner", 14., p.apple_blue))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(p.ink_secondary)
                                .child("正在检索与思考..."),
                        ),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_message_item(
        &self,
        msg: &ChatMessage,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let time_str = format_time(msg.timestamp);
        if msg.role == ChatRole::User {
            return div()
                .flex()
                .flex_col()
                .items_end()
                .gap_1()
                .when(!time_str.is_empty(), |el| {
                    el.child(render_timestamp(time_str, p))
                })
                .child(
                    div()
                        .max_w(relative(0.78))
                        .rounded(px(20.))
                        .rounded_tr(px(5.))
                        .bg(p.apple_blue.opacity(0.88))
                        .backdrop_blur(px(6.))
                        .shadow(p.shadow())
                        .px(px(16.))
                        .py(px(10.))
                        .text_size(px(14.))
                        .line_height(relative(1.52))
                        .text_color(gpui::white())
                        .on_mouse_down(MouseButton::Right, right_click_copy_handler(cx))
                        .child(
                            SelectableText::new(
                                ElementId::Name(format!("assistant-user-msg-{}", msg.id).into()),
                                msg.content.clone(),
                            )
                            .selection_color(gpui::white().opacity(0.28)),
                        ),
                )
                .into_any_element();
        }

        let thought_block = msg
            .reasoning_content
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|thought| {
                let msg_id = msg.id.clone();
                let expanded = self.expanded_thoughts.contains(&msg_id);
                let hover_bg = p.alert_surface;
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(
                        frosted_elevated(
                            div()
                                .id(ElementId::Name(format!("thought-toggle-{}", msg.id).into()))
                                .flex()
                                .items_center()
                                .gap_1()
                                .rounded_full()
                                .px(px(11.))
                                .py(px(4.))
                                .cursor_pointer()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.ink_secondary),
                            p,
                        )
                        .shadow(p.shadow())
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.expanded_thoughts.remove(&msg_id) {
                                this.expanded_thoughts.insert(msg_id.clone());
                            }
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::Brain).size(px(12.5)))
                        .child("思考过程")
                        .child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(12.5)),
                        ),
                    )
                    .when(expanded, |el| {
                        let thought_text = thought.to_string();
                        let thought_id =
                            ElementId::Name(format!("assistant-thought-{}", msg.id).into());
                        el.child(
                            frosted_elevated(
                                div()
                                    .w_full()
                                    .rounded(px(16.))
                                    .px_4()
                                    .py_3()
                                    .text_size(px(12.5))
                                    .line_height(relative(1.48))
                                    .text_color(p.ink_secondary)
                                    .child(SelectableText::new(thought_id, thought_text)),
                                p,
                            )
                            .on_mouse_down(MouseButton::Right, right_click_copy_handler(cx)),
                        )
                    })
            });

        let tools_block = (!msg.tool_calls.is_empty()).then(|| {
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .children(msg.tool_calls.iter().map(|tc| {
                    let label = tool_badge_label(tc);
                    let tool_icon = match tc.name.as_str() {
                        "search_entities" | "find_name" => IconName::Search,
                        _ => IconName::Database,
                    };
                    let (fg, status_text, status_el) = match tc.status {
                        ToolCallStatus::Calling => (
                            p.warning,
                            "正在调用",
                            spinner(
                                ElementId::Name(format!("tc-spin-{}", tc.id).into()),
                                11.5,
                                p.warning,
                            )
                            .into_any_element(),
                        ),
                        ToolCallStatus::Success => (
                            p.success,
                            "成功",
                            Icon::new(IconName::CircleCheck)
                                .size(px(12.5))
                                .text_color(p.success)
                                .into_any_element(),
                        ),
                        ToolCallStatus::Failed => (
                            p.apple_red,
                            "失败",
                            Icon::new(IconName::CircleX)
                                .size(px(12.5))
                                .text_color(p.apple_red)
                                .into_any_element(),
                        ),
                    };

                    frosted_elevated(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .rounded_full()
                            .px(px(11.))
                            .py(px(5.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg),
                        p,
                    )
                    .shadow(p.shadow())
                    .child(Icon::new(tool_icon).size(px(12.)))
                    .child(label)
                    .child(status_el)
                    .child(div().opacity(0.82).child(status_text))
                }))
        });

        let md_block = (!msg.content.trim().is_empty()).then(|| {
            frosted_elevated(
                div()
                    .w_full()
                    .min_w_0()
                    .rounded(px(20.))
                    .rounded_tl(px(5.))
                    .px(px(18.))
                    .py(px(14.))
                    .text_size(px(14.))
                    .line_height(relative(1.58))
                    .text_color(p.ink),
                p,
            )
            .on_mouse_down(MouseButton::Right, right_click_copy_handler(cx))
            .child(
                TextView::markdown(
                    ElementId::Name(format!("assistant-md-{}", msg.id).into()),
                    msg.content.clone(),
                )
                .style(markdown_style(p))
                .markdown_extensions(markdown_extensions(p))
                .selectable(true),
            )
        });

        div()
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .when(!time_str.is_empty(), |el| {
                el.child(render_timestamp(time_str, p))
            })
            .children(thought_block)
            .children(tools_block)
            .children(md_block)
            .into_any_element()
    }

    pub(super) fn open_message_menu(
        &mut self,
        text: String,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.message_menu.enter(MessageMenuState { text, position });
        cx.notify();
    }

    pub(super) fn close_message_menu(&mut self, cx: &mut Context<Self>) {
        if self
            .message_menu
            .exit_with(SPRING_CONTROL, cx, |v| &mut v.message_menu)
        {
            cx.notify();
        }
    }

    pub(super) fn render_message_context_menu(
        &self,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.message_menu.value()?;
        let open = self.message_menu.is_open();
        let copy_text = menu.text.clone();
        let menu_hover = p.menu_hover;

        let panel = frosted_elevated(
            div()
                .id("assistant-message-context-menu")
                .occlude()
                .min_w(px(136.))
                .rounded(px(16.))
                .p(px(6.))
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, stop_mouse)
                .on_mouse_down(MouseButton::Right, stop_mouse),
            p,
        )
        .child(
            div()
                .id("assistant-menu-copy")
                .flex()
                .w_full()
                .items_center()
                .gap(px(10.))
                .rounded(px(12.))
                .px_3()
                .py_2()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.ink)
                .cursor_pointer()
                .hover(move |s| s.bg(menu_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_message_menu(cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    toast(cx, ToastTone::Success, "已复制到剪贴板");
                }))
                .child(
                    Icon::new(IconName::Copy)
                        .size(px(15.))
                        .text_color(p.ink_secondary),
                )
                .child("复制"),
        )
        .with_spring(
            "assistant-message-context-menu-spring",
            SpringAnimation::new(SPRING_CONTROL).to(open).from(false),
            |el, phase| {
                let t = phase.clamp(0.0..=1.0);
                el.opacity(t.0)
                    .layer_scale_origin(point(0.0, 0.0))
                    .layer_scale(t.interpolate(0.94, 1.0))
                    .layer_translate(point(px(0.), t.interpolate(px(-4.), px(0.))))
            },
        );

        let close = cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_message_menu(cx));
        let close_right =
            cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_message_menu(cx));
        Some(
            deferred(
                div()
                    .id("assistant-message-context-menu-overlay")
                    .absolute()
                    .inset_0()
                    .when(open, |el| {
                        el.occlude()
                            .on_mouse_down(MouseButton::Left, close)
                            .on_mouse_down(MouseButton::Right, close_right)
                            .on_scroll_wheel(
                                cx.listener(|this, _, _, cx| this.close_message_menu(cx)),
                            )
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
