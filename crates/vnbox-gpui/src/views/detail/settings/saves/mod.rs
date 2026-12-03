//! 「存档管理」页：存档目录、备份策略与存档位切换。

mod rows;

use crate::ui::input::{InputEvent, InputState};
use gpui::{
    ClickEvent, Context, Div, Entity, IntoElement, Render, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use gpui_kit::assets::IconName;
use vnbox_core::save_finder::SaveDirCandidate;
use vnbox_core::services::save_finder::{
    ScanGameSaveInput, expand_windows_env_vars, scan_game_save_candidates,
};

use self::rows::{CandidateRow, SlotRow, slot_group};
use super::bound::BoundField;
use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::game_config::{GameConfigState, SaveSettings};
use crate::ui::settings::{
    Dropdown, Feedback, InlineIconTone, InlineNoteEditor, LiquidToggle, NoteEditState, PopoverItem,
    SettingsActionRow, SettingsGroup, inline_icon_button, inline_input, settings_row,
};
use crate::ui::surfaces::empty_state_compact;
use crate::ui::theme::Palette;
use crate::utils::{
    file_name_of, format_short_datetime, pick_file, pick_folder, strip_archive_extension,
    unix_to_iso,
};

fn auto_backup_items() -> Vec<PopoverItem> {
    vec![
        PopoverItem::new("on-exit", "退出游戏后（推荐）")
            .described("每次关闭游戏后自动备份当前存档"),
        PopoverItem::new("on-launch", "启动游戏前").described("每次启动前自动备份当前存档"),
        PopoverItem::new("manual", "仅手动备份").described("仅在手动点击备份时保存"),
    ]
}

fn max_backup_items() -> Vec<PopoverItem> {
    [
        ("5", "5 份"),
        ("10", "10 份"),
        ("20", "20 份"),
        ("50", "50 份"),
        ("99", "不限制"),
    ]
    .into_iter()
    .map(|(value, label)| PopoverItem::new(value, label))
    .collect()
}

fn normalize_path(raw: &str) -> String {
    raw.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// 依赖已指定存档路径的下方分组：未指定路径时半透明展示并屏蔽全部交互。
fn dependent_section(section: Div, enabled: bool) -> Div {
    if enabled {
        section
    } else {
        section
            .relative()
            .opacity(0.5)
            .child(div().absolute().inset_0().occlude().cursor_not_allowed())
    }
}

pub struct SavesSection {
    game_id: String,
    config: Entity<GameConfigState>,
    save_path: BoundField<InputState>,
    backup_name: Entity<InputState>,
    notes: NoteEditState,
    candidates: Vec<SaveDirCandidate>,
    scanning: bool,
    backing_up: bool,
    importing: bool,
    switching_slot: Option<String>,
    removing_slot: Option<String>,
    confirm_remove_slot: Option<String>,
    path_feedback: Option<Feedback>,
    backup_feedback: Option<Feedback>,
    switch_feedback: Option<Feedback>,
    _subscriptions: [Subscription; 2],
}

impl SavesSection {
    pub fn new(
        game_id: String,
        config: Entity<GameConfigState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let save_path = BoundField::new(
            &config,
            |s: InputState| s.placeholder("选择或输入存档文件夹位置"),
            |c| &c.saves.save_path,
            |c, v, cx| c.update_saves(|s| s.save_path = v, cx),
            window,
            cx,
        );
        let backup_name =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如：共通线分歧前（可选）"));
        let notes = NoteEditState::new(
            "添加存档备注...",
            |this: &mut Self| &mut this.notes,
            |this, slot_id, note, cx| {
                this.config
                    .update(cx, |c, cx| c.update_slot_note(&slot_id, note, cx));
            },
            window,
            cx,
        );
        let subscriptions = [
            cx.observe(&config, |this, config, cx| {
                if !config.read(cx).has_save_path() {
                    this.notes.cancel(cx);
                }
                cx.notify();
            }),
            cx.subscribe(&backup_name, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.manual_backup(cx);
                }
            }),
        ];
        Self {
            game_id,
            config,
            save_path,
            backup_name,
            notes,
            candidates: Vec::new(),
            scanning: false,
            backing_up: false,
            importing: false,
            switching_slot: None,
            removing_slot: None,
            confirm_remove_slot: None,
            path_feedback: None,
            backup_feedback: None,
            switch_feedback: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn cancel_note_edit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.confirm_remove_slot.take().is_some() {
            cx.notify();
            return true;
        }
        self.notes.cancel(cx)
    }

    fn is_save_op_busy(&self) -> bool {
        self.backing_up
            || self.importing
            || self.switching_slot.is_some()
            || self.removing_slot.is_some()
    }

    fn update_saves(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut SaveSettings)) {
        self.config.update(cx, |c, cx| c.update_saves(f, cx));
    }

    fn pick_save_folder(&mut self, cx: &mut Context<Self>) {
        let picked = pick_folder(cx, "选择存档文件夹");
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else { return };
            let path = path.to_string_lossy().into_owned();
            let _ = this.update(cx, |this, cx| {
                this.path_feedback = Some(Feedback::success(format!("已选择存档文件夹：{path}")));
                this.update_saves(cx, |s| s.save_path = path);
                cx.notify();
            });
        })
        .detach();
    }

    fn scan_candidates(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.path_feedback = None;
        cx.notify();

        let svc = AppServices::get(cx).clone();
        let input = ScanGameSaveInput {
            game_id: Some(self.game_id.clone()),
            title: None,
            original_title: None,
            developer: None,
            install_dir: None,
            exe_rel_path: None,
            engine: None,
            limit: Some(5),
        };
        let scan = Tokio::run(cx, async move {
            scan_game_save_candidates(&svc.store, svc.save_finder, svc.resource_dir, input).await
        });
        cx.spawn(async move |this, cx| {
            let result = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.scanning = false;
                match result {
                    Ok(found) if !found.is_empty() => {
                        this.path_feedback = Some(Feedback::info(format!(
                            "找到 {} 个可能的存档文件夹。",
                            found.len()
                        )));
                        this.candidates = found;
                    }
                    Ok(_) => {
                        this.path_feedback = Some(Feedback::warning(
                            "未找到已有存档，可先运行游戏生成存档后再查找，或手动选择存档文件夹。",
                        ));
                    }
                    Err(err) => {
                        this.path_feedback = Some(Feedback::error(format!(
                            "查找存档失败，请手动选择存档文件夹：{err}"
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_candidate(&mut self, path: String, cx: &mut Context<Self>) {
        self.path_feedback = Some(Feedback::success(format!("已选择存档文件夹：{path}")));
        self.update_saves(cx, |s| s.save_path = path);
        cx.notify();
    }

    fn open_directory(&mut self, path: &str, cx: &mut Context<Self>) {
        let expanded = expand_windows_env_vars(path);
        if expanded.is_dir() {
            cx.open_with_system(&expanded);
        } else {
            self.path_feedback = Some(Feedback::error(format!(
                "文件夹不存在：{}",
                expanded.display()
            )));
            cx.notify();
        }
    }

    fn manual_backup(&mut self, cx: &mut Context<Self>) {
        if self.is_save_op_busy() || !self.config.read(cx).has_save_path() {
            return;
        }
        self.confirm_remove_slot = None;
        self.backing_up = true;
        self.backup_feedback = None;
        cx.notify();

        let name = self.backup_name.read(cx).value().trim().to_string();
        let slot = self.config.update(cx, |c, cx| {
            let note = "手动备份".to_string();
            c.backup_current_save(&name, note, cx)
        });
        cx.spawn(async move |this, cx| {
            let result = slot.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.backing_up = false;
                this.backup_feedback = Some(match result {
                    Ok(slot) => {
                        this.backup_name
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        Feedback::success(format!("已备份存档「{}」。", slot.name))
                    }
                    Err(err) => Feedback::error(format!("备份失败：{err}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn import_save_file(&mut self, cx: &mut Context<Self>) {
        if self.is_save_op_busy() || !self.config.read(cx).has_save_path() {
            return;
        }
        let picked = pick_file(cx, "选择外部存档文件");
        let config = self.config.clone();
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else { return };
            let Ok(started) = this.update(cx, |this, cx| {
                if this.is_save_op_busy() || !this.config.read(cx).has_save_path() {
                    return false;
                }
                this.confirm_remove_slot = None;
                this.importing = true;
                this.backup_feedback = None;
                cx.notify();
                true
            }) else {
                return;
            };
            if !started {
                return;
            }
            let file_name = file_name_of(&path);
            let slot = config.update(cx, |c, cx| {
                c.import_save(
                    path,
                    &strip_archive_extension(&file_name),
                    format!("来自文件（{file_name}）"),
                    cx,
                )
            });
            let feedback = match slot.await {
                Ok(slot) => Feedback::success(format!("已导入存档「{}」。", slot.name)),
                Err(err) => Feedback::error(format!("导入存档失败：{err}")),
            };
            let _ = this.update(cx, |this, cx| {
                this.importing = false;
                this.backup_feedback = Some(feedback);
                cx.notify();
            });
        })
        .detach();
    }

    fn switch_slot(&mut self, slot_id: String, cx: &mut Context<Self>) {
        if self.is_save_op_busy() {
            return;
        }
        self.confirm_remove_slot = None;
        self.switching_slot = Some(slot_id.clone());
        self.switch_feedback = None;
        cx.notify();

        let switched = self.config.update(cx, |c, cx| c.switch_slot(slot_id, cx));
        cx.spawn(async move |this, cx| {
            let feedback = match switched.await {
                Ok(outcome) if outcome.safety_backup => Feedback::success(format!(
                    "已切换至存档「{}」，切换前的存档已自动备份。",
                    outcome.slot_name
                )),
                Ok(outcome) => {
                    Feedback::success(format!("已切换至存档「{}」。", outcome.slot_name))
                }
                Err(err) => Feedback::error(format!("切换存档失败：{err}")),
            };
            let _ = this.update(cx, |this, cx| {
                this.switching_slot = None;
                this.switch_feedback = Some(feedback);
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_slot(&mut self, slot_id: String, slot_name: String, cx: &mut Context<Self>) {
        if self.is_save_op_busy() {
            return;
        }
        self.confirm_remove_slot = None;
        self.removing_slot = Some(slot_id.clone());
        self.switch_feedback = None;
        cx.notify();

        let task = self.config.update(cx, |c, cx| c.remove_slot(slot_id, cx));
        cx.spawn(async move |this, cx| {
            let feedback = match task.await {
                Ok(()) => Feedback::info(format!("已删除存档「{slot_name}」。")),
                Err(err) => Feedback::error(format!("删除存档失败：{err}")),
            };
            let _ = this.update(cx, |this, cx| {
                this.removing_slot = None;
                this.switch_feedback = Some(feedback);
                cx.notify();
            });
        })
        .detach();
    }

    fn save_path_row(&self, p: &Palette, cx: &Context<Self>) -> Div {
        settings_row(
            "存档文件夹",
            None,
            div()
                .flex()
                .min_w_0()
                .flex_1()
                .items_center()
                .gap_2()
                .child(inline_input(&self.save_path.field, true, false, p))
                .child(
                    inline_icon_button(
                        "pick-save-dir",
                        IconName::FolderOpen,
                        14.,
                        InlineIconTone::Default,
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.pick_save_folder(cx))),
                ),
            p,
        )
    }
}

impl Render for SavesSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let (saves, slots, last_backup) = {
            let config = self.config.read(cx);
            (
                config.saves.clone(),
                config.slots.clone(),
                config.last_backup_at(),
            )
        };
        let has_save_path = !saves.save_path.trim().is_empty();
        let current_path = normalize_path(&saves.save_path);

        let candidate_rows: Vec<_> = self
            .candidates
            .iter()
            .enumerate()
            .map(|(ix, cand)| {
                let (select_path, open_path) = (cand.path.clone(), cand.path.clone());
                CandidateRow {
                    index: ix,
                    candidate: cand.clone(),
                    selected: current_path == normalize_path(&cand.path),
                    on_select: Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select_candidate(select_path.clone(), cx)
                    })),
                    on_open: Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_directory(&open_path, cx)
                    })),
                }
                .render(&p)
            })
            .collect();

        let mut path_group = SettingsGroup::new()
            .title("存档位置")
            .feedback(self.path_feedback.as_ref());
        if !has_save_path {
            path_group =
                path_group.footer("请先选择或查找存档文件夹，以启用下方的备份与切换功能。");
        }
        path_group = path_group
            .row(self.save_path_row(&p, cx))
            .row({
                let mut row = SettingsActionRow::new(
                    "scan-save-dirs",
                    if self.scanning {
                        "正在查找存档..."
                    } else {
                        "自动查找存档"
                    },
                )
                .loading(self.scanning);
                if !self.candidates.is_empty() {
                    row = row.trailing("重新查找");
                }
                row.build(&p)
                    .on_click(cx.listener(|this, _, _, cx| this.scan_candidates(cx)))
            })
            .rows(candidate_rows);
        if !self.candidates.is_empty() {
            path_group = path_group.row(
                SettingsActionRow::new(
                    "collapse-candidates",
                    format!("收起结果 ({})", self.candidates.len()),
                )
                .build(&p)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.candidates.clear();
                    cx.notify();
                })),
            );
        }
        let path_group = path_group.build(&p);

        let save_op_busy = self.is_save_op_busy();
        let backup_group = dependent_section(
            SettingsGroup::new()
                .title("存档备份")
                .feedback(self.backup_feedback.as_ref())
                .footer("超出保留上限时，仅清理最早的自动备份，不会影响手动备份。")
                .row(settings_row(
                    "自动备份时机",
                    None,
                    Dropdown::new(
                        "save-auto-backup",
                        auto_backup_items(),
                        saves.auto_backup.clone(),
                    )
                    .on_change(cx.listener(
                        |this, value: &SharedString, _, cx| {
                            this.update_saves(cx, |s| s.auto_backup = value.to_string());
                        },
                    )),
                    &p,
                ))
                .row(settings_row(
                    "最大保留份数",
                    None,
                    Dropdown::new(
                        "save-max-backups",
                        max_backup_items(),
                        saves.max_backups.to_string(),
                    )
                    .on_change(cx.listener(
                        |this, value: &SharedString, _, cx| {
                            if let Ok(count) = value.parse() {
                                this.update_saves(cx, |s| s.max_backups = count);
                            }
                        },
                    )),
                    &p,
                ))
                .row(settings_row(
                    "备份名称",
                    None,
                    inline_input(&self.backup_name, false, false, &p),
                    &p,
                ))
                .row(
                    SettingsActionRow::new(
                        "manual-backup",
                        if self.backing_up {
                            "正在备份当前存档..."
                        } else {
                            "立即备份当前存档"
                        },
                    )
                    .loading(self.backing_up)
                    .disabled(save_op_busy && !self.backing_up)
                    .trailing(format!(
                        "上次备份：{}",
                        format_short_datetime(last_backup.map(unix_to_iso).as_deref())
                    ))
                    .build(&p)
                    .when(!save_op_busy, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.manual_backup(cx)))
                    }),
                )
                .row(
                    SettingsActionRow::new(
                        "import-save-file",
                        if self.importing {
                            "正在导入存档..."
                        } else {
                            "导入外部存档..."
                        },
                    )
                    .loading(self.importing)
                    .disabled(save_op_busy && !self.importing)
                    .build(&p)
                    .when(!save_op_busy, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.import_save_file(cx)))
                    }),
                )
                .build(&p),
            has_save_path,
        );

        let slot_rows: Vec<_> = slots
            .iter()
            .enumerate()
            .map(|(ix, slot)| {
                let (switch_id, ask_remove_id, confirm_remove_id) =
                    (slot.id.clone(), slot.id.clone(), slot.id.clone());
                let remove_name = slot.name.clone();
                let (begin_id, begin_note) = (slot.id.clone(), slot.note.clone());
                let switching_this = self.switching_slot.as_deref() == Some(slot.id.as_str());
                let removing_this = self.removing_slot.as_deref() == Some(slot.id.as_str());
                let confirming_remove =
                    self.confirm_remove_slot.as_deref() == Some(slot.id.as_str());
                SlotRow {
                    index: ix,
                    slot: slot.clone(),
                    switching: switching_this,
                    removing: removing_this,
                    confirming_remove,
                    disabled: save_op_busy,
                    note: InlineNoteEditor::new(
                        ("slot-note", ix),
                        slot_group(ix),
                        slot.note.clone(),
                        self.notes.input_for(&slot.id),
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.notes.begin(begin_id.clone(), &begin_note, window, cx);
                        }),
                    ),
                    on_switch: Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.switch_slot(switch_id.clone(), cx)
                    })),
                    on_request_remove: Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.confirm_remove_slot = Some(ask_remove_id.clone());
                        cx.notify();
                    })),
                    on_cancel_remove: Box::new(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.confirm_remove_slot = None;
                        cx.notify();
                    })),
                    on_confirm_remove: Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.remove_slot(confirm_remove_id.clone(), remove_name.clone(), cx)
                    })),
                }
                .render(&p)
            })
            .collect();

        let mut switch_group = SettingsGroup::new()
            .title("存档切换")
            .header_right(format!("共 {} 份", slots.len()))
            .feedback(self.switch_feedback.as_ref())
            .footer("可随时在不同周目、路线或全 CG 存档间切换。")
            .row(settings_row(
                "切换前自动备份当前存档",
                None,
                LiquidToggle::new("save-backup-before-switch", saves.backup_before_switch)
                    .on_change(cx.listener(|this, &next, _, cx| {
                        this.update_saves(cx, |s| s.backup_before_switch = next)
                    })),
                &p,
            ));
        switch_group = if slot_rows.is_empty() {
            switch_group.row(empty_state_compact("暂无存档备份", &p))
        } else {
            switch_group.rows(slot_rows)
        };
        let switch_group = dependent_section(switch_group.build(&p), has_save_path);

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(path_group)
            .child(backup_group)
            .child(switch_group)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paths_for_comparison() {
        assert_eq!(normalize_path(" D:/Games/Save\\ "), "d:\\games\\save");
    }
}
