use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::data_files;
use crate::error::{CoreError, CoreResult};
use crate::models::{
    AppSettings, ArchivePassword, Game, GameTag, Patch, PlaySession, SaveSlot, SyncTarget, Tag,
};
use crate::util::generate_id;

pub const SETTINGS_FILENAME: &str = "settings.json";
pub const LIBRARY_FILENAME: &str = "library.json";
pub const STORE_SCHEMA_VERSION: u32 = 1;

/// 持久化在 `library.json` 中的全部游戏库与关联数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryData {
    pub version: u32,
    pub games: Vec<Game>,
    /// `game_id -> names`（已按大小写不敏感去重）。
    pub game_names: BTreeMap<String, Vec<String>>,
    pub play_sessions: Vec<PlaySession>,
    pub tags: Vec<Tag>,
    pub game_tags: Vec<GameTag>,
    pub patches: Vec<Patch>,
    pub save_slots: Vec<SaveSlot>,
    pub sync_targets: Vec<SyncTarget>,
    pub archive_passwords: Vec<ArchivePassword>,
}

impl Default for LibraryData {
    fn default() -> Self {
        Self {
            version: STORE_SCHEMA_VERSION,
            games: Vec::new(),
            game_names: BTreeMap::new(),
            play_sessions: Vec::new(),
            tags: Vec::new(),
            game_tags: Vec::new(),
            patches: Vec::new(),
            save_slots: Vec::new(),
            sync_targets: Vec::new(),
            archive_passwords: Vec::new(),
        }
    }
}

/// 内存中的完整存储状态。
#[derive(Debug, Clone, Default)]
pub struct StoreData {
    pub settings: AppSettings,
    pub library: LibraryData,
}

/// 用于整包备份导出的一致性快照（在单次读锁下同时捕获设置、游戏库与游戏安装目录列表）。
pub(crate) struct BackupSnapshot {
    pub library_json: Vec<u8>,
    pub settings_json: Vec<u8>,
    pub games: Vec<(String, String)>,
}

struct StoreInner {
    app_data_dir: Option<PathBuf>,
    data: RwLock<StoreData>,
    library_write_lock: Mutex<()>,
    settings_write_lock: Mutex<()>,
}

/// 纯 Rust 持久化存储句柄：内存 `Arc<RwLock<StoreData>>` + 崩溃安全原子 JSON 落盘。
///
/// 可廉价克隆并在多线程 / 异步任务间共享。
#[derive(Clone)]
pub struct Store {
    inner: Arc<StoreInner>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("app_data_dir", &self.inner.app_data_dir)
            .finish()
    }
}

impl Store {
    /// 打开或初始化位于 `app_data_dir` 下的 JSON 持久化存储（`settings.json` + `library.json`）。
    pub fn open(app_data_dir: &Path) -> CoreResult<Self> {
        fs::create_dir_all(app_data_dir)
            .map_err(|e| format!("创建应用数据目录失败（{}）：{e}", app_data_dir.display()))?;

        let settings_path = app_data_dir.join(SETTINGS_FILENAME);
        let library_path = app_data_dir.join(LIBRARY_FILENAME);

        let (settings, settings_created) = load_json_with_recovery::<AppSettings>(&settings_path)?;
        let (library, library_created) = load_json_with_recovery::<LibraryData>(&library_path)?;

        if settings_created {
            let bytes = serialize_pretty(&settings, SETTINGS_FILENAME)?;
            atomic_write_file(&settings_path, &bytes)?;
        }
        if library_created {
            let bytes = serialize_pretty(&library, LIBRARY_FILENAME)?;
            atomic_write_file(&library_path, &bytes)?;
        }

        cleanup_stale_temps(app_data_dir, SETTINGS_FILENAME);
        cleanup_stale_temps(app_data_dir, LIBRARY_FILENAME);

        Ok(Self {
            inner: Arc::new(StoreInner {
                app_data_dir: Some(app_data_dir.to_path_buf()),
                data: RwLock::new(StoreData { settings, library }),
                library_write_lock: Mutex::new(()),
                settings_write_lock: Mutex::new(()),
            }),
        })
    }

