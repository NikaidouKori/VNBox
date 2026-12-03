use std::path::Path;
use std::sync::LazyLock;

use pelite::resources::version_info::Visit;
use pelite::{FileMap, PeFile};
use regex::Regex;

const GENERIC_STEMS: &[&str] = &[
    "game",
    "games",
    "start",
    "launch",
    "launcher",
    "main",
    "app",
    "application",
    "play",
    "player",
    "runner",
    "engine",
    "system",
    "bgi",
    "siglusengine",
    "cmvs32",
    "cmvs64",
    "advhd",
    "krkr",
    "krkrz",
    "tvpwin32",
    "nw",
    "rgss",
    "system40",
    "setup",
    "install",
    "installer",
    "autorun",
    "config",
    "patch",
    "loader",
    "chs",
    "cn",
    "jp",
    "en",
    "bin",
    "win32",
    "win64",
    "x86",
    "x64",
    "release",
    "extractedgame",
    "未命名游戏",
    "开始游戏",
    "启动游戏",
];

const BOILERPLATE_TITLE_SUBSTRINGS: &[&str] = &[
    "tvp(kirikiri)",
    "scripting platform for win32",
    "buriko general interpreter",
    "rgss player",
    "bootstrap packaged game",
    "windows installer",
    "installshield",
    "inno setup",
    "todo:",
    "<file description>",
    "<product name>",
];

const BOILERPLATE_TITLE_EXACT: &[&str] = &[
    "nw.js",
    "nwjs",
    "node-webkit",
    "electron",
    "unity",
    "unityplayer",
    "unreal engine",
    "siglusengine",
    "ethornell",
    "catsystem2",
    "cat system 2",
    "artemis",
    "yu-ris",
    "ren'py",
    "renpy",
    "microsoft® windows® operating system",
];

const BOILERPLATE_VENDOR_SUBSTRINGS: &[&str] = &[
    "w.dee",
    "microsoft",
    "unity technologies",
    "epic games",
    "node-webkit",
    "electron",
    "github, inc",
    "enterbrain",
    "gotcha gotcha games",
    "borland",
    "embarcadero",
    "inno setup",
    "installshield",
    "todo:",
    "<company name>",
    "defaultcompany",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawPeStrings {
    pub product_names: Vec<String>,
    pub file_descriptions: Vec<String>,
    pub company_names: Vec<String>,
    pub original_filenames: Vec<String>,
    pub internal_names: Vec<String>,
    pub legal_copyrights: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExePeMetadata {
    /// 清洗掉引擎壳词与通用占位符后的候选游戏名（按优先级排序：`ProductName` -> `FileDescription` -> `OriginalFilename` 词干）
    pub candidate_titles: Vec<String>,
    /// 清洗后的开发商 / 会社名（源自 `CompanyName` 或 `LegalCopyright`）
    pub developer: Option<String>,
    /// 非通用的原始可执行文件名
    pub original_exe_name: Option<String>,
    /// 由公版引擎壳特征识别出的引擎名称
    pub detected_engine: Option<&'static str>,
}

impl ExePeMetadata {
    pub fn primary_title(&self) -> Option<&str> {
        self.candidate_titles.first().map(String::as_str)
    }
}

fn clean_utf16_slice(slice: &[u16]) -> String {
    let nul_trimmed = match slice.iter().position(|&c| c == 0) {
        Some(pos) => &slice[..pos],
        None => slice,
    };
    String::from_utf16_lossy(nul_trimmed)
        .trim()
        .trim_matches('\u{feff}')
        .trim()
        .to_string()
}

fn push_unique(vec: &mut Vec<String>, val: String) {
    if !val.is_empty() && !vec.iter().any(|existing| existing == &val) {
        vec.push(val);
    }
}

struct VersionVisitor<'a>(&'a mut RawPeStrings);

impl Visit<'_> for VersionVisitor<'_> {
    fn string(&mut self, key: &[u16], value: &[u16]) {
        let k = clean_utf16_slice(key);
        let v = clean_utf16_slice(value);
        if v.is_empty() {
            return;
        }
        match k.as_str() {
            "ProductName" => push_unique(&mut self.0.product_names, v),
            "FileDescription" => push_unique(&mut self.0.file_descriptions, v),
            "CompanyName" => push_unique(&mut self.0.company_names, v),
            "OriginalFilename" => push_unique(&mut self.0.original_filenames, v),
            "InternalName" => push_unique(&mut self.0.internal_names, v),
            "LegalCopyright" => push_unique(&mut self.0.legal_copyrights, v),
            _ => {}
        }
    }
}

/// 读取 PE 可执行文件的原始 `VS_VERSION_INFO` 字符串表（兼容 32 位 `PE32` 与 64 位 `PE32+`）。
pub fn read_raw_pe_strings(exe_path: &Path) -> Option<RawPeStrings> {
    let map = FileMap::open(exe_path).ok()?;
    let pe = PeFile::from_bytes(map.as_ref()).ok()?;
    let resources = pe.resources().ok()?;
    let version_info = resources.version_info().ok()?;

    let mut raw = RawPeStrings::default();
    version_info.visit(&mut VersionVisitor(&mut raw));
    Some(raw)
}

fn strip_exe_ext(name: &str) -> &str {
    let trimmed = name.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() > 4 {
        let tail = &bytes[bytes.len() - 4..];
        if tail.eq_ignore_ascii_case(b".exe") || tail.eq_ignore_ascii_case(b".dll") {
            return trimmed[..bytes.len() - 4].trim();
        }
    }
    trimmed
}

/// 判断给定标题、目录名或文件名词干是否属于无区分度的通用命名（如 `Game`、`Start.exe`、`未命名游戏`）。
pub fn is_generic_game_label(raw: &str) -> bool {
    let leaf = raw
        .trim()
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let stem = strip_exe_ext(&leaf).trim();
    if stem.is_empty() {
        return true;
    }
    let low = stem.to_lowercase();
    if GENERIC_STEMS.contains(&low.as_str()) {
        return true;
    }
    // 例如 `game1`、`game_cn`、`start_chs`
    let stripped_lang = low
        .trim_end_matches("_chs")
        .trim_end_matches("_cht")
        .trim_end_matches("_cn")
        .trim_end_matches("_jp")
        .trim_end_matches("_en");
    GENERIC_STEMS.contains(&stripped_lang)
}

fn detect_engine_from_raw(raw: &RawPeStrings) -> Option<&'static str> {
    let all = raw
        .product_names
        .iter()
        .chain(&raw.file_descriptions)
        .chain(&raw.company_names)
        .chain(&raw.internal_names)
        .chain(&raw.original_filenames);

    for item in all {
        let low = item.to_lowercase();
        if low.contains("tvp(kirikiri)") || low.contains("kirikiri") || low == "w.dee" {
            return Some("Kirikiri");
        }
        if low.contains("siglusengine") {
            return Some("SiglusEngine");
        }
        if low.contains("buriko general interpreter") || low.contains("ethornell") {
            return Some("BGI / Ethornell");
        }
        if low.contains("rgss player") || low.starts_with("rgss") {
            return Some("RPG Maker");
        }
        if low == "nw.js" || low.contains("node-webkit") {
            return Some("NW.js");
        }
        if low.contains("catsystem2") || low.contains("cat system 2") {
            return Some("CatSystem2");
        }
        if low.contains("yu-ris") {
            return Some("YU-RIS");
        }
        if low.contains("unityplayer") || low.contains("unity technologies") {
            return Some("Unity");
        }
        if low.contains("unreal engine") || low.contains("bootstrap packaged game") {
            return Some("Unreal Engine");
        }
    }
    None
}

