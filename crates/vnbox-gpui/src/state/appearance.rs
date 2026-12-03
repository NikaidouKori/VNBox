use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Context, Entity, RenderImage, Subscription, Task, Window, WindowAppearance, px};
use gpui_kit::base::{
    ColorTokens, ScrollbarEntrance, ScrollbarMode, ScrollbarMotion, ScrollbarStyles,
    ScrollbarTheme, SemanticThemeTokens, TextViewDefaults, TextViewStyle, Theme, ThemeAppearance,
};
use vnbox_core::models::AppSettings;
use vnbox_core::services::app_settings::{self, AppearanceAssetKind, BACKGROUND_SUBDIR};
use vnbox_core::util::is_safe_filename;

use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::settings::{SettingsEvent, SettingsState};
use crate::ui::motion::{Presence, SPRING_SECTION};
use crate::ui::theme::Palette;
use crate::ui::toast::{ToastTone, toast};
use crate::utils::{
    LumaGrid, analyze_image_is_light, decode_render_image, default_fanart_cache_path,
    is_supported_image_path, pick_file, read_hero_cache, write_hero_cache_from_path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreference {
    Light,
    Dark,
    System,
}

impl ThemePreference {
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }
}

fn is_dark_appearance(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

fn resolve_asset_path(app_data_dir: &Path, filename: Option<&str>) -> Option<Arc<Path>> {
    let name = filename.map(str::trim).filter(|s| is_safe_filename(s))?;
    let path = app_data_dir.join(BACKGROUND_SUBDIR).join(name);
    path.is_file().then(|| path.into())
}

fn asset_slot_index(kind: AppearanceAssetKind) -> usize {
    match kind {
        AppearanceAssetKind::Background => 0,
        AppearanceAssetKind::Cover => 1,
        AppearanceAssetKind::Fanart => 2,
    }
}

fn asset_label(kind: AppearanceAssetKind) -> &'static str {
    match kind {
        AppearanceAssetKind::Background => "背景图",
        AppearanceAssetKind::Cover => "默认封面",
        AppearanceAssetKind::Fanart => "默认横幅",
    }
}

fn store_theme_preference(settings: &Entity<SettingsState>, pref: ThemePreference, cx: &mut App) {
    settings.update(cx, |s, cx| {
        s.update_appearance(|a| a.theme_preference = pref.as_str().to_string(), cx);
    });
}

/// 已解码好的自定义壁纸（路径 + GPUI 同步绘制帧）。
pub type DecodedBackground = (Arc<Path>, Arc<RenderImage>);
/// 已预计算好的全局默认横幅（路径 + GPUI 同步绘制帧 + 降采样亮度网格）。
pub type DecodedFanart = (Arc<Path>, Arc<RenderImage>, LumaGrid);
type PrebuiltFanart = (Arc<RenderImage>, LumaGrid);
type AssetRequestResult = Result<(Option<String>, Option<PrebuiltFanart>), String>;

/// 全局外观状态：浅色/深色/自动主题、背景图亮度分析、自定义背景与默认媒体回退图。
pub struct AppearanceState {
    pub settings: Entity<SettingsState>,
    system_dark: bool,
    pub detected_bg_dark: Option<bool>,
    pub analyzing_bg: bool,
    pub custom_background_path: Option<Arc<Path>>,
    custom_background_image: Option<DecodedBackground>,
    pub default_cover_path: Option<Arc<Path>>,
    pub default_fanart_path: Option<Arc<Path>>,
    default_fanart_image: Option<DecodedFanart>,
    /// 首次启动时缺少默认封面 / 横幅的引导弹窗。
    pub setup_modal: Presence<()>,
    _bg_decode_task: Option<Task<()>>,
    _fanart_load_task: Option<Task<()>>,
    _analyze_task: Option<Task<()>>,
    _asset_tasks: [Option<Task<()>>; 3],
    _subscriptions: [Subscription; 2],
}

