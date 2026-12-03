//! 导入路径解析：压缩包解压目录推导、可执行文件拆分与标题识别输入选择。

use std::sync::LazyLock;

use regex::Regex;

const FALLBACK_FOLDER_NAME: &str = "ExtractedGame";

const GENERIC_EXE_NAMES: &[&str] = &[
    "game",
    "start",
    "launch",
    "launcher",
    "main",
    "app",
    "play",
    "runner",
    "engine",
    "system",
    "bgi",
    "siglusengine",
    "cmvs32",
    "cmvs64",
    "advhd",
    "krkr",
    "nw",
    "setup",
    "install",
    "autorun",
    "config",
    "patch",
    "loader",
    "chs",
    "cn",
];

const GENERIC_DIR_NAMES: &[&str] = &[
    "bin",
    "x64",
    "x86",
    "win32",
    "win64",
    "game",
    "games",
    "app",
    "system",
    "engine",
    "release",
    "build",
    "chs",
    "cn",
    "extractedgame",
];

static ARCHIVE_SUFFIX_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?i)\.part\d+\.rar$",
        r"(?i)\.part\d+$",
        r"(?i)\.(?:7z|zip|rar|tar)\.\d{3,}$",
        r"(?i)\.(?:tar|7z|zip|rar)\.(?:gz|bz2|xz|zst|lz4)$",
        r"(?i)\.(?:7z|zip|zipx|rar|tar|gz|gzip|tgz|bz2|bzip2|tbz|tbz2|xz|txz|zst|zstd|tzst|lz4|tlz4|iso|udf|cab|lzh|lha)$",
        r"(?i)\.(?:z\d{2,}|r\d{2,}|\d{3,})$",
    ]
    .into_iter()
    .map(|pat| Regex::new(pat).expect("valid archive suffix regex"))
    .collect()
});

static DISGUISED_EXT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.[^.\\/]+$").expect("valid disguised ext regex"));

