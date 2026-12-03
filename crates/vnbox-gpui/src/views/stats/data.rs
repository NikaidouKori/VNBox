//! 游玩统计模态框的数据快照与聚合计算（纯函数，便于单元测试）。

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Datelike as _, Duration, Local, NaiveDate, TimeZone as _, Weekday};
use vnbox_core::models::{GameStatus, PlaySession};
use vnbox_core::services::library::GameWithTags;

/// 全年热力图展示的周数（52 周 = 364 天，覆盖完整 12 个月）。
pub const HEATMAP_WEEKS: usize = 52;
/// 下方双栏（常玩制作社团 / 时长排行）最多展示条数。
pub const RANK_LIMIT: usize = 5;

/// 从数据库异步加载的会话数据快照。
#[derive(Clone, Debug, Default)]
pub struct SessionSnapshot {
    pub window_sessions: Vec<PlaySession>,
}

#[derive(Clone, Debug)]
pub struct HeatmapDay {
    pub date: NaiveDate,
    pub seconds: i64,
    pub session_count: usize,
    /// 强度等级 `0..=4`。
    pub level: u8,
    pub is_future: bool,
    pub games: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct HeatmapWeek {
    pub month_label: Option<String>,
    pub days: Vec<HeatmapDay>,
}

#[derive(Clone, Debug)]
pub struct DeveloperRankItem {
    pub developer: String,
    pub game_count: usize,
    pub play_seconds: i64,
}

#[derive(Clone, Debug)]
pub struct GameRankItem {
    pub id: String,
    pub title: String,
    pub developer: Option<String>,
    pub status: GameStatus,
    pub play_seconds: i64,
}

#[derive(Clone, Debug)]
pub struct StatsOverview {
    pub total_play_seconds: i64,
    pub finished_games: usize,
    pub active_days_in_window: usize,
    pub longest_streak_days: usize,
    pub heatmap: Vec<HeatmapWeek>,
    pub developer_ranking: Vec<DeveloperRankItem>,
    pub game_ranking: Vec<GameRankItem>,
}

impl StatsOverview {
    pub fn find_day(&self, date: NaiveDate) -> Option<&HeatmapDay> {
        self.heatmap
            .iter()
            .flat_map(|w| w.days.iter())
            .find(|d| d.date == date && !d.is_future)
    }
}

/// 返回热力图窗口查询起始 Unix 秒（比展示首日多留 2 天缓冲以应对时区边界）。
pub fn heatmap_query_since_unix(today: NaiveDate) -> i64 {
    let start = heatmap_start_date(today) - Duration::days(2);
    start
        .and_hms_opt(0, 0, 0)
        .and_then(|dt| Local.from_local_datetime(&dt).earliest())
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

/// 热力图起始日期：包含 `today` 所在周（周一至周日）在内共 `HEATMAP_WEEKS` 周的第一个周一。
pub fn heatmap_start_date(today: NaiveDate) -> NaiveDate {
    let days_from_mon = today.weekday().num_days_from_monday() as i64;
    let this_monday = today - Duration::days(days_from_mon);
    this_monday - Duration::days((HEATMAP_WEEKS as i64 - 1) * 7)
}

/// 将单日游玩秒数映射为 `0..=4` 热力强度等级。
pub fn duration_to_level(seconds: i64) -> u8 {
    if seconds <= 0 {
        0
    } else if seconds < 30 * 60 {
        1
    } else if seconds < 90 * 60 {
        2
    } else if seconds < 3 * 3600 {
        3
    } else {
        4
    }
}

#[derive(Default)]
struct DayBucket {
    seconds: i64,
    session_count: usize,
    games: Vec<String>,
}

#[derive(Default)]
struct DevAgg {
    game_count: usize,
    play_seconds: i64,
}

/// 聚合游戏库状态与数据库会话快照，生成前端渲染所需的统计数据。
pub fn build_overview(
    games: &[GameWithTags],
    live_deltas: &HashMap<String, i64>,
    sessions: &SessionSnapshot,
    today: NaiveDate,
) -> StatsOverview {
    let mut title_map: HashMap<&str, &str> = HashMap::with_capacity(games.len());
    let mut total_play_seconds = 0i64;
    let mut finished_games = 0usize;

    let mut dev_agg: HashMap<String, DevAgg> = HashMap::new();
    let mut game_ranking: Vec<GameRankItem> = Vec::new();

    for item in games {
        let g = &item.game;
        title_map.insert(g.id.as_str(), g.title.as_str());

        if g.status == GameStatus::Finished {
            finished_games += 1;
        }

        let live = live_deltas.get(&g.id).copied().unwrap_or(0).max(0);
        let effective_play = g.total_play_seconds.max(0) + live;
        total_play_seconds += effective_play;

        if let Some(dev) = g
            .developer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let entry = dev_agg.entry(dev.to_string()).or_default();
            entry.game_count += 1;
            entry.play_seconds += effective_play;
        }

        if effective_play > 0 {
            game_ranking.push(GameRankItem {
                id: g.id.clone(),
                title: g.title.clone(),
                developer: g.developer.clone(),
                status: g.status,
                play_seconds: effective_play,
            });
        }
    }

    let mut developer_ranking: Vec<DeveloperRankItem> = dev_agg
        .into_iter()
        .filter(|(_, agg)| agg.play_seconds > 0)
        .map(|(developer, agg)| DeveloperRankItem {
            developer,
            game_count: agg.game_count,
            play_seconds: agg.play_seconds,
        })
        .collect();
    developer_ranking.sort_by(|a, b| {
        b.play_seconds
            .cmp(&a.play_seconds)
            .then_with(|| b.game_count.cmp(&a.game_count))
            .then_with(|| a.developer.cmp(&b.developer))
    });
    developer_ranking.truncate(RANK_LIMIT);

    game_ranking.sort_by(|a, b| {
        b.play_seconds
            .cmp(&a.play_seconds)
            .then_with(|| a.title.cmp(&b.title))
    });
    game_ranking.truncate(RANK_LIMIT);

    // 按本地日期分桶近一年内的游玩记录
    let mut buckets: BTreeMap<NaiveDate, DayBucket> = BTreeMap::new();
    for s in &sessions.window_sessions {
        let dur = s.duration_seconds.max(0);
        if dur == 0 {
            continue;
        }
        let Some(dt) = DateTime::from_timestamp(s.started_at, 0) else {
            continue;
        };
        let date = dt.with_timezone(&Local).date_naive();
        let entry = buckets.entry(date).or_default();
        entry.seconds += dur;
        entry.session_count += 1;
        let title = title_map
            .get(s.game_id.as_str())
            .copied()
            .unwrap_or("已移除的游戏");
        if entry.games.len() < 3 && !entry.games.iter().any(|t| t == title) {
            entry.games.push(title.to_string());
        }
    }

    // 若当前有游戏正在运行，把实时增量并入今天的桶
    for (game_id, &live) in live_deltas {
        if live <= 0 {
            continue;
        }
        let entry = buckets.entry(today).or_default();
        entry.seconds += live;
        let title = title_map
            .get(game_id.as_str())
            .copied()
            .unwrap_or("正在游玩的游戏");
        if entry.games.len() < 3 && !entry.games.iter().any(|t| t == title) {
            entry.games.push(title.to_string());
        }
    }

    let start_date = heatmap_start_date(today);
    let label_first_week = (start_date + Duration::days(13)).month() == start_date.month();
    let mut heatmap = Vec::with_capacity(HEATMAP_WEEKS);
    let mut active_days_in_window = 0usize;
    let mut longest_streak_days = 0usize;
    let mut run_streak = 0usize;
    let mut last_labeled_month: Option<u32> = None;

    for week_ix in 0..HEATMAP_WEEKS {
        let week_start = start_date + Duration::days((week_ix as i64) * 7);
        let mut days = Vec::with_capacity(7);
        let mut month_label = None;

        for day_ix in 0..7 {
            let date = week_start + Duration::days(day_ix);
            let is_future = date > today;

            // 含某月 1 号的周标注该月；若前两周不跨月则在首周标注起始月份，确保任意相邻两列标签不重叠
            if (week_ix == 0 && day_ix == 0 && label_first_week) || date.day() == 1 {
                let m = date.month();
                if last_labeled_month != Some(m) && !is_future {
                    month_label = Some(format!("{m}月"));
                    last_labeled_month = Some(m);
                }
            }

            let bucket = (!is_future).then(|| buckets.get(&date)).flatten();
            let seconds = bucket.map_or(0, |b| b.seconds);
            let session_count = bucket.map_or(0, |b| b.session_count);
            let games = bucket.map(|b| b.games.clone()).unwrap_or_default();
            if !is_future {
                if seconds > 0 {
                    active_days_in_window += 1;
                    run_streak += 1;
                    longest_streak_days = longest_streak_days.max(run_streak);
                } else {
                    run_streak = 0;
                }
            }
            days.push(HeatmapDay {
                date,
                seconds,
                session_count,
                level: if is_future {
                    0
                } else {
                    duration_to_level(seconds)
                },
                is_future,
                games,
            });
        }

        heatmap.push(HeatmapWeek { month_label, days });
    }

    StatsOverview {
        total_play_seconds,
        finished_games,
        active_days_in_window,
        longest_streak_days,
        heatmap,
        developer_ranking,
        game_ranking,
    }
}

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
    use vnbox_core::models::Game;