impl AppearanceState {
    /// 打开窗口前同步解码当前自定义壁纸，让游戏库首帧直接绘制壁纸而不闪白屏。
    pub fn preload_background(
        app_data_dir: &Path,
        settings: &AppSettings,
    ) -> Option<DecodedBackground> {
        let path = resolve_asset_path(
            app_data_dir,
            settings.appearance.custom_background.as_deref(),
        )?;
        let image = decode_render_image(&path)?;
        Some((path, image))
    }

    /// 打开窗口前直接读取已预计算的默认横幅缓存，进入回退详情页时无需解码立即可用。
    pub fn preload_default_fanart(
        app_data_dir: &Path,
        settings: &AppSettings,
    ) -> Option<DecodedFanart> {
        let path = resolve_asset_path(app_data_dir, settings.appearance.default_fanart.as_deref())?;
        let (image, luma) = read_hero_cache(&default_fanart_cache_path(app_data_dir))?;
        Some((path, image, luma))
    }

    pub fn new(
        settings: Entity<SettingsState>,
        initial_background: Option<DecodedBackground>,
        initial_fanart: Option<DecodedFanart>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub_settings = cx.subscribe(&settings, |this, _, event: &SettingsEvent, cx| {
            if *event == SettingsEvent::BackupRestored {
                this._asset_tasks = [None, None, None];
                if let Some((_, old)) = this.custom_background_image.take() {
                    cx.drop_image(old, None);
                }
                if let Some((_, old, _)) = this.default_fanart_image.take() {
                    cx.drop_image(old, None);
                }
            }
            this.sync_from_settings(cx);
        });
        let sub_window = cx.observe_window_appearance(window, |this, window, cx| {
            this.system_dark = is_dark_appearance(window.appearance());
            this.apply_resolved_theme(cx);
            cx.notify();
        });

        let mut state = Self {
            settings,
            system_dark: is_dark_appearance(window.appearance()),
            detected_bg_dark: None,
            analyzing_bg: false,
            custom_background_path: None,
            custom_background_image: initial_background,
            default_cover_path: None,
            default_fanart_path: None,
            default_fanart_image: initial_fanart,
            setup_modal: Presence::closed(),
            _bg_decode_task: None,
            _fanart_load_task: None,
            _analyze_task: None,
            _asset_tasks: [None, None, None],
            _subscriptions: [sub_settings, sub_window],
        };
        state.sync_from_settings(cx);
        if state.default_cover_path.is_none() || state.default_fanart_path.is_none() {
            state.setup_modal.enter(());
        }
        state
    }

    pub fn custom_background_image(&self) -> Option<Arc<RenderImage>> {
        self.custom_background_image
            .as_ref()
            .map(|(_, image)| image.clone())
    }

    pub fn default_fanart_image(&self) -> Option<&DecodedFanart> {
        self.default_fanart_image.as_ref()
    }

    pub fn theme_preference(&self, cx: &App) -> ThemePreference {
        ThemePreference::from_str_lossy(
            &self.settings.read(cx).settings.appearance.theme_preference,
        )
    }

    fn resolved_dark(&self, cx: &App) -> bool {
        match self.theme_preference(cx) {
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
            ThemePreference::System => {
                let auto = self
                    .settings
                    .read(cx)
                    .settings
                    .appearance
                    .auto_theme_from_background;
                self.detected_bg_dark
                    .filter(|_| auto && self.custom_background_path.is_some())
                    .unwrap_or(self.system_dark)
            }
        }
    }

