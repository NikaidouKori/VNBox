use std::path::Path;

/// 游戏目录外的系统工具/浏览器进程：即便由启动器（如点击官网/说明文档）拉起，也不应被当作游戏本体跟踪。
const IGNORED_EXTERNAL_EXES: &[&str] = &[
    "conhost.exe",
    "explorer.exe",
    "notepad.exe",
    "wordpad.exe",
    "mspaint.exe",
    "hh.exe",
    "winhlp32.exe",
    "werfault.exe",
    "wermgr.exe",
    "dllhost.exe",
    "rundll32.exe",
    "openwith.exe",
    "consent.exe",
    "splwow64.exe",
    "backgroundtaskhost.exe",
    "runtimebroker.exe",
    "searchhost.exe",
    "taskkill.exe",
    "msiexec.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "arc.exe",
    "iexplore.exe",
    "leproc.exe",
];

/// 不允许作为目录监控根路径的过宽系统目录（其子目录允许）。
const BROAD_SYSTEM_DIRS: &[&str] = &[
    "c:\\windows\\",
    "c:\\windows\\system32\\",
    "c:\\windows\\syswow64\\",
    "c:\\program files\\",
    "c:\\program files (x86)\\",
    "c:\\users\\",
];

pub(super) fn normalize_win_path(raw: &str) -> String {
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    stripped.replace('/', "\\").to_ascii_lowercase()
}

fn normalize_dir_prefix(path: &Path) -> Option<String> {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut norm = normalize_win_path(&resolved.to_string_lossy());
    let trimmed = norm.trim_end_matches('\\');
    // 排除盘符根目录（如 `c:`）或空路径
    if trimmed.is_empty() || (trimmed.len() == 2 && trimmed.ends_with(':')) {
        return None;
    }
    norm = format!("{trimmed}\\");
    if BROAD_SYSTEM_DIRS.contains(&norm.as_str()) {
        return None;
    }
    Some(norm)
}

/// 收集应纳入监控的游戏目录前缀（优先 `install_dir`，若启动程序位于外部则一并纳入其所在目录）。
pub(super) fn collect_watch_dirs(install_dir: Option<&Path>, exe_path: &Path) -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(dir) = install_dir
        && !dir.as_os_str().is_empty()
        && let Some(norm) = normalize_dir_prefix(dir)
    {
        dirs.push(norm);
    }
    if let Some(parent) = exe_path.parent()
        && let Some(norm) = normalize_dir_prefix(parent)
    {
        dirs.push(norm);
    }

    // 去重并移除已被更上层监控目录覆盖的子目录
    dirs.sort_by_key(|d| d.len());
    let mut deduped: Vec<String> = Vec::new();
    for dir in dirs {
        if !deduped.iter().any(|existing| dir.starts_with(existing)) {
            deduped.push(dir);
        }
    }
    deduped
}

pub(super) fn is_in_watch_dirs(image_path: &str, watch_dirs: &[String]) -> bool {
    if watch_dirs.is_empty() {
        return false;
    }
    let norm = normalize_win_path(image_path);
    watch_dirs.iter().any(|prefix| norm.starts_with(prefix))
}

pub(super) fn is_ignored_external_exe(exe_name: &str) -> bool {
    let lower = exe_name.to_ascii_lowercase();
    IGNORED_EXTERNAL_EXES.contains(&lower.as_str())
}

pub(super) fn is_le_proc_exe(exe_name: &str) -> bool {
    exe_name.eq_ignore_ascii_case("leproc.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_watch_dirs_dedupes_and_rejects_broad_roots() {
        let temp = std::env::temp_dir().join("vnbox_watch_dir_test");
        let sub = temp.join("bin");
        let _ = std::fs::create_dir_all(&sub);
        let exe = sub.join("Launcher.exe");

        let dirs = collect_watch_dirs(Some(&temp), &exe);
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].ends_with("vnbox_watch_dir_test\\"));

        let root_dirs = collect_watch_dirs(
            Some(Path::new(r"C:\")),
            Path::new(r"C:\Windows\notepad.exe"),
        );
        assert!(root_dirs.is_empty());

        let _ = std::fs::remove_dir_all(&temp);
    }
}
