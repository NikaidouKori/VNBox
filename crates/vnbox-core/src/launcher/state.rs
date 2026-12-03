use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;

/// 正在运行的游戏会话信息（前后端通信及事件负载）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningGameInfo {
    pub game_id: String,
    pub session_id: String,
    pub pid: u32,
    pub started_at: i64,
    pub executable_path: String,
}

/// 单个运行中游戏会话的实时进程控制句柄（支持启动器交接后动态更新 PID 与强制停止）。
#[derive(Clone)]
pub struct SessionControl {
    active_pids: Arc<Mutex<Vec<u32>>>,
    stop_requested: Arc<AtomicBool>,
}

impl SessionControl {
    pub fn new(initial_pid: u32) -> Self {
        Self {
            active_pids: Arc::new(Mutex::new(vec![initial_pid])),
            stop_requested: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_active_pids(&self, pids: Vec<u32>) {
        let mut guard = self
            .active_pids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = pids;
    }

    pub fn active_pids(&self) -> Vec<u32> {
        self.active_pids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn primary_pid(&self) -> Option<u32> {
        self.active_pids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .first()
            .copied()
    }

    pub fn request_stop(&self) {
        self.stop_requested.store(true, Ordering::Release);
    }

    pub fn is_stop_requested(&self) -> bool {
        self.stop_requested.load(Ordering::Acquire)
    }
}

struct RunningGameEntry {
    info: RunningGameInfo,
    control: SessionControl,
}

impl RunningGameEntry {
    fn snapshot_info(&self) -> RunningGameInfo {
        let mut info = self.info.clone();
        if let Some(pid) = self.control.primary_pid() {
            info.pid = pid;
        }
        info
    }
}

enum RunningGameSlot {
    Launching,
    Running(RunningGameEntry),
}

/// 正在启动游戏的独占占位守卫；若未调用 [`LaunchReservation::commit`] 即被丢弃，将自动清理占位。
pub(super) struct LaunchReservation {
    state: RunningGamesState,
    game_id: String,
    committed: bool,
}

impl LaunchReservation {
    pub(super) fn commit(mut self, info: RunningGameInfo, control: SessionControl) {
        self.state.sessions().insert(
            self.game_id.clone(),
            RunningGameSlot::Running(RunningGameEntry { info, control }),
        );
        self.committed = true;
    }
}

impl Drop for LaunchReservation {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut sessions = self.state.sessions();
        if matches!(
            sessions.get(&self.game_id),
            Some(RunningGameSlot::Launching)
        ) {
            sessions.remove(&self.game_id);
        }
    }
}

/// 正在运行的游戏会话状态表（key 为 game_id，线程安全且可廉价克隆）。
#[derive(Clone, Default)]
pub struct RunningGamesState(Arc<Mutex<HashMap<String, RunningGameSlot>>>);

impl RunningGamesState {
    fn sessions(&self) -> MutexGuard<'_, HashMap<String, RunningGameSlot>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 原子占位启动状态；若该游戏已在运行返回 `Err(Some(info))`，若正在启动中返回 `Err(None)`。
    pub(super) fn try_begin_launch(
        &self,
        game_id: &str,
    ) -> Result<LaunchReservation, Option<RunningGameInfo>> {
        let mut sessions = self.sessions();
        match sessions.get(game_id) {
            Some(RunningGameSlot::Running(entry)) => return Err(Some(entry.snapshot_info())),
            Some(RunningGameSlot::Launching) => return Err(None),
            None => {}
        }
        sessions.insert(game_id.to_string(), RunningGameSlot::Launching);
        drop(sessions);
        Ok(LaunchReservation {
            state: self.clone(),
            game_id: game_id.to_string(),
            committed: false,
        })
    }

    pub fn get(&self, game_id: &str) -> Option<RunningGameInfo> {
        match self.sessions().get(game_id) {
            Some(RunningGameSlot::Running(entry)) => Some(entry.snapshot_info()),
            _ => None,
        }
    }

    pub fn get_control(&self, game_id: &str) -> Option<SessionControl> {
        match self.sessions().get(game_id) {
            Some(RunningGameSlot::Running(entry)) => Some(entry.control.clone()),
            _ => None,
        }
    }

    pub fn list(&self) -> Vec<RunningGameInfo> {
        self.sessions()
            .values()
            .filter_map(|slot| match slot {
                RunningGameSlot::Running(entry) => Some(entry.snapshot_info()),
                RunningGameSlot::Launching => None,
            })
            .collect()
    }

    pub fn insert(&self, info: RunningGameInfo, control: SessionControl) {
        self.sessions().insert(
            info.game_id.clone(),
            RunningGameSlot::Running(RunningGameEntry { info, control }),
        );
    }

    pub fn remove(&self, game_id: &str) {
        self.sessions().remove(game_id);
    }

    /// 仅当当前运行会话的 `session_id` 匹配时才移除，防止旧会话退出误删新会话状态。
    pub(super) fn remove_session(&self, game_id: &str, session_id: &str) {
        let mut sessions = self.sessions();
        if matches!(
            sessions.get(game_id),
            Some(RunningGameSlot::Running(entry)) if entry.info.session_id == session_id
        ) {
            sessions.remove(game_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_info(game_id: &str, session_id: &str, pid: u32) -> RunningGameInfo {
        RunningGameInfo {
            game_id: game_id.to_string(),
            session_id: session_id.to_string(),
            pid,
            started_at: 1,
            executable_path: "Game.exe".to_string(),
        }
    }

    #[test]
    fn launch_reservation_blocks_concurrent_launch_and_cleans_up_on_drop() {
        let state = RunningGamesState::default();
        {
            let _res = state.try_begin_launch("g1").expect("first launch succeeds");
            assert!(matches!(state.try_begin_launch("g1"), Err(None)));
            assert!(state.get("g1").is_none());
        }
        // 未 commit 丢弃后应自动释放占位
        let res = state
            .try_begin_launch("g1")
            .expect("launch after drop succeeds");
        res.commit(sample_info("g1", "s1", 100), SessionControl::new(100));
        assert!(matches!(
            state.try_begin_launch("g1"),
            Err(Some(info)) if info.pid == 100
        ));

        // 不匹配的 session_id 不会误删当前会话
        state.remove_session("g1", "other");
        assert!(state.get("g1").is_some());
        state.remove_session("g1", "s1");
        assert!(state.get("g1").is_none());
    }
}
