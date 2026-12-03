use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::ExtractError;

/// 硬链接 staging 临时目录前缀。
pub(super) const STAGE_DIR_PREFIX: &str = ".vnbox_stage_";
/// 嵌套压缩包临时隔离目录前缀。
pub(super) const HOLD_DIR_PREFIX: &str = ".vnbox_hold_";
/// 单子目录提升时的临时重命名目录前缀。
pub(super) const HOIST_DIR_PREFIX: &str = ".vnbox_hoist_";

static WORK_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 生成进程内唯一的临时工作目录名。
pub(super) fn unique_work_dir_name(prefix: &str) -> String {
    let id = WORK_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}{}_{id}", std::process::id())
}

pub(super) fn is_work_dir_name(name: &str) -> bool {
    name.starts_with(STAGE_DIR_PREFIX)
        || name.starts_with(HOLD_DIR_PREFIX)
        || name.starts_with(HOIST_DIR_PREFIX)
}

pub(super) fn file_name_string(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive")
        .to_string()
}

/// 清理输出目录路径（移除首尾空白与引号，并清理各目录段在 Windows 下非法的尾部点号与空格）。
pub fn sanitize_output_dir(raw: &Path) -> PathBuf {
    let raw_str = raw.to_string_lossy();
    let trimmed = raw_str.trim().trim_matches('"').trim_matches('\'').trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }

    Path::new(trimmed)
        .components()
        .map(|component| match component {
            Component::Normal(seg) => {
                let seg = seg.to_string_lossy();
                let cleaned = seg.trim_end_matches(['.', ' ']);
                PathBuf::from(if cleaned.is_empty() {
                    "ExtractedGame"
                } else {
                    cleaned
                })
            }
            other => PathBuf::from(other.as_os_str()),
        })
        .collect()
}

/// 检查路径对应的根/盘符（如 `D:\`）在当前系统中是否存在。
pub fn has_existing_root(path: &Path) -> bool {
    let root: PathBuf = path
        .components()
        .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        .collect();
    root.as_os_str().is_empty() || root.exists()
}

/// 校验并在不存在时递归创建解压输出目录。
pub fn ensure_output_dir(raw_output_dir: &Path) -> Result<PathBuf, ExtractError> {
    let output_dir = sanitize_output_dir(raw_output_dir);
    if output_dir.as_os_str().is_empty() {
        return Err(ExtractError::Io("解压输出目录不能为空".to_string()));
    }

    if let Ok(meta) = fs::metadata(&output_dir) {
        if meta.is_dir() {
            return Ok(output_dir);
        }
        return Err(ExtractError::Io(format!(
            "解压目标路径已存在且不是目录，请更换输出目录: {}",
            output_dir.display()
        )));
    }

    if !has_existing_root(&output_dir) {
        return Err(ExtractError::Io(format!(
            "解压目标盘符不存在，请更换有效的解压目录: {}",
            output_dir.display()
        )));
    }

    fs::create_dir_all(&output_dir).map_err(|e| {
        ExtractError::Io(format!("创建输出目录失败 ({}): {e}", output_dir.display()))
    })?;
    Ok(output_dir)
}

/// 若 `dir` 下仅包含唯一一个真实子目录（不含其他文件或符号链接），则返回该子目录路径。
fn single_subdir(dir: &Path) -> Result<Option<PathBuf>, ExtractError> {
    let entries = fs::read_dir(dir)
        .map_err(|e| ExtractError::Io(format!("读取解压目录失败 ({}): {e}", dir.display())))?;

    let mut only_dir: Option<PathBuf> = None;
    for entry in entries {
        let entry = entry
            .map_err(|e| ExtractError::Io(format!("遍历解压目录失败 ({}): {e}", dir.display())))?;
        if only_dir.is_some() {
            return Ok(None);
        }
        let file_type = entry.file_type().map_err(|e| {
            ExtractError::Io(format!(
                "读取文件类型失败 ({}): {e}",
                entry.path().display()
            ))
        })?;
        if !file_type.is_dir() {
            return Ok(None);
        }
        let path = entry.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_work_dir_name)
        {
            return Ok(None);
        }
        only_dir = Some(path);
    }

    Ok(only_dir)
}

