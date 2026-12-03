//! 应用资源备份：本地 zip 整包导出 / 替换恢复，以及基于 WebDAV 的云端备份同步与自动同步调度判定。

mod archive;
mod webdav;

use std::path::Path;

use chrono::{DateTime, Local, SecondsFormat, TimeDelta, Utc};

pub use self::archive::{
    BackupExportStats, BackupRestoreStats, RestoreOutcome, export_archive, restore_archive,
};
pub use self::webdav::{DEFAULT_REMOTE_PATH, RemoteBackupEntry, WebDavClient};
use crate::db::Store;
use crate::error::{CoreError, CoreResult};
use crate::models::WebDavSyncSettings;
use crate::services::app_settings;

const BACKUP_FILENAME_FORMAT: &str = "vnbox-backup-%Y%m%d-%H%M%S.zip";

#[derive(Debug, Clone)]
pub struct WebDavUploadOutcome {
    pub filename: String,
    pub remote_display_path: String,
    pub stats: BackupExportStats,
}

pub fn suggested_backup_filename() -> String {
    Local::now().format(BACKUP_FILENAME_FORMAT).to_string()
}

pub fn now_iso8601() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 打包当前应用资源与各已添加游戏的 `_vnbox` 目录，并上传至 WebDAV 远端目录。
pub async fn upload_to_webdav(
    store: &Store,
    app_data_dir: &Path,
    client: &WebDavClient,
) -> CoreResult<WebDavUploadOutcome> {
    client.ensure_dir().await?;
    let filename = suggested_backup_filename();
    let stage = tempfile::tempdir().map_err(|e| format!("创建临时目录失败：{e}"))?;
    let local = stage.path().join(&filename);
    let stats = export_archive(store, app_data_dir, &local).await?;
    client.upload(&filename, &local).await?;
    Ok(WebDavUploadOutcome {
        filename,
        remote_display_path: client.remote_display_path(),
        stats,
    })
}

/// 下载指定云端备份并替换恢复；成功后保留 `current_sync` 中的 WebDAV 连接配置，
/// 避免旧备份中的空配置或过期密码覆盖当前连接。
pub async fn restore_from_webdav(
    store: Store,
    app_data_dir: &Path,
    client: &WebDavClient,
    filename: &str,
    current_sync: WebDavSyncSettings,
) -> RestoreOutcome {
    let download = async {
        let dir = tempfile::tempdir().map_err(|e| format!("创建临时目录失败：{e}"))?;
        let local = dir.path().join(filename);
        client.download(filename, &local).await?;
        Ok::<_, CoreError>((dir, local))
    };
    let (_dir, local) = match download.await {
        Ok(downloaded) => downloaded,
        Err(err) => {
            return RestoreOutcome {
                store: None,
                result: Err(err),
            };
        }
    };

    let outcome = restore_archive(store, app_data_dir, &local).await;
    if let (Some(store), Ok(_)) = (&outcome.store, &outcome.result) {
        let restored = app_settings::get_app_settings(store).await.ok();
        let merged = WebDavSyncSettings {
            last_exported_at: current_sync
                .last_exported_at
                .clone()
                .or_else(|| restored.and_then(|s| s.sync.last_exported_at)),
            last_synced_at: Some(now_iso8601()),
            ..current_sync
        };
        let _ = app_settings::save_sync_settings(store, merged).await;
    }
    outcome
}

/// 是否应触发自动云端备份：`startup` 仅在启动时触发，`daily` 在距上次同步满 24 小时后触发。
pub fn auto_sync_due(sync: &WebDavSyncSettings, is_startup: bool) -> bool {
    if !sync.enabled || WebDavClient::new(sync).is_err() {
        return false;
    }
    match sync.auto_sync_interval.trim() {
        "startup" => is_startup,
        "daily" => sync
            .last_synced_at
            .as_deref()
            .and_then(|raw| DateTime::parse_from_rfc3339(raw.trim()).ok())
            .is_none_or(|last| Utc::now().signed_duration_since(last) >= TimeDelta::hours(24)),
        _ => false,
    }
}
