//! 游戏库页的交互逻辑：搜索 / 筛选浮层、分组折叠、右键菜单、标记状态、更换媒体与删除。

use std::rc::Rc;

use gpui::{Context, Pixels, Point, Window};
use vnbox_core::models::GameStatus;

use super::{ContextMenuState, FilterTab, LibraryEvent, LibraryView, MenuGame, PendingDelete};
use crate::state::library::{MediaKind, SectionId, status_label};
use crate::ui::motion::{SPRING_CONTROL, SPRING_SECTION, SPRING_SHARED_LAYOUT};
use crate::ui::toast::{ToastTone, toast};
use crate::utils::pick_file;
use vnbox_core::media::is_supported_image_path;

impl LibraryView {
    pub(super) fn open_game(&mut self, id: String, cx: &mut Context<Self>) {
        cx.emit(LibraryEvent::OpenGame(id));
    }

    pub(super) fn open_assistant(&mut self, cx: &mut Context<Self>) {
        cx.emit(LibraryEvent::OpenAssistant);
    }

    pub(super) fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_open() {
            self.close_search(window, cx);
            return;
        }
        self.search.enter(());
        self.search_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .search
            .exit_with(SPRING_SHARED_LAYOUT, cx, |v| &mut v.search)
        {
            return;
        }
        self.filter.exit_with(SPRING_CONTROL, cx, |v| &mut v.filter);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn toggle_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter.is_open() {
            self.filter.exit_with(SPRING_CONTROL, cx, |v| &mut v.filter);
            self.search_input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.filter.enter(());
            self.clear_filter_query(window, cx);
        }
        cx.notify();
    }

    pub(super) fn set_filter_tab(
        &mut self,
        tab: FilterTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.filter_tab == tab {
            return;
        }
        self.filter_tab = tab;
        self.filter_query.clear();
        if tab == FilterTab::Statuses {
            self.filter_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.search_input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            let placeholder = match tab {
                FilterTab::Developers => "搜索会社...",
                FilterTab::Tags | FilterTab::Statuses => "搜索标签...",
            };
            self.filter_input.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.set_placeholder(placeholder, window, cx);
                s.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn clear_filter_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_query.clear();
        self.filter_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            if self.filter_tab != FilterTab::Statuses {
                s.focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(super) fn clear_search_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        self.library
            .update(cx, |s, cx| s.set_search_query(String::new(), cx));
    }

    pub(super) fn clear_search_and_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.library
            .update(cx, |s, cx| s.clear_search_and_filters(cx));
    }

    pub(super) fn toggle_section(&mut self, id: SectionId, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        cx.notify();
    }

    pub(super) fn open_menu(
        &mut self,
        game: Rc<MenuGame>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.menu.enter(ContextMenuState { game, position });
        cx.notify();
    }

    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.exit_with(SPRING_CONTROL, cx, |v| &mut v.menu) {
            cx.notify();
        }
    }

    pub(super) fn set_status(
        &mut self,
        game: &MenuGame,
        status: GameStatus,
        cx: &mut Context<Self>,
    ) {
        let next = self
            .library
            .update(cx, |s, cx| s.toggle_terminal_status(&game.id, status, cx));
        if let Some(next) = next {
            let msg = format!("已将「{}」标记为{}", game.title, status_label(next));
            toast(cx, ToastTone::Success, msg);
        }
    }

    /// 为指定游戏选择本地图片作为封面或背景。
    pub(super) fn change_media(
        &mut self,
        game: Rc<MenuGame>,
        kind: MediaKind,
        cx: &mut Context<Self>,
    ) {
        let label = match kind {
            MediaKind::Cover => "封面",
            MediaKind::Background => "横幅图",
        };
        let picked = pick_file(cx, "选择图片");
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else { return };
            if !is_supported_image_path(&path) {
                cx.update(|cx| toast(cx, ToastTone::Error, "请选择图片文件"));
                return;
            }
            let path = path.to_string_lossy().into_owned();
            let Ok(task) = this.update(cx, |this, cx| {
                this.library
                    .update(cx, |s, cx| s.set_media(game.id.clone(), kind, path, cx))
            }) else {
                return;
            };
            let (tone, msg) = match task.await {
                Ok(()) => (
                    ToastTone::Success,
                    format!("已更换「{}」的{label}", game.title),
                ),
                Err(err) => (ToastTone::Error, format!("更换{label}失败：{err}")),
            };
            cx.update(|cx| toast(cx, tone, msg));
        })
        .detach();
    }

    pub(super) fn request_delete(
        &mut self,
        game: Rc<MenuGame>,
        from_disk: bool,
        cx: &mut Context<Self>,
    ) {
        self.pending_delete.enter(PendingDelete {
            game,
            from_disk,
            deleting: false,
            error: None,
        });
        cx.notify();
    }

    /// 删除进行中时不允许取消。
    pub(super) fn cancel_delete(&mut self, cx: &mut Context<Self>) {
        if self
            .pending_delete
            .open_value()
            .is_some_and(|p| !p.deleting)
            && self
                .pending_delete
                .exit_with(SPRING_SECTION, cx, |v| &mut v.pending_delete)
        {
            cx.notify();
        }
    }

    pub(super) fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        if !self.pending_delete.is_open() {
            return;
        }
        let Some(pending) = self.pending_delete.value_mut().filter(|p| !p.deleting) else {
            return;
        };
        pending.deleting = true;
        pending.error = None;
        let (game, from_disk) = (pending.game.clone(), pending.from_disk);
        let task = self
            .library
            .update(cx, |s, cx| s.delete_game(game.id.clone(), from_disk, cx));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.pending_delete
                            .exit_with(SPRING_SECTION, cx, |v| &mut v.pending_delete);
                        let msg = if from_disk {
                            format!("已删除「{}」及其本地文件", game.title)
                        } else {
                            format!("已从库中移除「{}」", game.title)
                        };
                        toast(cx, ToastTone::Success, msg);
                    }
                    Err(err) => {
                        if let Some(pending) = this.pending_delete.value_mut() {
                            pending.deleting = false;
                            pending.error = Some(if err.trim().is_empty() {
                                "删除失败，请确认游戏已关闭后重试。".into()
                            } else {
                                err
                            });
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
