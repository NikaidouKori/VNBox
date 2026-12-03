use std::collections::HashMap;

use gpui::{Context, Task};
use vnbox_core::models::{AiModelSettings, GameStatus};
use vnbox_core::scraper::ScrapedMetadata;
use vnbox_core::search::LibrarySearchIndex;
use vnbox_core::services::library::{
    self, CreateGameInput, GameWithTags, LibraryFilters, TranslateOutcome, UpdateGameMetadataInput,
};

pub use vnbox_core::services::library::{MediaKind, STATUS_ORDER, SectionId};

use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::settings::SettingsState;
use crate::ui::toast::{ToastTone, toast};

pub fn status_label(status: GameStatus) -> &'static str {
    match status {
        GameStatus::Unplayed => "未游玩",
        GameStatus::Playing => "游玩中",
        GameStatus::Finished => "已通关",
        GameStatus::Shelved => "已搁置",
    }
}

fn section_title(id: SectionId) -> &'static str {
    match id {
        SectionId::Recent => "最近游玩",
        SectionId::Favorites => "收藏",
        SectionId::All => "全部游戏",
    }
}

pub struct Section<'a> {
    pub id: SectionId,
    pub title: &'static str,
    pub games: Vec<&'a GameWithTags>,
}

/// 手动翻译简介的结果。
pub enum DescriptionTranslation {
    /// 已写入，附带译文快照。
    Saved(String),
    /// 期间简介已被修改，已跳过。
    Stale,
}

