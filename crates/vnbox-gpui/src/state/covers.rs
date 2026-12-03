use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Context, Subscription, Task};
use vnbox_core::media::{CoverCache, PendingDownload};

pub use vnbox_core::media::CoverStatus as Cover;

use crate::gpui_tokio::Tokio;
use crate::state::settings::SettingsState;

/// 代理地址输入变更时的防抖延迟，避免逐字输入触发高频重下。
const PROXY_CHANGE_DEBOUNCE: Duration = Duration::from_millis(400);

/// 封面 / 背景图解析缓存的 GPUI 封装：缓存决策（本地 / 远程、失败退避、代理重试）由 [`CoverCache`] 负责，
/// 这里只调度后台下载与重试定时器，并在全局代理变更时触发重下。
pub struct CoverStore {
    cache: CoverCache,
    generation: u64,
    last_proxy: Option<String>,
    scheduled_retry_at: Option<Instant>,
    _retry_task: Option<Task<()>>,
    _proxy_retry_task: Option<Task<()>>,
    _settings_sub: Option<Subscription>,
}

impl CoverStore {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            cache: CoverCache::new(cache_dir),
            generation: 0,
            last_proxy: None,
            scheduled_retry_at: None,
            _retry_task: None,
            _proxy_retry_task: None,
            _settings_sub: None,
        }
    }

    pub fn get(&self, source: &str) -> Cover {
        self.cache.get(source)
    }

    /// 清空已解析的封面缓存（例如备份恢复替换 `image_cache` 后重新解析）。
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.cache.clear();
        self.generation = self.generation.wrapping_add(1);
        self.scheduled_retry_at = None;
        self._retry_task = None;
        self._proxy_retry_task = None;
        cx.notify();
    }

    /// 为尚未解析过的图片地址建立缓存条目，远程图片在后台通过当前全局代理下载。
    pub fn ensure<'a>(
        &mut self,
        sources: impl IntoIterator<Item = &'a str>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_settings_observer(cx);
        let proxy = SettingsState::current_proxy(cx);
        if proxy != self.last_proxy {
            self.last_proxy = proxy.clone();
            self.schedule_proxy_retry(cx);
        }
        let now = Instant::now();
        for source in sources {
            if let Some(pending) = self.cache.request(source, now) {
                self.spawn_download(pending, proxy.clone(), cx);
            }
        }
    }

    fn ensure_settings_observer(&mut self, cx: &mut Context<Self>) {
        if self._settings_sub.is_some() {
            return;
        }
        let Some(settings) = SettingsState::global_entity(cx) else {
            return;
        };
        self.last_proxy = settings.read(cx).proxy_url();
        self._settings_sub = Some(cx.observe(&settings, |this, settings, cx| {
            let next_proxy = settings.read(cx).proxy_url();
            if next_proxy == this.last_proxy {
                return;
            }
            this.last_proxy = next_proxy;
            this.schedule_proxy_retry(cx);
        }));
    }

    fn start_download(
        &mut self,
        source: String,
        attempts: u32,
        proxy: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(pending) = self.cache.begin_download(source, attempts) {
            self.spawn_download(pending, proxy, cx);
        }
    }

    fn spawn_download(
        &mut self,
        pending: PendingDownload,
        proxy: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        let (source, attempts) = (pending.source.clone(), pending.attempts);
        let req_proxy = proxy.clone();
        let download = Tokio::spawn(cx, pending.run(req_proxy));
        cx.spawn(async move |this, cx| {
            let result = download.await;
            let _ = this.update(cx, |store, cx| {
                if store.generation != generation {
                    return;
                }
                match result {
                    Ok(Ok(path)) => store.cache.mark_ready(source, path),
                    _ => {
                        let current_proxy = SettingsState::current_proxy(cx);
                        if current_proxy != proxy {
                            // 本次请求发起期间全局代理已变更，直接按新代理立即重下一次。
                            if current_proxy != store.last_proxy {
                                store.last_proxy = current_proxy.clone();
                                store.schedule_proxy_retry(cx);
                            }
                            store.start_download(source, 0, current_proxy, cx);
                            cx.notify();
                            return;
                        }
                        store
                            .cache
                            .record_transient_failure(source, attempts, Instant::now());
                        store.schedule_retry_timer(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn schedule_retry_timer(&mut self, cx: &mut Context<Self>) {
        let Some(deadline) = self.cache.next_auto_retry_deadline() else {
            self.scheduled_retry_at = None;
            self._retry_task = None;
            return;
        };
        if self.scheduled_retry_at.is_some_and(|at| at <= deadline) {
            return;
        }
        self.scheduled_retry_at = Some(deadline);
        let generation = self.generation;
        let wait = deadline.saturating_duration_since(Instant::now());
        self._retry_task = Some(cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let _ = this.update(cx, |store, cx| {
                if store.generation != generation {
                    return;
                }
                store.scheduled_retry_at = None;
                store._retry_task = None;
                store.retry_due_entries(cx);
            });
        }));
    }

    fn retry_due_entries(&mut self, cx: &mut Context<Self>) {
        let due = self.cache.collect_due_auto_retries(Instant::now());
        if !due.is_empty() {
            let proxy = SettingsState::current_proxy(cx);
            self.last_proxy = proxy.clone();
            for (source, attempts) in due {
                self.start_download(source, attempts, proxy.clone(), cx);
            }
            cx.notify();
        }
        self.schedule_retry_timer(cx);
    }

    fn schedule_proxy_retry(&mut self, cx: &mut Context<Self>) {
        if !self.cache.has_failed() {
            self._proxy_retry_task = None;
            return;
        }
        let generation = self.generation;
        self._proxy_retry_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PROXY_CHANGE_DEBOUNCE).await;
            let _ = this.update(cx, |store, cx| {
                if store.generation != generation {
                    return;
                }
                store._proxy_retry_task = None;
                let failed = store.cache.collect_failed_for_proxy_retry();
                if failed.is_empty() {
                    return;
                }
                store.scheduled_retry_at = None;
                store._retry_task = None;
                let proxy = SettingsState::current_proxy(cx);
                store.last_proxy = proxy.clone();
                for source in failed {
                    store.start_download(source, 0, proxy.clone(), cx);
                }
                cx.notify();
            });
        }));
    }
}
