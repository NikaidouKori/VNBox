use std::path::PathBuf;

use crate::ui::input::InputState;
use gpui::{
    App, Context, Div, Entity, FontWeight, Render, SharedString, Subscription, Task, Window, div,
    prelude::*, px,
};
use gpui_kit::assets::IconName;

use vnbox_core::backup::{
    BackupExportStats, BackupRestoreStats, DEFAULT_REMOTE_PATH, RemoteBackupEntry,
    WebDavUploadOutcome, suggested_backup_filename,
};

use super::bound_input::BoundInput;
use crate::services::AppServices;
use crate::state::settings::SettingsState;
use crate::ui::settings::{
    BadgeTone, Dropdown, Feedback, InlineIconTone, LiquidToggle, PillActionState, PopoverItem,
    SettingsActionRow, SettingsGroup, badge, inline_icon_button, inline_input, pill_action,
    settings_row,
};
use crate::ui::surfaces::empty_state_compact;
use crate::ui::theme::Palette;
use crate::utils::{format_bytes, format_short_datetime, pick_file};

fn sync_interval_items() -> Vec<PopoverItem> {
    vec![
        PopoverItem::new("manual", "手动").described("仅在手动点击时备份"),
        PopoverItem::new("startup", "每次启动时").described("打开软件时自动备份一次"),
        PopoverItem::new("daily", "每日自动").described("每隔 24 小时自动备份一次"),
    ]
}

/// 云端备份列表的行内待确认操作（恢复与删除互斥，同一时刻仅允许一项处于确认态）。
#[derive(Clone, Debug, PartialEq, Eq)]
enum RemoteConfirm {
    Restore(String),
    Delete(String),
}

impl RemoteConfirm {
    fn is_for(&self, filename: &str) -> bool {
        match self {
            Self::Restore(name) | Self::Delete(name) => name == filename,
        }
    }
}

pub struct BackupSyncSection {
    settings: Entity<SettingsState>,
    server_url: BoundInput<InputState>,
    username: BoundInput<InputState>,
    password: BoundInput<InputState>,
    remote_path: BoundInput<InputState>,
    testing_webdav: bool,
    loading_remote: bool,
    remote_loaded: bool,
    remote_backups: Vec<RemoteBackupEntry>,
    confirm_remote_action: Option<RemoteConfirm>,
    confirm_local_restore: Option<PathBuf>,
    restoring_remote: Option<String>,
    deleting_remote: Option<String>,
    exporting_backup: bool,
    restoring_backup: bool,
    webdav_feedback: Option<Feedback>,
    remote_feedback: Option<Feedback>,
    db_feedback: Option<Feedback>,
    remote_list_task: Option<Task<()>>,
    _settings_sub: Subscription,
}

impl BackupSyncSection {
    pub fn new(
        settings: Entity<SettingsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server_url = BoundInput::new(
            &settings,
            |s: InputState| s.placeholder("https://dav.jianguoyun.com/dav/"),
            |s| &s.settings.sync.server_url,
            |s, v, cx| s.update_sync(|sy| sy.server_url = v, cx),
            window,
            cx,
        );
        let username = BoundInput::new(
            &settings,
            |s: InputState| s.placeholder("name@example.com"),
            |s| &s.settings.sync.username,
            |s, v, cx| s.update_sync(|sy| sy.username = v, cx),
            window,
            cx,
        );
        let password = BoundInput::new(
            &settings,
            |s: InputState| s.masked(true).placeholder("必填"),
            |s| &s.settings.sync.password,
            |s, v, cx| s.update_sync(|sy| sy.password = v, cx),
            window,
            cx,
        );
        let remote_path = BoundInput::new(
            &settings,
            |s: InputState| s.placeholder(DEFAULT_REMOTE_PATH),
            |s| &s.settings.sync.remote_path,
            |s, v, cx| s.update_sync(|sy| sy.remote_path = v, cx),
            window,
            cx,
        );
        let settings_sub = cx.observe(&settings, |_, _, cx| cx.notify());

        Self {
            settings,
            server_url,
            username,
            password,
            remote_path,
            testing_webdav: false,
            loading_remote: false,
            remote_loaded: false,
            remote_backups: Vec::new(),
            confirm_remote_action: None,
            confirm_local_restore: None,
            restoring_remote: None,
            deleting_remote: None,
            exporting_backup: false,
            restoring_backup: false,
            webdav_feedback: None,
            remote_feedback: None,
            db_feedback: None,
            remote_list_task: None,
            _settings_sub: settings_sub,
        }
    }

