use std::collections::{HashMap, HashSet};
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

use super::WaitResult;
use super::launch::kill_process_tree;
use super::win_filter::{is_ignored_external_exe, is_in_watch_dirs, is_le_proc_exe};
use super::win_sys::{
    ProcessHandle, list_running_processes, query_process_image_path, wait_any_handle,
};
use crate::launcher::state::SessionControl;

/// 启动初期快速轮询窗口，用于尽早捕获启动器 -> 游戏主程序的进程交接。
const FAST_POLL_WINDOW: Duration = Duration::from_secs(15);
const FAST_POLL_INTERVAL: Duration = Duration::from_millis(150);
const STEADY_POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// 进程退出后保留其 PID 的时间，用于识别“父进程先退出、子进程随后出现”的交接关系。
const RECENT_EXIT_RETENTION: Duration = Duration::from_secs(6);
/// 启动初期所有进程退出后的宽限等待时长（兼容启动器/解压器/补丁加载器交接延迟）。
const EARLY_EXIT_GRACE: Duration = Duration::from_millis(3500);
/// 稳定运行阶段所有进程退出后的宽限等待时长（兼容游戏重启或次级启动器交接）。
const STEADY_EXIT_GRACE: Duration = Duration::from_millis(2000);
const EARLY_SESSION_THRESHOLD: Duration = Duration::from_secs(30);
const GRACE_POLL_INTERVAL: Duration = Duration::from_millis(120);

pub(super) struct WinSessionTracker {
    initial_child: Option<Child>,
    initial_pid: u32,
    watch_dirs: Vec<String>,
    baseline_pids: HashSet<u32>,
    excluded_pids: HashSet<u32>,
    skip_initial_grace: bool,
}

impl WinSessionTracker {
    pub(super) fn from_child(
        child: Child,
        watch_dirs: Vec<String>,
        baseline_pids: HashSet<u32>,
    ) -> Self {
        let initial_pid = child.id();
        Self {
            initial_child: Some(child),
            initial_pid,
            watch_dirs,
            baseline_pids,
            excluded_pids: HashSet::new(),
            skip_initial_grace: false,
        }
    }

    pub(super) fn from_attached_pid(
        pid: u32,
        watch_dirs: Vec<String>,
        baseline_pids: HashSet<u32>,
        excluded_pids: HashSet<u32>,
        skip_initial_grace: bool,
    ) -> Self {
        Self {
            initial_child: None,
            initial_pid: pid,
            watch_dirs,
            baseline_pids,
            excluded_pids,
            skip_initial_grace,
        }
    }

    pub(super) fn initial_pid(&self) -> u32 {
        self.initial_pid
    }

    pub(super) fn kill(&mut self) {
        if let Some(child) = self.initial_child.as_mut() {
            let _ = child.kill();
        }
        if self.initial_pid != 0 {
            let _ = kill_process_tree(self.initial_pid);
        }
    }

