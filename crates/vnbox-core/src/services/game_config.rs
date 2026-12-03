//! 单个游戏的启动 / 存档配置表单模型，以及存档 / 补丁导入时的默认命名规则。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::Local;

use crate::models::{Game, LaunchConfig, PatchSourceType, SaveConfig};
use crate::services::patch::ImportGamePatchInput;

const DEFAULT_LE_PROFILE: &str = "ja-JP";
const DEFAULT_AUTO_BACKUP: &str = "on-exit";
const DEFAULT_MAX_BACKUPS: u32 = 10;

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

/// 拼接 Windows 路径（`base` 为空时直接返回 `leaf`）。
pub fn join_windows_path(base: &str, leaf: &str) -> String {
    let base = base.trim().trim_end_matches(['\\', '/']);
    if base.is_empty() {
        leaf.to_string()
    } else {
        format!("{base}\\{leaf}")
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

/// 去除压缩包 / 存档文件扩展名，用作默认显示名称。
pub fn strip_archive_extension(name: &str) -> String {
    const EXTENSIONS: [&str; 12] = [
        ".tar.gz", ".tgz", ".tar", ".zip", ".7z", ".rar", ".gz", ".xz", ".bz2", ".sav", ".dat",
        ".ksd",
    ];
    let lower = name.to_ascii_lowercase();
    EXTENSIONS
        .iter()
        .find(|ext| lower.ends_with(**ext))
        .map_or_else(
            || name.to_string(),
            |ext| name[..name.len() - ext.len()].to_string(),
        )
}

/// 路径最后一段的显示名称。
pub fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy())
        .into_owned()
}

/// 启动配置表单。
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

impl LaunchSettings {
    pub fn from_game(game: &Game) -> Self {
        let mut settings = Self {
            locale_emulator: false,
            le_profile: DEFAULT_LE_PROFILE.into(),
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

    pub fn to_config(&self) -> LaunchConfig {
        LaunchConfig {
            locale_emulator: self.locale_emulator,
            le_profile: Some(self.le_profile.clone()),
            ai_overlay: self.ai_overlay,
            custom_env: self.custom_env.clone(),
        }
    }
}

/// 存档配置表单。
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
                .unwrap_or_else(|| DEFAULT_AUTO_BACKUP.into()),
            max_backups: cfg
                .and_then(|c| c.max_backups)
                .unwrap_or(DEFAULT_MAX_BACKUPS),
            backup_before_switch: cfg.is_none_or(|c| c.backup_before_switch),
        }
    }

    pub fn to_config(&self) -> SaveConfig {
        SaveConfig {
            auto_backup_timing: Some(self.auto_backup.clone()),
            max_backups: Some(self.max_backups),
            backup_before_switch: self.backup_before_switch,
        }
    }

    pub fn has_save_path(&self) -> bool {
        !self.save_path.trim().is_empty()
    }
}

/// 手动备份的存档名（留空时按当前时间生成）。
pub fn manual_backup_name(raw: &str) -> String {
    non_blank_or(raw, || {
        format!("手动备份 {}", Local::now().format("%m-%d %H:%M"))
    })
}

/// 外部导入存档的存档名（留空时使用默认名称）。
pub fn imported_save_name(raw: &str) -> String {
    non_blank_or(raw, || "外部导入存档".into())
}

/// 由外部存档文件推导默认名称与备注。
pub fn save_import_defaults(path: &Path) -> (String, String) {
    let file_name = file_name_of(path);
    (
        strip_archive_extension(&file_name),
        format!("来自文件（{file_name}）"),
    )
}

/// 归一化存档路径用于比较（统一分隔符、去尾分隔符、忽略大小写）。
fn normalize_save_path(raw: &str) -> String {
    raw.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// 两个存档路径是否指向同一目录（Windows 语义）。
pub fn same_save_path(a: &str, b: &str) -> bool {
    normalize_save_path(a) == normalize_save_path(b)
}

impl ImportGamePatchInput {
    /// 由所选文件夹或压缩包推导补丁名称、备注与来源类型。
    pub fn from_path(game_id: String, path: PathBuf) -> Self {
        let file_name = file_name_of(&path);
        let (name, note, source_type) = if path.is_dir() {
            (file_name, "文件夹补丁".to_string(), PatchSourceType::Folder)
        } else {
            let note = format!("来自压缩包（{file_name}）");
            (
                strip_archive_extension(&file_name),
                note,
                PatchSourceType::Archive,
            )
        };
        Self {
            game_id,
            source_path: path,
            name,
            note: Some(note),
            source_type,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_join() {
        assert_eq!(
            join_windows_path("D:\\Games\\", "a.exe"),
            "D:\\Games\\a.exe"
        );
        assert_eq!(join_windows_path("", "a.exe"), "a.exe");
    }

    #[test]
    fn strips_archive_extensions() {
        assert_eq!(strip_archive_extension("patch.TAR.GZ"), "patch");
        assert_eq!(strip_archive_extension("汉化补丁.7z"), "汉化补丁");
        assert_eq!(strip_archive_extension("readme.txt"), "readme.txt");
    }

    #[test]
    fn normalizes_paths_for_comparison() {
        assert!(same_save_path(" D:/Games/Save\\ ", "d:\\games\\save"));
        assert!(!same_save_path("D:\\Games\\A", "D:\\Games\\B"));
    }

    #[test]
    fn launch_settings_default_profile_and_relative_exe() {
        let game = Game {
            install_dir: "D:\\Games\\VN".into(),
            exe_rel_path: "bin\\game.exe".into(),
            ..Default::default()
        };
        let launch = LaunchSettings::from_game(&game);
        assert_eq!(launch.le_profile, "ja-JP");
        assert_eq!(launch.executable_path, "D:\\Games\\VN\\bin\\game.exe");
        let saves = SaveSettings::from_game(&game);
        assert_eq!(saves.auto_backup, "on-exit");
        assert_eq!(saves.max_backups, 10);
        assert!(saves.backup_before_switch);
    }
}