static INVALID_FOLDER_CHARS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[<>:"/\\|?*]+"#).expect("valid invalid chars regex"));

fn is_drive_root_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_windows_drive_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn normalize_slashes(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut prev_slash = false;
    for ch in path.chars() {
        let is_slash = ch == '/' || ch == '\\';
        if is_slash {
            if !prev_slash {
                out.push('/');
                prev_slash = true;
            }
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

/// 拆分文件路径为目录与文件名（兼容 `/` 与 `\` 分隔符及盘符根目录）。
pub fn split_path(full_path: &str) -> (String, String) {
    let last_sep = full_path.rfind(['/', '\\']);
    let Some(last_sep) = last_sep else {
        return (String::new(), full_path.to_string());
    };

    let file_name = full_path[last_sep + 1..].to_string();
    let raw_dir = &full_path[..last_sep];
    if last_sep == 0 {
        return ("/".to_string(), file_name);
    }
    if is_drive_root_prefix(raw_dir) {
        return (format!("{raw_dir}\\"), file_name);
    }
    (raw_dir.to_string(), file_name)
}

pub fn is_executable_path(file_path: &str) -> bool {
    file_path.trim().to_ascii_lowercase().ends_with(".exe")
}

/// 由压缩包路径推导解压目标文件夹名：去除分卷 / 压缩扩展名与非法字符。
pub fn derive_archive_folder_name(archive_path: &str, is_disguised: bool) -> String {
    let (_, mut name) = split_path(archive_path.trim());
    if is_disguised {
        name = DISGUISED_EXT_RE.replace(&name, "").into_owned();
    }

    for pattern in ARCHIVE_SUFFIX_PATTERNS.iter() {
        let next = pattern.replace(&name, "").into_owned();
        if next != name && !next.trim().is_empty() {
            name = next;
        }
    }

    let cleaned = INVALID_FOLDER_CHARS_RE
        .replace_all(&name, " ")
        .trim_end_matches(['.', ' '])
        .trim()
        .to_string();
    if cleaned.is_empty() {
        FALLBACK_FOLDER_NAME.to_string()
    } else {
        cleaned
    }
}

/// 将选中的可执行文件解析为「安装目录 + 相对路径」：位于 `base_dir` 内时保留子目录结构。
pub fn resolve_executable_selection(
    selected_path: &str,
    base_dir: Option<&str>,
) -> (String, String) {
    let (file_dir, file_name) = split_path(selected_path);
    let Some(clean_base) = base_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return (file_dir, file_name);
    };

    let sep = if clean_base.contains('/') && !clean_base.contains('\\') {
        '/'
    } else {
        '\\'
    };
    let norm_base = normalize_slashes(clean_base)
        .trim_end_matches('/')
        .to_string();
    let norm_selected = normalize_slashes(selected_path);
    let windows = is_windows_drive_path(&norm_base);
    let base_parts: Vec<&str> = norm_base.split('/').collect();
    let selected_parts: Vec<&str> = norm_selected.split('/').collect();

    if selected_parts.len() > base_parts.len()
        && base_parts
            .iter()
            .zip(selected_parts.iter())
            .all(|(base_part, sel_part)| {
                if windows {
                    base_part.to_lowercase() == sel_part.to_lowercase()
                } else {
                    base_part == sel_part
                }
            })
    {
        let sep_str = sep.to_string();
        let rel = selected_parts[base_parts.len()..].join(&sep_str);
        if !rel.is_empty() {
            return (clean_base.to_string(), rel);
        }
    }
    (file_dir, file_name)
}

/// 为 Q4 标题提取模型选择待识别的原始名称（不使用压缩包文件名，不做传统规则清理）：
/// - 若 `.exe` 本身非通用启动器（如 `sanoba_witch_cn.exe`、`千恋万花_cn.exe`），直接传入该 `.exe` 文件名；
/// - 若 `.exe` 为通用启动器（如 `Game.exe`、`SiglusEngine.exe`），沿其上层目录查找首个非通用文件夹名。
pub fn select_name_extraction_input(exe_path: &str, extract_root_dir: Option<&str>) -> String {
    let (dir, file_name) = split_path(exe_path.trim());
    let trimmed_file = file_name.trim();
    let exe_stem = trimmed_file
        .rsplit_once('.')
        .map_or(trimmed_file, |(stem, _)| stem)
        .trim();
    let is_generic_exe = exe_stem.is_empty()
        || GENERIC_EXE_NAMES
            .iter()
            .any(|g| g.eq_ignore_ascii_case(exe_stem));

    if !is_generic_exe {
        return trimmed_file.to_string();
    }

    let norm_stop =
        extract_root_dir.map(|root| normalize_slashes(root).trim_end_matches('/').to_lowercase());

    let mut current_dir = dir.trim_end_matches(['/', '\\']).to_string();
    let mut first_folder_fallback = String::new();

    for _ in 0..3 {
        if current_dir.is_empty() || is_drive_root_prefix(&current_dir) {
            break;
        }
        let norm_current = normalize_slashes(&current_dir).to_lowercase();
        if norm_stop.as_deref() == Some(norm_current.as_str()) {
            break;
        }

        let (parent_dir, folder_name) = split_path(&current_dir);
        let trimmed_folder = folder_name.trim();
        if !trimmed_folder.is_empty() {
            if first_folder_fallback.is_empty() {
                first_folder_fallback = trimmed_folder.to_string();
            }
            if !GENERIC_DIR_NAMES
                .iter()
                .any(|g| g.eq_ignore_ascii_case(trimmed_folder))
            {
                return trimmed_folder.to_string();
            }
        }
        current_dir = parent_dir.trim_end_matches(['/', '\\']).to_string();
    }

    if !first_folder_fallback.is_empty() {
        return first_folder_fallback;
    }

    let immediate_dir = dir.trim_end_matches(['/', '\\']);
    if !immediate_dir.is_empty() && !is_drive_root_prefix(immediate_dir) {
        let (_, folder_name) = split_path(immediate_dir);
        let trimmed = folder_name.trim();
        if !trimmed.is_empty() && trimmed != FALLBACK_FOLDER_NAME {
            return trimmed.to_string();
        }
    }

    if trimmed_file.is_empty() {
        "未命名游戏".to_string()
    } else {
        trimmed_file.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_windows_and_unix_paths() {
        assert_eq!(
            split_path(r"D:\Games\Senren\game.exe"),
            (r"D:\Games\Senren".into(), "game.exe".into())
        );
        assert_eq!(
            split_path(r"C:\game.exe"),
            (r"C:\".into(), "game.exe".into())
        );
        assert_eq!(
            split_path("/opt/vn/game.exe"),
            ("/opt/vn".into(), "game.exe".into())
        );
    }

    #[test]
    fn derives_archive_folder_names() {
        assert_eq!(
            derive_archive_folder_name(r"D:\dl\千恋万花.part01.rar", false),
            "千恋万花"
        );
        assert_eq!(
            derive_archive_folder_name(r"D:\dl\game.7z.001", false),
            "game"
        );
        assert_eq!(
            derive_archive_folder_name(r"D:\dl\archive.7z.mp4", true),
            "archive"
        );
    }

    #[test]
    fn resolves_executable_inside_base_dir() {
        assert_eq!(
            resolve_executable_selection(r"D:\Games\VN\bin\Game.exe", Some(r"d:\games\vn")),
            (r"d:\games\vn".into(), r"bin\Game.exe".into())
        );
        assert_eq!(
            resolve_executable_selection(r"E:\Other\Game.exe", Some(r"D:\Games\VN")),
            (r"E:\Other".into(), "Game.exe".into())
        );
        // Unicode 大小写折叠后字节数变化的字符（İ / K）不应触发切片越界 panic
        assert_eq!(
            resolve_executable_selection(
                "D:\\Games\\i\u{307}\\bin\\Game.exe",
                Some("D:\\Games\\İ")
            ),
            ("D:\\Games\\İ".into(), r"bin\Game.exe".into())
        );
        assert_eq!(
            resolve_executable_selection("D:\\Games\\k\\Game.exe", Some("D:\\Games\\K")),
            ("D:\\Games\\K".into(), "Game.exe".into())
        );
    }

    #[test]
    fn selects_name_extraction_input() {
        assert_eq!(
            select_name_extraction_input(r"D:\Games\sanoba_witch_cn.exe", None),
            "sanoba_witch_cn.exe"
        );
        assert_eq!(
            select_name_extraction_input(r"D:\Games\千恋万花\bin\Game.exe", Some(r"D:\Games")),
            "千恋万花"
        );
        assert_eq!(
            select_name_extraction_input(r"D:\Games\千恋万花\Game.exe", Some(r"D:\Games\千恋万花")),
            "千恋万花"
        );
    }
}
