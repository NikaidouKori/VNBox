//! Bangumi 番组计划刮削源。

use chrono::NaiveDate;
use reqwest::RequestBuilder;
use serde::Deserialize;
use serde_json::{Value, json};

use super::http::fetch_json;
use super::types::{PreferredLanguage, ScrapeError, ScrapeOptions, ScrapeSource, ScrapedMetadata};
use super::util::{
    compute_match_score, dedup, detect_explicit_source, is_valid_bearer_token, non_empty,
    parse_bangumi_id,
};
use crate::util::null_default;

const API_BASE: &str = "https://api.bgm.tv/v0";
/// Bangumi Subject Type 4 = 游戏。
const GAME_SUBJECT_TYPE: u8 = 4;
const MAX_TAGS: usize = 12;
/// 可识别的日期前缀格式（`%m` / `%d` 兼容不补零写法）。
const DATE_FORMATS: [&str; 4] = ["%Y-%m-%d", "%Y年%m月%d", "%Y/%m/%d", "%Y.%m.%d"];

#[derive(Deserialize)]
struct InfoboxItem {
    key: String,
    value: Value,
}

#[derive(Deserialize, Default)]
struct Images {
    large: Option<String>,
    common: Option<String>,
    medium: Option<String>,
}

#[derive(Deserialize, Default)]
struct Rating {
    score: Option<f64>,
}

#[derive(Deserialize)]
struct Tag {
    name: String,
    #[serde(default)]
    count: i64,
}

#[derive(Deserialize)]
struct Subject {
    id: i64,
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    name_cn: String,
    summary: Option<String>,
    date: Option<String>,
    image: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    images: Images,
    #[serde(default, deserialize_with = "null_default")]
    rating: Rating,
    #[serde(default, deserialize_with = "null_default")]
    tags: Vec<Tag>,
    #[serde(default, deserialize_with = "null_default")]
    meta_tags: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    infobox: Vec<InfoboxItem>,
}

#[derive(Deserialize)]
struct SearchResponse {
    #[serde(default)]
    data: Vec<Subject>,
}

/// 依次尝试候选键，返回第一个有值的 infobox 条目（合并同名键的字符串或 `[{v}]` 列表并去重）。
fn infobox_values(infobox: &[InfoboxItem], keys: &[&str]) -> Vec<String> {
    keys.iter()
        .map(|key| {
            dedup(
                infobox
                    .iter()
                    .filter(|item| item.key.trim() == *key)
                    .flat_map(|entry| match &entry.value {
                        Value::String(s) => non_empty(s).into_iter().collect(),
                        Value::Array(items) => items
                            .iter()
                            .filter_map(|item| non_empty(item.get("v")?.as_str()?))
                            .collect(),
                        _ => Vec::new(),
                    }),
            )
        })
        .find(|values: &Vec<String>| !values.is_empty())
        .unwrap_or_default()
}

/// 将 `2020年3月4日` / `2020/3/4` 等日期规范化为 `YYYY-MM-DD`；无法识别时保留原文。
fn normalize_date(raw: &str) -> Option<String> {
    let raw = non_empty(raw)?;
    let date = DATE_FORMATS.iter().find_map(|fmt| {
        let (date, rem) = NaiveDate::parse_and_remainder(&raw, fmt).ok()?;
        (!rem.starts_with(|c: char| c.is_ascii_digit())).then_some(date)
    });
    Some(date.map_or(raw, |date| date.format("%Y-%m-%d").to_string()))
}

fn extract_tags(subject: &Subject) -> Vec<String> {
    if subject.tags.is_empty() {
        return dedup(subject.meta_tags.iter().filter_map(|t| non_empty(t)))
            .into_iter()
            .take(MAX_TAGS)
            .collect();
    }
    let mut sorted: Vec<&Tag> = subject.tags.iter().collect();
    sorted.sort_by_key(|t| std::cmp::Reverse(t.count));
    dedup(sorted.into_iter().filter_map(|t| non_empty(&t.name)))
        .into_iter()
        .take(MAX_TAGS)
        .collect()
}

fn map_subject(
    subject: Subject,
    query: &str,
    rank_index: usize,
    language: PreferredLanguage,
    exact: bool,
) -> ScrapedMetadata {
    let (name, name_cn) = (subject.name.trim(), subject.name_cn.trim());
    let (preferred, fallback) = if language == PreferredLanguage::ZhCn {
        (name_cn, name)
    } else {
        (name, name_cn)
    };
    let title = if preferred.is_empty() {
        fallback
    } else {
        preferred
    }
    .to_string();
    let original_title = [name, name_cn]
        .into_iter()
        .find(|n| !n.is_empty() && *n != title)
        .map(str::to_string);

    let infobox = &subject.infobox;
    let aliases: Vec<String> = infobox_values(infobox, &["别名"])
        .into_iter()
        .filter(|a| *a != title && Some(a) != original_title.as_ref())
        .collect();
    let join = |keys: &[&str]| {
        let values = infobox_values(infobox, keys);
        (!values.is_empty()).then(|| values.join(" / "))
    };

    let images = &subject.images;
    let cover_url = [
        &images.large,
        &images.common,
        &images.medium,
        &subject.image,
    ]
    .into_iter()
    .find_map(|url| url.as_deref().and_then(non_empty));
    let rating = subject
        .rating
        .score
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| (s * 10.0).round() / 10.0);

    let match_titles: Vec<Option<&str>> = [
        Some(title.as_str()),
        original_title.as_deref(),
        Some(name),
        Some(name_cn),
    ]
    .into_iter()
    .chain(aliases.iter().map(|a| Some(a.as_str())))
    .collect();

    ScrapedMetadata {
        id: format!("bangumi:{}", subject.id),
        source: ScrapeSource::Bangumi,
        external_id: subject.id.to_string(),
        vndb_id: None,
        bangumi_id: Some(subject.id),
        match_score: compute_match_score(query, &match_titles, rank_index, exact),
        developer: join(&["开发", "开发商", "制作", "游戏厂商", "社团", "发行"]),
        release_date: subject
            .date
            .as_deref()
            .and_then(normalize_date)
            .or_else(|| {
                infobox_values(infobox, &["发行日期", "发售日期", "发售日"])
                    .first()
                    .and_then(|d| normalize_date(d))
            }),
        engine: infobox_values(infobox, &["游戏引擎", "引擎"])
            .into_iter()
            .next(),
        language: join(&["语言", "支持语言"]),
        length_minutes: None,
        rating,
        cover_url,
        fanart_url: None,
        description: subject.summary.as_deref().and_then(non_empty),
        tags: extract_tags(&subject),
        aliases,
        original_title,
        title,
    }
}