    fn sample_game_item(
        id: &str,
        title: &str,
        dev: Option<&str>,
        play: i64,
        status: GameStatus,
    ) -> GameWithTags {
        GameWithTags {
            game: Game {
                id: id.into(),
                title: title.into(),
                original_title: None,
                developer: dev.map(String::from),
                vndb_id: None,
                bangumi_id: None,
                install_dir: "C:\\Games".into(),
                exe_rel_path: "game.exe".into(),
                launch_args: None,
                launch_config_json: None,
                save_dir: None,
                save_config_json: None,
                disk_size_bytes: 0,
                status,
                total_play_seconds: play,
                last_played_at: None,
                cover_path: None,
                bg_path: None,
                favorite: false,
                release_date: None,
                engine: None,
                language: None,
                length_minutes: None,
                external_rating: None,
                user_rating: None,
                description: None,
                extra_json: None,
                created_at: 0,
                updated_at: 0,
            },
            tags: Vec::new(),
            aliases: Vec::new(),
        }
    }

    #[test]
    fn heatmap_aligns_to_monday_and_aggregates_developers() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 28).unwrap(); // Saturday
        assert_eq!(heatmap_start_date(today).weekday(), Weekday::Mon);

        let games = vec![
            sample_game_item(
                "g1",
                "CLANNAD",
                Some("Key"),
                68 * 3600,
                GameStatus::Finished,
            ),
            sample_game_item(
                "g2",
                "AIR",
                Some("Key"),
                40 * 3600 + 1800,
                GameStatus::Finished,
            ),
            sample_game_item(
                "g3",
                "千恋＊万花",
                Some("柚子社"),
                42 * 3600,
                GameStatus::Playing,
            ),
        ];

        let ts_d1 = (today - Duration::days(3))
            .and_hms_opt(12, 0, 0)
            .and_then(|dt| Local.from_local_datetime(&dt).earliest())
            .unwrap()
            .timestamp();
        let ts_d2 = (today - Duration::days(2))
            .and_hms_opt(12, 0, 0)
            .and_then(|dt| Local.from_local_datetime(&dt).earliest())
            .unwrap()
            .timestamp();
        let ts_d3 = (today - Duration::days(1))
            .and_hms_opt(12, 0, 0)
            .and_then(|dt| Local.from_local_datetime(&dt).earliest())
            .unwrap()
            .timestamp();

        let snapshot = SessionSnapshot {
            window_sessions: vec![
                PlaySession {
                    id: "s1".into(),
                    game_id: "g1".into(),
                    started_at: ts_d1,
                    ended_at: Some(ts_d1 + 3600),
                    duration_seconds: 3600,
                },
                PlaySession {
                    id: "s2".into(),
                    game_id: "g2".into(),
                    started_at: ts_d2,
                    ended_at: Some(ts_d2 + 1800),
                    duration_seconds: 1800,
                },
                PlaySession {
                    id: "s3".into(),
                    game_id: "g3".into(),
                    started_at: ts_d3,
                    ended_at: Some(ts_d3 + 5400),
                    duration_seconds: 5400,
                },
            ],
        };

        let overview = build_overview(&games, &HashMap::new(), &snapshot, today);
        assert_eq!(overview.heatmap.len(), HEATMAP_WEEKS);
        assert!(overview.heatmap.last().unwrap().days[6].is_future);
        assert_eq!(overview.active_days_in_window, 3);
        assert_eq!(overview.longest_streak_days, 3);
        assert_eq!(overview.finished_games, 2);

        assert_eq!(overview.developer_ranking.len(), 2);
        assert_eq!(overview.developer_ranking[0].developer, "Key");
        assert_eq!(overview.developer_ranking[0].game_count, 2);
        assert_eq!(
            format_short_hours(overview.developer_ranking[0].play_seconds),
            "108.5h"
        );
        assert_eq!(overview.game_ranking[0].id, "g1");
        assert_eq!(
            format_short_hours(overview.game_ranking[0].play_seconds),
            "68h"
        );
    }

    #[test]
    fn heatmap_month_labels_never_collide_on_adjacent_weeks() {
        // 遍历一个完整月中的每一天作为 today，验证任意起止日期下相邻两列都不会同时出现月份标签
        for day in 1..=31 {
            let Some(today) = NaiveDate::from_ymd_opt(2026, 12, day) else {
                continue;
            };
            let overview = build_overview(&[], &HashMap::new(), &SessionSnapshot::default(), today);
            for pair in overview.heatmap.windows(2) {
                assert!(
                    !(pair[0].month_label.is_some() && pair[1].month_label.is_some()),
                    "adjacent month labels collided for today={today}: {:?} and {:?}",
                    pair[0].month_label,
                    pair[1].month_label
                );
            }
        }
    }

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
