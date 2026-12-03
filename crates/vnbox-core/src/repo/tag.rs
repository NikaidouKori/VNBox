use std::collections::HashMap;

use crate::db::{LibraryData, Store};
use crate::error::CoreResult;
use crate::models::{GameTag, Tag, TagSource};
use crate::repo::cmp_ascii_nocase;
use crate::util::unix_now;

/// 标签主记录 (`tags`) 仓储。
pub struct TagRepo;

impl TagRepo {
    pub(crate) fn get_or_create_in(lib: &mut LibraryData, id: &str, name: &str) -> (Tag, bool) {
        if let Some(existing) = lib.tags.iter().find(|t| t.name == name) {
            return (existing.clone(), false);
        }
        let tag = Tag {
            id: id.to_string(),
            name: name.to_string(),
            vndb_id: None,
            created_at: unix_now(),
        };
        lib.tags.push(tag.clone());
        (tag, true)
    }

    /// 按名称获取标签，不存在时以 `id` 创建。
    pub fn get_or_create(store: &Store, id: &str, name: &str) -> CoreResult<Tag> {
        store.mutate_library(|lib| Ok(Self::get_or_create_in(lib, id, name)))
    }
}

/// 游戏-标签关联 (`game_tags`) 仓储。
pub struct GameTagRepo;

impl GameTagRepo {
    pub(crate) fn insert_if_absent_in(
        lib: &mut LibraryData,
        game_id: &str,
        tag_id: &str,
        source: TagSource,
    ) -> CoreResult<bool> {
        if !lib.games.iter().any(|g| g.id == game_id) {
            return Err(format!("未找到游戏：{game_id}").into());
        }
        if !lib.tags.iter().any(|t| t.id == tag_id) {
            return Err(format!("未找到标签：{tag_id}").into());
        }
        if lib
            .game_tags
            .iter()
            .any(|gt| gt.game_id == game_id && gt.tag_id == tag_id)
        {
            return Ok(false);
        }
        lib.game_tags.push(GameTag {
            game_id: game_id.to_string(),
            tag_id: tag_id.to_string(),
            source,
            spoiler: 0,
            created_at: unix_now(),
        });
        Ok(true)
    }

    /// 关联已存在时保留原有来源与剧透等级。
    pub fn insert_if_absent(
        store: &Store,
        game_id: &str,
        tag_id: &str,
        source: TagSource,
    ) -> CoreResult<()> {
        store.mutate_library(|lib| {
            let inserted = Self::insert_if_absent_in(lib, game_id, tag_id, source)?;
            Ok(((), inserted))
        })
    }

    pub(crate) fn remove_except_in(
        lib: &mut LibraryData,
        game_id: &str,
        keep_tag_ids: &[String],
    ) -> u64 {
        let before = lib.game_tags.len();
        lib.game_tags
            .retain(|gt| gt.game_id != game_id || keep_tag_ids.contains(&gt.tag_id));
        (before - lib.game_tags.len()) as u64
    }

    /// 删除指定游戏中不在 `keep_tag_ids` 内的全部标签关联。
    pub fn remove_except(store: &Store, game_id: &str, keep_tag_ids: &[String]) -> CoreResult<u64> {
        store.mutate_library(|lib| {
            let removed = Self::remove_except_in(lib, game_id, keep_tag_ids);
            Ok((removed, removed > 0))
        })
    }

    pub(crate) fn remove_non_user_in(lib: &mut LibraryData, game_id: &str) -> u64 {
        let before = lib.game_tags.len();
        lib.game_tags
            .retain(|gt| !(gt.game_id == game_id && gt.source != TagSource::User));
        (before - lib.game_tags.len()) as u64
    }

    pub fn remove_non_user(store: &Store, game_id: &str) -> CoreResult<u64> {
        store.mutate_library(|lib| {
            let removed = Self::remove_non_user_in(lib, game_id);
            Ok((removed, removed > 0))
        })
    }

