use std::time::Duration;

use gpui::{
    AnimationExt as _, Context, Entity, SpringAnimation, Window, deferred, div, point, prelude::*,
    px,
};
use vnbox_core::models::AppSettings;

use crate::state::appearance::{AppearanceState, DecodedBackground, DecodedFanart};
use crate::state::data_files::DataFilesState;
use crate::state::library::LibraryState;
use crate::state::runtime::{RuntimeEvent, RuntimeState};
use crate::state::settings::{SettingsEvent, SettingsState};
use crate::ui::motion::{Presence, SPRING_SECTION, exit_wait};
use crate::ui::theme::Palette;
use crate::ui::toast::Toaster;
use crate::views::assistant::{AssistantEvent, AssistantView};
use crate::views::detail::{DetailEvent, GameDetailView};
use crate::views::library::{LibraryEvent, LibraryView};
use crate::views::media_setup::DefaultMediaSetupModal;
use crate::views::settings::{SettingsModal, SettingsModalEvent};
use crate::views::stats::{StatsEvent, StatsModal};

/// VNBox GPUI 根视图：持有全局状态实体，负责路由（游戏库 / 游戏详情 / 检索助手）与全局浮层。
pub struct RootApp {
    detail: Presence<Entity<GameDetailView>>,
    /// 详情页入场弹簧稳定后置 `true`，期间暂不渲染底层游戏库以节省绘制开销。
    detail_settled: bool,
    detail_settle_gen: u64,
    assistant: Presence<()>,
    assistant_settled: bool,
    assistant_settle_gen: u64,
    assistant_view: Entity<AssistantView>,
    library: Entity<LibraryState>,
    settings: Entity<SettingsState>,
    runtime: Entity<RuntimeState>,
    appearance: Entity<AppearanceState>,
    data_files: Entity<DataFilesState>,
    library_view: Entity<LibraryView>,
    settings_modal: Entity<SettingsModal>,
    stats_modal: Entity<StatsModal>,
    media_setup_modal: Entity<DefaultMediaSetupModal>,
    toaster: Entity<Toaster>,
}

