use std::fs;
use std::path::{Path, PathBuf};

use super::ExtractError;
use super::paths::{HOLD_DIR_PREFIX, unique_work_dir_name};
use super::volume::{ArchiveGroup, VolumePart};

/// 临时移走嵌套压缩包所有分卷的守卫，支持成功后删除或失败/异常释放时自动回滚。
pub(super) struct HeldNestedGroup {
    hold_dir: PathBuf,
    moved_pairs: Vec<(PathBuf, PathBuf)>, // (original_path, held_path)
    active: bool,
    pub relocated_group: ArchiveGroup,
}

impl HeldNestedGroup {
    pub fn move_aside(group: &ArchiveGroup, parent_dir: &Path) -> Result<Self, ExtractError> {
        let hold_dir = parent_dir.join(unique_work_dir_name(HOLD_DIR_PREFIX));
        fs::create_dir_all(&hold_dir)
            .map_err(|e| ExtractError::Io(format!("创建嵌套临时目录失败: {e}")))?;

        let mut held = Self {
            hold_dir,
            moved_pairs: Vec::with_capacity(group.parts.len()),
            active: true,
            relocated_group: ArchiveGroup {
                all_parts: Vec::with_capacity(group.parts.len()),
                parts: Vec::with_capacity(group.parts.len()),
                ..group.clone()
            },
        };

        for part in &group.parts {
            let Some(file_name) = part.path.file_name() else {
                return Err(ExtractError::InvalidArchive("无效的分卷路径".to_string()));
            };
            let held_path = held.hold_dir.join(file_name);
            if let Err(err) = fs::rename(&part.path, &held_path) {
                return Err(ExtractError::Io(format!(
                    "移动嵌套压缩包失败 ({}): {err}",
                    part.path.display()
                )));
            }

            let relocated = &mut held.relocated_group;
            if part.path == group.entry_path {
                relocated.entry_path = held_path.clone();
            }
            relocated.all_parts.push(held_path.clone());
            relocated.parts.push(VolumePart {
                path: held_path.clone(),
                ..part.clone()
            });
            held.moved_pairs.push((part.path.clone(), held_path));
        }

        Ok(held)
    }

    /// 回滚已移动的文件并删除临时目录（尽力而为）。
    fn rollback(&mut self) {
        for (orig, held) in self.moved_pairs.drain(..).rev() {
            if held.exists() {
                let _ = fs::rename(held, orig);
            }
        }
        let _ = fs::remove_dir_all(&self.hold_dir);
        self.active = false;
    }

    pub fn discard(mut self) {
        self.active = false;
        self.moved_pairs.clear();
        let _ = fs::remove_dir_all(&self.hold_dir);
    }

    pub fn restore(mut self) -> Result<(), ExtractError> {
        self.active = false;
        for (orig, held) in &self.moved_pairs {
            if held.exists() {
                fs::rename(held, orig).map_err(|e| {
                    ExtractError::Io(format!("恢复嵌套压缩包失败 ({}): {e}", orig.display()))
                })?;
            }
        }
        let _ = fs::remove_dir_all(&self.hold_dir);
        Ok(())
    }
}

impl Drop for HeldNestedGroup {
    fn drop(&mut self) {
        if self.active {
            self.rollback();
        }
    }
}
