use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::naming::{ParsedVolumeName, ZIP_MAIN_INDEX, parse_volume_filename};
use super::{ArchiveGroup, VolumeKind, VolumePart};
use crate::extractor::ExtractError;
use crate::extractor::detector::{ArchiveFormat, detect_format_by_magic, lowercase_extension};
use crate::extractor::paths::file_name_string;

/// 构建单文件压缩包的 `ArchiveGroup`（基于魔数识别真实格式与后缀伪装）。
pub(super) fn build_single_file_group(path: &Path) -> ArchiveGroup {
    let ext_lower = lowercase_extension(path).unwrap_or_default();

    let (detected_format, is_disguised) = match detect_format_by_magic(path).ok().flatten() {
        Some(fmt) => (
            fmt,
            ext_lower.is_empty() || !fmt.matches_extension(&ext_lower),
        ),
        None => match ArchiveFormat::from_extension(&ext_lower) {
            Some(fmt) => (fmt, false),
            None => (ArchiveFormat::Unknown, false),
        },
    };

    let canonical_name = match detected_format.canonical_ext() {
        Some(ext) => format!("archive.{ext}"),
        None => file_name_string(path),
    };

    ArchiveGroup {
        entry_path: path.to_path_buf(),
        all_parts: vec![path.to_path_buf()],
        parts: vec![VolumePart {
            path: path.to_path_buf(),
            canonical_name,
        }],
        detected_format,
        volume_kind: VolumeKind::Single,
        is_disguised,
        needs_staging: is_disguised && detected_format.canonical_ext().is_some(),
        missing_parts: Vec::new(),
    }
}

/// 在同级目录收集属于同一分卷组的所有兄弟文件，并检查完整性与真实格式。
/// 返回 `Ok(None)` 表示它实际上不是多卷（例如单独的 `game.zip` 或 `game.rar`），应回退为单文件处理。
pub(super) fn collect_volume_group(
    anchor_path: &Path,
    anchor: &ParsedVolumeName,
) -> Result<Option<ArchiveGroup>, ExtractError> {
    let parent = anchor_path
        .parent()
        .ok_or_else(|| ExtractError::InvalidArchive("无法确定父目录".to_string()))?;

    // 按分卷序号去重并排序
    let mut by_index: BTreeMap<u32, (PathBuf, ParsedVolumeName)> = BTreeMap::new();
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(parsed) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(parse_volume_filename)
        else {
            continue;
        };
        if parsed.group_key == anchor.group_key && parsed.kind == anchor.kind {
            by_index.entry(parsed.index).or_insert((path, parsed));
        }
    }

    // 对于 `.zip` / `.rar`，只有真的存在 `.z01` 或 `.r00` 分卷兄弟时才视为分卷压缩；
    // 单独一个 `foo.zip` / `foo.rar` 应该作为 Single 处理。
    let is_split = match anchor.kind {
        VolumeKind::ZipSplit => by_index.keys().any(|&i| i != ZIP_MAIN_INDEX),
        VolumeKind::RarLegacy => by_index.keys().any(|&i| i > 0),
        _ => !by_index.is_empty(),
    };
    if !is_split {
        return Ok(None);
    }

    let ordered: Vec<(PathBuf, ParsedVolumeName)> = by_index.into_values().collect();
    let indices: BTreeSet<u32> = ordered.iter().map(|(_, p)| p.index).collect();

    let detected_format = detect_format_by_magic(&ordered[0].0)
        .ok()
        .flatten()
        .unwrap_or_else(|| match anchor.kind {
            VolumeKind::RarPart => {
                if ordered
                    .iter()
                    .any(|(_, p)| p.inner_ext.as_deref() == Some("rar"))
                {
                    ArchiveFormat::Rar
                } else {
                    ArchiveFormat::Unknown
                }
            }
            VolumeKind::RarLegacy => ArchiveFormat::Rar,
            VolumeKind::ZipSplit => ArchiveFormat::Zip,
            VolumeKind::NumericSplit => anchor
                .inner_ext
                .as_deref()
                .and_then(ArchiveFormat::from_extension)
                .unwrap_or(ArchiveFormat::Unknown),
            VolumeKind::Single => ArchiveFormat::Unknown,
        });

    // 判断是否伪装了后缀
    let is_disguised = ordered.iter().any(|(_, p)| {
        p.fake_suffix.is_some()
            || (p.kind == VolumeKind::RarPart
                && p.inner_ext.as_deref().is_some_and(|ext| ext != "rar"))
    });

    // 判断 7z 入口卷
    let entry_path = match anchor.kind {
        VolumeKind::ZipSplit => ordered
            .iter()
            .find(|(_, p)| p.index == ZIP_MAIN_INDEX)
            .unwrap_or(&ordered[0])
            .0
            .clone(),
        _ => ordered[0].0.clone(),
    };

    let digit_width = ordered
        .iter()
        .map(|(_, p)| p.digit_width)
        .max()
        .unwrap_or(3);
    let parts = ordered
        .iter()
        .map(|(path, parsed)| VolumePart {
            path: path.clone(),
            canonical_name: canonical_part_name(
                anchor.kind,
                detected_format,
                parsed.index,
                digit_width,
                path,
            ),
        })
        .collect();

    let rar_part_with_other_format = anchor.kind == VolumeKind::RarPart
        && !matches!(detected_format, ArchiveFormat::Rar | ArchiveFormat::Unknown);

    Ok(Some(ArchiveGroup {
        entry_path,
        all_parts: ordered.into_iter().map(|(p, _)| p).collect(),
        parts,
        detected_format,
        volume_kind: anchor.kind,
        is_disguised,
        needs_staging: is_disguised || rar_part_with_other_format,
        missing_parts: find_missing_parts(anchor.kind, &indices, digit_width),
    }))
}

