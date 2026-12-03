use crate::db::Store;
use crate::error::CoreResult;
use crate::models::PlaySession;

/// 已结束会话的聚合统计。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlayStatsSummary {
    pub session_count: i64,
    pub total_seconds: i64,
    pub longest_seconds: i64,
}

fn summarize<'a>(sessions: impl Iterator<Item = &'a PlaySession>) -> PlayStatsSummary {
    let mut summary = PlayStatsSummary::default();
    for session in sessions {
        summary.session_count += 1;
        summary.total_seconds += session.duration_seconds;
        if session.duration_seconds > summary.longest_seconds {
            summary.longest_seconds = session.duration_seconds;
        }
    }
    summary
}

/// 游玩记录 (`play_sessions`) 仓储。
pub struct PlaySessionRepo;

impl PlaySessionRepo {
    pub fn create(store: &Store, session: &PlaySession) -> CoreResult<()> {
        store.mutate_library(|lib| {
            if !lib.games.iter().any(|g| g.id == session.game_id) {
                return Err(format!("未找到游戏：{}", session.game_id).into());
            }
            lib.play_sessions.push(session.clone());
            Ok(((), true))
        })
    }

    pub fn finish(
        store: &Store,
        id: &str,
        ended_at: i64,
        duration_seconds: i64,
    ) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(session) = lib.play_sessions.iter_mut().find(|s| s.id == id) else {
                return Ok((false, false));
            };
            session.ended_at = Some(ended_at);
            session.duration_seconds = duration_seconds;
            Ok((true, true))
        })
    }

    pub fn list_recent_by_game(
        store: &Store,
        game_id: &str,
        limit: i64,
    ) -> CoreResult<Vec<PlaySession>> {
        let cap = usize::try_from(limit).unwrap_or(0);
        Ok(store.read_library(|lib| {
            let mut sessions: Vec<PlaySession> = lib
                .play_sessions
                .iter()
                .filter(|s| s.game_id == game_id)
                .cloned()
                .collect();
            sessions.sort_by(|a, b| {
                b.started_at
                    .cmp(&a.started_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            sessions.truncate(cap);
            sessions
        }))
    }

    pub fn summary_by_game(store: &Store, game_id: &str) -> CoreResult<PlayStatsSummary> {
        Ok(store.read_library(|lib| {
            summarize(
                lib.play_sessions
                    .iter()
                    .filter(|s| s.game_id == game_id && s.ended_at.is_some()),
            )
        }))
    }

    /// 全库已结束会话的聚合统计。
    pub fn summary_all(store: &Store) -> CoreResult<PlayStatsSummary> {
        Ok(store.read_library(|lib| {
            summarize(lib.play_sessions.iter().filter(|s| s.ended_at.is_some()))
        }))
    }

    /// 查询自 `since_unix`（含）以来所有已结束的游玩会话，按开始时间升序返回。
    pub fn list_finished_since(store: &Store, since_unix: i64) -> CoreResult<Vec<PlaySession>> {
        Ok(store.read_library(|lib| {
            let mut sessions: Vec<PlaySession> = lib
                .play_sessions
                .iter()
                .filter(|s| s.ended_at.is_some() && s.started_at >= since_unix)
                .cloned()
                .collect();
            sessions.sort_by(|a, b| {
                a.started_at
                    .cmp(&b.started_at)
                    .then_with(|| a.id.cmp(&b.id))
            });
            sessions
        }))
    }

    /// 查询全库最近 `limit` 条已结束的游玩会话，按开始时间降序返回。
    pub fn list_recent_all(store: &Store, limit: i64) -> CoreResult<Vec<PlaySession>> {
        let cap = usize::try_from(limit).unwrap_or(0);
        Ok(store.read_library(|lib| {
            let mut sessions: Vec<PlaySession> = lib
                .play_sessions
                .iter()
                .filter(|s| s.ended_at.is_some())
                .cloned()
                .collect();
            sessions.sort_by(|a, b| {
                b.started_at
                    .cmp(&a.started_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            sessions.truncate(cap);
            sessions
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory_store;
    use crate::repo::{GameRepo, sample_game};

    fn session(id: &str, game_id: &str, started_at: i64) -> PlaySession {
        PlaySession {
            id: id.into(),
            game_id: game_id.into(),
            started_at,
            ended_at: None,
            duration_seconds: 0,
        }
    }

    #[test]
    fn sessions_finish_list_and_summary() {
        let store = memory_store();
        GameRepo::create(&store, &sample_game("g1", "Game 1")).unwrap();

        PlaySessionRepo::create(&store, &session("s1", "g1", 1000)).unwrap();
        PlaySessionRepo::create(&store, &session("s2", "g1", 5000)).unwrap();
        PlaySessionRepo::create(&store, &session("s3", "g1", 9000)).unwrap();
        assert!(PlaySessionRepo::finish(&store, "s1", 2800, 1800).unwrap());
        assert!(PlaySessionRepo::finish(&store, "s2", 5600, 600).unwrap());

        let summary = PlaySessionRepo::summary_by_game(&store, "g1").unwrap();
        assert_eq!(
            summary,
            PlayStatsSummary {
                session_count: 2,
                total_seconds: 2400,
                longest_seconds: 1800,
            }
        );

        let recent = PlaySessionRepo::list_recent_by_game(&store, "g1", 2).unwrap();
        assert_eq!(
            recent.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["s3", "s2"]
        );
    }

    #[test]
    fn sessions_global_summary_since_and_recent() {
        let store = memory_store();
        GameRepo::create(&store, &sample_game("g1", "Game 1")).unwrap();
        GameRepo::create(&store, &sample_game("g2", "Game 2")).unwrap();

        PlaySessionRepo::create(&store, &session("s1", "g1", 1000)).unwrap();
        PlaySessionRepo::create(&store, &session("s2", "g2", 4000)).unwrap();
        PlaySessionRepo::create(&store, &session("s3", "g1", 8000)).unwrap();
        PlaySessionRepo::create(&store, &session("s4", "g2", 10000)).unwrap();

        PlaySessionRepo::finish(&store, "s1", 2200, 1200).unwrap();
        PlaySessionRepo::finish(&store, "s2", 7600, 3600).unwrap();
        PlaySessionRepo::finish(&store, "s3", 8900, 900).unwrap();
        // s4 未结束，不计入全局聚合与已结束列表

        let summary = PlaySessionRepo::summary_all(&store).unwrap();
        assert_eq!(
            summary,
            PlayStatsSummary {
                session_count: 3,
                total_seconds: 5700,
                longest_seconds: 3600,
            }
        );

        let since = PlaySessionRepo::list_finished_since(&store, 4000).unwrap();
        assert_eq!(
            since.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["s2", "s3"]
        );

        let recent = PlaySessionRepo::list_recent_all(&store, 2).unwrap();
        assert_eq!(
            recent.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["s3", "s2"]
        );
    }
}
