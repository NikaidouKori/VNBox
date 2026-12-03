use serde::{Deserialize, Serialize};

/// 游玩记录 (`play_sessions`)，用于时长统计与游玩日历/热力图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaySession {
    pub id: String,
    pub game_id: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub duration_seconds: i64,
}
