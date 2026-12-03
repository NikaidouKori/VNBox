mod group;
mod naming;
mod staging;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::ExtractError;
use super::detector::{
    ArchiveFormat, detect_format_by_magic, is_non_archive_zip_container, lowercase_extension,
};
use super::paths::is_work_dir_name;
use group::{build_single_file_group, collect_volume_group};
use naming::parse_volume_filename;
pub use staging::StagedArchive;

/// 分卷压缩类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VolumeKind {
    /// 单文件压缩包。
    Single,
    /// 数字分卷，如 `*.7z.001` / `*.001` / `*.7z.001.pdf`。
    NumericSplit,
    /// 新式 RAR 分卷，如 `*.part1.rar` / `*.part01.rar` / `*.part1.mp4`。
    RarPart,
    /// 旧式 RAR 分卷，如 `*.rar` + `*.r00`, `*.r01`。
    RarLegacy,
    /// 分卷 ZIP，如 `*.z01`, `*.z02`, ..., `*.zip`。
    ZipSplit,
}

/// 单个分卷文件记录。
#[derive(Debug, Clone)]
pub struct VolumePart {
    /// 原始文件路径。
    pub path: PathBuf,
    /// 供 7z 识别的标准文件名（staging 时使用）。
    pub canonical_name: String,
}

/// 一组逻辑上属于同一个压缩包（单卷或分卷集合）的元信息。
#[derive(Debug, Clone)]
pub struct ArchiveGroup {
    /// 应传递给 7z 的入口卷原始路径。
    pub entry_path: PathBuf,
    /// 所有属于该压缩包的原始文件路径（含入口卷）。
    pub all_parts: Vec<PathBuf>,
    /// 排序后的分卷详情。
    pub parts: Vec<VolumePart>,
    /// 真实压缩格式（优先基于魔数检测）。
    pub detected_format: ArchiveFormat,
    /// 分卷类型。
    pub volume_kind: VolumeKind,
    /// 是否存在后缀名伪装 / 追加假后缀。
    pub is_disguised: bool,
    /// 原始文件名是否不符合 7z 标准命名，需要硬链接 staging。
    pub needs_staging: bool,
    /// 检测到的缺失分卷说明。
    pub missing_parts: Vec<String>,
}

impl ArchiveGroup {
    pub fn is_multivolume(&self) -> bool {
        self.volume_kind != VolumeKind::Single || self.all_parts.len() > 1
    }

    /// 对于多卷数字分卷（如 `.7z.001`）不强制传 `-t`，由 7z 自动按 `.001` 拼接分卷再识别内部格式；
    /// 对于单文件且已识别格式的压缩包，若需要 staging，返回对应 `-t` 提示。
    pub fn format_hint(&self) -> Option<&'static str> {
        match self.volume_kind {
            // staging 已赋予标准扩展名，同时配合 `-t` 更稳妥
            VolumeKind::Single if self.needs_staging => self.detected_format.seven_zip_type(),
            // 分卷压缩让 7z 依赖标准分卷扩展名自动拼接所有卷
            _ => None,
        }
    }

    /// 存在缺失分卷时返回 `MissingVolume` 错误。
    pub fn ensure_complete(&self, nested: bool) -> Result<(), ExtractError> {
        if self.missing_parts.is_empty() {
            return Ok(());
        }
        let missing = self.missing_parts.join(", ");
        Err(ExtractError::MissingVolume(if nested {
            format!(
                "嵌套压缩包 {} 缺少分卷: {missing}",
                self.entry_path.display()
            )
        } else {
            format!("缺少以下分卷: {missing}")
        }))
    }
}

/// 分析用户指定的任意文件（可以是单文件、伪装后缀文件或任意一个分卷），
/// 返回完整的 `ArchiveGroup`。
pub fn analyze_archive_path(path: &Path) -> Result<ArchiveGroup, ExtractError> {
    if !path.exists() {
        return Err(ExtractError::SourceNotFound(path.display().to_string()));
    }
    if !path.is_file() {
        return Err(ExtractError::InvalidArchive(format!(
            "路径不是文件: {}",
            path.display()
        )));
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ExtractError::InvalidArchive("无效的文件名".to_string()))?;

    if let Some(parsed) = parse_volume_filename(file_name)
        && let Some(group) = collect_volume_group(path, &parsed)?
    {
        return Ok(group);
    }

    // 单文件压缩包处理
    Ok(build_single_file_group(path))
}

/// 递归扫描目录中的所有待解压压缩包（用于嵌套压缩解压）。
/// - 自动将同一组多卷文件合并为一个 `ArchiveGroup`，避免重复解压；
/// - 通过魔数识别被更改后缀的嵌套压缩包；
/// - 跳过 `.vnbox_stage_*` / `.vnbox_hold_*` 临时目录及非压缩包 ZIP 容器（如 `.docx` / `.jar`）。
pub fn discover_archives_in_dir(dir: &Path, skip_paths: &HashSet<PathBuf>) -> Vec<ArchiveGroup> {
    let mut files = Vec::new();
    collect_files_recursive(dir, &mut files);
    files.sort();

    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut groups = Vec::new();

    for file in files {
        let canon = canonicalize_or_self(&file);
        if visited.contains(&canon) || skip_paths.contains(&canon) {
            continue;
        }

        // 先尝试按分卷组识别
        let volume_group = file
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(parse_volume_filename)
            .and_then(|parsed| collect_volume_group(&file, &parsed).ok().flatten());
        if let Some(group) = volume_group {
            let mut any_skipped = false;
            for part in &group.all_parts {
                let part_canon = canonicalize_or_self(part);
                any_skipped |= skip_paths.contains(&part_canon);
                visited.insert(part_canon);
            }
            if !any_skipped && is_valid_nested_candidate(&group) {
                groups.push(group);
            }
            continue;
        }

        // 单文件魔数检测
        visited.insert(canon);
        let Some(fmt) = detect_format_by_magic(&file).ok().flatten() else {
            continue;
        };
        // 跳过 ZIP 容器类非压缩包（如 .docx, .jar, .apk 等）
        if fmt == ArchiveFormat::Zip
            && is_non_archive_zip_container(&lowercase_extension(&file).unwrap_or_default())
        {
            continue;
        }
        // ISO 镜像一般比较特殊，但在游戏发布中也常见；只有魔数命中才处理
        groups.push(build_single_file_group(&file));
    }

    groups
}

fn is_valid_nested_candidate(group: &ArchiveGroup) -> bool {
    if group.detected_format == ArchiveFormat::Unknown {
        // 真实压缩分卷（含头部加密 7z/RAR）至少能命中魔数或已知压缩扩展名；
        // 跳过纯游戏资源分块（如 `root.pfs.001/.002`、`bgm.part1.ogg/.part2.ogg`）。
        return false;
    }
    // 检查是否为非压缩包 ZIP 容器
    !(group.detected_format == ArchiveFormat::Zip
        && group.volume_kind == VolumeKind::Single
        && is_non_archive_zip_container(
            &lowercase_extension(&group.entry_path).unwrap_or_default(),
        ))
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_work_dir_name)
        {
            continue;
        }
        if file_type.is_dir() {
            collect_files_recursive(&path, out);
        } else if file_type.is_file() {
            out.push(path);
        }
    }
}

pub fn canonicalize_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}
