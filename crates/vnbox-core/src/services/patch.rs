use std::path::PathBuf;
use std::sync::LazyLock;

use tokio::sync::Mutex;

use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::models::{Game, Patch, PatchSourceType};
use crate::patcher::{
    GameIndex, OverlayReport, PatchArchiveExtractor, PatchDetection, PatchLayer,
    PatchRootCandidate, apply_patch_overlay, commit_patch_candidate, detect_patch_roots,
    patches_root, remove_patch_dir, remove_staging_dir, stage_patch_source,
};
use crate::repo::{CreatePatch, GameRepo, PatchRepo};
use crate::services::extractor::{load_password_book, mark_passwords_used};
use crate::util::{clean_text, generate_id};

/// 串行化所有叠层同步（读取最新补丁层级 + 落盘），避免并发同步按过期层级覆盖磁盘状态。
static OVERLAY_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Debug, Clone)]
pub struct ImportGamePatchInput {
    pub game_id: String,
    pub source_path: PathBuf,
    pub name: String,
    pub note: Option<String>,
    pub source_type: PatchSourceType,
}

/// 已解压 / 复制到暂存区、等待确认补丁根目录的导入草稿。
#[derive(Debug, Clone)]
pub struct PatchImportDraft {
    pub input: ImportGamePatchInput,
    pub patch_id: String,
    staging_dir: PathBuf,
    /// 候选方案按推荐程度排序；`ambiguous` 为真时应交由用户选择。
    pub detection: PatchDetection,
}

#[derive(Debug, Clone)]
pub struct ImportedGamePatch {
    pub patch: Patch,
    pub candidate: PatchRootCandidate,
    /// 导入后同步叠层的结果（导入本身已成功，应用失败时仅提示）。
    pub overlay: Result<OverlayReport, String>,
}

fn find_game(store: &Store, game_id: &str) -> CoreResult<Game> {
    Ok(GameRepo::find_by_id(store, game_id)?.ok_or("未找到对应的游戏。")?)
}

pub async fn list_game_patches(store: &Store, game_id: String) -> CoreResult<Vec<Patch>> {
    PatchRepo::list_by_game(store, &game_id)
}

/// 导入第一步：将补丁来源放入 `{install_dir}/_vnbox/patches/.tmp-{patch_id}` 并识别候选补丁根目录。
pub async fn prepare_game_patch_import(
    store: &Store,
    resource_dir: Option<PathBuf>,
    input: ImportGamePatchInput,
) -> CoreResult<PatchImportDraft> {
    let game = find_game(store, &input.game_id)?;
    let patch_id = generate_id("patch");
    let staging_dir = patches_root(&game.install_dir)?.join(format!(".tmp-{patch_id}"));
    let passwords = load_password_book(store)?;

    let (source, staging) = (input.source_path.clone(), staging_dir.clone());
    let (install, exe) = (PathBuf::from(game.install_dir.trim()), game.exe_rel_path);
    let (detection, used_passwords) = run_blocking(move || -> CoreResult<_> {
        if !install.is_dir() {
            return Err(format!("游戏安装目录不存在：{}", install.display()).into());
        }
        let index = GameIndex::scan(&install, Some(&exe));
        let mut extractor = PatchArchiveExtractor::new(resource_dir.as_deref(), passwords);
        let detection = stage_patch_source(&source, &staging, &index, &mut extractor)
            .map(|()| detect_patch_roots(&staging, &index))
            .and_then(|detection| {
                if detection.candidates.is_empty() {
                    Err("补丁中未找到任何可用文件。".into())
                } else {
                    Ok(detection)
                }
            })
            .inspect_err(|_| remove_staging_dir(&staging))?;
        Ok((detection, extractor.used_password_ids))
    })
    .await??;
    mark_passwords_used(store, &used_passwords);

    Ok(PatchImportDraft {
        input,
        patch_id,
        staging_dir,
        detection,
    })
}

