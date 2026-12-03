//! 游戏库列表的派生视图：结构化筛选、搜索排序、首页分组与筛选候选项（纯函数，供 UI 层直接渲染）。

use std::collections::BTreeSet;

use super::GameWithTags;
use crate::models::{Game, GameStatus};
use crate::search::{LibraryQuery, LibrarySearchIndex};

const RECENT_LIMIT: usize = 5;

pub const STATUS_ORDER: [GameStatus; 4] = [
    GameStatus::Unplayed,
    GameStatus::Playing,
    GameStatus::Finished,
    GameStatus::Shelved,
];

/// 排序权重：常规状态在前，finished 置底，shelved 置于 finished 之后。
pub fn status_rank(status: GameStatus) -> u8 {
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

/// 切换「已通关 / 已搁置」标记后的目标状态；再次切换时按是否有游玩记录恢复为游玩中或未游玩。
pub fn next_terminal_status(game: &Game, status: GameStatus) -> GameStatus {
    if game.status != status {
        status
    } else if game.last_played_at.is_some() || game.total_play_seconds > 0 {
        GameStatus::Playing
    } else {
        GameStatus::Unplayed
    }
}

/// 标签 / 会社 / 状态筛选（保持点选顺序）。
#[derive(Clone, Debug, Default)]
pub struct LibraryFilters {
    pub tags: Vec<String>,
    pub developers: Vec<String>,
    pub statuses: Vec<GameStatus>,
}

fn toggle_item<T: PartialEq>(list: &mut Vec<T>, item: T) {
    match list.iter().position(|x| *x == item) {
        Some(ix) => {
            list.remove(ix);
        }
        None => list.push(item),
    }
}

impl LibraryFilters {
    pub fn count(&self) -> usize {
        self.tags.len() + self.developers.len() + self.statuses.len()
    }

    pub fn toggle_tag(&mut self, tag: String) {
        toggle_item(&mut self.tags, tag);
    }

    pub fn toggle_developer(&mut self, developer: String) {
        toggle_item(&mut self.developers, developer);
    }

    pub fn toggle_status(&mut self, status: GameStatus) {
        toggle_item(&mut self.statuses, status);
    }

    /// 结构化筛选条件（状态 / 会社 / 标签）。
    pub fn matches(&self, item: &GameWithTags) -> bool {
        let game = &item.game;
        if !self.statuses.is_empty() && !self.statuses.contains(&game.status) {
            return false;
        }
        let developer = game.developer.as_deref().unwrap_or_default();
        if !self.developers.is_empty() && !self.developers.iter().any(|d| d == developer) {
            return false;
        }
        self.tags.iter().all(|t| item.tags.contains(t))
    }
}

pub fn has_active_search_or_filter(query: &str, filters: &LibraryFilters) -> bool {
    !query.trim().is_empty() || filters.count() > 0
}

/// 搜索 / 筛选结果（未激活搜索或筛选时为空）。
/// 有搜索词时按拼音/首字母/多字段相关性排序（同等相关性再按状态置底）；仅筛选时保持状态置底排序。
pub fn search_games<'a>(
    games: &'a [GameWithTags],
    index: &LibrarySearchIndex,
    raw_query: &str,
    filters: &LibraryFilters,
) -> Vec<&'a GameWithTags> {
    if !has_active_search_or_filter(raw_query, filters) {
        return Vec::new();
    }
    let query = LibraryQuery::new(raw_query);
    let filtered = games.iter().filter(|g| filters.matches(g));
    if query.is_empty() {
        let mut games: Vec<_> = filtered.collect();
        sort_status_at_bottom(&mut games);
        return games;
    }

    let mut scored: Vec<_> = filtered
        .filter_map(|g| index.score_game(&g.game.id, &query).map(|score| (g, score)))
        .collect();
    scored.sort_by(|(a, score_a), (b, score_b)| {
        score_a
            .cmp(score_b)
            .then_with(|| status_rank(a.game.status).cmp(&status_rank(b.game.status)))
    });
    scored.into_iter().map(|(g, _)| g).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectionId {
    Recent,
    Favorites,
    All,
}

pub struct LibrarySection<'a> {
    pub id: SectionId,
    pub games: Vec<&'a GameWithTags>,
}

