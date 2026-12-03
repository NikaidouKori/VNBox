//! 带媒体预处理的游戏写入：落库前并发预取远程封面并构建横幅 `.vnbg` 预计算缓存，
//! 以及横幅缓存回收与简介翻译回写。

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{CreateGameInput, GameWithTags, UpdateGameMetadataInput, create_game, find_game};
use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::llm::{should_auto_translate, translate_description};
use crate::media::{
    IMAGE_CACHE_SUBDIR, hero_cache_path, prefetch_cover_to_cache, remove_hero_cache,
    write_hero_cache_from_bytes, write_hero_cache_from_path,
};
use crate::models::{AiModelSettings, AppSettings};
use crate::net::{self, is_http_url};
use crate::repo::GameRepo;
use crate::scraper::{MetadataUpdateOptions, ScrapeOptions, ScrapedMetadata, enrich_candidate};

const BG_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Cover,
    Background,
}

#[derive(Clone, Debug, Default)]
pub struct MediaPrepareOptions {
    pub proxy: Option<String>,
    /// 横幅构建失败时是否中止写入；为 `false` 时忽略横幅更新但继续写入其余字段。
    pub strict_bg: bool,
    /// 即使横幅地址未变且缓存存在也强制重建。
    pub force_rebuild_bg: bool,
}

enum BgPrepareOutcome {
    Keep,
    Clear,
}

async fn prepare_media_fields(
    app_data_dir: &Path,
    current_bg: Option<&str>,
    cover_path: Option<&str>,
    bg_path: &mut Option<String>,
    opts: &MediaPrepareOptions,
) -> Result<(), String> {
    let image_cache_dir = app_data_dir.join(IMAGE_CACHE_SUBDIR);
    let proxy = opts.proxy.as_deref();

    let cover_fut = async {
        if let Some(cover) = cover_path.map(str::trim).filter(|s| !s.is_empty()) {
            let _ = prefetch_cover_to_cache(&image_cache_dir, cover, proxy).await;
        }
    };

    let bg_fut = async {
        let Some(bg) = bg_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(BgPrepareOutcome::Keep);
        };
        let cache_path = hero_cache_path(app_data_dir, bg);
        let unchanged = current_bg.map(str::trim) == Some(bg);
        if !opts.force_rebuild_bg && unchanged && cache_path.is_file() {
            return Ok(BgPrepareOutcome::Keep);
        }

        let build_res = if is_http_url(bg) {
            match net::get_bytes(bg, BG_DOWNLOAD_TIMEOUT, proxy).await {
                Ok(bytes) => {
                    run_blocking(move || write_hero_cache_from_bytes(&bytes, &cache_path).map(drop))
                        .await
                        .map_err(|e| e.into_message())
                        .and_then(|r| r)
                }
                Err(err) => Err(format!("下载横幅图失败：{err}")),
            }
        } else {
            let src_path = PathBuf::from(bg);
            run_blocking(move || write_hero_cache_from_path(&src_path, &cache_path).map(drop))
                .await
                .map_err(|e| e.into_message())
                .and_then(|r| r)
        };

        match build_res {
            Ok(()) => Ok(BgPrepareOutcome::Keep),
            Err(err) if opts.strict_bg => Err(err),
            Err(err) => {
                eprintln!("预计算刮削横幅失败，已忽略横幅更新：{err}");
                Ok(BgPrepareOutcome::Clear)
            }
        }
    };

    let ((), bg_res) = tokio::join!(cover_fut, bg_fut);
    if matches!(bg_res?, BgPrepareOutcome::Clear) {
        *bg_path = None;
    }
    Ok(())
}

/// 新增游戏（若携带封面或横幅则提前预下载并构建横幅缓存；横幅失败不阻断入库）。
pub async fn create_game_with_media(
    store: &Store,
    app_data_dir: &Path,
    mut input: CreateGameInput,
    proxy: Option<String>,
) -> CoreResult<GameWithTags> {
    let opts = MediaPrepareOptions {
        proxy,
        ..Default::default()
    };
    prepare_media_fields(
        app_data_dir,
        None,
        input.cover_path.as_deref(),
        &mut input.bg_path,
        &opts,
    )
    .await?;
    create_game(store, input).await
}

/// 写入元数据补丁（含标签 / 别名同步与横幅预计算），并回收不再被引用的旧横幅缓存。
pub async fn update_game_metadata_with_media(
    store: &Store,
    app_data_dir: &Path,
    id: String,
    mut patch: UpdateGameMetadataInput,
    opts: MediaPrepareOptions,
) -> CoreResult<GameWithTags> {
    let current_bg = find_game(store, &id)?.bg_path;
    prepare_media_fields(
        app_data_dir,
        current_bg.as_deref(),
        patch.cover_path.as_deref(),
        &mut patch.bg_path,
        &opts,
    )
    .await?;
    let updated = super::update_game_metadata(store, id, patch).await?;
    if current_bg != updated.game.bg_path {
        release_hero_cache(store, app_data_dir, current_bg).await;
    }
    Ok(updated)
}

