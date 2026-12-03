use std::future::Future;
use std::path::{Path, PathBuf};

use gpui::{App, PathPromptOptions, SharedString};

fn prompt(
    cx: &App,
    prompt: SharedString,
    files: bool,
    directories: bool,
    multiple: bool,
) -> impl Future<Output = Vec<PathBuf>> + 'static {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files,
        directories,
        multiple,
        prompt: Some(prompt),
    });
    async move {
        picked
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .unwrap_or_default()
    }
}

/// 弹出系统文件选择框（单选文件），用户取消或出错时返回 `None`。
pub fn pick_file(
    cx: &App,
    message: impl Into<SharedString>,
) -> impl Future<Output = Option<PathBuf>> + 'static {
    let picked = prompt(cx, message.into(), true, false, false);
    async move { picked.await.into_iter().next() }
}

/// 弹出系统文件选择框（单选文件），并尽可能定位到指定初始目录。
pub fn pick_file_in_dir(
    cx: &App,
    message: impl Into<SharedString>,
    initial_dir: Option<PathBuf>,
) -> std::pin::Pin<Box<dyn Future<Output = Option<PathBuf>> + 'static>> {
    let title: SharedString = message.into();
    #[cfg(windows)]
    {
        if let Some(dir) = initial_dir.filter(|d| d.is_dir()) {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let title_str = title.to_string();
            std::thread::spawn(move || {
                let _ = tx.send(win_pick_file_in_dir(&title_str, &dir));
            });
            return Box::pin(async move { rx.await.ok().flatten() });
        }
    }
    #[cfg(not(windows))]
    let _ = initial_dir;

    let picked = pick_file(cx, title);
    Box::pin(picked)
}

#[cfg(windows)]
fn normalize_win_dialog_dir(dir: &Path) -> PathBuf {
    let abs = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(dir))
            .unwrap_or_else(|_| dir.to_path_buf())
    };
    let s = abs.to_string_lossy();
    let stripped = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    };
    PathBuf::from(stripped.replace('/', "\\"))
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn win_pick_file_in_dir(title: &str, initial_dir: &Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog,
        IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::PCWSTR;

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let _guard = ComGuard(hr.is_ok());

    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL) }.ok()?;
    if let Ok(opts) = unsafe { dialog.GetOptions() } {
        let _ = unsafe {
            dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST)
        };
    }

    let title_wide = to_wide_null(title);
    let _ = unsafe { dialog.SetTitle(PCWSTR(title_wide.as_ptr())) };

    let dir_path = normalize_win_dialog_dir(initial_dir);
    let dir_wide = to_wide_null(&dir_path.to_string_lossy());
    if let Ok(folder) =
        unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(dir_wide.as_ptr()), None) }
    {
        let _ = unsafe { dialog.SetFolder(&folder) };
    }

    unsafe { dialog.Show(None) }.ok()?;
    let item = unsafe { dialog.GetResult() }.ok()?;
    let raw = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
    let path_str = unsafe { raw.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    path_str.filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// 弹出系统文件选择框（可多选文件），取消时返回空列表。
pub fn pick_files(
    cx: &App,
    message: impl Into<SharedString>,
) -> impl Future<Output = Vec<PathBuf>> + 'static {
    prompt(cx, message.into(), true, false, true)
}

/// 弹出系统文件夹选择框（单选），取消时返回 `None`。
pub fn pick_folder(
    cx: &App,
    message: impl Into<SharedString>,
) -> impl Future<Output = Option<PathBuf>> + 'static {
    let picked = prompt(cx, message.into(), false, true, false);
    async move { picked.await.into_iter().next() }
}

/// 去除压缩包 / 存档文件扩展名，用作默认显示名称。
pub fn strip_archive_extension(name: &str) -> String {
    const EXTENSIONS: [&str; 12] = [
        ".tar.gz", ".tgz", ".tar", ".zip", ".7z", ".rar", ".gz", ".xz", ".bz2", ".sav", ".dat",
        ".ksd",
    ];
    let lower = name.to_ascii_lowercase();
    EXTENSIONS
        .iter()
        .find(|ext| lower.ends_with(**ext))
        .map_or_else(
            || name.to_string(),
            |ext| name[..name.len() - ext.len()].to_string(),
        )
}

/// 路径最后一段的显示名称。
pub fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy())
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_archive_extensions() {
        assert_eq!(strip_archive_extension("patch.TAR.GZ"), "patch");
        assert_eq!(strip_archive_extension("汉化补丁.7z"), "汉化补丁");
        assert_eq!(strip_archive_extension("readme.txt"), "readme.txt");
    }
}
