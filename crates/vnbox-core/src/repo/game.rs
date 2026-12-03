use crate::db::{LibraryData, Store};
use crate::error::CoreResult;
use crate::models::{Game, GameStatus, LaunchConfig, SaveConfig};
use crate::repo::cmp_ascii_nocase;
use crate::util::unix_now;

/// 新建游戏入参。状态、时长、启动/存档配置等字段使用默认值。
#[derive(Debug, Clone, Default)]
pub struct CreateGame {
    pub id: String,
    pub title: String,
    pub original_title: Option<String>,
    pub developer: Option<String>,
    pub vndb_id: Option<String>,
    pub bangumi_id: Option<i64>,
    pub install_dir: String,
    pub exe_rel_path: String,
    pub disk_size_bytes: i64,
    pub cover_path: Option<String>,
    pub bg_path: Option<String>,
    pub favorite: bool,
    pub release_date: Option<String>,
    pub engine: Option<String>,
    pub language: Option<String>,
    pub length_minutes: Option<i64>,
    pub external_rating: Option<f64>,
    pub description: Option<String>,
}

/// 仅包含重复校验所需的可执行文件路径信息。
#[derive(Debug, Clone)]
pub struct GameExeRecord {
    pub title: String,
    pub install_dir: String,
    pub exe_rel_path: String,
}

/// 游戏核心主记录 (`games`) 仓储。
pub struct GameRepo;

impl GameRepo {
    pub(crate) fn create_in(lib: &mut LibraryData, input: &CreateGame) -> CoreResult<Game> {
        if lib.games.iter().any(|g| g.id == input.id) {
            return Err(format!("游戏 ID 已存在：{}", input.id).into());
        }
        let now = unix_now();
        let game = Game {
            id: input.id.clone(),
            title: input.title.clone(),
            original_title: input.original_title.clone(),
            developer: input.developer.clone(),
            vndb_id: input.vndb_id.clone(),
            bangumi_id: input.bangumi_id,
            install_dir: input.install_dir.clone(),
            exe_rel_path: input.exe_rel_path.clone(),
            launch_args: None,
            launch_config_json: None,
            save_dir: None,
            save_config_json: None,
            disk_size_bytes: input.disk_size_bytes,
            status: GameStatus::Unplayed,
            total_play_seconds: 0,
            last_played_at: None,
            cover_path: input.cover_path.clone(),
            bg_path: input.bg_path.clone(),
            favorite: input.favorite,
            release_date: input.release_date.clone(),
            engine: input.engine.clone(),
            language: input.language.clone(),
            length_minutes: input.length_minutes,
            external_rating: input.external_rating,
            user_rating: None,
            description: input.description.clone(),
            extra_json: None,
            created_at: now,
            updated_at: now,
        };
        lib.games.push(game.clone());
        Ok(game)
    }

    pub fn create(store: &Store, input: &CreateGame) -> CoreResult<Game> {
        store.mutate_library(|lib| Ok((Self::create_in(lib, input)?, true)))
    }

    pub fn find_by_id(store: &Store, id: &str) -> CoreResult<Option<Game>> {
        Ok(store.read_library(|lib| lib.games.iter().find(|g| g.id == id).cloned()))
    }

    pub fn list_all(store: &Store) -> CoreResult<Vec<Game>> {
        Ok(store.read_library(|lib| {
            let mut games = lib.games.clone();
            games.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            games
        }))
    }

    pub fn list_exe_records(store: &Store) -> CoreResult<Vec<GameExeRecord>> {
        Ok(store.read_library(|lib| {
            lib.games
                .iter()
                .map(|g| GameExeRecord {
                    title: g.title.clone(),
                    install_dir: g.install_dir.clone(),
                    exe_rel_path: g.exe_rel_path.clone(),
                })
                .collect()
        }))
    }

