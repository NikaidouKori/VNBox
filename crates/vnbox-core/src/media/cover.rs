use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::hero::{fnv1a_hex, temp_sibling_path};
use crate::net::{self, is_http_url};

/// 远程封面下载失败后的自动退避间隔（秒）；超出次数后停止自动定时重试，仅在代理变更或冷却后重新触发时再试。
const RETRY_BACKOFF_SECS: [u64; 4] = [5, 15, 45, 120];
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// 封面在 UI 层的可见状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoverStatus {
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
    /// 远程下载临时失败：按冷却退避或在代理变更时允许重试（对外表现为 `CoverStatus::Missing`）。
    Failed {
        attempts: u32,
        retry_after: Instant,
    },
}

impl CacheEntry {
    fn to_status(&self) -> CoverStatus {
        match self {
            Self::Loading => CoverStatus::Loading,
            Self::Ready(path) => CoverStatus::Ready(path.clone()),
            Self::PermanentMissing | Self::Failed { .. } => CoverStatus::Missing,
        }
    }
}

/// 需要由调用方在后台执行的远程封面下载。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDownload {
    pub source: String,
    /// 本次之前已失败的次数。
    pub attempts: u32,
    pub cache_path: PathBuf,
}

impl PendingDownload {
    /// 下载并原子写入本地缓存文件，成功时返回缓存路径。
    pub async fn run(self, proxy: Option<String>) -> Result<PathBuf, String> {
        download_to(&self.cache_path, &self.source, proxy.as_deref()).await?;
        Ok(self.cache_path)
    }
}

/// 封面 / 背景图解析缓存状态机：本地路径直接使用，远程地址下载到 `image_cache` 后再使用。
/// 区分本地 / 非法地址的永久缺失与网络临时失败，支持有限次指数退避及代理变更后重试。
/// 只负责决策，不持有任何异步任务；下载与定时器由 UI 层调度。
pub struct CoverCache {
    entries: HashMap<String, CacheEntry>,
    cache_dir: PathBuf,
}

