mod media;
mod paths;
mod sync;
mod view;

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::models::{Game, GameStatus, LaunchConfig, SaveConfig, TagSource};
use crate::repo::{CreateGame, GameNameRepo, GameRepo, GameTagRepo};
use crate::util::{clean_text, generate_id};
pub use media::{
    MediaKind, MediaPrepareOptions, TranslateOutcome, apply_scraped_candidate,
    apply_scraped_metadata, create_game_with_media, release_hero_cache, remove_game,
    save_game_metadata, set_game_media, translate_game_description,
    update_game_metadata_with_media,
};
pub use paths::GamePathValidationResult;
use paths::{
    check_game_paths, find_duplicate_game_title, find_overlapping_install_dir,
    install_dir_size_bytes, remove_install_dir,
};
pub use sync::TagSyncMode;
use sync::{sync_game_names, sync_game_tags};
pub use view::{
    LibraryFilters, LibrarySection, STATUS_ORDER, SectionId, available_developers, available_tags,
    build_sections, has_active_search_or_filter, next_terminal_status, search_games, status_rank,
};

/// 返回给 UI 层的完整游戏条目（包含关联标签与去重后的额外别名列表）。
#[derive(Debug, Clone, Serialize)]
pub struct GameWithTags {
    #[serde(flatten)]
    pub game: Game,
    pub tags: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGameInput {
    pub title: String,
    pub original_title: Option<String>,
    pub developer: Option<String>,
    pub vndb_id: Option<String>,
    pub bangumi_id: Option<i64>,
    pub install_dir: String,
    pub exe_rel_path: Option<String>,
    pub cover_path: Option<String>,
    pub bg_path: Option<String>,
    pub release_date: Option<String>,
    pub engine: Option<String>,
    pub language: Option<String>,
    pub length_minutes: Option<i64>,
    pub external_rating: Option<f64>,
    pub description: Option<String>,
    pub disk_size_bytes: Option<i64>,
    pub favorite: Option<bool>,
    pub tags: Option<Vec<String>>,
    pub aliases: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateGameMetadataInput {
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub developer: Option<String>,
    pub vndb_id: Option<String>,
    pub bangumi_id: Option<i64>,
    pub cover_path: Option<String>,
    pub bg_path: Option<String>,
    pub description: Option<String>,
    pub release_date: Option<String>,
    pub engine: Option<String>,
    pub language: Option<String>,
    pub length_minutes: Option<i64>,
    pub external_rating: Option<f64>,
    pub install_dir: Option<String>,
    pub tags: Option<Vec<String>>,
    pub tag_source: Option<TagSource>,
    pub tag_sync_mode: Option<TagSyncMode>,
    pub aliases: Option<Vec<String>>,
}

/// 字段存在时写入清理后的文本（空白字符串表示清空）。
fn set_text(target: &mut Option<String>, value: Option<String>) {
    if value.is_some() {
        *target = clean_text(value);
    }
}

fn set_value<T>(target: &mut Option<T>, value: Option<T>) {
    if value.is_some() {
        *target = value;
    }
}

fn find_game(store: &Store, id: &str) -> CoreResult<Game> {
    GameRepo::find_by_id(store, id)?.ok_or_else(|| format!("未找到游戏: {id}").into())
}

/// 从 `game_names` 中剔除与主标题 / 原名重复的条目，保留额外别名。
fn filter_extra_aliases(game: &Game, names: Vec<String>) -> Vec<String> {
    names
        .into_iter()
        .filter(|name| {
            !name.eq_ignore_ascii_case(&game.title)
                && game
                    .original_title
                    .as_deref()
                    .is_none_or(|orig| !name.eq_ignore_ascii_case(orig))
        })
        .collect()
}

fn with_tags(store: &Store, game: Game) -> CoreResult<GameWithTags> {
    let tags = GameTagRepo::list_names_by_game(store, &game.id)?;
    let names = GameNameRepo::list_by_game(store, &game.id)?;
    let aliases = filter_extra_aliases(&game, names);
    Ok(GameWithTags {
        game,
        tags,
        aliases,
    })
}

pub async fn list_games(store: &Store) -> CoreResult<Vec<GameWithTags>> {
    let games = GameRepo::list_all(store)?;
    let mut tags_by_game: HashMap<String, Vec<String>> = HashMap::new();
    for (game_id, name) in GameTagRepo::list_all_names(store)? {
        tags_by_game.entry(game_id).or_default().push(name);
    }
    let mut names_by_game: HashMap<String, Vec<String>> = HashMap::new();
    for (game_id, name) in GameNameRepo::list_all(store)? {
        names_by_game.entry(game_id).or_default().push(name);
    }
    Ok(games
        .into_iter()
        .map(|game| {
            let tags = tags_by_game.remove(&game.id).unwrap_or_default();
            let names = names_by_game.remove(&game.id).unwrap_or_default();
            let aliases = filter_extra_aliases(&game, names);
            GameWithTags {
                game,
                tags,
                aliases,
            }
        })
        .collect())
}

pub async fn get_game(store: &Store, id: String) -> CoreResult<Option<GameWithTags>> {
    match GameRepo::find_by_id(store, &id)? {
        Some(game) => Ok(Some(with_tags(store, game)?)),
        None => Ok(None),
    }
}

pub async fn validate_game_paths(
    install_dir: String,
    exe_rel_path: String,
) -> CoreResult<GamePathValidationResult> {
    run_blocking(move || check_game_paths(&install_dir, &exe_rel_path)).await
}

pub async fn create_game(store: &Store, input: CreateGameInput) -> CoreResult<GameWithTags> {
    let title = clean_text(Some(input.title)).ok_or("游戏标题不能为空")?;
    let install_dir = input.install_dir.trim().to_string();
    let exe_rel_path = clean_text(input.exe_rel_path).unwrap_or_default();

    let validation = {
        let (dir, exe) = (install_dir.clone(), exe_rel_path.clone());
        run_blocking(move || check_game_paths(&dir, &exe)).await?
    };
    if !validation.valid {
        return Err(validation
            .error
            .unwrap_or_else(|| "游戏路径不存在，无法导入。".to_string())
            .into());
    }

    let existing = GameRepo::list_exe_records(store)?;
    let duplicate_title = {
        let (dir, exe) = (install_dir.clone(), exe_rel_path.clone());
        run_blocking(move || find_duplicate_game_title(&dir, &exe, &existing)).await?
    };
    if let Some(existing_title) = duplicate_title {
        return Err(
            format!("该游戏已存在于游戏库中（《{existing_title}》），无法重复添加。").into(),
        );
    }

    let disk_size_bytes = match input.disk_size_bytes {
        Some(size) if size > 0 => size,
        _ => install_dir_size_bytes(&install_dir).await,
    };

    let create_data = CreateGame {
        id: generate_id("game"),
        title,
        original_title: clean_text(input.original_title),
        developer: clean_text(input.developer),
        vndb_id: clean_text(input.vndb_id),
        bangumi_id: input.bangumi_id,
        install_dir,
        exe_rel_path,
        disk_size_bytes,
        cover_path: clean_text(input.cover_path),
        bg_path: clean_text(input.bg_path),
        favorite: input.favorite.unwrap_or(false),
        release_date: clean_text(input.release_date),
        engine: clean_text(input.engine),
        language: clean_text(input.language),
        length_minutes: input.length_minutes,
        external_rating: input.external_rating,
        description: clean_text(input.description),
    };
    let tags = input.tags;
    let aliases = input.aliases;

    let game = store.mutate_library(|lib| {
        let game = GameRepo::create_in(lib, &create_data)?;
        if let Some(tags) = &tags {
            sync_game_tags(
                lib,
                &game.id,
                tags,
                TagSource::User,
                TagSyncMode::ReplaceAll,
            )?;
        }
        sync_game_names(lib, &game, &[], aliases)?;
        Ok((game, true))
    })?;

    with_tags(store, game)
}

pub async fn update_game_metadata(
    store: &Store,
    id: String,
    patch: UpdateGameMetadataInput,
) -> CoreResult<GameWithTags> {
    let mut game = find_game(store, &id)?;
    let previous_title = game.title.clone();
    let previous_original = game.original_title.clone();

    if let Some(title) = clean_text(patch.title) {
        game.title = title;
    }
    set_text(&mut game.original_title, patch.original_title);
    set_text(&mut game.developer, patch.developer);
    set_text(&mut game.vndb_id, patch.vndb_id);
    set_value(&mut game.bangumi_id, patch.bangumi_id);
    set_text(&mut game.cover_path, patch.cover_path);
    set_text(&mut game.bg_path, patch.bg_path);
    set_text(&mut game.description, patch.description);
    set_text(&mut game.release_date, patch.release_date);
    set_text(&mut game.engine, patch.engine);
    set_text(&mut game.language, patch.language);
    set_value(&mut game.length_minutes, patch.length_minutes);
    set_value(&mut game.external_rating, patch.external_rating);
    if let Some(install_dir) = patch.install_dir {
        let trimmed = install_dir.trim();
        if !trimmed.is_empty() && trimmed != game.install_dir {
            game.disk_size_bytes = install_dir_size_bytes(trimmed).await;
            game.install_dir = trimmed.to_string();
        }
    }

    let previous_titles: Vec<&str> = std::iter::once(previous_title.as_str())
        .chain(previous_original.as_deref())
        .collect();
    let tags = patch.tags;
    let tag_source = patch.tag_source.unwrap_or_default();
    let tag_sync_mode = patch.tag_sync_mode.unwrap_or_default();
    let aliases = patch.aliases;

    let updated = store.mutate_library(|lib| {
        let updated = GameRepo::update_metadata_in(lib, &game)
            .ok_or_else(|| format!("更新游戏失败: {id}"))?;
        if let Some(tags) = &tags {
            sync_game_tags(lib, &id, tags, tag_source, tag_sync_mode)?;
        }
        sync_game_names(lib, &updated, &previous_titles, aliases)?;
        Ok((updated, true))
    })?;

    with_tags(store, updated)
}

pub async fn set_game_favorite(store: &Store, id: String, favorite: bool) -> CoreResult<bool> {
    GameRepo::set_favorite(store, &id, favorite)
}

pub async fn set_game_status(store: &Store, id: String, status: GameStatus) -> CoreResult<bool> {
    GameRepo::set_status(store, &id, status)
}

pub async fn delete_game(store: &Store, id: String) -> CoreResult<bool> {
    GameRepo::delete(store, &id)
}

pub async fn delete_game_from_disk(store: &Store, id: String) -> CoreResult<bool> {
    let game = find_game(store, &id)?;
    let all_games = GameRepo::list_all(store)?;
    if let Some(other_title) = find_overlapping_install_dir(
        &game.install_dir,
        all_games
            .iter()
            .filter(|g| g.id != id)
            .map(|g| (g.title.as_str(), g.install_dir.as_str())),
    ) {
        return Err(format!(
            "该安装目录与游戏《{other_title}》重叠，已阻止从磁盘删除，请先手动处理。"
        )
        .into());
    }

    let install_dir = game.install_dir.clone();
    let save_dir = clean_text(game.save_dir);
    run_blocking(move || -> CoreResult<()> {
        if let Some(raw_save) = save_dir
            && let Ok(saves_root) = crate::save_backup::saves_root(&install_dir)
        {
            let orig_save = crate::services::save_finder::expand_windows_env_vars(&raw_save);
            crate::save_backup::detach_save_dir_link_under(&orig_save, &saves_root)?;
        }
        remove_install_dir(&install_dir)?;
        Ok(())
    })
    .await??;
    GameRepo::delete(store, &id)
}

pub async fn update_game_launch_config(
    store: &Store,
    id: String,
    exe_rel_path: Option<String>,
    launch_args: Option<String>,
    config: LaunchConfig,
) -> CoreResult<bool> {
    let exe_rel_path = clean_text(exe_rel_path);
    let launch_args = clean_text(launch_args);
    GameRepo::update_launch_config(
        store,
        &id,
        exe_rel_path.as_deref(),
        launch_args.as_deref(),
        &config,
    )
}

pub async fn update_game_save_config(
    store: &Store,
    id: String,
    save_dir: Option<String>,
    config: SaveConfig,
) -> CoreResult<bool> {
    let save_dir = clean_text(save_dir);
    GameRepo::update_save_config(store, &id, save_dir.as_deref(), &config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{block_on, memory_store};
    use std::fs;

    fn sample_input(title: &str, install_dir: String, exe_rel_path: &str) -> CreateGameInput {
        CreateGameInput {
            title: title.to_string(),
            original_title: None,
            developer: None,
            vndb_id: None,
            bangumi_id: None,
            install_dir,
            exe_rel_path: Some(exe_rel_path.to_string()),
            cover_path: None,
            bg_path: None,
            release_date: None,
            engine: None,
            language: None,
            length_minutes: None,
            external_rating: None,
            description: None,
            disk_size_bytes: None,
            favorite: None,
            tags: None,
            aliases: None,
        }
    }

    #[test]
    fn create_game_rejects_duplicate_executable_path() {
        block_on(async {
            let store = memory_store();
            let base =
                std::env::temp_dir().join(format!("vnbox-create-dup-{}", generate_id("dir")));
            let bin_dir = base.join("bin");
            fs::create_dir_all(&bin_dir).unwrap();
            fs::write(bin_dir.join("game.exe"), b"exe").unwrap();
            fs::write(bin_dir.join("other.exe"), b"exe2").unwrap();

            let base_str = base.to_string_lossy().to_string();
            let bin_str = bin_dir.to_string_lossy().to_string();

            let first = create_game(
                &store,
                sample_input("千恋*万花", base_str.clone(), "bin/game.exe"),
            )
            .await
            .unwrap();
            assert_eq!(first.game.title, "千恋*万花");

            // 不同 install_dir + exe_rel_path 但指向同一可执行文件应被拒绝
            let dup = create_game(
                &store,
                sample_input("重复导入", bin_str.clone(), "game.exe"),
            )
            .await
            .unwrap_err();
            let err_msg = format!("{dup:?}");
            assert!(err_msg.contains("千恋*万花"));
            assert!(err_msg.contains("无法重复添加"));

            // 指向不同可执行文件应允许导入
            let second = create_game(&store, sample_input("另一款游戏", bin_str, "other.exe"))
                .await
                .unwrap();
            assert_eq!(second.game.title, "另一款游戏");

            let _ = fs::remove_dir_all(&base);
        });
    }

    #[test]
    fn list_and_get_game_populate_extra_aliases() {
        block_on(async {
            let store = memory_store();
            let base = std::env::temp_dir().join(format!("vnbox-aliases-{}", generate_id("dir")));
            fs::create_dir_all(&base).unwrap();
            fs::write(base.join("game.exe"), b"exe").unwrap();

            let mut input =
                sample_input("千恋＊万花", base.to_string_lossy().to_string(), "game.exe");
            input.original_title = Some("千恋*万花".to_string());
            input.aliases = Some(vec![
                "Senren * Banka".to_string(),
                "せんれんばんか".to_string(),
            ]);

            let created = create_game(&store, input).await.unwrap();
            assert_eq!(
                created.aliases,
                vec!["Senren * Banka".to_string(), "せんれんばんか".to_string()]
            );

            let listed = list_games(&store).await.unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].aliases, created.aliases);

            let _ = fs::remove_dir_all(&base);
        });
    }
}
