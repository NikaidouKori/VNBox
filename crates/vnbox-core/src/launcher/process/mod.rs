mod launch;
#[cfg(windows)]
mod win_filter;
#[cfg(windows)]
mod win_le;
#[cfg(windows)]
mod win_sys;
#[cfg(windows)]
mod win_tracker;

#[cfg(not(windows))]
use std::process::Child;
use std::time::Instant;

use super::state::SessionControl;

pub use launch::{
    kill_process_trees, parse_launch_args, resolve_executable, spawn_game_process,
    spawn_game_process_with_le,
};

/// 游戏会话等待结束后的结果。
#[derive(Debug, Clone, Copy)]
pub struct WaitResult {
    pub exit_code: Option<i32>,
    /// 最后一个被跟踪进程实际退出的时刻（不含退出后的启动器交接宽限等待）。
    pub ended_instant: Instant,
}

/// 正在被跟踪的游戏进程会话：在 Windows 上持续监控子进程树与游戏目录内的新进程，
/// 以兼容启动器/引导程序退出后由主程序接管运行的场景。
pub struct TrackedProcess {
    #[cfg(windows)]
    inner: win_tracker::WinSessionTracker,
    #[cfg(not(windows))]
    child: Child,
}

impl TrackedProcess {
    #[cfg(windows)]
    fn from_tracker(inner: win_tracker::WinSessionTracker) -> Self {
        Self { inner }
    }

    #[cfg(not(windows))]
    fn from_child(child: Child) -> Self {
        Self { child }
    }

    pub fn pid(&self) -> u32 {
        #[cfg(windows)]
        {
            self.inner.initial_pid()
        }
        #[cfg(not(windows))]
        {
            self.child.id()
        }
    }

    pub fn kill(&mut self) {
        #[cfg(windows)]
        {
            self.inner.kill();
        }
        #[cfg(not(windows))]
        {
            let _ = self.child.kill();
        }
    }

    pub fn wait(self, control: &SessionControl) -> WaitResult {
        #[cfg(windows)]
        {
            self.inner.wait(control)
        }
        #[cfg(not(windows))]
        {
            let _ = control;
            let mut child = self.child;
            let exit_code = child.wait().ok().and_then(|status| status.code());
            WaitResult {
                exit_code,
                ended_instant: Instant::now(),
            }
        }
    }
}
