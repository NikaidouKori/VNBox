//! 刮削通用工具：条目 ID 解析、简介清理、语言映射与匹配度计算。

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::types::ScrapeSource;

macro_rules! regex {
    ($pattern:literal) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("valid regex"));
        &*RE
    }};
}

fn bangumi_url() -> &'static Regex {
    regex!(r"(?i)(?:bgm\.tv|bangumi\.tv|chii\.in)/subject/(\d+)(?:[/?#]|$)")
}

/// 校验 HTTP Bearer Token 是否为非空可见 ASCII 字符串（避免构造非法请求头）。
pub fn is_valid_bearer_token(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic())
}

/// 去除首尾空白，空串视为 `None`。
pub fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// 保持顺序去重。
pub fn dedup(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(item.clone()))
        .collect()
}

/// 解析 VNDB 数字 ID（`v20424`、`V20424` 或 `https://vndb.org/v20424` -> `20424`）。
pub fn parse_vndb_numeric_id(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    [
        regex!(r"(?i)^v(\d+)$"),
        regex!(r"(?i)vndb\.org/v(\d+)(?:[/?#]|$)"),
    ]
    .into_iter()
    .find_map(|re| re.captures(raw)?[1].parse().ok())
    .filter(|&id| id > 0)
}

/// 解析 VNDB 条目 ID：支持 `v20424`、`V20424` 或 `https://vndb.org/v20424`（拒绝 `v0` 并规范化前导零）。
pub fn parse_vndb_id(raw: &str) -> Option<String> {
    parse_vndb_numeric_id(raw).map(|id| format!("v{id}"))
}

/// 解析 Bangumi 条目 ID：纯数字、`bgm:248175` 或 `https://bgm.tv/subject/248175`。
pub fn parse_bangumi_id(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    [
        regex!(r"(?i)^(?:(?:bgm|bangumi)[:\s-]*)?(\d+)$"),
        bangumi_url(),
    ]
    .into_iter()
    .find_map(|re| re.captures(raw)?[1].parse().ok())
    .filter(|&id| id > 0)
}

/// 查询字符串是否显式指向某个来源的 URL 或带前缀 ID。
pub fn detect_explicit_source(raw: &str) -> Option<(ScrapeSource, String)> {
    if let Some(id) = parse_vndb_id(raw) {
        return Some((ScrapeSource::Vndb, id));
    }
    let raw = raw.trim();
    [regex!(r"(?i)^(?:bgm|bangumi)[:\s-]*(\d+)$"), bangumi_url()]
        .into_iter()
        .find_map(|re| re.captures(raw)?[1].parse::<i64>().ok())
        .filter(|&id| id > 0)
        .map(|id| (ScrapeSource::Bangumi, id.to_string()))
}

/// 清理 VNDB 简介中的 BBCode 标记。
pub fn strip_vndb_bbcode(raw: &str) -> String {
    let text = regex!(r"(?is)\[spoiler\].*?\[/spoiler\]").replace_all(raw, "（剧透内容已隐藏）");
    let text = regex!(r"(?is)\[url=[^\]]*\](.*?)\[/url\]").replace_all(&text, "$1");
    let text = regex!(r"(?i)\[/?(?:b|i|u|s|raw|code|quote|url)\]").replace_all(&text, "");
    let text = text.replace("\r\n", "\n");
    regex!(r"\n{3,}")
        .replace_all(&text, "\n\n")
        .trim()
        .to_string()
}

fn vndb_language_label(code: &str) -> &str {
    match code {
        "ja" => "日语",
        "zh-Hans" => "简体中文",
        "zh-Hant" => "繁体中文",
        "zh" => "中文",
        "en" => "英语",
        "ko" => "韩语",
        "ru" => "俄语",
        "es" => "西班牙语",
        "fr" => "法语",
        "de" => "德语",
        "pt" | "pt-br" => "葡萄牙语",
        "it" => "意大利语",
        "vi" => "越南语",
        "th" => "泰语",
        other => other,
    }
}

/// 将 VNDB 语言代码映射为可读中文列表（优先中文与日语，最多 5 项）。
pub fn format_vndb_languages(codes: &[String]) -> Option<String> {
    const PRIORITY: [&str; 6] = ["zh-Hans", "zh-Hant", "zh", "ja", "en", "ko"];
    if codes.is_empty() {
        return None;
    }
    let mut sorted: Vec<&str> = codes.iter().map(String::as_str).collect();
    sorted.sort_by_key(|code| {
        (
            PRIORITY
                .iter()
                .position(|p| p == code)
                .unwrap_or(usize::MAX),
            *code,
        )
    });
    let labels = dedup(
        sorted
            .into_iter()
            .map(|c| vndb_language_label(c).to_string()),
    );
    Some(labels.into_iter().take(5).collect::<Vec<_>>().join(" / "))
}

fn normalize_for_match(value: &str) -> Vec<char> {
    regex!(r"[\s\p{P}\p{S}]+")
        .replace_all(&value.to_lowercase(), "")
        .chars()
        .collect()
}

