use crate::db::Store;
use crate::error::CoreResult;
use crate::models::{SaveSlot, SaveSlotSource};
use crate::util::unix_now;

/// 新建存档快照槽位入参。`created_at` 自动填充。
#[derive(Debug, Clone, Default)]
pub struct CreateSaveSlot {
    pub id: String,
    pub game_id: String,
    pub name: String,
    pub note: String,
    pub source: SaveSlotSource,
    pub archive_path: String,
    pub size_bytes: i64,
    pub is_active: bool,
}

/// 存档快照槽位 (`save_slots`) 仓储。
pub struct SaveSlotRepo;

impl SaveSlotRepo {
    pub fn create(store: &Store, input: &CreateSaveSlot) -> CoreResult<SaveSlot> {
        store.mutate_library(|lib| {
            if !lib.games.iter().any(|g| g.id == input.game_id) {
                return Err(format!("未找到游戏：{}", input.game_id).into());
            }
            let slot = SaveSlot {
                id: input.id.clone(),
                game_id: input.game_id.clone(),
                name: input.name.clone(),
                note: input.note.clone(),
                source: input.source,
                archive_path: input.archive_path.clone(),
                size_bytes: input.size_bytes,
                is_active: input.is_active,
                created_at: unix_now(),
            };
            lib.save_slots.push(slot.clone());
            Ok((slot, true))
        })
    }

    pub fn find_by_id(store: &Store, id: &str) -> CoreResult<Option<SaveSlot>> {
        Ok(store.read_library(|lib| lib.save_slots.iter().find(|s| s.id == id).cloned()))
    }

    pub fn list_by_game(store: &Store, game_id: &str) -> CoreResult<Vec<SaveSlot>> {
        Ok(store.read_library(|lib| {
            let mut list: Vec<SaveSlot> = lib
                .save_slots
                .iter()
                .filter(|s| s.game_id == game_id)
                .cloned()
                .collect();
            list.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            list
        }))
    }

    /// 更新名称与备注；传入 `None` 的字段保持不变。
    pub fn update_info(
        store: &Store,
        id: &str,
        name: Option<&str>,
        note: Option<&str>,
    ) -> CoreResult<Option<SaveSlot>> {
        store.mutate_library(|lib| {
            let Some(slot) = lib.save_slots.iter_mut().find(|s| s.id == id) else {
                return Ok((None, false));
            };
            if let Some(name) = name {
                slot.name = name.to_string();
            }
            if let Some(note) = note {
                slot.note = note.to_string();
            }
            Ok((Some(slot.clone()), true))
        })
    }

    /// 原子切换指定游戏的激活存档槽位（确保同一游戏仅有一个激活槽位；目标不存在时保持原状）。
    pub fn set_active(store: &Store, game_id: &str, slot_id: &str) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let exists = lib
                .save_slots
                .iter()
                .any(|s| s.id == slot_id && s.game_id == game_id);
            if !exists {
                return Ok((false, false));
            }
            for slot in lib.save_slots.iter_mut().filter(|s| s.game_id == game_id) {
                slot.is_active = slot.id == slot_id;
            }
            Ok((true, true))
        })
    }

    pub fn delete(store: &Store, id: &str) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let before = lib.save_slots.len();
            lib.save_slots.retain(|s| s.id != id);
            let removed = lib.save_slots.len() != before;
            Ok((removed, removed))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory_store;
    use crate::repo::{GameRepo, sample_game};

    fn slot(id: &str, is_active: bool) -> CreateSaveSlot {
        CreateSaveSlot {
            id: id.into(),
            game_id: "g1".into(),
            name: id.into(),
            is_active,
            ..Default::default()
        }
    }

    #[test]
    fn save_slot_switch_update_and_delete() {
        let store = memory_store();
        GameRepo::create(&store, &sample_game("g1", "Game 1")).unwrap();
        SaveSlotRepo::create(&store, &slot("sv1", true)).unwrap();
        SaveSlotRepo::create(&store, &slot("sv2", false)).unwrap();

        assert!(SaveSlotRepo::set_active(&store, "g1", "sv2").unwrap());
        assert!(!SaveSlotRepo::set_active(&store, "g1", "missing").unwrap());
        let active: Vec<String> = SaveSlotRepo::list_by_game(&store, "g1")
            .unwrap()
            .into_iter()
            .filter(|s| s.is_active)
            .map(|s| s.id)
            .collect();
        assert_eq!(active, ["sv2"]);

        let updated = SaveSlotRepo::update_info(&store, "sv1", None, Some("一周目"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (updated.name.as_str(), updated.note.as_str()),
            ("sv1", "一周目")
        );

        assert!(SaveSlotRepo::delete(&store, "sv1").unwrap());
        assert_eq!(SaveSlotRepo::list_by_game(&store, "g1").unwrap().len(), 1);
    }
}
