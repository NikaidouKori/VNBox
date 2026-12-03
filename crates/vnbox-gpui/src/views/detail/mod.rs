//! 游戏详情页：
//! Layer 0 横幅背景、Layer 1 标题 / 操作栏与信息卡片、顶层悬浮控件与单游戏设置模态框。

mod hero;
mod info;
mod settings;

use std::time::Duration;

use crate::ui::scroll::ScrollableElement as _;
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, KeyDownEvent, Render,
    ScrollHandle, Subscription, Task, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;
use vnbox_core::models::Game;

use self::hero::{HERO_SCROLL_THRESHOLD, HeroBackdrop, HeroSource, hero_height};
use self::info::Translation;
pub use self::settings::GameSettingsTab;
use self::settings::{GameSettingsEvent, GameSettingsModal};
use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::appearance::AppearanceState;
use crate::state::game_config::GameConfigState;
use crate::state::library::LibraryState;
use crate::state::runtime::{RuntimeEvent, RuntimeState};
use crate::state::settings::SettingsState;
use crate::ui::alert::AlertDialog;
use crate::ui::chrome::{top_drag_region, window_controls};
use crate::ui::motion::{Presence, SPRING_SECTION, TAP_SCALE_ICON, TAP_SCALE_PILL};
use crate::ui::surfaces::{
    DialogTone, IconSurface, IconTone, PillSize, dialog_button, empty_state, icon_button,
    pill_button,
};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;
use crate::ui::toast::{ToastTone, toast};

pub enum DetailEvent {
    Back,
}

/// 页面内容的最大宽度与水平留白。
fn page_container(viewport_width: f32) -> Div {
    div()
        .mx_auto()
        .w_full()
        .max_w(px(1280.))
        .px(px(if viewport_width >= 640. { 32. } else { 24. }))
}

fn drop_owned_hero(hero: Option<HeroBackdrop>, cx: &mut App) {
    if let Some(hero) = hero
        && hero.owned
    {
        cx.drop_image(hero.image, None);
    }
}

pub struct GameDetailView {
    game_id: String,
    library: Entity<LibraryState>,
    settings: Entity<SettingsState>,
    runtime: Entity<RuntimeState>,
    appearance: Entity<AppearanceState>,
    config: Option<Entity<GameConfigState>>,
    settings_modal: Option<Entity<GameSettingsModal>>,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    hero: Option<HeroBackdrop>,
    hero_task: Option<Task<()>>,
    translation: Translation,
    launch_error: Presence<String>,
    ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DetailEvent> for GameDetailView {}

impl GameDetailView {
    pub fn new(
        game: &Game,
        library: Entity<LibraryState>,
        settings: Entity<SettingsState>,
        runtime: Entity<RuntimeState>,
        appearance: Entity<AppearanceState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let game_id = game.id.clone();
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let subscriptions = vec![
            cx.observe(&library, |this, _, cx| {
                this.sync_fanart(cx);
                this.sync_translation_snapshot(cx);
                cx.notify();
            }),
            cx.observe(&appearance, |this, _, cx| {
                this.sync_fanart(cx);
                cx.notify();
            }),
            cx.observe(&runtime, |this, _, cx| {
                this.sync_ticker(cx);
                cx.notify();
            }),
            cx.subscribe_in(
                &runtime,
                window,
                |this, _, event: &RuntimeEvent, window, cx| {
                    this.on_runtime_event(event, window, cx);
                },
            ),
            cx.on_release(|this, cx| {
                drop_owned_hero(this.hero.take(), cx);
            }),
        ];

        let mut view = Self {
            game_id,
            library,
            settings,
            runtime,
            appearance,
            config: None,
            settings_modal: None,
            focus_handle,
            scroll_handle: ScrollHandle::new(),
            hero: None,
            hero_task: None,
            translation: Translation::default(),
            launch_error: Presence::closed(),
            ticker: None,
            _subscriptions: subscriptions,
        };
        view.preload_initial_fanart(cx);
        view.sync_ticker(cx);
        view
    }

