use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// 游戏游玩状态，对应 `games.status` 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameStatus {
    #[default]
    Unplayed,
    Playing,
    Finished,
    Shelved,
}

/// 游戏启动配置（LE 转区 / AI 悬浮窗 / 自定义环境变量）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchConfig {
    pub locale_emulator: bool,
    pub le_profile: Option<String>,
    pub ai_overlay: bool,
    pub custom_env: HashMap<String, String>,
}

/// 存档自动备份配置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveConfig {
    pub auto_backup_timing: Option<String>,
    pub max_backups: Option<u32>,
    pub backup_before_switch: bool,
}

/// 游戏核心主记录 (`games`)。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub id: String,
    pub title: String,
    pub original_title: Option<String>,
    pub developer: Option<String>,
    pub vndb_id: Option<String>,
    pub bangumi_id: Option<i64>,
    pub install_dir: String,
    pub exe_rel_path: String,
    pub launch_args: Option<String>,
    pub launch_config_json: Option<LaunchConfig>,
    pub save_dir: Option<String>,
    pub save_config_json: Option<SaveConfig>,
    #[serde(default)]
    pub disk_size_bytes: i64,
    #[serde(default)]
    pub status: GameStatus,
    #[serde(default)]
    pub total_play_seconds: i64,
    pub last_played_at: Option<i64>,
    pub cover_path: Option<String>,
    pub bg_path: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    pub release_date: Option<String>,
    pub engine: Option<String>,
    pub language: Option<String>,
    pub length_minutes: Option<i64>,
    pub external_rating: Option<f64>,
    pub user_rating: Option<f64>,
    pub description: Option<String>,
    pub extra_json: Option<serde_json::Value>,
    pub created_at: i64,
    pub updated_at: i64,
}