/// 导入第二步：按 `choice` 指定的候选方案提交补丁目录、落库并置顶生效。
pub async fn commit_game_patch_import(
    store: &Store,
    draft: PatchImportDraft,
    choice: usize,
) -> CoreResult<ImportedGamePatch> {
    let Some(candidate) = draft.detection.candidates.get(choice).cloned() else {
        discard_game_patch_import(draft).await;
        return Err("无效的补丁根目录选项。".into());
    };
    let PatchImportDraft {
        input,
        patch_id,
        staging_dir,
        ..
    } = draft;
    let target =
        match find_game(store, &input.game_id).and_then(|game| patches_root(&game.install_dir)) {
            Ok(root) => root.join(&patch_id),
            Err(err) => {
                let _ = run_blocking(move || remove_staging_dir(&staging_dir)).await;
                return Err(err);
            }
        };

    let size_bytes = {
        let (staging, candidate, target) = (staging_dir, candidate.clone(), target.clone());
        run_blocking(move || {
            let committed = commit_patch_candidate(&staging, &candidate, &target);
            remove_staging_dir(&staging);
            committed
        })
        .await??
        .0
    };

    let default_note = match input.source_type {
        PatchSourceType::Folder => "从文件夹导入",
        PatchSourceType::Archive => "从压缩包导入",
    };
    let create = CreatePatch {
        id: patch_id,
        game_id: input.game_id.clone(),
        name: clean_text(Some(input.name)).unwrap_or_else(|| "未命名补丁".to_string()),
        note: clean_text(input.note).unwrap_or_else(|| default_note.to_string()),
        source_type: input.source_type,
        path: target.to_string_lossy().into_owned(),
        size_bytes,
    };
    let patch = match PatchRepo::create(store, &create) {
        Ok(patch) => patch,
        Err(err) => {
            let _ = run_blocking(move || std::fs::remove_dir_all(target)).await;
            return Err(err);
        }
    };
    let overlay = sync_game_patches(store, &input.game_id)
        .await
        .map_err(|e| e.into_message());
    Ok(ImportedGamePatch {
        patch,
        candidate,
        overlay,
    })
}

/// 放弃导入草稿并清理暂存目录。
pub async fn discard_game_patch_import(draft: PatchImportDraft) {
    let staging = draft.staging_dir;
    let _ = run_blocking(move || remove_staging_dir(&staging)).await;
}

/// 在已持有 `OVERLAY_LOCK` 的前提下，按已启用补丁层级同步游戏目录。
async fn sync_game_patches_locked(store: &Store, game_id: &str) -> CoreResult<OverlayReport> {
    let game = find_game(store, game_id)?;
    let root = patches_root(&game.install_dir)?;
    let layers: Vec<PatchLayer> = PatchRepo::list_by_game(store, game_id)?
        .into_iter()
        .filter(|p| p.enabled)
        .map(|p| PatchLayer {
            dir: root.join(&p.id),
            id: p.id,
        })
        .collect();
    let install = PathBuf::from(game.install_dir.trim());
    run_blocking(move || apply_patch_overlay(&install, &root, &layers)).await?
}

/// 按当前存储中的补丁层级（仅已启用，优先级从高到低）同步游戏目录。
pub async fn sync_game_patches(store: &Store, game_id: &str) -> CoreResult<OverlayReport> {
    let _guard = OVERLAY_LOCK.lock().await;
    sync_game_patches_locked(store, game_id).await
}

pub async fn toggle_game_patch(
    store: &Store,
    game_id: String,
    id: String,
    enabled: bool,
) -> CoreResult<OverlayReport> {
    let _guard = OVERLAY_LOCK.lock().await;
    let patch = PatchRepo::find_by_id(store, &id)?.ok_or("未找到对应的补丁。")?;
    if patch.game_id != game_id {
        return Err("补丁不属于当前游戏。".into());
    }
    let prev_enabled = patch.enabled;
    PatchRepo::set_enabled(store, &id, enabled)?;
    match sync_game_patches_locked(store, &game_id).await {
        Ok(report) => Ok(report),
        Err(err) => {
            let _ = PatchRepo::set_enabled(store, &id, prev_enabled);
            Err(err)
        }
    }
}

pub async fn update_game_patch_note(
    store: &Store,
    id: String,
    note: String,
) -> CoreResult<Option<Patch>> {
    PatchRepo::set_note(store, &id, &note)
}