/// 将本地图片设为封面或背景图（背景图强制重建预计算缓存，失败时中止写入）。
pub async fn set_game_media(
    store: &Store,
    app_data_dir: &Path,
    id: String,
    kind: MediaKind,
    path: String,
    proxy: Option<String>,
) -> CoreResult<GameWithTags> {
    let patch = match kind {
        MediaKind::Cover => UpdateGameMetadataInput {
            cover_path: Some(path),
            ..Default::default()
        },
        MediaKind::Background => UpdateGameMetadataInput {
            bg_path: Some(path),
            ..Default::default()
        },
    };
    let opts = MediaPrepareOptions {
        proxy,
        strict_bg: true,
        force_rebuild_bg: kind == MediaKind::Background,
    };
    update_game_metadata_with_media(store, app_data_dir, id, patch, opts).await
}

/// 手动编辑的元数据补丁（横幅构建失败时中止写入）。
pub async fn save_game_metadata(
    store: &Store,
    app_data_dir: &Path,
    id: String,
    patch: UpdateGameMetadataInput,
    proxy: Option<String>,
) -> CoreResult<GameWithTags> {
    let opts = MediaPrepareOptions {
        proxy,
        strict_bg: true,
        force_rebuild_bg: false,
    };
    update_game_metadata_with_media(store, app_data_dir, id, patch, opts).await
}

/// 在线刮削结果入库：横幅下载失败时不阻断元数据写入。
/// 返回更新后的条目，以及（开启「自动翻译外文简介」且新简介为外文时）待翻译的简介原文。
pub async fn apply_scraped_metadata(
    store: &Store,
    app_data_dir: &Path,
    id: String,
    patch: UpdateGameMetadataInput,
    proxy: Option<String>,
    ai: &AiModelSettings,
) -> CoreResult<(GameWithTags, Option<String>)> {
    let auto_translate_source = patch
        .description
        .as_deref()
        .filter(|desc| should_auto_translate(Some(desc), ai))
        .map(|desc| desc.trim().to_string());
    let opts = MediaPrepareOptions {
        proxy,
        ..Default::default()
    };
    let updated = update_game_metadata_with_media(store, app_data_dir, id, patch, opts).await?;
    Ok((updated, auto_translate_source))
}

/// 若已无任何游戏引用该横幅源，则删除其预计算缓存。
pub async fn release_hero_cache(store: &Store, app_data_dir: &Path, old_bg: Option<String>) {
    let Some(old) = old_bg
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let still_used = GameRepo::list_all(store).map_or(true, |games| {
        games
            .iter()
            .any(|g| g.bg_path.as_deref().map(str::trim) == Some(old.as_str()))
    });
    if !still_used {
        let app_data_dir = app_data_dir.to_path_buf();
        let _ = run_blocking(move || remove_hero_cache(&app_data_dir, &old)).await;
    }
}

pub enum TranslateOutcome {
    /// 译文已写入，附带更新后的条目与译文快照（已去除首尾空白）。
    Saved {
        game: Box<GameWithTags>,
        translated: String,
    },
    /// 翻译期间简介已被修改，放弃写入。
    Stale,
}

/// 翻译 `source` 并回写为游戏简介；仅当库中简介仍等于 `expected_current` 时写入，避免覆盖期间的修改。
pub async fn translate_game_description(
    store: &Store,
    id: String,
    source: String,
    expected_current: String,
    ai: AiModelSettings,
) -> CoreResult<TranslateOutcome> {
    let title = find_game(store, &id)?.title;
    let translated = translate_description(&source, &ai, &title).await?;
    let current = find_game(store, &id)?.description;
    if current.as_deref().map(str::trim) != Some(expected_current.trim()) {
        return Ok(TranslateOutcome::Stale);
    }
    let snapshot = translated.trim().to_string();
    let game = super::update_game_metadata(
        store,
        id,
        UpdateGameMetadataInput {
            description: Some(translated),
            ..Default::default()
        },
    )
    .await?;
    Ok(TranslateOutcome::Saved {
        game: Box::new(game),
        translated: snapshot,
    })
}

/// 从库中（可选同时从磁盘）删除游戏，并回收其不再被引用的横幅缓存。
pub async fn remove_game(
    store: &Store,
    app_data_dir: &Path,
    id: String,
    from_disk: bool,
) -> CoreResult<()> {
    let bg = find_game(store, &id)?.bg_path;
    if from_disk {
        super::delete_game_from_disk(store, id).await?;
    } else {
        super::delete_game(store, id).await?;
    }
    release_hero_cache(store, app_data_dir, bg).await;
    Ok(())
}

/// 应用在线刮削候选：补全详情（中文别名 / 横幅），按设置构建元数据补丁并入库。
/// 返回补全后的候选、更新后的条目，以及需要后台自动翻译的简介原文（若有）。
pub async fn apply_scraped_candidate(
    store: &Store,
    app_data_dir: &Path,
    id: String,
    candidate: ScrapedMetadata,
    settings: &AppSettings,
    overwrite_description: bool,
    merge_tags: bool,
) -> CoreResult<(ScrapedMetadata, GameWithTags, Option<String>)> {
    let opts = ScrapeOptions::from_settings(&settings.scrapers);
    let enriched = enrich_candidate(candidate, &opts).await;
    let patch = enriched.to_update_input(&MetadataUpdateOptions {
        overwrite_description,
        merge_tags,
        download_fanart: settings.scrapers.download_fanart,
    });
    let proxy = opts.proxy().map(str::to_string);
    let (game, translate_source) =
        apply_scraped_metadata(store, app_data_dir, id, patch, proxy, &settings.ai).await?;
    Ok((enriched, game, translate_source))
}
