use chrono::{DateTime, Local};

/// 将累计游玩秒数格式化为易读文本。
pub fn format_playtime(seconds: i64) -> String {
    if seconds <= 0 {
        return "尚未游玩".into();
    }
    if seconds < 60 {
        return "不足 1 分钟".into();
    }
    let total_minutes = seconds / 60;
    let (hours, mins) = (total_minutes / 60, total_minutes % 60);
    match (hours, mins) {
        (0, m) => format!("{m} 分钟"),
        (h, 0) => format!("{h} 小时"),
        (h, m) => format!("{h} 小时 {m} 分钟"),
    }
}

/// Unix 秒级时间戳格式化为本地「YYYY/MM/DD」；缺失时返回「暂无记录」。
pub fn format_unix_date(secs: Option<i64>) -> String {
    secs.and_then(|s| DateTime::from_timestamp(s, 0))
        .map(|dt| dt.with_timezone(&Local).format("%Y/%m/%d").to_string())
        .unwrap_or_else(|| "暂无记录".into())
}

/// 字节数格式化为易读体积；非正数返回 `None`。
pub fn format_bytes(bytes: i64) -> Option<String> {
    if bytes <= 0 {
        return None;
    }
    if bytes < 1024 {
        return Some(format!("{bytes} B"));
    }
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    Some(format!("{value:.1} {}", UNITS[unit]))
}

/// 拼接 Windows 路径（`base` 为空时直接返回 `leaf`）。
pub fn join_windows_path(base: &str, leaf: &str) -> String {
    let base = base.trim().trim_end_matches(['\\', '/']);
    if base.is_empty() {
        leaf.to_string()
    } else {
        format!("{base}\\{leaf}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playtime_formats() {
        assert_eq!(format_playtime(0), "尚未游玩");
        assert_eq!(format_playtime(30), "不足 1 分钟");
        assert_eq!(format_playtime(45 * 60), "45 分钟");
        assert_eq!(format_playtime(2 * 3600), "2 小时");
        assert_eq!(format_playtime(2 * 3600 + 5 * 60), "2 小时 5 分钟");
    }

    #[test]
    fn bytes_format() {
        assert_eq!(format_bytes(0), None);
        assert_eq!(format_bytes(512).as_deref(), Some("512 B"));
        assert_eq!(format_bytes(1536).as_deref(), Some("1.5 KB"));
    }

    #[test]
    fn windows_join() {
        assert_eq!(
            join_windows_path("D:\\Games\\", "a.exe"),
            "D:\\Games\\a.exe"
        );
        assert_eq!(join_windows_path("", "a.exe"), "a.exe");
    }
}
