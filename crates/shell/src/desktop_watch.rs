//! 桌面目录变动监听：用户桌面 + 公共桌面的文件级变化（新增/删除/改名/移入移出）。
//!
//! 设计：本模块只回答“桌面有变化”，不解析差异（差异由 app 的 reconcile_fences 计算）。
//! 使用 `FindFirstChangeNotificationW`（可等待的文件通知）+ 后台线程，
//! 变化时向 overlay 窗口 `PostMessageW` 一个自定义消息；App 收到后同步收件箱。
//! 不阻塞 UI 线程；监听失败时 App 继续使用 4s `SyncLibrary` 轮询兜底。

use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::PCWSTR;

/// 防抖合并窗口（毫秒）：批量复制/下载文件时合并为一次通知，避免消息风暴。
const DEBOUNCE_MS: u32 = 250;

/// 桌面目录变动监听器；Drop 时停止线程并关闭句柄。
pub struct DesktopWatcher {
    stop: HANDLE,
    thread: Option<JoinHandle<()>>,
}

fn close_notifies(notifies: &[HANDLE]) {
    for &h in notifies {
        unsafe {
            let _ = FindCloseChangeNotification(h);
        }
    }
}

impl DesktopWatcher {
    /// 开始监听 `dirs` 中存在的目录。变化时经防抖合并向 `hwnd` 投递 `message`。
    ///
    /// 返回 `None`：没有任何目录可监听（调用方应保留 4s 轮询兜底）。
    pub fn start(dirs: Vec<PathBuf>, hwnd: HWND, message: u32) -> Option<Self> {
        let mut notifies: Vec<HANDLE> = Vec::new();
        for dir in &dirs {
            if !dir.is_dir() {
                continue;
            }
            let wide = wide(dir);
            // 只监听文件/目录增删改名，不监听 LAST_WRITE（防止大文件下载引发风暴）。
            let handle = unsafe {
                FindFirstChangeNotificationW(
                    PCWSTR(wide.as_ptr()),
                    false,
                    FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                )
            };
            let Ok(handle) = handle else {
                continue;
            };
            if handle.is_invalid() {
                continue;
            }
            notifies.push(handle);
        }
        if notifies.is_empty() {
            return None;
        }

        let stop = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(ev) => ev,
            Err(_) => {
                close_notifies(&notifies);
                return None;
            }
        };
        let stop_raw = stop.0 as isize;
        let hwnd_raw = hwnd.0 as isize;
        let notifies_raw: Vec<isize> = notifies.iter().map(|h| h.0 as isize).collect();

        let thread = match thread::Builder::new()
            .name("sylva-desktop-watch".into())
            .spawn(move || {
                let stop = HANDLE(stop_raw as *mut core::ffi::c_void);
                let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                let mut notifies: Vec<HANDLE> = notifies_raw
                    .iter()
                    .map(|raw| HANDLE(*raw as *mut core::ffi::c_void))
                    .collect();

                let mut pending = false;
                while !notifies.is_empty() {
                    let mut handles: Vec<HANDLE> = Vec::with_capacity(notifies.len() + 1);
                    handles.push(stop);
                    handles.extend(notifies.iter().copied());

                    let timeout = if pending { DEBOUNCE_MS } else { INFINITE };
                    let wait = unsafe { WaitForMultipleObjects(&handles, false, timeout) };
                    let base = WAIT_OBJECT_0.0;
                    if wait.0 == base {
                        break;
                    }
                    if wait == WAIT_TIMEOUT {
                        if pending {
                            pending = false;
                            unsafe {
                                let _ = PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0));
                            }
                        }
                        continue;
                    }
                    if wait.0 < base || wait.0 > base + handles.len() as u32 - 1 {
                        break;
                    }
                    let change_idx = (wait.0 - base - 1) as usize;
                    pending = true;
                    if unsafe { FindNextChangeNotification(notifies[change_idx]) }.is_err() {
                        // 单个目录失效时只移除该句柄，不影响其余桌面目录监听。
                        let dead = notifies.remove(change_idx);
                        unsafe {
                            let _ = FindCloseChangeNotification(dead);
                        }
                    }
                }

                close_notifies(&notifies);
            }) {
            Ok(t) => t,
            Err(_) => {
                close_notifies(&notifies);
                unsafe {
                    let _ = CloseHandle(stop);
                }
                return None;
            }
        };

        Some(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for DesktopWatcher {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(self.stop);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        unsafe {
            let _ = CloseHandle(self.stop);
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_dirs_returns_none() {
        let dir = std::env::temp_dir().join("sylva-no-such-desktop-dir-xyz");
        assert!(DesktopWatcher::start(vec![dir], HWND::default(), 0).is_none());
    }

    #[test]
    fn existing_dir_starts_and_stops_quickly() {
        let dir = std::env::temp_dir();
        let watcher = DesktopWatcher::start(vec![dir], HWND::default(), 0);
        assert!(watcher.is_some());
        // Drop 设置 stop 事件后应立刻 join，不等待下一次文件变化。
        drop(watcher);
    }
}
