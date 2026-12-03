//! Apple 风格的毛玻璃系统设置模态框（左侧导航栏 + 右侧分组内容视口）。

mod ai;
mod appearance;
mod bound_input;
mod passwords;
mod scrapers;
mod sync;

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Render, ScrollHandle, Window, div,
    point, prelude::*, px,
};

use self::ai::AiModelSection;
use self::appearance::AppearanceSection;
use self::passwords::PasswordBookSection;
use self::scrapers::ScraperSection;
use self::sync::BackupSyncSection;
use crate::state::appearance::AppearanceState;
use crate::state::data_files::DataFilesState;
use crate::state::settings::SettingsState;
use crate::ui::motion::{Presence, SPRING_SECTION};
use crate::ui::settings::{TabsModal, tabs_modal};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Appearance,
    Sync,
    Passwords,
    Scrapers,
    Ai,
}

const SETTINGS_TABS: [(SettingsTab, &str); 5] = [
    (SettingsTab::Appearance, "常规与外观"),
    (SettingsTab::Sync, "备份与同步"),
    (SettingsTab::Passwords, "解压密码本"),
    (SettingsTab::Scrapers, "资料来源"),
    (SettingsTab::Ai, "AI 与模型"),
];

impl SettingsTab {
    fn index(self) -> usize {
        SETTINGS_TABS
            .iter()
            .position(|(tab, _)| *tab == self)
            .unwrap_or_default()
    }

    fn step(self, delta: isize) -> Self {
        let len = SETTINGS_TABS.len() as isize;
        let next = (self.index() as isize + delta).rem_euclid(len) as usize;
        SETTINGS_TABS[next].0
    }
}

pub enum SettingsModalEvent {
    Closed,
}

pub struct SettingsModal {
    presence: Presence<()>,
    active_tab: SettingsTab,
    scroll_handle: ScrollHandle,
    focus_handle: FocusHandle,
    appearance_section: Entity<AppearanceSection>,
    sync_section: Entity<BackupSyncSection>,
    passwords_section: Entity<PasswordBookSection>,
    scrapers_section: Entity<ScraperSection>,
    ai_section: Entity<AiModelSection>,
}

impl EventEmitter<SettingsModalEvent> for SettingsModal {}

impl SettingsModal {
    pub fn new(
        settings: Entity<SettingsState>,
        appearance: Entity<AppearanceState>,
        data_files: Entity<DataFilesState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            presence: Presence::closed(),
            active_tab: SettingsTab::Appearance,
            scroll_handle: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            appearance_section: cx
                .new(|cx| AppearanceSection::new(settings.clone(), appearance, window, cx)),
            sync_section: cx.new(|cx| BackupSyncSection::new(settings.clone(), window, cx)),
            passwords_section: cx.new(|cx| PasswordBookSection::new(settings.clone(), window, cx)),
            scrapers_section: cx
                .new(|cx| ScraperSection::new(settings.clone(), data_files.clone(), window, cx)),
            ai_section: cx.new(|cx| AiModelSection::new(settings, data_files, window, cx)),
        }
    }

    pub fn is_open(&self) -> bool {
        self.presence.is_open()
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.presence.enter(());
        self.scroll_handle.set_offset(point(px(0.), px(0.)));
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn open_tab(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        self.active_tab = tab;
        self.close_section_popovers(cx);
        self.open(window, cx);
    }

    /// 关闭各分区内的临时浮层与待确认状态，返回是否有状态被重置。
    fn close_section_popovers(&mut self, cx: &mut Context<Self>) -> bool {
        let sync = self.sync_section.update(cx, |s, cx| s.close_popovers(cx));
        let pwd = self
            .passwords_section
            .update(cx, |s, cx| s.cancel_pending(cx));
        sync || pwd
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.close_section_popovers(cx);
        if self
            .presence
            .exit_with(SPRING_SECTION, cx, |s| &mut s.presence)
        {
            cx.emit(SettingsModalEvent::Closed);
            cx.notify();
        }
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presence.is_open() {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }

    fn select_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        self.scroll_handle.set_offset(point(px(0.), px(0.)));
        self.close_section_popovers(cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.presence.is_open() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                if !self.close_section_popovers(cx) {
                    self.close(cx);
                }
            }
            "up" if self.focus_handle.is_focused(window) => {
                self.select_tab(self.active_tab.step(-1), cx)
            }
            "down" if self.focus_handle.is_focused(window) => {
                self.select_tab(self.active_tab.step(1), cx)
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for SettingsModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.presence.is_mounted() {
            return div().into_any_element();
        }
        let content = match self.active_tab {
            SettingsTab::Appearance => self.appearance_section.clone().into_any_element(),
            SettingsTab::Sync => self.sync_section.clone().into_any_element(),
            SettingsTab::Passwords => self.passwords_section.clone().into_any_element(),
            SettingsTab::Scrapers => self.scrapers_section.clone().into_any_element(),
            SettingsTab::Ai => self.ai_section.clone().into_any_element(),
        };
        tabs_modal(
            TabsModal {
                id: "settings-modal",
                open: self.presence.is_open(),
                tabs: &SETTINGS_TABS.map(|(_, label)| label),
                active: self.active_tab.index(),
                header: None,
                scroll: &self.scroll_handle,
                focus: &self.focus_handle,
            },
            content,
            window,
            cx,
            |this, cx| this.close(cx),
            |this, ix, cx| this.select_tab(SETTINGS_TABS[ix].0, cx),
            Self::on_key_down,
        )
    }
}