    pub(super) fn wait(mut self, control: &SessionControl) -> WaitResult {
        let current_pid = std::process::id();
        let session_start = Instant::now();
        let mut last_active_at = session_start;
        let mut last_exit_code: Option<i32> = None;

        let mut active_pids: HashSet<u32> = HashSet::new();
        let mut handles: HashMap<u32, ProcessHandle> = HashMap::new();
        let mut recently_exited: HashMap<u32, Instant> = HashMap::new();
        let mut ignored_pids: HashSet<u32> = HashSet::new();

        if self.initial_pid != 0 && !self.skip_initial_grace {
            active_pids.insert(self.initial_pid);
            if let Some(h) = ProcessHandle::open_for_wait(self.initial_pid) {
                handles.insert(self.initial_pid, h);
            }
        }

        let mut last_synced_pids: Vec<u32> = Vec::new();
        let mut empty_since: Option<Instant> = if active_pids.is_empty() {
            Some(session_start)
        } else {
            None
        };

        loop {
            let now = Instant::now();
            let procs = list_running_processes();
            let live_pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();

            // 清理已退出的基线、忽略与排除 PID，避免长时间运行后受 Windows PID 复用影响
            self.baseline_pids.retain(|pid| live_pids.contains(pid));
            self.excluded_pids.retain(|pid| live_pids.contains(pid));
            ignored_pids.retain(|pid| live_pids.contains(pid));
            recently_exited
                .retain(|_, exited_at| now.duration_since(*exited_at) < RECENT_EXIT_RETENTION);

            // 回收直接启动的 Child 句柄并记录其退出码
            if let Some(child) = self.initial_child.as_mut()
                && let Ok(Some(status)) = child.try_wait()
            {
                if let Some(code) = status.code() {
                    last_exit_code = Some(code);
                }
                self.initial_child = None;
            }

            // 1. 检出已退出的跟踪进程
            let exited_now: Vec<u32> = active_pids
                .iter()
                .copied()
                .filter(|pid| {
                    handles.get(pid).is_some_and(ProcessHandle::is_signaled)
                        || !live_pids.contains(pid)
                })
                .collect();

            if !exited_now.is_empty() {
                last_active_at = now;
            }
            for pid in exited_now {
                if let Some(h) = handles.remove(&pid)
                    && let Some(code) = h.exit_code()
                {
                    last_exit_code = Some(code);
                }
                active_pids.remove(&pid);
                recently_exited.insert(pid, now);
            }

            // 2. 发现并纳管新启动的子进程或游戏目录内的新进程（固定点迭代，单轮支持多级派生）
            if !control.is_stop_requested() {
                let mut image_cache: HashMap<u32, Option<String>> = HashMap::new();
                let mut inspected_unmatched: Vec<u32> = Vec::new();

                loop {
                    let mut adopted_any = false;
                    for proc in &procs {
                        if proc.pid == 0
                            || proc.pid == current_pid
                            || active_pids.contains(&proc.pid)
                            || self.baseline_pids.contains(&proc.pid)
                            || ignored_pids.contains(&proc.pid)
                            || self.excluded_pids.contains(&proc.pid)
                        {
                            continue;
                        }

                        let is_descendant = active_pids.contains(&proc.parent_pid)
                            || recently_exited.contains_key(&proc.parent_pid);

                        let img = image_cache
                            .entry(proc.pid)
                            .or_insert_with(|| query_process_image_path(proc.pid));

                        let in_game_dir = img
                            .as_deref()
                            .is_some_and(|p| is_in_watch_dirs(p, &self.watch_dirs))
                            && !is_le_proc_exe(&proc.exe_name);

                        let should_adopt = if in_game_dir {
                            true
                        } else if is_descendant {
                            !is_ignored_external_exe(&proc.exe_name)
                        } else {
                            false
                        };

                        if should_adopt {
                            active_pids.insert(proc.pid);
                            if let Some(h) = ProcessHandle::open_for_wait(proc.pid) {
                                handles.insert(proc.pid, h);
                            }
                            adopted_any = true;
                        } else {
                            inspected_unmatched.push(proc.pid);
                        }
                    }

                    if !adopted_any {
                        break;
                    }
                }

                // 仅在固定点收敛后将确认无关的新进程加入忽略集，避免下次轮询重复 OpenProcess
                for pid in inspected_unmatched {
                    if !active_pids.contains(&pid) {
                        ignored_pids.insert(pid);
                    }
                }
            }

            // 3. 同步当前活跃 PID 列表到 RunningGamesState（供 stop_game 与 UI 状态查询使用）
            let mut current_sorted: Vec<u32> = active_pids.iter().copied().collect();
            current_sorted.sort_unstable();
            if current_sorted != last_synced_pids && !current_sorted.is_empty() {
                control.set_active_pids(current_sorted.clone());
                last_synced_pids = current_sorted;
            }

            // 4. 根据当前活跃状态决定继续等待或结束会话
            if !active_pids.is_empty() {
                last_active_at = Instant::now();
                empty_since = None;

                let timeout = if control.is_stop_requested() {
                    Duration::from_millis(80)
                } else if session_start.elapsed() < FAST_POLL_WINDOW {
                    FAST_POLL_INTERVAL
                } else {
                    STEADY_POLL_INTERVAL
                };
                wait_any_handle(&handles, timeout);
            } else {
                if control.is_stop_requested() || self.skip_initial_grace {
                    break;
                }
                let since = *empty_since.get_or_insert(now);
                let grace = if session_start.elapsed() < EARLY_SESSION_THRESHOLD {
                    EARLY_EXIT_GRACE
                } else {
                    STEADY_EXIT_GRACE
                };
                if since.elapsed() >= grace {
                    break;
                }
                thread::sleep(GRACE_POLL_INTERVAL);
            }
        }

        if let Some(child) = self.initial_child.as_mut()
            && let Ok(Some(status)) = child.try_wait()
            && let Some(code) = status.code()
        {
            last_exit_code = Some(code);
        }

        WaitResult {
            exit_code: last_exit_code,
            ended_instant: last_active_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::super::launch::spawn_game_process;
    use crate::launcher::state::SessionControl;

    #[test]
    fn tracks_child_process_after_launcher_exits_and_excludes_grace_from_duration() {
        let temp =
            std::env::temp_dir().join(format!("vnbox_launcher_handoff_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp);
        let bat_path = temp.join("launcher.bat");
        // 启动器脚本立刻后台拉起一个持续约 2 秒的子进程（ping），然后启动器自身马上退出
        std::fs::write(
            &bat_path,
            "@echo off\r\nstart \"\" /B ping -n 3 127.0.0.1 >nul\r\nexit /b 0\r\n",
        )
        .unwrap();

        let started = Instant::now();
        let tracked = spawn_game_process(Some(&temp), &bat_path, &[], None).unwrap();
        let control = SessionControl::new(tracked.pid());
        let result = tracked.wait(&control);

        let tracked_duration = result.ended_instant.saturating_duration_since(started);
        assert!(
            tracked_duration >= Duration::from_millis(1200),
            "expected tracker to follow child after launcher exit, got {tracked_duration:?}"
        );
        assert!(
            tracked_duration < Duration::from_secs(6),
            "tracked duration should exclude grace wait, got {tracked_duration:?}"
        );

        let _ = std::fs::remove_dir_all(&temp);
    }
}
