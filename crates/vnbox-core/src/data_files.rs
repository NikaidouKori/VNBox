//! 托管本地数据库（VNDB 紧凑二进制检索索引、PotatoDBMapper 映射库）的路径解析、状态查询与在线下载/更新。

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::error::{CoreError, CoreResult, run_blocking};
use crate::net;
use crate::scraper::vn_mapper;
use crate::util::{generate_id, is_safe_filename, resource_dir_candidates};
use crate::vn_search::{self, VnDatabase, dataset};

/// VNDB 检索索引远端下载地址（`vndb.vnidx` + `manifest.json` 的 stored ZIP 包，下载后解包为 `vn_search/vndb/`）。
pub const VN_SEARCH_DB_URL: &str =
    "https://github.com/NikaidouKori/VNBox-ETL/releases/download/vndb-data-latest/vndb.zip";

/// PotatoDBMapper 映射数据库远端下载地址（VNM1 紧凑二进制格式）。
pub const VN_MAPPER_DB_URL: &str =
    "https://github.com/NikaidouKori/VNBox-ETL/releases/download/vn-mapper-latest/vn_mapper.vnmap";

const REQUEST_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const CHUNK_READ_TIMEOUT: Duration = Duration::from_secs(60);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(80);
/// 检索数据包解包总大小上限（防止异常压缩包耗尽磁盘）。
const MAX_DATASET_BYTES: u64 = 1 << 30;

#[derive(Default, Clone)]
struct ConfiguredPaths {
    app_data_dir: Option<PathBuf>,
    resource_dir: Option<PathBuf>,
}

static CONFIGURED_PATHS: LazyLock<RwLock<ConfiguredPaths>> =
    LazyLock::new(|| RwLock::new(ConfiguredPaths::default()));
static VN_SEARCH_UPDATE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static VN_MAPPER_UPDATE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn update_lock(db: ManagedDatabase) -> &'static Mutex<()> {
    match db {
        ManagedDatabase::VnSearch => &VN_SEARCH_UPDATE_LOCK,
        ManagedDatabase::VnMapper => &VN_MAPPER_UPDATE_LOCK,
    }
}

/// 串行化全部托管数据库的在线更新（按固定顺序加锁，避免备份恢复期间与下载任务并发写入托管目录）。
pub(crate) async fn lock_all_updates() -> (
    tokio::sync::MutexGuard<'static, ()>,
    tokio::sync::MutexGuard<'static, ()>,
) {
    let vn_search = VN_SEARCH_UPDATE_LOCK.lock().await;
    let vn_mapper = VN_MAPPER_UPDATE_LOCK.lock().await;
    (vn_search, vn_mapper)
}

/// 注册应用运行时的数据目录与内置资源目录，供 `vn_search`、`vn_mapper` 等模块解析托管数据库路径。
pub fn configure_paths(app_data_dir: PathBuf, resource_dir: Option<PathBuf>) {
    let mut guard = CONFIGURED_PATHS.write().unwrap_or_else(|e| e.into_inner());
    guard.app_data_dir = Some(app_data_dir);
    guard.resource_dir = resource_dir;
}

