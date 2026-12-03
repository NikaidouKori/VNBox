//! VNDB Kana API 刮削源。

use serde::Deserialize;
use serde_json::{Value, json};

use super::http::fetch_json;
use super::types::{PreferredLanguage, ScrapeError, ScrapeOptions, ScrapeSource, ScrapedMetadata};
use super::util::{
    compute_match_score, dedup, format_vndb_languages, non_empty, parse_vndb_id, strip_vndb_bbcode,
};
use super::vndb_tags::translate_tag;
use crate::util::null_default;

const API_BASE: &str = "https://api.vndb.org/kana";
const VN_FIELDS: &str = "id,title,alttitle,titles{lang,title,latin,official,main},released,description,rating,length_minutes,languages,image{url},developers{name,original},tags{name,rating,spoiler}";
const MAX_TAGS: usize = 12;

#[derive(Deserialize)]
struct TitleEntry {
    lang: String,
    title: String,
    latin: Option<String>,
    #[serde(default)]
    official: bool,
    #[serde(default)]
    main: bool,
}

#[derive(Deserialize)]
struct ImageEntry {
    url: String,
}

#[derive(Deserialize)]
struct DeveloperEntry {
    name: String,
    original: Option<String>,
}

#[derive(Deserialize)]
struct TagEntry {
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    rating: f64,
    #[serde(default, deserialize_with = "null_default")]
    spoiler: f64,
}

#[derive(Deserialize)]
struct Vn {
    id: String,
    title: String,
    alttitle: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    titles: Vec<TitleEntry>,
    released: Option<String>,
    description: Option<String>,
    rating: Option<f64>,
    length_minutes: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    languages: Vec<String>,
    image: Option<ImageEntry>,
    #[serde(default, deserialize_with = "null_default")]
    developers: Vec<DeveloperEntry>,
    #[serde(default, deserialize_with = "null_default")]
    tags: Vec<TagEntry>,
}

#[derive(Deserialize)]
struct Response<T> {
    results: Vec<T>,
}

#[derive(Deserialize)]
struct Release {
    engine: Option<String>,
}

async fn post<T: for<'de> Deserialize<'de>>(
    endpoint: &str,
    body: Value,
    opts: &ScrapeOptions,
) -> Result<Vec<T>, ScrapeError> {
    let url = format!("{API_BASE}/{endpoint}");
    fetch_json::<Response<T>>(opts, |c| c.post(url).json(&body))
        .await
        .map(|r| r.results)
}

fn pick_title_by_lang(titles: &[TitleEntry], lang: &str) -> Option<String> {
    let matches: Vec<_> = titles
        .iter()
        .filter(|t| t.lang == lang && !t.title.trim().is_empty())
        .collect();
    matches
        .iter()
        .find(|t| t.official && t.main)
        .or_else(|| matches.iter().find(|t| t.official))
        .or(matches.first())
        .map(|t| t.title.trim().to_string())
}

/// 按语言偏好解析 `(标题, 原名, 别名)`。
fn resolve_titles(vn: &Vn, language: PreferredLanguage) -> (String, Option<String>, Vec<String>) {
    let ja = vn
        .alttitle
        .as_deref()
        .and_then(non_empty)
        .or_else(|| pick_title_by_lang(&vn.titles, "ja"));
    let zh = pick_title_by_lang(&vn.titles, "zh-Hans")
        .or_else(|| pick_title_by_lang(&vn.titles, "zh-Hant"));
    let default = non_empty(&vn.title);

    let title = match language {
        PreferredLanguage::ZhCn => zh.or(ja.clone()).or(default.clone()),
        PreferredLanguage::JaJp => ja.clone().or(default.clone()),
        PreferredLanguage::Original => default.clone().or(ja.clone()).or(zh),
    }
    .unwrap_or_default();
    let original_title = ja
        .clone()
        .or(default.clone())
        .filter(|candidate| *candidate != title);

    let aliases = dedup(
        [default, ja]
            .into_iter()
            .flatten()
            .chain(vn.titles.iter().flat_map(|t| {
                [non_empty(&t.title), t.latin.as_deref().and_then(non_empty)]
                    .into_iter()
                    .flatten()
            }))
            .filter(|a| *a != title && Some(a) != original_title.as_ref()),
    );
    (title, original_title, aliases)
}

fn format_developers(developers: &[DeveloperEntry], language: PreferredLanguage) -> Option<String> {
    let names = dedup(developers.iter().filter_map(|dev| {
        let (name, original) = (
            non_empty(&dev.name),
            dev.original.as_deref().and_then(non_empty),
        );
        if language == PreferredLanguage::Original {
            name.or(original)
        } else {
            original.or(name)
        }
    }));
    (!names.is_empty()).then(|| names.join(" / "))
}

fn extract_tags(
    tags: &[TagEntry],
    include_spoilers: bool,
    language: PreferredLanguage,
) -> Vec<String> {
    let mut visible: Vec<&TagEntry> = tags
        .iter()
        .filter(|t| include_spoilers || t.spoiler == 0.0)
        .collect();
    visible.sort_by(|a, b| b.rating.total_cmp(&a.rating));
    let names = visible.into_iter().filter_map(|t| non_empty(&t.name));
    let names: Vec<String> = if language == PreferredLanguage::Original {
        dedup(names)
    } else {
        dedup(names.map(|n| translate_tag(&n)))
    };
    names.into_iter().take(MAX_TAGS).collect()
}

