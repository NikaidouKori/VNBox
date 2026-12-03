//! 单个游戏的启动 / 存档 / 补丁配置 Store。
//! 启动与存档配置整对象覆盖写入，经 [`OrderedWriter`] 串行落库以保证「最后一次修改生效」。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::Local;
use gpui::{Context, EventEmitter, Task};
use vnbox_core::models::{
    Game, LaunchConfig, Patch, PatchSourceType, SaveConfig, SaveSlot, SaveSlotSource,
};
use vnbox_core::patcher::OverlayReport;
use vnbox_core::services::library::{self, GameWithTags};
use vnbox_core::services::patch::{
    self as patch_service, ImportGamePatchInput, ImportedGamePatch, PatchImportDraft,
};
use vnbox_core::services::save_slot::{
    self as slot_service, BackupGameSaveInput, DeleteGameSaveInput, ImportGameSaveInput,
    RestoreGameSaveInput,
};

use crate::gpui_tokio::{OrderedWriter, Tokio};
use crate::services::AppServices;
use crate::utils::join_windows_path;

#[derive(Clone, Debug, PartialEq)]
pub struct LaunchSettings {
    pub locale_emulator: bool,
    pub le_profile: String,
    pub ai_overlay: bool,
    pub executable_path: String,
    pub launch_args: String,
    /// 界面未暴露、但需要原样保留的自定义环境变量。
    custom_env: HashMap<String, String>,
}

