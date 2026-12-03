mod parse;

use std::collections::VecDeque;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use super::ExtractError;
use crate::util::{hidden_command, resource_dir_candidates};
pub use parse::ArchiveListing;
use parse::{
    classify_seven_zip_error, is_error_line, is_safe_7z_filter_arg, parse_extracted_file_line,
    parse_progress_line, parse_slt_output,
};

const SEVEN_ZIP_EXE: &str = "7z.exe";
const MAX_CAPTURED_ERROR_LINES: usize = 16;
const MAX_CAPTURED_TAIL_LINES: usize = 24;
const MAX_CAPTURED_LINE_BYTES: usize = 512;

/// 查找内置的 `7z.exe` 路径（兼容开发环境、测试环境与 Tauri 打包后资源目录）。
fn resolve_seven_zip_path(resource_dir: Option<&Path>) -> Result<PathBuf, ExtractError> {
    let candidates: Vec<PathBuf> = resource_dir_candidates(resource_dir, &["7z"])
        .into_iter()
        .map(|dir| dir.join(SEVEN_ZIP_EXE))
        .collect();

    if let Some(found) = candidates.iter().find(|c| c.is_file()) {
        return Ok(found.clone());
    }

    let tried: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
    Err(ExtractError::SevenZipNotFound(format!(
        "未找到内置 7z.exe，已尝试路径: {}",
        tried.join("; ")
    )))
}

fn password_arg(password: Option<&str>) -> String {
    format!("-p{}", password.unwrap_or_default())
}

fn combined_output(stdout: &[u8], stderr: &[u8]) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    )
}

/// 对 `src-tauri/resources/7z/7z.exe` 的封装。
#[derive(Debug, Clone)]
pub struct SevenZipClient {
    exe_path: PathBuf,
}

impl SevenZipClient {
    pub fn from_resource_dir(resource_dir: Option<&Path>) -> Result<Self, ExtractError> {
        Ok(Self {
            exe_path: resolve_seven_zip_path(resource_dir)?,
        })
    }

    pub fn exe_path(&self) -> &Path {
        &self.exe_path
    }

    /// 构造通用参数：`<op> -sccUTF-8 -y -p<pwd> [-t<type>]`（归档路径由调用方追加）。
    fn command(&self, op: &str, password: Option<&str>, format_hint: Option<&str>) -> Command {
        let mut cmd = hidden_command(&self.exe_path);
        cmd.stdin(Stdio::null())
            .arg(op)
            .args(["-sccUTF-8", "-y"])
            .arg(password_arg(password));
        if let Some(t) = format_hint {
            cmd.arg(format!("-t{t}"));
        }
        cmd
    }

    fn run(mut cmd: Command) -> Result<Output, ExtractError> {
        cmd.output()
            .map_err(|e| ExtractError::Io(format!("启动 7z.exe 失败: {e}")))
    }

    /// 执行 `7z l -slt` 检查压缩包头信息、加密状态与条目列表。
    pub fn list(
        &self,
        archive_path: &Path,
        password: Option<&str>,
        format_hint: Option<&str>,
    ) -> Result<ArchiveListing, ExtractError> {
        let mut cmd = self.command("l", password, format_hint);
        cmd.arg("-slt").arg("--").arg(archive_path);
        let output = Self::run(cmd)?;

        if output.status.success() {
            return Ok(parse_slt_output(&String::from_utf8_lossy(&output.stdout)));
        }
        match classify_seven_zip_error(
            &combined_output(&output.stdout, &output.stderr),
            output.status.code(),
        ) {
            ExtractError::WrongPassword => Ok(ArchiveListing {
                header_encrypted: true,
                has_encrypted_entries: true,
                ..Default::default()
            }),
            err => Err(err),
        }
    }

    /// 使用 `7z t` 验证密码或压缩包完整性。
    /// 若指定 `entry_path`，则仅测试该单个条目，可极快验证大压缩包密码。
    pub fn test_entry(
        &self,
        archive_path: &Path,
        entry_path: Option<&str>,
        password: Option<&str>,
        format_hint: Option<&str>,
    ) -> Result<(), ExtractError> {
        let mut cmd = self.command("t", password, format_hint);
        cmd.arg("--").arg(archive_path);
        if let Some(entry) = entry_path.filter(|e| is_safe_7z_filter_arg(e)) {
            cmd.arg(entry);
        }
        let output = Self::run(cmd)?;
        if output.status.success() {
            return Ok(());
        }
        Err(classify_seven_zip_error(
            &combined_output(&output.stdout, &output.stderr),
            output.status.code(),
        ))
    }

