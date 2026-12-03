//! 本地托管数据库（VNDB 检索库、PotatoDBMapper 映射库）的 GPUI 状态与下载进度封装；
//! 下载、解压、校验与热重载逻辑全部位于 `vnbox_core::data_files`。

use gpui::{Context, Entity, Task};
use tokio::sync::mpsc;
use vnbox_core::data_files::{
    self, DatabaseSource, DatabaseStatus, DownloadProgress, DownloadStage, ManagedDatabase,
};

use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::settings::SettingsState;
use crate::ui::settings::Feedback;
use crate::utils::{format_bytes, format_unix_date};

pub struct DatabaseSlot {
    pub status: DatabaseStatus,
    pub downloading: bool,
    pub progress: Option<DownloadProgress>,
    pub feedback: Option<Feedback>,
    task: Option<Task<()>>,
}

fn format_bytes_u64(bytes: u64) -> Option<String> {
    format_bytes(bytes.min(i64::MAX as u64) as i64)
}

fn format_bytes_or_zero(bytes: u64) -> String {
    format_bytes_u64(bytes).unwrap_or_else(|| "0 B".to_string())
}

impl DatabaseSlot {
    fn new(
        db: ManagedDatabase,
        app_data_dir: &std::path::Path,
        resource_dir: Option<&std::path::Path>,
    ) -> Self {
        Self {
            status: data_files::status(db, Some(app_data_dir), resource_dir),
            downloading: false,
            progress: None,
            feedback: None,
            task: None,
        }
    }

    pub fn status_summary(&self) -> String {
        let mut parts = Vec::new();
        match self.status.source {
            DatabaseSource::Missing => return "未下载".to_string(),
            DatabaseSource::Bundled => parts.push("内置版本".to_string()),
            DatabaseSource::Downloaded => parts.push("已更新".to_string()),
        }
        if let Some(size) = self.status.size_bytes.and_then(format_bytes_u64) {
            parts.push(size);
        }
        if self.status.source == DatabaseSource::Downloaded
            && let Some(ts) = self.status.modified_at
        {
            parts.push(format_unix_date(Some(ts)));
        }
        parts.join(" · ")
    }

    pub fn progress_label(&self) -> Option<String> {
        let p = self.progress?;
        Some(match p.stage {
            DownloadStage::Connecting => "正在连接...".to_string(),
            DownloadStage::Downloading => {
                let done = format_bytes_or_zero(p.downloaded_bytes);
                match p.total_bytes.filter(|&t| t > 0) {
                    Some(total) => {
                        let total_str = format_bytes_or_zero(total);
                        let pct = ((p.downloaded_bytes as f64 / total as f64) * 100.0)
                            .clamp(0.0, 100.0) as u32;
                        format!("正在下载 {done} / {total_str} ({pct}%)")
                    }
                    None => format!("正在下载 {done}"),
                }
            }
            DownloadStage::Decompressing => "正在解压数据库...".to_string(),
            DownloadStage::Verifying => "正在校验数据库...".to_string(),
            DownloadStage::Replacing => "正在替换本地文件...".to_string(),
        })
    }
}

pub struct DataFilesState {
    settings: Entity<SettingsState>,
    vn_search: DatabaseSlot,
    vn_mapper: DatabaseSlot,
}

impl DataFilesState {
    pub fn new(settings: Entity<SettingsState>, cx: &mut Context<Self>) -> Self {
        let svc = AppServices::get(cx);
        let app_data_dir = svc.app_data_dir.clone();
        let resource_dir = svc.resource_dir.clone();
        Self {
            settings,
            vn_search: DatabaseSlot::new(
                ManagedDatabase::VnSearch,
                &app_data_dir,
                resource_dir.as_deref(),
            ),
            vn_mapper: DatabaseSlot::new(
                ManagedDatabase::VnMapper,
                &app_data_dir,
                resource_dir.as_deref(),
            ),
        }
    }

    pub fn slot(&self, db: ManagedDatabase) -> &DatabaseSlot {
        match db {
            ManagedDatabase::VnSearch => &self.vn_search,
            ManagedDatabase::VnMapper => &self.vn_mapper,
        }
    }

    /// 备份恢复后重新检查本地托管数据库文件状态（不打断正在进行的下载）。
    pub fn refresh_status(&mut self, cx: &mut Context<Self>) {
        let svc = AppServices::get(cx);
        let app_data_dir = svc.app_data_dir.clone();
        let resource_dir = svc.resource_dir.clone();
        if !self.vn_search.downloading {
            self.vn_search.status = data_files::status(
                ManagedDatabase::VnSearch,
                Some(&app_data_dir),
                resource_dir.as_deref(),
            );
        }
        if !self.vn_mapper.downloading {
            self.vn_mapper.status = data_files::status(
                ManagedDatabase::VnMapper,
                Some(&app_data_dir),
                resource_dir.as_deref(),
            );
        }
        cx.notify();
    }

    fn slot_mut(&mut self, db: ManagedDatabase) -> &mut DatabaseSlot {
        match db {
            ManagedDatabase::VnSearch => &mut self.vn_search,
            ManagedDatabase::VnMapper => &mut self.vn_mapper,
        }
    }

    pub fn start_update(&mut self, db: ManagedDatabase, cx: &mut Context<Self>) {
        if self.slot(db).downloading {
            return;
        }

        let proxy = self.settings.read(cx).proxy_url();
        let app_data_dir = AppServices::get(cx).app_data_dir.clone();
        let resource_dir = AppServices::get(cx).resource_dir.clone();

        let slot = self.slot_mut(db);
        slot.downloading = true;
        slot.progress = Some(DownloadProgress {
            stage: DownloadStage::Connecting,
            downloaded_bytes: 0,
            total_bytes: None,
        });
        slot.feedback = None;
        cx.notify();

        let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
        let worker = Tokio::spawn(cx, async move {
            data_files::download_or_update(db, app_data_dir, proxy, move |ev| {
                let _ = progress_tx.send(ev);
            })
            .await
        });

        let task = cx.spawn(async move |this, cx| {
            while let Some(ev) = progress_rx.recv().await {
                let updated = this.update(cx, |state, cx| {
                    state.slot_mut(db).progress = Some(ev);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }

            let result = worker
                .await
                .and_then(|res| res.map_err(|err| err.into_message()));
            let _ = this.update(cx, |state, cx| {
                let app_data_dir = AppServices::get(cx).app_data_dir.clone();
                let slot = state.slot_mut(db);
                slot.downloading = false;
                slot.progress = None;
                slot.task = None;
                match result {
                    Ok(status) => {
                        slot.status = status;
                        slot.feedback = Some(Feedback::success(format!(
                            "{}已更新并生效。",
                            db.display_name()
                        )));
                    }
                    Err(err) => {
                        slot.status =
                            data_files::status(db, Some(&app_data_dir), resource_dir.as_deref());
                        slot.feedback = Some(Feedback::error(err));
                    }
                }
                cx.notify();
            });
        });

        self.slot_mut(db).task = Some(task);
    }
}
