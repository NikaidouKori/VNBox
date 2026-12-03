use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, Subscription, Task};
use vnbox_core::net::is_http_url;

use crate::gpui_tokio::Tokio;
use crate::state::settings::SettingsState;
use crate::utils::{fnv1a_hex, temp_sibling_path};

/// 远程封面下载失败后的自动退避间隔（秒）；超出次数后停止自动定时重试，仅在代理变更或冷却后重新触发时再试。
const RETRY_BACKOFF_SECS: [u64; 4] = [5, 15, 45, 120];
/// 代理地址输入变更时的防抖延迟，避免逐字输入触发高频重下。
const PROXY_CHANGE_DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cover {
    Loading,
    Ready(Arc<Path>),
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CacheEntry {
    Loading,
    Ready(Arc<Path>),
    /// 本地文件缺失或 URL 非法：永久缺失，不再自动重试。
    PermanentMissing,
    /// 远程下载临时失败：按冷却退避或在代理变更时允许重试（对外 `get()` 返回 `Cover::Missing`）。
    Failed {
        attempts: u32,
        retry_after: Instant,
    },
}

impl CacheEntry {
    fn to_cover(&self) -> Cover {
        match self {
            Self::Loading => Cover::Loading,
            Self::Ready(path) => Cover::Ready(path.clone()),
            Self::PermanentMissing | Self::Failed { .. } => Cover::Missing,
        }
    }
}

/// 封面 / 背景图解析缓存：本地路径直接使用，远程地址经 reqwest（自动跟随全局代理）下载到 `image_cache` 后再交给 `img()`。
/// 区分本地/非法地址的永久缺失与网络临时失败，支持有限次指数退避及代理变更自动重试。
pub struct CoverStore {
    entries: HashMap<String, CacheEntry>,
    cache_dir: PathBuf,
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
            entries: HashMap::new(),
            cache_dir,
            generation: 0,
            last_proxy: None,
            scheduled_retry_at: None,
            _retry_task: None,
            _proxy_retry_task: None,
            _settings_sub: None,
        }
    }

    pub fn get(&self, source: &str) -> Cover {
        self.entries
            .get(source.trim())
            .map(CacheEntry::to_cover)
            .unwrap_or(Cover::Missing)
    }

    /// 清空已解析的封面缓存（例如备份恢复替换 `image_cache` 后重新解析）。
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.entries.clear();
        self.generation = self.generation.wrapping_add(1);
        self.scheduled_retry_at = None;
        self._retry_task = None;
        self._proxy_retry_task = None;
        cx.notify();
    }

    /// 为尚未解析过的图片地址建立缓存条目，远程图片在后台通过当前全局代理下载；
    /// 已进入失败冷却的远程条目仅在冷却到期后才允许再次尝试。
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

        for source in sources.into_iter().map(str::trim) {
            if source.is_empty() {
                continue;
            }
            let Some(prev_attempts) = self.retryable_attempts(source, now) else {
                continue;
            };

            if !is_remote_prefix(source) {
                let path = Path::new(source);
                let entry = if path.is_file() {
                    CacheEntry::Ready(path.into())
                } else {
                    CacheEntry::PermanentMissing
                };
                self.entries.insert(source.to_string(), entry);
                continue;
            }

            if !is_http_url(source) {
                self.entries
                    .insert(source.to_string(), CacheEntry::PermanentMissing);
                continue;
            }

            self.start_remote_download(source.to_string(), prev_attempts, proxy.clone(), cx);
        }
    }

    fn retryable_attempts(&self, source: &str, now: Instant) -> Option<u32> {
        match self.entries.get(source) {
            Some(CacheEntry::Loading | CacheEntry::Ready(_) | CacheEntry::PermanentMissing) => None,
            Some(CacheEntry::Failed {
                attempts,
                retry_after,
            }) => (now >= *retry_after).then_some(*attempts),
            None => Some(0),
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

    fn cache_path_for(&self, source: &str) -> PathBuf {
        let ext = cache_extension(source);
        self.cache_dir.join(format!("{}.{ext}", fnv1a_hex(source)))
    }

    fn start_remote_download(
        &mut self,
        source: String,
        prev_attempts: u32,
        proxy: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let cache_path = self.cache_path_for(&source);
        if cache_path.metadata().is_ok_and(|m| m.len() > 0) {
            self.entries
                .insert(source, CacheEntry::Ready(cache_path.into()));
            return;
        }

        let generation = self.generation;
        self.entries.insert(source.clone(), CacheEntry::Loading);
        let url = source.clone();
        let cache_dir = self.cache_dir.clone();
        let req_proxy = proxy.clone();
        let download = Tokio::spawn(cx, async move {
            download_to(&cache_dir, &cache_path, &url, req_proxy.as_deref())
                .await
                .map(|()| cache_path)
        });
        cx.spawn(async move |this, cx| {
            let result = download.await;
            let _ = this.update(cx, |store, cx| {
                if store.generation != generation {
                    return;
                }
                match result {
                    Ok(Ok(path)) => {
                        store.entries.insert(source, CacheEntry::Ready(path.into()));
                    }
                    _ => {
                        let current_proxy = SettingsState::current_proxy(cx);
                        if current_proxy != proxy {
                            // 本次请求发起期间全局代理已变更，直接按新代理立即重下一次。
                            if current_proxy != store.last_proxy {
                                store.last_proxy = current_proxy.clone();
                                store.schedule_proxy_retry(cx);
                            }
                            store.start_remote_download(source, 0, current_proxy, cx);
                            cx.notify();
                            return;
                        }
                        store.record_transient_failure(source, prev_attempts, Instant::now());
                        store.schedule_retry_timer(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn record_transient_failure(&mut self, source: String, prev_attempts: u32, now: Instant) {
        let attempts = prev_attempts.saturating_add(1);
        let cooldown = backoff_delay(attempts)
            .unwrap_or_else(|| Duration::from_secs(*RETRY_BACKOFF_SECS.last().unwrap()));
        self.entries.insert(
            source,
            CacheEntry::Failed {
                attempts,
                retry_after: now + cooldown,
            },
        );
    }

    fn next_auto_retry_deadline(&self) -> Option<Instant> {
        self.entries
            .values()
            .filter_map(|entry| match entry {
                CacheEntry::Failed {
                    attempts,
                    retry_after,
                } if backoff_delay(*attempts).is_some() => Some(*retry_after),
                _ => None,
            })
            .min()
    }

    fn collect_due_auto_retries(&self, now: Instant) -> Vec<(String, u32)> {
        self.entries
            .iter()
            .filter_map(|(source, entry)| match entry {
                CacheEntry::Failed {
                    attempts,
                    retry_after,
                } if backoff_delay(*attempts).is_some() && now >= *retry_after => {
                    Some((source.clone(), *attempts))
                }
                _ => None,
            })
            .collect()
    }

    fn collect_failed_for_proxy_retry(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(_, entry)| matches!(entry, CacheEntry::Failed { .. }))
            .map(|(source, _)| source.clone())
            .collect()
    }

    fn schedule_retry_timer(&mut self, cx: &mut Context<Self>) {
        let Some(deadline) = self.next_auto_retry_deadline() else {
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
        let due = self.collect_due_auto_retries(Instant::now());
        if !due.is_empty() {
            let proxy = SettingsState::current_proxy(cx);
            self.last_proxy = proxy.clone();
            for (source, attempts) in due {
                self.start_remote_download(source, attempts, proxy.clone(), cx);
            }
            cx.notify();
        }
        self.schedule_retry_timer(cx);
    }

    fn schedule_proxy_retry(&mut self, cx: &mut Context<Self>) {
        if !self
            .entries
            .values()
            .any(|entry| matches!(entry, CacheEntry::Failed { .. }))
        {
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
                let failed = store.collect_failed_for_proxy_retry();
                if failed.is_empty() {
                    return;
                }
                store.scheduled_retry_at = None;
                store._retry_task = None;
                let proxy = SettingsState::current_proxy(cx);
                store.last_proxy = proxy.clone();
                for source in failed {
                    store.start_remote_download(source, 0, proxy.clone(), cx);
                }
                cx.notify();
            });
        }));
    }
}

fn backoff_delay(attempts: u32) -> Option<Duration> {
    let idx = usize::try_from(attempts.checked_sub(1)?).ok()?;
    RETRY_BACKOFF_SECS
        .get(idx)
        .copied()
        .map(Duration::from_secs)
}

fn is_remote_prefix(source: &str) -> bool {
    source.starts_with("http://") || source.starts_with("https://")
}

/// 从远程图片 URL 路径中提取原有图片后缀（忽略查询参数与片段）。
fn cache_extension(source: &str) -> &'static str {
    let ext = url::Url::parse(source).ok().and_then(|u| {
        Path::new(u.path())
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
    });
    match ext.as_deref() {
        Some("png") => "png",
        Some("jpg") => "jpg",
        Some("jpeg") => "jpeg",
        Some("webp") => "webp",
        _ => "img",
    }
}

async fn download_to(
    cache_dir: &Path,
    cache_path: &Path,
    url: &str,
    proxy: Option<&str>,
) -> Result<(), String> {
    let bytes = vnbox_core::net::get_bytes(url, std::time::Duration::from_secs(15), proxy).await?;
    let cache_dir = cache_dir.to_path_buf();
    let cache_path = cache_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
        let tmp_path = temp_sibling_path(&cache_path, "cover.img");
        if let Err(err) = std::fs::write(&tmp_path, bytes) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.to_string());
        }
        if let Err(err) = std::fs::rename(&tmp_path, &cache_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.to_string());
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 若封面地址为远程 URL 且本地尚未缓存，提前下载到 `image_cache`，供保存元数据时一并落盘。
pub async fn prefetch_cover_to_cache(
    cache_dir: &Path,
    source: &str,
    proxy: Option<&str>,
) -> Result<(), String> {
    let source = source.trim();
    if source.is_empty() || !is_http_url(source) {
        return Ok(());
    }
    let ext = cache_extension(source);
    let cache_path = cache_dir.join(format!("{}.{ext}", fnv1a_hex(source)));
    if cache_path.metadata().is_ok_and(|m| m.len() > 0) {
        return Ok(());
    }
    download_to(cache_dir, &cache_path, source, proxy).await
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::{CacheEntry, Cover, CoverStore, backoff_delay, cache_extension};

    #[test]
    fn preserves_known_image_extensions_from_url_path() {
        assert_eq!(cache_extension("https://t.vndb.org/sf/12/345.jpg"), "jpg");
        assert_eq!(
            cache_extension("https://lain.bgm.tv/pic/cover/l/ab/123.PNG?size=large#top"),
            "png"
        );
        assert_eq!(cache_extension("https://example.com/a/b.webp"), "webp");
        assert_eq!(cache_extension("https://example.com/no-ext"), "img");
    }

    #[test]
    fn backoff_schedule_caps_automatic_retries() {
        assert_eq!(backoff_delay(0), None);
        assert_eq!(backoff_delay(1), Some(Duration::from_secs(5)));
        assert_eq!(backoff_delay(2), Some(Duration::from_secs(15)));
        assert_eq!(backoff_delay(3), Some(Duration::from_secs(45)));
        assert_eq!(backoff_delay(4), Some(Duration::from_secs(120)));
        assert_eq!(backoff_delay(5), None);
    }

    #[test]
    fn transient_failure_respects_cooldown_and_stops_auto_retry_after_limit() {
        let mut store = CoverStore::new(PathBuf::from("cache"));
        let base = Instant::now();
        let url = "https://example.com/cover.jpg".to_string();

        store.record_transient_failure(url.clone(), 0, base);
        assert_eq!(store.get(&url), Cover::Missing);
        assert_eq!(
            store.next_auto_retry_deadline(),
            Some(base + Duration::from_secs(5))
        );
        assert!(
            store
                .collect_due_auto_retries(base + Duration::from_secs(4))
                .is_empty()
        );
        assert_eq!(
            store.collect_due_auto_retries(base + Duration::from_secs(5)),
            vec![(url.clone(), 1)]
        );

        // 达到最大自动重试次数后不再安排自动重试，但仍保留 Failed 以便代理变更时立即重下。
        store.record_transient_failure(url.clone(), 4, base);
        assert_eq!(store.next_auto_retry_deadline(), None);
        assert!(
            store
                .collect_due_auto_retries(base + Duration::from_secs(600))
                .is_empty()
        );
        assert_eq!(store.collect_failed_for_proxy_retry(), vec![url]);
    }

    #[test]
    fn proxy_retry_skips_permanent_missing_and_ready_entries() {
        let mut store = CoverStore::new(PathBuf::from("cache"));
        let now = Instant::now();
        store
            .entries
            .insert("C:\\missing.png".into(), CacheEntry::PermanentMissing);
        store.entries.insert(
            "https://example.com/ok.png".into(),
            CacheEntry::Ready(PathBuf::from("cache/ok.png").into()),
        );
        store.record_transient_failure("https://example.com/temp.png".into(), 2, now);

        assert_eq!(
            store.retryable_attempts("C:\\missing.png", now + Duration::from_secs(600)),
            None
        );
        assert_eq!(
            store.retryable_attempts("https://example.com/ok.png", now + Duration::from_secs(600)),
            None
        );
        assert_eq!(
            store.retryable_attempts(
                "https://example.com/temp.png",
                now + Duration::from_secs(10)
            ),
            None
        );
        assert_eq!(
            store.retryable_attempts(
                "https://example.com/temp.png",
                now + Duration::from_secs(45)
            ),
            Some(3)
        );
        assert_eq!(
            store.retryable_attempts("https://example.com/new.png", now),
            Some(0)
        );
        assert_eq!(
            store.collect_failed_for_proxy_retry(),
            vec!["https://example.com/temp.png".to_string()]
        );
    }
}