    /// 快速校验候选密码是否可用，`listing` 为无密码探查得到的列表。
    /// 对头部加密压缩包，验证成功后返回已解密的 `ArchiveListing` 供后续复用，避免重复调用 `7z l -slt`。
    pub fn verify_password(
        &self,
        archive_path: &Path,
        listing: &ArchiveListing,
        format_hint: Option<&str>,
        password: &str,
    ) -> Result<Option<ArchiveListing>, ExtractError> {
        if !listing.header_encrypted {
            // 数据加密：抽测首个加密文件，避免大压缩包重复全量解压
            self.test_entry(
                archive_path,
                listing.first_encrypted_file(),
                Some(password),
                format_hint,
            )?;
            return Ok(None);
        }

        // 头部加密：先用 `7z l -slt -p<pwd>` 毫秒级校验头部
        let decrypted = self.list(archive_path, Some(password), format_hint)?;
        if decrypted.header_encrypted {
            return Err(ExtractError::WrongPassword);
        }
        // 头部解密成功，再抽测首个加密文件进一步确认（防止误判）
        if let Some(sample) = decrypted.first_encrypted_file() {
            self.test_entry(archive_path, Some(sample), Some(password), format_hint)?;
        }
        Ok(Some(decrypted))
    }

    /// 执行 `7z x` 解压到目标目录，实时回调进度百分比与当前文件名。
    pub fn extract<F>(
        &self,
        archive_path: &Path,
        output_dir: &Path,
        password: Option<&str>,
        format_hint: Option<&str>,
        overwrite: bool,
        mut on_progress: F,
    ) -> Result<(), ExtractError>
    where
        F: FnMut(u8, Option<String>),
    {
        let mut cmd = self.command("x", password, format_hint);
        cmd.arg(if overwrite { "-aoa" } else { "-aos" })
            .args(["-bsp1", "-bb1"])
            .arg(format!("-o{}", output_dir.display()))
            .arg("--")
            .arg(archive_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| ExtractError::Io(format!("启动 7z.exe 失败: {e}")))?;

        // 在后台线程读取 stderr，避免管道缓冲区满导致死锁
        let stderr_pipe = child.stderr.take();
        let stderr_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });

        // 有界捕获 stdout 诊断行，避免解压数万文件时无界缓存进度刷屏与全量文件名。
        let mut error_lines: Vec<String> = Vec::new();
        let mut tail_lines: VecDeque<String> = VecDeque::with_capacity(MAX_CAPTURED_TAIL_LINES);
        let mut last_percent: u8 = 0;
        let mut last_file: Option<String> = None;
        let mut handle_line = |bytes: &[u8]| {
            if bytes.is_empty() {
                return;
            }
            let line = String::from_utf8_lossy(bytes);
            if let Some((pct, file)) = parse_progress_line(&line) {
                last_percent = pct.max(last_percent);
                if file.is_some() {
                    last_file = file;
                }
                on_progress(last_percent, last_file.clone());
                return;
            }
            if let Some(file) = parse_extracted_file_line(&line) {
                last_file = Some(file);
                on_progress(last_percent, last_file.clone());
                return;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return;
            }
            let captured = truncate_utf8(trimmed, MAX_CAPTURED_LINE_BYTES);
            if is_error_line(captured) {
                if error_lines.len() < MAX_CAPTURED_ERROR_LINES {
                    error_lines.push(captured.to_string());
                }
            } else {
                if tail_lines.len() == MAX_CAPTURED_TAIL_LINES {
                    tail_lines.pop_front();
                }
                tail_lines.push_back(captured.to_string());
            }
        };

        if let Some(mut pipe) = child.stdout.take() {
            let mut chunk = [0u8; 4096];
            let mut line_buf = Vec::with_capacity(256);
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        for &b in &chunk[..n] {
                            if b == b'\r' || b == b'\n' {
                                handle_line(&line_buf);
                                line_buf.clear();
                            } else {
                                line_buf.push(b);
                            }
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            handle_line(&line_buf);
        }

        let status = child
            .wait()
            .map_err(|e| ExtractError::Io(format!("等待 7z.exe 退出失败: {e}")))?;
        let stderr_all = stderr_handle.join().unwrap_or_default();

        if status.success() {
            on_progress(100, last_file);
            return Ok(());
        }
        let stdout_diag = error_lines
            .into_iter()
            .chain(tail_lines)
            .collect::<Vec<_>>()
            .join("\n");
        Err(classify_seven_zip_error(
            &format!("{stdout_diag}\n{}", String::from_utf8_lossy(&stderr_all)),
            status.code(),
        ))
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
