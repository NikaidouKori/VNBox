use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::TrackedProcess;
#[cfg(windows)]
use super::{win_filter, win_le, win_sys, win_tracker};

/// 解析启动参数字符串，支持双引号与单引号包裹含空格的参数（保留显式空引号参数如 `""`）。
pub fn parse_launch_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_quote: Option<char> = None;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        match in_quote {
            Some('"') if ch == '\\' && matches!(chars.peek(), Some('"' | '\\')) => {
                current.extend(chars.next());
            }
            Some(q) if ch == q => in_quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => {
                in_quote = Some(ch);
                in_token = true;
            }
            None if ch.is_whitespace() => {
                if in_token {
                    args.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            None => {
                current.push(ch);
                in_token = true;
            }
        }
    }

    if in_token {
        args.push(current);
    }
    args
}

/// 解析可执行文件完整路径（`override_exe` 优先于游戏配置的启动程序）。
pub fn resolve_executable(
    install_dir: &str,
    exe_rel_path: &str,
    override_exe: Option<&str>,
) -> Result<PathBuf, String> {
    let raw_exe = override_exe
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| exe_rel_path.trim());
    if raw_exe.is_empty() {
        return Err("尚未配置游戏启动程序路径，请在「设置」中选择可执行文件。".to_string());
    }

    let candidate = Path::new(raw_exe);
    let exe_path = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        let base = install_dir.trim();
        if base.is_empty() {
            return Err("尚未配置游戏安装目录，请在「设置」中补全路径。".to_string());
        }
        Path::new(base).join(candidate)
    };

    if !exe_path.exists() {
        return Err(format!(
            "找不到游戏启动程序：{}，请在「设置」中检查启动程序路径。",
            exe_path.display()
        ));
    }
    if !exe_path.is_file() {
        return Err(format!(
            "指定的启动路径不是可执行文件：{}",
            exe_path.display()
        ));
    }
    Ok(exe_path)
}

fn is_windows_script(exe_path: &Path) -> bool {
    exe_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
}

fn apply_common_env(
    cmd: &mut Command,
    exe_path: &Path,
    custom_env: Option<&HashMap<String, String>>,
) {
    if let Some(dir) = exe_path.parent() {
        cmd.current_dir(dir);
    }
    for (key, value) in custom_env.into_iter().flatten() {
        if !key.trim().is_empty() {
            cmd.env(key, value);
        }
    }
}

/// 以可执行文件所在目录为工作目录直接启动游戏进程（`.bat` / `.cmd` 通过 `cmd /C` 执行）。
pub fn spawn_game_process(
    install_dir: Option<&Path>,
    exe_path: &Path,
    args: &[String],
    custom_env: Option<&HashMap<String, String>>,
) -> Result<TrackedProcess, String> {
    #[cfg(windows)]
    let baseline_pids = win_sys::snapshot_running_pids();
    #[cfg(windows)]
    let watch_dirs = win_filter::collect_watch_dirs(install_dir, exe_path);
    #[cfg(not(windows))]
    let _ = install_dir;

    let mut cmd = if cfg!(windows) && is_windows_script(exe_path) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(exe_path);
        c
    } else {
        Command::new(exe_path)
    };
    cmd.args(args);
    apply_common_env(&mut cmd, exe_path, custom_env);

    let child = cmd.spawn().map_err(|err| {
        if cfg!(windows) && err.raw_os_error() == Some(740) {
            "启动该游戏需要管理员权限，请以管理员身份运行 VNBox 后重试。".to_string()
        } else {
            format!("启动游戏进程失败：{err}")
        }
    })?;

    #[cfg(windows)]
    {
        Ok(TrackedProcess::from_tracker(
            win_tracker::WinSessionTracker::from_child(child, watch_dirs, baseline_pids),
        ))
    }
    #[cfg(not(windows))]
    {
        Ok(TrackedProcess::from_child(child))
    }
}