    pub fn list_names_by_game(store: &Store, game_id: &str) -> CoreResult<Vec<String>> {
        Ok(store.read_library(|lib| {
            let tag_map: HashMap<&str, &Tag> =
                lib.tags.iter().map(|t| (t.id.as_str(), t)).collect();
            let mut tags: Vec<&Tag> = lib
                .game_tags
                .iter()
                .filter(|gt| gt.game_id == game_id)
                .filter_map(|gt| tag_map.get(gt.tag_id.as_str()).copied())
                .collect();
            tags.sort_by(|a, b| cmp_ascii_nocase(&a.name, &b.name).then_with(|| a.id.cmp(&b.id)));
            tags.into_iter().map(|t| t.name.clone()).collect()
        }))
    }

    /// 一次性返回全部 `(game_id, tag_name)`，避免列表页逐个游戏查询标签。
    pub fn list_all_names(store: &Store) -> CoreResult<Vec<(String, String)>> {
        Ok(store.read_library(|lib| {
            let tag_map: HashMap<&str, &Tag> =
                lib.tags.iter().map(|t| (t.id.as_str(), t)).collect();
            let mut rows: Vec<(&str, &Tag)> = lib
                .game_tags
                .iter()
                .filter_map(|gt| {
                    tag_map
                        .get(gt.tag_id.as_str())
                        .copied()
                        .map(|tag| (gt.game_id.as_str(), tag))
                })
                .collect();
            rows.sort_by(|a, b| {
                cmp_ascii_nocase(&a.1.name, &b.1.name).then_with(|| a.1.id.cmp(&b.1.id))
            });
            rows.into_iter()
                .map(|(game_id, tag)| (game_id.to_string(), tag.name.clone()))
                .collect()
        }))
    }

    #[cfg(test)]
    pub(crate) fn find_source(store: &Store, game_id: &str, tag_name: &str) -> Option<TagSource> {
        store.read_library(|lib| {
            let tag = lib.tags.iter().find(|t| t.name == tag_name)?;
            lib.game_tags
                .iter()
                .find(|gt| gt.game_id == game_id && gt.tag_id == tag.id)
                .map(|gt| gt.source)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory_store;
    use crate::repo::{GameRepo, sample_game};

    #[test]
    fn tag_get_or_create_and_game_tag_relations() {
        let store = memory_store();
        GameRepo::create(&store, &sample_game("g1", "Game 1")).unwrap();
        GameRepo::create(&store, &sample_game("g2", "Game 2")).unwrap();

        let pure = TagRepo::get_or_create(&store, "t1", "纯爱").unwrap();
        let again = TagRepo::get_or_create(&store, "t-ignored", "纯爱").unwrap();
        assert_eq!(again.id, pure.id);
        let mystery = TagRepo::get_or_create(&store, "t2", "悬疑").unwrap();

        GameTagRepo::insert_if_absent(&store, "g1", &pure.id, TagSource::Vndb).unwrap();
        GameTagRepo::insert_if_absent(&store, "g1", &mystery.id, TagSource::User).unwrap();
        GameTagRepo::insert_if_absent(&store, "g2", &pure.id, TagSource::User).unwrap();

        assert_eq!(
            GameTagRepo::list_names_by_game(&store, "g1").unwrap(),
            vec!["悬疑".to_string(), "纯爱".to_string()]
        );
        assert_eq!(GameTagRepo::list_all_names(&store).unwrap().len(), 3);

        assert_eq!(GameTagRepo::remove_non_user(&store, "g1").unwrap(), 1);
        assert_eq!(
            GameTagRepo::remove_except(&store, "g1", std::slice::from_ref(&pure.id)).unwrap(),
            1
        );
        assert!(
            GameTagRepo::list_names_by_game(&store, "g1")
                .unwrap()
                .is_empty()
        );
        assert_eq!(GameTagRepo::remove_except(&store, "g2", &[]).unwrap(), 1);
    }
}
