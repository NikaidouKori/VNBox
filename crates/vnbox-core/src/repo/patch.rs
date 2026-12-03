use crate::db::Store;
use crate::error::CoreResult;
use crate::models::{Patch, PatchSourceType};
use crate::util::unix_now;

/// 新建补丁入参。优先级自动取当前游戏最高值 + 1，`installed_at` 自动填充。
#[derive(Debug, Clone, Default)]
pub struct CreatePatch {
    pub id: String,
    pub game_id: String,
    pub name: String,
    pub note: String,
    pub source_type: PatchSourceType,
    pub path: String,
    pub size_bytes: i64,
}

/// 补丁配置 (`patches`) 仓储。
pub struct PatchRepo;

impl PatchRepo {
    pub fn create(store: &Store, input: &CreatePatch) -> CoreResult<Patch> {
        store.mutate_library(|lib| {
            if !lib.games.iter().any(|g| g.id == input.game_id) {
                return Err(format!("未找到游戏：{}", input.game_id).into());
            }
            let next_priority = lib
                .patches
                .iter()
                .filter(|p| p.game_id == input.game_id)
                .map(|p| p.priority)
                .max()
                .unwrap_or(0)
                + 1;
            let patch = Patch {
                id: input.id.clone(),
                game_id: input.game_id.clone(),
                name: input.name.clone(),
                note: input.note.clone(),
                source_type: input.source_type,
                path: input.path.clone(),
                size_bytes: input.size_bytes,
                priority: next_priority,
                enabled: true,
                installed_at: unix_now(),
            };
            lib.patches.push(patch.clone());
            Ok((patch, true))
        })
    }

    pub fn find_by_id(store: &Store, id: &str) -> CoreResult<Option<Patch>> {
        Ok(store.read_library(|lib| lib.patches.iter().find(|p| p.id == id).cloned()))
    }

    /// 按叠层优先级从高到低返回指定游戏的全部补丁。
    pub fn list_by_game(store: &Store, game_id: &str) -> CoreResult<Vec<Patch>> {
        Ok(store.read_library(|lib| {
            let mut list: Vec<Patch> = lib
                .patches
                .iter()
                .filter(|p| p.game_id == game_id)
                .cloned()
                .collect();
            list.sort_by(|a, b| {
                b.priority
                    .cmp(&a.priority)
                    .then_with(|| a.installed_at.cmp(&b.installed_at))
                    .then_with(|| a.id.cmp(&b.id))
            });
            list
        }))
    }

    pub fn set_enabled(store: &Store, id: &str, enabled: bool) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(patch) = lib.patches.iter_mut().find(|p| p.id == id) else {
                return Ok((false, false));
            };
            patch.enabled = enabled;
            Ok((true, true))
        })
    }

    pub fn set_note(store: &Store, id: &str, note: &str) -> CoreResult<Option<Patch>> {
        store.mutate_library(|lib| {
            let Some(patch) = lib.patches.iter_mut().find(|p| p.id == id) else {
                return Ok((None, false));
            };
            patch.note = note.to_string();
            Ok((Some(patch.clone()), true))
        })
    }

    /// 原子按给定顺序重排优先级（列表首项优先级最高）。
    pub fn reorder(store: &Store, ordered_ids: &[String]) -> CoreResult<()> {
        store.mutate_library(|lib| {
            let total = ordered_ids.len() as i64;
            let mut changed = false;
            for (index, id) in ordered_ids.iter().enumerate() {
                if let Some(patch) = lib.patches.iter_mut().find(|p| p.id == *id) {
                    patch.priority = total - index as i64;
                    changed = true;
                }
            }
            Ok(((), changed))
        })
    }

    /// 原子按给定顺序重排指定游戏的补丁优先级（限定 `game_id`，列表首项优先级最高）。
    pub fn reorder_for_game(
        store: &Store,
        game_id: &str,
        ordered_ids: &[String],
    ) -> CoreResult<()> {
        store.mutate_library(|lib| {
            let total = ordered_ids.len() as i64;
            let mut changed = false;
            for (index, id) in ordered_ids.iter().enumerate() {
                if let Some(patch) = lib
                    .patches
                    .iter_mut()
                    .find(|p| p.id == *id && p.game_id == game_id)
                {
                    patch.priority = total - index as i64;
                    changed = true;
                }
            }
            Ok(((), changed))
        })
    }

    pub fn delete(store: &Store, id: &str) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let before = lib.patches.len();
            lib.patches.retain(|p| p.id != id);
            let removed = lib.patches.len() != before;
            Ok((removed, removed))
        })
    }

    pub fn delete_for_game(store: &Store, game_id: &str, id: &str) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let before = lib.patches.len();
            lib.patches
                .retain(|p| !(p.id == id && p.game_id == game_id));
            let removed = lib.patches.len() != before;
            Ok((removed, removed))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory_store;
    use crate::repo::{GameRepo, sample_game};

    fn patch(id: &str, source_type: PatchSourceType) -> CreatePatch {
        CreatePatch {
            id: id.into(),
            game_id: "g1".into(),
            name: id.into(),
            source_type,
            ..Default::default()
        }
    }

    #[test]
    fn patch_priority_toggle_note_and_reorder() {
        let store = memory_store();
        GameRepo::create(&store, &sample_game("g1", "Game 1")).unwrap();

        let p1 = PatchRepo::create(&store, &patch("p1", PatchSourceType::Folder)).unwrap();
        let p2 = PatchRepo::create(&store, &patch("p2", PatchSourceType::Archive)).unwrap();
        assert_eq!((p1.priority, p2.priority), (1, 2));
        assert!(p1.enabled);

        let ids = |list: Vec<Patch>| list.into_iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(
            ids(PatchRepo::list_by_game(&store, "g1").unwrap()),
            ["p2", "p1"]
        );

        PatchRepo::reorder(&store, &["p1".into(), "p2".into()]).unwrap();
        assert_eq!(
            ids(PatchRepo::list_by_game(&store, "g1").unwrap()),
            ["p1", "p2"]
        );

        assert!(PatchRepo::set_enabled(&store, "p1", false).unwrap());
        let noted = PatchRepo::set_note(&store, "p1", "汉化").unwrap().unwrap();
        assert_eq!(noted.note, "汉化");
        assert!(!noted.enabled);
        assert!(
            PatchRepo::set_note(&store, "missing", "x")
                .unwrap()
                .is_none()
        );

        assert!(PatchRepo::delete(&store, "p2").unwrap());
        assert_eq!(PatchRepo::list_by_game(&store, "g1").unwrap().len(), 1);
    }
}
