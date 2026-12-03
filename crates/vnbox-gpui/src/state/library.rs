use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use gpui::{Context, Task};
use vnbox_core::llm::{should_auto_translate, translate_description};
use vnbox_core::models::{AiModelSettings, GameStatus};
use vnbox_core::search::{LibraryQuery, LibrarySearchIndex};
use vnbox_core::services::library::{self, CreateGameInput, GameWithTags, UpdateGameMetadataInput};

use vnbox_core::net::{self, is_http_url};

use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::covers::prefetch_cover_to_cache;
use crate::state::settings::SettingsState;
use crate::ui::toast::{ToastTone, toast};
use crate::utils::{
    hero_cache_path, remove_hero_cache, write_hero_cache_from_bytes, write_hero_cache_from_path,
};

const RECENT_LIMIT: usize = 5;

pub const STATUS_ORDER: [GameStatus; 4] = [
    GameStatus::Unplayed,
    GameStatus::Playing,
    GameStatus::Finished,
    GameStatus::Shelved,
];

pub fn status_label(status: GameStatus) -> &'static str {
    match status {
        GameStatus::Unplayed => "未游玩",
        GameStatus::Playing => "游玩中",
        GameStatus::Finished => "已通关",
        GameStatus::Shelved => "已搁置",
    }
}

/// 排序权重：常规状态在前，finished 置底，shelved 置于 finished 之后。
fn status_rank(status: GameStatus) -> u8 {
    match status {
        GameStatus::Unplayed | GameStatus::Playing => 0,
        GameStatus::Finished => 1,
        GameStatus::Shelved => 2,
    }
}

/// 稳定排序：finished / shelved 置底，同组内保持原有顺序。
fn sort_status_at_bottom(games: &mut [&GameWithTags]) {
    games.sort_by_key(|g| status_rank(g.game.status));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectionId {
    Recent,
    Favorites,
    All,
}

pub struct Section<'a> {
    pub id: SectionId,
    pub title: &'static str,
    pub games: Vec<&'a GameWithTags>,
}

/// 标签 / 会社 / 状态筛选（保持点选顺序）。
#[derive(Clone, Debug, Default)]
pub struct Filters {
    pub tags: Vec<String>,
    pub developers: Vec<String>,
    pub statuses: Vec<GameStatus>,
}

impl Filters {
    pub fn count(&self) -> usize {
        self.tags.len() + self.developers.len() + self.statuses.len()
    }
}