    /// 创建纯内存存储（不写磁盘，供单元测试使用）。
    pub fn memory() -> Self {
        Self {
            inner: Arc::new(StoreInner {
                app_data_dir: None,
                data: RwLock::new(StoreData::default()),
                library_write_lock: Mutex::new(()),
                settings_write_lock: Mutex::new(()),
            }),
        }
    }

    pub fn app_data_dir(&self) -> Option<&Path> {
        self.inner.app_data_dir.as_deref()
    }

    pub fn read_library<R>(&self, f: impl FnOnce(&LibraryData) -> R) -> R {
        let guard = self
            .inner
            .data
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&guard.library)
    }

    pub fn read_settings<R>(&self, f: impl FnOnce(&AppSettings) -> R) -> R {
        let guard = self
            .inner
            .data
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&guard.settings)
    }

    /// 原子修改游戏库数据并在 `changed == true` 时先持久化到磁盘再提交至内存。
    ///
    /// - 写锁串行化全部库写入，杜绝并发写入乱序覆盖；
    /// - 闭包返回错误或磁盘写入失败时，内存状态保持原样不产生部分修改；
    /// - 磁盘 I/O 期间不持有读/写数据锁，读请求不会被刷盘阻塞。
    pub fn mutate_library<R>(
        &self,
        f: impl FnOnce(&mut LibraryData) -> CoreResult<(R, bool)>,
    ) -> CoreResult<R> {
        let _write_guard = self
            .inner
            .library_write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut draft = self.read_library(Clone::clone);
        let (result, changed) = f(&mut draft)?;

        if changed {
            if let Some(dir) = &self.inner.app_data_dir {
                let bytes = serialize_pretty(&draft, LIBRARY_FILENAME)?;
                atomic_write_file(&dir.join(LIBRARY_FILENAME), &bytes)?;
            }
            let mut guard = self
                .inner
                .data
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.library = draft;
        }

        Ok(result)
    }

    /// 原子修改全局设置并在 `changed == true` 时先持久化到磁盘再提交至内存。
    pub fn mutate_settings<R>(
        &self,
        f: impl FnOnce(&mut AppSettings) -> CoreResult<(R, bool)>,
    ) -> CoreResult<R> {
        let _write_guard = self
            .inner
            .settings_write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut draft = self.read_settings(Clone::clone);
        let (result, changed) = f(&mut draft)?;

        if changed {
            if let Some(dir) = &self.inner.app_data_dir {
                let bytes = serialize_pretty(&draft, SETTINGS_FILENAME)?;
                atomic_write_file(&dir.join(SETTINGS_FILENAME), &bytes)?;
            }
            let mut guard = self
                .inner
                .data
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.settings = draft;
        }

        Ok(result)
    }

    /// 在单次读锁下捕获备份导出所需的一致性 JSON 快照与游戏安装目录列表。
    pub(crate) fn snapshot_for_backup(&self) -> CoreResult<BackupSnapshot> {
        let guard = self
            .inner
            .data
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let library_json = serialize_pretty(&guard.library, LIBRARY_FILENAME)?;
        let settings_json = serialize_pretty(&guard.settings, SETTINGS_FILENAME)?;
        let mut games: Vec<(String, String)> = guard
            .library
            .games
            .iter()
            .map(|g| (g.id.clone(), g.install_dir.clone()))
            .collect();
        games.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(BackupSnapshot {
            library_json,
            settings_json,
            games,
        })
    }
}

/// 初始化位于 `app_data_dir` 的纯 Rust 持久化存储。
pub fn init_store(app_data_dir: &Path) -> CoreResult<Store> {
    Store::open(app_data_dir)
}

/// 创建纯内存存储（供单元测试使用）。
pub fn memory_store() -> Store {
    Store::memory()
}

pub(crate) fn validate_library_json(bytes: &[u8]) -> CoreResult<LibraryData> {
    serde_json::from_slice(bytes).map_err(|e| format!("解析 {LIBRARY_FILENAME} 失败：{e}").into())
}