/// 「最近游玩」「收藏」「全部游戏」分组；空分组（全部游戏除外）不返回。
pub fn build_sections(games: &[GameWithTags]) -> Vec<LibrarySection<'_>> {
    if games.is_empty() {
        return Vec::new();
    }
    let mut recent: Vec<_> = games
        .iter()
        .filter(|g| g.game.last_played_at.is_some())
        .collect();
    recent.sort_by(|a, b| {
        status_rank(a.game.status)
            .cmp(&status_rank(b.game.status))
            .then_with(|| b.game.last_played_at.cmp(&a.game.last_played_at))
    });
    recent.truncate(RECENT_LIMIT);

    let mut favorites: Vec<_> = games.iter().filter(|g| g.game.favorite).collect();
    sort_status_at_bottom(&mut favorites);

    let mut all: Vec<_> = games.iter().collect();
    sort_status_at_bottom(&mut all);

    [
        (SectionId::Recent, recent),
        (SectionId::Favorites, favorites),
        (SectionId::All, all),
    ]
    .into_iter()
    .filter(|(id, games)| *id == SectionId::All || !games.is_empty())
    .map(|(id, games)| LibrarySection { id, games })
    .collect()
}

/// 游戏库中出现过的标签（去重排序），作为筛选候选项。
pub fn available_tags(games: &[GameWithTags]) -> Vec<String> {
    games
        .iter()
        .flat_map(|g| g.tags.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// 游戏库中出现过的会社（去重排序），作为筛选候选项。
pub fn available_developers(games: &[GameWithTags]) -> Vec<String> {
    games
        .iter()
        .filter_map(|g| g.game.developer.clone())
        .filter(|d| !d.trim().is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Game;

    fn sample_game(id: &str) -> Game {
        Game {
            id: id.into(),
            title: id.into(),
            ..Default::default()
        }
    }

    fn item(
        id: &str,
        status: GameStatus,
        favorite: bool,
        last_played: Option<i64>,
    ) -> GameWithTags {
        let mut game = sample_game(id);
        game.status = status;
        game.favorite = favorite;
        game.last_played_at = last_played;
        GameWithTags {
            game,
            tags: vec!["纯爱".into()],
            aliases: Vec::new(),
        }
    }

    #[test]
    fn sections_skip_empty_groups_and_sink_finished() {
        let games = vec![
            item("a", GameStatus::Finished, false, Some(10)),
            item("b", GameStatus::Playing, true, Some(5)),
            item("c", GameStatus::Unplayed, false, None),
        ];
        let sections = build_sections(&games);
        let ids: Vec<_> = sections.iter().map(|s| s.id).collect();
        assert_eq!(
            ids,
            [SectionId::Recent, SectionId::Favorites, SectionId::All]
        );
        let recent: Vec<_> = sections[0]
            .games
            .iter()
            .map(|g| g.game.id.as_str())
            .collect();
        assert_eq!(recent, ["b", "a"]);
        let all: Vec<_> = sections[2]
            .games
            .iter()
            .map(|g| g.game.id.as_str())
            .collect();
        assert_eq!(all, ["b", "c", "a"]);
    }

    #[test]
    fn filters_toggle_and_match() {
        let games = vec![
            item("a", GameStatus::Finished, false, None),
            item("b", GameStatus::Playing, false, None),
        ];
        let index = LibrarySearchIndex::from_games(&games);
        let mut filters = LibraryFilters::default();
        assert!(search_games(&games, &index, "", &filters).is_empty());
        filters.toggle_status(GameStatus::Playing);
        let hits: Vec<_> = search_games(&games, &index, "", &filters)
            .iter()
            .map(|g| g.game.id.clone())
            .collect();
        assert_eq!(hits, ["b"]);
        filters.toggle_status(GameStatus::Playing);
        assert_eq!(filters.count(), 0);
    }

    #[test]
    fn terminal_status_toggles_back_by_play_history() {
        let mut game = sample_game("x");
        game.status = GameStatus::Unplayed;
        assert_eq!(
            next_terminal_status(&game, GameStatus::Finished),
            GameStatus::Finished
        );
        game.status = GameStatus::Finished;
        assert_eq!(
            next_terminal_status(&game, GameStatus::Finished),
            GameStatus::Unplayed
        );
        game.total_play_seconds = 60;
        assert_eq!(
            next_terminal_status(&game, GameStatus::Finished),
            GameStatus::Playing
        );
    }
}