    pub(crate) fn update_metadata_in(lib: &mut LibraryData, game: &Game) -> Option<Game> {
        let existing = lib.games.iter_mut().find(|g| g.id == game.id)?;
        existing.title = game.title.clone();
        existing.original_title = game.original_title.clone();
        existing.developer = game.developer.clone();
        existing.vndb_id = game.vndb_id.clone();
        existing.bangumi_id = game.bangumi_id;
        existing.install_dir = game.install_dir.clone();
        existing.disk_size_bytes = game.disk_size_bytes;
        existing.cover_path = game.cover_path.clone();
        existing.bg_path = game.bg_path.clone();
        existing.release_date = game.release_date.clone();
        existing.engine = game.engine.clone();
        existing.language = game.language.clone();
        existing.length_minutes = game.length_minutes;
        existing.external_rating = game.external_rating;
        existing.description = game.description.clone();
        existing.updated_at = unix_now();
        Some(existing.clone())
    }

    /// 仅更新元数据字段，不覆盖游玩统计、状态与启动/存档配置，避免与运行时写入竞争。
    pub fn update_metadata(store: &Store, game: &Game) -> CoreResult<Option<Game>> {
        store.mutate_library(|lib| {
            let updated = Self::update_metadata_in(lib, game);
            let changed = updated.is_some();
            Ok((updated, changed))
        })
    }

    pub fn set_status(store: &Store, id: &str, status: GameStatus) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(game) = lib.games.iter_mut().find(|g| g.id == id) else {
                return Ok((false, false));
            };
            game.status = status;
            game.updated_at = unix_now();
            Ok((true, true))
        })
    }

    pub fn set_favorite(store: &Store, id: &str, favorite: bool) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(game) = lib.games.iter_mut().find(|g| g.id == id) else {
                return Ok((false, false));
            };
            game.favorite = favorite;
            game.updated_at = unix_now();
            Ok((true, true))
        })
    }

    /// 启动游戏时更新最近游玩时间；若游戏尚未开始游玩，则自动切换为游玩中状态。
    pub fn mark_launched(store: &Store, id: &str, at: i64) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(game) = lib.games.iter_mut().find(|g| g.id == id) else {
                return Ok((false, false));
            };
            game.last_played_at = Some(at);
            if game.status == GameStatus::Unplayed {
                game.status = GameStatus::Playing;
            }
            game.updated_at = unix_now();
            Ok((true, true))
        })
    }

    /// 累加游玩时长并返回累加后的总时长。
    pub fn add_play_time(
        store: &Store,
        id: &str,
        delta_seconds: i64,
        last_played_at: i64,
    ) -> CoreResult<Option<i64>> {
        store.mutate_library(|lib| {
            let Some(game) = lib.games.iter_mut().find(|g| g.id == id) else {
                return Ok((None, false));
            };
            game.total_play_seconds += delta_seconds;
            game.last_played_at = Some(last_played_at);
            game.updated_at = unix_now();
            Ok((Some(game.total_play_seconds), true))
        })
    }

    /// 更新启动配置；`exe_rel_path` 为 `None` 时保留原启动程序路径。
    pub fn update_launch_config(
        store: &Store,
        id: &str,
        exe_rel_path: Option<&str>,
        launch_args: Option<&str>,
        config: &LaunchConfig,
    ) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(game) = lib.games.iter_mut().find(|g| g.id == id) else {
                return Ok((false, false));
            };
            if let Some(exe) = exe_rel_path {
                game.exe_rel_path = exe.to_string();
            }
            game.launch_args = launch_args.map(ToString::to_string);
            game.launch_config_json = Some(config.clone());
            game.updated_at = unix_now();
            Ok((true, true))
        })
    }

    pub fn update_save_config(
        store: &Store,
        id: &str,
        save_dir: Option<&str>,
        config: &SaveConfig,
    ) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(game) = lib.games.iter_mut().find(|g| g.id == id) else {
                return Ok((false, false));
            };
            game.save_dir = save_dir.map(ToString::to_string);
            game.save_config_json = Some(config.clone());
            game.updated_at = unix_now();
            Ok((true, true))
        })
    }

    /// 删除游戏并级联清理 `game_names`、`play_sessions`、`game_tags`、`patches`、`save_slots`。
    pub fn delete(store: &Store, id: &str) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let before = lib.games.len();
            lib.games.retain(|g| g.id != id);
            if lib.games.len() == before {
                return Ok((false, false));
            }
            lib.game_names.remove(id);
            lib.play_sessions.retain(|s| s.game_id != id);
            lib.game_tags.retain(|gt| gt.game_id != id);
            lib.patches.retain(|p| p.game_id != id);
            lib.save_slots.retain(|s| s.game_id != id);
            Ok((true, true))
        })
    }
}

