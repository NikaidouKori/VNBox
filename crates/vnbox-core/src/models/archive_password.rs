use serde::{Deserialize, Serialize};

/// 压缩包密码本 (`archive_passwords`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivePassword {
    pub id: String,
    pub password: String,
    pub label: String,
    pub pinned: bool,
    pub last_used_at: Option<i64>,
    pub created_at: i64,
}
