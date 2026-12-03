//! 游玩统计模态框：极简数据总览（游玩时长 / 已通关作品、全年热力图、常玩制作社团与时长排行）。

mod data;
mod widgets;

use std::collections::HashMap;

use crate::ui::icon::Icon;
use crate::ui::scroll::ScrollableElement as _;
use chrono::{Local, NaiveDate, Utc};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Render,
    ScrollHandle, Subscription, Task, Window, div, point, prelude::*, px,
};
use gpui_kit::assets::IconName;
use vnbox_core::repo::PlaySessionRepo;

use self::data::{SessionSnapshot, StatsOverview, build_overview, heatmap_query_since_unix};
use self::widgets::{render_heatmap_section, render_kpi_strip, render_rankings_section};
use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::library::LibraryState;
use crate::state::runtime::{RuntimeEvent, RuntimeState};
use crate::ui::motion::{Presence, SPRING_SECTION, TAP_SCALE_ICON};
use crate::ui::overlay::{modal_layer, pop_in, stop_mouse};
use crate::ui::surfaces::{frosted_modal, spinner};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;
use crate::ui::toast::{ToastTone, toast};

pub enum StatsEvent {
    OpenGame(String),
    Closed,
}

pub struct StatsModal {
    library: Entity<LibraryState>,
    runtime: Entity<RuntimeState>,
    presence: Presence<()>,
    scroll_handle: ScrollHandle,
    focus_handle: FocusHandle,
    selected_day: Option<NaiveDate>,
    sessions: SessionSnapshot,
    cached_overview: Option<(NaiveDate, StatsOverview)>,
    loading: bool,
    _load_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<StatsEvent> for StatsModal {}

impl StatsModal {
    pub fn new(
        library: Entity<LibraryState>,
        runtime: Entity<RuntimeState>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe(&library, |this, _, cx| {
                this.cached_overview = None;
                if this.presence.is_mounted() {
                    cx.notify();
                }
            }),
            cx.subscribe(&runtime, |this, _, event: &RuntimeEvent, cx| {
                if matches!(event, RuntimeEvent::Ended(_)) {
                    this.cached_overview = None;
                    if this.presence.is_open() {
                        this.reload_sessions(cx);
                    }
                }
            }),
        ];
        Self {
            library,
            runtime,
            presence: Presence::closed(),
            scroll_handle: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            selected_day: None,
            sessions: SessionSnapshot::default(),
            cached_overview: None,
            loading: false,
            _load_task: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn is_open(&self) -> bool {
        self.presence.is_open()
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.presence.enter(());
        self.scroll_handle.set_offset(point(px(0.), px(0.)));
        self.selected_day = None;
        self.cached_overview = None;
        self.focus_handle.focus(window, cx);
        self.reload_sessions(cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self
            .presence
            .exit_with(SPRING_SECTION, cx, |s| &mut s.presence)
        {
            cx.emit(StatsEvent::Closed);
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

    pub(super) fn toggle_selected_day(&mut self, date: NaiveDate, cx: &mut Context<Self>) {
        self.selected_day = if self.selected_day == Some(date) {
            None
        } else {
            Some(date)
        };
        cx.notify();
    }

    pub(super) fn open_game(&mut self, game_id: String, cx: &mut Context<Self>) {
        self.presence
            .exit_with(SPRING_SECTION, cx, |s| &mut s.presence);
        cx.emit(StatsEvent::OpenGame(game_id));
        cx.notify();
    }

    fn reload_sessions(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let today = Local::now().date_naive();
        let since_unix = heatmap_query_since_unix(today);
        let store = AppServices::store(cx);

        let fetch = Tokio::run(cx, async move {
            let window_sessions = PlaySessionRepo::list_finished_since(&store, since_unix)?;
            Ok(SessionSnapshot { window_sessions })
        });

        self._load_task = Some(cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |state, cx| {
                state.loading = false;
                match result {
                    Ok(snapshot) => {
                        state.sessions = snapshot;
                        state.cached_overview = None;
                    }
                    Err(err) => {
                        toast(cx, ToastTone::Error, format!("加载游玩统计失败：{err}"));
                    }
                }
                cx.notify();
            });
        }));
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.presence.is_open() {
            return;
        }
        if event.keystroke.key == "escape" {
            self.close(cx);
            cx.stop_propagation();
        }
    }

    /// 收集当前仍在运行中的游戏的实时会话增量（秒）。
    fn live_deltas(&self, cx: &Context<Self>) -> HashMap<String, i64> {
        let runtime = self.runtime.read(cx);
        let now = Utc::now().timestamp();
        let mut map = HashMap::new();
        for item in &self.library.read(cx).games {
            if let Some(started_at) = runtime.started_at(&item.game.id) {
                let delta = (now - started_at).max(0);
                if delta > 0 {
                    map.insert(item.game.id.clone(), delta);
                }
            }
        }
        map
    }
}

impl Render for StatsModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.presence.is_mounted() {
            return div().into_any_element();
        }

