//! 游戏横幅图（Hero）获取：优先调用 Steam `IStoreBrowseService/GetItems/v1` 获取官方高清横幅，
//! 无结果时再回退至 SteamGridDB API v2 社区横幅。

use serde::Deserialize;
use serde_json::json;

use super::http::fetch_json;
use super::types::{PreferredLanguage, ScrapeOptions};
use super::util::is_valid_bearer_token;

const STEAM_BROWSE_API: &str = "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/";
const STEAM_ASSET_CDN: &str = "https://shared.fastly.steamstatic.com/store_item_assets";
pub(super) const STEAMGRIDDB_API_BASE: &str = "https://www.steamgriddb.com/api/v2";

#[derive(Deserialize)]
struct SteamBrowseResponse {
    response: Option<SteamBrowseInner>,
}

#[derive(Deserialize)]
struct SteamBrowseInner {
    #[serde(default)]
    store_items: Vec<SteamStoreItem>,
}

#[derive(Deserialize)]
struct SteamStoreItem {
    assets: Option<SteamItemAssets>,
}

#[derive(Deserialize)]
struct SteamItemAssets {
    asset_url_format: Option<String>,
    library_hero_2x: Option<String>,
    library_hero: Option<String>,
}

#[derive(Deserialize)]
struct HeroesResponse {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    data: Vec<HeroAsset>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HeroAsset {
    url: Option<String>,
    score: Option<i64>,
    width: Option<u32>,
    height: Option<u32>,
    nsfw: Option<bool>,
    humor: Option<bool>,
    epilepsy: Option<bool>,
    mime: Option<String>,
}

fn steam_language(lang: PreferredLanguage) -> &'static str {
    match lang {
        PreferredLanguage::ZhCn => "schinese",
        PreferredLanguage::JaJp => "japanese",
        PreferredLanguage::Original => "english",
    }
}