    /// 取消行内待确认操作，返回是否有状态被重置。
    pub fn close_popovers(&mut self, cx: &mut Context<Self>) -> bool {
        let cleared = self.confirm_remote_action.take().is_some()
            | self.confirm_local_restore.take().is_some();
        if cleared {
            cx.notify();
        }
        cleared
    }

    fn is_transfer_busy(&self, cx: &App) -> bool {
        self.settings.read(cx).is_backup_busy()
            || self.exporting_backup
            || self.restoring_backup
            || self.restoring_remote.is_some()
            || self.deleting_remote.is_some()
    }

    fn set_webdav_feedback(&mut self, feedback: Feedback, cx: &mut Context<Self>) {
        self.webdav_feedback = Some(feedback);
        cx.notify();
    }

    fn set_remote_feedback(&mut self, feedback: Feedback, cx: &mut Context<Self>) {
        self.remote_feedback = Some(feedback);
        cx.notify();
    }

    fn set_db_feedback(&mut self, feedback: Feedback, cx: &mut Context<Self>) {
        self.db_feedback = Some(feedback);
        cx.notify();
    }

    fn test_webdav(&mut self, cx: &mut Context<Self>) {
        if self.testing_webdav {
            return;
        }
        let raw_url = self
            .settings
            .read(cx)
            .settings
            .sync
            .server_url
            .trim()
            .to_string();
        let host = url::Url::parse(&raw_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or(raw_url);
        self.testing_webdav = true;
        self.webdav_feedback = None;
        cx.notify();

        let task = self
            .settings
            .update(cx, |s, cx| s.test_webdav_connection(cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.testing_webdav = false;
                let feedback = match result {
                    Ok(()) => Feedback::success(format!("连接成功（{host}）。")),
                    Err(err) => Feedback::error(err),
                };
                state.set_webdav_feedback(feedback, cx);
            });
        })
        .detach();
    }

    fn trigger_sync(&mut self, cx: &mut Context<Self>) {
        if self.is_transfer_busy(cx) {
            return;
        }
        self.confirm_remote_action = None;
        self.webdav_feedback = None;
        cx.notify();

        let task = self
            .settings
            .update(cx, |s, cx| s.sync_backup_to_webdav(cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let should_refresh = result.is_ok();
            let _ = this.update(cx, |state, cx| {
                let feedback = match result {
                    Ok(outcome) => Feedback::success(format_upload_summary(&outcome)),
                    Err(err) => Feedback::error(err),
                };
                state.set_webdav_feedback(feedback, cx);
                if should_refresh && state.remote_loaded {
                    state.fetch_remote_list(true, cx);
                }
            });
        })
        .detach();
    }

    fn fetch_remote_list(&mut self, silent_feedback: bool, cx: &mut Context<Self>) {
        if self.loading_remote {
            return;
        }
        self.loading_remote = true;
        self.confirm_remote_action = None;
        if !silent_feedback {
            self.remote_feedback = None;
            self.webdav_feedback = None;
        }
        cx.notify();

        let task = self.settings.update(cx, |s, cx| s.list_webdav_backups(cx));
        self.remote_list_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.loading_remote = false;
                state.remote_list_task = None;
                match result {
                    Ok(list) => {
                        let count = list.len();
                        state.remote_backups = list;
                        state.remote_loaded = true;
                        if !silent_feedback {
                            let msg = if count == 0 {
                                "云端文件夹中暂无备份。".to_string()
                            } else {
                                format!("已找到 {count} 份云端备份。")
                            };
                            state.set_webdav_feedback(Feedback::info(msg), cx);
                        } else {
                            cx.notify();
                        }
                    }
                    Err(err) => {
                        state.set_webdav_feedback(Feedback::error(err), cx);
                    }
                }
            });
        }));
    }

    fn cancel_remote_list_fetch(&mut self) {
        self.remote_list_task = None;
        self.loading_remote = false;
    }

    fn restore_from_remote(&mut self, filename: String, cx: &mut Context<Self>) {
        if self.is_transfer_busy(cx) {
            return;
        }
        self.cancel_remote_list_fetch();
        self.confirm_remote_action = None;
        self.restoring_remote = Some(filename.clone());
        self.remote_feedback = None;
        cx.notify();

        let target_name = filename.clone();
        let task = self
            .settings
            .update(cx, |s, cx| s.restore_backup_from_webdav(filename, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.restoring_remote = None;
                let feedback = match result {
                    Ok(stats) => Feedback::success(format_restore_summary(
                        &format!("已从云端备份 {target_name} 恢复"),
                        stats,
                    )),
                    Err(err) => Feedback::error(err),
                };
                state.set_remote_feedback(feedback, cx);
            });
        })
        .detach();
    }

    fn delete_remote(&mut self, filename: String, cx: &mut Context<Self>) {
        if self.is_transfer_busy(cx) {
            return;
        }
        self.cancel_remote_list_fetch();
        self.confirm_remote_action = None;
        self.deleting_remote = Some(filename.clone());
        self.remote_feedback = None;
        cx.notify();

        let target_name = filename.clone();
        let task = self
            .settings
            .update(cx, |s, cx| s.delete_webdav_backup(filename, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.deleting_remote = None;
                match result {
                    Ok(()) => {
                        state
                            .remote_backups
                            .retain(|entry| entry.filename != target_name);
                        state.set_remote_feedback(
                            Feedback::info(format!("已删除云端备份 {target_name}。")),
                            cx,
                        );
                    }
                    Err(err) => state.set_remote_feedback(Feedback::error(err), cx),
                }
            });
        })
        .detach();
    }

    fn export_backup(&mut self, cx: &mut Context<Self>) {
        if self.is_transfer_busy(cx) {
            return;
        }
        let file_name = suggested_backup_filename();
        let prompt_dir = std::env::var("USERPROFILE")
            .map(|p| std::path::PathBuf::from(p).join("Desktop"))
            .ok()
            .filter(|p| p.is_dir())
            .or_else(|| {
                let base = AppServices::get(cx).app_data_dir.clone();
                base.is_dir().then_some(base)
            })
            .unwrap_or_else(std::env::temp_dir);
        let picked = cx.prompt_for_new_path(&prompt_dir, Some(&file_name));

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest))) = picked.await else {
                return;
            };
            let dest_name = dest
                .file_name()
                .and_then(|s| s.to_str())
                .map_or(file_name, str::to_string);
            let Ok(Some(export_task)) = this.update(cx, |state, cx| {
                if state.is_transfer_busy(cx) {
                    return None;
                }
                state.exporting_backup = true;
                state.db_feedback = None;
                cx.notify();
                Some(
                    state
                        .settings
                        .update(cx, |s, cx| s.export_resources_backup(dest, cx)),
                )
            }) else {
                return;
            };
            let result = export_task.await;
            let _ = this.update(cx, |state, cx| {
                state.exporting_backup = false;
                let feedback = match result {
                    Ok(stats) => Feedback::success(format_export_summary(&dest_name, stats)),
                    Err(err) => Feedback::error(err),
                };
                state.set_db_feedback(feedback, cx);
            });
        })
        .detach();
    }

    fn restore_backup(&mut self, cx: &mut Context<Self>) {
        if self.is_transfer_busy(cx) {
            return;
        }
        let picked = pick_file(cx, "选择备份文件");
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else { return };
            let _ = this.update(cx, |state, cx| {
                if state.is_transfer_busy(cx) {
                    return;
                }
                state.confirm_local_restore = Some(path);
                state.db_feedback = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_restore_local(&mut self, cx: &mut Context<Self>) {
        if self.is_transfer_busy(cx) {
            return;
        }
        let Some(path) = self.confirm_local_restore.take() else {
            return;
        };
        self.confirm_remote_action = None;
        self.restoring_backup = true;
        self.db_feedback = None;
        cx.notify();

        let restore_task = self
            .settings
            .update(cx, |s, cx| s.restore_resources_backup(path, cx));
        cx.spawn(async move |this, cx| {
            let result = restore_task.await;
            let _ = this.update(cx, |state, cx| {
                state.restoring_backup = false;
                let feedback = match result {
                    Ok(stats) => Feedback::success(format_restore_summary("备份已恢复", stats)),
                    Err(err) => Feedback::error(err),
                };
                state.set_db_feedback(feedback, cx);
            });
        })
        .detach();
    }

    fn render_remote_entry(
        &self,
        ix: usize,
        entry: &RemoteBackupEntry,
        busy: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let filename = entry.filename.clone();
        let confirming = self
            .confirm_remote_action
            .as_ref()
            .filter(|action| action.is_for(&entry.filename));
        let is_restoring_this = self.restoring_remote.as_deref() == Some(entry.filename.as_str());
        let is_deleting_this = self.deleting_remote.as_deref() == Some(entry.filename.as_str());

        let title = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .truncate()
                    .font_family("Consolas")
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.ink)
                    .child(entry.filename.clone()),
            )
            .when(ix == 0, |el| el.child(badge("最新", BadgeTone::Accent, p)));

        let time_text = format_short_datetime(entry.modified_at.map(|t| t.to_rfc3339()).as_deref());
        let size_text = entry.size_bytes.and_then(format_bytes);
        let details = div()
            .mt(px(2.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(6.))
            .text_size(px(11.5))
            .text_color(p.ink_tertiary)
            .child(div().font_family("Consolas").child(time_text))
            .children(size_text.map(|size| {
                div()
                    .flex()
                    .gap(px(6.))
                    .child("·")
                    .child(div().font_family("Consolas").child(size))
            }));

        let actions = if let Some(confirm) = confirming.filter(|_| !busy) {
            let is_delete = matches!(confirm, RemoteConfirm::Delete(_));
            let (cancel_id, confirm_id, confirm_label) = if is_delete {
                ("remote-cancel-delete", "remote-confirm-delete", "确认删除")
            } else {
                (
                    "remote-cancel-restore",
                    "remote-confirm-restore",
                    "确认恢复",
                )
            };
            let confirm_name = filename.clone();
            let (ink, danger_bg, danger_hover) = (p.ink, p.apple_red, p.apple_red.opacity(0.88));
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id((cancel_id, ix))
                        .px_2()
                        .py_1()
                        .rounded_lg()
                        .cursor_pointer()
                        .text_size(px(13.))
                        .text_color(p.ink_secondary)
                        .hover(move |s| s.text_color(ink))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_remote_action = None;
                            cx.notify();
                        }))
                        .child("取消"),
                )
                .child(
                    div()
                        .id((confirm_id, ix))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded_full()
                        .bg(danger_bg)
                        .px_3()
                        .py(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .hover(move |s| s.bg(danger_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if is_delete {
                                this.delete_remote(confirm_name.clone(), cx);
                            } else {
                                this.restore_from_remote(confirm_name.clone(), cx);
                            }
                        }))
                        .child(confirm_label),
                )
        } else {
            let delete_name = filename.clone();
            let ask_name = filename;
            let delete_btn = inline_icon_button(
                ("remote-del", ix),
                if is_deleting_this {
                    IconName::LoaderCircle
                } else {
                    IconName::Trash
                },
                14.,
                InlineIconTone::Danger,
                p,
            );
            let delete_btn = if busy {
                delete_btn.opacity(0.45).cursor_not_allowed()
            } else {
                delete_btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.confirm_remote_action = Some(RemoteConfirm::Delete(delete_name.clone()));
                    cx.notify();
                }))
            };

            let (label, icon, pill_state) = if is_restoring_this {
                ("恢复中...", None, PillActionState::Busy)
            } else if busy {
                ("恢复", Some(IconName::ArrowDown), PillActionState::Busy)
            } else {
                ("恢复", Some(IconName::ArrowDown), PillActionState::Primary)
            };
            let restore_btn = pill_action(("remote-restore", ix), label, icon, pill_state, p);
            let restore_btn = if busy {
                restore_btn
            } else {
                restore_btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.confirm_remote_action = Some(RemoteConfirm::Restore(ask_name.clone()));
                    cx.notify();
                }))
            };

            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child(delete_btn)
                .child(restore_btn)
        };

        div()
            .flex()
            .min_h(px(60.))
            .items_center()
            .justify_between()
            .gap_3()
            .px_5()
            .py_3()
            .child(div().min_w_0().flex_1().child(title).child(details))
            .child(actions)
    }

    fn render_remote_backups_group(&self, busy: bool, p: &Palette, cx: &Context<Self>) -> Div {
        let rows: Vec<Div> = if self.remote_backups.is_empty() {
            vec![empty_state_compact("云端暂无备份", p)]
        } else {
            self.remote_backups
                .iter()
                .enumerate()
                .map(|(ix, entry)| self.render_remote_entry(ix, entry, busy, p, cx))
                .collect()
        };

        SettingsGroup::new()
            .title("云端备份")
            .header_right(format!("共 {} 份", self.remote_backups.len()))
            .feedback(self.remote_feedback.as_ref())
            .footer("恢复后会覆盖当前游戏库数据与设置，并还原已安装游戏的专属资料。")
            .rows(rows)
            .row(
                SettingsActionRow::new("collapse-remote-backups", "收起列表")
                    .disabled(busy)
                    .build(p)
                    .when(!busy, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_remote_list_fetch();
                            this.remote_loaded = false;
                            this.confirm_remote_action = None;
                            this.remote_feedback = None;
                            cx.notify();
                        }))
                    }),
            )
            .build(p)
    }
}