fn configured_paths() -> ConfiguredPaths {
    CONFIGURED_PATHS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 受管理的本地数据库类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ManagedDatabase {
    /// VNDB AI 检索索引目录（`vndb/`，含 `vndb.vnidx` 与 `manifest.json`，支持内置与在线更新）。
    VnSearch,
    /// PotatoDBMapper 映射数据库（VNM1 紧凑二进制格式，随应用内置并支持在线更新）。
    VnMapper,
}

impl ManagedDatabase {
    pub const ALL: [Self; 2] = [Self::VnSearch, Self::VnMapper];

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::VnSearch => "VNDB 检索数据库",
            Self::VnMapper => "PotatoDBMapper 映射库",
        }
    }

    pub const fn download_url(self) -> &'static str {
        match self {
            Self::VnSearch => VN_SEARCH_DB_URL,
            Self::VnMapper => VN_MAPPER_DB_URL,
        }
    }

    pub const fn subdir(self) -> &'static str {
        match self {
            Self::VnSearch => "vn_search",
            Self::VnMapper => "vn_mapper",
        }
    }

    /// 托管主条目名（`VnSearch` 为数据集目录，`VnMapper` 为数据库文件）。
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::VnSearch => dataset::DATA_DIR_NAME,
            Self::VnMapper => "vn_mapper.vnmap",
        }
    }

    /// 托管子目录中需整体保留（备份恢复时迁回）的全部主条目。
    pub(crate) const fn primary_entries(self) -> &'static [&'static str] {
        match self {
            Self::VnSearch => &[dataset::DATA_DIR_NAME],
            Self::VnMapper => &["vn_mapper.vnmap"],
        }
    }

    const fn resource_subdirs(self) -> &'static [&'static str] {
        match self {
            Self::VnSearch => &["vn_search"],
            Self::VnMapper => &["vn_mapper"],
        }
    }

    /// 判断 `{subdir}` 下的 `path`（主条目路径）是否为完整可用的托管数据库。
    fn is_available_at(self, path: &Path) -> bool {
        match self {
            Self::VnSearch => path.join(dataset::MANIFEST_FILE).is_file(),
            Self::VnMapper => is_non_empty_file(path),
        }
    }

    /// 判断 `app_data_dir/{subdir}/{file_name}` 是否属于可重建的托管数据库主条目或其伴生/临时文件
    /// （如 `vndb`、`.vndb.*.part`、`vn_mapper.vnmap`、`.vn_mapper.vnmap.*.download` 等）。
    pub(crate) fn matches_artifact(self, subdir: &OsStr, file_name: &OsStr) -> bool {
        let (Some(subdir), Some(name)) = (subdir.to_str(), file_name.to_str()) else {
            return false;
        };
        if !subdir.eq_ignore_ascii_case(self.subdir()) {
            return false;
        }
        let lower = name.to_ascii_lowercase();
        match self {
            Self::VnSearch => {
                lower == dataset::DATA_DIR_NAME
                    || lower
                        .strip_prefix('.')
                        .and_then(|rest| rest.strip_prefix(dataset::DATA_DIR_NAME))
                        .is_some_and(|rest| rest.starts_with('.'))
            }
            Self::VnMapper => matches_base(&lower, self.file_name()),
        }
    }
}

fn matches_base(lower: &str, base: &str) -> bool {
    lower == base
        || lower
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('-') || rest.starts_with('.'))
        || lower
            .strip_prefix('.')
            .and_then(|rest| rest.strip_prefix(base))
            .is_some_and(|rest| rest.starts_with('.'))
}

/// 本地数据库的来源状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseSource {
    /// 尚未下载或内置文件缺失。
    Missing,
    /// 随应用内置（或开发环境工作区 `resources/`）的只读副本。
    Bundled,
    /// 已下载/更新到用户数据目录的副本。
    Downloaded,
}

/// 本地数据库的当前状态快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseStatus {
    pub database: ManagedDatabase,
    pub source: DatabaseSource,
    pub path: Option<PathBuf>,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
}

impl DatabaseStatus {
    pub fn is_available(&self) -> bool {
        self.source != DatabaseSource::Missing
    }
}

/// 下载/更新阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStage {
    Connecting,
    Downloading,
    Decompressing,
    Verifying,
    Replacing,
}

/// 下载/更新进度快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    pub stage: DownloadStage,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// 返回下载/更新后的数据库在用户数据目录中的目标路径。
pub fn managed_path(db: ManagedDatabase, app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(db.subdir()).join(db.file_name())
}