        let open = self.presence.is_open();
        let p = Palette::get(cx);
        let viewport = window.viewport_size();
        let modal_w = (viewport.width.as_f32() - 32.).min(860.);
        let modal_h = (viewport.height.as_f32() - 40.).min(710.);

        let today = Local::now().date_naive();
        let live_deltas = self.live_deltas(cx);
        let live_overview = (!live_deltas.is_empty()).then(|| {
            build_overview(
                &self.library.read(cx).games,
                &live_deltas,
                &self.sessions,
                today,
            )
        });
        let overview = match &live_overview {
            Some(live) => live,
            None => {
                if !matches!(&self.cached_overview, Some((d, _)) if *d == today) {
                    self.cached_overview = None;
                }
                &self
                    .cached_overview
                    .get_or_insert_with(|| {
                        (
                            today,
                            build_overview(
                                &self.library.read(cx).games,
                                &live_deltas,
                                &self.sessions,
                                today,
                            ),
                        )
                    })
                    .1
            }
        };

        let hover_bg = p.recessed_hover;
        let ink = p.ink;

        let header = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px_8()
            .pt_6()
            .pb_5()
            .border_b_1()
            .border_color(p.settings_divider)
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .letter_spacing(-0.015)
                    .text_color(p.ink)
                    .child("游玩统计"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(self.loading, |el| {
                        el.child(spinner("stats-loading-spinner", 15., p.ink_secondary))
                    })
                    .child(
                        div()
                            .id("stats-modal-close")
                            .flex()
                            .size(px(30.))
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .text_color(p.ink_secondary)
                            .hover(move |s| s.bg(hover_bg).text_color(ink))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                            .child(Icon::new(IconName::X).size(px(16.)))
                            .tap_scale(TAP_SCALE_ICON),
                    ),
            );

        let body = div()
            .id("stats-modal-scroll")
            .flex_1()
            .min_h_0()
            .track_scroll(&self.scroll_handle)
            .overflow_y_scrollbar()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px_8()
                    .pb_6()
                    .child(render_kpi_strip(overview, &p))
                    .child(div().h(px(1.)).w_full().bg(p.settings_divider))
                    .child(render_heatmap_section(overview, self.selected_day, &p, cx))
                    .child(div().h(px(1.)).w_full().bg(p.settings_divider))
                    .child(render_rankings_section(overview, &p, cx)),
            );

        let panel = frosted_modal(
            div()
                .id("stats-modal")
                .occlude()
                .w(px(modal_w))
                .h(px(modal_h))
                .rounded(px(28.))
                .overflow_hidden()
                .flex()
                .flex_col()
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(Self::on_key_down))
                .on_mouse_down(MouseButton::Left, stop_mouse),
            &p,
        )
        .child(header)
        .child(body);

        modal_layer(
            "stats-modal-scrim",
            open,
            5,
            &p,
            cx.listener(|this, _, _, cx| this.close(cx)),
            |layer| {
                layer
                    .p_4()
                    .child(pop_in(panel, "stats-modal-panel-spring", open, 0.96, 12.))
            },
        )
    }
}
