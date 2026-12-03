use super::VolumeKind;
use crate::extractor::detector::ArchiveFormat;

/// ZipSplit 中主卷 `.zip` 的序号（排在所有 `.zNN` 之后）。
pub(super) const ZIP_MAIN_INDEX: u32 = u32::MAX;

/// 解析出的单个文件分卷命名模式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedVolumeName {
    /// 分卷公共前缀（小写归一化用于匹配同组兄弟文件）。
    pub group_key: String,
    /// 分卷类型。
    pub kind: VolumeKind,
    /// 序号（NumericSplit / RarPart 从 1 开始；RarLegacy: .rar=0, .r00=1..；ZipSplit: .z01=1.., .zip=`ZIP_MAIN_INDEX`）。
    pub index: u32,
    /// 数字位宽（如 `001` 为 3，`01` 为 2）。
    pub digit_width: usize,
    /// 追加在真实后缀之后的伪装后缀（如 `.pdf` / `.删掉`，不含点；无则为 None）。
    pub fake_suffix: Option<String>,
    /// 内部扩展名（如 `game.7z.001` 中的 `7z`，或 `game.part1.mp4` 中的 `mp4`）。
    pub inner_ext: Option<String>,
}

/// 尝试将 `file_name` 解析为分卷命名模式（支持追加假后缀与替换扩展名）。
pub(super) fn parse_volume_filename(file_name: &str) -> Option<ParsedVolumeName> {
    // 1. 先按原文件名直接匹配标准分卷模式
    // 2. 尝试剥离末尾一层假后缀（如 `.pdf`, `.mp4`, `.bak`, `.删掉`），再匹配标准分卷模式
    parse_standard_volume_name(file_name, None).or_else(|| {
        let (prefix, last_ext) = file_name.rsplit_once('.')?;
        if prefix.is_empty() || last_ext.is_empty() {
            return None;
        }
        parse_standard_volume_name(prefix, Some(last_ext.to_string()))
    })
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// 匹配标准分卷命名：
/// - `*.part<N>.<ext>` (RarPart，包括替换后缀的 `*.part1.mp4`)
/// - `*.<NNN>` (NumericSplit，至少 3 位纯数字，如 `.001`, `.002`, `.0001`)
/// - `*.z<NN>` / `*.zip` (ZipSplit)
/// - `*.r<NN>` / `*.rar` (RarLegacy)
fn parse_standard_volume_name(name: &str, fake_suffix: Option<String>) -> Option<ParsedVolumeName> {
    let (before_ext, ext) = name.rsplit_once('.')?;
    if before_ext.is_empty() || ext.is_empty() {
        return None;
    }
    let ext_lower = ext.to_ascii_lowercase();

    let make = |kind: VolumeKind,
                stem: &str,
                index: u32,
                digit_width: usize,
                inner_ext: Option<String>| {
        let tag = match kind {
            VolumeKind::RarPart => "rarpart",
            VolumeKind::NumericSplit => "num",
            VolumeKind::ZipSplit => "zipsplit",
            VolumeKind::RarLegacy => "rarlegacy",
            VolumeKind::Single => "single",
        };
        Some(ParsedVolumeName {
            group_key: format!(
                "{tag}:{}|{}",
                stem.to_ascii_lowercase(),
                fake_suffix.as_deref().unwrap_or("").to_ascii_lowercase()
            ),
            kind,
            index,
            digit_width,
            fake_suffix: fake_suffix.clone(),
            inner_ext,
        })
    };

    // Pattern A: `<stem>.part<digits>.<ext>`
    if let Some((stem, part_seg)) = before_ext.rsplit_once('.')
        && !stem.is_empty()
        && part_seg
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("part"))
        && all_digits(&part_seg[4..])
        && let Ok(index) = part_seg[4..].parse::<u32>()
        && index >= 1
    {
        return make(
            VolumeKind::RarPart,
            stem,
            index,
            part_seg.len() - 4,
            Some(ext_lower),
        );
    }

    // Pattern B: NumericSplit `*.001`, `*.002`, `*.7z.001`, `*.zip.001` (3+ digits)
    if ext.len() >= 3
        && all_digits(ext)
        && let Ok(index) = ext.parse::<u32>()
        && index >= 1
    {
        let inner_ext = before_ext
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .filter(|e| ArchiveFormat::from_extension(e).is_some());
        return make(
            VolumeKind::NumericSplit,
            before_ext,
            index,
            ext.len(),
            inner_ext,
        );
    }

    // Pattern C: ZipSplit `*.z01`, `*.z02`, ... or `*.zip`
    if ext_lower == "zip" {
        return make(
            VolumeKind::ZipSplit,
            before_ext,
            ZIP_MAIN_INDEX,
            2,
            Some("zip".into()),
        );
    }
    if let Some(num) = ext_lower.strip_prefix('z')
        && num.len() >= 2
        && all_digits(num)
        && let Ok(index) = num.parse::<u32>()
        && index >= 1
    {
        return make(
            VolumeKind::ZipSplit,
            before_ext,
            index,
            num.len(),
            Some("zip".into()),
        );
    }

    // Pattern D: RarLegacy `*.rar` + `*.r00`, `*.r01`, ...
    if ext_lower == "rar" {
        return make(VolumeKind::RarLegacy, before_ext, 0, 2, Some("rar".into()));
    }
    if let Some(num) = ext_lower.strip_prefix('r')
        && num.len() == 2
        && all_digits(num)
        && let Ok(num) = num.parse::<u32>()
    {
        // .rar = 0, .r00 = 1, .r01 = 2 ...
        return make(
            VolumeKind::RarLegacy,
            before_ext,
            num + 1,
            2,
            Some("rar".into()),
        );
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str) -> (VolumeKind, u32, Option<String>) {
        let p = parse_volume_filename(name).unwrap_or_else(|| panic!("{name} should parse"));
        (p.kind, p.index, p.fake_suffix)
    }

    #[test]
    fn parses_standard_and_disguised_volume_names() {
        assert_eq!(parse("game.7z.002"), (VolumeKind::NumericSplit, 2, None));
        assert_eq!(
            parse("game.7z.002.pdf"),
            (VolumeKind::NumericSplit, 2, Some("pdf".into()))
        );
        assert_eq!(parse("game.part03.rar"), (VolumeKind::RarPart, 3, None));
        assert_eq!(parse("game.Part1.mp4"), (VolumeKind::RarPart, 1, None));
        assert_eq!(parse("game.z01"), (VolumeKind::ZipSplit, 1, None));
        assert_eq!(
            parse("game.zip"),
            (VolumeKind::ZipSplit, ZIP_MAIN_INDEX, None)
        );
        assert_eq!(parse("game.r00"), (VolumeKind::RarLegacy, 1, None));
        assert_eq!(
            parse("game.rar.删掉"),
            (VolumeKind::RarLegacy, 0, Some("删掉".into()))
        );
        assert!(parse_volume_filename("game.exe").is_none());
        assert!(parse_volume_filename("game.01").is_none());
        // part0 不得作为 RarPart 解析（.rar 会退化为 RarLegacy 并在无 .r00 时按单文件处理）
        assert_eq!(parse("game.part0.rar"), (VolumeKind::RarLegacy, 0, None));
        assert!(parse_volume_filename("game.part00.mp4").is_none());
    }

    #[test]
    fn group_key_separates_stems_and_fake_suffixes() {
        let a = parse_volume_filename("Game.7z.001").unwrap();
        let b = parse_volume_filename("game.7z.002").unwrap();
        let c = parse_volume_filename("game.7z.003.pdf").unwrap();
        assert_eq!(a.group_key, b.group_key);
        assert_ne!(a.group_key, c.group_key);
    }
}