/// 游戏名称与别名拍平查找表 (`game_names`) 仓储。
pub struct GameNameRepo;

impl GameNameRepo {
    pub(crate) fn list_by_game_in(lib: &LibraryData, game_id: &str) -> Vec<String> {
        let mut names = lib.game_names.get(game_id).cloned().unwrap_or_default();
        names.sort();
        names
    }

    pub fn list_by_game(store: &Store, game_id: &str) -> CoreResult<Vec<String>> {
        Ok(store.read_library(|lib| Self::list_by_game_in(lib, game_id)))
    }

    /// 一次性返回全部 `(game_id, name)`，避免列表页逐个游戏查询别名。
    pub fn list_all(store: &Store) -> CoreResult<Vec<(String, String)>> {
        Ok(store.read_library(|lib| {
            let mut pairs: Vec<(String, String)> = lib
                .game_names
                .iter()
                .flat_map(|(game_id, names)| {
                    names
                        .iter()
                        .map(move |name| (game_id.clone(), name.clone()))
                })
                .collect();
            pairs.sort_by(|a, b| cmp_ascii_nocase(&a.1, &b.1));
            pairs
        }))
    }

    pub(crate) fn replace_for_game_in(
        lib: &mut LibraryData,
        game_id: &str,
        names: &[String],
    ) -> CoreResult<()> {
        if !lib.games.iter().any(|g| g.id == game_id) {
            return Err(format!("未找到游戏：{game_id}").into());
        }
        let mut deduped: Vec<String> = Vec::new();
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            if !deduped
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                deduped.push(name.to_string());
            }
        }
        if deduped.is_empty() {
            lib.game_names.remove(game_id);
        } else {
            lib.game_names.insert(game_id.to_string(), deduped);
        }
        Ok(())
    }

    /// 替换指定游戏的全部拍平名称（通常传入 title、original_title 与 aliases）。
    pub fn replace_for_game(store: &Store, game_id: &str, names: &[String]) -> CoreResult<()> {
        store.mutate_library(|lib| {
            Self::replace_for_game_in(lib, game_id, names)?;
            Ok(((), true))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory_store;
    use crate::models::{PlaySession, TagSource};
    use crate::repo::{
        CreatePatch, CreateSaveSlot, GameTagRepo, PatchRepo, PlaySessionRepo, SaveSlotRepo,
        TagRepo, sample_game,
    };

    #[test]
    fn game_crud_and_targeted_updates() {
        let store = memory_store();

        let mut input = sample_game("g1", "千恋*万花");
        input.developer = Some("Yuzusoft".into());
        input.favorite = true;
        input.description = Some("和风恋爱冒险".into());
        let created = GameRepo::create(&store, &input).unwrap();
        assert_eq!(created.status, GameStatus::Unplayed);
        assert!(created.favorite);
        assert_eq!(created.description.as_deref(), Some("和风恋爱冒险"));

        GameRepo::create(&store, &sample_game("g2", "Sabbat of the Witch")).unwrap();
        assert_eq!(GameRepo::list_all(&store).unwrap().len(), 2);

        assert!(GameRepo::mark_launched(&store, "g1", 1_700_000_000).unwrap());
        assert_eq!(
            GameRepo::add_play_time(&store, "g1", 3600, 1_700_003_600).unwrap(),
            Some(3600)
        );
        assert!(
            GameRepo::update_launch_config(
                &store,
                "g1",
                None,
                Some("-windowed"),
                &LaunchConfig {
                    locale_emulator: true,
                    ..Default::default()
                },
            )
            .unwrap()
        );
        assert!(
            GameRepo::update_save_config(
                &store,
                "g1",
                Some("C:\\Saves\\g1"),
                &SaveConfig {
                    backup_before_switch: true,
                    ..Default::default()
                },
            )
            .unwrap()
        );

        let mut g1 = GameRepo::find_by_id(&store, "g1").unwrap().unwrap();
        assert_eq!(g1.status, GameStatus::Playing);
        assert_eq!(g1.total_play_seconds, 3600);
        assert_eq!(g1.last_played_at, Some(1_700_003_600));
        assert_eq!(g1.exe_rel_path, "game.exe");
        assert_eq!(g1.launch_args.as_deref(), Some("-windowed"));
        assert!(g1.launch_config_json.as_ref().unwrap().locale_emulator);
        assert!(g1.save_config_json.as_ref().unwrap().backup_before_switch);

        assert!(GameRepo::set_status(&store, "g1", GameStatus::Finished).unwrap());
        g1.title = "千恋万花".into();
        g1.total_play_seconds = 0;
        let updated = GameRepo::update_metadata(&store, &g1).unwrap().unwrap();
        assert_eq!(updated.title, "千恋万花");
        assert_eq!(updated.status, GameStatus::Finished);
        assert_eq!(updated.total_play_seconds, 3600);

        assert!(GameRepo::delete(&store, "g1").unwrap());
        assert!(GameRepo::find_by_id(&store, "g1").unwrap().is_none());
    }

    #[test]
    fn game_names_replace_dedupes_and_delete_cascades_all_children() {
        let store = memory_store();
        GameRepo::create(&store, &sample_game("g1", "千恋万花")).unwrap();
        GameRepo::create(&store, &sample_game("g2", "其他游戏")).unwrap();

        GameNameRepo::replace_for_game(
            &store,
            "g1",
            &[
                "千恋万花".into(),
                "Senren * Banka".into(),
                "senren * banka".into(),
                "   ".into(),
            ],
        )
        .unwrap();
        assert_eq!(GameNameRepo::list_by_game(&store, "g1").unwrap().len(), 2);

        let tag = TagRepo::get_or_create(&store, "t1", "纯爱").unwrap();
        GameTagRepo::insert_if_absent(&store, "g1", &tag.id, TagSource::User).unwrap();
        GameTagRepo::insert_if_absent(&store, "g2", &tag.id, TagSource::User).unwrap();
        PlaySessionRepo::create(
            &store,
            &PlaySession {
                id: "s1".into(),
                game_id: "g1".into(),
                started_at: 1000,
                ended_at: Some(2000),
                duration_seconds: 1000,
            },
        )
        .unwrap();
        PatchRepo::create(
            &store,
            &CreatePatch {
                id: "p1".into(),
                game_id: "g1".into(),
                name: "patch".into(),
                ..Default::default()
            },
        )
        .unwrap();
        SaveSlotRepo::create(
            &store,
            &CreateSaveSlot {
                id: "sv1".into(),
                game_id: "g1".into(),
                name: "slot".into(),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(GameRepo::delete(&store, "g1").unwrap());
        assert!(GameNameRepo::list_by_game(&store, "g1").unwrap().is_empty());
        assert!(
            GameTagRepo::list_names_by_game(&store, "g1")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            GameTagRepo::list_names_by_game(&store, "g2").unwrap(),
            vec!["纯爱"]
        );
        assert!(
            PlaySessionRepo::list_recent_by_game(&store, "g1", 10)
                .unwrap()
                .is_empty()
        );
        assert!(PatchRepo::list_by_game(&store, "g1").unwrap().is_empty());
        assert!(SaveSlotRepo::list_by_game(&store, "g1").unwrap().is_empty());
    }
}