    fn current_bg_source(&self, cx: &App) -> Option<String> {
        self.library
            .read(cx)
            .find_game(&self.game_id)
            .and_then(|g| g.game.bg_path.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// 进入详情页首帧直接读取已预计算的 `.vnbg` 横幅缓存（无独立横幅或缓存缺失时复用常驻默认横幅）。
    fn preload_initial_fanart(&mut self, cx: &mut Context<Self>) {
        if let Some(bg_source) = self.current_bg_source(cx) {
            let app_data_dir = &AppServices::get(cx).app_data_dir;
            if let Some(hero) = HeroBackdrop::load_cached(app_data_dir, &bg_source) {
                self.hero = Some(hero);
                return;
            }
        }
        self.hero = self
            .appearance
            .read(cx)
            .default_fanart_image()
            .map(HeroBackdrop::from_default);
    }

    /// 横幅配置或全局默认横幅变更时同步切换纹理与局部亮度网格。
    fn sync_fanart(&mut self, cx: &mut Context<Self>) {
        if let Some(bg_source) = self.current_bg_source(cx) {
            if self
                .hero
                .as_ref()
                .is_some_and(|h| h.source == HeroSource::Game(bg_source.clone()))
            {
                return;
            }
            let app_data_dir = AppServices::get(cx).app_data_dir.clone();
            let target = bg_source.clone();
            let job = Tokio::run_blocking(cx, move || {
                HeroBackdrop::load_cached(&app_data_dir, &bg_source)
            });
            self.hero_task = Some(cx.spawn(async move |this, cx| {
                let loaded = job.await.ok().flatten();
                let _ = this.update(cx, |this, cx| {
                    if this.current_bg_source(cx).as_deref() != Some(target.as_str()) {
                        drop_owned_hero(loaded, cx);
                        return;
                    }
                    let next = loaded.or_else(|| {
                        this.appearance
                            .read(cx)
                            .default_fanart_image()
                            .map(HeroBackdrop::from_default)
                    });
                    let old = std::mem::replace(&mut this.hero, next);
                    drop_owned_hero(old, cx);
                    cx.notify();
                });
            }));
            return;
        }

        self.hero_task = None;
        let default_fanart = self.appearance.read(cx).default_fanart_image();
        let already_current = match (&self.hero, default_fanart) {
            (Some(hero), Some((path, _, _))) => hero.source == HeroSource::Default(path.clone()),
            (None, None) => true,
            _ => false,
        };
        if already_current {
            return;
        }
        let next = default_fanart.map(HeroBackdrop::from_default);
        let old = std::mem::replace(&mut self.hero, next);
        drop_owned_hero(old, cx);
    }

    /// 含当前运行中会话在内的累计游玩秒数。
    fn total_play_seconds(&self, cx: &Context<Self>) -> i64 {
        let base = self
            .library
            .read(cx)
            .find_game(&self.game_id)
            .map_or(0, |g| g.game.total_play_seconds);
        let live = self
            .runtime
            .read(cx)
            .started_at(&self.game_id)
            .map_or(0, |started| {
                (chrono::Utc::now().timestamp() - started).max(0)
            });
        base + live
    }

    /// 游戏运行期间每秒刷新一次累计时长。
    fn sync_ticker(&mut self, cx: &mut Context<Self>) {
        let running = self.runtime.read(cx).is_running(&self.game_id);
        if !running {
            self.ticker = None;
        } else if self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn on_runtime_event(
        &mut self,
        event: &RuntimeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            RuntimeEvent::Started(id) if *id == self.game_id => {
                if self
                    .settings
                    .read(cx)
                    .settings
                    .appearance
                    .minimize_on_game_launch
                {
                    window.minimize_window();
                }
            }
            RuntimeEvent::SaveBackedUp(id) if *id == self.game_id => {
                if let Some(config) = &self.config {
                    config.update(cx, |c, cx| c.reload_slots(cx));
                }
            }
            RuntimeEvent::LaunchFailed { game_id, message } if *game_id == self.game_id => {
                self.launch_error.enter(message.clone());
            }
            RuntimeEvent::StopFailed { game_id, message } if *game_id == self.game_id => {
                toast(cx, ToastTone::Error, format!("结束游戏失败：{message}"));
            }
            _ => {}
        }
        cx.notify();
    }

    fn ensure_settings_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<GameSettingsModal>> {
        if let Some(modal) = &self.settings_modal {
            return Some(modal.clone());
        }
        let game = self
            .library
            .read(cx)
            .find_game(&self.game_id)
            .map(|g| g.game.clone())?;
        let config = self
            .config
            .get_or_insert_with(|| cx.new(|cx| GameConfigState::new(&game, cx)))
            .clone();
        let game_id = self.game_id.clone();
        let library = self.library.clone();
        let settings = self.settings.clone();
        let modal =
            cx.new(|cx| GameSettingsModal::new(game_id, library, settings, config, window, cx));
        self._subscriptions
            .push(cx.observe(&modal, |_, _, cx| cx.notify()));
        self._subscriptions.push(cx.subscribe_in(
            &modal,
            window,
            |this, _, event: &GameSettingsEvent, window, cx| match event {
                GameSettingsEvent::Closed => this.focus_handle.focus(window, cx),
            },
        ));
        self.settings_modal = Some(modal.clone());
        Some(modal)
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(modal) = self.ensure_settings_modal(window, cx) {
            modal.update(cx, |m, cx| m.open(GameSettingsTab::Basic, window, cx));
        }
    }

    fn dismiss_launch_error(&mut self, cx: &mut Context<Self>) {
        if self
            .launch_error
            .exit_with(SPRING_SECTION, cx, |v| &mut v.launch_error)
        {
            cx.notify();
        }
    }

    /// Escape：先关闭启动失败弹窗，其次返回游戏库（设置模态框自行处理 Escape）。
    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape"
            || self
                .settings_modal
                .as_ref()
                .is_some_and(|m| m.read(cx).is_open())
        {
            return;
        }
        if self.launch_error.is_open() {
            self.dismiss_launch_error(cx);
        } else {
            cx.emit(DetailEvent::Back);
        }
        cx.stop_propagation();
    }

    fn render_launch_error(&self, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let message = self.launch_error.value()?.clone();
        let buttons = vec![
            dialog_button(
                "launch-error-close",
                "关闭",
                DialogTone::Secondary,
                false,
                p,
            )
            .on_click(cx.listener(|this, _, _, cx| this.dismiss_launch_error(cx)))
            .tap_scale(TAP_SCALE_PILL)
            .into_any_element(),
            dialog_button(
                "launch-error-settings",
                "前往设置",
                DialogTone::Primary,
                false,
                p,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.dismiss_launch_error(cx);
                this.open_settings(window, cx);
            }))
            .tap_scale(TAP_SCALE_PILL)
            .into_any_element(),
        ];
        Some(
            AlertDialog {
                id: "launch-error-dialog",
                open: self.launch_error.is_open(),
                priority: 5,
                title: "无法启动游戏".into(),
                description: message.into(),
                extra: Vec::new(),
                buttons,
            }
            .render(
                p,
                cx.listener(|this, _, _, cx| this.dismiss_launch_error(cx)),
            ),
        )
    }