fn is_non_empty_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// 解析数据库当前生效路径：优先用户数据目录已下载版本，其次内置资源目录。
pub fn resolve_database_path(
    db: ManagedDatabase,
    app_data_dir: Option<&Path>,
    resource_dir: Option<&Path>,
) -> Option<(PathBuf, DatabaseSource)> {
    let configured = configured_paths();

    let effective_res_dir = resource_dir.or(configured.resource_dir.as_deref());
    let effective_data_dir = app_data_dir.or(configured.app_data_dir.as_deref());
    if let Some(data_dir) = effective_data_dir {
        let candidate = managed_path(db, data_dir);
        if db.is_available_at(&candidate) {
            return Some((candidate, DatabaseSource::Downloaded));
        }
    }

    resource_dir_candidates(effective_res_dir, db.resource_subdirs())
        .into_iter()
        .map(|dir| dir.join(db.file_name()))
        .find(|path| db.is_available_at(path))
        .map(|path| (path, DatabaseSource::Bundled))
}

fn dir_size(path: &Path) -> u64 {
    walkdir::WalkDir::new(path)
        .into_iter()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(fs::Metadata::is_file)
        .map(|m| m.len())
        .sum()
}

/// 查询托管数据库的当前状态（来源、路径、大小与修改时间）。
pub fn status(
    db: ManagedDatabase,
    app_data_dir: Option<&Path>,
    resource_dir: Option<&Path>,
) -> DatabaseStatus {
    let Some((path, source)) = resolve_database_path(db, app_data_dir, resource_dir) else {
        return DatabaseStatus {
            database: db,
            source: DatabaseSource::Missing,
            path: None,
            size_bytes: None,
            modified_at: None,
        };
    };

    let (size_bytes, stamp_path) = match db {
        ManagedDatabase::VnSearch => (Some(dir_size(&path)), path.join(dataset::MANIFEST_FILE)),
        ManagedDatabase::VnMapper => (fs::metadata(&path).ok().map(|m| m.len()), path.clone()),
    };
    let modified_at = fs::metadata(&stamp_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);

    DatabaseStatus {
        database: db,
        source,
        path: Some(path),
        size_bytes,
        modified_at,
    }
}

/// 临时文件/目录自动清理守卫：发生错误或任务中止时自动删除未提交的临时产物。
struct TempFilesGuard {
    paths: Vec<PathBuf>,
}

impl TempFilesGuard {
    fn new() -> Self {
        Self { paths: Vec::new() }
    }

    fn track(&mut self, path: PathBuf) -> PathBuf {
        self.paths.push(path.clone());
        path
    }
}

