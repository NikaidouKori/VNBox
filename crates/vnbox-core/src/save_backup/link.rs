//! Windows NTFS 目录联接（Junction）与路径规范化原语。
//!
//! 相比符号链接（`mklink /D`），目录联接无需管理员权限或开发者模式即可在任意本地 NTFS 分区间创建，
//! 且 `std::fs::read_link` / `std::fs::remove_dir` 原生支持读取目标与仅移除联接本身。

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::CoreResult;

#[cfg(windows)]
mod win {
    use std::ffi::{OsStr, c_void};
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use crate::error::CoreResult;

    type Handle = *mut c_void;

    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const MAX_REPARSE_DATA_BUFFER_SIZE: usize = 16 * 1024;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: Handle,
        ) -> Handle;
        fn DeviceIoControl(
            h_device: Handle,
            dw_io_control_code: u32,
            lp_in_buffer: *const c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
    }

    /// 构造 `REPARSE_DATA_BUFFER`（`MountPointReparseBuffer` 变体）。
    fn build_mount_point_buffer(target: &str) -> CoreResult<Vec<u8>> {
        let sub: Vec<u16> = OsStr::new(&format!(r"\??\{target}"))
            .encode_wide()
            .collect();
        let print: Vec<u16> = OsStr::new(target).encode_wide().collect();
        let (sub_len, print_len) = (sub.len() * 2, print.len() * 2);
        // MountPointReparseBuffer 偏移/长度（8 字节）+ PathBuffer: SubstituteName + NUL + PrintName + NUL
        let data_len = 8 + sub_len + 2 + print_len + 2;
        if 8 + data_len > MAX_REPARSE_DATA_BUFFER_SIZE {
            return Err("目标路径超出 NTFS 重解析点缓冲区上限".into());
        }

        let mut buf = Vec::with_capacity(8 + data_len);
        buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
        // ReparseDataLength, Reserved, SubstituteNameOffset/Length, PrintNameOffset/Length（均 < 16 KiB）
        for field in [data_len, 0, 0, sub_len, sub_len + 2, print_len] {
            buf.extend_from_slice(&(field as u16).to_le_bytes());
        }
        for unit in sub.into_iter().chain([0]).chain(print).chain([0]) {
            buf.extend_from_slice(&unit.to_le_bytes());
        }
        Ok(buf)
    }

    fn set_mount_point(link: &Path, buf: &[u8]) -> io::Result<()> {
        let link_wide: Vec<u16> = link.as_os_str().encode_wide().chain([0]).collect();
        let handle = unsafe {
            CreateFileW(
                link_wide.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut bytes_returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_SET_REPARSE_POINT,
                buf.as_ptr().cast::<c_void>(),
                buf.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut bytes_returned,
                std::ptr::null_mut(),
            )
        } != 0;
        let err = io::Error::last_os_error();
        unsafe {
            CloseHandle(handle);
        }
        if ok { Ok(()) } else { Err(err) }
    }

    pub(super) fn create_junction(link: &Path, target: &str) -> CoreResult<()> {
        if target.starts_with(r"\\") {
            // UNC 网络路径不支持本地卷联接，回退到目录符号链接。
            std::os::windows::fs::symlink_dir(target, link).map_err(|e| {
                format!(
                    "创建网络目录链接失败（{} -> {target}）：{e}",
                    link.display()
                )
            })?;
            return Ok(());
        }

        let buf = build_mount_point_buffer(target)?;
        std::fs::create_dir(link)
            .and_then(|()| {
                set_mount_point(link, &buf).inspect_err(|_| {
                    let _ = std::fs::remove_dir(link);
                })
            })
            .map_err(|e| format!("创建目录联接失败（{} -> {target}）：{e}", link.display()))?;
        Ok(())
    }
}

/// 将路径规范化为不含 `\\?\` 前缀、无尾部分隔符的绝对路径（不跟随末尾链接）。
pub(crate) fn clean_absolute_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = match raw.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(unc) => format!(r"\\{unc}"),
            None => rest.to_string(),
        },
        None => raw.into_owned(),
    };
    let path = PathBuf::from(stripped);
    std::path::absolute(&path)
        .unwrap_or(path)
        .components()
        .collect()
}

/// 用于比较的路径键（Windows 上大小写不敏感）；`Path` 的相等与 `starts_with` 均按组件比较。
pub(crate) fn path_key(path: &Path) -> PathBuf {
    let clean = clean_absolute_path(path);
    if cfg!(windows) {
        clean.to_string_lossy().to_lowercase().into()
    } else {
        clean
    }
}

pub(crate) fn paths_equal(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// 判断两个路径是否相同或存在父子包含关系。
pub(crate) fn paths_overlap(a: &Path, b: &Path) -> bool {
    let (a, b) = (path_key(a), path_key(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// 判断给定路径是否为目录链接。Windows 上仅匹配目录符号链接与 NTFS 目录联接（`is_symlink_dir`），
/// 避免将文件符号链接或 OneDrive 云占位等其他重解析点误判为目录链接。
pub fn is_dir_link(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink_dir())
    }
    #[cfg(not(windows))]
    {
        fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    }
}

/// 读取目录链接（Junction / Symlink）指向的规范化目标路径。
pub fn read_dir_link_target(path: &Path) -> Option<PathBuf> {
    fs::read_link(path).ok().map(|target| {
        if target.is_relative()
            && let Some(parent) = path.parent()
        {
            clean_absolute_path(&parent.join(target))
        } else {
            clean_absolute_path(&target)
        }
    })
}

/// 创建目录链接 `link -> target`（Windows 下使用 NTFS 目录联接，无需管理员权限）。
pub fn create_dir_link(link: &Path, target: &Path) -> CoreResult<()> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建链接父目录失败（{}）：{e}", parent.display()))?;
    }
    let target = clean_absolute_path(target);
    #[cfg(windows)]
    {
        win::create_junction(link, &target.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(&target, link).map_err(|e| {
            format!(
                "创建目录链接失败（{} -> {}）：{e}",
                link.display(),
                target.display()
            )
        })?;
        Ok(())
    }
}

/// 仅移除目录链接本身（不删除目标目录内的任何文件）。
pub fn remove_dir_link(link: &Path) -> CoreResult<()> {
    #[cfg(windows)]
    let removed = fs::remove_dir(link);
    #[cfg(not(windows))]
    let removed = fs::remove_file(link);
    removed.map_err(|e| format!("移除目录链接失败（{}）：{e}", link.display()).into())
}