    /// 横幅顶部悬浮控件所处区域的局部主题：停留在横幅内时跟随画面亮度，滚出后恢复全局主题。
    fn overlay_palettes(
        &self,
        viewport_width: f32,
        height: f32,
        p: &Palette,
    ) -> (Palette, Palette) {
        let over_hero = -f32::from(self.scroll_handle.offset().y) < HERO_SCROLL_THRESHOLD;
        match (&self.hero, over_hero) {
            (Some(hero), true) => (
                hero.top_left_palette(viewport_width, height, p),
                hero.top_right_palette(viewport_width, height, p),
            ),
            _ => (*p, *p),
        }
    }
}

impl Render for GameDetailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let viewport_width = window.viewport_size().width.as_f32();
        let height = hero_height(viewport_width);
        let exists = self.library.read(cx).find_game(&self.game_id).is_some();
        let (left_palette, right_palette) = self.overlay_palettes(viewport_width, height, &p);
        let hero_palette = self
            .hero
            .as_ref()
            .map_or(p, |hero| hero.bottom_palette(viewport_width, height, &p));

        let content = if exists {
            div()
                .relative()
                .flex()
                .flex_col()
                .w_full()
                .child(
                    div()
                        .relative()
                        .w_full()
                        .overflow_hidden()
                        .child(self.render_backdrop(height, &p))
                        .child(self.render_hero_actions(
                            &self.game_id,
                            height,
                            viewport_width,
                            &hero_palette,
                            &p,
                            cx,
                        )),
                )
                .child(self.render_info(viewport_width, &p, cx))
        } else {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .pt(px(72.))
                .child(empty_state("未找到该游戏", &p))
                .child(
                    pill_button("detail-missing-back", "返回游戏库", PillSize::Md, false, &p)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailEvent::Back)))
                        .tap_scale(TAP_SCALE_PILL),
                )
        };

        div()
            .id("game-detail")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p.canvas)
            .text_color(p.ink)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(top_drag_region())
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(
                        div()
                            .id("detail-scroll")
                            .size_full()
                            .track_scroll(&self.scroll_handle)
                            .overflow_y_scroll()
                            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                            .child(content),
                    )
                    .vertical_scrollbar(&self.scroll_handle),
            )
            .child(
                div().absolute().top(px(16.)).left(px(16.)).child(
                    icon_button(
                        "detail-back",
                        IconName::ChevronLeft,
                        18.,
                        IconSurface::Glass,
                        IconTone::Default,
                        &left_palette,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailEvent::Back)))
                    .tap_scale(TAP_SCALE_ICON),
                ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(16.))
                    .right(px(14.))
                    .child(window_controls(window, &right_palette)),
            )
            .children(self.settings_modal.clone())
            .children(self.render_launch_error(&p, cx))
    }
}
