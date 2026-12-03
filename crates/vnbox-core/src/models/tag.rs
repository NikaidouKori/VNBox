use serde::{Deserialize, Serialize};

/// 标签来源，对应 `game_tags.source` 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagSource {
    #[default]
    User,
    Vndb,
    Bangumi,
}

/// 标签主记录 (`tags`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub vndb_id: Option<String>,
    pub created_at: i64,
}

/// 游戏与标签的关联记录 (`game_tags`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameTag {
    pub game_id: String,
    pub tag_id: String,
    #[serde(default)]
    pub source: TagSource,
    #[serde(default)]
    pub spoiler: i64,
    pub created_at: i64,
}
