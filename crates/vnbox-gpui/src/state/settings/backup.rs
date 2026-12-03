//! 设置 Store 中的备份相关操作：本地整包导出 / 恢复、WebDAV 云端同步与自动同步调度（业务逻辑位于 `vnbox_core::backup`）。

use std::path::PathBuf;
use std::time::Duration;

use gpui::{AppContext as _, Context, Task};
use vnbox_core::backup::{
    self, BackupExportStats, BackupRestoreStats, RemoteBackupEntry, RestoreOutcome, WebDavClient,
    WebDavUploadOutcome,
};

use super::{SettingsEvent, SettingsState};
use crate::gpui_tokio::Tokio;
use crate::services::AppServices;

const AUTO_SYNC_STARTUP_DELAY: Duration = Duration::from_secs(3);
const AUTO_SYNC_POLL_INTERVAL: Duration = Duration::from_secs(30 * 60);

impl SettingsState {
    fn webdav_client(&self) -> Result<WebDavClient, String> {
        WebDavClient::new(&self.settings.sync).map_err(|e| e.into_message())
    }

    /// 恢复完成后若连接池已更换（恢复成功或回滚重开），则挂载新连接池并刷新全部状态。
    /// 恢复生命周期由 `SettingsState` 自身托管：即便调用方丢弃返回 `Task`，也不会中途强杀目录替换或卡死 `restoring_backup`。
    fn finish_restore(
        &mut self,
        handle: tokio::task::JoinHandle<RestoreOutcome>,
        cx: &mut Context<Self>,
    ) -> Task<Result<BackupRestoreStats, String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self._restore_task = Some(cx.spawn(async move |this, cx| {
            let outcome = match handle.await {
                Ok(outcome) => outcome,
                Err(err) => {
                    let msg = format!("后台任务异常：{err}");
                    let _ = this.update(cx, |state, cx| {
                        state.restoring_backup = false;
                        state._restore_task = None;
                        state.changed(cx);
                    });
                    let _ = tx.send(Err(msg));
                    return;
                }
            };
            let has_new_store = outcome.store.is_some();
            if let Some(store) = outcome.store {
                cx.update(|cx| {
                    AppServices::set_store(cx, store);
                });
            }
            let _ = this.update(cx, |state, cx| {
                state.restoring_backup = false;
                state._restore_task = None;
                if has_new_store {
                    state.reload(SettingsEvent::BackupRestored, cx);
                } else {
                    state.changed(cx);
                }
            });
            let _ = tx.send(outcome.result.map_err(|e| e.into_message()));
        }));
        cx.background_spawn(async move {
            rx.await.unwrap_or_else(|_| Err("恢复任务已中断".into()))
        })
    }

    /// 将整个应用资源目录与已添加游戏下存在的 `_vnbox` 目录打包为 `.zip` 备份，导出成功后更新 `last_exported_at`。
    pub fn export_resources_backup(
        &mut self,
        dest: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<Result<BackupExportStats, String>> {
        if self.restoring_backup {
            return Task::ready(Err("正在恢复备份，请完成后再导出。".into()));
        }
        let svc = AppServices::get(cx).clone();
        let flush = self.writer.run(async { Ok(()) });
        let task = Tokio::run(cx, async move {
            let _ = flush.await;
            backup::export_archive(&svc.store, &svc.app_data_dir, &dest).await
        });
        cx.spawn(async move |this, cx| {
            let stats = task.await?;
            let _ = this.update(cx, |state, cx| {
                state.update_sync(
                    |sync| sync.last_exported_at = Some(backup::now_iso8601()),
                    cx,
                );
            });
            Ok(stats)
        })
    }

    /// 从备份压缩包解压并直接替换整个应用资源目录及各游戏 `_vnbox` 目录，成功后重新挂载数据库并刷新全部状态。
    pub fn restore_resources_backup(
        &mut self,
        archive_path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<Result<BackupRestoreStats, String>> {
        if self.is_backup_busy() {
            return Task::ready(Err("正在进行备份或恢复任务，请稍候。".into()));
        }
        self.restoring_backup = true;
        self.changed(cx);

        let svc = AppServices::get(cx).clone();
        let flush = self.writer.run(async { Ok(()) });
        let handle = Tokio::handle(cx).spawn(async move {
            let _ = flush.await;
            backup::restore_archive(svc.store, &svc.app_data_dir, &archive_path).await
        });
        self.finish_restore(handle, cx)
    }

    /// 测试 WebDAV 账号连接。
    pub fn test_webdav_connection(&self, cx: &Context<Self>) -> Task<Result<(), String>> {
        match self.webdav_client() {
            Ok(client) => Tokio::run(cx, async move { client.check_connection().await }),
            Err(err) => Task::ready(Err(err)),
        }
    }

    /// 启动后台自动同步协程（按配置处理「每次启动时」与「每日自动」备份）。
    pub(super) fn spawn_auto_sync_worker(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(AUTO_SYNC_STARTUP_DELAY)
                .await;
            let mut is_startup = true;
            loop {
                let task = this
                    .update(cx, |state, cx| {
                        (!state.is_backup_busy()
                            && backup::auto_sync_due(&state.settings.sync, is_startup))
                        .then(|| state.sync_backup_to_webdav(cx))
                    })
                    .ok()
                    .flatten();
                if let Some(task) = task
                    && let Err(err) = task.await
                {
                    eprintln!("自动备份至 WebDAV 失败：{err}");
                }
                is_startup = false;
                cx.background_executor()
                    .timer(AUTO_SYNC_POLL_INTERVAL)
                    .await;
            }
        })
    }

    /// 打包当前应用资源与各已添加游戏的 `_vnbox` 目录，并上传至 WebDAV 远端目录。
    pub fn sync_backup_to_webdav(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Task<Result<WebDavUploadOutcome, String>> {
        if self.restoring_backup {
            return Task::ready(Err("正在恢复备份，请完成后再上传。".into()));
        }
        if self.syncing_webdav {
            return Task::ready(Err("正在备份到云端，请稍候。".into()));
        }
        let client = match self.webdav_client() {
            Ok(client) => client,
            Err(err) => return Task::ready(Err(err)),
        };
        self.syncing_webdav = true;
        self.changed(cx);

        let svc = AppServices::get(cx).clone();
        let flush = self.writer.run(async { Ok(()) });
        let handle = Tokio::handle(cx).spawn(async move {
            let _ = flush.await;
            backup::upload_to_webdav(&svc.store, &svc.app_data_dir, &client)
                .await
                .map_err(|err| err.into_message())
        });
        let (tx, rx) = tokio::sync::oneshot::channel();
        self._sync_task = Some(cx.spawn(async move |this, cx| {
            let outcome = match handle.await {
                Ok(res) => res,
                Err(err) => Err(format!("后台任务异常：{err}")),
            };
            let _ = this.update(cx, |state, cx| {
                state.syncing_webdav = false;
                state._sync_task = None;
                if outcome.is_ok() {
                    state.update_sync(|sync| sync.last_synced_at = Some(backup::now_iso8601()), cx);
                } else {
                    state.changed(cx);
                }
            });
            let _ = tx.send(outcome);
        }));
        cx.background_spawn(async move {
            rx.await.unwrap_or_else(|_| Err("同步任务已中断".into()))
        })
    }

    /// 查询 WebDAV 远端目录中的历史备份列表（按时间由新到旧排序）。
    pub fn list_webdav_backups(
        &self,
        cx: &Context<Self>,
    ) -> Task<Result<Vec<RemoteBackupEntry>, String>> {
        match self.webdav_client() {
            Ok(client) => Tokio::run(cx, async move { client.list_backups().await }),
            Err(err) => Task::ready(Err(err)),
        }
    }

    /// 从 WebDAV 下载指定备份包并替换恢复本地应用资源与各游戏 `_vnbox` 目录，同时保留当前 WebDAV 连接配置。
    pub fn restore_backup_from_webdav(
        &mut self,
        filename: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<BackupRestoreStats, String>> {
        if self.is_backup_busy() {
            return Task::ready(Err("正在进行备份或恢复任务，请完成后再恢复。".into()));
        }
        let client = match self.webdav_client() {
            Ok(client) => client,
            Err(err) => return Task::ready(Err(err)),
        };
        self.restoring_backup = true;
        self.changed(cx);

        let current_sync = self.settings.sync.clone();
        let svc = AppServices::get(cx).clone();
        let flush = self.writer.run(async { Ok(()) });
        let handle = Tokio::handle(cx).spawn(async move {
            let _ = flush.await;
            backup::restore_from_webdav(
                svc.store,
                &svc.app_data_dir,
                &client,
                &filename,
                current_sync,
            )
            .await
        });
        self.finish_restore(handle, cx)
    }

    /// 删除 WebDAV 远端目录中的指定备份包。
    pub fn delete_webdav_backup(
        &self,
        filename: String,
        cx: &Context<Self>,
    ) -> Task<Result<(), String>> {
        match self.webdav_client() {
            Ok(client) => Tokio::run(cx, async move { client.delete(&filename).await }),
            Err(err) => Task::ready(Err(err)),
        }
    }
}