impl RootApp {
    pub fn new(
        initial_settings: AppSettings,
        initial_background: Option<DecodedBackground>,
        initial_fanart: Option<DecodedFanart>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let toaster = Toaster::install(cx);
        let settings = cx.new(|cx| SettingsState::new(initial_settings, cx));
        let appearance = cx.new(|cx| {
            AppearanceState::new(
                settings.clone(),
                initial_background,
                initial_fanart,
                window,
                cx,
            )
        });
        let library = cx.new(LibraryState::new);
        let runtime = cx.new(RuntimeState::new);
        cx.observe(&appearance, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&runtime, |this, _, event: &RuntimeEvent, cx| {
            if let RuntimeEvent::Started(id) | RuntimeEvent::Ended(id) = event {
                this.library
                    .update(cx, |l, cx| l.refresh_game(id.clone(), cx));
            }
        })
        .detach();
        cx.subscribe(&settings, |this, _, event: &SettingsEvent, cx| {
            if *event == SettingsEvent::BackupRestored {
                this.library_view.update(cx, |v, cx| v.clear_covers(cx));
                this.library.update(cx, |l, cx| l.reload(cx));
                this.data_files.update(cx, |df, cx| df.refresh_status(cx));
                this.assistant_view
                    .update(cx, |v, cx| v.reload_after_restore(cx));
                if this.detail.is_open() {
                    this.detail_settled = false;
                    this.detail_settle_gen = this.detail_settle_gen.wrapping_add(1);
                    this.detail.exit_with(SPRING_SECTION, cx, |v| &mut v.detail);
                    cx.notify();
                }
                if this.assistant.is_open() {
                    this.assistant_settled = false;
                    this.assistant_settle_gen = this.assistant_settle_gen.wrapping_add(1);
                    this.assistant
                        .exit_with(SPRING_SECTION, cx, |v| &mut v.assistant);
                    cx.notify();
                }
            }
        })
        .detach();

        let data_files = cx.new(|cx| DataFilesState::new(settings.clone(), cx));
        let settings_modal = cx.new(|cx| {
            SettingsModal::new(
                settings.clone(),
                appearance.clone(),
                data_files.clone(),
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &settings_modal,
            window,
            |this, _, event: &SettingsModalEvent, window, cx| match event {
                SettingsModalEvent::Closed => this.restore_active_focus(window, cx),
            },
        )
        .detach();
        let stats_modal = cx.new(|cx| StatsModal::new(library.clone(), runtime.clone(), cx));
        cx.subscribe_in(
            &stats_modal,
            window,
            |this, _, event, window, cx| match event {
                StatsEvent::OpenGame(id) => this.open_game(id, window, cx),
                StatsEvent::Closed => this.restore_active_focus(window, cx),
            },
        )
        .detach();
        let media_setup_modal = cx.new(|cx| DefaultMediaSetupModal::new(appearance.clone(), cx));
        let assistant_view = cx.new(|cx| {
            AssistantView::new(
                settings.clone(),
                appearance.clone(),
                data_files.clone(),
                settings_modal.clone(),
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &assistant_view,
            window,
            |this, _, event, window, cx| match event {
                AssistantEvent::Back => this.close_assistant(window, cx),
            },
        )
        .detach();
        let library_view = cx.new(|cx| {
            LibraryView::new(
                library.clone(),
                settings.clone(),
                appearance.clone(),
                settings_modal.clone(),
                stats_modal.clone(),
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &library_view,
            window,
            |this, _, event, window, cx| match event {
                LibraryEvent::OpenGame(id) => this.open_game(id, window, cx),
                LibraryEvent::OpenAssistant => this.open_assistant(window, cx),
            },
        )
        .detach();

        Self {
            detail: Presence::closed(),
            detail_settled: false,
            detail_settle_gen: 0,
            assistant: Presence::closed(),
            assistant_settled: false,
            assistant_settle_gen: 0,
            assistant_view,
            library,
            settings,
            runtime,
            appearance,
            data_files,
            library_view,
            settings_modal,
            stats_modal,
            media_setup_modal,
            toaster,
        }
    }

    fn restore_active_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_modal.read(cx).is_open() || self.stats_modal.read(cx).is_open() {
            return;
        }
        if self.assistant.is_open() {
            self.assistant_view
                .update(cx, |v, cx| v.focus_on_enter(window, cx));
        } else if !self.detail.is_open() {
            self.library_view.update(cx, |v, cx| v.focus(window, cx));
        }
    }

    fn open_game(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(game) = self.library.read(cx).find_game(id).map(|g| g.game.clone()) else {
            return;
        };
        if self.assistant.is_open() {
            self.assistant_settled = false;
            self.assistant_settle_gen = self.assistant_settle_gen.wrapping_add(1);
            self.assistant
                .exit_with(SPRING_SECTION, cx, |v| &mut v.assistant);
        }
        let detail = cx.new(|cx| {
            GameDetailView::new(
                &game,
                self.library.clone(),
                self.settings.clone(),
                self.runtime.clone(),
                self.appearance.clone(),
                window,
                cx,
            )
        });
        cx.subscribe_in(&detail, window, |this, _, event, window, cx| match event {
            DetailEvent::Back => this.back_to_library(window, cx),
        })
        .detach();
        self.detail_settled = false;
        self.detail_settle_gen = self.detail_settle_gen.wrapping_add(1);
        let generation = self.detail_settle_gen;
        self.detail.enter(detail);
        let wait = exit_wait(SPRING_SECTION, 0.001, Duration::from_millis(650));
        cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.detail_settle_gen == generation && this.detail.is_open() {
                    this.detail_settled = true;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn back_to_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.detail.is_open() {
            return;
        }
        self.detail_settled = false;
        self.detail_settle_gen = self.detail_settle_gen.wrapping_add(1);
        self.detail.exit_with(SPRING_SECTION, cx, |v| &mut v.detail);
        self.library_view.update(cx, |v, cx| v.focus(window, cx));
        cx.notify();
    }

    fn open_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.assistant.is_open() {
            return;
        }
        if self.detail.is_open() {
            self.detail_settled = false;
            self.detail_settle_gen = self.detail_settle_gen.wrapping_add(1);
            self.detail.exit_with(SPRING_SECTION, cx, |v| &mut v.detail);
        }
        self.assistant_settled = false;
        self.assistant_settle_gen = self.assistant_settle_gen.wrapping_add(1);
        let generation = self.assistant_settle_gen;
        self.assistant.enter(());
        self.assistant_view
            .update(cx, |v, cx| v.focus_on_enter(window, cx));
        let wait = exit_wait(SPRING_SECTION, 0.001, Duration::from_millis(650));
        cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.assistant_settle_gen == generation && this.assistant.is_open() {
                    this.assistant_settled = true;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn close_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.assistant.is_open() {
            return;
        }
        self.assistant_settled = false;
        self.assistant_settle_gen = self.assistant_settle_gen.wrapping_add(1);
        self.assistant
            .exit_with(SPRING_SECTION, cx, |v| &mut v.assistant);
        self.library_view.update(cx, |v, cx| v.focus(window, cx));
        cx.notify();
    }
}

impl Render for RootApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let detail_open = self.detail.is_open();
        let detail_mounted = self.detail.is_mounted();
        let assistant_open = self.assistant.is_open();
        let assistant_mounted = self.assistant.is_mounted();
        let subpage_open = detail_open || assistant_open;
        let subpage_mounted = detail_mounted || assistant_mounted;
        let subpage_settled = self.detail_settled || self.assistant_settled;

        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p.canvas)
            .text_color(p.ink)
            .when(!subpage_settled, |el| {
                if subpage_mounted {
                    el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(self.library_view.clone())
                            .with_spring(
                                "route-library-transition",
                                SpringAnimation::new(SPRING_SECTION)
                                    .to(subpage_open)
                                    .from(!subpage_open),
                                |el, phase| {
                                    let t = phase.clamp(0.0..=1.0);
                                    el.opacity(t.interpolate(1.0, 0.35))
                                        .layer_scale(t.interpolate(1.0, 0.97))
                                },
                            ),
                    )
                } else {
                    el.child(self.library_view.clone())
                }
            })
            .when(assistant_mounted, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .when(assistant_open, |el| el.occlude())
                        .child(self.assistant_view.clone())
                        .with_spring(
                            "route-assistant-transition",
                            SpringAnimation::new(SPRING_SECTION)
                                .to(assistant_open)
                                .from(false),
                            |el, phase| {
                                let t = phase.clamp(0.0..=1.0);
                                el.opacity(t.0)
                                    .layer_scale(t.interpolate(0.97, 1.0))
                                    .layer_translate(point(px(0.), t.interpolate(px(16.), px(0.))))
                            },
                        ),
                )
            })
            .children(self.detail.value().cloned().map(|detail| {
                div()
                    .absolute()
                    .inset_0()
                    .when(detail_open, |el| el.occlude())
                    .child(detail)
                    .with_spring(
                        "route-detail-transition",
                        SpringAnimation::new(SPRING_SECTION)
                            .to(detail_open)
                            .from(false),
                        |el, phase| {
                            let t = phase.clamp(0.0..=1.0);
                            el.opacity(t.0)
                                .layer_scale(t.interpolate(0.97, 1.0))
                                .layer_translate(point(px(0.), t.interpolate(px(16.), px(0.))))
                        },
                    )
            }))
            .child(self.settings_modal.clone())
            .child(self.stats_modal.clone())
            .child(self.media_setup_modal.clone())
            .child(deferred(self.toaster.clone()).with_priority(10))
    }
}