fn toggle_item<T: PartialEq>(list: &mut Vec<T>, item: T) {
    match list.iter().position(|x| *x == item) {
        Some(ix) => {
            list.remove(ix);
        }
        None => list.push(item),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Cover,
    Background,
}

/// 游戏库状态实体：游戏列表 + 内存搜索索引 + 搜索关键词与筛选。
pub struct LibraryState {
    pub games: Vec<GameWithTags>,
    pub loading: bool,
    pub error: Option<String>,
    pub search_query: String,
    pub filters: Filters,
    search_index: LibrarySearchIndex,
    translating_games: HashMap<String, Task<()>>,
    _reload_task: Option<Task<()>>,
}

impl LibraryState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut state = Self {
            games: Vec::new(),
            loading: true,
            error: None,
            search_query: String::new(),
            filters: Filters::default(),
            search_index: LibrarySearchIndex::default(),
            translating_games: HashMap::new(),
            _reload_task: None,
        };
        state.reload(cx);
        state
    }

    /// 某游戏是否正在后台自动翻译简介。
    pub fn is_translating_description(&self, game_id: &str) -> bool {
        self.translating_games.contains_key(game_id)
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        self.translating_games.clear();
        cx.notify();

        let store = AppServices::store(cx);
        let fetch = Tokio::run(cx, async move {
            let games = library::list_games(&store).await?;
            let index = LibrarySearchIndex::from_games(&games);
            Ok((games, index))
        });
        self._reload_task = Some(cx.spawn(async move |this, cx| {
            let res = fetch.await;
            let _ = this.update(cx, |state, cx| {
                state.loading = false;
                match res {
                    Ok((games, index)) => {
                        state.games = games;
                        state.search_index = index;
                    }
                    Err(err) => state.error = Some(err),
                }
                cx.notify();
            });
        }));
    }

    pub fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.search_query != query {
            self.search_query = query;
            cx.notify();
        }
    }

    pub fn toggle_tag(&mut self, tag: String, cx: &mut Context<Self>) {
        toggle_item(&mut self.filters.tags, tag);
        cx.notify();
    }

    pub fn toggle_developer(&mut self, developer: String, cx: &mut Context<Self>) {
        toggle_item(&mut self.filters.developers, developer);
        cx.notify();
    }

    pub fn toggle_status(&mut self, status: GameStatus, cx: &mut Context<Self>) {
        toggle_item(&mut self.filters.statuses, status);
        cx.notify();
    }

    pub fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.filters = Filters::default();
        cx.notify();
    }

    pub fn clear_search_and_filters(&mut self, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.filters = Filters::default();
        cx.notify();
    }

    pub fn has_active_search_or_filter(&self) -> bool {
        !self.search_query.trim().is_empty() || self.filters.count() > 0
    }

    /// 搜索 / 筛选结果（未激活搜索或筛选时为空）。
    /// 有搜索词时按拼音/首字母/多字段相关性排序（同等相关性再按状态置底）；仅筛选时保持状态置底排序。
    pub fn search_results(&self) -> Vec<&GameWithTags> {
        if !self.has_active_search_or_filter() {
            return Vec::new();
        }
        let query = LibraryQuery::new(&self.search_query);
        if query.is_empty() {
            let mut games: Vec<_> = self
                .games
                .iter()
                .filter(|g| matches_structured_filters(g, &self.filters))
                .collect();
            sort_status_at_bottom(&mut games);
            return games;
        }

        let mut scored: Vec<_> = self
            .games
            .iter()
            .filter(|g| matches_structured_filters(g, &self.filters))
            .filter_map(|g| {
                self.search_index
                    .score_game(&g.game.id, &query)
                    .map(|score| (g, score))
            })
            .collect();
        scored.sort_by(|(a, score_a), (b, score_b)| {
            score_a
                .cmp(score_b)
                .then_with(|| status_rank(a.game.status).cmp(&status_rank(b.game.status)))
        });
        scored.into_iter().map(|(g, _)| g).collect()
    }

    /// 「最近游玩」「收藏」「全部游戏」分组（对应 `buildLibrarySections`）。
    pub fn sections(&self) -> Vec<Section<'_>> {
        if self.games.is_empty() {
            return Vec::new();
        }
        let mut recent: Vec<_> = self
            .games
            .iter()
            .filter(|g| g.game.last_played_at.is_some())
            .collect();
        recent.sort_by(|a, b| {
            status_rank(a.game.status)
                .cmp(&status_rank(b.game.status))
                .then_with(|| b.game.last_played_at.cmp(&a.game.last_played_at))
        });
        recent.truncate(RECENT_LIMIT);

        let mut favorites: Vec<_> = self.games.iter().filter(|g| g.game.favorite).collect();
        sort_status_at_bottom(&mut favorites);

        let mut all: Vec<_> = self.games.iter().collect();
        sort_status_at_bottom(&mut all);

        let mut sections = Vec::with_capacity(3);
        if !recent.is_empty() {
            sections.push(Section {
                id: SectionId::Recent,
                title: "最近游玩",
                games: recent,
            });
        }
        if !favorites.is_empty() {
            sections.push(Section {
                id: SectionId::Favorites,
                title: "收藏",
                games: favorites,
            });
        }
        sections.push(Section {
            id: SectionId::All,
            title: "全部游戏",
            games: all,
        });
        sections
    }

    /// 游戏库中出现过的标签（去重排序），作为筛选候选项。
    pub fn available_tags(&self) -> Vec<String> {
        self.games
            .iter()
            .flat_map(|g| g.tags.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// 游戏库中出现过的会社（去重排序），作为筛选候选项。
    pub fn available_developers(&self) -> Vec<String> {
        self.games
            .iter()
            .filter_map(|g| g.game.developer.clone())
            .filter(|d| !d.trim().is_empty())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn find_game(&self, id: &str) -> Option<&GameWithTags> {
        self.games.iter().find(|g| g.game.id == id)
    }

    fn find_game_mut(&mut self, id: &str) -> Option<&mut GameWithTags> {
        self.games.iter_mut().find(|g| g.game.id == id)
    }

    pub fn toggle_favorite(&mut self, game_id: String, cx: &mut Context<Self>) {
        let Some(item) = self.find_game_mut(&game_id) else {
            return;
        };
        item.game.favorite = !item.game.favorite;
        let next = item.game.favorite;
        cx.notify();

        let store = AppServices::store(cx);
        Tokio::detach(cx, "更新收藏状态", async move {
            library::set_game_favorite(&store, game_id, next).await
        });
    }

    /// 切换「已通关 / 已搁置」标记；再次切换时按是否有游玩记录恢复为游玩中或未游玩。
    pub fn toggle_terminal_status(
        &mut self,
        game_id: &str,
        status: GameStatus,
        cx: &mut Context<Self>,
    ) -> Option<GameStatus> {
        let game = &mut self.find_game_mut(game_id)?.game;
        let next = if game.status != status {
            status
        } else if game.last_played_at.is_some() || game.total_play_seconds > 0 {
            GameStatus::Playing
        } else {
            GameStatus::Unplayed
        };
        game.status = next;
        cx.notify();

        let store = AppServices::store(cx);
        let id = game_id.to_string();
        Tokio::detach(cx, "更新游戏状态", async move {
            library::set_game_status(&store, id, next).await
        });
        Some(next)
    }

    /// 新增游戏并写入数据库（若携带封面或横幅则提前预下载并构建横幅缓存），成功后插入本地列表头部。
    pub fn create_game(
        &mut self,
        mut input: CreateGameInput,
        cx: &mut Context<Self>,
    ) -> Task<Result<GameWithTags, String>> {
        let svc = AppServices::get(cx).clone();
        let proxy = SettingsState::current_proxy(cx);
        let task = Tokio::run(cx, async move {
            prepare_media_fields(
                &svc.app_data_dir,
                None,
                input.cover_path.as_deref(),
                &mut input.bg_path,
                MediaPrepareOptions {
                    proxy,
                    strict_bg: false,
                    force_rebuild_bg: false,
                },
            )
            .await?;
            library::create_game(&svc.store, input).await
        });
        cx.spawn(async move |this, cx| {
            let created = task.await?;
            let _ = this.update(cx, |state, cx| {
                state.search_index.upsert(&created);
                state.games.insert(0, created.clone());
                cx.notify();
            });
            Ok(created)
        })
    }

    /// 从库中（可选同时从磁盘）删除游戏；成功后同步移除本地列表中的条目并清理孤立横幅缓存。
    pub fn delete_game(
        &mut self,
        game_id: String,
        from_disk: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let store = AppServices::store(cx);
        let id = game_id.clone();
        let task = Tokio::run(cx, async move {
            if from_disk {
                library::delete_game_from_disk(&store, id).await.map(drop)
            } else {
                library::delete_game(&store, id).await.map(drop)
            }
        });
        cx.spawn(async move |this, cx| {
            task.await?;
            let _ = this.update(cx, |state, cx| {
                let removed_bg = state
                    .find_game(&game_id)
                    .and_then(|g| g.game.bg_path.clone());
                state.games.retain(|g| g.game.id != game_id);
                state.search_index.remove(&game_id);
                state.translating_games.remove(&game_id);
                state.cleanup_unused_hero_cache(removed_bg, cx);
                cx.notify();
            });
            Ok(())
        })
    }

    /// 将本地图片设为封面或背景图（背景图先完成预计算落盘），写入数据库后替换本地条目。
    pub fn set_media(
        &mut self,
        game_id: String,
        kind: MediaKind,
        path: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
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
        let proxy = SettingsState::current_proxy(cx);
        self.update_metadata_with_options(
            game_id,
            patch,
            MediaPrepareOptions {
                proxy,
                strict_bg: true,
                force_rebuild_bg: kind == MediaKind::Background,
            },
            cx,
        )
    }

    /// 写入元数据补丁（含标签 / 别名同步与横幅预计算），成功后替换本地条目。
    pub fn update_metadata(
        &mut self,
        game_id: String,
        patch: UpdateGameMetadataInput,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        if patch.description.is_some() {
            self.translating_games.remove(&game_id);
        }
        let proxy = SettingsState::current_proxy(cx);
        self.update_metadata_with_options(
            game_id,
            patch,
            MediaPrepareOptions {
                proxy,
                strict_bg: true,
                force_rebuild_bg: false,
            },
            cx,
        )
    }

    /// 应用在线刮削所得元数据：使用刮削源代理并发预取远程封面与预计算横幅（横幅下载失败时不阻断元数据入库）；
    /// 若已开启「自动翻译外文简介」且新写入的简介为外文，则在入库成功后后台自动翻译为简体中文。
    pub fn apply_scraped_metadata(
        &mut self,
        game_id: String,
        patch: UpdateGameMetadataInput,
        proxy: Option<String>,
        ai: AiModelSettings,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        if patch.description.is_some() {
            self.translating_games.remove(&game_id);
        }
        let auto_translate_source = patch
            .description
            .as_deref()
            .filter(|desc| should_auto_translate(Some(desc), &ai))
            .map(|desc| desc.trim().to_string());
        let target_id = game_id.clone();
        let save = self.update_metadata_with_options(
            game_id,
            patch,
            MediaPrepareOptions {
                proxy,
                strict_bg: false,
                force_rebuild_bg: false,
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            save.await?;
            if let Some(source) = auto_translate_source {
                let _ = this.update(cx, |state, cx| {
                    let title = state
                        .find_game(&target_id)
                        .map(|g| g.game.title.clone())
                        .unwrap_or_default();
                    state.start_auto_translate_description(target_id, title, source, ai, cx);
                });
            }
            Ok(())
        })
    }

    fn start_auto_translate_description(
        &mut self,
        game_id: String,
        title: String,
        source: String,
        ai: AiModelSettings,
        cx: &mut Context<Self>,
    ) {
        let source_for_job = source.clone();
        let title_for_job = title.clone();
        let job = Tokio::spawn(cx, async move {
            translate_description(&source_for_job, &ai, &title_for_job).await
        });
        let id_for_task = game_id.clone();
        let task = cx.spawn(async move |this, cx| {
            let translated = match job.await.and_then(|res| res) {
                Ok(text) => text,
                Err(err) => {
                    let _ = this.update(cx, |state, cx| {
                        state.translating_games.remove(&id_for_task);
                        toast(
                            cx,
                            ToastTone::Error,
                            format!("自动翻译「{title}」简介失败：{err}"),
                        );
                        cx.notify();
                    });
                    return;
                }
            };

            let store_if_matches = this
                .read_with(cx, |state, cx| {
                    let still_matches = state
                        .find_game(&id_for_task)
                        .and_then(|g| g.game.description.as_deref())
                        .map(str::trim)
                        == Some(source.as_str());
                    still_matches.then(|| AppServices::store(cx))
                })
                .ok()
                .flatten();

            let Some(store) = store_if_matches else {
                let _ = this.update(cx, |state, cx| {
                    state.translating_games.remove(&id_for_task);
                    cx.notify();
                });
                return;
            };

            let id_for_db = id_for_task.clone();
            let save_job = cx.update(|cx| {
                Tokio::run(cx, async move {
                    library::update_game_metadata(
                        &store,
                        id_for_db,
                        UpdateGameMetadataInput {
                            description: Some(translated),
                            ..Default::default()
                        },
                    )
                    .await
                })
            });
            let save_result = save_job.await;
            let _ = this.update(cx, |state, cx| {
                state.translating_games.remove(&id_for_task);
                match save_result {
                    Ok(updated) => {
                        state.replace_game(updated, cx);
                        toast(
                            cx,
                            ToastTone::Success,
                            format!("已自动翻译「{title}」的简介"),
                        );
                    }
                    Err(err) => {
                        toast(
                            cx,
                            ToastTone::Error,
                            format!("保存「{title}」的自动翻译结果失败：{err}"),
                        );
                        cx.notify();
                    }
                }
            });
        });
        self.translating_games.insert(game_id, task);
        cx.notify();
    }

    fn update_metadata_with_options(
        &mut self,
        game_id: String,
        mut patch: UpdateGameMetadataInput,
        opts: MediaPrepareOptions,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let svc = AppServices::get(cx).clone();
        let current_bg = self
            .find_game(&game_id)
            .and_then(|g| g.game.bg_path.clone());
        let task = Tokio::run(cx, async move {
            prepare_media_fields(
                &svc.app_data_dir,
                current_bg.as_deref(),
                patch.cover_path.as_deref(),
                &mut patch.bg_path,
                opts,
            )
            .await?;
            library::update_game_metadata(&svc.store, game_id, patch).await
        });
        cx.spawn(async move |this, cx| {
            let updated = task.await?;
            let _ = this.update(cx, |state, cx| state.replace_game(updated, cx));
            Ok(())
        })
    }

    /// 重新读取单个游戏（启动 / 结束游玩后同步状态、累计时长与最近游玩时间）。
    pub fn refresh_game(&mut self, game_id: String, cx: &mut Context<Self>) {
        let store = AppServices::store(cx);
        let fetch = Tokio::run(cx, async move { library::get_game(&store, game_id).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Some(game)) = fetch.await {
                let _ = this.update(cx, |state, cx| state.replace_game(game, cx));
            }
        })
        .detach();
    }

    fn replace_game(&mut self, updated: GameWithTags, cx: &mut Context<Self>) {
        let Some(item) = self.games.iter_mut().find(|g| g.game.id == updated.game.id) else {
            return;
        };
        let prev_bg = (item.game.bg_path != updated.game.bg_path)
            .then(|| item.game.bg_path.clone())
            .flatten();
        *item = updated;
        self.search_index.upsert(item);
        self.cleanup_unused_hero_cache(prev_bg, cx);
        cx.notify();
    }

    fn cleanup_unused_hero_cache(&self, old_bg: Option<String>, cx: &Context<Self>) {
        let Some(old) = old_bg
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let still_used = self
            .games
            .iter()
            .any(|g| g.game.bg_path.as_deref().map(str::trim) == Some(old.as_str()));
        if !still_used {
            let app_data_dir = AppServices::get(cx).app_data_dir.clone();
            Tokio::run_blocking(cx, move || remove_hero_cache(&app_data_dir, &old)).detach();
        }
    }
}

struct MediaPrepareOptions {
    proxy: Option<String>,
    strict_bg: bool,
    force_rebuild_bg: bool,
}

enum BgPrepareOutcome {
    Keep,
    Clear,
}

/// 在元数据落库前并发预取远程封面并构建横幅 `.vnbg` 预计算缓存，保证后续点击详情页可直接读取。
async fn prepare_media_fields(
    app_data_dir: &Path,
    current_bg: Option<&str>,
    cover_path: Option<&str>,
    bg_path: &mut Option<String>,
    opts: MediaPrepareOptions,
) -> Result<(), String> {
    let image_cache_dir = app_data_dir.join("image_cache");
    let proxy = opts.proxy.as_deref();

    let cover_fut = async {
        if let Some(cover) = cover_path.map(str::trim).filter(|s| !s.is_empty()) {
            let _ = prefetch_cover_to_cache(&image_cache_dir, cover, proxy).await;
        }
    };

    let bg_fut = async {
        let Some(raw_bg) = bg_path.as_deref() else {
            return Ok(BgPrepareOutcome::Keep);
        };
        let bg = raw_bg.trim();
        if bg.is_empty() {
            return Ok(BgPrepareOutcome::Keep);
        }
        let cache_path = hero_cache_path(app_data_dir, bg);
        let unchanged = current_bg.map(str::trim) == Some(bg);
        if !opts.force_rebuild_bg && unchanged && cache_path.is_file() {
            return Ok(BgPrepareOutcome::Keep);
        }

        let build_res = if is_http_url(bg) {
            match net::get_bytes(bg, std::time::Duration::from_secs(15), proxy).await {
                Ok(bytes) => tokio::task::spawn_blocking(move || {
                    write_hero_cache_from_bytes(&bytes, &cache_path).map(drop)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r),
                Err(err) => Err(format!("下载横幅图失败：{err}")),
            }
        } else {
            let src_path = PathBuf::from(bg);
            tokio::task::spawn_blocking(move || {
                write_hero_cache_from_path(&src_path, &cache_path).map(drop)
            })
            .await
            .map_err(|e| e.to_string())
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

/// 结构化筛选条件（状态 / 会社 / 标签）。
fn matches_structured_filters(item: &GameWithTags, filters: &Filters) -> bool {
    let game = &item.game;
    if !filters.statuses.is_empty() && !filters.statuses.contains(&game.status) {
        return false;
    }
    let developer = game.developer.as_deref().unwrap_or_default();
    if !filters.developers.is_empty() && !filters.developers.iter().any(|d| d == developer) {
        return false;
    }
    filters.tags.iter().all(|t| item.tags.contains(t))
}
