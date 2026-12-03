//! 游戏库页。

mod actions;
mod card;
mod content;
mod context_menu;
mod delete_dialog;
mod filter_popover;
mod import;
mod search;
mod top_bar;

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use crate::ui::input::{InputEvent, InputState};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Pixels, Point, Subscription, Window,
    div, prelude::*,
};
use vnbox_core::models::GameStatus;
use vnbox_core::services::library::GameWithTags;

use self::import::GameImportFlow;
use crate::services::AppServices;
use crate::state::appearance::AppearanceState;
use crate::state::covers::CoverStore;
use crate::state::library::{LibraryState, SectionId};
use crate::state::settings::SettingsState;
use crate::ui::chrome::top_drag_region;
use crate::ui::motion::Presence;
use crate::ui::surfaces::app_canvas_background;
use crate::ui::theme::Palette;
use crate::views::settings::SettingsModal;
use crate::views::stats::StatsModal;

pub enum LibraryEvent {
    OpenGame(String),
    OpenAssistant,
}

/// 右键菜单与删除弹窗需要的游戏摘要。
struct MenuGame {
    id: String,
    title: String,
    status: GameStatus,
    install_dir: String,
}

impl MenuGame {
    fn from(item: &GameWithTags) -> Rc<Self> {
        Rc::new(Self {
            id: item.game.id.clone(),
            title: item.game.title.clone(),
            status: item.game.status,
            install_dir: item.game.install_dir.trim().to_string(),
        })
    }
}

struct ContextMenuState {
    game: Rc<MenuGame>,
    position: Point<Pixels>,
}

struct PendingDelete {
    game: Rc<MenuGame>,
    from_disk: bool,
    deleting: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterTab {
    Tags,
    Developers,
    Statuses,
}

pub struct LibraryView {
    library: Entity<LibraryState>,
    appearance: Entity<AppearanceState>,
    settings_modal: Entity<SettingsModal>,
    stats_modal: Entity<StatsModal>,
    import_flow: Entity<GameImportFlow>,
    covers: Entity<CoverStore>,
    focus_handle: FocusHandle,
    search_input: Entity<InputState>,
    filter_input: Entity<InputState>,
    search: Presence<()>,
    filter: Presence<()>,
    filter_tab: FilterTab,
    filter_query: String,
    collapsed: HashSet<SectionId>,
    /// 右上角搜索按钮槽位的实测坐标 `(x, y)`，供搜索胶囊共享变形精确对齐起止点。
    search_slot_origin: Rc<Cell<Option<(f32, f32)>>>,
    menu: Presence<ContextMenuState>,
    pending_delete: Presence<PendingDelete>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<LibraryEvent> for LibraryView {}

impl LibraryView {
    pub fn new(
        library: Entity<LibraryState>,
        settings: Entity<SettingsState>,
        appearance: Entity<AppearanceState>,
        settings_modal: Entity<SettingsModal>,
        stats_modal: Entity<StatsModal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let cache_dir = AppServices::get(cx).app_data_dir.join("image_cache");
        let covers = cx.new(|_| CoverStore::new(cache_dir));
        let import_flow = cx.new(|cx| GameImportFlow::new(library.clone(), settings, window, cx));
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索游戏名称、拼音或会社..."));
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索标签..."));
        let subscriptions = vec![
            cx.observe(&library, |this, _, cx| {
                this.sync_covers(cx);
                cx.notify();
            }),
            cx.observe(&appearance, |_, _, cx| cx.notify()),
            cx.observe(&settings_modal, |_, _, cx| cx.notify()),
            cx.observe(&stats_modal, |_, _, cx| cx.notify()),
            cx.observe(&import_flow, |_, _, cx| cx.notify()),
            cx.observe(&covers, |_, _, cx| cx.notify()),
            cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().to_string();
                    this.library
                        .update(cx, |s, cx| s.set_search_query(query, cx));
                }
            }),
            cx.subscribe(&filter_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.filter_query = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
        ];
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let mut view = Self {
            library,
            appearance,
            settings_modal,
            stats_modal,
            import_flow,
            covers,
            focus_handle,
            search_input,
            filter_input,
            search: Presence::closed(),
            filter: Presence::closed(),
            filter_tab: FilterTab::Tags,
            filter_query: String::new(),
            collapsed: HashSet::new(),
            search_slot_origin: Rc::new(Cell::new(None)),
            menu: Presence::closed(),
            pending_delete: Presence::closed(),
            _subscriptions: subscriptions,
        };
        view.sync_covers(cx);
        view
    }

    /// 从子视图返回后重新获得键盘焦点（Escape 等快捷键依赖它）。
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    /// 备份恢复后清空已缓存的封面解析结果，待游戏库重载后重新解析。
    pub fn clear_covers(&mut self, cx: &mut Context<Self>) {
        self.covers.update(cx, |c, cx| c.clear(cx));
    }

    fn sync_covers(&mut self, cx: &mut Context<Self>) {
        let sources: Vec<String> = self
            .library
            .read(cx)
            .games
            .iter()
            .filter_map(|g| g.game.cover_path.clone())
            .collect();
        self.covers
            .update(cx, |c, cx| c.ensure(sources.iter().map(String::as_str), cx));
    }

    /// Escape 依次关闭：导入弹窗 → 删除弹窗 → 右键菜单 → 筛选浮层 → 搜索框。
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape" {
            return;
        }
        if self.import_flow.update(cx, |f, cx| f.handle_escape(cx)) {
            cx.stop_propagation();
            return;
        }
        if self.pending_delete.is_open() {
            self.cancel_delete(cx);
        } else if self.menu.is_open() {
            self.close_menu(cx);
        } else if self.filter.is_open() {
            self.toggle_filter(window, cx);
        } else if self.search.is_open() {
            self.close_search(window, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }
}

impl Render for LibraryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let viewport = window.viewport_size();
        let has_active = self.library.read(cx).has_active_search_or_filter();
        let bg_img = self.appearance.read(cx).custom_background_image();

        div()
            .id("library-page")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p.canvas)
            .text_color(p.ink)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(app_canvas_background(
                "library-wallpaper",
                bg_img,
                &p,
                viewport,
            ))
            .child(top_drag_region())
            .child(self.render_content(&p, viewport, cx))
            .child(self.render_top_bar(&p, window, cx))
            .when(self.search.is_mounted(), |el| {
                el.child(self.render_search(&p, viewport, cx))
            })
            .when(!has_active, |el| {
                el.child(self.render_import_button(&p, cx))
            })
            .children(self.render_context_menu(&p, cx))
            .children(self.render_delete_dialog(&p, cx))
            .child(self.import_flow.clone())
    }
}