impl CoverCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            entries: HashMap::new(),
            cache_dir,
        }
    }

    pub fn get(&self, source: &str) -> CoverStatus {
        self.entries
            .get(source.trim())
            .map(CacheEntry::to_status)
            .unwrap_or(CoverStatus::Missing)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// 为尚未解析过（或失败冷却已到期）的图片地址建立缓存条目；需要远程下载时返回下载参数。
    pub fn request(&mut self, source: &str, now: Instant) -> Option<PendingDownload> {
        let source = source.trim();
        if source.is_empty() {
            return None;
        }
        let attempts = self.retryable_attempts(source, now)?;
        if !is_remote_prefix(source) {
            let path = Path::new(source);
            let entry = if path.is_file() {
                CacheEntry::Ready(path.into())
            } else {
                CacheEntry::PermanentMissing
            };
            self.entries.insert(source.to_string(), entry);
            return None;
        }
        if !is_http_url(source) {
            self.entries
                .insert(source.to_string(), CacheEntry::PermanentMissing);
            return None;
        }
        self.begin_download(source.to_string(), attempts)
    }

    /// 开始（或重试）远程下载：命中磁盘缓存时直接就绪，否则标记为加载中并返回下载参数。
    pub fn begin_download(&mut self, source: String, attempts: u32) -> Option<PendingDownload> {
        let cache_path = cover_cache_path(&self.cache_dir, &source);
        if cache_path.metadata().is_ok_and(|m| m.len() > 0) {
            self.entries
                .insert(source, CacheEntry::Ready(cache_path.into()));
            return None;
        }
        self.entries.insert(source.clone(), CacheEntry::Loading);
        Some(PendingDownload {
            source,
            attempts,
            cache_path,
        })
    }

    pub fn mark_ready(&mut self, source: String, path: PathBuf) {
        self.entries.insert(source, CacheEntry::Ready(path.into()));
    }

    pub fn record_transient_failure(&mut self, source: String, prev_attempts: u32, now: Instant) {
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

    /// 最近一次自动重试的到期时间（已超出自动重试次数的条目不参与）。
    pub fn next_auto_retry_deadline(&self) -> Option<Instant> {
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

    /// 冷却已到期、可自动重试的条目及其已失败次数。
    pub fn collect_due_auto_retries(&self, now: Instant) -> Vec<(String, u32)> {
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

    pub fn has_failed(&self) -> bool {
        self.entries
            .values()
            .any(|entry| matches!(entry, CacheEntry::Failed { .. }))
    }

    /// 代理变更时需要立即重下的全部临时失败条目。
    pub fn collect_failed_for_proxy_retry(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(_, entry)| matches!(entry, CacheEntry::Failed { .. }))
            .map(|(source, _)| source.clone())
            .collect()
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
    let ext = reqwest::Url::parse(source).ok().and_then(|u| {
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

/// 远程封面在 `image_cache` 中的缓存文件路径。
pub fn cover_cache_path(cache_dir: &Path, source: &str) -> PathBuf {
    cache_dir.join(format!("{}.{}", fnv1a_hex(source), cache_extension(source)))
}

async fn download_to(cache_path: &Path, url: &str, proxy: Option<&str>) -> Result<(), String> {
    let bytes = net::get_bytes(url, DOWNLOAD_TIMEOUT, proxy).await?;
    let cache_path = cache_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if let Some(dir) = cache_path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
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
    let cache_path = cover_cache_path(cache_dir, source);
    if cache_path.metadata().is_ok_and(|m| m.len() > 0) {
        return Ok(());
    }
    download_to(&cache_path, source, proxy).await
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut cache = CoverCache::new(PathBuf::from("cache"));
        let base = Instant::now();
        let url = "https://example.com/cover.jpg".to_string();

        cache.record_transient_failure(url.clone(), 0, base);
        assert_eq!(cache.get(&url), CoverStatus::Missing);
        assert_eq!(
            cache.next_auto_retry_deadline(),
            Some(base + Duration::from_secs(5))
        );
        assert!(
            cache
                .collect_due_auto_retries(base + Duration::from_secs(4))
                .is_empty()
        );
        assert_eq!(
            cache.collect_due_auto_retries(base + Duration::from_secs(5)),
            vec![(url.clone(), 1)]
        );

        // 达到最大自动重试次数后不再安排自动重试，但仍保留 Failed 以便代理变更时立即重下。
        cache.record_transient_failure(url.clone(), 4, base);
        assert_eq!(cache.next_auto_retry_deadline(), None);
        assert!(
            cache
                .collect_due_auto_retries(base + Duration::from_secs(600))
                .is_empty()
        );
        assert_eq!(cache.collect_failed_for_proxy_retry(), vec![url]);
    }

    #[test]
    fn proxy_retry_skips_permanent_missing_and_ready_entries() {
        let mut cache = CoverCache::new(PathBuf::from("cache"));
        let now = Instant::now();
        cache
            .entries
            .insert("C:\\missing.png".into(), CacheEntry::PermanentMissing);
        cache.entries.insert(
            "https://example.com/ok.png".into(),
            CacheEntry::Ready(PathBuf::from("cache/ok.png").into()),
        );
        cache.record_transient_failure("https://example.com/temp.png".into(), 2, now);

        let later = now + Duration::from_secs(600);
        assert_eq!(cache.retryable_attempts("C:\\missing.png", later), None);
        assert_eq!(
            cache.retryable_attempts("https://example.com/ok.png", later),
            None
        );
        assert_eq!(
            cache.retryable_attempts(
                "https://example.com/temp.png",
                now + Duration::from_secs(10)
            ),
            None
        );
        assert_eq!(
            cache.retryable_attempts(
                "https://example.com/temp.png",
                now + Duration::from_secs(45)
            ),
            Some(3)
        );
        assert_eq!(
            cache.retryable_attempts("https://example.com/new.png", now),
            Some(0)
        );
        assert_eq!(
            cache.collect_failed_for_proxy_retry(),
            vec!["https://example.com/temp.png".to_string()]
        );
    }

    #[test]
    fn request_resolves_local_and_invalid_sources_without_download() {
        let mut cache = CoverCache::new(std::env::temp_dir().join("vnbox-cover-test-none"));
        let now = Instant::now();
        assert_eq!(cache.request("  ", now), None);
        assert_eq!(cache.request("Z:\\definitely\\missing.png", now), None);
        assert_eq!(
            cache.get("Z:\\definitely\\missing.png"),
            CoverStatus::Missing
        );
        let pending = cache
            .request("https://example.com/a.png", now)
            .expect("remote source should download");
        assert_eq!(pending.attempts, 0);
        assert_eq!(cache.get("https://example.com/a.png"), CoverStatus::Loading);
        assert_eq!(cache.request("https://example.com/a.png", now), None);
    }
}
