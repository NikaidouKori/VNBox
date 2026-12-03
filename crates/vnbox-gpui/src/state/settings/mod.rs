//! 应用级设置 Store：常规外观、WebDAV、密码本、刮削源与 AI 配置。
//! 所有写操作先乐观更新内存，再经 [`SettingsState::commit`] 异步落库并广播 [`SettingsEvent::Changed`]。

mod backup;
mod passwords;

use std::collections::HashSet;
use std::future::Future;

use gpui::{App, Context, Entity, EventEmitter, Global, Task, WeakEntity};
use vnbox_core::db::Store;
use vnbox_core::error::CoreResult;
use vnbox_core::models::{
    AiModelSettings, AppSettings, ArchivePassword, DEFAULT_SEARCH_PERSONA_PROMPT,
    GeneralAppearanceSettings, ScraperSettings, WebDavSyncSettings,
};
use vnbox_core::services::app_settings::{self, AppearanceAssetKind};
use vnbox_core::services::archive_password;

pub use self::passwords::AddPasswordOutcome;
use crate::gpui_tokio::{OrderedWriter, Tokio};
use crate::services::AppServices;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsEvent {
    /// 被外部整体覆盖（恢复默认值等），界面上的输入框需要重新回填。
    Reloaded,
    /// 应用资源目录已被备份包整体替换并重新挂载数据库。
    BackupRestored,
    Changed,
}

impl SettingsEvent {
    /// 是否需要把 Store 的值整体回填到界面上的输入控件。
    pub fn is_reload(self) -> bool {
        matches!(self, Self::Reloaded | Self::BackupRestored)
    }
}

pub struct SettingsState {
    pub settings: AppSettings,
    pub passwords: Vec<ArchivePassword>,
    pub syncing_webdav: bool,
    pub restoring_backup: bool,
    writer: OrderedWriter,
    pending_temp_passwords: HashSet<String>,
    passwords_epoch: u64,
    _hydrate_task: Task<()>,
    _auto_sync_task: Task<()>,
    _restore_task: Option<Task<()>>,
    _sync_task: Option<Task<()>>,
}

struct GlobalSettings(WeakEntity<SettingsState>);

impl Global for GlobalSettings {}

impl EventEmitter<SettingsEvent> for SettingsState {}

impl SettingsState {
    /// 启动阶段在打开窗口前同步读取 `app_settings`，确保首帧即可确定主题、背景图与默认回退图。
    pub fn load_initial(cx: &App) -> AppSettings {
        let store = AppServices::store(cx);
        Tokio::handle(cx)
            .block_on(app_settings::get_app_settings(&store))
            .unwrap_or_else(|err| {
                eprintln!("初始化读取应用设置失败：{}", err.as_str());
                AppSettings::default()
            })
    }

    pub fn new(settings: AppSettings, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        cx.set_global(GlobalSettings(weak));
        let mut state = Self {
            settings,
            passwords: Vec::new(),
            syncing_webdav: false,
            restoring_backup: false,
            writer: Tokio::ordered_writer(cx),
            pending_temp_passwords: HashSet::new(),
            passwords_epoch: 0,
            _hydrate_task: Task::ready(()),
            _auto_sync_task: Task::ready(()),
            _restore_task: None,
            _sync_task: None,
        };
        state.load_secondary(cx);
        state._auto_sync_task = state.spawn_auto_sync_worker(cx);
        state
    }

    /// 返回当前规范化的全局网络代理地址（空字符串返回 `None`）。
    pub fn proxy_url(&self) -> Option<String> {
        normalize_proxy_url(&self.settings.scrapers.proxy_url)
    }

    /// 从 GPUI 全局上下文读取当前配置的代理地址（供不直接持有 `SettingsState` 的模块使用）。
    pub fn current_proxy(cx: &App) -> Option<String> {
        Self::global_entity(cx).and_then(|entity| entity.read(cx).proxy_url())
    }

    pub(crate) fn global_entity(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalSettings>()
            .and_then(|g| g.0.upgrade())
    }

    /// 是否正在进行云端上传或整包恢复（用于阻止并发备份/恢复竞态）。
    pub fn is_backup_busy(&self) -> bool {
        self.syncing_webdav || self.restoring_backup
    }