fn remove_empty_dir(dir: &Path) -> Result<(), ExtractError> {
    match fs::remove_dir(dir) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            if let Ok(meta) = fs::metadata(dir) {
                let mut perms = meta.permissions();
                if perms.readonly() {
                    #[allow(clippy::permissions_set_readonly_false)]
                    perms.set_readonly(false);
                    let _ = fs::set_permissions(dir, perms);
                }
            }
            fs::remove_dir(dir)
                .map_err(|e| ExtractError::Io(format!("清理空子目录失败 ({}): {e}", dir.display())))
        }
        Err(err) => Err(ExtractError::Io(format!(
            "清理空子目录失败 ({}): {err}",
            dir.display()
        ))),
    }
}

/// 当解压目录下仅包含单个子文件夹时，循环将其内容提升至当前目录并清理空包装目录。
pub(super) fn hoist_single_subdir(output_dir: &Path) -> Result<(), ExtractError> {
    while let Some(child_dir) = single_subdir(output_dir)? {
        // 先将唯一子目录重命名为临时目录，避免其内部存在同名文件或子目录导致 rename 冲突。
        let temp_dir = output_dir.join(unique_work_dir_name(HOIST_DIR_PREFIX));
        fs::rename(&child_dir, &temp_dir).map_err(|e| {
            ExtractError::Io(format!(
                "提升单层子目录失败 ({} -> {}): {e}",
                child_dir.display(),
                temp_dir.display()
            ))
        })?;

        let entries = match fs::read_dir(&temp_dir) {
            Ok(entries) => entries,
            Err(e) => {
                let _ = fs::rename(&temp_dir, &child_dir);
                return Err(ExtractError::Io(format!(
                    "读取子目录内容失败 ({}): {e}",
                    temp_dir.display()
                )));
            }
        };

        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    for (src, dst) in moved.into_iter().rev() {
                        let _ = fs::rename(dst, src);
                    }
                    let _ = fs::rename(&temp_dir, &child_dir);
                    return Err(ExtractError::Io(format!(
                        "遍历子目录内容失败 ({}): {e}",
                        temp_dir.display()
                    )));
                }
            };
            let src = entry.path();
            let dst = output_dir.join(entry.file_name());
            if let Err(e) = fs::rename(&src, &dst) {
                for (prev_src, prev_dst) in moved.into_iter().rev() {
                    let _ = fs::rename(prev_dst, prev_src);
                }
                let _ = fs::rename(&temp_dir, &child_dir);
                return Err(ExtractError::Io(format!(
                    "移动子目录条目失败 ({} -> {}): {e}",
                    src.display(),
                    dst.display()
                )));
            }
            moved.push((src, dst));
        }

        remove_empty_dir(&temp_dir)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(unique_work_dir_name(&format!("vnbox_paths_{name}_")));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitize_trims_quotes_and_trailing_dots() {
        assert_eq!(
            sanitize_output_dir(Path::new(r#"  "C:\Games\Foo. \Bar..\..."  "#)),
            PathBuf::from(r"C:\Games\Foo\Bar\ExtractedGame")
        );
        assert_eq!(sanitize_output_dir(Path::new("  ")), PathBuf::new());
    }

    #[test]
    fn existing_root_detection() {
        assert!(has_existing_root(Path::new("relative/dir")));
        assert!(has_existing_root(&std::env::temp_dir().join("whatever")));
    }

    #[test]
    fn hoist_flattens_nested_and_same_name_subdirs() {
        let root = temp_test_dir("hoist_nested");
        let inner = root.join("Game").join("Game").join("Sub");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("game.exe"), "bin").unwrap();
        fs::write(inner.join("readme.txt"), "doc").unwrap();

        hoist_single_subdir(&root).unwrap();

        assert_eq!(fs::read_to_string(root.join("game.exe")).unwrap(), "bin");
        assert_eq!(fs::read_to_string(root.join("readme.txt")).unwrap(), "doc");
        assert!(!root.join("Game").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hoist_handles_same_name_file_inside_single_subdir() {
        let root = temp_test_dir("hoist_same_file");
        let child = root.join("Game");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("Game"), "payload").unwrap();

        hoist_single_subdir(&root).unwrap();

        assert!(root.join("Game").is_file());
        assert_eq!(fs::read_to_string(root.join("Game")).unwrap(), "payload");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hoist_skips_when_multiple_entries_exist() {
        let root = temp_test_dir("hoist_multiple");
        let child = root.join("Game");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("game.exe"), "bin").unwrap();
        fs::write(root.join("readme.txt"), "doc").unwrap();

        hoist_single_subdir(&root).unwrap();

        assert!(root.join("Game").join("game.exe").is_file());
        assert!(root.join("readme.txt").is_file());
        let _ = fs::remove_dir_all(&root);
    }
}