pub(crate) fn validate_settings_json(bytes: &[u8]) -> CoreResult<AppSettings> {
    serde_json::from_slice(bytes).map_err(|e| format!("解析 {SETTINGS_FILENAME} 失败：{e}").into())
}

fn serialize_pretty<T: Serialize>(value: &T, label: &str) -> CoreResult<Vec<u8>> {
    serde_json::to_vec_pretty(value).map_err(|e| format!("序列化 {label} 失败：{e}").into())
}

fn backup_file_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("store.json");
    path.with_file_name(format!("{file_name}.bak"))
}

fn temp_file_path(path: &Path, tag: &str) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("store.json");
    path.with_file_name(format!(".{file_name}.{}.tmp", generate_id(tag)))
}

fn write_and_sync(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    let mut file = File::create(path)
        .map_err(|e| format!("创建临时存储文件失败（{}）：{e}", path.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("写入临时存储文件失败（{}）：{e}", path.display()))?;
    file.sync_all()
        .map_err(|e| format!("刷盘临时存储文件失败（{}）：{e}", path.display()))?;
    Ok(())
}

/// 将 `bytes` 经由同目录 `.tmp` -> `sync_all` -> 原子 rename 写入 `path`（不修改 `.bak`）。
fn write_temp_and_replace(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建存储目录失败（{}）：{e}", parent.display()))?;
    }
    let tmp_path = temp_file_path(path, "tmp");
    if let Err(err) = write_and_sync(&tmp_path, bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = data_files::rename_with_retry(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("替换存储文件失败（{}）：{err}", path.display()).into());
    }
    Ok(())
}