/// 构建标准 canonical_name 供 staging 使用。
fn canonical_part_name(
    kind: VolumeKind,
    format: ArchiveFormat,
    index: u32,
    digit_width: usize,
    path: &Path,
) -> String {
    match kind {
        VolumeKind::NumericSplit => {
            let w = digit_width.max(3);
            match format.canonical_ext() {
                Some(ext) => format!("archive.{ext}.{index:0w$}"),
                None => format!("archive.{index:0w$}"),
            }
        }
        VolumeKind::RarPart if matches!(format, ArchiveFormat::Rar | ArchiveFormat::Unknown) => {
            let w = digit_width.max(1);
            format!("archive.part{index:0w$}.rar")
        }
        // 实际内容是 7z/zip 等却命名为 .part1.mp4 -> 规范化为数字分卷
        VolumeKind::RarPart => format!(
            "archive.{}.{index:03}",
            format.canonical_ext().unwrap_or("7z")
        ),
        VolumeKind::RarLegacy if index == 0 => "archive.rar".to_string(),
        VolumeKind::RarLegacy => format!("archive.r{:02}", index - 1),
        VolumeKind::ZipSplit if index == ZIP_MAIN_INDEX => "archive.zip".to_string(),
        VolumeKind::ZipSplit => format!("archive.z{index:02}"),
        VolumeKind::Single => file_name_string(path),
    }
}

/// 单次最多具体列举的缺失分卷数，防止日期/大编号后缀（如 `save.20250101`）触发 OOM。
const MAX_REPORTED_MISSING: usize = 10;

/// 检查缺失分卷，返回缺失分卷的后缀说明。
fn find_missing_parts(
    kind: VolumeKind,
    present: &BTreeSet<u32>,
    digit_width: usize,
) -> Vec<String> {
    let gaps = |label: &dyn Fn(u32) -> String| -> Vec<String> {
        let mut missing = Vec::new();
        let mut total_missing: u64 = 0;
        let mut prev: u32 = 0;
        for &idx in present.iter().filter(|&&i| i >= 1 && i != ZIP_MAIN_INDEX) {
            if idx > prev + 1 {
                let gap_start = prev + 1;
                let gap_end = idx - 1;
                total_missing += u64::from(gap_end - gap_start) + 1;
                let mut cur = gap_start;
                while cur <= gap_end && missing.len() < MAX_REPORTED_MISSING {
                    missing.push(label(cur));
                    cur += 1;
                }
            }
            prev = idx;
        }
        if total_missing > missing.len() as u64 {
            missing.push(format!("...（共缺失 {total_missing} 卷）"));
        }
        missing
    };

    match kind {
        VolumeKind::NumericSplit => {
            let w = digit_width.max(3);
            gaps(&|i| format!(".{i:0w$}"))
        }
        VolumeKind::RarPart => gaps(&|i| format!(".part{i:0digit_width$}.rar")),
        VolumeKind::RarLegacy => {
            let head = (!present.contains(&0)).then(|| ".rar".to_string());
            head.into_iter()
                .chain(gaps(&|i| format!(".r{:02}", i - 1)))
                .collect()
        }
        VolumeKind::ZipSplit => {
            let head = (!present.contains(&ZIP_MAIN_INDEX)).then(|| ".zip".to_string());
            head.into_iter()
                .chain(gaps(&|i| format!(".z{i:02}")))
                .collect()
        }
        VolumeKind::Single => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_parts_per_volume_kind() {
        let set = |items: &[u32]| items.iter().copied().collect::<BTreeSet<_>>();
        assert_eq!(
            find_missing_parts(VolumeKind::NumericSplit, &set(&[1, 3]), 3),
            [".002"]
        );
        assert_eq!(
            find_missing_parts(VolumeKind::RarPart, &set(&[2]), 2),
            [".part01.rar"]
        );
        assert_eq!(
            find_missing_parts(VolumeKind::RarLegacy, &set(&[2]), 2),
            [".rar", ".r00"]
        );
        assert_eq!(
            find_missing_parts(VolumeKind::ZipSplit, &set(&[2]), 2),
            [".zip", ".z01"]
        );
        assert!(find_missing_parts(VolumeKind::ZipSplit, &set(&[1, ZIP_MAIN_INDEX]), 2).is_empty());

        // 巨型数字后缀（如日期编号 save.20250101）不得 OOM 或长时间阻塞
        let huge = find_missing_parts(VolumeKind::NumericSplit, &set(&[20_250_101]), 8);
        assert_eq!(huge.len(), MAX_REPORTED_MISSING + 1);
        assert_eq!(huge[0], ".00000001");
        assert!(huge.last().unwrap().contains("20250100"));
    }
}