fn trimmed(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn is_absolute_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn resolve_steam_hero_url(steam_app_id: i64, assets: &SteamItemAssets) -> Option<String> {
    let filename = trimmed(&assets.library_hero_2x).or_else(|| trimmed(&assets.library_hero))?;
    if is_absolute_url(filename) {
        return Some(filename.to_string());
    }
    let rel = match trimmed(&assets.asset_url_format) {
        Some(fmt) if fmt.contains("${FILENAME}") => fmt.replace("${FILENAME}", filename),
        _ => format!("steam/apps/{steam_app_id}/{filename}"),
    };
    Some(if is_absolute_url(&rel) {
        rel
    } else {
        format!("{STEAM_ASSET_CDN}/{}", rel.trim_start_matches('/'))
    })
}

async fn fetch_steam_official_hero(steam_app_id: i64, opts: &ScrapeOptions) -> Option<String> {
    let payload = json!({
        "ids": [{ "appid": steam_app_id }],
        "context": { "language": steam_language(opts.language), "country_code": "US" },
        "data_request": { "include_assets": true },
    })
    .to_string();
    let resp: SteamBrowseResponse = fetch_json(opts, |c| {
        c.get(STEAM_BROWSE_API)
            .query(&[("input_json", payload.as_str())])
    })
    .await
    .ok()?;
    let assets = resp
        .response?
        .store_items
        .into_iter()
        .find_map(|item| item.assets)?;
    resolve_steam_hero_url(steam_app_id, &assets)
}

fn is_static_asset(asset: &HeroAsset) -> bool {
    let mime = trimmed(&asset.mime)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let url = trimmed(&asset.url).unwrap_or_default();
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !matches!(mime.as_str(), "video/webm" | "image/gif")
        && !path.ends_with(".webm")
        && !path.ends_with(".gif")
}

fn pick_best_hero(assets: &[HeroAsset]) -> Option<String> {
    assets
        .iter()
        .filter(|a| is_static_asset(a))
        .filter_map(|a| Some((a, trimmed(&a.url)?)))
        .max_by_key(|(a, _)| {
            (
                !a.nsfw.unwrap_or(false),
                !a.epilepsy.unwrap_or(false),
                !a.humor.unwrap_or(false),
                a.score.unwrap_or(0),
                u64::from(a.width.unwrap_or(0)) * u64::from(a.height.unwrap_or(0)),
            )
        })
        .map(|(_, url)| url.to_string())
}

async fn fetch_steamgriddb_hero(steam_app_id: i64, opts: &ScrapeOptions) -> Option<String> {
    if !is_valid_bearer_token(&opts.steamgriddb_api_key) {
        return None;
    }
    let url = format!(
        "{STEAMGRIDDB_API_BASE}/heroes/steam/{steam_app_id}?types=static&nsfw=false&humor=false&epilepsy=false"
    );
    let resp: HeroesResponse =
        fetch_json(opts, |c| c.get(url).bearer_auth(&opts.steamgriddb_api_key))
            .await
            .ok()?;
    resp.success.then(|| pick_best_hero(&resp.data)).flatten()
}

/// 按 Steam AppID 拉取横幅图（Hero）：优先使用 Steam `IStoreBrowseService` 官方横幅
/// （优先 `library_hero_2x`，兼容带 hash 路径），无结果时回退至 SteamGridDB 社区横幅。
pub async fn fetch_hero(steam_app_id: i64, opts: &ScrapeOptions) -> Option<String> {
    if steam_app_id <= 0 {
        return None;
    }
    match fetch_steam_official_hero(steam_app_id, opts).await {
        Some(url) => Some(url),
        None => fetch_steamgriddb_hero(steam_app_id, opts).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_steam_hero_2x_and_hashed_paths() {
        let assets: SteamItemAssets = serde_json::from_value(json!({
            "asset_url_format": "steam/apps/2242710/${FILENAME}?t=1696139814",
            "library_hero": "library_hero.jpg",
            "library_hero_2x": "abc123/library_hero_2x.jpg"
        }))
        .unwrap();
        assert_eq!(
            resolve_steam_hero_url(2242710, &assets).as_deref(),
            Some(
                "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/2242710/abc123/library_hero_2x.jpg?t=1696139814"
            )
        );

        let fallback_1x: SteamItemAssets = serde_json::from_value(json!({
            "asset_url_format": "steam/apps/2242710/${FILENAME}",
            "library_hero": "library_hero.jpg",
            "library_hero_2x": ""
        }))
        .unwrap();
        assert_eq!(
            resolve_steam_hero_url(2242710, &fallback_1x).as_deref(),
            Some(
                "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/2242710/library_hero.jpg"
            )
        );
    }

    #[test]
    fn picks_highest_scored_safe_static_hero() {
        let resp: HeroesResponse = serde_json::from_value(json!({
            "success": true,
            "data": [
                { "url": "https://cdn.example/anim.webm?v=1", "score": 999, "width": 3840, "height": 1240 },
                { "url": "https://cdn.example/nsfw.png", "score": 99, "width": 3840, "height": 1240, "nsfw": true },
                { "url": "https://cdn.example/low.png", "score": 3, "width": 1920, "height": 620, "mime": null },
                { "url": "https://cdn.example/best.png", "score": 15, "width": 1920, "height": 620 },
                { "url": "https://cdn.example/hi.png", "score": 15, "width": 3840, "height": 1240 }
            ]
        }))
        .unwrap();
        assert_eq!(
            pick_best_hero(&resp.data).as_deref(),
            Some("https://cdn.example/hi.png")
        );
        let animated_only: HeroesResponse = serde_json::from_value(json!({
            "success": true,
            "data": [{ "url": "https://cdn.example/anim.webm?t=42", "score": 50 }]
        }))
        .unwrap();
        assert_eq!(pick_best_hero(&animated_only.data), None);
        assert_eq!(pick_best_hero(&[]), None);
    }
}
