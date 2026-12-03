//! 游玩统计模态框的展示格式化（聚合计算位于 `vnbox_core::services::stats`）。

use chrono::Weekday;

/// 星期中文短标签。
pub fn weekday_short_zh(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Mon => "周一",
        Weekday::Tue => "周二",
        Weekday::Wed => "周三",
        Weekday::Thu => "周四",
        Weekday::Fri => "周五",
        Weekday::Sat => "周六",
        Weekday::Sun => "周日",
    }
}

/// 将总时长拆分为大数字与单位（用于顶部 KPI，如 `("386.5", "小时")` 或 `("42", "分钟")`）。
pub fn format_kpi_playtime(seconds: i64) -> (String, &'static str) {
    if seconds <= 0 {
        return ("0".into(), "小时");
    }
    if seconds < 3600 {
        let mins = (seconds / 60).max(1);
        return (mins.to_string(), "分钟");
    }
    let tenths = ((seconds as f64 / 3600.0) * 10.0).round() as i64;
    let text = if tenths % 10 == 0 {
        format!("{}", tenths / 10)
    } else {
        format!("{}.{}", tenths / 10, tenths % 10)
    };
    (text, "小时")
}

/// 排行榜右侧紧凑时长格式（如 `108.5h`、`86h`、`45m`）。
pub fn format_short_hours(seconds: i64) -> String {
    if seconds <= 0 {
        return "0h".into();
    }
    if seconds < 3600 {
        let mins = (seconds / 60).max(1);
        return format!("{mins}m");
    }
    let tenths = ((seconds as f64 / 3600.0) * 10.0).round() as i64;
    if tenths % 10 == 0 {
        format!("{}h", tenths / 10)
    } else {
        format!("{}.{}h", tenths / 10, tenths % 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_hour_formatting() {
        assert_eq!(format_kpi_playtime(0), ("0".into(), "小时"));
        assert_eq!(format_kpi_playtime(45 * 60), ("45".into(), "分钟"));
        assert_eq!(
            format_kpi_playtime(386 * 3600 + 1800),
            ("386.5".into(), "小时")
        );
        assert_eq!(format_kpi_playtime(86 * 3600), ("86".into(), "小时"));
        assert_eq!(format_short_hours(86 * 3600), "86h");
        assert_eq!(format_short_hours(46 * 3600 + 1800), "46.5h");
        assert_eq!(format_short_hours(25 * 60), "25m");
    }
}
