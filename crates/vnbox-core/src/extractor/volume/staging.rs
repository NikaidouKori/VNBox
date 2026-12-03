use std::fs;
use std::path::{Path, PathBuf};

use super::ArchiveGroup;
use crate::extractor::ExtractError;
use crate::extractor::paths::{STAGE_DIR_PREFIX, unique_work_dir_name};

/// 临时 staging 目录的 RAII 守卫，释放时自动删除临时目录，绝不修改原始文件。
pub struct StagedArchive {
    pub entry_path: PathBuf,
    stage_dir: Option<PathBuf>,
}

impl StagedArchive {
    /// 根据 `ArchiveGroup` 准备可直接交给 7z 的路径。
    /// 若后缀被篡改或分卷命名非标准，则创建临时目录并建立硬链接（同盘零拷贝）；
    /// 若硬链接不可用（跨盘 / FAT32），自动回退为复制。
    pub fn prepare(group: &ArchiveGroup, fallback_dir: &Path) -> Result<Self, ExtractError> {
        if !group.needs_staging {
            return Ok(Self {
                entry_path: group.entry_path.clone(),
                stage_dir: None,
            });
        }

        let stage_name = unique_work_dir_name(STAGE_DIR_PREFIX);
        let temp_dir = std::env::temp_dir();
        let stage_dir = [
            group.entry_path.parent(),
            Some(fallback_dir),
            Some(temp_dir.as_path()),
        ]
        .into_iter()
        .flatten()
        .map(|parent| parent.join(&stage_name))
        .find(|dir| fs::create_dir_all(dir).is_ok())
        .ok_or_else(|| {
            ExtractError::Io("无法创建临时 staging 目录用于处理伪装后缀或分卷文件".to_string())
        })?;
        let mut staged = Self {
            entry_path: PathBuf::new(),
            stage_dir: Some(stage_dir.clone()),
        };

        let mut resolved_entry = None;
        for part in &group.parts {
            let dst = stage_dir.join(&part.canonical_name);
            if fs::hard_link(&part.path, &dst).is_err() {
                fs::copy(&part.path, &dst).map_err(|e| {
                    ExtractError::Io(format!(
                        "准备临时分卷文件失败 ({}): {e}",
                        part.path.display()
                    ))
                })?;
            }
            if part.path == group.entry_path {
                resolved_entry = Some(dst);
            }
        }

        staged.entry_path = resolved_entry
            .ok_or_else(|| ExtractError::InvalidArchive("分卷列表中未找到入口卷".to_string()))?;
        Ok(staged)
    }
}

impl Drop for StagedArchive {
    fn drop(&mut self) {
        if let Some(dir) = &self.stage_dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}