/// 通过内置 Locale Emulator (`LEProc.exe -runas <guid>`) 启动游戏，并跟踪真实游戏进程。
#[cfg(windows)]
pub fn spawn_game_process_with_le(
    le_proc_path: &Path,
    profile_guid: &str,
    install_dir: Option<&Path>,
    exe_path: &Path,
    args: &[String],
    custom_env: Option<&HashMap<String, String>>,
) -> Result<TrackedProcess, String> {
    let baseline_pids = win_sys::snapshot_running_pids();
    let watch_dirs = win_filter::collect_watch_dirs(install_dir, exe_path);

    let mut cmd = Command::new(le_proc_path);
    cmd.arg("-runas").arg(profile_guid);
    if is_windows_script(exe_path) {
        cmd.arg("cmd.exe").arg("/C").arg(exe_path);
    } else {
        cmd.arg(exe_path);
    }
    cmd.args(args);
    apply_common_env(&mut cmd, exe_path, custom_env);

    let le_child = cmd.spawn().map_err(|err| {
        if err.raw_os_error() == Some(740) {
            "Locale Emulator 启动需要管理员权限，请以管理员身份运行 VNBox 或改用非管理员预设。"
                .to_string()
        } else {
            format!("启动 Locale Emulator 失败：{err}")
        }
    })?;

    let tracker =
        win_le::discover_real_game_process(le_child, exe_path, watch_dirs, baseline_pids)?;
    Ok(TrackedProcess::from_tracker(tracker))
}

#[cfg(not(windows))]
pub fn spawn_game_process_with_le(
    _le_proc_path: &Path,
    _profile_guid: &str,
    _install_dir: Option<&Path>,
    _exe_path: &Path,
    _args: &[String],
    _custom_env: Option<&HashMap<String, String>>,
) -> Result<TrackedProcess, String> {
    Err("Locale Emulator 转区仅支持 Windows 平台。".to_string())
}

/// 结束进程及其子进程树。
#[cfg(windows)]
pub(super) fn kill_process_tree(pid: u32) -> Result<(), String> {
    let output = crate::util::hidden_command("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .output()
        .map_err(|e| format!("结束游戏进程失败：{e}"))?;

    // Windows taskkill 在目标进程不存在时返回退出码 128；
    // 其 stderr 使用系统 OEM 代码页（非 UTF-8），不可依赖中文字符串匹配。
    if output.status.success() || output.status.code() == Some(128) {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.to_ascii_lowercase().contains("not found") {
        Ok(())
    } else {
        let detail = stderr.trim();
        if detail.is_empty() {
            Err(format!(
                "结束游戏进程失败（退出码：{:?}）",
                output.status.code()
            ))
        } else {
            Err(format!("结束游戏进程失败：{detail}"))
        }
    }
}

#[cfg(not(windows))]
pub(super) fn kill_process_tree(pid: u32) -> Result<(), String> {
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();
    Ok(())
}

/// 批量结束一组进程及其子进程树（用于启动器交接后终止全部仍在运行的游戏进程）。
pub fn kill_process_trees(pids: &[u32]) -> Result<(), String> {
    let mut seen = HashSet::new();
    let mut last_err: Option<String> = None;
    for &pid in pids {
        if pid == 0 || !seen.insert(pid) {
            continue;
        }
        if let Err(err) = kill_process_tree(pid) {
            last_err = Some(err);
        }
    }
    if let Some(err) = last_err {
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_and_plain_launch_args() {
        let args = parse_launch_args(r#"-windowed --config "C:\My Games\cfg.ini" 'arg two'"#);
        assert_eq!(
            args,
            vec!["-windowed", "--config", r"C:\My Games\cfg.ini", "arg two"]
        );
    }

    #[test]
    fn parses_escaped_quotes_inside_double_quotes() {
        let args = parse_launch_args(r#""say \"hi\"" 'keep \" raw'"#);
        assert_eq!(args, vec![r#"say "hi""#, r#"keep \" raw"#]);
    }

    #[test]
    fn preserves_explicit_empty_quoted_args() {
        let args = parse_launch_args(r#"--title "" --empty ''"#);
        assert_eq!(args, vec!["--title", "", "--empty", ""]);
    }
}