fn format_export_summary(dest_name: &str, stats: BackupExportStats) -> String {
    let size_part = format_bytes(i64::try_from(stats.archive_size_bytes).unwrap_or(i64::MAX))
        .map(|s| format!("，大小 {s}"))
        .unwrap_or_default();
    if stats.game_vnbox_count > 0 {
        format!(
            "已导出备份 {dest_name}（含 {} 个游戏的专属资料{size_part}）。",
            stats.game_vnbox_count
        )
    } else {
        format!("已导出备份 {dest_name}{size_part}。")
    }
}

fn format_upload_summary(outcome: &WebDavUploadOutcome) -> String {
    let size_part =
        format_bytes(i64::try_from(outcome.stats.archive_size_bytes).unwrap_or(i64::MAX))
            .map(|s| format!(" · {s}"))
            .unwrap_or_default();
    if outcome.stats.game_vnbox_count > 0 {
        format!(
            "已上传 {} 至 {}{}（含 {} 个游戏的专属资料）。",
            outcome.filename,
            outcome.remote_display_path,
            size_part,
            outcome.stats.game_vnbox_count
        )
    } else {
        format!(
            "已上传 {} 至 {}{}。",
            outcome.filename, outcome.remote_display_path, size_part
        )
    }
}

fn format_restore_summary(prefix: &str, stats: BackupRestoreStats) -> String {
    match (stats.restored_vnbox_count, stats.skipped_missing_games) {
        (0, 0) => format!("{prefix}，游戏库与设置已更新。"),
        (restored, 0) => format!("{prefix}，并还原了 {restored} 个游戏的专属资料。"),
        (0, skipped) => {
            format!("{prefix}（已跳过 {skipped} 个本机未安装的游戏）。")
        }
        (restored, skipped) => format!(
            "{prefix}，已还原 {restored} 个游戏的专属资料（跳过 {skipped} 个本机未安装的游戏）。"
        ),
    }
}

