//! 在线元数据刮削（VNDB / Bangumi），并结合本地 `vn_mapper.vnmap` 与 Steam / SteamGridDB 补全中文别名与横幅图。

mod bangumi;
mod hero;
mod http;
mod types;
mod util;
mod verify;
pub(crate) mod vn_mapper;
mod vndb;
mod vndb_tags;

use std::time::Duration;

pub use self::types::{
    PreferredLanguage, ScrapeError, ScrapeOptions, ScrapeResult, ScrapeSource, ScrapeSourceError,
    ScrapedMetadata,
};
use self::util::{dedup, detect_explicit_source};
pub use self::verify::{KeyCheck, KeyProvider, verify_key};
use crate::models::TagSource;
use crate::services::library::{TagSyncMode, UpdateGameMetadataInput};

/// 补全详情时单个请求的超时上限，避免用户确认后长时间等待。
const ENRICH_TIMEOUT_CAP: Duration = Duration::from_secs(8);

async fn search_source(
    source: ScrapeSource,
    query: &str,
    opts: &ScrapeOptions,
) -> Result<Vec<ScrapedMetadata>, ScrapeError> {
    match source {
        ScrapeSource::Vndb => vndb::search(query, opts).await,
        ScrapeSource::Bangumi => bangumi::search(query, opts).await,
    }
}

async fn get_by_id(
    source: ScrapeSource,
    id: &str,
    opts: &ScrapeOptions,
) -> Result<Vec<ScrapedMetadata>, ScrapeError> {
    let item = match source {
        ScrapeSource::Vndb => vndb::get_by_id(id, opts).await,
        ScrapeSource::Bangumi => bangumi::get_by_id(id, opts).await,
    };
    item.map(|item| item.into_iter().collect())
}

impl ScrapeResult {
    fn push(&mut self, source: ScrapeSource, result: Result<Vec<ScrapedMetadata>, ScrapeError>) {
        match result {
            Ok(candidates) => self.candidates.extend(candidates),
            Err(err) => self.errors.push(ScrapeSourceError {
                source,
                message: err.to_string(),
            }),
        }
    }
}

/// 聚合检索：指定单个数据源，或（`filter = None`）并发轮询 VNDB 与 Bangumi 并按匹配度排序。
pub async fn search(
    query: &str,
    filter: Option<ScrapeSource>,
    opts: &ScrapeOptions,
) -> ScrapeResult {
    let query = query.trim();
    let mut out = ScrapeResult::default();
    if query.is_empty() {
        return out;
    }
    if let Some(source) = filter {
        out.push(source, search_source(source, query, opts).await);
        return out;
    }
    if let Some((source, id)) = detect_explicit_source(query) {
        out.push(source, get_by_id(source, &id, opts).await);
        return out;
    }

    let (vndb, bangumi) = tokio::join!(
        search_source(ScrapeSource::Vndb, query, opts),
        search_source(ScrapeSource::Bangumi, query, opts),
    );
    out.push(ScrapeSource::Vndb, vndb);
    out.push(ScrapeSource::Bangumi, bangumi);

    let rank = |item: &ScrapedMetadata| {
        ScrapeSource::ALL
            .iter()
            .position(|s| *s == item.source)
            .unwrap_or(99) as i64
    };
    out.candidates.sort_by_key(|item| {
        let rank = rank(item);
        (
            std::cmp::Reverse(i64::from(item.match_score) - rank * 2),
            rank,
        )
    });
    out
}

fn merge_metadata(primary: ScrapedMetadata, fallback: ScrapedMetadata) -> ScrapedMetadata {
    ScrapedMetadata {
        vndb_id: primary.vndb_id.or(fallback.vndb_id),
        bangumi_id: primary.bangumi_id.or(fallback.bangumi_id),
        original_title: primary.original_title.or(fallback.original_title),
        aliases: dedup(primary.aliases.into_iter().chain(fallback.aliases)),
        developer: primary.developer.or(fallback.developer),
        release_date: primary.release_date.or(fallback.release_date),
        engine: primary.engine.or(fallback.engine),
        language: primary.language.or(fallback.language),
        length_minutes: primary.length_minutes.or(fallback.length_minutes),
        rating: primary.rating.or(fallback.rating),
        cover_url: primary.cover_url.or(fallback.cover_url),
        fanart_url: primary.fanart_url.or(fallback.fanart_url),
        description: primary.description.or(fallback.description),
        tags: dedup(primary.tags.into_iter().chain(fallback.tags)),
        match_score: fallback.match_score,
        ..primary
    }
}

