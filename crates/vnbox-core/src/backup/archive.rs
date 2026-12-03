//! 应用资源目录（`library.json`、`settings.json`、背景与默认图、会话记录、图片缓存等，
//! 自动排除可在线重新下载的大体积托管数据库）及已添加游戏下 `_vnbox` 目录的整包 zip 备份与替换恢复。

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufWriter, Seek, Write};
use std::path::{Component, Path, PathBuf};

use tempfile::TempDir;
use walkdir::{DirEntry, WalkDir};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::data_files::{self, ManagedDatabase};
use crate::db::{self, BackupSnapshot, LIBRARY_FILENAME, SETTINGS_FILENAME, Store};
use crate::error::{CoreError, CoreResult, run_blocking};
use crate::save_backup::{
    VNBOX_DIR_NAME, copy_dir_contents, is_dir_link, path_key, remove_dir_link,
    restore_slot_via_link,
};
use crate::services::save_finder::expand_windows_env_vars;
use crate::util::{generate_id, is_safe_filename};

/// 备份包内存放各游戏 `_vnbox` 目录的子目录：`game_vnbox/{game_id}/...`。
const GAME_VNBOX_DIR: &str = "game_vnbox";
const LIVE_STORE_FILES: [&str; 4] = [
    LIBRARY_FILENAME,
    "library.json.bak",
    SETTINGS_FILENAME,
    "settings.json.bak",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackupExportStats {
    /// 本次一并打包的已添加游戏 `_vnbox` 目录数。
    pub game_vnbox_count: usize,
    /// 生成的备份压缩包字节数。
    pub archive_size_bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackupRestoreStats {
    /// 已覆盖恢复到本地游戏目录的 `_vnbox` 目录数。
    pub restored_vnbox_count: usize,
    /// 因本地 `install_dir` 不存在而跳过恢复 `_vnbox` 的游戏数。
    pub skipped_missing_games: usize,
}

/// 恢复结果。`store` 为 `Some` 时表示已重新加载（恢复后或回滚后）的存储句柄，调用方应替换现有句柄。
pub struct RestoreOutcome {
    pub store: Option<Store>,
    pub result: CoreResult<BackupRestoreStats>,
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn temp_dir_in(parent: &Path, prefix: &str) -> CoreResult<TempDir> {
    fs::create_dir_all(parent).map_err(|e| format!("创建目录失败（{}）：{e}", parent.display()))?;
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(parent)
        .map_err(|e| format!("创建临时目录失败：{e}").into())
}

fn is_store_temp_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.starts_with(".library.json.") || lower.starts_with(".settings.json."))
        && lower.ends_with(".tmp")
}

fn is_skipped_root_entry(name: &OsStr) -> bool {
    name.to_str().is_some_and(|s| {
        s.eq_ignore_ascii_case(GAME_VNBOX_DIR)
            || LIVE_STORE_FILES.iter().any(|f| s.eq_ignore_ascii_case(f))
            || is_store_temp_file(s)
    })
}

fn is_managed_db_subdir(name: &OsStr) -> bool {
    name.to_str().is_some_and(|s| {
        ManagedDatabase::ALL
            .iter()
            .any(|db| s.eq_ignore_ascii_case(db.subdir()))
    })
}

fn is_managed_db_artifact(subdir: &OsStr, file_name: &OsStr) -> bool {
    ManagedDatabase::ALL
        .iter()
        .any(|db| db.matches_artifact(subdir, file_name))
}

fn dir_has_non_managed_entries(dir: &Path, subdir: &OsStr) -> bool {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| !is_managed_db_artifact(subdir, &entry.file_name()))
}

