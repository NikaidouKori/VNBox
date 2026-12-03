use std::path::{Path, PathBuf};

use crate::util::resource_dir_candidates;

const LE_PROC_FILENAME: &str = "LEProc.exe";
const REQUIRED_LE_FILES: &[&str] = &[
    LE_PROC_FILENAME,
    "LEConfig.xml",
    "LECommonLibrary.dll",
    "LoaderDll.dll",
    "LocaleEmulator.dll",
];

const DEFAULT_LE_GUID: &str = "e746e35a-8304-4e50-8724-a6e976bf59cd";

/// 内置 `resources/LE/LEConfig.xml` 的固定区域 -> GUID 映射。
const LE_PROFILE_GUIDS: &[(&str, &str)] = &[
    ("ja-JP", DEFAULT_LE_GUID),
    ("ja-JP-admin", "b693ff6d-ef30-4b8e-b44c-b9fd516544e5"),
    ("zh-TW", "4a9f2d8b-61c3-4e2f-9b7a-83d1c5e42f10"),
    ("ko-KR", "7c3e1b94-52d8-4a6c-8e1f-29a4b7d63c21"),
    ("en-US", "9d6a4f12-83e5-4b7d-a2c9-51f8e3b74d32"),
];

/// 定位内置 `resources/LE/LEProc.exe`（校验核心 DLL 与配置齐全）。
pub fn resolve_le_proc(resource_dir: Option<&Path>) -> Result<PathBuf, String> {
    resource_dir_candidates(resource_dir, &["LE"])
        .into_iter()
        .find(|dir| {
            REQUIRED_LE_FILES
                .iter()
                .all(|name| dir.join(name).is_file())
        })
        .map(|dir| dir.join(LE_PROC_FILENAME))
        .ok_or_else(|| {
            "未找到完整的 Locale Emulator 组件（需包含 LEProc.exe、LEConfig.xml 与核心 DLL）。"
                .to_string()
        })
}

/// 将区域标识（如 `ja-JP` / `zh-TW`）映射为 `LEConfig.xml` 中对应的 GUID，未知值回退到日区默认预设。
pub fn resolve_profile_guid(profile: Option<&str>) -> &'static str {
    let Some(key) = profile.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_LE_GUID;
    };
    LE_PROFILE_GUIDS
        .iter()
        .find(|(code, guid)| code.eq_ignore_ascii_case(key) || guid.eq_ignore_ascii_case(key))
        .map(|(_, guid)| *guid)
        .unwrap_or(DEFAULT_LE_GUID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn bundled_le_config_contains_all_hardcoded_guids() {
        let le_proc = resolve_le_proc(None).expect("bundled resources/LE should exist");
        let config_xml = fs::read_to_string(le_proc.parent().unwrap().join("LEConfig.xml"))
            .expect("LEConfig.xml should be readable");

        for (code, guid) in LE_PROFILE_GUIDS {
            assert!(
                config_xml.contains(&format!("Guid=\"{guid}\"")),
                "LEConfig.xml missing Guid for {code}: {guid}"
            );
            assert_eq!(resolve_profile_guid(Some(code)), *guid);
            assert_eq!(resolve_profile_guid(Some(guid)), *guid);
        }
        assert_eq!(resolve_profile_guid(None), DEFAULT_LE_GUID);
        assert_eq!(resolve_profile_guid(Some("unknown")), DEFAULT_LE_GUID);
    }
}
