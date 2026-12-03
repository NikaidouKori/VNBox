use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::thread;
use std::time::Duration;

type Handle = *mut c_void;

const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const SYNCHRONIZE: u32 = 0x0010_0000;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_FAILED: u32 = 0xFFFF_FFFF;
const STILL_ACTIVE: u32 = 259;
const MAXIMUM_WAIT_OBJECTS: usize = 64;

#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> Handle;
    fn Process32FirstW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> i32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> Handle;
    fn QueryFullProcessImageNameW(
        h_process: Handle,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
    fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
    fn WaitForMultipleObjects(
        n_count: u32,
        lp_handles: *const Handle,
        b_wait_all: i32,
        dw_milliseconds: u32,
    ) -> u32;
    fn GetExitCodeProcess(h_process: Handle, lp_exit_code: *mut u32) -> i32;
    fn CloseHandle(h_object: Handle) -> i32;
}

pub(super) struct ProcessHandle(Handle);

// Win32 进程句柄可在线程间传递，且仅由当前 tracker 独占持有。
unsafe impl Send for ProcessHandle {}

impl ProcessHandle {
    pub(super) fn open_for_wait(pid: u32) -> Option<Self> {
        let handle =
            unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    pub(super) fn is_signaled(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }

    pub(super) fn exit_code(&self) -> Option<i32> {
        let mut code: u32 = STILL_ACTIVE;
        let ok = unsafe { GetExitCodeProcess(self.0, &mut code) };
        if ok != 0 && code != STILL_ACTIVE {
            Some(code as i32)
        } else {
            None
        }
    }

    fn raw(&self) -> Handle {
        self.0
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub(super) struct ProcSummary {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
}

pub(super) fn list_running_processes() -> Vec<ProcSummary> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let snapshot = ProcessHandle(snapshot);

    let mut list = Vec::new();
    let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;

    if unsafe { Process32FirstW(snapshot.raw(), &mut entry) } != 0 {
        loop {
            let nul_pos = entry
                .sz_exe_file
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.sz_exe_file.len());
            let exe_name = String::from_utf16_lossy(&entry.sz_exe_file[..nul_pos]);
            list.push(ProcSummary {
                pid: entry.th32_process_id,
                parent_pid: entry.th32_parent_process_id,
                exe_name,
            });
            if unsafe { Process32NextW(snapshot.raw(), &mut entry) } == 0 {
                break;
            }
        }
    }

    list
}

pub(super) fn snapshot_running_pids() -> HashSet<u32> {
    list_running_processes()
        .into_iter()
        .map(|p| p.pid)
        .collect()
}

pub(super) fn query_process_image_path(pid: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let handle = ProcessHandle(handle);
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle.raw(), 0, buf.as_mut_ptr(), &mut len) };
    if ok == 0 || len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

pub(super) fn wait_any_handle(handles: &HashMap<u32, ProcessHandle>, timeout: Duration) {
    if handles.is_empty() {
        thread::sleep(timeout);
        return;
    }
    let raw_handles: Vec<Handle> = handles
        .values()
        .take(MAXIMUM_WAIT_OBJECTS)
        .map(ProcessHandle::raw)
        .collect();
    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    let res =
        unsafe { WaitForMultipleObjects(raw_handles.len() as u32, raw_handles.as_ptr(), 0, ms) };
    // 防止句柄异常导致 WaitForMultipleObjects 立即返回 WAIT_FAILED 引发忙旋
    if res == WAIT_FAILED {
        thread::sleep(timeout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_snapshot_finds_current_process() {
        let current_pid = std::process::id();
        let procs = list_running_processes();
        assert!(procs.iter().any(|p| p.pid == current_pid));
        let image = query_process_image_path(current_pid).unwrap();
        let current_exe = std::env::current_exe().unwrap();
        assert!(
            image.eq_ignore_ascii_case(&current_exe.to_string_lossy()),
            "expected {current_exe:?}, got {image:?}"
        );
    }
}