/// 打包 `app_data_dir` 时的跳过规则：
/// - 跳过顶层实时 JSON 存储文件、`.bak`/`.tmp` 临时文件与保留目录 `game_vnbox`（由一致性内存快照单独写入）；
/// - 跳过可在线重新下载的托管数据库及其伴生/临时文件（如 `vn_search/vndb/`、`vn_mapper/vn_mapper.vnmap*`），
///   但保留同一子目录下可能存在的用户数据文件（如 `vn_search/sessions.json`）；若托管子目录内仅有托管库文件，则不写入空目录条目。
fn is_skipped_app_data_entry(root: &Path, entry: &DirEntry) -> bool {
    match entry.depth() {
        1 => {
            let name = entry.file_name();
            is_skipped_root_entry(name)
                || (entry.file_type().is_dir()
                    && is_managed_db_subdir(name)
                    && !dir_has_non_managed_entries(entry.path(), name))
        }
        2 => {
            let Ok(rel) = entry.path().strip_prefix(root) else {
                return false;
            };
            let mut comps = rel.components();
            match (comps.next(), comps.next(), comps.next()) {
                (Some(Component::Normal(subdir)), Some(Component::Normal(file_name)), None) => {
                    is_managed_db_artifact(subdir, file_name)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// 流式写入 zip 的打包器；`excluded` 用于排除位于资源目录内部的备份包自身。
struct Packer<W: Write + Seek> {
    zip: ZipWriter<W>,
    excluded: Vec<PathBuf>,
}

impl<W: Write + Seek> Packer<W> {
    fn options() -> SimpleFileOptions {
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .large_file(true)
    }

    fn add_bytes(&mut self, name: &str, bytes: &[u8]) -> CoreResult<()> {
        self.zip
            .start_file(name, Self::options())
            .map_err(|e| format!("写入备份包失败：{e}"))?;
        self.zip
            .write_all(bytes)
            .map_err(|e| format!("写入备份包失败（{name}）：{e}"))?;
        Ok(())
    }

    fn add_file(&mut self, name: &str, path: &Path) -> CoreResult<()> {
        self.zip
            .start_file(name, Self::options())
            .map_err(|e| format!("写入备份包失败：{e}"))?;
        let mut file =
            File::open(path).map_err(|e| format!("读取文件失败（{}）：{e}", path.display()))?;
        io::copy(&mut file, &mut self.zip)
            .map_err(|e| format!("写入备份包失败（{}）：{e}", path.display()))?;
        Ok(())
    }

    /// 递归打包 `root` 下的文件与目录（目录链接既非文件也非目录，会被跳过），条目名前缀为 `prefix`。
    fn add_tree(
        &mut self,
        root: &Path,
        prefix: &str,
        skip_entry: impl Fn(&DirEntry) -> bool,
    ) -> CoreResult<()> {
        if !root.is_dir() {
            return Ok(());
        }
        let walker = WalkDir::new(root)
            .min_depth(1)
            .into_iter()
            .filter_entry(|e| !skip_entry(e));
        for entry in walker {
            let entry = entry.map_err(|e| format!("遍历目录失败：{e}"))?;
            let rel = entry
                .path()
                .strip_prefix(root)
                .map_err(|e| format!("解析备份相对路径失败（{}）：{e}", entry.path().display()))?;
            let name = format!("{prefix}{}", rel.to_string_lossy().replace('\\', "/"));
            let file_type = entry.file_type();
            if file_type.is_dir() {
                self.zip
                    .add_directory(name, Self::options())
                    .map_err(|e| format!("写入备份包失败：{e}"))?;
            } else if file_type.is_file() && !self.excluded.contains(&path_key(entry.path())) {
                self.add_file(&name, entry.path())?;
            }
        }
        Ok(())
    }
}

fn write_archive(
    app_data_dir: &Path,
    snapshot: &BackupSnapshot,
    dest: &Path,
) -> CoreResult<BackupExportStats> {
    let parent = parent_dir(dest);
    fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败：{e}"))?;
    let tmp = tempfile::Builder::new()
        .prefix(".vnbox-backup-")
        .suffix(".zip.tmp")
        .tempfile_in(parent)
        .map_err(|e| format!("创建临时备份文件失败：{e}"))?;

    let game_vnbox_count = {
        let mut packer = Packer {
            zip: ZipWriter::new(BufWriter::new(tmp.as_file())),
            excluded: vec![path_key(tmp.path()), path_key(dest)],
        };
        packer.add_tree(app_data_dir, "", |e| {
            is_skipped_app_data_entry(app_data_dir, e)
        })?;
        packer.add_bytes(LIBRARY_FILENAME, &snapshot.library_json)?;
        packer.add_bytes(SETTINGS_FILENAME, &snapshot.settings_json)?;

        let mut unique_dirs = HashSet::new();
        for (game_id, install_dir) in &snapshot.games {
            let install_dir = install_dir.trim();
            if install_dir.is_empty() || !is_safe_filename(game_id) {
                continue;
            }
            let vnbox_dir = Path::new(install_dir).join(VNBOX_DIR_NAME);
            if !vnbox_dir.is_dir() || is_dir_link(&vnbox_dir) {
                continue;
            }
            packer.add_tree(&vnbox_dir, &format!("{GAME_VNBOX_DIR}/{game_id}/"), |_| {
                false
            })?;
            unique_dirs.insert(path_key(&vnbox_dir));
        }

        packer
            .zip
            .finish()
            .map_err(|e| format!("写入备份包失败：{e}"))?
            .flush()
            .map_err(|e| format!("写入备份包失败：{e}"))?;
        unique_dirs.len()
    };
    let file = tmp
        .persist(dest)
        .map_err(|e| format!("写入目标备份文件失败：{}", e.error))?;
    Ok(BackupExportStats {
        game_vnbox_count,
        archive_size_bytes: file.metadata().map_or(0, |m| m.len()),
    })
}

/// 将整个 `app_data_dir`（含一致性 `library.json` + `settings.json` 快照与全部资源子目录）
/// 以及所有已添加游戏下存在的 `_vnbox` 目录打包为 `.zip`。
pub async fn export_archive(
    store: &Store,
    app_data_dir: &Path,
    dest: &Path,
) -> CoreResult<BackupExportStats> {
    let snapshot = store.snapshot_for_backup()?;
    let (app_data_dir, dest) = (app_data_dir.to_path_buf(), dest.to_path_buf());
    run_blocking(move || write_archive(&app_data_dir, &snapshot, &dest)).await?
}

/// 将 `src` 下的条目逐个 rename 到 `dst`（调用方需保证两者位于同一卷）。
fn move_entries(src: &Path, dst: &Path, skip: impl Fn(&OsStr) -> bool) -> CoreResult<()> {
    fs::create_dir_all(dst).map_err(|e| format!("创建目录失败（{}）：{e}", dst.display()))?;
    for entry in fs::read_dir(src).map_err(|e| format!("读取目录失败（{}）：{e}", src.display()))?
    {
        let entry = entry.map_err(|e| format!("遍历目录项失败：{e}"))?;
        let name = entry.file_name();
        if skip(&name) {
            continue;
        }
        fs::rename(entry.path(), dst.join(&name))
            .map_err(|e| format!("移动失败（{}）：{e}", entry.path().display()))?;
    }
    Ok(())
}

fn clear_dir(dir: &Path) -> CoreResult<()> {
    for entry in fs::read_dir(dir).map_err(|e| format!("读取目录失败（{}）：{e}", dir.display()))?
    {
        let path = entry.map_err(|e| format!("遍历目录项失败：{e}"))?.path();
        if is_dir_link(&path) {
            remove_dir_link(&path)?;
        } else if path.is_dir() {
            fs::remove_dir_all(&path)
                .map_err(|e| format!("删除目录失败（{}）：{e}", path.display()))?;
        } else {
            fs::remove_file(&path)
                .map_err(|e| format!("删除文件失败（{}）：{e}", path.display()))?;
        }
    }
    Ok(())
}

/// 在 `app_data_dir` 同级目录解压备份包（保证后续 rename 同卷），并校验其中的 `library.json` 与 `settings.json`。
async fn extract_validated(app_data_dir: &Path, archive: &Path) -> CoreResult<TempDir> {
    let stage = temp_dir_in(parent_dir(app_data_dir), ".vnbox-restore-")?;
    let (dir, archive) = (stage.path().to_path_buf(), archive.to_path_buf());
    run_blocking(move || -> CoreResult<()> {
        let file = File::open(&archive).map_err(|e| format!("打开备份包失败：{e}"))?;
        ZipArchive::new(file)
            .and_then(|mut zip| zip.extract(&dir))
            .map_err(|e| format!("解压备份包失败：{e}"))?;

        let library_path = dir.join(LIBRARY_FILENAME);
        let library_bytes = fs::read(&library_path).map_err(|_| {
            format!("无效的备份文件：压缩包内未找到有效的 {LIBRARY_FILENAME} 数据文件。")
        })?;
        db::validate_library_json(&library_bytes)
            .map_err(|_| format!("无效的备份文件：压缩包内的 {LIBRARY_FILENAME} 格式损坏。"))?;

        let settings_path = dir.join(SETTINGS_FILENAME);
        if settings_path.is_file() {
            let settings_bytes = fs::read(&settings_path)
                .map_err(|e| format!("读取备份包内的 {SETTINGS_FILENAME} 失败：{e}"))?;
            db::validate_settings_json(&settings_bytes).map_err(|_| {
                format!("无效的备份文件：压缩包内的 {SETTINGS_FILENAME} 格式损坏。")
            })?;
        }

        // 清理手工打包可能带入的 .bak / .tmp 伴生文件，确保加载新快照本身。
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if let Some(s) = name.to_str()
                    && (s.eq_ignore_ascii_case("library.json.bak")
                        || s.eq_ignore_ascii_case("settings.json.bak")
                        || is_store_temp_file(s))
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        Ok(())
    })
    .await??;
    Ok(stage)
}

/// 新存储就绪后，将恢复前本地已下载的托管主条目（`vn_search/vndb/`、`vn_mapper/vn_mapper.vnmap`）
/// 从回滚目录同卷迁回，避免恢复一次备份后重复下载本地检索数据库；同时清理托管目录下可能由备份带入的临时/伴生文件。
fn preserve_local_managed_dbs(app_data_dir: &Path, rollback: &Path) {
    for db in ManagedDatabase::ALL {
        let subdir = OsStr::new(db.subdir());
        let dst_dir = app_data_dir.join(db.subdir());
        let is_primary = |name: &OsStr| {
            name.to_str().is_some_and(|s| {
                db.primary_entries()
                    .iter()
                    .any(|p| s.eq_ignore_ascii_case(p))
            })
        };

        // 清理可能由备份包带入的托管库临时/伴生文件（如 .part / .download / .bak）
        if let Ok(entries) = fs::read_dir(&dst_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if db.matches_artifact(subdir, &name) && !is_primary(&name) {
                    remove_path(&entry.path());
                }
            }
        }

        let mut preserved_any = false;
        for name in db.primary_entries() {
            let rb_entry = rollback.join(db.subdir()).join(name);
            if !rb_entry.exists() {
                continue;
            }
            if let Err(err) = fs::create_dir_all(&dst_dir) {
                eprintln!(
                    "[backup] 创建托管数据库目录失败（{}）：{err}",
                    dst_dir.display()
                );
                break;
            }
            let dst_entry = dst_dir.join(name);
            remove_path(&dst_entry);
            match data_files::rename_with_retry(&rb_entry, &dst_entry) {
                Ok(()) => preserved_any = true,
                Err(err) => eprintln!(
                    "[backup] 保留本地托管数据库失败（{}）：{err}",
                    dst_entry.display()
                ),
            }
        }
        if !preserved_any && dst_dir.is_dir() {
            // 若清理伴生文件后目录已为空，顺手移除空目录
            let _ = fs::remove_dir(&dst_dir);
        }
    }
}

fn remove_path(path: &Path) {
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else if path.exists() {
        let _ = fs::remove_file(path);
    }
}

/// 将现有资源挪入回滚目录后移入解压内容并加载新存储；任一环节失败都会还原旧资源。
/// 恢复成功后自动将原本地已下载的托管主数据库从回滚目录同卷迁回。
async fn swap_app_data(app_data_dir: &Path, stage: &Path) -> CoreResult<Store> {
    let rollback = temp_dir_in(parent_dir(app_data_dir), ".vnbox-rollback-")?;

    let (app, rb) = (app_data_dir.to_path_buf(), rollback.path().to_path_buf());
    let backed_up = run_blocking(move || move_entries(&app, &rb, |_| false))
        .await
        .and_then(|res| res);
    if let Err(err) = backed_up {
        // 搬出原目录中途失败时，原目录中可能仍残留未搬走的原始文件，绝不能调用 clear_dir，
        // 仅将已搬入 rollback 的条目迁回原目录。
        let (app, rb) = (app_data_dir.to_path_buf(), rollback.path().to_path_buf());
        let reverted = run_blocking(move || move_entries(&rb, &app, |_| false))
            .await
            .and_then(|res| res);
        return match reverted {
            Ok(()) => {
                let _ = run_blocking(move || drop(rollback)).await;
                Err(format!("暂存原应用资源失败，已自动回滚：{}", err.as_str()).into())
            }
            Err(revert_err) => Err(format!(
                "暂存原应用资源失败：{}；自动回滚也失败（{}），部分原资源保留在 {}",
                err.as_str(),
                revert_err.as_str(),
                rollback.keep().display()
            )
            .into()),
        };
    }

    let (app, staged) = (app_data_dir.to_path_buf(), stage.to_path_buf());
    let moved_in = run_blocking(move || move_entries(&staged, &app, |name| name == GAME_VNBOX_DIR))
        .await
        .and_then(|res| res);

    let opened = match moved_in {
        Ok(()) => {
            let app = app_data_dir.to_path_buf();
            run_blocking(move || db::init_store(&app))
                .await
                .and_then(|res| res)
                .map_err(|e| CoreError::from(format!("加载恢复后的数据失败：{}", e.as_str())))
        }
        Err(err) => Err(err),
    };

    match opened {
        Ok(store) => {
            let app = app_data_dir.to_path_buf();
            let _ = run_blocking(move || {
                preserve_local_managed_dbs(&app, rollback.path());
                drop(rollback);
            })
            .await;
            Ok(store)
        }
        Err(err) => {
            // 原目录全部条目均已安全迁入 rollback，此时 app_data_dir 仅含本次新移入的条目。
            let (app, rb) = (app_data_dir.to_path_buf(), rollback.path().to_path_buf());
            let reverted = run_blocking(move || {
                clear_dir(&app).and_then(|()| move_entries(&rb, &app, |_| false))
            })
            .await
            .and_then(|res| res);
            match reverted {
                Ok(()) => {
                    let _ = run_blocking(move || drop(rollback)).await;
                    Err(format!("替换应用资源失败，已自动回滚：{}", err.as_str()).into())
                }
                Err(revert_err) => Err(format!(
                    "替换应用资源失败：{}；自动回滚也失败（{}），原资源保留在 {}",
                    err.as_str(),
                    revert_err.as_str(),
                    rollback.keep().display()
                )
                .into()),
            }
        }
    }
}

struct RestorableGame {
    id: String,
    install_dir: String,
    save_dir: Option<String>,
    active_slot_path: Option<String>,
}

/// 覆盖恢复单个游戏安装目录下的 `_vnbox`，失败时回滚原目录。
fn replace_game_vnbox(staged_vnbox: &Path, install_path: &Path) -> CoreResult<()> {
    let target = install_path.join(VNBOX_DIR_NAME);
    let backup = install_path.join(format!(".vnbox-restore-rb-{}", generate_id("vrb")));

    if is_dir_link(&target) {
        remove_dir_link(&target)?;
    } else if target.exists() {
        fs::rename(&target, &backup)
            .map_err(|e| format!("暂存原 _vnbox 目录失败（{}）：{e}", target.display()))?;
    }

    let copied = fs::rename(staged_vnbox, &target)
        .or_else(|_| copy_dir_contents(staged_vnbox, &target).map_err(|e| e.into_message()));
    if let Err(err) = copied {
        let _ = fs::remove_dir_all(&target);
        let _ = fs::rename(&backup, &target);
        return Err(format!("恢复游戏目录 _vnbox 失败（{}）：{err}", target.display()).into());
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

/// 若原存档目录是指向已失效快照的悬空目录链接，优先修复指向恢复后的激活槽位，否则移除悬空链接。
fn heal_save_dir_link(save_dir: Option<&str>, active_slot_path: Option<&str>) {
    let Some(save_dir) = save_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let orig_save = expand_windows_env_vars(save_dir);
    if !is_dir_link(&orig_save) || orig_save.is_dir() {
        return;
    }
    if let Some(slot) = active_slot_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new)
        && slot.is_dir()
        && restore_slot_via_link(slot, &orig_save).is_ok()
    {
        return;
    }
    let _ = remove_dir_link(&orig_save);
}

fn restore_game_dirs(
    staged_root: &Path,
    games: &[RestorableGame],
) -> CoreResult<BackupRestoreStats> {
    let mut stats = BackupRestoreStats::default();
    let mut restored_dirs = HashSet::new();

    for game in games {
        if !is_safe_filename(&game.id) {
            continue;
        }
        let staged = staged_root.join(&game.id);
        if !staged.is_dir() {
            continue;
        }
        let install_path = Path::new(game.install_dir.trim());
        if game.install_dir.trim().is_empty() || !install_path.is_dir() {
            stats.skipped_missing_games += 1;
            continue;
        }
        if restored_dirs.insert(path_key(install_path)) {
            replace_game_vnbox(&staged, install_path)?;
            stats.restored_vnbox_count += 1;
        }
        heal_save_dir_link(game.save_dir.as_deref(), game.active_slot_path.as_deref());
    }
    Ok(stats)
}

async fn restore_games(store: &Store, stage: &Path) -> CoreResult<BackupRestoreStats> {
    let staged_root = stage.join(GAME_VNBOX_DIR);
    if !staged_root.is_dir() {
        return Ok(BackupRestoreStats::default());
    }
    let games: Vec<RestorableGame> = store.read_library(|lib| {
        let mut list: Vec<RestorableGame> = lib
            .games
            .iter()
            .map(|g| {
                let active_slot_path = lib
                    .save_slots
                    .iter()
                    .find(|s| s.game_id == g.id && s.is_active)
                    .map(|s| s.archive_path.clone());
                RestorableGame {
                    id: g.id.clone(),
                    install_dir: g.install_dir.clone(),
                    save_dir: g.save_dir.clone(),
                    active_slot_path,
                }
            })
            .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    });
    run_blocking(move || restore_game_dirs(&staged_root, &games)).await?
}

/// 解压备份包并直接替换整个 `app_data_dir`，随后对本地存在 `install_dir` 的已添加游戏覆盖恢复其 `_vnbox` 目录。
/// 备份包校验失败时不会触碰任何本地数据。
pub async fn restore_archive(_store: Store, app_data_dir: &Path, archive: &Path) -> RestoreOutcome {
    let stage = match extract_validated(app_data_dir, archive).await {
        Ok(stage) => stage,
        Err(err) => {
            return RestoreOutcome {
                store: None,
                result: Err(err),
            };
        }
    };

    // 串行化托管数据库更新并在 Windows 上释放托管库缓存句柄，再替换 app_data_dir 内容。
    let _managed_db_locks = data_files::lock_all_updates().await;
    crate::vn_search::reset_shared_vn_db().await;
    crate::scraper::vn_mapper::reset_cache().await;

    let outcome = match swap_app_data(app_data_dir, stage.path()).await {
        Ok(new_store) => RestoreOutcome {
            result: restore_games(&new_store, stage.path()).await,
            store: Some(new_store),
        },
        Err(err) => RestoreOutcome {
            store: db::init_store(app_data_dir).ok(),
            result: Err(err),
        },
    };
    let _ = run_blocking(move || drop(stage)).await;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::block_on;
    use crate::models::GameStatus;
    use crate::repo::{AppSettingsRepo, CreateGame, GameRepo};

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn export_and_restore_replaces_app_resources_and_game_vnbox() {
        block_on(async {
            let root = tempfile::tempdir().unwrap();
            let root = root.path();
            let app_data = root.join("VNBox");
            let archive_path = root.join("backup.zip");
            let game1 = root.join("Games").join("Game1");
            let game2_missing = root.join("Games").join("Game2Missing");
            let game3_plain = root.join("Games").join("Game3Plain");
            let slot1_save = game1.join("_vnbox/saves/slot-1/save.dat");

            write(&app_data.join("background/bg.png"), b"original-bg");
            write(&app_data.join("image_cache/cover.jpg"), b"original-cover");
            write(&slot1_save, b"slot1-original");
            write(&game1.join("game.exe"), b"exe1");
            write(&game2_missing.join("_vnbox/saves/s2/2.sav"), b"slot2-data");
            fs::create_dir_all(&game3_plain).unwrap();

            let store = db::init_store(&app_data).unwrap();
            for (id, title, dir) in [
                ("g1", "Backed Up VN 1", &game1),
                ("g2", "Missing VN 2", &game2_missing),
                ("g3", "Plain VN 3", &game3_plain),
            ] {
                GameRepo::create(
                    &store,
                    &CreateGame {
                        id: id.into(),
                        title: title.into(),
                        install_dir: dir.to_string_lossy().into_owned(),
                        exe_rel_path: "game.exe".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
                GameRepo::set_status(&store, id, GameStatus::Playing).unwrap();
            }
            let mut settings = AppSettingsRepo::get_all(&store).unwrap();
            settings.appearance.theme_preference = "dark".into();
            AppSettingsRepo::save_all(&store, &settings).unwrap();

            let export_stats = export_archive(&store, &app_data, &archive_path)
                .await
                .unwrap();
            assert!(archive_path.is_file());
            assert_eq!(export_stats.game_vnbox_count, 2);
            assert!(export_stats.archive_size_bytes > 0);

            // 模拟当前资源、游戏 _vnbox 发生变更，以及 Game 2 安装目录不存在
            write(&app_data.join("background/bg.png"), b"modified-bg");
            write(&app_data.join("extra.txt"), b"should-be-removed");
            write(&slot1_save, b"slot1-mutated");
            write(
                &game1.join("_vnbox/saves/slot-new/extra.sav"),
                b"should-be-removed",
            );
            fs::remove_dir_all(&game2_missing).unwrap();
            GameRepo::delete(&store, "g1").unwrap();
            settings.appearance.theme_preference = "light".into();
            AppSettingsRepo::save_all(&store, &settings).unwrap();

            let outcome = restore_archive(store, &app_data, &archive_path).await;
            let stats = outcome.result.expect("restore should succeed");
            let restored_store = outcome.store.unwrap();

            assert_eq!(stats.restored_vnbox_count, 1);
            assert_eq!(stats.skipped_missing_games, 1);
            assert!(!app_data.join(GAME_VNBOX_DIR).exists());
            assert!(!game2_missing.exists());
            assert!(!game3_plain.join("_vnbox").exists());
            assert_eq!(fs::read(game1.join("game.exe")).unwrap(), b"exe1");
            assert_eq!(fs::read(&slot1_save).unwrap(), b"slot1-original");
            assert!(!game1.join("_vnbox/saves/slot-new").exists());
            assert_eq!(
                fs::read(app_data.join("background/bg.png")).unwrap(),
                b"original-bg"
            );
            assert_eq!(
                fs::read(app_data.join("image_cache/cover.jpg")).unwrap(),
                b"original-cover"
            );
            assert!(!app_data.join("extra.txt").exists());

            let g1 = GameRepo::find_by_id(&restored_store, "g1")
                .unwrap()
                .unwrap();
            assert_eq!(g1.title, "Backed Up VN 1");
            assert_eq!(g1.status, GameStatus::Playing);
            assert_eq!(
                AppSettingsRepo::get_all(&restored_store)
                    .unwrap()
                    .appearance
                    .theme_preference,
                "dark"
            );

            // 不应在资源目录同级残留解压或回滚临时目录
            let leftovers: Vec<_> = fs::read_dir(root)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(".vnbox-"))
                .collect();
            assert!(leftovers.is_empty());
        });
    }

    #[test]
    fn restore_rejects_invalid_archive_without_touching_data() {
        block_on(async {
            let root = tempfile::tempdir().unwrap();
            let app_data = root.path().join("VNBox");
            let bad_archive = root.path().join("bad.zip");
            write(&app_data.join("keep.txt"), b"keep");

            let mut zip = ZipWriter::new(File::create(&bad_archive).unwrap());
            zip.start_file("hello.txt", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"not a backup").unwrap();
            zip.finish().unwrap();

            let store = db::init_store(&app_data).unwrap();
            let outcome = restore_archive(store, &app_data, &bad_archive).await;
            assert!(outcome.store.is_none());
            let err = outcome.result.unwrap_err().into_message();
            assert!(err.contains(LIBRARY_FILENAME), "unexpected error: {err}");
            assert_eq!(fs::read(app_data.join("keep.txt")).unwrap(), b"keep");
        });
    }

    #[test]
    fn export_excludes_managed_dbs_and_restore_preserves_local_managed_dbs() {
        block_on(async {
            let root = tempfile::tempdir().unwrap();
            let app_data = root.path().join("VNBox");
            let archive_path = root.path().join("backup.zip");

            // 用户数据（根目录会话文件 + 托管子目录内的用户会话文件）与大体积托管数据库及临时文件
            write(&app_data.join("vn_search_sessions.json"), b"sessions-v1");
            write(
                &app_data.join("vn_search/sessions.json"),
                b"sub-sessions-v1",
            );
            write(&app_data.join("vn_search/vndb/manifest.json"), b"vndb-v1");
            write(
                &app_data.join("vn_search/.vndb.dl-1.part/t.parquet"),
                b"vndb-part",
            );
            write(&app_data.join("vn_search/.vndb.bak/t.parquet"), b"vndb-bak");
            write(&app_data.join("vn_mapper/vn_mapper.vnmap"), b"mapper-v1");
            write(
                &app_data.join("vn_mapper/.vn_mapper.vnmap.dl-1.download"),
                b"mapper-dl",
            );

            let store = db::init_store(&app_data).unwrap();
            export_archive(&store, &app_data, &archive_path)
                .await
                .unwrap();

            // 校验压缩包内容：排除所有托管数据库及伴生/临时文件，保留用户会话与非托管文件
            let mut zip = ZipArchive::new(File::open(&archive_path).unwrap()).unwrap();
            let mut names = Vec::new();
            for i in 0..zip.len() {
                names.push(zip.by_index(i).unwrap().name().unwrap().into_owned());
            }
            assert!(names.contains(&LIBRARY_FILENAME.to_string()));
            assert!(names.contains(&SETTINGS_FILENAME.to_string()));
            assert!(names.contains(&"vn_search_sessions.json".to_string()));
            assert!(names.contains(&"vn_search/sessions.json".to_string()));
            assert!(
                !names
                    .iter()
                    .any(|n| n.contains("vndb") || n.contains("duckdb"))
            );
            assert!(!names.iter().any(|n| n.contains("vn_mapper")));

            // 模拟本地后续更新了托管库与用户数据，并残留了半残临时文件
            write(&app_data.join("vn_search_sessions.json"), b"sessions-v2");
            write(
                &app_data.join("vn_search/sessions.json"),
                b"sub-sessions-v2",
            );
            write(
                &app_data.join("vn_search/vndb/manifest.json"),
                b"local-vndb-v2",
            );
            write(
                &app_data.join("vn_mapper/vn_mapper.vnmap"),
                b"local-mapper-v2",
            );
            write(
                &app_data.join("vn_search/.vndb.dl-2.part/t.parquet"),
                b"leftover-part",
            );
            write(
                &app_data.join("vn_mapper/.vn_mapper.vnmap.dl-2.download"),
                b"leftover-dl",
            );

            let outcome = restore_archive(store, &app_data, &archive_path).await;
            outcome.result.expect("restore should succeed");
            let _restored_store = outcome.store.unwrap();

            // 用户数据应恢复为备份包中的 v1
            assert_eq!(
                fs::read(app_data.join("vn_search_sessions.json")).unwrap(),
                b"sessions-v1"
            );
            assert_eq!(
                fs::read(app_data.join("vn_search/sessions.json")).unwrap(),
                b"sub-sessions-v1"
            );
            // 本地已下载的托管主数据库应保留 v2（避免重新下载），且清理所有临时/伴生文件
            assert_eq!(
                fs::read(app_data.join("vn_search/vndb/manifest.json")).unwrap(),
                b"local-vndb-v2"
            );
            assert_eq!(
                fs::read(app_data.join("vn_mapper/vn_mapper.vnmap")).unwrap(),
                b"local-mapper-v2"
            );
            assert!(
                !app_data
                    .join("vn_search/.vndb.dl-2.part/t.parquet")
                    .exists()
            );
            assert!(
                !app_data
                    .join("vn_mapper/.vn_mapper.vnmap.dl-2.download")
                    .exists()
            );
        });
    }

    #[test]
    fn restore_archive_with_managed_dbs_prefers_local_and_cleans_temp_artifacts() {
        block_on(async {
            let root = tempfile::tempdir().unwrap();
            let app_data = root.path().join("VNBox");
            let archive_path = root.path().join("with-managed.zip");

            let store = db::init_store(&app_data).unwrap();
            let snap = store.snapshot_for_backup().unwrap();

            {
                let mut zip = ZipWriter::new(File::create(&archive_path).unwrap());
                zip.start_file(LIBRARY_FILENAME, SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(&snap.library_json).unwrap();
                zip.start_file(SETTINGS_FILENAME, SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(&snap.settings_json).unwrap();
                zip.start_file("vn_search/vndb/manifest.json", SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(b"old-vndb-from-archive").unwrap();
                zip.start_file(
                    "vn_search/.vndb.dl-old.part/t.parquet",
                    SimpleFileOptions::default(),
                )
                .unwrap();
                zip.write_all(b"stale-part").unwrap();
                zip.start_file("vn_mapper/vn_mapper.vnmap", SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(b"bundled-mapper-from-archive").unwrap();
                zip.finish().unwrap();
            }

            // 本地仅已下载 vn_search/vndb，未下载 vn_mapper/vn_mapper.vnmap
            write(
                &app_data.join("vn_search/vndb/manifest.json"),
                b"newer-local-vndb",
            );

            let outcome = restore_archive(store, &app_data, &archive_path).await;
            outcome.result.expect("restore should succeed");
            let _restored_store = outcome.store.unwrap();

            assert_eq!(
                fs::read(app_data.join("vn_search/vndb/manifest.json")).unwrap(),
                b"newer-local-vndb"
            );
            assert!(
                !app_data
                    .join("vn_search/.vndb.dl-old.part/t.parquet")
                    .exists()
            );
            assert_eq!(
                fs::read(app_data.join("vn_mapper/vn_mapper.vnmap")).unwrap(),
                b"bundled-mapper-from-archive"
            );
        });
    }

    #[test]
    fn restore_rollback_keeps_local_managed_dbs_intact() {
        block_on(async {
            let root = tempfile::tempdir().unwrap();
            let app_data = root.path().join("VNBox");
            let corrupt_archive = root.path().join("corrupt.zip");

            write(&app_data.join("keep.txt"), b"keep-local");
            write(
                &app_data.join("vn_search/vndb/manifest.json"),
                b"local-vndb",
            );
            write(&app_data.join("vn_mapper/vn_mapper.vnmap"), b"local-mapper");

            let store = db::init_store(&app_data).unwrap();

            // 1. 通过 restore_archive 校验损坏的 library.json 会直接拒绝而不触碰本地数据
            {
                let mut zip = ZipWriter::new(File::create(&corrupt_archive).unwrap());
                zip.start_file(LIBRARY_FILENAME, SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(b"{corrupted-library-json").unwrap();
                zip.finish().unwrap();
            }
            let outcome = restore_archive(store, &app_data, &corrupt_archive).await;
            assert!(outcome.result.is_err());
            assert!(outcome.store.is_none());

            // 2. 直接验证 swap_app_data 遇到损坏快照时完整回滚所有本地数据与托管库
            let bad_stage = temp_dir_in(root.path(), ".test-bad-stage-").unwrap();
            write(&bad_stage.path().join(LIBRARY_FILENAME), b"{corrupted");
            assert!(swap_app_data(&app_data, bad_stage.path()).await.is_err());

            assert_eq!(fs::read(app_data.join("keep.txt")).unwrap(), b"keep-local");
            assert_eq!(
                fs::read(app_data.join("vn_search/vndb/manifest.json")).unwrap(),
                b"local-vndb"
            );
            assert_eq!(
                fs::read(app_data.join("vn_mapper/vn_mapper.vnmap")).unwrap(),
                b"local-mapper"
            );
            assert!(db::init_store(&app_data).is_ok());
        });
    }
}
