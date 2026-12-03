mod locale_emulator;
mod process;
mod state;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;

use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::models::PlaySession;
use crate::repo::{GameRepo, PlaySessionRepo};
use crate::util::{clean_text, generate_id, unix_now};
use locale_emulator::{resolve_le_proc, resolve_profile_guid};
use process::{
    kill_process_trees, parse_launch_args, resolve_executable, spawn_game_process,
    spawn_game_process_with_le,
};
use state::SessionControl;
pub use state::{RunningGameInfo, RunningGamesState};

const RECENT_SESSION_LIMIT: i64 = 20;

/// 启动游戏的可选覆写参数。
#[derive(Debug, Clone, Default)]
pub struct LaunchGameInput {
    pub game_id: String,
    pub executable_path: Option<String>,
    pub launch_args: Option<String>,
    pub locale_emulator: Option<bool>,
    pub le_profile: Option<String>,
    pub ai_overlay: Option<bool>,
}

/// 启动器生命周期事件（由调用方桥接到 UI 层状态）。
#[derive(Debug, Clone)]
pub enum LauncherEvent {
    Started(RunningGameInfo),
    Ended(GameSessionEndedPayload),
}

/// 游戏退出后的统计事件负载。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSessionEndedPayload {
    pub game_id: String,
    pub session_id: String,
    pub started_at: i64,
    pub ended_at: i64,
    pub duration_seconds: i64,
    pub total_play_seconds: i64,
    pub exit_code: Option<i32>,
}

/// 游戏运行时间统计摘要。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePlayStats {
    pub game_id: String,
    pub total_play_seconds: i64,
    pub session_count: i64,
    pub average_session_seconds: i64,
    pub longest_session_seconds: i64,
    pub last_played_at: Option<i64>,
    pub recent_sessions: Vec<PlaySession>,
    pub running_session: Option<RunningGameInfo>,
}

