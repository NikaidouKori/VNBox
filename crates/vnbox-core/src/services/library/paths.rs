use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::error::run_blocking;
use crate::repo::GameExeRecord;

const FIELD_INSTALL_DIR: &str = "installDir";
const FIELD_EXE: &str = "exeRelPath";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePathValidationResult {
    pub valid: bool,
    pub install_dir_exists: bool,
    pub install_dir_is_dir: bool,
    pub executable_exists: bool,
    pub executable_is_file: bool,
    pub resolved_executable_path: Option<String>,
    pub field: Option<String>,
    pub error: Option<String>,
}

impl GamePathValidationResult {
    fn fail(mut self, field: &str, error: String) -> Self {
        self.field = Some(field.to_string());
        self.error = Some(error);
        self
    }
}

/// 校验游戏安装目录与可执行文件路径是否在磁盘上真实存在。
pub fn check_game_paths(install_dir: &str, exe_rel_path: &str) -> GamePathValidationResult {
    let mut result = GamePathValidationResult::default();

    let dir = install_dir.trim();
    if dir.is_empty() {
        return result.fail(FIELD_INSTALL_DIR, "请输入游戏安装目录。".to_string());
    }
    let dir_path = Path::new(dir);
    let Ok(dir_meta) = fs::metadata(dir_path) else {
        return result.fail(
            FIELD_INSTALL_DIR,
            format!("安装目录不存在：{}", dir_path.display()),
        );
    };
    result.install_dir_exists = true;
    if !dir_meta.is_dir() {
        return result.fail(
            FIELD_INSTALL_DIR,
            format!("安装目录路径不是有效文件夹：{}", dir_path.display()),
        );
    }
    result.install_dir_is_dir = true;

    let exe = exe_rel_path.trim();
    if exe.is_empty() {
        return result.fail(FIELD_EXE, "请输入游戏可执行文件路径。".to_string());
    }
    let exe_path = dir_path.join(exe);
    let resolved = exe_path.display().to_string();
    result.resolved_executable_path = Some(resolved.clone());

    let Ok(exe_meta) = fs::metadata(&exe_path) else {
        return result.fail(FIELD_EXE, format!("可执行文件不存在：{resolved}"));
    };
    result.executable_exists = true;
    if !exe_meta.is_file() {
        return result.fail(FIELD_EXE, format!("可执行文件路径不是有效文件：{resolved}"));
    }
    result.executable_is_file = true;
    result.valid = true;
    result
}

/// 组合安装目录与可执行文件路径；若 `exe_rel_path` 本身为绝对路径则直接返回。
pub fn resolve_executable_path(install_dir: &str, exe_rel_path: &str) -> Option<PathBuf> {
    let exe = exe_rel_path.trim();
    if exe.is_empty() {
        return None;
    }
    let exe_path = Path::new(exe);
    if exe_path.is_absolute() {
        return Some(exe_path.to_path_buf());
    }
    let dir = install_dir.trim();
    if dir.is_empty() {
        return None;
    }
    Some(Path::new(dir).join(exe_path))
}

fn strip_verbatim_prefix(raw: &str) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        raw.to_string()
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut components: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match components.last() {
                Some(Component::Normal(_)) => {
                    components.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => components.push(component),
            },
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                components.push(component);
            }
        }
    }
    components.iter().collect()
}