/// 崩溃安全写入：先写 `.tmp` 并 `sync_all`，再将旧主文件安全备份到 `.bak`，最后原子替换主文件。
fn atomic_write_file(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建存储目录失败（{}）：{e}", parent.display()))?;
    }

    let tmp_path = temp_file_path(path, "tmp");
    if let Err(err) = write_and_sync(&tmp_path, bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if path.is_file() {
        let bak_path = backup_file_path(path);
        let bak_tmp = temp_file_path(&bak_path, "bak");
        let bak_res = fs::read(path)
            .map_err(|e| CoreError::from(format!("读取原存储文件失败（{}）：{e}", path.display())))
            .and_then(|old_bytes| write_and_sync(&bak_tmp, &old_bytes))
            .and_then(|()| {
                data_files::rename_with_retry(&bak_tmp, &bak_path).map_err(|e| {
                    CoreError::from(format!("更新备份文件失败（{}）：{e}", bak_path.display()))
                })
            });
        if let Err(err) = bak_res {
            let _ = fs::remove_file(&bak_tmp);
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    if let Err(err) = data_files::rename_with_retry(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("替换存储文件失败（{}）：{err}", path.display()).into());
    }

    Ok(())
}

fn read_json_file<T: DeserializeOwned>(path: &Path) -> Result<(T, Vec<u8>), String> {
    let bytes = fs::read(path).map_err(|e| format!("读取文件失败：{e}"))?;
    let parsed: T = serde_json::from_slice(&bytes).map_err(|e| format!("JSON 解析失败：{e}"))?;
    Ok((parsed, bytes))
}

/// 加载 JSON 文件并在主文件缺失或损坏时自动从 `.bak` 恢复。
/// 返回 `(data, created_default)`：`created_default == true` 表示主文件与 `.bak` 均不存在（首次初始化）。
fn load_json_with_recovery<T: DeserializeOwned + Default>(path: &Path) -> CoreResult<(T, bool)> {
    let bak_path = backup_file_path(path);

    if path.exists() {
        match read_json_file::<T>(path) {
            Ok((val, _)) => return Ok((val, false)),
            Err(primary_err) => {
                if bak_path.exists() {
                    match read_json_file::<T>(&bak_path) {
                        Ok((val, bak_bytes)) => {
                            eprintln!(
                                "[store] 检测到 {} 损坏（{primary_err}），已从 {} 自动恢复",
                                path.display(),
                                bak_path.display()
                            );
                            let _ = write_temp_and_replace(path, &bak_bytes);
                            return Ok((val, false));
                        }
                        Err(bak_err) => {
                            return Err(format!(
                                "加载 {} 失败（{primary_err}），且备份文件 {} 也已损坏（{bak_err}）",
                                path.display(),
                                bak_path.display()
                            )
                            .into());
                        }
                    }
                }
                return Err(format!("加载 {} 失败：{primary_err}", path.display()).into());
            }
        }
    }

    if bak_path.exists() {
        match read_json_file::<T>(&bak_path) {
            Ok((val, bak_bytes)) => {
                eprintln!(
                    "[store] 未找到 {}，已从 {} 自动恢复",
                    path.display(),
                    bak_path.display()
                );
                let _ = write_temp_and_replace(path, &bak_bytes);
                return Ok((val, false));
            }
            Err(bak_err) => {
                return Err(format!(
                    "未找到 {}，且备份文件 {} 损坏（{bak_err}）",
                    path.display(),
                    bak_path.display()
                )
                .into());
            }
        }
    }

    Ok((T::default(), true))
}

fn cleanup_stale_temps(dir: &Path, filename: &str) {
    let prefix = format!(".{filename}.");
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(s) = name.to_str()
            && s.starts_with(&prefix)
            && s.ends_with(".tmp")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// 单元测试使用的同步执行器。
#[cfg(test)]
pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio test runtime")
        .block_on(future)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::GameStatus;
    use crate::repo::{AppSettingsRepo, GameRepo, sample_game};

    #[test]
    fn store_persists_reloads_and_recovers_from_bak() {
        let dir = tempfile::tempdir().unwrap();
        let store = init_store(dir.path()).unwrap();

        assert!(dir.path().join(SETTINGS_FILENAME).is_file());
        assert!(dir.path().join(LIBRARY_FILENAME).is_file());

        let created = GameRepo::create(&store, &sample_game("g1", "Test VN")).unwrap();
        assert_eq!(created.status, GameStatus::Unplayed);
        assert!(!created.favorite);

        // 第二次写入会生成 library.json.bak（保存写入前状态）
        assert!(GameRepo::set_status(&store, "g1", GameStatus::Playing).unwrap());
        assert!(dir.path().join(format!("{LIBRARY_FILENAME}.bak")).is_file());

        let mut settings = AppSettingsRepo::get_all(&store).unwrap();
        settings.appearance.theme_preference = "dark".into();
        AppSettingsRepo::save_all(&store, &settings).unwrap();

        // 重新打开后应完整恢复最新数据
        let reopened = init_store(dir.path()).unwrap();
        let fetched = GameRepo::find_by_id(&reopened, "g1").unwrap().unwrap();
        assert_eq!(fetched.status, GameStatus::Playing);
        assert_eq!(
            AppSettingsRepo::get_all(&reopened)
                .unwrap()
                .appearance
                .theme_preference,
            "dark"
        );

        // 破坏主 library.json，确认自动从 .bak 恢复（恢复到 set_status 之前的有效快照）
        fs::write(dir.path().join(LIBRARY_FILENAME), b"{corrupted-json").unwrap();
        let recovered = init_store(dir.path()).unwrap();
        let recovered_game = GameRepo::find_by_id(&recovered, "g1").unwrap().unwrap();
        assert_eq!(recovered_game.title, "Test VN");
        // 主文件已被自动修复为有效 JSON
        let reloaded = init_store(dir.path()).unwrap();
        assert!(GameRepo::find_by_id(&reloaded, "g1").unwrap().is_some());
    }

    #[test]
    fn store_fails_when_primary_corrupt_and_no_bak() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(LIBRARY_FILENAME), b"{broken").unwrap();
        assert!(init_store(dir.path()).is_err());
    }

    #[test]
    fn mutate_rollback_on_closure_error_leaves_memory_untouched() {
        let store = memory_store();
        GameRepo::create(&store, &sample_game("g1", "Original")).unwrap();
        let res: CoreResult<()> = store.mutate_library(|lib| {
            lib.games[0].title = "Mutated".into();
            Err("boom".into())
        });
        assert!(res.is_err());
        assert_eq!(
            GameRepo::find_by_id(&store, "g1").unwrap().unwrap().title,
            "Original"
        );
    }
}
