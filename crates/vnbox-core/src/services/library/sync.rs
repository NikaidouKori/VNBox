use serde::Deserialize;

use crate::db::LibraryData;
use crate::error::CoreResult;
use crate::models::{Game, TagSource};
use crate::repo::{GameNameRepo, GameTagRepo, TagRepo};
use crate::util::generate_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TagSyncMode {
    /// 全量同步（删除不在列表中的标签，新增缺失标签，保留已有标签的原始 source）。
    #[default]
    ReplaceAll,
    /// 删除所有非用户创建的标签（source != 'user'），之后创建本次传入的标签。
    ReplaceNonUser,
    /// 保留已有标签，仅追加不存在的新标签。
    Merge,
}

pub fn sync_game_tags(
    lib: &mut LibraryData,
    game_id: &str,
    tag_names: &[String],
    source: TagSource,
    mode: TagSyncMode,
) -> CoreResult<()> {
    let mut tag_ids: Vec<String> = Vec::with_capacity(tag_names.len());
    for name in tag_names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        let (tag, _) = TagRepo::get_or_create_in(lib, &generate_id("tag"), name);
        if !tag_ids.contains(&tag.id) {
            tag_ids.push(tag.id);
        }
    }

    match mode {
        TagSyncMode::ReplaceAll => {
            GameTagRepo::remove_except_in(lib, game_id, &tag_ids);
        }
        TagSyncMode::ReplaceNonUser => {
            GameTagRepo::remove_non_user_in(lib, game_id);
        }
        TagSyncMode::Merge => {}
    }

    for tag_id in &tag_ids {
        GameTagRepo::insert_if_absent_in(lib, game_id, tag_id, source)?;
    }
    Ok(())
}

/// 将标题、原名与别名写入拍平名称表。
/// `aliases` 为 `None` 时保留已有别名（剔除 `previous_titles` 中的旧标题 / 旧原名）。
pub fn sync_game_names(
    lib: &mut LibraryData,
    game: &Game,
    previous_titles: &[&str],
    aliases: Option<Vec<String>>,
) -> CoreResult<()> {
    let aliases = match aliases {
        Some(list) => list,
        None => GameNameRepo::list_by_game_in(lib, &game.id)
            .into_iter()
            .filter(|name| !previous_titles.iter().any(|t| t.eq_ignore_ascii_case(name)))
            .collect(),
    };
    let names: Vec<String> = std::iter::once(game.title.clone())
        .chain(game.original_title.clone())
        .chain(aliases)
        .collect();
    GameNameRepo::replace_for_game_in(lib, &game.id, &names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Store, memory_store};
    use crate::repo::{GameRepo, sample_game};

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn tag_names(store: &Store) -> Vec<String> {
        GameTagRepo::list_names_by_game(store, "g1").unwrap()
    }

    #[test]
    fn sync_game_tags_replaces_non_user_and_preserves_user_tags() {
        let store = memory_store();
        GameRepo::create(&store, &sample_game("g1", "Test VN")).unwrap();

        // 1. 用户创建标签
        store
            .mutate_library(|lib| {
                sync_game_tags(
                    lib,
                    "g1",
                    &names(&["用户自定义", "治愈"]),
                    TagSource::User,
                    TagSyncMode::ReplaceAll,
                )?;
                Ok(((), true))
            })
            .unwrap();

        // 2. 首次 VNDB 刮削（替换非用户标签）：应保留用户标签，并添加 VNDB 标签；重名标签保留 user 来源
        store
            .mutate_library(|lib| {
                sync_game_tags(
                    lib,
                    "g1",
                    &names(&["治愈", "校园", "纯爱"]),
                    TagSource::Vndb,
                    TagSyncMode::ReplaceNonUser,
                )?;
                Ok(((), true))
            })
            .unwrap();
        let after_vndb = tag_names(&store);
        assert_eq!(after_vndb.len(), 4);
        for name in ["用户自定义", "治愈", "校园", "纯爱"] {
            assert!(after_vndb.contains(&name.to_string()));
        }

        // 3. 再次 Bangumi 刮削（替换非用户标签）：应删除所有非用户标签（校园、纯爱），保留用户标签（用户自定义、治愈），再创建新标签（悬疑）
        store
            .mutate_library(|lib| {
                sync_game_tags(
                    lib,
                    "g1",
                    &names(&["悬疑"]),
                    TagSource::Bangumi,
                    TagSyncMode::ReplaceNonUser,
                )?;
                Ok(((), true))
            })
            .unwrap();
        let mut after_bgm = tag_names(&store);
        after_bgm.sort();
        let mut expected = names(&["用户自定义", "治愈", "悬疑"]);
        expected.sort();
        assert_eq!(after_bgm, expected);

        // 4. 合并模式：保留现有标签与原始来源，仅追加新标签
        store
            .mutate_library(|lib| {
                sync_game_tags(
                    lib,
                    "g1",
                    &names(&["治愈", "科幻"]),
                    TagSource::Vndb,
                    TagSyncMode::Merge,
                )?;
                Ok(((), true))
            })
            .unwrap();
        assert_eq!(tag_names(&store).len(), 4);
        assert_eq!(
            GameTagRepo::find_source(&store, "g1", "治愈"),
            Some(TagSource::User)
        );

        // 5. 全量同步：仅保留传入的标签
        store
            .mutate_library(|lib| {
                sync_game_tags(
                    lib,
                    "g1",
                    &names(&["科幻"]),
                    TagSource::User,
                    TagSyncMode::ReplaceAll,
                )?;
                Ok(((), true))
            })
            .unwrap();
        assert_eq!(tag_names(&store), names(&["科幻"]));
    }

    #[test]
    fn sync_game_names_keeps_aliases_when_not_provided() {
        let store = memory_store();
        let mut game = GameRepo::create(&store, &sample_game("g1", "千恋万花")).unwrap();

        store
            .mutate_library(|lib| {
                sync_game_names(lib, &game, &[], Some(names(&["Senren * Banka"])))?;
                Ok(((), true))
            })
            .unwrap();

        let old_title = game.title.clone();
        game.title = "千恋*万花".into();
        game.original_title = Some("せんれんばんか".into());
        store
            .mutate_library(|lib| {
                sync_game_names(lib, &game, &[old_title.as_str()], None)?;
                Ok(((), true))
            })
            .unwrap();

        let mut stored = GameNameRepo::list_by_game(&store, "g1").unwrap();
        stored.sort();
        let mut expected = names(&["千恋*万花", "せんれんばんか", "Senren * Banka"]);
        expected.sort();
        assert_eq!(stored, expected);
    }
}