/// 将可执行文件路径归一化为可比较的键：优先尝试 `canonicalize`，失败时回退词法归一化；
/// Windows 下忽略大小写并剥离 `\\?\` 扩展路径前缀。
pub fn normalize_executable_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let stripped = strip_verbatim_prefix(&resolved.to_string_lossy());
    let normalized = lexical_normalize(Path::new(&stripped))
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    {
        normalized.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

/// 检查给定可执行文件路径是否与已有游戏重复，命中时返回已有游戏标题。
pub fn find_duplicate_game_title(
    install_dir: &str,
    exe_rel_path: &str,
    existing: &[GameExeRecord],
) -> Option<String> {
    let target = normalize_executable_path(&resolve_executable_path(install_dir, exe_rel_path)?);
    existing.iter().find_map(|record| {
        let existing_path = resolve_executable_path(&record.install_dir, &record.exe_rel_path)?;
        (normalize_executable_path(&existing_path) == target).then(|| record.title.clone())
    })
}

/// 递归统计给定路径（文件或目录）的磁盘占用字节数。
///
/// - 根目录若为符号链接会跟随一次，内部遍历时跳过符号链接以防循环引用；
/// - 遇到不可读的子目录或文件时自动跳过，避免中断统计。
fn path_size_bytes(path: &Path) -> u64 {
    let Ok(root_meta) = fs::metadata(path) else {
        return 0;
    };
    if !root_meta.is_dir() {
        return if root_meta.is_file() {
            root_meta.len()
        } else {
            0
        };
    }

    let mut total: u64 = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file()
                && let Ok(meta) = entry.metadata()
            {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// 在阻塞线程池中统计游戏安装目录的磁盘大小（字节），路径为空或不可访问时返回 0。
pub async fn install_dir_size_bytes(install_dir: &str) -> i64 {
    let trimmed = install_dir.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let path = PathBuf::from(trimmed);
    let size = run_blocking(move || path_size_bytes(&path))
        .await
        .unwrap_or(0);
    i64::try_from(size).unwrap_or(i64::MAX)
}

/// 将目录路径规范化为可比较的绝对路径键（Windows 下忽略大小写并剥离 `\\?\`）。
fn normalize_dir_path(path: &Path) -> PathBuf {
    let stripped = strip_verbatim_prefix(&path.to_string_lossy());
    lexical_normalize(Path::new(&stripped))
}

fn dir_path_key(path: &Path) -> PathBuf {
    let norm = normalize_dir_path(path);
    #[cfg(windows)]
    {
        PathBuf::from(norm.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        norm
    }
}

/// 判断规范化后的路径是否属于不应整目录删除的系统关键目录（或系统目录的子树/父目录）。
fn is_protected_system_dir(normalized: &Path) -> bool {
    let target_key = dir_path_key(normalized);

    for env_key in ["SystemRoot", "WINDIR"] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                let sys_key = dir_path_key(Path::new(trimmed));
                if target_key.starts_with(&sys_key) || sys_key.starts_with(&target_key) {
                    return true;
                }
            }
        }
    }

    let mut protected: Vec<PathBuf> = Vec::new();
    for env_key in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PUBLIC",
        "HOME",
    ] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if env_key == "USERPROFILE" {
                    protected.push(p.join("Desktop"));
                    protected.push(p.join("Documents"));
                    protected.push(p.join("Downloads"));
                    if let Some(users_dir) = p.parent()
                        && users_dir.parent().is_some()
                    {
                        protected.push(users_dir.to_path_buf());
                    }
                }
                protected.push(p);
            }
        }
    }

    protected.into_iter().any(|p| {
        let key = dir_path_key(&p);
        key == target_key || key.starts_with(&target_key)
    })
}

/// 检查待删除目录是否与其他游戏的安装目录重叠（包含或相同），避免删盘时误删其他游戏。
pub fn find_overlapping_install_dir<'a>(
    install_dir: &str,
    others: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<&'a str> {
    let target_raw = Path::new(install_dir.trim());
    if !target_raw.is_absolute() {
        return None;
    }
    let target_key = dir_path_key(target_raw);
    others.into_iter().find_map(|(title, other_dir)| {
        let other_raw = Path::new(other_dir.trim());
        if !other_raw.is_absolute() {
            return None;
        }
        let other_key = dir_path_key(other_raw);
        other_key.starts_with(&target_key).then_some(title)
    })
}