/// 游戏库状态实体：游戏列表 + 内存搜索索引 + 搜索关键词与筛选；
/// 列表派生（筛选 / 排序 / 分组）与写入编排均委托给 `vnbox_core::services::library`。
pub struct LibraryState {
    pub games: Vec<GameWithTags>,
    pub loading: bool,
    pub error: Option<String>,
    pub search_query: String,
    pub filters: LibraryFilters,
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
            filters: LibraryFilters::default(),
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
        self.filters.toggle_tag(tag);
        cx.notify();
    }

    pub fn toggle_developer(&mut self, developer: String, cx: &mut Context<Self>) {
        self.filters.toggle_developer(developer);
        cx.notify();
    }

    pub fn toggle_status(&mut self, status: GameStatus, cx: &mut Context<Self>) {
        self.filters.toggle_status(status);
        cx.notify();
    }

    pub fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.filters = LibraryFilters::default();
        cx.notify();
    }

    pub fn clear_search_and_filters(&mut self, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.filters = LibraryFilters::default();
        cx.notify();
    }

    pub fn has_active_search_or_filter(&self) -> bool {
        library::has_active_search_or_filter(&self.search_query, &self.filters)
    }

    /// 搜索 / 筛选结果（未激活搜索或筛选时为空）。
    pub fn search_results(&self) -> Vec<&GameWithTags> {
        library::search_games(
            &self.games,
            &self.search_index,
            &self.search_query,
            &self.filters,
        )
    }

    /// 「最近游玩」「收藏」「全部游戏」分组。
    pub fn sections(&self) -> Vec<Section<'_>> {
        library::build_sections(&self.games)
            .into_iter()
            .map(|s| Section {
                id: s.id,
                title: section_title(s.id),
                games: s.games,
            })
            .collect()
    }

    pub fn available_tags(&self) -> Vec<String> {
        library::available_tags(&self.games)
    }

    pub fn available_developers(&self) -> Vec<String> {
        library::available_developers(&self.games)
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
        let next = library::next_terminal_status(game, status);
        game.status = next;
        cx.notify();

        let store = AppServices::store(cx);
        let id = game_id.to_string();
        Tokio::detach(cx, "更新游戏状态", async move {
            library::set_game_status(&store, id, next).await
        });
        Some(next)
    }

    /// 新增游戏并写入数据库（含封面预下载与横幅缓存构建），成功后插入本地列表头部。
    pub fn create_game(
        &mut self,
        input: CreateGameInput,
        cx: &mut Context<Self>,
    ) -> Task<Result<GameWithTags, String>> {
        let svc = AppServices::core(cx);
        let proxy = SettingsState::current_proxy(cx);
        let task = Tokio::run(cx, async move {
            library::create_game_with_media(&svc.store, &svc.app_data_dir, input, proxy).await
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

    /// 从库中（可选同时从磁盘）删除游戏；成功后同步移除本地列表中的条目。
    pub fn delete_game(
        &mut self,
        game_id: String,
        from_disk: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let svc = AppServices::core(cx);
        let id = game_id.clone();
        let task = Tokio::run(cx, async move {
            library::remove_game(&svc.store, &svc.app_data_dir, id, from_disk).await
        });
        cx.spawn(async move |this, cx| {
            task.await?;
            let _ = this.update(cx, |state, cx| {
                state.games.retain(|g| g.game.id != game_id);
                state.search_index.remove(&game_id);
                state.translating_games.remove(&game_id);
                cx.notify();
            });
            Ok(())
        })
    }

    /// 将本地图片设为封面或背景图。
    pub fn set_media(
        &mut self,
        game_id: String,
        kind: MediaKind,
        path: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let svc = AppServices::core(cx);
        let proxy = SettingsState::current_proxy(cx);
        let task = Tokio::run(cx, async move {
            library::set_game_media(&svc.store, &svc.app_data_dir, game_id, kind, path, proxy).await
        });
        self.finish_update(task, cx)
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
        let svc = AppServices::core(cx);
        let proxy = SettingsState::current_proxy(cx);
        let task = Tokio::run(cx, async move {
            library::save_game_metadata(&svc.store, &svc.app_data_dir, game_id, patch, proxy).await
        });
        self.finish_update(task, cx)
    }

    /// 应用在线刮削候选（补全详情后入库）；若需要，入库成功后后台自动翻译外文简介。
    /// 返回补全后的候选。
    pub fn apply_scraped_candidate(
        &mut self,
        game_id: String,
        candidate: ScrapedMetadata,
        overwrite_description: bool,
        merge_tags: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<ScrapedMetadata, String>> {
        let svc = AppServices::core(cx);
        let settings = SettingsState::current_settings(cx);
        let task = Tokio::run(cx, async move {
            let (enriched, game, translate) = library::apply_scraped_candidate(
                &svc.store,
                &svc.app_data_dir,
                game_id,
                candidate,
                &settings,
                overwrite_description,
                merge_tags,
            )
            .await?;
            Ok((enriched, game, translate, settings.ai))
        });
        cx.spawn(async move |this, cx| {
            let (enriched, game, translate, ai) = task.await?;
            let _ = this.update(cx, |state, cx| {
                let id = game.game.id.clone();
                if enriched.description.is_some() {
                    state.translating_games.remove(&id);
                }
                state.replace_game(game, cx);
                if let Some(source) = translate {
                    state.start_auto_translate_description(id, source, ai, cx);
                }
            });
            Ok(enriched)
        })
    }

    /// 翻译 `source` 并回写简介（仅当库中简介仍为 `expected_current` 时写入）。
    pub fn translate_description(
        &mut self,
        game_id: String,
        source: String,
        expected_current: String,
        ai: AiModelSettings,
        cx: &mut Context<Self>,
    ) -> Task<Result<DescriptionTranslation, String>> {
        let store = AppServices::store(cx);
        let task = Tokio::run(cx, async move {
            library::translate_game_description(&store, game_id, source, expected_current, ai).await
        });
        cx.spawn(async move |this, cx| match task.await? {
            TranslateOutcome::Saved { game, translated } => {
                let _ = this.update(cx, |state, cx| state.replace_game(*game, cx));
                Ok(DescriptionTranslation::Saved(translated))
            }
            TranslateOutcome::Stale => Ok(DescriptionTranslation::Stale),
        })
    }

    fn start_auto_translate_description(
        &mut self,
        game_id: String,
        source: String,
        ai: AiModelSettings,
        cx: &mut Context<Self>,
    ) {
        let title = self
            .find_game(&game_id)
            .map(|g| g.game.title.clone())
            .unwrap_or_default();
        let job = self.translate_description(game_id.clone(), source.clone(), source, ai, cx);
        let id = game_id.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |state, cx| {
                state.translating_games.remove(&id);
                match result {
                    Ok(DescriptionTranslation::Saved(_)) => toast(
                        cx,
                        ToastTone::Success,
                        format!("已自动翻译「{title}」的简介"),
                    ),
                    Ok(DescriptionTranslation::Stale) => {}
                    Err(err) => toast(
                        cx,
                        ToastTone::Error,
                        format!("自动翻译「{title}」简介失败：{err}"),
                    ),
                }
                cx.notify();
            });
        });
        self.translating_games.insert(game_id, task);
        cx.notify();
    }

    fn finish_update(
        &mut self,
        task: Task<Result<GameWithTags, String>>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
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
        *item = updated;
        self.search_index.upsert(item);
        cx.notify();
    }
}
