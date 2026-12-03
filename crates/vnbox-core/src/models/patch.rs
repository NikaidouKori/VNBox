use serde::{Deserialize, Serialize};

/// 补丁来源类型，对应 `patches.source_type` 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatchSourceType {
    #[default]
    Folder,
    Archive,
}

/// 补丁配置 (`patches`)，用于补丁叠层管理。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Patch {
    pub id: String,
    pub game_id: String,
    pub name: String,
    pub note: String,
    pub source_type: PatchSourceType,
    pub path: String,
    pub size_bytes: i64,
    pub priority: i64,
    pub enabled: bool,
    pub installed_at: i64,
}