    /// 异步加载密码本（不阻塞首帧渲染）。
    fn load_secondary(&mut self, cx: &mut Context<Self>) {
        let store = AppServices::store(cx);
        let fetch = Tokio::run(cx, async move {
            archive_password::list_archive_passwords(&store).await
        });
        self._hydrate_task = cx.spawn(async move |this, cx| {
            let Ok(passwords) = fetch.await else {
                return;
            };
            let _ = this.update(cx, |state, cx| {
                state.passwords = passwords;
                cx.notify();
            });
        });
    }

    /// 重新从当前数据库加载全部设置与密码本，完成后广播 `event`。
    pub fn reload(&mut self, event: SettingsEvent, cx: &mut Context<Self>) {
        let store = AppServices::store(cx);
        let fetch = Tokio::run(cx, async move {
            Ok(tokio::join!(
                app_settings::get_app_settings(&store),
                archive_password::list_archive_passwords(&store),
            ))
        });
        self._hydrate_task = cx.spawn(async move |this, cx| {
            let Ok((app, passwords)) = fetch.await else {
                return;
            };
            let _ = this.update(cx, |state, cx| {
                match app {
                    Ok(app) => state.settings = app,
                    Err(err) => eprintln!("重新加载应用设置失败：{}", err.as_str()),
                }
                match passwords {
                    Ok(passwords) => {
                        state.passwords_epoch = state.passwords_epoch.wrapping_add(1);
                        state.pending_temp_passwords.clear();
                        state.passwords = passwords;
                    }
                    Err(err) => eprintln!("重新加载密码本失败：{}", err.as_str()),
                }
                cx.emit(event);
                cx.notify();
            });
        });
    }

    /// 广播变更并在串行写入队列中持久化，保证「最后一次修改生效」。
    fn commit<T, Fut>(
        &self,
        cx: &mut Context<Self>,
        what: &'static str,
        save: impl FnOnce(Store) -> Fut,
    ) where
        T: Send + 'static,
        Fut: Future<Output = CoreResult<T>> + Send + 'static,
    {
        self.writer.push(what, save(AppServices::store(cx)));
        self.changed(cx);
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.emit(SettingsEvent::Changed);
        cx.notify();
    }

    pub fn update_appearance(
        &mut self,
        f: impl FnOnce(&mut GeneralAppearanceSettings),
        cx: &mut Context<Self>,
    ) {
        f(&mut self.settings.appearance);
        let appearance = self.settings.appearance.clone();
        self.commit(cx, "保存外观设置", |store| async move {
            app_settings::save_appearance_settings(&store, appearance).await
        });
    }

    /// 外观资源文件已由后端写入，仅同步内存中的文件名（切换背景图时同步清空旧色调缓存）。
    pub fn set_appearance_asset_filename(
        &mut self,
        kind: AppearanceAssetKind,
        filename: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let appearance = &mut self.settings.appearance;
        match kind {
            AppearanceAssetKind::Background => {
                if appearance.custom_background != filename {
                    appearance.custom_background_dark = None;
                }
                appearance.custom_background = filename;
            }
            AppearanceAssetKind::Cover => appearance.default_cover = filename,
            AppearanceAssetKind::Fanart => appearance.default_fanart = filename,
        }
        self.changed(cx);
    }

    pub fn update_sync(&mut self, f: impl FnOnce(&mut WebDavSyncSettings), cx: &mut Context<Self>) {
        f(&mut self.settings.sync);
        let sync = self.settings.sync.clone();
        self.commit(cx, "保存同步设置", |store| async move {
            app_settings::save_sync_settings(&store, sync).await
        });
    }

    pub fn update_scrapers(
        &mut self,
        f: impl FnOnce(&mut ScraperSettings),
        cx: &mut Context<Self>,
    ) {
        f(&mut self.settings.scrapers);
        let scrapers = self.settings.scrapers.clone();
        self.commit(cx, "保存资料来源设置", |store| async move {
            app_settings::save_scraper_settings(&store, scrapers).await
        });
    }

    pub fn update_ai(&mut self, f: impl FnOnce(&mut AiModelSettings), cx: &mut Context<Self>) {
        f(&mut self.settings.ai);
        let ai = self.settings.ai.clone();
        self.commit(cx, "保存 AI 设置", |store| async move {
            app_settings::save_ai_settings(&store, ai).await
        });
    }

    pub fn reset_search_persona_prompt(&mut self, cx: &mut Context<Self>) {
        self.update_ai(
            |ai| ai.search_persona_prompt = DEFAULT_SEARCH_PERSONA_PROMPT.to_string(),
            cx,
        );
        cx.emit(SettingsEvent::Reloaded);
    }
}

fn normalize_proxy_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
