use std::path::PathBuf;

use serde::Serialize;

use super::detector::ArchiveFormat;
use super::password::PasswordCandidate;
use super::volume::{ArchiveGroup, VolumeKind};

/// 解压配置项。
#[derive(Debug, Clone)]
pub struct ExtractOptions {
    /// 源压缩包路径（支持单文件、任意分卷文件或伪装后缀文件）。
    pub source_path: PathBuf,
    /// 解压输出目录。
    pub output_dir: PathBuf,
    /// 显式指定的密码列表（按优先级依次尝试）。
    pub passwords: Vec<String>,
    /// 额外候选密码（例如来自密码本，在 `passwords` 之后尝试）。
    pub extra_password_candidates: Vec<PasswordCandidate>,
    /// 是否自动递归解压嵌套压缩包（默认 `true`）。
    pub extract_nested: bool,
    /// 最大嵌套解压深度（默认 `10`）。
    pub max_nested_depth: usize,
    /// 解压完嵌套压缩包后是否删除中间嵌套压缩包（默认 `true`）。
    pub delete_nested_archives: bool,
    /// 全部解压成功后是否删除最外层源压缩包及所有分卷（默认 `false`）。
    pub delete_source_after_extract: bool,
    /// 目标文件已存在时是否覆盖（默认 `true`）。
    pub overwrite: bool,
    /// 解压目录下仅包含单个子文件夹时是否将其内容提升至解压目录（默认 `true`）。
    pub hoist_single_subdir: bool,
}

impl ExtractOptions {
    pub fn new(source_path: impl Into<PathBuf>, output_dir: impl Into<PathBuf>) -> Self {
        Self {
            source_path: source_path.into(),
            output_dir: output_dir.into(),
            passwords: Vec::new(),
            extra_password_candidates: Vec::new(),
            extract_nested: true,
            max_nested_depth: 10,
            delete_nested_archives: true,
            delete_source_after_extract: false,
            overwrite: true,
            hoist_single_subdir: true,
        }
    }
}

/// 解压阶段枚举（用于进度事件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExtractStage {
    Inspecting,
    Extracting,
    ExtractingNested,
    Completed,
}

/// 实时解压进度负载。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractProgress {
    pub stage: ExtractStage,
    /// 当前嵌套层级（0 表示最外层）。
    pub depth: usize,
    /// 当前正在处理的压缩包文件名。
    pub archive_name: String,
    /// 当前压缩包解压百分比（0..=100）。
    pub percent: u8,
    /// 当前正在解压的内部文件路径。
    pub current_file: Option<String>,
}

/// 单个压缩包（顶层或某一层嵌套）的检查结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveInspection {
    pub entry_path: String,
    pub all_parts: Vec<String>,
    pub detected_format: ArchiveFormat,
    pub volume_kind: VolumeKind,
    pub is_multivolume: bool,
    pub is_disguised: bool,
    pub is_encrypted: bool,
    pub header_encrypted: bool,
    pub missing_parts: Vec<String>,
    pub entry_count: Option<usize>,
}

/// 每一层成功解压的记录。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedLayerRecord {
    pub depth: usize,
    pub archive_path: String,
    pub part_count: usize,
    pub detected_format: ArchiveFormat,
    pub volume_kind: VolumeKind,
    pub is_disguised: bool,
    pub used_password_id: Option<String>,
    pub password_protected: bool,
}

impl ExtractedLayerRecord {
    pub(super) fn new(
        group: &ArchiveGroup,
        depth: usize,
        password: Option<&PasswordCandidate>,
    ) -> Self {
        Self {
            depth,
            archive_path: group.entry_path.display().to_string(),
            part_count: group.all_parts.len(),
            detected_format: group.detected_format,
            volume_kind: group.volume_kind,
            is_disguised: group.is_disguised,
            used_password_id: password.and_then(|p| p.id.clone()),
            password_protected: password.is_some(),
        }
    }
}

/// 完整解压任务的结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractResult {
    pub output_dir: String,
    pub layers: Vec<ExtractedLayerRecord>,
    pub nested_extracted_count: usize,
    pub used_password_ids: Vec<String>,
}
