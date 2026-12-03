use serde::{Deserialize, Serialize};

/// 存档快照来源，对应 `save_slots.source` 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SaveSlotSource {
    #[default]
    Manual,
    Auto,
    Import,
}

/// 存档快照槽位 (`save_slots`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveSlot {
    pub id: String,
    pub game_id: String,
    pub name: String,
    pub note: String,
    pub source: SaveSlotSource,
    pub archive_path: String,
    pub size_bytes: i64,
    pub is_active: bool,
    pub created_at: i64,
}