/// 从磁盘删除游戏安装目录，拒绝空路径、相对路径、根目录及系统关键目录。
pub fn remove_install_dir(install_dir: &str) -> Result<(), String> {
    let dir = install_dir.trim();
    if dir.is_empty() {
        return Err("该游戏未设置本地安装目录，无法从磁盘删除。".to_string());
    }
    let raw_path = Path::new(dir);
    if !raw_path.is_absolute() {
        return Err("游戏安装目录路径无效或为相对路径，已阻止从磁盘删除。".to_string());
    }
    let path = normalize_dir_path(raw_path);
    if path.parent().is_none() || is_protected_system_dir(&path) {
        return Err("游戏安装目录为根目录或系统关键目录，已阻止从磁盘删除。".to_string());
    }
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("访问本地游戏目录失败: {e}")),
        Ok(_) if crate::save_backup::is_dir_link(&path) => {
            crate::save_backup::remove_dir_link(&path)
                .map_err(|e| format!("移除本地游戏目录链接失败: {}", e.as_str()))
        }
        Ok(meta) if meta.is_dir() => {
            fs::remove_dir_all(&path).map_err(|e| format!("删除本地游戏目录失败: {e}"))
        }
        Ok(_) => fs::remove_file(&path).map_err(|e| format!("删除本地游戏文件失败: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::generate_id;

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("vnbox-{name}-{}", generate_id("dir")))
    }

    #[test]
    fn path_size_handles_nested_dirs_files_and_missing_paths() {
        let base = temp_dir("size-test");
        let nested = base.join("data").join("cg");
        fs::create_dir_all(&nested).unwrap();
        let file_a = base.join("game.exe");
        fs::write(&file_a, vec![0u8; 128]).unwrap();
        fs::write(nested.join("arc.xp3"), vec![1u8; 512]).unwrap();

        assert_eq!(path_size_bytes(&base), 640);
        assert_eq!(path_size_bytes(&file_a), 128);
        assert_eq!(path_size_bytes(&base.join("nonexistent")), 0);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn check_game_paths_rejects_missing_or_invalid_paths() {
        let base = temp_dir("validate-test");
        fs::create_dir_all(base.join("bin")).unwrap();
        let exe_file = base.join("bin").join("game.exe");
        fs::write(&exe_file, b"exe").unwrap();
        let base_str = base.to_string_lossy().to_string();
        let exe_abs = exe_file.to_string_lossy().to_string();

        let ok_rel = check_game_paths(&base_str, "bin/game.exe");
        assert!(ok_rel.valid && ok_rel.field.is_none() && ok_rel.error.is_none());
        assert!(check_game_paths(&base_str, &exe_abs).valid);

        let empty_dir = check_game_paths("   ", "game.exe");
        assert!(!empty_dir.valid);
        assert_eq!(empty_dir.field.as_deref(), Some(FIELD_INSTALL_DIR));

        let missing_dir = check_game_paths(&base.join("nope").to_string_lossy(), "game.exe");
        assert!(!missing_dir.valid && !missing_dir.install_dir_exists);
        assert_eq!(missing_dir.field.as_deref(), Some(FIELD_INSTALL_DIR));

        let file_as_dir = check_game_paths(&exe_abs, "game.exe");
        assert!(
            !file_as_dir.valid && file_as_dir.install_dir_exists && !file_as_dir.install_dir_is_dir
        );
        assert_eq!(file_as_dir.field.as_deref(), Some(FIELD_INSTALL_DIR));

        let empty_exe = check_game_paths(&base_str, "  ");
        assert!(!empty_exe.valid);
        assert_eq!(empty_exe.field.as_deref(), Some(FIELD_EXE));

        let missing_exe = check_game_paths(&base_str, "missing.exe");
        assert!(
            !missing_exe.valid && missing_exe.install_dir_exists && !missing_exe.executable_exists
        );
        assert_eq!(missing_exe.field.as_deref(), Some(FIELD_EXE));

        let dir_as_exe = check_game_paths(&base_str, "bin");
        assert!(
            !dir_as_exe.valid && dir_as_exe.executable_exists && !dir_as_exe.executable_is_file
        );
        assert_eq!(dir_as_exe.field.as_deref(), Some(FIELD_EXE));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_install_dir_guards_and_deletes() {
        assert!(remove_install_dir("  ").is_err());
        assert!(remove_install_dir("relative\\dir").is_err());
        assert!(remove_install_dir("C:\\").is_err());
        if let Ok(sys_root) = std::env::var("SystemRoot") {
            assert!(
                remove_install_dir(&Path::new(&sys_root).join("System32").to_string_lossy())
                    .is_err()
            );
        }

        let base = temp_dir("remove-test");
        fs::create_dir_all(base.join("sub")).unwrap();
        fs::write(base.join("sub").join("a.txt"), b"x").unwrap();
        remove_install_dir(&base.to_string_lossy()).unwrap();
        assert!(!base.exists());
        remove_install_dir(&base.to_string_lossy()).unwrap();
    }

    #[test]
    fn duplicate_detection_matches_equivalent_exe_paths() {
        let base = temp_dir("dup-test");
        let bin_dir = base.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe_a = bin_dir.join("Game.exe");
        let exe_b = bin_dir.join("Config.exe");
        fs::write(&exe_a, b"a").unwrap();
        fs::write(&exe_b, b"b").unwrap();

        let existing = vec![GameExeRecord {
            title: "千恋*万花".to_string(),
            install_dir: base.to_string_lossy().to_string(),
            exe_rel_path: "bin/Game.exe".to_string(),
        }];

        // 同目录 + 同相对路径
        assert_eq!(
            find_duplicate_game_title(&base.to_string_lossy(), r"bin\Game.exe", &existing)
                .as_deref(),
            Some("千恋*万花")
        );
        // 不同安装目录与相对路径但指向同一文件
        assert_eq!(
            find_duplicate_game_title(&bin_dir.to_string_lossy(), "Game.exe", &existing).as_deref(),
            Some("千恋*万花")
        );
        // 绝对路径形式的 exe_rel_path
        assert_eq!(
            find_duplicate_game_title(&base.to_string_lossy(), &exe_a.to_string_lossy(), &existing)
                .as_deref(),
            Some("千恋*万花")
        );
        // Windows 大小写不敏感
        #[cfg(windows)]
        assert_eq!(
            find_duplicate_game_title(
                &bin_dir.to_string_lossy().to_uppercase(),
                "game.EXE",
                &existing
            )
            .as_deref(),
            Some("千恋*万花")
        );
        // 同目录下的不同可执行文件不视为重复
        assert_eq!(
            find_duplicate_game_title(&bin_dir.to_string_lossy(), "Config.exe", &existing),
            None
        );

        // 磁盘上不存在的路径也可通过词法归一化匹配
        let ghost = vec![GameExeRecord {
            title: "GhostGame".to_string(),
            install_dir: r"C:\Games\Ghost\".to_string(),
            exe_rel_path: r".\sub\..\run.exe".to_string(),
        }];
        assert_eq!(
            find_duplicate_game_title(r"c:/games/ghost", "RUN.EXE", &ghost).as_deref(),
            Some("GhostGame")
        );

        let _ = fs::remove_dir_all(&base);
    }
}