fn map_vn(
    vn: Vn,
    query: &str,
    rank_index: usize,
    opts: &ScrapeOptions,
    exact: bool,
    engine: Option<String>,
) -> ScrapedMetadata {
    let (title, original_title, aliases) = resolve_titles(&vn, opts.language);
    let match_titles: Vec<Option<&str>> = [
        Some(title.as_str()),
        original_title.as_deref(),
        Some(vn.title.as_str()),
        vn.alttitle.as_deref(),
    ]
    .into_iter()
    .chain(aliases.iter().map(|a| Some(a.as_str())))
    .collect();

    ScrapedMetadata {
        id: format!("vndb:{}", vn.id),
        source: ScrapeSource::Vndb,
        external_id: vn.id.clone(),
        vndb_id: Some(vn.id.clone()),
        bangumi_id: None,
        match_score: compute_match_score(query, &match_titles, rank_index, exact),
        developer: format_developers(&vn.developers, opts.language),
        release_date: vn
            .released
            .as_deref()
            .and_then(non_empty)
            .filter(|r| !r.eq_ignore_ascii_case("TBA")),
        engine,
        language: format_vndb_languages(&vn.languages),
        length_minutes: vn.length_minutes,
        rating: vn
            .rating
            .filter(|r| r.is_finite() && *r > 0.0)
            .map(|r| r.round() / 10.0),
        cover_url: vn.image.as_ref().and_then(|i| non_empty(&i.url)),
        fanart_url: None,
        description: vn
            .description
            .as_deref()
            .map(strip_vndb_bbcode)
            .filter(|s| !s.is_empty()),
        tags: extract_tags(&vn.tags, opts.include_spoilers, opts.language),
        aliases,
        original_title,
        title,
    }
}

/// 查询某部作品关联发行版中记录的游戏引擎（可选补充字段，失败时静默返回 `None`）。
pub async fn fetch_release_engine(vndb_id: &str, opts: &ScrapeOptions) -> Option<String> {
    let id = parse_vndb_id(vndb_id)?;
    let body = json!({
        "filters": ["vn", "=", ["id", "=", id]],
        "fields": "engine",
        "results": 10,
    });
    post::<Release>("release", body, opts)
        .await
        .ok()?
        .into_iter()
        .find_map(|r| r.engine.as_deref().and_then(non_empty))
}

pub async fn get_by_id(
    external_id: &str,
    opts: &ScrapeOptions,
) -> Result<Option<ScrapedMetadata>, ScrapeError> {
    let Some(id) = parse_vndb_id(external_id) else {
        return Ok(None);
    };
    let body = json!({ "filters": ["id", "=", id], "fields": VN_FIELDS, "results": 1 });
    let (vn, engine) = tokio::join!(
        post::<Vn>("vn", body, opts),
        fetch_release_engine(&id, opts)
    );
    Ok(vn?
        .into_iter()
        .next()
        .map(|item| map_vn(item, &id, 0, opts, true, engine)))
}

pub async fn search(
    query: &str,
    opts: &ScrapeOptions,
) -> Result<Vec<ScrapedMetadata>, ScrapeError> {
    if let Some(id) = parse_vndb_id(query) {
        return Ok(get_by_id(&id, opts).await?.into_iter().collect());
    }
    let body = json!({
        "filters": ["search", "=", query],
        "fields": VN_FIELDS,
        "sort": "searchrank",
        "results": opts.limit.clamp(1, 25),
    });
    Ok(post::<Vn>("vn", body, opts)
        .await?
        .into_iter()
        .enumerate()
        .map(|(index, vn)| map_vn(vn, query, index, opts, false, None))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_vn() -> Vn {
        serde_json::from_value(json!({
            "id": "v1",
            "title": "Senren * Banka",
            "alttitle": "千恋＊万花",
            "titles": [
                { "lang": "ja", "title": "千恋＊万花", "latin": "Senren * Banka", "official": true, "main": true },
                { "lang": "zh-Hans", "title": "千恋万花", "official": true }
            ],
            "released": "TBA",
            "developers": [{ "name": "Yuzusoft", "original": "ゆずソフト" }],
            "tags": [
                { "name": "19th Century", "rating": 1.0, "spoiler": 0 },
                { "name": "Hidden", "rating": 3.0, "spoiler": 2 },
                { "name": "ADV", "rating": 2.0, "spoiler": 0 }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn maps_vn_by_language() {
        let mut opts = ScrapeOptions::from_settings(&Default::default());
        let meta = map_vn(sample_vn(), "千恋万花", 0, &opts, false, None);
        assert_eq!(meta.title, "千恋万花");
        assert_eq!(meta.original_title.as_deref(), Some("千恋＊万花"));
        assert_eq!(meta.aliases, ["Senren * Banka"]);
        assert_eq!(meta.developer.as_deref(), Some("ゆずソフト"));
        assert_eq!(meta.release_date, None);
        assert_eq!(meta.tags.len(), 2);
        assert_eq!(meta.tags[1], "19世纪");

        opts.language = PreferredLanguage::Original;
        let meta = map_vn(sample_vn(), "x", 0, &opts, false, None);
        assert_eq!(meta.title, "Senren * Banka");
        assert_eq!(meta.original_title.as_deref(), Some("千恋＊万花"));
        assert_eq!(meta.developer.as_deref(), Some("Yuzusoft"));
        assert_eq!(meta.tags, ["ADV", "19th Century"]);

        let mut blank_desc = sample_vn();
        blank_desc.description = Some("[b]   [/b]".into());
        assert_eq!(
            map_vn(blank_desc, "x", 0, &opts, false, None).description,
            None
        );
    }
}