    pub fn apply_resolved_theme(&self, cx: &mut App) {
        let dark = self.resolved_dark(cx);
        let palette = if dark {
            Palette::dark()
        } else {
            Palette::light()
        };
        let mut colors = if dark {
            ColorTokens::dark()
        } else {
            ColorTokens::light()
        };
        colors.foreground = palette.ink;
        colors.muted_foreground = palette.ink_secondary;
        colors.primary = palette.apple_blue;
        colors.border = palette.settings_divider;
        colors.selection = palette.apple_blue.opacity(0.28);

        let scrollbar_mode = if cx.should_auto_hide_scrollbars() {
            ScrollbarMode::Scrolling
        } else {
            ScrollbarMode::Hover
        };
        let scrollbar_motion = ScrollbarMotion::default()
            .with_idle(Duration::from_secs(2))
            .with_enter(Duration::from_millis(260))
            .with_exit(Duration::from_millis(450))
            .with_expand(Duration::from_millis(240))
            .with_entrance(ScrollbarEntrance::Fade)
            .with_thumb_hover_entrance(match scrollbar_mode {
                ScrollbarMode::Scrolling | ScrollbarMode::Always => ScrollbarEntrance::Fade,
                ScrollbarMode::Hover => ScrollbarEntrance::SlideAndFade,
            });
        let thumb = palette.ink_tertiary.opacity(0.45);
        let thumb_hover = palette.ink_secondary.opacity(0.65);
        let scrollbar_styles = ScrollbarStyles::default()
            .track(|s| s.bg(gpui::transparent_black()))
            .track_hover(|s| s.bg(gpui::transparent_black()))
            .track_active(|s| s.bg(gpui::transparent_black()))
            .thumb(move |s| s.bg(thumb).radius(px(999.)))
            .thumb_hover(move |s| s.bg(thumb_hover).radius(px(999.)))
            .thumb_active(move |s| s.bg(thumb_hover).radius(px(999.)));

        let base_theme = Theme {
            appearance: if dark {
                ThemeAppearance::Dark
            } else {
                ThemeAppearance::Light
            },
            tokens: SemanticThemeTokens {
                colors,
                ..SemanticThemeTokens::default()
            },
            scrollbar: ScrollbarTheme::new()
                .with_mode(scrollbar_mode)
                .with_motion(scrollbar_motion)
                .with_styles(scrollbar_styles),
            resizable: Default::default(),
        };
        TextViewDefaults::new()
            .with_style(TextViewStyle::from_theme(&base_theme))
            .with_inherit_text_color(true)
            .install(cx);
        cx.set_global(base_theme);
        cx.set_global(palette);
        cx.refresh_windows();
    }

    pub fn set_theme_preference(&mut self, pref: ThemePreference, cx: &mut Context<Self>) {
        store_theme_preference(&self.settings, pref, cx);
    }

    /// 设置变更后重新解析资源路径（不再在启动时重复解码背景图计算色调，直接复用持久化结果）。
    fn sync_from_settings(&mut self, cx: &mut Context<Self>) {
        let app_data_dir = AppServices::get(cx).app_data_dir.clone();
        let appearance = &self.settings.read(cx).settings.appearance;
        let resolve = |name: &Option<String>| resolve_asset_path(&app_data_dir, name.as_deref());
        let background = resolve(&appearance.custom_background);
        let saved_dark = appearance.custom_background_dark;
        let fanart = resolve(&appearance.default_fanart);
        self.default_cover_path = resolve(&appearance.default_cover);
        self.default_fanart_path = fanart.clone();
        self.custom_background_path = background.clone();

        if let Some(path) = fanart {
            self.sync_default_fanart_image(path, cx);
        } else {
            self._fanart_load_task = None;
            if let Some((_, old, _)) = self.default_fanart_image.take() {
                cx.drop_image(old, None);
            }
        }

        if let Some(path) = background {
            if !self.analyzing_bg {
                self.detected_bg_dark = saved_dark;
            }
            self.sync_background_image(path, cx);
        } else {
            self._bg_decode_task = None;
            if let Some((_, old)) = self.custom_background_image.take() {
                cx.drop_image(old, None);
            }
            self._analyze_task = None;
            self.analyzing_bg = false;
            self.detected_bg_dark = None;
        }

        self.apply_resolved_theme(cx);
        cx.notify();
    }