/// 基于字符二元组的 Sørensen–Dice 相似度（按字符而非字节计数，适用于中日文）。
fn dice_similarity(a: &[char], b: &[char]) -> f64 {
    if a.len() < 2 || b.len() < 2 {
        return if a == b { 1.0 } else { 0.0 };
    }
    let mut grams: HashMap<&[char], u32> = HashMap::new();
    for pair in a.windows(2) {
        *grams.entry(pair).or_default() += 1;
    }
    let intersection = b
        .windows(2)
        .filter(|pair| {
            grams.get_mut(pair).is_some_and(|count| {
                *count > 0 && {
                    *count -= 1;
                    true
                }
            })
        })
        .count();
    (2 * intersection) as f64 / (a.len() + b.len() - 2) as f64
}

fn contains_seq(haystack: &[char], needle: &[char]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// 计算候选条目与查询关键词的匹配度（35-100）。
pub fn compute_match_score(
    query: &str,
    candidate_titles: &[Option<&str>],
    rank_index: usize,
    exact_id_match: bool,
) -> u32 {
    if exact_id_match {
        return 100;
    }
    let query = normalize_for_match(query);
    if query.is_empty() {
        return 90_i64.saturating_sub(rank_index as i64 * 6).max(50) as u32;
    }

    let best = candidate_titles
        .iter()
        .flatten()
        .map(|title| normalize_for_match(title))
        .filter(|title| !title.is_empty())
        .map(|title| {
            let ratio = title.len().min(query.len()) as f64 / title.len().max(query.len()) as f64;
            if title == query {
                99.0
            } else if title.starts_with(&query) || query.starts_with(&title) {
                86.0 + ratio * 11.0
            } else if contains_seq(&title, &query) || contains_seq(&query, &title) {
                78.0 + ratio * 14.0
            } else {
                52.0 + dice_similarity(&query, &title) * 36.0
            }
            .round() as i64
        })
        .max()
        .unwrap_or(68);

    let rank_penalty = (rank_index as i64 * 3).min(18);
    (best - rank_penalty).clamp(35, 99) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vndb_ids() {
        assert_eq!(parse_vndb_id("V20424").as_deref(), Some("v20424"));
        assert_eq!(parse_vndb_id("v0017").as_deref(), Some("v17"));
        assert_eq!(parse_vndb_id("v0"), None);
        assert_eq!(
            parse_vndb_id("https://vndb.org/v17/chars").as_deref(),
            Some("v17")
        );
        assert_eq!(parse_vndb_id("千恋万花"), None);
        assert_eq!(parse_vndb_numeric_id("v20424"), Some(20424));
        assert_eq!(parse_vndb_numeric_id("v0"), None);
    }

    #[test]
    fn parses_bangumi_ids() {
        assert_eq!(parse_bangumi_id("248175"), Some(248175));
        assert_eq!(parse_bangumi_id("bgm:248175"), Some(248175));
        assert_eq!(parse_bangumi_id("https://bgm.tv/subject/9"), Some(9));
        assert_eq!(
            parse_bangumi_id("https://bgm.tv/subject/9/reviews"),
            Some(9)
        );
        assert_eq!(parse_bangumi_id("https://bgm.tv/subject/9abc"), None);
        assert_eq!(parse_bangumi_id("0"), None);
        assert_eq!(parse_bangumi_id("abc"), None);
    }

    #[test]
    fn detects_explicit_sources() {
        assert_eq!(
            detect_explicit_source("v1"),
            Some((ScrapeSource::Vndb, "v1".to_string()))
        );
        assert_eq!(detect_explicit_source("v0"), None);
        assert_eq!(
            detect_explicit_source("bgm 12"),
            Some((ScrapeSource::Bangumi, "12".to_string()))
        );
        assert_eq!(detect_explicit_source("12"), None);
    }

    #[test]
    fn strips_bbcode() {
        let raw = "[b]Hi[/b] [url=https://x.y]link[/url] [url]https://a.b[/url]\r\n\r\n\r\n\r\n[spoiler]x[/spoiler]";
        assert_eq!(
            strip_vndb_bbcode(raw),
            "Hi link https://a.b\n\n（剧透内容已隐藏）"
        );
    }

    #[test]
    fn match_scores() {
        assert_eq!(compute_match_score("v1", &[], 0, true), 100);
        assert_eq!(
            compute_match_score("Fate/stay night", &[Some("Fate stay night")], 0, false),
            99
        );
        let partial = compute_match_score("Fate", &[Some("Fate/stay night")], 0, false);
        assert!((86..=97).contains(&partial));
        let inner = compute_match_score("恋万", &[Some("千恋＊万花")], 0, false);
        assert!((78..=92).contains(&inner));
        assert!(compute_match_score("abc", &[Some("xyz")], 5, false) >= 35);
    }

    #[test]
    fn dice_counts_chars() {
        let a: Vec<char> = "千恋万花".chars().collect();
        let b: Vec<char> = "千恋万華".chars().collect();
        assert!((dice_similarity(&a, &b) - 2.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn formats_languages() {
        let codes = ["en", "ja", "zh-Hans", "xx"].map(String::from);
        assert_eq!(
            format_vndb_languages(&codes).as_deref(),
            Some("简体中文 / 日语 / 英语 / xx")
        );
    }
}
