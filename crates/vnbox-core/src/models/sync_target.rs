use serde::{Deserialize, Serialize};

/// 同步 / 备份提供方，对应 `sync_targets.provider` 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncProvider {
    Webdav,
    Local,
    S3,
}

/// 同步目标扩展配置（同步频率 / 加密 / 保留版本数 / 上次同步时间）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncTargetConfig {
    pub sync_interval_minutes: Option<u64>,
    pub encrypt: bool,
    pub max_versions: Option<u32>,
    pub last_synced_at: Option<i64>,
}

/// 同步 / 备份目标 (`sync_targets`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncTarget {
    pub id: String,
    pub name: String,
    pub provider: SyncProvider,
    pub endpoint_url: Option<String>,
    pub username: Option<String>,
    pub secret: Option<String>,
    pub remote_base_path: Option<String>,
    pub enabled: bool,
    pub config: Option<SyncTargetConfig>,
}