    /// 壁纸路径变化时在后台解码为 [`RenderImage`]，完成后替换旧纹理并释放 GPU 缓存。
    fn sync_background_image(&mut self, path: Arc<Path>, cx: &mut Context<Self>) {
        if self
            .custom_background_image
            .as_ref()
            .is_some_and(|(loaded_path, _)| *loaded_path == path)
        {
            return;
        }
        let target_path = path.clone();
        let decode = Tokio::run_blocking(cx, move || decode_render_image(&path));
        self._bg_decode_task = Some(cx.spawn(async move |this, cx| {
            let decoded = decode.await.ok().flatten();
            let _ = this.update(cx, |state, cx| {
                if state.custom_background_path.as_ref() != Some(&target_path) {
                    return;
                }
                let old = state.custom_background_image.take();
                state.custom_background_image = decoded.map(|image| (target_path, image));
                if let Some((_, old_image)) = old {
                    cx.drop_image(old_image, None);
                }
                cx.notify();
            });
        }));
    }

    /// 默认横幅变化时（如恢复备份后）在后台直接读取预计算缓存并挂载到内存。
    fn sync_default_fanart_image(&mut self, path: Arc<Path>, cx: &mut Context<Self>) {
        if self
            .default_fanart_image
            .as_ref()
            .is_some_and(|(loaded_path, _, _)| *loaded_path == path)
        {
            return;
        }
        let cache_path = default_fanart_cache_path(&AppServices::get(cx).app_data_dir);
        let load = Tokio::run_blocking(cx, move || read_hero_cache(&cache_path));
        self._fanart_load_task = Some(cx.spawn(async move |this, cx| {
            let loaded = load.await.ok().flatten();
            let _ = this.update(cx, |state, cx| {
                if state.default_fanart_path.as_ref() != Some(&path) {
                    return;
                }
                let old = state.default_fanart_image.take();
                state.default_fanart_image = loaded.map(|(image, luma)| (path, image, luma));
                if let Some((_, old_image, _)) = old {
                    cx.drop_image(old_image, None);
                }
                cx.notify();
            });
        }));
    }

    /// 仅在用户主动选择新背景图后，在后台降采样分析明暗色调并持久化结果。
    fn analyze_selected_background(&mut self, path: Arc<Path>, cx: &mut Context<Self>) {
        self.analyzing_bg = true;
        self.detected_bg_dark = None;
        let analyze = Tokio::run_blocking(cx, move || analyze_image_is_light(&path));
        self._analyze_task = Some(cx.spawn(async move |this, cx| {
            let is_light = analyze.await.ok().flatten();
            let _ = this.update(cx, |state, cx| {
                state.on_background_analyzed(is_light.map(|l| !l), cx)
            });
        }));
        cx.notify();
    }

    fn on_background_analyzed(&mut self, bg_dark: Option<bool>, cx: &mut Context<Self>) {
        self.analyzing_bg = false;
        self._analyze_task = None;
        self.detected_bg_dark = bg_dark;
        self.settings.update(cx, |s, cx| {
            s.update_appearance(
                |a| {
                    a.custom_background_dark = bg_dark;
                    if let Some(dark) = bg_dark
                        && a.auto_theme_from_background
                    {
                        a.theme_preference = if dark {
                            ThemePreference::Dark
                        } else {
                            ThemePreference::Light
                        }
                        .as_str()
                        .to_string();
                    }
                },
                cx,
            );
        });
        self.apply_resolved_theme(cx);
        cx.notify();
    }