fn is_valid_game_title_candidate(val: &str) -> bool {
    let trimmed = strip_exe_ext(val).trim();
    if trimmed.chars().count() < 2 || is_generic_game_label(trimmed) {
        return false;
    }
    let low = trimmed.to_lowercase();
    if BOILERPLATE_TITLE_EXACT.contains(&low.as_str()) {
        return false;
    }
    if BOILERPLATE_TITLE_SUBSTRINGS
        .iter()
        .any(|sub| low.contains(sub))
    {
        return false;
    }
    // 排除纯版本号字符串（如 `1.0.0.0`）
    if trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'v' | 'V' | '-' | '_'))
    {
        return false;
    }
    true
}

fn is_valid_vendor_candidate(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.chars().count() < 2 || is_generic_game_label(trimmed) {
        return false;
    }
    let low = trimmed.to_lowercase();
    !BOILERPLATE_VENDOR_SUBSTRINGS
        .iter()
        .any(|sub| low.contains(sub))
}

/// 从 `LegalCopyright`（如 `(C) 2020 ゆずソフト All Rights Reserved.`）中提取会社/社团名。
pub fn extract_brand_from_copyright(raw_copyright: &str) -> Option<String> {
    static COPYRIGHT_NOISE_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)all\s+rights\s+reserved\.?|copyright(?:\s*\(c\))?|\(c\)|（c）|©")
            .expect("valid copyright regex")
    });
    let s = COPYRIGHT_NOISE_RE.replace_all(raw_copyright.trim(), " ");

    // 去除常见年份区间（如 `1999-2026`、`2020`）
    let tokens: Vec<&str> = s
        .split_whitespace()
        .filter(|tok| {
            let clean = tok.trim_matches(|c: char| matches!(c, ',' | '.' | '-' | '/' | '・'));
            if clean.is_empty() {
                return false;
            }
            let is_year_or_span = clean
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == '/' || c == '~')
                && clean.len() >= 4;
            !is_year_or_span
        })
        .collect();

    let joined = tokens
        .join(" ")
        .trim_matches(|c: char| matches!(c, ',' | '.' | '/' | '-' | ':' | ';' | ' '))
        .to_string();

    if joined.chars().count() >= 2
        && joined.chars().count() <= 40
        && is_valid_vendor_candidate(&joined)
    {
        Some(joined)
    } else {
        None
    }
}