pub async fn reorder_game_patches(
    store: &Store,
    game_id: String,
    ordered_ids: Vec<String>,
) -> CoreResult<OverlayReport> {
    let _guard = OVERLAY_LOCK.lock().await;
    let prev_order: Vec<String> = PatchRepo::list_by_game(store, &game_id)?
        .into_iter()
        .map(|p| p.id)
        .collect();
    // 仅保留属于当前游戏的补丁 ID（去重），并将未出现在输入列表中的旧补丁按原顺序补齐到末尾，
    // 避免跨游戏越权修改或漏项保留过高的旧 priority 造成排序错乱。
    let mut normalized_order: Vec<String> = Vec::with_capacity(prev_order.len());
    for id in ordered_ids {
        if prev_order.contains(&id) && !normalized_order.contains(&id) {
            normalized_order.push(id);
        }
    }
    for id in &prev_order {
        if !normalized_order.contains(id) {
            normalized_order.push(id.clone());
        }
    }
    PatchRepo::reorder_for_game(store, &game_id, &normalized_order)?;
    match sync_game_patches_locked(store, &game_id).await {
        Ok(report) => Ok(report),
        Err(err) => {
            let _ = PatchRepo::reorder_for_game(store, &game_id, &prev_order);
            Err(err)
        }
    }
}

/// 删除补丁：先禁用并同步叠层还原被其覆盖的游戏文件，成功后再删除记录与补丁目录。
pub async fn delete_game_patch(
    store: &Store,
    game_id: String,
    id: String,
) -> CoreResult<OverlayReport> {
    let _guard = OVERLAY_LOCK.lock().await;
    let patch = PatchRepo::find_by_id(store, &id)?.ok_or("未找到对应的补丁。")?;
    if patch.game_id != game_id {
        return Err("补丁不属于当前游戏。".into());
    }
    let root = patches_root(&find_game(store, &game_id)?.install_dir)?;

    let prev_enabled = patch.enabled;
    if prev_enabled {
        PatchRepo::set_enabled(store, &id, false)?;
    }
    let report = match sync_game_patches_locked(store, &game_id).await {
        Ok(report) => report,
        Err(err) => {
            if prev_enabled {
                let _ = PatchRepo::set_enabled(store, &id, true);
            }
            return Err(err);
        }
    };

    PatchRepo::delete_for_game(store, &game_id, &id)?;
    run_blocking(move || remove_patch_dir(&root, &id)).await??;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::db::{block_on, memory_store};
    use crate::repo::{CreateGame, sample_game};

    #[test]
    fn import_toggle_reorder_and_delete_keep_game_files_in_sync() {
        block_on(async {
            let store = memory_store();
            let temp = std::env::temp_dir().join(generate_id("vnbox-patch-svc"));
            let install = temp.join("Game");
            fs::create_dir_all(install.join("data")).unwrap();
            fs::write(install.join("data").join("scenario.xp3"), "orig").unwrap();
            GameRepo::create(
                &store,
                &CreateGame {
                    install_dir: install.to_string_lossy().into_owned(),
                    ..sample_game("g1", "Test VN")
                },
            )
            .unwrap();

            let import = async |dir: &str, content: &str| {
                let src = temp.join(dir);
                fs::create_dir_all(src.join("data")).unwrap();
                fs::write(src.join("data").join("scenario.xp3"), content).unwrap();
                let draft = prepare_game_patch_import(
                    &store,
                    None,
                    ImportGamePatchInput {
                        game_id: "g1".into(),
                        source_path: src,
                        name: dir.into(),
                        note: None,
                        source_type: PatchSourceType::Folder,
                    },
                )
                .await
                .unwrap();
                assert!(!draft.detection.ambiguous);
                commit_game_patch_import(&store, draft, 0).await.unwrap()
            };
            let read = || fs::read_to_string(install.join("data").join("scenario.xp3")).unwrap();

            let a = import("patch-a", "a").await;
            assert_eq!(a.overlay.unwrap().active_files, 1);
            assert!(
                Path::new(&a.patch.path)
                    .join("data")
                    .join("scenario.xp3")
                    .is_file()
            );
            let b = import("patch-b", "b").await;
            assert!(b.overlay.is_ok());
            assert_eq!(read(), "b");

            reorder_game_patches(
                &store,
                "g1".into(),
                vec![a.patch.id.clone(), b.patch.id.clone()],
            )
            .await
            .unwrap();
            assert_eq!(read(), "a");

            toggle_game_patch(&store, "g1".into(), a.patch.id.clone(), false)
                .await
                .unwrap();
            assert_eq!(read(), "b");

            delete_game_patch(&store, "g1".into(), b.patch.id.clone())
                .await
                .unwrap();
            assert_eq!(read(), "orig");
            assert!(!Path::new(&b.patch.path).exists());
            assert!(!install.join("data").join("scenario.xp3.bak").exists());

            let _ = fs::remove_dir_all(&temp);
        });
    }
}