fn non_blank(value: Option<&String>) -> Option<String> {
    value
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn non_blank_or(value: &str, fallback: impl FnOnce() -> String) -> String {
    let value = value.trim();
    if value.is_empty() {
        fallback()
    } else {
        value.to_string()
    }
}

/// 启动程序路径：相对路径基于安装目录展开为绝对路径。
fn resolve_executable_path(install_dir: &str, exe_rel_path: &str) -> String {
    let rel = exe_rel_path.trim();
    if Path::new(rel).is_absolute() || install_dir.trim().is_empty() {
        rel.to_string()
    } else {
        join_windows_path(install_dir, if rel.is_empty() { "game.exe" } else { rel })
    }
}

impl LaunchSettings {
    pub fn from_game(game: &Game) -> Self {
        let mut settings = Self {
            locale_emulator: false,
            le_profile: "ja-JP".into(),
            ai_overlay: false,
            executable_path: resolve_executable_path(&game.install_dir, &game.exe_rel_path),
            launch_args: game.launch_args.clone().unwrap_or_default(),
            custom_env: HashMap::new(),
        };
        if let Some(cfg) = game.launch_config_json.as_ref() {
            settings.locale_emulator = cfg.locale_emulator;
            settings.le_profile = non_blank(cfg.le_profile.as_ref()).unwrap_or(settings.le_profile);
            settings.ai_overlay = cfg.ai_overlay;
            settings.custom_env = cfg.custom_env.clone();
        }
        settings
    }

    fn to_config(&self) -> LaunchConfig {
        LaunchConfig {
            locale_emulator: self.locale_emulator,
            le_profile: Some(self.le_profile.clone()),
            ai_overlay: self.ai_overlay,
            custom_env: self.custom_env.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SaveSettings {
    pub save_path: String,
    /// `on-exit` / `on-launch` / `manual`
    pub auto_backup: String,
    pub max_backups: u32,
    pub backup_before_switch: bool,
}

impl SaveSettings {
    pub fn from_game(game: &Game) -> Self {
        let save_path = non_blank(game.save_dir.as_ref()).unwrap_or_default();
        let cfg = game.save_config_json.as_ref();
        Self {
            save_path,
            auto_backup: cfg
                .and_then(|c| non_blank(c.auto_backup_timing.as_ref()))
                .unwrap_or_else(|| "on-exit".into()),
            max_backups: cfg.and_then(|c| c.max_backups).unwrap_or(10),
            backup_before_switch: cfg.is_none_or(|c| c.backup_before_switch),
        }
    }

    fn to_config(&self) -> SaveConfig {
        SaveConfig {
            auto_backup_timing: Some(self.auto_backup.clone()),
            max_backups: Some(self.max_backups),
            backup_before_switch: self.backup_before_switch,
        }
    }
}

pub struct NewPatch {
    pub name: String,
    pub note: String,
    pub source_type: PatchSourceType,
    pub source_path: PathBuf,
}

pub struct SwitchOutcome {
    pub slot_name: String,
    pub safety_backup: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameConfigEvent {
    /// 从数据库加载完成，输入框需要回填。
    Reloaded,
    Changed,
}

pub struct GameConfigState {
    game_id: String,
    resource_dir: Option<PathBuf>,
    pub launch: LaunchSettings,
    pub saves: SaveSettings,
    /// 按创建时间由新到旧排序。
    pub slots: Vec<SaveSlot>,
    /// 按覆写优先级由高到低排序。
    pub patches: Vec<Patch>,
    launch_dirty: bool,
    saves_dirty: bool,
    writer: OrderedWriter,
    _hydrate: Task<()>,
    _reload_slots_task: Option<Task<()>>,
    _reload_patches_task: Option<Task<()>>,
}

impl EventEmitter<GameConfigEvent> for GameConfigState {}

impl GameConfigState {
    pub fn new(game: &Game, cx: &mut Context<Self>) -> Self {
        let resource_dir = AppServices::get(cx).resource_dir.clone();
        let mut state = Self {
            game_id: game.id.clone(),
            resource_dir,
            launch: LaunchSettings::from_game(game),
            saves: SaveSettings::from_game(game),
            slots: Vec::new(),
            patches: Vec::new(),
            launch_dirty: false,
            saves_dirty: false,
            writer: Tokio::ordered_writer(cx),
            _hydrate: Task::ready(()),
            _reload_slots_task: None,
            _reload_patches_task: None,
        };
        state._hydrate = state.hydrate(cx);
        state
    }

    /// 重新读取游戏记录、补丁与存档位（打开详情页时缓存可能已过期）。
    fn hydrate(&self, cx: &mut Context<Self>) -> Task<()> {
        let store = AppServices::store(cx);
        let id = self.game_id.clone();
        let fetch = Tokio::run(cx, async move {
            let game = library::get_game(&store, id.clone()).await?;
            let patches = patch_service::list_game_patches(&store, id.clone()).await?;
            let slots = slot_service::list_game_save_slots(&store, id).await?;
            Ok((game, patches, slots))
        });
        cx.spawn(async move |this, cx| {
            let Ok((game, patches, slots)) = fetch.await else {
                return;
            };
            let _ = this.update(cx, |state, cx| {
                if let Some(GameWithTags { game, .. }) = game {
                    if !state.launch_dirty {
                        state.launch = LaunchSettings::from_game(&game);
                    }
                    if !state.saves_dirty {
                        state.saves = SaveSettings::from_game(&game);
                    }
                }
                state.patches = patches;
                state.slots = slots;
                cx.emit(GameConfigEvent::Reloaded);
                cx.notify();
            });
        })
    }

    /// 重新从数据库拉取存档位列表（例如游戏启动/退出触发自动备份后刷新界面）。
    pub fn reload_slots(&mut self, cx: &mut Context<Self>) {
        let store = AppServices::store(cx);
        let id = self.game_id.clone();
        let fetch = Tokio::run(cx, async move {
            slot_service::list_game_save_slots(&store, id).await
        });
        self._reload_slots_task = Some(cx.spawn(async move |this, cx| {
            let Ok(slots) = fetch.await else { return };
            let _ = this.update(cx, |state, cx| {
                state.slots = slots;
                state.changed(cx);
            });
        }));
    }

    pub fn has_save_path(&self) -> bool {
        !self.saves.save_path.trim().is_empty()
    }

    /// 最近一次备份（最新存档位）的创建时间。
    pub fn last_backup_at(&self) -> Option<i64> {
        self.slots.first().map(|s| s.created_at)
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.emit(GameConfigEvent::Changed);
        cx.notify();
    }

    pub fn update_launch(&mut self, f: impl FnOnce(&mut LaunchSettings), cx: &mut Context<Self>) {
        let before = self.launch.clone();
        f(&mut self.launch);
        if self.launch == before {
            return;
        }
        self.launch_dirty = true;
        let store = AppServices::store(cx);
        let id = self.game_id.clone();
        let exe = Some(self.launch.executable_path.clone());
        let args = Some(self.launch.launch_args.clone());
        let config = self.launch.to_config();
        self.writer.push("保存启动配置", async move {
            library::update_game_launch_config(&store, id, exe, args, config).await
        });
        self.changed(cx);
    }

    pub fn update_saves(&mut self, f: impl FnOnce(&mut SaveSettings), cx: &mut Context<Self>) {
        let before = self.saves.clone();
        f(&mut self.saves);
        if self.saves == before {
            return;
        }
        self.saves_dirty = true;
        let store = AppServices::store(cx);
        let id = self.game_id.clone();
        let save_dir = Some(self.saves.save_path.clone());
        let config = self.saves.to_config();
        self.writer.push("保存存档配置", async move {
            library::update_game_save_config(&store, id, save_dir, config).await
        });
        self.changed(cx);
    }

    /// 备份当前存档目录至 `{install_dir}/_vnbox/saves/{save_id}`，并刷新存档位列表。
    pub fn backup_current_save(
        &mut self,
        name: &str,
        note: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<SaveSlot, String>> {
        let input = BackupGameSaveInput {
            game_id: self.game_id.clone(),
            save_dir: self.saves.save_path.clone(),
            name: non_blank_or(name, || {
                format!("手动备份 {}", Local::now().format("%m-%d %H:%M"))
            }),
            note: Some(note),
            source: SaveSlotSource::Manual,
            max_backups: Some(self.saves.max_backups),
        };
        let (store, game_id) = (AppServices::store(cx), self.game_id.clone());
        let task = Tokio::run(cx, async move {
            let slot = slot_service::backup_game_save_slot(&store, input).await?;
            let slots = slot_service::list_game_save_slots(&store, game_id).await?;
            Ok((slot, slots))
        });
        cx.spawn(async move |this, cx| {
            let (slot, slots) = task.await?;
            let _ = this.update(cx, |state, cx| {
                state.slots = slots;
                state.changed(cx);
            });
            Ok(slot)
        })
    }

    /// 导入外部存档文件 / 压缩包至 `{install_dir}/_vnbox/saves/{save_id}`，并刷新存档位列表。
    pub fn import_save(
        &mut self,
        source_path: PathBuf,
        name: &str,
        note: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<SaveSlot, String>> {
        let input = ImportGameSaveInput {
            game_id: self.game_id.clone(),
            save_dir: self.saves.save_path.clone(),
            source_path,
            name: non_blank_or(name, || "外部导入存档".into()),
            note: Some(note),
            max_backups: Some(self.saves.max_backups),
        };
        let (store, resource_dir, game_id) = (
            AppServices::store(cx),
            self.resource_dir.clone(),
            self.game_id.clone(),
        );
        let task = Tokio::run(cx, async move {
            let slot = slot_service::import_game_save_slot(&store, resource_dir, input).await?;
            let slots = slot_service::list_game_save_slots(&store, game_id).await?;
            Ok((slot, slots))
        });
        cx.spawn(async move |this, cx| {
            let (slot, slots) = task.await?;
            let _ = this.update(cx, |state, cx| {
                state.slots = slots;
                state.changed(cx);
            });
            Ok(slot)
        })
    }

    /// 启用指定存档位：通过目录联接将其还原至原存档目录，开启「切换前自动备份」时先创建真实保护备份。
    pub fn switch_slot(
        &mut self,
        slot_id: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<SwitchOutcome, String>> {
        let input = RestoreGameSaveInput {
            game_id: self.game_id.clone(),
            slot_id,
            save_dir: self.saves.save_path.clone(),
            backup_before_switch: self.saves.backup_before_switch,
            max_backups: Some(self.saves.max_backups),
        };
        let store = AppServices::store(cx);
        let task = Tokio::run(cx, async move {
            slot_service::restore_game_save_slot(&store, input).await
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await?;
            let _ = this.update(cx, |state, cx| {
                state.slots = outcome.slots;
                state.changed(cx);
            });
            Ok(SwitchOutcome {
                slot_name: outcome.slot_name,
                safety_backup: outcome.safety_backup,
            })
        })
    }

    pub fn update_slot_note(&mut self, slot_id: &str, note: String, cx: &mut Context<Self>) {
        let Some(slot) = self.slots.iter_mut().find(|s| s.id == slot_id) else {
            return;
        };
        if slot.note == note {
            return;
        }
        slot.note = note.clone();
        let (store, id) = (AppServices::store(cx), slot_id.to_string());
        self.writer.push("保存存档备注", async move {
            slot_service::update_game_save_slot(&store, id, None, Some(note)).await
        });
        self.changed(cx);
    }

    /// 删除指定存档位及其磁盘快照（若正被原目录链接，先将原目录实体化还原）。
    pub fn remove_slot(
        &mut self,
        slot_id: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let input = DeleteGameSaveInput {
            game_id: self.game_id.clone(),
            slot_id: slot_id.clone(),
            save_dir: Some(self.saves.save_path.clone()),
        };
        let store = AppServices::store(cx);
        let task = Tokio::run(cx, async move {
            slot_service::delete_game_save_slot(&store, input).await
        });
        cx.spawn(async move |this, cx| {
            task.await?;
            let _ = this.update(cx, |state, cx| {
                state.slots.retain(|s| s.id != slot_id);
                state.changed(cx);
            });
            Ok(())
        })
    }

    /// 导入补丁第一步：复制 / 解压至暂存区并识别候选补丁根目录。
    pub fn prepare_patch_import(
        &self,
        item: NewPatch,
        cx: &mut Context<Self>,
    ) -> Task<Result<PatchImportDraft, String>> {
        let (store, resource_dir) = (AppServices::store(cx), self.resource_dir.clone());
        let input = ImportGamePatchInput {
            game_id: self.game_id.clone(),
            source_path: item.source_path,
            name: item.name,
            note: Some(item.note),
            source_type: item.source_type,
        };
        Tokio::run(cx, async move {
            patch_service::prepare_game_patch_import(&store, resource_dir, input).await
        })
    }

    /// 导入补丁第二步：按所选候选方案提交至 `{install_dir}/_vnbox/patches/{patch_id}`，置于层级栈最顶层并应用。
    pub fn commit_patch_import(
        &mut self,
        draft: PatchImportDraft,
        choice: usize,
        cx: &mut Context<Self>,
    ) -> Task<Result<ImportedGamePatch, String>> {
        let (store, game_id) = (AppServices::store(cx), self.game_id.clone());
        let applied = self.writer.run(async move {
            let imported = patch_service::commit_game_patch_import(&store, draft, choice).await?;
            let patches = patch_service::list_game_patches(&store, game_id).await?;
            Ok((imported, patches))
        });
        cx.spawn(async move |this, cx| {
            let (imported, patches) = applied.await?;
            let _ = this.update(cx, |state, cx| {
                state.patches = patches;
                state.changed(cx);
            });
            Ok(imported)
        })
    }

    /// 放弃导入草稿并清理暂存目录。
    pub fn discard_patch_import(&self, draft: PatchImportDraft, cx: &mut Context<Self>) {
        Tokio::spawn(cx, patch_service::discard_game_patch_import(draft)).detach();
    }

    /// 补丁操作失败时从数据库重新拉取补丁列表，回滚乐观更新的界面状态。
    fn reload_patches(&mut self, cx: &mut Context<Self>) {
        let store = AppServices::store(cx);
        let id = self.game_id.clone();
        let fetch = Tokio::run(cx, async move {
            patch_service::list_game_patches(&store, id).await
        });
        self._reload_patches_task = Some(cx.spawn(async move |this, cx| {
            let Ok(patches) = fetch.await else { return };
            let _ = this.update(cx, |state, cx| {
                state.patches = patches;
                state.changed(cx);
            });
        }));
    }

    pub fn toggle_patch(
        &mut self,
        patch_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<OverlayReport, String>> {
        let Some(patch) = self.patches.iter_mut().find(|p| p.id == patch_id) else {
            return Task::ready(Err("未找到对应的补丁。".into()));
        };
        patch.enabled = enabled;
        let (store, game_id, id) = (
            AppServices::store(cx),
            self.game_id.clone(),
            patch_id.to_string(),
        );
        let applied = self.writer.run(async move {
            patch_service::toggle_game_patch(&store, game_id, id, enabled).await
        });
        self.changed(cx);
        cx.spawn(async move |this, cx| {
            let res = applied.await;
            if res.is_err() {
                let _ = this.update(cx, |state, cx| state.reload_patches(cx));
            }
            res
        })
    }

    pub fn update_patch_note(&mut self, patch_id: &str, note: String, cx: &mut Context<Self>) {
        let Some(patch) = self.patches.iter_mut().find(|p| p.id == patch_id) else {
            return;
        };
        if patch.note == note {
            return;
        }
        patch.note = note.clone();
        let (store, id) = (AppServices::store(cx), patch_id.to_string());
        self.writer.push("保存补丁备注", async move {
            patch_service::update_game_patch_note(&store, id, note).await
        });
        self.changed(cx);
    }

    /// 移除补丁：还原其覆盖的游戏文件并删除补丁目录。
    pub fn remove_patch(
        &mut self,
        patch_id: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<OverlayReport, String>> {
        self.patches.retain(|p| p.id != patch_id);
        let (store, game_id, id) = (
            AppServices::store(cx),
            self.game_id.clone(),
            patch_id.to_string(),
        );
        let applied = self
            .writer
            .run(async move { patch_service::delete_game_patch(&store, game_id, id).await });
        self.changed(cx);
        cx.spawn(async move |this, cx| {
            let res = applied.await;
            if res.is_err() {
                let _ = this.update(cx, |state, cx| state.reload_patches(cx));
            }
            res
        })
    }

    /// 将 `from` 位置的补丁移动到 `to` 位置（列表顶部优先级最高），并按新层级重新应用。
    pub fn move_patch(
        &mut self,
        from: usize,
        to: usize,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<OverlayReport, String>>> {
        if from == to || from >= self.patches.len() || to >= self.patches.len() {
            return None;
        }
        let patch = self.patches.remove(from);
        self.patches.insert(to, patch);
        let ordered: Vec<String> = self.patches.iter().map(|p| p.id.clone()).collect();
        let (store, game_id) = (AppServices::store(cx), self.game_id.clone());
        let applied = self.writer.run(async move {
            patch_service::reorder_game_patches(&store, game_id, ordered).await
        });
        self.changed(cx);
        Some(cx.spawn(async move |this, cx| {
            let res = applied.await;
            if res.is_err() {
                let _ = this.update(cx, |state, cx| state.reload_patches(cx));
            }
            res
        }))
    }
}
