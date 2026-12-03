//! 单游戏设置模态框：基础启动配置、存档管理、补丁管理与元数据在线刮削 / 手动编辑。

mod basic;
mod bound;
mod metadata;
mod patches;
mod saves;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent, Render,
    ScrollHandle, Window, div, point, prelude::*, px,
};

use self::basic::BasicSection;
use self::metadata::MetadataSection;
use self::patches::PatchesSection;
use self::saves::SavesSection;
use crate::state::game_config::GameConfigState;
use crate::state::library::LibraryState;
use crate::state::settings::SettingsState;
use crate::ui::motion::{Presence, SPRING_SECTION};
use crate::ui::settings::{TabsModal, tabs_modal};
use crate::ui::theme::Palette;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameSettingsTab {
    Basic,
    Saves,
    Patches,
    Metadata,
}

const TABS: [(GameSettingsTab, &str); 4] = [
    (GameSettingsTab::Basic, "基础"),
    (GameSettingsTab::Saves, "存档"),
    (GameSettingsTab::Patches, "补丁"),
    (GameSettingsTab::Metadata, "游戏资料"),
];

impl GameSettingsTab {
    fn index(self) -> usize {
        TABS.iter()
            .position(|(tab, _)| *tab == self)
            .unwrap_or_default()
    }
}

pub enum GameSettingsEvent {
    /// 用户关闭了设置模态框（详情页据此归还键盘焦点）。
    Closed,
}

pub struct GameSettingsModal {
    game_id: String,
    library: Entity<LibraryState>,
    presence: Presence<()>,
    tab: GameSettingsTab,
    scroll_handle: ScrollHandle,
    focus_handle: FocusHandle,
    basic: Entity<BasicSection>,
    saves: Entity<SavesSection>,
    patches: Entity<PatchesSection>,
    metadata: Entity<MetadataSection>,
}

impl EventEmitter<GameSettingsEvent> for GameSettingsModal {}

impl GameSettingsModal {
    pub fn new(
        game_id: String,
        library: Entity<LibraryState>,
        settings: Entity<SettingsState>,
        config: Entity<GameConfigState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let basic = cx.new(|cx| BasicSection::new(config.clone(), window, cx));
        let saves = cx.new(|cx| SavesSection::new(game_id.clone(), config.clone(), window, cx));
        let patches = cx.new(|cx| PatchesSection::new(config, window, cx));
        let metadata = cx
            .new(|cx| MetadataSection::new(game_id.clone(), library.clone(), settings, window, cx));
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        cx.observe(&patches, |_, _, cx| cx.notify()).detach();
        Self {
            game_id,
            library,
            presence: Presence::closed(),
            tab: GameSettingsTab::Basic,
            scroll_handle: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            basic,
            saves,
            patches,
            metadata,
        }
    }

    pub fn is_open(&self) -> bool {
        self.presence.is_open()
    }

    pub fn open(&mut self, tab: GameSettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        self.presence.enter(());
        self.patches.update(cx, |s, _| s.set_modal_open(true));
        self.scroll_handle.set_offset(point(px(0.), px(0.)));
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.patches.update(cx, |s, cx| {
            s.set_modal_open(false);
            s.discard_pending_imports(cx);
        });
        self.cancel_note_edits(cx);
        if self
            .presence
            .exit_with(SPRING_SECTION, cx, |s| &mut s.presence)
        {
            cx.emit(GameSettingsEvent::Closed);
            cx.notify();
        }
    }

    fn select_tab(&mut self, tab: GameSettingsTab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.cancel_note_edits(cx);
            self.tab = tab;
            self.scroll_handle.set_offset(point(px(0.), px(0.)));
            cx.notify();
        }
    }

    /// 放弃各分区正在编辑的备注，返回是否有备注被取消。
    fn cancel_note_edits(&mut self, cx: &mut Context<Self>) -> bool {
        let saves = self.saves.update(cx, |s, cx| s.cancel_note_edit(cx));
        let patches = self.patches.update(cx, |s, cx| s.cancel_note_edit(cx));
        saves || patches
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.presence.is_open() || event.keystroke.key != "escape" {
            return;
        }
        if !self.cancel_note_edits(cx) {
            self.close(cx);
        }
        cx.stop_propagation();
    }

    fn sidebar_header(&self, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let library = self.library.read(cx);
        let game = &library.find_game(&self.game_id)?.game;
        Some(
            div()
                .mb_3()
                .px(px(10.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .letter_spacing(-0.01)
                        .text_color(p.ink)
                        .child(game.title.clone()),
                )
                .child(
                    div()
                        .mt(px(2.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(p.ink_tertiary)
                        .child(game.developer.clone().unwrap_or_default()),
                )
                .into_any_element(),
        )
    }
}

impl Render for GameSettingsModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.presence.is_mounted() {
            return div().into_any_element();
        }
        let p = Palette::get(cx);
        let content = match self.tab {
            GameSettingsTab::Basic => self.basic.clone().into_any_element(),
            GameSettingsTab::Saves => self.saves.clone().into_any_element(),
            GameSettingsTab::Patches => self.patches.clone().into_any_element(),
            GameSettingsTab::Metadata => self.metadata.clone().into_any_element(),
        };
        let root_dialog = self.patches.update(cx, |s, cx| s.render_root_dialog(cx));
        let modal = tabs_modal(
            TabsModal {
                id: "game-settings-modal",
                open: self.presence.is_open(),
                tabs: &TABS.map(|(_, label)| label),
                active: self.tab.index(),
                header: self.sidebar_header(&p, cx),
                scroll: &self.scroll_handle,
                focus: &self.focus_handle,
            },
            content,
            window,
            cx,
            |this, cx| this.close(cx),
            |this, ix, cx| this.select_tab(TABS[ix].0, cx),
            Self::on_key_down,
        );
        div()
            .absolute()
            .inset_0()
            .child(modal)
            .children(root_dialog)
            .into_any_element()
    }
}
