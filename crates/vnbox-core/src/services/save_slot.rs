use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde::Deserialize;
use tokio::sync::Mutex;

use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::models::{SaveSlot, SaveSlotSource};
use crate::repo::{CreateSaveSlot, GameRepo, SaveSlotRepo};
use crate::save_backup::{
    backup_save_dir, delete_slot_files, import_save_to_slot, is_slot_linked_at_save_dir,
    restore_slot_via_link, saves_root,
};
use crate::services::save_finder::expand_windows_env_vars;
use crate::util::{clean_text, generate_id};

/// 串行化存档写操作（备份 / 导入 / 还原切换 / 删除），防止并发修改同一存档目录链接引发竞态。
static SAVE_OP_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// 「最大保留份数」中表示不限制的取值。
pub const UNLIMITED_BACKUPS: u32 = 99;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupGameSaveInput {
    pub game_id: String,
    pub save_dir: String,
    pub name: String,
    pub note: Option<String>,
    pub source: SaveSlotSource,
    pub max_backups: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ImportGameSaveInput {
    pub game_id: String,
    pub save_dir: String,
    pub source_path: PathBuf,
    pub name: String,
    pub note: Option<String>,
    pub max_backups: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct RestoreGameSaveInput {
    pub game_id: String,
    pub slot_id: String,
    pub save_dir: String,
    pub backup_before_switch: bool,
    pub max_backups: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct RestoreGameSaveOutcome {
    pub slot_name: String,
    pub safety_backup: bool,
    pub slots: Vec<SaveSlot>,
}

#[derive(Debug, Clone)]
pub struct DeleteGameSaveInput {
    pub game_id: String,
    pub slot_id: String,
    pub save_dir: Option<String>,
}

fn require_save_dir(raw: &str) -> CoreResult<PathBuf> {
    optional_save_dir(Some(raw)).ok_or_else(|| "请先指定游戏存档目录。".into())
}

fn optional_save_dir(raw: Option<&str>) -> Option<PathBuf> {
    raw.filter(|s| !s.trim().is_empty())
        .map(expand_windows_env_vars)
}

/// 游戏的存档快照根目录 `{install_dir}/_vnbox/saves`。
fn game_saves_root(store: &Store, game_id: &str) -> CoreResult<PathBuf> {
    let game = GameRepo::find_by_id(store, game_id)?.ok_or("未找到对应的游戏。")?;
    saves_root(&game.install_dir)
}

pub async fn list_game_save_slots(store: &Store, game_id: String) -> CoreResult<Vec<SaveSlot>> {
    SaveSlotRepo::list_by_game(store, &game_id)
}

/// 将已写入磁盘的快照落库（失败时清理快照目录），随后按保留上限清理最旧自动备份。
async fn record_slot(
    store: &Store,
    orig_dir: &Path,
    create: CreateSaveSlot,
    max_backups: Option<u32>,
) -> CoreResult<SaveSlot> {
    let created = match SaveSlotRepo::create(store, &create) {
        Ok(slot) => slot,
        Err(err) => {
            let dir = PathBuf::from(create.archive_path);
            let _ = run_blocking(move || delete_slot_files(&dir, &create.id, None)).await;
            return Err(err);
        }
    };
    if let Some(max) = max_backups {
        let _ = prune_excess_auto_backups(store, &create.game_id, orig_dir, max).await;
    }
    Ok(created)
}

/// 在已持有 `SAVE_OP_LOCK` 的前提下执行备份落库。
async fn backup_game_save_slot_locked(
    store: &Store,
    input: BackupGameSaveInput,
) -> CoreResult<SaveSlot> {
    let orig_dir = require_save_dir(&input.save_dir)?;
    let root = game_saves_root(store, &input.game_id)?;
    let save_id = generate_id("save");

    let (slot_dir, size_bytes) = {
        let (orig, sid) = (orig_dir.clone(), save_id.clone());
        run_blocking(move || backup_save_dir(&orig, &root, &sid)).await??
    };

    let create = CreateSaveSlot {
        id: save_id,
        game_id: input.game_id,
        name: input.name.trim().to_string(),
        note: clean_text(input.note).unwrap_or_default(),
        source: input.source,
        archive_path: slot_dir.to_string_lossy().into_owned(),
        size_bytes,
        is_active: false,
    };
    record_slot(store, &orig_dir, create, input.max_backups).await
}

/// 将游戏当前存档目录拷贝到 `{install_dir}/_vnbox/saves/{save_id}` 并落库，随后按保留上限清理最旧自动备份。
pub async fn backup_game_save_slot(
    store: &Store,
    input: BackupGameSaveInput,
) -> CoreResult<SaveSlot> {
    let _guard = SAVE_OP_LOCK.lock().await;
    backup_game_save_slot_locked(store, input).await
}

/// 将外部文件 / 压缩包 / 目录导入至 `{install_dir}/_vnbox/saves/{save_id}` 并落库。
pub async fn import_game_save_slot(
    store: &Store,
    resource_dir: Option<PathBuf>,
    input: ImportGameSaveInput,
) -> CoreResult<SaveSlot> {
    let _guard = SAVE_OP_LOCK.lock().await;
    let orig_dir = require_save_dir(&input.save_dir)?;
    let root = game_saves_root(store, &input.game_id)?;
    let save_id = generate_id("save");

    let (slot_dir, size_bytes) = {
        let (source, orig, sid) = (input.source_path, orig_dir.clone(), save_id.clone());
        run_blocking(move || {
            import_save_to_slot(&source, &orig, &root, &sid, resource_dir.as_deref())
        })
        .await??
    };

    let create = CreateSaveSlot {
        id: save_id,
        game_id: input.game_id,
        name: input.name.trim().to_string(),
        note: clean_text(input.note).unwrap_or_default(),
        source: SaveSlotSource::Import,
        archive_path: slot_dir.to_string_lossy().into_owned(),
        size_bytes,
        is_active: false,
    };
    record_slot(store, &orig_dir, create, input.max_backups).await
}

/// 切换 / 还原指定存档位：按需创建切换前保护备份，通过目录链接将原存档目录指向该快照，并更新激活状态。
pub async fn restore_game_save_slot(
    store: &Store,
    input: RestoreGameSaveInput,
) -> CoreResult<RestoreGameSaveOutcome> {
    let _guard = SAVE_OP_LOCK.lock().await;
    let orig_dir = require_save_dir(&input.save_dir)?;

    let slots = SaveSlotRepo::list_by_game(store, &input.game_id)?;
    let target = slots
        .iter()
        .find(|s| s.id == input.slot_id)
        .cloned()
        .ok_or("未找到要切换的存档位。")?;
    let target_dir = PathBuf::from(&target.archive_path);

    let safety_backup = input.backup_before_switch && {
        let (orig, tdir) = (orig_dir.clone(), target_dir.clone());
        run_blocking(move || orig.is_dir() && !is_slot_linked_at_save_dir(&orig, &tdir)).await?
    };
    if safety_backup {
        let note = match slots.iter().find(|s| s.is_active) {
            Some(prev) => format!("切换至「{}」前自动备份原「{}」", target.name, prev.name),
            None => format!("切换至「{}」前自动保护备份", target.name),
        };
        backup_game_save_slot_locked(
            store,
            BackupGameSaveInput {
                game_id: input.game_id.clone(),
                save_dir: input.save_dir,
                name: "切换前保护备份".into(),
                note: Some(note),
                source: SaveSlotSource::Auto,
                max_backups: None,
            },
        )
        .await?;
    }

    {
        let orig = orig_dir.clone();
        run_blocking(move || restore_slot_via_link(&target_dir, &orig)).await??;
    }

    SaveSlotRepo::set_active(store, &input.game_id, &input.slot_id)?;

    if let Some(max) = input.max_backups {
        let _ = prune_excess_auto_backups(store, &input.game_id, &orig_dir, max).await;
    }

    Ok(RestoreGameSaveOutcome {
        slot_name: target.name,
        safety_backup,
        slots: SaveSlotRepo::list_by_game(store, &input.game_id)?,
    })
}

/// 删除存档位记录及其磁盘快照目录。
pub async fn delete_game_save_slot(store: &Store, input: DeleteGameSaveInput) -> CoreResult<bool> {
    let _guard = SAVE_OP_LOCK.lock().await;
    let Some(slot) = SaveSlotRepo::find_by_id(store, &input.slot_id)? else {
        return Ok(false);
    };
    if slot.game_id != input.game_id {
        return Err("存档位不属于当前游戏。".into());
    }

    let orig_dir = match optional_save_dir(input.save_dir.as_deref()) {
        Some(dir) => Some(dir),
        None => GameRepo::find_by_id(store, &input.game_id)?
            .and_then(|g| optional_save_dir(g.save_dir.as_deref())),
    };
    let (dir, id) = (PathBuf::from(slot.archive_path), slot.id);
    run_blocking(move || delete_slot_files(&dir, &id, orig_dir.as_deref())).await??;

    SaveSlotRepo::delete(store, &input.slot_id)
}

pub async fn update_game_save_slot(
    store: &Store,
    id: String,
    name: Option<String>,
    note: Option<String>,
) -> CoreResult<Option<SaveSlot>> {
    let name = clean_text(name);
    SaveSlotRepo::update_info(store, &id, name.as_deref(), note.as_deref())
}

/// 在游戏启动前（`on-launch`）或退出后（`on-exit`）按该游戏的存档配置自动执行备份。
pub async fn auto_backup_game_saves(
    store: &Store,
    game_id: String,
    expected_timing: &str,
) -> CoreResult<Option<SaveSlot>> {
    let Some(game) = GameRepo::find_by_id(store, &game_id)? else {
        return Ok(None);
    };
    let Some(save_dir) = clean_text(game.save_dir) else {
        return Ok(None);
    };

    let cfg = game.save_config_json.unwrap_or_default();
    let timing = clean_text(cfg.auto_backup_timing).unwrap_or_else(|| "on-exit".into());
    if timing != expected_timing {
        return Ok(None);
    }

    let orig_dir = expand_windows_env_vars(&save_dir);
    if !run_blocking(move || orig_dir.is_dir()).await? {
        return Ok(None);
    }

    let (name, note) = match expected_timing {
        "on-launch" => ("启动前自动备份", "启动游戏前系统自动创建的存档快照"),
        "on-exit" => ("退出后自动备份", "关闭游戏后系统自动创建的存档快照"),
        _ => ("自动备份存档", "系统自动创建的存档快照"),
    };

    let slot = backup_game_save_slot(
        store,
        BackupGameSaveInput {
            game_id,
            save_dir,
            name: name.into(),
            note: Some(note.into()),
            source: SaveSlotSource::Auto,
            max_backups: Some(cfg.max_backups.unwrap_or(10)),
        },
    )
    .await?;
    Ok(Some(slot))
}

/// 清理超出上限的最旧自动备份（跳过当前生效存档；仍被原目录链接的快照会在删除前先实体化）。
async fn prune_excess_auto_backups(
    store: &Store,
    game_id: &str,
    orig_save_dir: &Path,
    max_backups: u32,
) -> CoreResult<()> {
    if max_backups == 0 || max_backups >= UNLIMITED_BACKUPS {
        return Ok(());
    }
    let mut slots = SaveSlotRepo::list_by_game(store, game_id)?;
    while slots.len() > max_backups as usize {
        let Some(ix) = slots
            .iter()
            .rposition(|s| !s.is_active && s.source == SaveSlotSource::Auto)
        else {
            break;
        };
        let removed = slots.remove(ix);
        let (dir, id, orig) = (
            PathBuf::from(removed.archive_path),
            removed.id.clone(),
            orig_save_dir.to_path_buf(),
        );
        let removed_files = run_blocking(move || delete_slot_files(&dir, &id, Some(&orig)))
            .await
            .and_then(|res| res);
        if removed_files.is_ok() {
            let _ = SaveSlotRepo::delete(store, &removed.id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::db::{block_on, memory_store};
    use crate::models::SaveConfig;
    use crate::repo::{CreateGame, GameRepo, sample_game};
    use crate::save_backup::is_dir_link;

    #[test]
    fn backup_restore_prune_and_delete_service_flow() {
        block_on(async {
            let store = memory_store();
            let root = std::env::temp_dir().join(format!("vnbox-save-svc-{}", generate_id("test")));
            let install = root.join("Game");
            let save_dir = install.join("savedata");
            fs::create_dir_all(&save_dir).unwrap();
            fs::write(save_dir.join("data.sav"), b"v1").unwrap();

            GameRepo::create(
                &store,
                &CreateGame {
                    install_dir: install.to_string_lossy().into_owned(),
                    ..sample_game("g1", "Test VN")
                },
            )
            .unwrap();
            GameRepo::update_save_config(
                &store,
                "g1",
                Some(&save_dir.to_string_lossy()),
                &SaveConfig {
                    auto_backup_timing: Some("on-exit".into()),
                    max_backups: Some(2),
                    backup_before_switch: true,
                },
            )
            .unwrap();

            let s1 = backup_game_save_slot(
                &store,
                BackupGameSaveInput {
                    game_id: "g1".into(),
                    save_dir: save_dir.to_string_lossy().into_owned(),
                    name: "初始备份".into(),
                    note: None,
                    source: SaveSlotSource::Manual,
                    max_backups: Some(2),
                },
            )
            .await
            .unwrap();
            assert_eq!(s1.size_bytes, 2);
            assert_eq!(
                Path::new(&s1.archive_path),
                install.join("_vnbox").join("saves").join(&s1.id)
            );
            assert!(Path::new(&s1.archive_path).is_dir());

            // 模拟退出后自动备份
            fs::write(save_dir.join("data.sav"), b"v2-exit").unwrap();
            let auto_slot = auto_backup_game_saves(&store, "g1".into(), "on-exit")
                .await
                .unwrap()
                .expect("should create auto backup");
            assert_eq!(auto_slot.source, SaveSlotSource::Auto);
            assert_eq!(auto_slot.size_bytes, 7);

            // 切换回 s1（开启切换前保护备份，且 max_backups=2，最旧的 auto_slot 应被自动清理）
            fs::write(save_dir.join("data.sav"), b"v3-live").unwrap();
            let outcome = restore_game_save_slot(
                &store,
                RestoreGameSaveInput {
                    game_id: "g1".into(),
                    slot_id: s1.id.clone(),
                    save_dir: save_dir.to_string_lossy().into_owned(),
                    backup_before_switch: true,
                    max_backups: Some(2),
                },
            )
            .await
            .unwrap();
            assert!(outcome.safety_backup);
            assert_eq!(outcome.slots.len(), 2);
            assert!(!Path::new(&auto_slot.archive_path).exists());
            assert_eq!(fs::read(save_dir.join("data.sav")).unwrap(), b"v1");
            assert!(is_dir_link(&save_dir));

            // 删除激活的 s1：原存档目录实体化保留 v1，存储与磁盘均清理
            assert!(
                delete_game_save_slot(
                    &store,
                    DeleteGameSaveInput {
                        game_id: "g1".into(),
                        slot_id: s1.id.clone(),
                        save_dir: Some(save_dir.to_string_lossy().into_owned()),
                    },
                )
                .await
                .unwrap()
            );
            assert!(!Path::new(&s1.archive_path).exists());
            assert!(!is_dir_link(&save_dir));
            assert_eq!(fs::read(save_dir.join("data.sav")).unwrap(), b"v1");

            let _ = fs::remove_dir_all(&root);
        });
    }
}