pub async fn launch_game<F>(
    store: Store,
    running: RunningGamesState,
    resource_dir: Option<PathBuf>,
    input: LaunchGameInput,
    on_event: F,
) -> CoreResult<RunningGameInfo>
where
    F: Fn(LauncherEvent) + Send + Sync + 'static,
{
    let game_id = input.game_id;
    let reservation = match running.try_begin_launch(&game_id) {
        Ok(res) => res,
        Err(Some(existing)) => {
            return Err(format!("该游戏已在运行中（PID: {}）。", existing.pid).into());
        }
        Err(None) => {
            return Err("该游戏正在启动中，请稍候。".into());
        }
    };

    let game =
        GameRepo::find_by_id(&store, &game_id)?.ok_or_else(|| format!("未找到游戏：{game_id}"))?;
    let exe_path = resolve_executable(
        &game.install_dir,
        &game.exe_rel_path,
        input.executable_path.as_deref(),
    )?;
    let raw_args = clean_text(input.launch_args)
        .or_else(|| clean_text(game.launch_args.clone()))
        .unwrap_or_default();
    let parsed_args = parse_launch_args(&raw_args);
    let saved_cfg = game.launch_config_json.as_ref();
    let custom_env = saved_cfg.map(|cfg| cfg.custom_env.clone());
    let use_le = input
        .locale_emulator
        .unwrap_or_else(|| saved_cfg.map(|cfg| cfg.locale_emulator).unwrap_or(false));
    let requested_le_profile = clean_text(input.le_profile)
        .or_else(|| saved_cfg.and_then(|cfg| clean_text(cfg.le_profile.clone())));

    let install_dir =
        (!game.install_dir.trim().is_empty()).then(|| PathBuf::from(&game.install_dir));

    let mut tracked = if use_le {
        let le_resource_dir = resource_dir.clone();
        let exe_for_le = exe_path.clone();
        let install_dir_for_le = install_dir.clone();
        let profile_guid = resolve_profile_guid(requested_le_profile.as_deref());
        run_blocking(move || {
            let le_proc_path = resolve_le_proc(le_resource_dir.as_deref())?;
            spawn_game_process_with_le(
                &le_proc_path,
                profile_guid,
                install_dir_for_le.as_deref(),
                &exe_for_le,
                &parsed_args,
                custom_env.as_ref(),
            )
        })
        .await??
    } else {
        spawn_game_process(
            install_dir.as_deref(),
            &exe_path,
            &parsed_args,
            custom_env.as_ref(),
        )?
    };

    let started_at = unix_now();
    let start_instant = Instant::now();
    let session_id = generate_id("session");
    let initial_pid = tracked.pid();

    let session = PlaySession {
        id: session_id.clone(),
        game_id: game_id.clone(),
        started_at,
        ended_at: None,
        duration_seconds: 0,
    };
    if let Err(err) = PlaySessionRepo::create(&store, &session) {
        tracked.kill();
        return Err(format!("记录游玩会话失败：{}", err.as_str()).into());
    }
    let _ = GameRepo::mark_launched(&store, &game_id, started_at);

    let control = SessionControl::new(initial_pid);

    let info = RunningGameInfo {
        game_id: game_id.clone(),
        session_id: session_id.clone(),
        pid: initial_pid,
        started_at,
        executable_path: exe_path.to_string_lossy().into_owned(),
    };
    reservation.commit(info.clone(), control.clone());

    let on_event = Arc::new(on_event);
    on_event(LauncherEvent::Started(info.clone()));

    tokio::spawn(async move {
        let wait_result = run_blocking(move || tracked.wait(&control)).await.ok();
        let (exit_code, duration_seconds, ended_at) = match wait_result {
            Some(res) => {
                let dur = res
                    .ended_instant
                    .saturating_duration_since(start_instant)
                    .as_secs() as i64;
                let grace_secs = Instant::now()
                    .saturating_duration_since(res.ended_instant)
                    .as_secs() as i64;
                let ended = (unix_now() - grace_secs).max(started_at);
                (res.exit_code, dur, ended)
            }
            None => (None, start_instant.elapsed().as_secs() as i64, unix_now()),
        };

        running.remove_session(&game_id, &session_id);
        let _ = PlaySessionRepo::finish(&store, &session_id, ended_at, duration_seconds);
        let total_play_seconds =
            GameRepo::add_play_time(&store, &game_id, duration_seconds, ended_at)
                .ok()
                .flatten()
                .unwrap_or(duration_seconds);

        let payload = GameSessionEndedPayload {
            game_id,
            session_id,
            started_at,
            ended_at,
            duration_seconds,
            total_play_seconds,
            exit_code,
        };
        on_event(LauncherEvent::Ended(payload));
    });

    Ok(info)
}

pub async fn stop_game(running: &RunningGamesState, game_id: &str) -> CoreResult<bool> {
    let Some(control) = running.get_control(game_id) else {
        return Ok(false);
    };
    control.request_stop();
    let pids = control.active_pids();
    run_blocking(move || kill_process_trees(&pids)).await??;
    Ok(true)
}

pub fn list_running_games(running: &RunningGamesState) -> Vec<RunningGameInfo> {
    running.list()
}

pub async fn get_game_play_stats(
    store: &Store,
    running: &RunningGamesState,
    game_id: String,
) -> CoreResult<GamePlayStats> {
    let game =
        GameRepo::find_by_id(store, &game_id)?.ok_or_else(|| format!("未找到游戏：{game_id}"))?;
    let summary = PlaySessionRepo::summary_by_game(store, &game_id)?;
    let recent_sessions =
        PlaySessionRepo::list_recent_by_game(store, &game_id, RECENT_SESSION_LIMIT)?;

    Ok(GamePlayStats {
        total_play_seconds: game.total_play_seconds,
        session_count: summary.session_count,
        average_session_seconds: summary
            .total_seconds
            .checked_div(summary.session_count)
            .unwrap_or(0),
        longest_session_seconds: summary.longest_seconds,
        last_played_at: game.last_played_at,
        recent_sessions,
        running_session: running.get(&game_id),
        game_id,
    })
}
