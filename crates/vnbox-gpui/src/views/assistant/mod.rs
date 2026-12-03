//! 独立视觉小说数据库检索助手页：共享底层壁纸/流光背景，顶栏返回与窗口控制，毛玻璃组件直接浮置于背景图上（左侧可折叠多会话栏 + 右侧透明对话视口与毛玻璃气泡/输入框）。

mod messages;
mod sidebar;

use std::collections::HashSet;

use crate::ui::icon::Icon;
use crate::ui::input::{InputEvent, InputState, Textarea, TextareaState};
use gpui::{
    AnimationExt as _, Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Render,
    ScrollHandle, SpringAnimation, Subscription, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;
use vnbox_core::data_files::ManagedDatabase;

use self::messages::MessageMenuState;
use crate::state::appearance::AppearanceState;
use crate::state::data_files::DataFilesState;
use crate::state::settings::SettingsState;
use crate::state::vn_search::{VnSearchEvent, VnSearchStore};
use crate::ui::chrome::{top_drag_region, window_controls};
use crate::ui::motion::{Presence, SPRING_SECTION, TAP_SCALE_ICON};
use crate::ui::surfaces::{
    IconSurface, IconTone, app_canvas_background, button_group, frosted_elevated, icon_button,
};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;
use crate::ui::toast::{ToastTone, toast};
use crate::views::settings::{SettingsModal, SettingsTab};

const SIDEBAR_WIDTH: f32 = 264.;
const SIDEBAR_GAP: f32 = 16.;
const MAX_WORKSPACE_WIDTH: f32 = 1360.;
pub(super) const MAX_CHAT_COLUMN_WIDTH: f32 = 860.;

pub enum AssistantEvent {
    Back,
}

pub struct AssistantView {
    pub(super) store: Entity<VnSearchStore>,
    pub(super) data_files: Entity<DataFilesState>,
    appearance: Entity<AppearanceState>,
    settings_modal: Entity<SettingsModal>,
    focus_handle: FocusHandle,
    pub(super) composer_input: Entity<TextareaState>,
    pub(super) rename_input: Entity<InputState>,
    pub(super) scroll_handle: ScrollHandle,
    pub(super) sidebar_open: bool,
    pub(super) editing_session_id: Option<String>,
    pub(super) expanded_thoughts: HashSet<String>,
    message_menu: Presence<MessageMenuState>,
    composer_has_text: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AssistantEvent> for AssistantView {}

impl AssistantView {
    pub fn new(
        settings: Entity<SettingsState>,
        appearance: Entity<AppearanceState>,
        data_files: Entity<DataFilesState>,
        settings_modal: Entity<SettingsModal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = cx.new(|cx| VnSearchStore::new(settings, cx));
        let focus_handle = cx.focus_handle();
        let composer_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("输入关于视觉小说、角色属性、声优或标签的问题...（Enter 发送，Shift+Enter 换行）")
        });
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入会话标题..."));
        let scroll_handle = ScrollHandle::new();

        let subscriptions = vec![
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.observe(&data_files, |_, _, cx| cx.notify()),
            cx.observe(&appearance, |_, _, cx| cx.notify()),
            cx.observe(&settings_modal, |_, _, cx| cx.notify()),
            cx.subscribe(&store, |this, _, event: &VnSearchEvent, cx| match event {
                VnSearchEvent::MessagesUpdated => {
                    this.scroll_handle.scroll_to_bottom();
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &composer_input,
                window,
                |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        let has_text = !input.read(cx).value().trim().is_empty();
                        if this.composer_has_text != has_text {
                            this.composer_has_text = has_text;
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { shift, .. } if !shift => {
                        this.submit_prompt(window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &rename_input,
                window,
                |this, input, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        let next_title = input.read(cx).value().trim().to_string();
                        if let Some(id) = this.editing_session_id.take() {
                            if !next_title.is_empty() {
                                this.store
                                    .update(cx, |s, cx| s.rename_session(&id, next_title, cx));
                            }
                            this.focus_handle.focus(window, cx);
                            cx.notify();
                        }
                    }
                },
            ),
        ];

        Self {
            store,
            data_files,
            appearance,
            settings_modal,
            focus_handle,
            composer_input,
            rename_input,
            scroll_handle,
            sidebar_open: true,
            editing_session_id: None,
            expanded_thoughts: HashSet::new(),
            message_menu: Presence::default(),
            composer_has_text: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn focus_on_enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer_input.update(cx, |s, cx| s.focus(window, cx));
    }

    /// 备份恢复后重新从磁盘加载会话历史，避免旧内存状态覆盖已恢复的会话文件。
    pub fn reload_after_restore(&mut self, cx: &mut Context<Self>) {
        self.editing_session_id = None;
        self.expanded_thoughts.clear();
        self.close_message_menu(cx);
        self.store.update(cx, |s, cx| s.reload_from_disk(cx));
        cx.notify();
    }

    pub(super) fn create_new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_session_id = None;
        self.store.update(cx, |s, cx| s.create_session(cx));
        self.composer_input.update(cx, |s, cx| s.focus(window, cx));
    }

    pub(super) fn open_ai_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_modal
            .update(cx, |m, cx| m.open_tab(SettingsTab::Ai, window, cx));
    }

    fn submit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.read(cx).is_generating {
            return;
        }
        if !self
            .data_files
            .read(cx)
            .slot(ManagedDatabase::VnSearch)
            .status
            .is_available()
        {
            toast(cx, ToastTone::Error, "请先下载 VNDB 检索数据库");
            return;
        }
        let text = self.composer_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let res = self.store.update(cx, |s, cx| s.send_message(text, cx));
        match res {
            Ok(()) => {
                self.composer_has_text = false;
                self.composer_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.scroll_handle.scroll_to_bottom();
                cx.notify();
            }
            Err(err) => {
                toast(cx, ToastTone::Error, err);
                self.open_ai_settings(window, cx);
            }
        }
    }

    /// Escape：优先关闭右键菜单或取消会话重命名，否则返回游戏库（设置模态框打开时由其自身处理）。
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape" || self.settings_modal.read(cx).is_open() {
            return;
        }
        if self.message_menu.is_open() {
            self.close_message_menu(cx);
        } else if self.editing_session_id.take().is_some() {
            self.focus_handle.focus(window, cx);
            cx.notify();
        } else {
            cx.emit(AssistantEvent::Back);
        }
        cx.stop_propagation();
    }

    fn render_top_chrome(
        &self,
        p: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let settings_tone = if self.settings_modal.read(cx).is_open() {
            IconTone::Active
        } else {
            IconTone::Default
        };
        let sidebar_icon = if self.sidebar_open {
            IconName::PanelLeftClose
        } else {
            IconName::PanelLeftOpen
        };

        let left = div()
            .absolute()
            .top(px(16.))
            .left(px(16.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                icon_button(
                    "assistant-back",
                    IconName::ChevronLeft,
                    18.,
                    IconSurface::Glass,
                    IconTone::Default,
                    p,
                )
                .on_click(cx.listener(|_, _, _, cx| cx.emit(AssistantEvent::Back)))
                .tap_scale(TAP_SCALE_ICON),
            )
            .child(
                icon_button(
                    "assistant-toggle-sidebar",
                    sidebar_icon,
                    17.,
                    IconSurface::Glass,
                    IconTone::Default,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_open = !this.sidebar_open;
                    this.editing_session_id = None;
                    cx.notify();
                }))
                .tap_scale(TAP_SCALE_ICON),
            );

        let right = div()
            .absolute()
            .top(px(16.))
            .right(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                button_group(p).child(
                    icon_button(
                        "assistant-topbar-settings",
                        IconName::Settings,
                        17.,
                        IconSurface::Group,
                        settings_tone,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.settings_modal.read(cx).is_open() {
                            this.settings_modal.update(cx, |m, cx| m.close(cx));
                        } else {
                            this.open_ai_settings(window, cx);
                        }
                    }))
                    .tap_scale(TAP_SCALE_ICON),
                ),
            )
            .child(window_controls(window, p));

        div().child(left).child(right)
    }

    fn render_composer(&self, p: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let is_generating = self.store.read(cx).is_generating;
        let can_send = self.composer_has_text && !is_generating;

        let action_btn = if is_generating {
            let stop_hover = p.apple_red.opacity(0.24);
            div()
                .id("assistant-stop-btn")
                .flex()
                .flex_shrink_0()
                .size(px(34.))
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(p.apple_red.opacity(0.15))
                .text_color(p.apple_red)
                .cursor_pointer()
                .hover(move |s| s.bg(stop_hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| s.stop_generating(cx));
                }))
                .child(Icon::new(IconName::Square).size(px(13.)))
                .tap_scale(TAP_SCALE_ICON)
                .into_any_element()
        } else {
            let send_hover = p.apple_blue.opacity(0.88);
            let btn = div()
                .id("assistant-send-btn")
                .flex()
                .flex_shrink_0()
                .size(px(34.))
                .items_center()
                .justify_center()
                .rounded_full()
                .map(|el| {
                    if can_send {
                        el.bg(p.apple_blue)
                            .text_color(gpui::white())
                            .cursor_pointer()
                            .hover(move |s| s.bg(send_hover))
                    } else {
                        el.bg(p.recessed)
                            .text_color(p.ink_tertiary)
                            .cursor_not_allowed()
                    }
                })
                .child(Icon::new(IconName::ArrowUp).size(px(17.)));
            if can_send {
                btn.on_click(cx.listener(|this, _, window, cx| this.submit_prompt(window, cx)))
                    .tap_scale(TAP_SCALE_ICON)
                    .into_any_element()
            } else {
                btn.into_any_element()
            }
        };

        div().flex_shrink_0().px_7().pt_3().pb_3().child(
            frosted_elevated(
                div()
                    .occlude()
                    .mx_auto()
                    .w_full()
                    .max_w(px(MAX_CHAT_COLUMN_WIDTH))
                    .flex()
                    .items_end()
                    .gap_3()
                    .rounded(px(24.))
                    .pl(px(16.))
                    .pr(px(8.))
                    .py(px(8.)),
                p,
            )
            .shadow(p.shadow())
            .child(
                div().flex_1().min_w_0().py(px(4.)).child(
                    Textarea::new(&self.composer_input)
                        .appearance(false)
                        .bordered(false)
                        .disabled(is_generating)
                        .px_0()
                        .py_0()
                        .text_size(px(14.))
                        .text_color(p.ink),
                ),
            )
            .child(action_btn),
        )
    }
}