/// 补全来源详情中的低频字段（VNDB 发行版引擎、Bangumi 完整 infobox）；失败时保留原候选。
async fn fetch_details(candidate: ScrapedMetadata, opts: &ScrapeOptions) -> ScrapedMetadata {
    match candidate.source {
        ScrapeSource::Vndb if candidate.engine.is_none() => {
            let engine = match candidate.vndb_id.as_deref() {
                Some(id) => vndb::fetch_release_engine(id, opts).await,
                None => None,
            };
            ScrapedMetadata {
                engine,
                ..candidate
            }
        }
        ScrapeSource::Bangumi if candidate.developer.is_none() || candidate.engine.is_none() => {
            match bangumi::get_by_id(&candidate.external_id, opts).await {
                Ok(Some(full)) => merge_metadata(full, candidate),
                _ => candidate,
            }
        }
        _ => candidate,
    }
}

/// 查询本地映射库的中文别名，并按关联的 Steam AppID 拉取横幅图。
async fn lookup_aliases_and_hero(
    vndb_id: Option<&str>,
    bangumi_id: Option<i64>,
    opts: &ScrapeOptions,
) -> (Vec<String>, Option<String>) {
    let Some(mapped) = vn_mapper::lookup(vndb_id, bangumi_id).await else {
        return (Vec::new(), None);
    };
    let hero = match mapped.steam_id {
        Some(steam_id) if opts.download_fanart => hero::fetch_hero(steam_id, opts).await,
        _ => None,
    };
    (mapped.chinese_aliases, hero)
}

/// 补全单条候选结果的详情字段，以及本地 `vn_mapper.vnmap` 的中文别名与 Steam / SteamGridDB 横幅图。
pub async fn enrich_candidate(candidate: ScrapedMetadata, opts: &ScrapeOptions) -> ScrapedMetadata {
    let opts = &ScrapeOptions {
        timeout: opts.timeout.min(ENRICH_TIMEOUT_CAP),
        ..opts.clone()
    };
    let (vndb_id, bangumi_id) = (candidate.vndb_id.clone(), candidate.bangumi_id);
    let (mut enriched, (chinese_aliases, hero_url)) = tokio::join!(
        fetch_details(candidate, opts),
        lookup_aliases_and_hero(vndb_id.as_deref(), bangumi_id, opts),
    );

    if !chinese_aliases.is_empty() {
        let existing = std::mem::take(&mut enriched.aliases);
        enriched.aliases = dedup(existing.into_iter().chain(chinese_aliases).filter(|alias| {
            !alias.is_empty()
                && *alias != enriched.title
                && Some(alias.as_str()) != enriched.original_title.as_deref()
        }));
    }
    if hero_url.is_some() {
        enriched.fanart_url = hero_url;
    }
    enriched
}

/// 写入数据库时的元数据合并策略。
pub struct MetadataUpdateOptions {
    pub overwrite_description: bool,
    pub merge_tags: bool,
    pub download_fanart: bool,
}

impl ScrapedMetadata {
    /// 将刮削结果转换为写入数据库的元数据补丁。
    pub fn to_update_input(&self, opts: &MetadataUpdateOptions) -> UpdateGameMetadataInput {
        UpdateGameMetadataInput {
            title: Some(self.title.clone()),
            original_title: self.original_title.clone(),
            developer: self.developer.clone(),
            vndb_id: self.vndb_id.clone(),
            bangumi_id: self.bangumi_id,
            cover_path: self.cover_url.clone(),
            bg_path: self.fanart_url.clone().filter(|_| opts.download_fanart),
            description: self
                .description
                .clone()
                .filter(|_| opts.overwrite_description),
            release_date: self.release_date.clone(),
            engine: self.engine.clone(),
            language: self.language.clone(),
            length_minutes: self.length_minutes,
            external_rating: self.rating,
            tags: Some(dedup(self.tags.clone())),
            tag_source: Some(match self.source {
                ScrapeSource::Vndb => TagSource::Vndb,
                ScrapeSource::Bangumi => TagSource::Bangumi,
            }),
            tag_sync_mode: Some(if opts.merge_tags {
                TagSyncMode::Merge
            } else {
                TagSyncMode::ReplaceNonUser
            }),
            aliases: Some(self.aliases.clone()).filter(|a| !a.is_empty()),
            install_dir: None,
        }
    }
}