fn validate_auth(opts: &ScrapeOptions) -> Result<(), ScrapeError> {
    if !opts.bangumi_api_key.is_empty() && !is_valid_bearer_token(&opts.bangumi_api_key) {
        return Err(ScrapeError::Status(401));
    }
    Ok(())
}

fn with_auth(req: RequestBuilder, opts: &ScrapeOptions) -> RequestBuilder {
    if opts.bangumi_api_key.is_empty() {
        req
    } else {
        req.bearer_auth(&opts.bangumi_api_key)
    }
}

pub async fn get_by_id(
    external_id: &str,
    opts: &ScrapeOptions,
) -> Result<Option<ScrapedMetadata>, ScrapeError> {
    validate_auth(opts)?;
    let Some(id) = parse_bangumi_id(external_id) else {
        return Ok(None);
    };
    let url = format!("{API_BASE}/subjects/{id}");
    match fetch_json::<Subject>(opts, |c| with_auth(c.get(url), opts)).await {
        Ok(subject) => Ok(Some(map_subject(
            subject,
            &id.to_string(),
            0,
            opts.language,
            true,
        ))),
        Err(ScrapeError::Status(404)) => Ok(None),
        Err(err) => Err(err),
    }
}

pub async fn search(
    query: &str,
    opts: &ScrapeOptions,
) -> Result<Vec<ScrapedMetadata>, ScrapeError> {
    validate_auth(opts)?;
    if let Some((ScrapeSource::Bangumi, id)) = detect_explicit_source(query) {
        return Ok(get_by_id(&id, opts).await?.into_iter().collect());
    }
    let url = format!(
        "{API_BASE}/search/subjects?limit={}&offset=0",
        opts.limit.clamp(1, 20)
    );
    let body = json!({
        "keyword": query,
        "sort": "match",
        "filter": { "type": [GAME_SUBJECT_TYPE] },
    });
    let response: SearchResponse =
        fetch_json(opts, |c| with_auth(c.post(url).json(&body), opts)).await?;
    Ok(response
        .data
        .into_iter()
        .enumerate()
        .map(|(index, subject)| map_subject(subject, query, index, opts.language, false))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_dates() {
        assert_eq!(normalize_date("2020-01-02").as_deref(), Some("2020-01-02"));
        assert_eq!(
            normalize_date("2020年3月4日").as_deref(),
            Some("2020-03-04")
        );
        assert_eq!(
            normalize_date("2020年3月4日（予定）").as_deref(),
            Some("2020-03-04")
        );
        assert_eq!(normalize_date("2020/3/4").as_deref(), Some("2020-03-04"));
        assert_eq!(normalize_date("2020.12.24").as_deref(), Some("2020-12-24"));
        assert_eq!(
            normalize_date("2020-01-2021").as_deref(),
            Some("2020-01-2021")
        );
        assert_eq!(normalize_date("2020年春").as_deref(), Some("2020年春"));
        assert_eq!(normalize_date("  "), None);
    }

    #[test]
    fn maps_subject_fields() {
        let subject: Subject = serde_json::from_value(json!({
            "id": 7, "name": "原名", "name_cn": "译名", "date": "2021年5月6日",
            "infobox": [
                { "key": "开发", "value": "  " },
                { "key": "开发", "value": "某会社" },
                { "key": "别名", "value": [
                    { "v": "译名" },
                    { "v": "原名" },
                    { "v": "别名A" },
                    { "v": "别名A" },
                    { "v": "别名B" }
                ] }
            ],
            "tags": [
                { "name": "  ", "count": 99 },
                { "name": "a", "count": 1 },
                { "name": "b", "count": 5 },
                { "name": "b", "count": 3 }
            ]
        }))
        .unwrap();
        let meta = map_subject(subject, "译名", 0, PreferredLanguage::ZhCn, false);
        assert_eq!(meta.title, "译名");
        assert_eq!(meta.original_title.as_deref(), Some("原名"));
        assert_eq!(meta.developer.as_deref(), Some("某会社"));
        assert_eq!(meta.release_date.as_deref(), Some("2021-05-06"));
        assert_eq!(meta.aliases, ["别名A", "别名B"]);
        assert_eq!(meta.tags, ["b", "a"]);
    }
}