impl Drop for TempFilesGuard {
    fn drop(&mut self) {
        for path in &self.paths {
            if path.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// 从远端下载、校验并原子替换本地托管数据库，随后触发全局连接热重载。
pub async fn download_or_update(
    db: ManagedDatabase,
    app_data_dir: PathBuf,
    proxy: Option<String>,
    on_progress: impl FnMut(DownloadProgress) + Send + 'static,
) -> CoreResult<DatabaseStatus> {
    download_or_update_from_url(db, db.download_url(), app_data_dir, proxy, on_progress).await
}

async fn download_or_update_from_url(
    db: ManagedDatabase,
    data_url: &str,
    app_data_dir: PathBuf,
    proxy: Option<String>,
    mut on_progress: impl FnMut(DownloadProgress) + Send + 'static,
) -> CoreResult<DatabaseStatus> {
    let _update_guard = update_lock(db).lock().await;
    let target_path = managed_path(db, &app_data_dir);
    let target_dir = target_path
        .parent()
        .ok_or("无法确定数据库保存目录")?
        .to_path_buf();
    tokio::fs::create_dir_all(&target_dir)
        .await
        .map_err(|e| CoreError::from(format!("创建数据库目录失败：{e}")))?;

    let mut guard = TempFilesGuard::new();
    let run_id = generate_id("dl");
    let raw_download_path =
        guard.track(target_dir.join(format!(".{}.{run_id}.download", db.file_name())));
    let client = net::client(proxy.as_deref())?;
    let downloaded_bytes =
        download_to_file(db, &client, data_url, &raw_download_path, &mut on_progress).await?;
    let at = |stage| DownloadProgress {
        stage,
        downloaded_bytes,
        total_bytes: Some(downloaded_bytes),
    };

    match db {
        ManagedDatabase::VnSearch => {
            on_progress(at(DownloadStage::Decompressing));
            let staged_dir =
                guard.track(target_dir.join(format!(".{}.{run_id}.part", db.file_name())));
            let (src, dst) = (raw_download_path.clone(), staged_dir.clone());
            run_blocking(move || extract_dataset_zip(&src, &dst)).await??;
            let _ = tokio::fs::remove_file(&raw_download_path).await;

            on_progress(at(DownloadStage::Verifying));
            let dir = staged_dir.clone();
            run_blocking(move || {
                let manifest = dataset::read_manifest(&dir)?;
                dataset::verify_files(&dir, &manifest)?;
                VnDatabase::open(&dir)?.verify_schema()
            })
            .await??;

            on_progress(at(DownloadStage::Replacing));
            invalidate_cached_handle(db).await;
            let (src, dst) = (staged_dir, target_path);
            run_blocking(move || replace_dir_safely(&src, &dst)).await??;
        }
        ManagedDatabase::VnMapper => {
            on_progress(at(DownloadStage::Verifying));
            verify_mapper_database(&raw_download_path).await?;

            on_progress(at(DownloadStage::Replacing));
            invalidate_cached_handle(db).await;
            let (src, dst) = (raw_download_path, target_path);
            run_blocking(move || replace_file_safely(&src, &dst)).await??;
        }
    }

    Ok(status(db, Some(&app_data_dir), None))
}

/// 流式下载 `url` 到 `dest`，按节流间隔回报进度，并校验长度与非空。
async fn download_to_file(
    db: ManagedDatabase,
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    on_progress: &mut (impl FnMut(DownloadProgress) + Send),
) -> CoreResult<u64> {
    on_progress(DownloadProgress {
        stage: DownloadStage::Connecting,
        downloaded_bytes: 0,
        total_bytes: None,
    });

    let resp = tokio::time::timeout(REQUEST_HEADER_TIMEOUT, client.get(url).send())
        .await
        .map_err(|_| CoreError::from("连接下载服务器超时，请检查网络或代理设置"))?
        .map_err(|e| CoreError::from(net::friendly_error(&e)))?;

    let status_code = resp.status();
    if !status_code.is_success() {
        return Err(describe_http_error(db, status_code.as_u16()));
    }

    let total_bytes = resp.content_length();
    let mut downloaded_bytes: u64 = 0;
    on_progress(DownloadProgress {
        stage: DownloadStage::Downloading,
        downloaded_bytes,
        total_bytes,
    });

    let mut out_file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| CoreError::from(format!("创建临时下载文件失败：{e}")))?;
    let mut stream = resp.bytes_stream();
    let mut last_emit = Instant::now();

    while let Some(chunk) = tokio::time::timeout(CHUNK_READ_TIMEOUT, stream.next())
        .await
        .map_err(|_| CoreError::from("下载数据超时，请检查网络或代理设置后重试"))?
    {
        let chunk = chunk.map_err(|e| CoreError::from(net::friendly_error(&e)))?;
        out_file
            .write_all(&chunk)
            .await
            .map_err(|e| CoreError::from(format!("写入下载文件失败：{e}")))?;
        downloaded_bytes += chunk.len() as u64;
        if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
            on_progress(DownloadProgress {
                stage: DownloadStage::Downloading,
                downloaded_bytes,
                total_bytes,
            });
            last_emit = Instant::now();
        }
    }
    out_file
        .flush()
        .await
        .map_err(|e| CoreError::from(format!("刷新下载文件失败：{e}")))?;

    if downloaded_bytes == 0 {
        return Err("下载的文件为空，请稍后重试".into());
    }
    if let Some(expected) = total_bytes
        && downloaded_bytes != expected
    {
        return Err(format!(
            "下载不完整（已接收 {downloaded_bytes} / 预期 {expected} 字节），请稍后重试"
        )
        .into());
    }

    on_progress(DownloadProgress {
        stage: DownloadStage::Downloading,
        downloaded_bytes,
        total_bytes,
    });
    Ok(downloaded_bytes)
}

/// 检索数据包内允许出现的条目：`manifest.json` 与 `vndb.vnidx`（扁平结构、无子目录）。
fn is_allowed_dataset_entry(name: &str) -> bool {
    name == dataset::MANIFEST_FILE || name == dataset::INDEX_FILE
}

/// 将检索数据 ZIP 包解到 `dst` 目录，拒绝路径穿越、子目录、未知或重复条目以及超限大小。
fn extract_dataset_zip(src: &Path, dst: &Path) -> CoreResult<()> {
    let file = File::open(src).map_err(|e| CoreError::from(format!("打开数据包失败：{e}")))?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file))
        .map_err(|e| CoreError::from(format!("无效的检索数据包：{e}")))?;
    fs::create_dir_all(dst).map_err(|e| CoreError::from(format!("创建解包目录失败：{e}")))?;

    let mut total: u64 = 0;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| CoreError::from(format!("读取数据包条目失败：{e}")))?;
        let name = entry.name().unwrap_or_default().to_string();
        if entry.is_dir() || !is_safe_filename(&name) || !is_allowed_dataset_entry(&name) {
            return Err(format!("检索数据包包含非法条目：{name}").into());
        }
        let path = dst.join(&name);
        if path.exists() {
            return Err(format!("检索数据包包含重复条目：{name}").into());
        }
        let mut out = BufWriter::new(
            File::create(&path).map_err(|e| CoreError::from(format!("写入 {name} 失败：{e}")))?,
        );
        let remaining = MAX_DATASET_BYTES.saturating_sub(total);
        let written = io::copy(&mut entry.take(remaining + 1), &mut out)
            .map_err(|e| CoreError::from(format!("解包 {name} 失败：{e}")))?;
        io::Write::flush(&mut out)
            .map_err(|e| CoreError::from(format!("写入 {name} 失败：{e}")))?;
        total += written;
        if total > MAX_DATASET_BYTES {
            return Err("检索数据包解包后超出大小上限".into());
        }
    }
    if !dst.join(dataset::MANIFEST_FILE).is_file() {
        return Err("检索数据包缺少 manifest.json".into());
    }
    Ok(())
}