impl Render for BackupSyncSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let (sync, syncing_webdav) = {
            let state = self.settings.read(cx);
            (state.settings.sync.clone(), state.syncing_webdav)
        };
        let busy = self.is_transfer_busy(cx);

        let input_row = |title: &'static str, field: &Entity<InputState>, mono, masked| {
            settings_row(title, None, inline_input(field, mono, masked, &p), &p)
        };

        let webdav_group = SettingsGroup::new()
            .title("云端同步")
            .footer("支持坚果云、Nextcloud、OpenList 等网盘，建议使用网盘提供的应用专用密码。")
            .row(settings_row(
                "开启云端同步",
                None,
                LiquidToggle::new("toggle-webdav", sync.enabled).on_change(cx.listener(
                    |this, &next, _, cx| {
                        this.settings
                            .update(cx, |s, cx| s.update_sync(|sy| sy.enabled = next, cx));
                    },
                )),
                &p,
            ))
            .row(input_row("网盘地址", &self.server_url.field, true, false))
            .row(input_row("账号", &self.username.field, false, false))
            .row(input_row("应用密码", &self.password.field, true, true))
            .row(input_row(
                "云端文件夹",
                &self.remote_path.field,
                true,
                false,
            ))
            .row(settings_row(
                "自动备份",
                None,
                Dropdown::new(
                    "sync-interval-dropdown",
                    sync_interval_items(),
                    sync.auto_sync_interval.clone(),
                )
                .on_change(cx.listener(|this, val: &SharedString, _, cx| {
                    let next = val.to_string();
                    this.settings.update(cx, |s, cx| {
                        s.update_sync(|sy| sy.auto_sync_interval = next, cx)
                    });
                })),
                &p,
            ))
            .build(&p);

        let sync_actions_group = SettingsGroup::new()
            .feedback(self.webdav_feedback.as_ref())
            .row(
                SettingsActionRow::new("test-webdav", "测试连接")
                    .loading(self.testing_webdav)
                    .build(&p)
                    .on_click(cx.listener(|this, _, _, cx| this.test_webdav(cx))),
            )
            .row(
                SettingsActionRow::new(
                    "trigger-sync",
                    if syncing_webdav {
                        "正在上传备份..."
                    } else {
                        "立即备份到云端"
                    },
                )
                .loading(syncing_webdav)
                .disabled(busy && !syncing_webdav)
                .trailing(format!(
                    "上次备份：{}",
                    format_short_datetime(sync.last_synced_at.as_deref())
                ))
                .build(&p)
                .when(!busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| this.trigger_sync(cx)))
                }),
            )
            .row({
                let mut row = SettingsActionRow::new(
                    "list-webdav-backups",
                    if self.loading_remote {
                        "正在获取云端备份..."
                    } else if self.remote_loaded {
                        "刷新云端备份"
                    } else {
                        "查看云端备份..."
                    },
                )
                .loading(self.loading_remote)
                .disabled(busy);
                if self.remote_loaded && !self.loading_remote {
                    row = row.trailing(format!("{} 份备份", self.remote_backups.len()));
                }
                row.build(&p).when(!busy && !self.loading_remote, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| this.fetch_remote_list(false, cx)))
                })
            })
            .build(&p);

        let backup_group = SettingsGroup::new()
            .title("本地备份")
            .footer(
                "备份包含游戏库记录、设置、自定义图片与各游戏的专属资料，恢复时会覆盖当前数据。",
            )
            .feedback(self.db_feedback.as_ref())
            .row(
                SettingsActionRow::new(
                    "export-db",
                    if self.exporting_backup {
                        "正在导出备份..."
                    } else {
                        "导出本地备份..."
                    },
                )
                .loading(self.exporting_backup)
                .disabled(busy && !self.exporting_backup)
                .trailing(format!(
                    "上次导出：{}",
                    format_short_datetime(sync.last_exported_at.as_deref())
                ))
                .build(&p)
                .when(!busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| this.export_backup(cx)))
                }),
            )
            .row(div().child(
                if let Some(pending_path) = self.confirm_local_restore.as_ref().filter(|_| !busy) {
                    let file_name = pending_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| pending_path.to_string_lossy().into_owned());
                    let (ink, danger_bg, danger_hover) =
                        (p.ink, p.apple_red, p.apple_red.opacity(0.88));
                    div()
                        .flex()
                        .min_h(px(56.))
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_5()
                        .py_3()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.apple_red)
                                        .child("确认覆盖当前数据并恢复？"),
                                )
                                .child(
                                    div()
                                        .mt(px(2.))
                                        .truncate()
                                        .font_family("Consolas")
                                        .text_size(px(12.))
                                        .text_color(p.ink_secondary)
                                        .child(file_name),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id("local-cancel-restore")
                                        .px_2()
                                        .py_1()
                                        .rounded_lg()
                                        .cursor_pointer()
                                        .text_size(px(13.))
                                        .text_color(p.ink_secondary)
                                        .hover(move |s| s.text_color(ink))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_local_restore = None;
                                            cx.notify();
                                        }))
                                        .child("取消"),
                                )
                                .child(
                                    div()
                                        .id("local-confirm-restore")
                                        .flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .rounded_full()
                                        .bg(danger_bg)
                                        .px_3()
                                        .py(px(6.))
                                        .cursor_pointer()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(gpui::white())
                                        .hover(move |s| s.bg(danger_hover))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_restore_local(cx);
                                        }))
                                        .child("确认恢复"),
                                ),
                        )
                        .into_any_element()
                } else {
                    SettingsActionRow::new(
                        "import-db",
                        if self.restoring_backup {
                            "正在恢复备份..."
                        } else {
                            "从本地备份恢复..."
                        },
                    )
                    .loading(self.restoring_backup)
                    .disabled(busy && !self.restoring_backup)
                    .build(&p)
                    .when(!busy, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.restore_backup(cx)))
                    })
                    .into_any_element()
                },
            ))
            .build(&p);

        div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(webdav_group)
            .child(sync_actions_group)
            .when(self.remote_loaded, |el| {
                el.child(self.render_remote_backups_group(busy, &p, cx))
            })
            .child(backup_group)
    }
}