impl Render for AssistantView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let viewport = window.viewport_size();
        let vw = viewport.width.as_f32();
        let bg_img = self.appearance.read(cx).custom_background_image();
        let sidebar_open = self.sidebar_open;
        let pad_x = if vw >= 768. { 24. } else { 16. };

        let sidebar_slot = div()
            .h_full()
            .flex_shrink_0()
            .child(self.render_sidebar(&p, cx))
            .with_spring(
                "assistant-sidebar-collapse-spring",
                SpringAnimation::new(SPRING_SECTION).to(sidebar_open),
                |el, phase| {
                    let t = phase.clamp(0.0..=1.0);
                    if t.0 <= 0.002 {
                        el.overflow_hidden().w(px(0.)).mr(px(0.)).opacity(0.)
                    } else if t.0 >= 0.998 {
                        el.w(px(SIDEBAR_WIDTH)).mr(px(SIDEBAR_GAP)).opacity(1.)
                    } else {
                        el.overflow_hidden()
                            .w(px(t.interpolate(0., SIDEBAR_WIDTH)))
                            .mr(px(t.interpolate(0., SIDEBAR_GAP)))
                            .opacity(t.0)
                    }
                },
            );

        let chat_pane = div()
            .id("assistant-main-card")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_messages_viewport(&p, cx))
            .child(self.render_composer(&p, cx));

        let workspace = div()
            .absolute()
            .top(px(72.))
            .bottom(px(20.))
            .left_0()
            .right_0()
            .px(px(pad_x))
            .child(
                div()
                    .mx_auto()
                    .w_full()
                    .max_w(px(MAX_WORKSPACE_WIDTH))
                    .h_full()
                    .flex()
                    .items_stretch()
                    .child(sidebar_slot)
                    .child(chat_pane),
            );

        div()
            .id("assistant-page")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p.canvas)
            .text_color(p.ink)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(app_canvas_background(
                "assistant-wallpaper",
                bg_img,
                &p,
                viewport,
            ))
            .child(top_drag_region())
            .child(workspace)
            .child(self.render_top_chrome(&p, window, cx))
            .children(self.render_message_context_menu(&p, cx))
    }
}
