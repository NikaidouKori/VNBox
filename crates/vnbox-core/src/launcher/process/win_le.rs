use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

use super::win_filter::{
    is_ignored_external_exe, is_in_watch_dirs, is_le_proc_exe, normalize_win_path,
};
use super::win_sys::{list_running_processes, query_process_image_path};
use super::win_tracker::WinSessionTracker;

/// `LEProc.exe` 注入后会迅速退出，此处轮询定位其拉起的真实游戏进程（或启动器进程）。
pub(super) fn discover_real_game_process(
    mut le_child: Child,
    exe_path: &Path,
    watch_dirs: Vec<String>,
    baseline_pids: HashSet<u32>,
) -> Result<WinSessionTracker, String> {
    let le_pid = le_child.id();
    let canonical_exe = std::fs::canonicalize(exe_path).unwrap_or_else(|_| exe_path.to_path_buf());
    let target_norm = normalize_win_path(&canonical_exe.to_string_lossy());
    let mut excluded_pids = HashSet::new();
    excluded_pids.insert(le_pid);

    let start = Instant::now();
    let max_total = Duration::from_secs(30);
    let post_exit_grace = Duration::from_millis(2500);
    let mut le_exit_at: Option<(Instant, Option<i32>)> = None;

    while start.elapsed() < max_total {
        let procs = list_running_processes();

        // 1. 优先匹配由 LEProc 直接拉起的非忽略子进程
        if let Some(found) = procs.iter().find(|p| {
            p.parent_pid == le_pid && p.pid != le_pid && !is_ignored_external_exe(&p.exe_name)
        }) {
            return Ok(WinSessionTracker::from_attached_pid(
                found.pid,
                watch_dirs,
                baseline_pids,
                excluded_pids,
                false,
            ));
        }

        // 单轮缓存进程映像路径，避免步骤 2 与步骤 3 对同一进程重复调用 OpenProcess
        let mut image_cache: HashMap<u32, Option<String>> = HashMap::new();

        // 2. 匹配新出现的同名可执行文件（兼容 RunAsAdmin 提权后父进程变为 svchost 的场景）
        for proc in &procs {
            if proc.pid == le_pid || baseline_pids.contains(&proc.pid) {
                continue;
            }
            let img = image_cache
                .entry(proc.pid)
                .or_insert_with(|| query_process_image_path(proc.pid));
            if let Some(img) = img.as_deref()
                && normalize_win_path(img) == target_norm
            {
                return Ok(WinSessionTracker::from_attached_pid(
                    proc.pid,
                    watch_dirs,
                    baseline_pids,
                    excluded_pids,
                    false,
                ));
            }
        }

        // 3. 检查 LEProc 是否已退出
        if le_exit_at.is_none()
            && let Ok(Some(status)) = le_child.try_wait()
        {
            le_exit_at = Some((Instant::now(), status.code()));
        }

        if let Some((exited_at, exit_code)) = le_exit_at {
            // LEProc 退出后即检查游戏目录内的新进程（适用于启动器立即拉起主程序并退出的场景）
            for proc in &procs {
                if proc.pid == le_pid
                    || baseline_pids.contains(&proc.pid)
                    || is_le_proc_exe(&proc.exe_name)
                {
                    continue;
                }
                let img = image_cache
                    .entry(proc.pid)
                    .or_insert_with(|| query_process_image_path(proc.pid));
                if let Some(img) = img.as_deref()
                    && is_in_watch_dirs(img, &watch_dirs)
                {
                    return Ok(WinSessionTracker::from_attached_pid(
                        proc.pid,
                        watch_dirs,
                        baseline_pids,
                        excluded_pids,
                        false,
                    ));
                }
            }

            // 若 LEProc 异常退出且短暂宽限后仍无目标进程，则返回错误提示
            if let Some(code) = exit_code
                && code != 0
                && exited_at.elapsed() >= Duration::from_millis(400)
            {
                return Err(format!(
                    "Locale Emulator 启动目标程序失败（LEProc 退出码：{code}）。"
                ));
            }

            if exited_at.elapsed() >= post_exit_grace {
                // 未发现仍在运行的子进程（可能游戏启动后瞬间退出），跳过重复宽限等待并正常结算会话
                return Ok(WinSessionTracker::from_attached_pid(
                    le_pid,
                    watch_dirs,
                    baseline_pids,
                    excluded_pids,
                    true,
                ));
            }
        }

        thread::sleep(Duration::from_millis(80));
    }

    // 若 LEProc 本身仍存活超过 30 秒，退回直接跟踪 LEProc
    Ok(WinSessionTracker::from_child(
        le_child,
        watch_dirs,
        baseline_pids,
    ))
}