fn describe_http_error(db: ManagedDatabase, status_code: u16) -> CoreError {
    match status_code {
        404 => CoreError::from(format!(
            "{}暂不可用（HTTP 404），请确认发布源已公开或稍后重试",
            db.display_name()
        )),
        401 | 403 => CoreError::from(format!(
            "无权访问{}下载地址（HTTP {status_code}）",
            db.display_name()
        )),
        _ => CoreError::from(format!(
            "下载{}失败，服务器返回异常状态码（HTTP {status_code}）",
            db.display_name()
        )),
    }
}

async fn verify_mapper_database(staged_path: &Path) -> CoreResult<()> {
    let path = staged_path.to_path_buf();
    run_blocking(move || vn_mapper::verify_file(&path)).await?
}

async fn invalidate_cached_handle(db: ManagedDatabase) {
    match db {
        ManagedDatabase::VnSearch => vn_search::reset_shared_vn_db().await,
        ManagedDatabase::VnMapper => vn_mapper::reset_cache().await,
    }
}

fn backup_path(target: &Path) -> PathBuf {
    target.with_file_name(format!(
        ".{}.bak",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("database")
    ))
}

/// 安全替换目标文件：先备份旧文件再重命名新文件，失败时尽量回滚；在 Windows 上针对短暂文件锁做轻量重试。
fn replace_file_safely(staged: &Path, target: &Path) -> CoreResult<()> {
    let backup = backup_path(target);
    let _ = fs::remove_file(&backup);

    let had_existing = target.exists();
    if had_existing {
        rename_with_retry(target, &backup).map_err(|e| {
            CoreError::from(format!("替换旧数据库文件失败（文件可能正被占用）：{e}"))
        })?;
    }

    if let Err(err) = rename_with_retry(staged, target) {
        if had_existing {
            let _ = rename_with_retry(&backup, target);
        }
        return Err(CoreError::from(format!("写入新数据库文件失败：{err}")));
    }

    if had_existing {
        let _ = fs::remove_file(&backup);
    }
    Ok(())
}

