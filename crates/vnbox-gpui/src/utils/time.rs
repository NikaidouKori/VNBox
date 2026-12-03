use chrono::{DateTime, Local, SecondsFormat, Utc};

pub fn unix_to_iso(secs: i64) -> String {
    DateTime::<Utc>::from_timestamp(secs, 0)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 将 ISO 时间字符串格式化为「MM-DD HH:mm」本地时间短文本；无效或空时返回「从未」。
pub fn format_short_datetime(iso: Option<&str>) -> String {
    iso.map(str::trim)
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .map(|dt| dt.with_timezone(&Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "从未".to_string())
}