    pub fn pick_asset(&mut self, kind: AppearanceAssetKind, cx: &mut Context<Self>) {
        let picked = pick_file(cx, format!("选择{}", asset_label(kind)));
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else { return };
            let _ = this.update(cx, |state, cx| state.set_asset_from_path(kind, path, cx));
        })
        .detach();
    }

    pub fn set_asset_from_path(
        &mut self,
        kind: AppearanceAssetKind,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if !is_supported_image_path(&path) {
            toast(cx, ToastTone::Error, "不支持该文件格式，请选择图片文件");
            return;
        }
        let svc = AppServices::get(cx).clone();
        let req = Tokio::run(cx, async move {
            let prebuilt_fanart = if kind == AppearanceAssetKind::Fanart {
                let src = path.clone();
                let cache_path = default_fanart_cache_path(&svc.app_data_dir);
                let built = tokio::task::spawn_blocking(move || {
                    write_hero_cache_from_path(&src, &cache_path)
                })
                .await
                .map_err(|_| "图片处理失败，请更换其他图片重试".to_string())??;
                Some(built)
            } else {
                None
            };
            let source = path.to_string_lossy().into_owned();
            let filename = app_settings::set_appearance_asset_from_path(
                &svc.store,
                &svc.app_data_dir,
                kind,
                source,
            )
            .await?;
            Ok((Some(filename), prebuilt_fanart))
        });
        self.finish_asset_request(kind, "设置", req, cx);
    }

    pub fn clear_asset(&mut self, kind: AppearanceAssetKind, cx: &mut Context<Self>) {
        let svc = AppServices::get(cx).clone();
        let req = Tokio::run(cx, async move {
            app_settings::clear_appearance_asset(&svc.store, &svc.app_data_dir, kind).await?;
            if kind == AppearanceAssetKind::Fanart {
                let _ = tokio::fs::remove_file(default_fanart_cache_path(&svc.app_data_dir)).await;
            }
            Ok((None, None))
        });
        self.finish_asset_request(kind, "清除", req, cx);
    }

    /// 资源写入完成后同步文件名；新选背景图时触发一次降采样色调分析，清除背景时恢复「自动」主题。
    fn finish_asset_request(
        &mut self,
        kind: AppearanceAssetKind,
        verb: &'static str,
        req: Task<AssetRequestResult>,
        cx: &mut Context<Self>,
    ) {
        let slot = asset_slot_index(kind);
        self._asset_tasks[slot] = Some(cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |state, cx| {
                state._asset_tasks[slot] = None;
                match result {
                    Ok((filename, prebuilt_fanart)) => {
                        let cleared = filename.is_none();
                        let app_data_dir = AppServices::get(cx).app_data_dir.clone();
                        let resolved_path = resolve_asset_path(&app_data_dir, filename.as_deref());
                        if kind == AppearanceAssetKind::Fanart {
                            state._fanart_load_task = None;
                            let old = state.default_fanart_image.take();
                            if let (Some(path), Some((image, luma))) =
                                (resolved_path.clone(), prebuilt_fanart)
                            {
                                state.default_fanart_path = Some(path.clone());
                                state.default_fanart_image = Some((path, image, luma));
                            }
                            if let Some((_, old_image, _)) = old {
                                cx.drop_image(old_image, None);
                            }
                        }
                        state.settings.update(cx, |s, cx| {
                            s.set_appearance_asset_filename(kind, filename, cx)
                        });
                        if kind == AppearanceAssetKind::Background {
                            if cleared {
                                state._analyze_task = None;
                                state.analyzing_bg = false;
                                state.detected_bg_dark = None;
                                state.settings.update(cx, |s, cx| {
                                    s.update_appearance(
                                        |a| {
                                            a.custom_background_dark = None;
                                            a.theme_preference =
                                                ThemePreference::System.as_str().to_string();
                                        },
                                        cx,
                                    );
                                });
                            } else if let Some(path) = resolved_path {
                                state.custom_background_path = Some(path.clone());
                                state.analyze_selected_background(path, cx);
                            }
                        }
                    }
                    Err(err) => toast(
                        cx,
                        ToastTone::Error,
                        format!("{verb}{}失败：{err}", asset_label(kind)),
                    ),
                }
            });
        }));
    }

    pub fn default_media_ready(&self) -> bool {
        self.default_cover_path.is_some() && self.default_fanart_path.is_some()
    }

    pub fn close_setup_modal(&mut self, cx: &mut Context<Self>) {
        if !self.default_media_ready() {
            return;
        }
        if self
            .setup_modal
            .exit_with(SPRING_SECTION, cx, |s| &mut s.setup_modal)
        {
            cx.notify();
        }
    }
}