/// 安全替换目标目录（与 [`replace_file_safely`] 相同的备份-重命名-回滚流程）。
fn replace_dir_safely(staged: &Path, target: &Path) -> CoreResult<()> {
    let backup = backup_path(target);
    let _ = fs::remove_dir_all(&backup);

    let had_existing = target.exists();
    if had_existing {
        rename_with_retry(target, &backup).map_err(|e| {
            CoreError::from(format!(
                "替换旧检索数据失败（文件可能正被占用，请稍后重试）：{e}"
            ))
        })?;
    }

    if let Err(err) = rename_with_retry(staged, target) {
        if had_existing {
            let _ = rename_with_retry(&backup, target);
        }
        return Err(CoreError::from(format!("写入新检索数据失败：{err}")));
    }

    if had_existing {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

pub(crate) fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    const MAX_ATTEMPTS: usize = 6;
    for attempt in 0..MAX_ATTEMPTS {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let retryable = matches!(
                    err.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
                ) || matches!(err.raw_os_error(), Some(5 | 32));
                if !retryable || attempt + 1 == MAX_ATTEMPTS {
                    return Err(err);
                }
                std::thread::sleep(Duration::from_millis(50 * (attempt + 1) as u64));
            }
        }
    }
    unreachable!("MAX_ATTEMPTS > 0 guarantees loop returns")
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    #[test]
    fn replaces_existing_file_safely_and_cleans_backup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("vn_mapper.vnmap");
        let staged = dir.path().join(".vn_mapper.vnmap.part");

        fs::write(&target, b"old-content").unwrap();
        fs::write(&staged, b"new-content").unwrap();

        replace_file_safely(&staged, &target).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"new-content");
        assert!(!staged.exists());
        assert!(!dir.path().join(".vn_mapper.vnmap.bak").exists());
    }

    #[test]
    fn replaces_existing_dir_safely_and_cleans_backup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("vndb");
        let staged = dir.path().join(".vndb.dl-1.part");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&staged).unwrap();
        fs::write(target.join("old.vnidx"), b"old").unwrap();
        fs::write(staged.join("new.vnidx"), b"new").unwrap();

        replace_dir_safely(&staged, &target).unwrap();

        assert!(target.join("new.vnidx").is_file());
        assert!(!target.join("old.vnidx").exists());
        assert!(!staged.exists());
        assert!(!dir.path().join(".vndb.bak").exists());
    }

    #[test]
    fn resolves_downloaded_database_over_bundled() {
        let dir = tempfile::tempdir().unwrap();
        let target = managed_path(ManagedDatabase::VnMapper, dir.path());
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"downloaded-db").unwrap();

        let resolved =
            resolve_database_path(ManagedDatabase::VnMapper, Some(dir.path()), None).unwrap();
        assert_eq!(resolved.0, target);
        assert_eq!(resolved.1, DatabaseSource::Downloaded);

        let st = status(ManagedDatabase::VnMapper, Some(dir.path()), None);
        assert_eq!(st.source, DatabaseSource::Downloaded);
        assert_eq!(st.size_bytes, Some(13));
        assert!(st.modified_at.is_some());
    }

    #[test]
    fn vn_search_requires_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let target = managed_path(ManagedDatabase::VnSearch, dir.path());
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join(dataset::INDEX_FILE), b"12345").unwrap();
        assert!(!ManagedDatabase::VnSearch.is_available_at(&target));

        fs::write(target.join(dataset::MANIFEST_FILE), b"{}").unwrap();
        assert!(ManagedDatabase::VnSearch.is_available_at(&target));
        let st = status(ManagedDatabase::VnSearch, Some(dir.path()), None);
        assert_eq!(st.source, DatabaseSource::Downloaded);
        assert_eq!(st.path.as_deref(), Some(target.as_path()));
        assert_eq!(st.size_bytes, Some(2 + 5));
    }

    #[test]
    fn vn_search_artifacts_cover_dataset_files() {
        let sub = OsStr::new("vn_search");
        let db = ManagedDatabase::VnSearch;
        for name in ["vndb", ".vndb.dl-1.part", ".vndb.bak"] {
            assert!(db.matches_artifact(sub, OsStr::new(name)), "{name}");
        }
        for name in ["sessions.json", "vndb-notes.txt"] {
            assert!(!db.matches_artifact(sub, OsStr::new(name)), "{name}");
        }
        assert!(!db.matches_artifact(OsStr::new("vn_mapper"), OsStr::new("vndb")));
    }

    #[test]
    fn vn_mapper_artifacts_cover_vnmap_files() {
        let sub = OsStr::new("vn_mapper");
        let db = ManagedDatabase::VnMapper;
        for name in [
            "vn_mapper.vnmap",
            ".vn_mapper.vnmap.dl-1.download",
            ".vn_mapper.vnmap.bak",
        ] {
            assert!(db.matches_artifact(sub, OsStr::new(name)), "{name}");
        }
        for name in ["vn_mapper.old", "README.md", "notes.txt"] {
            assert!(!db.matches_artifact(sub, OsStr::new(name)), "{name}");
        }
        assert!(!db.matches_artifact(OsStr::new("vn_search"), OsStr::new("vn_mapper.vnmap")));
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, data) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn dataset_zip_extraction_rejects_unexpected_entries() {
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().join("ok.zip");
        write_zip(
            &ok,
            &[
                (dataset::MANIFEST_FILE, b"{}"),
                (dataset::INDEX_FILE, b"VNX1"),
            ],
        );
        let out = dir.path().join("out");
        extract_dataset_zip(&ok, &out).unwrap();
        assert_eq!(fs::read(out.join(dataset::INDEX_FILE)).unwrap(), b"VNX1");

        for (i, bad) in [
            "../evil.vnidx",
            "sub/vndb.vnidx",
            "evil.dll",
            "vn_summary.parquet",
        ]
        .into_iter()
        .enumerate()
        {
            let zip_path = dir.path().join(format!("bad{i}.zip"));
            write_zip(&zip_path, &[(dataset::MANIFEST_FILE, b"{}"), (bad, b"x")]);
            let dst = dir.path().join(format!("bad{i}"));
            assert!(extract_dataset_zip(&zip_path, &dst).is_err(), "{bad}");
            assert!(!dir.path().join("evil.vnidx").exists());
        }

        let missing = dir.path().join("missing.zip");
        write_zip(&missing, &[(dataset::INDEX_FILE, b"VNX1")]);
        assert!(extract_dataset_zip(&missing, &dir.path().join("missing")).is_err());
    }

    /// 起一个只返回固定资源的本地 HTTP 服务（每个连接处理一次 GET），返回基地址。
    fn serve_files(files: Vec<(&'static str, Vec<u8>)>) -> String {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = io::BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    continue;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("").to_string();
                let mut stream = stream;
                match files.iter().find(|(p, _)| *p == path) {
                    Some((_, body)) => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(body);
                    }
                    None => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn downloads_dataset_and_replaces_existing_files() {
        let Some(data_dir) = vn_search::db::resolve_data_dir(None) else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("vndb.zip");
        {
            let mut zip = zip::ZipWriter::new(File::create(&zip_path).unwrap());
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for name in [dataset::MANIFEST_FILE, dataset::INDEX_FILE] {
                zip.start_file(name, opts).unwrap();
                zip.write_all(&fs::read(data_dir.join(name)).unwrap())
                    .unwrap();
            }
            zip.finish().unwrap();
        }
        let base = serve_files(vec![("/vndb.zip", fs::read(&zip_path).unwrap())]);

        let app_data = tmp.path().join("app");
        let search_dir = app_data.join("vn_search");
        fs::create_dir_all(search_dir.join("vndb")).unwrap();
        fs::write(search_dir.join("vndb/stale.vnidx"), b"old").unwrap();
        fs::write(search_dir.join("sessions.json"), b"keep").unwrap();

        let stages = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&stages);
        let url = format!("{base}/vndb.zip");
        let status = download_or_update_from_url(
            ManagedDatabase::VnSearch,
            &url,
            app_data.clone(),
            None,
            move |p| seen.lock().unwrap().push(p.stage),
        )
        .await
        .unwrap();

        assert_eq!(status.source, DatabaseSource::Downloaded);
        assert_eq!(
            status.path.as_deref(),
            Some(search_dir.join("vndb").as_path())
        );
        assert!(search_dir.join("vndb").join(dataset::INDEX_FILE).is_file());
        assert!(!search_dir.join("vndb/stale.vnidx").exists());
        assert_eq!(fs::read(search_dir.join("sessions.json")).unwrap(), b"keep");
        let leftovers: Vec<_> = fs::read_dir(&search_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        let stages = stages.lock().unwrap();
        for stage in [
            DownloadStage::Downloading,
            DownloadStage::Decompressing,
            DownloadStage::Verifying,
            DownloadStage::Replacing,
        ] {
            assert!(stages.contains(&stage), "missing stage {stage:?}");
        }
    }

    #[tokio::test]
    async fn downloads_vn_mapper_and_rejects_corrupt_vnm1() {
        let valid_v1 = vn_mapper::build_test_vnmap(&[(10, 1001)], &[(500, 10)], &[(10, &["测试"])]);
        let valid_v2 =
            vn_mapper::build_test_vnmap(&[(20, 2002)], &[(600, 20)], &[(20, &["新映射"])]);
        let base = serve_files(vec![
            ("/valid.vnmap", valid_v2.clone()),
            ("/corrupt.vnmap", b"not-a-valid-vnmap".to_vec()),
        ]);

        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path().join("app");
        let target = managed_path(ManagedDatabase::VnMapper, &app_data);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, &valid_v1).unwrap();

        // Corrupt download must fail verification and keep the existing valid file intact.
        let bad_url = format!("{base}/corrupt.vnmap");
        assert!(
            download_or_update_from_url(
                ManagedDatabase::VnMapper,
                &bad_url,
                app_data.clone(),
                None,
                |_| {},
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), valid_v1);

        // Valid VNM1 download must verify, replace, and leave no temp files behind.
        let stages = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&stages);
        let ok_url = format!("{base}/valid.vnmap");
        let st = download_or_update_from_url(
            ManagedDatabase::VnMapper,
            &ok_url,
            app_data.clone(),
            None,
            move |p| seen.lock().unwrap().push(p.stage),
        )
        .await
        .unwrap();

        assert_eq!(st.source, DatabaseSource::Downloaded);
        assert_eq!(st.path.as_deref(), Some(target.as_path()));
        assert_eq!(st.size_bytes, Some(valid_v2.len() as u64));
        assert_eq!(fs::read(&target).unwrap(), valid_v2);
        let leftovers: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        let stages = stages.lock().unwrap();
        for stage in [
            DownloadStage::Downloading,
            DownloadStage::Verifying,
            DownloadStage::Replacing,
        ] {
            assert!(stages.contains(&stage), "missing stage {stage:?}");
        }
    }
}