/// 分析并清洗原始 PE 版本字符串，分离出真实游戏名、原始文件名、开发商及引擎类型。
pub fn analyze_raw_pe_strings(raw: &RawPeStrings) -> ExePeMetadata {
    let detected_engine = detect_engine_from_raw(raw);
    let mut candidate_titles = Vec::new();

    for src in raw.product_names.iter().chain(&raw.file_descriptions) {
        let cleaned = strip_exe_ext(src).trim().to_string();
        if is_valid_game_title_candidate(&cleaned) {
            push_unique(&mut candidate_titles, cleaned);
        }
    }

    let mut original_exe_name: Option<String> = None;
    for raw_fn in raw.original_filenames.iter().chain(&raw.internal_names) {
        let leaf = raw_fn
            .trim()
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        let stem = strip_exe_ext(&leaf).trim().to_string();
        if is_valid_game_title_candidate(&stem) {
            if original_exe_name.is_none() {
                original_exe_name = Some(if leaf.to_ascii_lowercase().ends_with(".exe") {
                    leaf
                } else {
                    format!("{stem}.exe")
                });
            }
            push_unique(&mut candidate_titles, stem);
        }
    }

    let developer = raw
        .company_names
        .iter()
        .find(|c| is_valid_vendor_candidate(c))
        .map(|c| c.trim().to_string())
        .or_else(|| {
            raw.legal_copyrights
                .iter()
                .find_map(|lc| extract_brand_from_copyright(lc))
        });

    ExePeMetadata {
        candidate_titles,
        developer,
        original_exe_name,
        detected_engine,
    }
}

/// 一站式读取并清洗指定 `.exe` 的 PE 版本资源信息。
pub fn probe_exe_metadata(exe_path: &Path) -> Option<ExePeMetadata> {
    let raw = read_raw_pe_strings(exe_path)?;
    Some(analyze_raw_pe_strings(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_real_bundled_7z_exe_version_resource() {
        let exe_path = crate::util::resolve_resource_file(None, &["7z"], "7z.exe")
            .expect("bundled 7z.exe should exist");
        let raw = read_raw_pe_strings(&exe_path).expect("7z.exe should contain VS_VERSION_INFO");
        assert!(raw.product_names.iter().any(|s| s.contains("7-Zip")));
        assert!(raw.company_names.iter().any(|s| s.contains("Igor Pavlov")));

        let meta = analyze_raw_pe_strings(&raw);
        assert!(meta.primary_title().is_some_and(|t| t.starts_with("7-Zip")));
        assert!(
            meta.developer
                .as_deref()
                .is_some_and(|d| d.contains("Igor Pavlov"))
        );
    }

    #[test]
    fn filters_kirikiri_boilerplate_while_extracting_copyright_brand_and_orig_exe() {
        // 模拟玩家把 `SenrenBanka.exe` 重命名为 `Game.exe` 且 CompanyName 为公版吉里吉里作者的情况
        let raw = RawPeStrings {
            product_names: vec!["TVP(KIRIKIRI) 2 core".to_string()],
            file_descriptions: vec!["千恋＊万花".to_string()],
            company_names: vec!["W.Dee".to_string()],
            original_filenames: vec!["SenrenBanka.exe".to_string()],
            internal_names: vec![],
            legal_copyrights: vec![
                "Copyright (C) 2016 ゆずソフト All Rights Reserved.".to_string(),
            ],
        };

        let meta = analyze_raw_pe_strings(&raw);
        assert_eq!(meta.detected_engine, Some("Kirikiri"));
        assert_eq!(meta.primary_title(), Some("千恋＊万花"));
        assert_eq!(meta.original_exe_name.as_deref(), Some("SenrenBanka.exe"));
        assert_eq!(meta.developer.as_deref(), Some("ゆずソフト"));
        assert!(meta.candidate_titles.contains(&"SenrenBanka".to_string()));
        assert!(
            !meta
                .candidate_titles
                .iter()
                .any(|t| t.to_lowercase().contains("kirikiri"))
        );
    }

    #[test]
    fn detects_generic_labels_accurately() {
        assert!(is_generic_game_label("Game.exe"));
        assert!(is_generic_game_label("game"));
        assert!(is_generic_game_label("D:\\VN\\game\\Start_chs.exe"));
        assert!(is_generic_game_label("SiglusEngine.exe"));
        assert!(!is_generic_game_label("SenrenBanka.exe"));
        assert!(!is_generic_game_label("喫茶ステラと死神の蝶"));
    }
}
