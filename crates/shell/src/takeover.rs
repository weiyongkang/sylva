//! 壳层接管：探测桌面窗口层级，隐藏真实图标视图，并提供恢复。
//!
//! 反冲突原则（设计文档 §6.2）：
//! 1. **动态探测**层级，不假设经典 Progman→WorkerW→DefView 结构；
//! 2. **绝不重挂/销毁他人窗口**——只隐藏 `SysListView32`（保留句柄）+ 插入自己的
//!    overlay 窗口作为 sibling；Wallpaper Engine 的窗口树不被动过；
//! 3. 可恢复：卸载时把隐藏的 ListView 原样恢复。
//!
//! 注意：图标枚举走 `IShellFolder`（见 `items.rs`），不依赖 DefView 是否存在，
//! 因此用户开启「隐藏图标」时本模块的接管流程依然成立。

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, FindWindowExW, FindWindowW, GA_ROOT, GetAncestor, GetClassNameW, GetParent,
    GetWindowThreadProcessId, IsWindowVisible, SMTO_NORMAL, SW_HIDE, SW_SHOW, SendMessageTimeoutW,
    ShowWindow,
};
use windows::core::{BOOL, PCWSTR};

/// 触发桌面 WorkerW 生成的私有消息（广泛使用的 Progman 技巧）。
const WM_SPAWN_WORKERW: u32 = 0x052C;

const CLASS_PROGMAN: &str = "Progman";
const CLASS_WORKERW: &str = "WorkerW";
const CLASS_DEFVIEW: &str = "SHELLDLL_DefView";
const CLASS_LISTVIEW: &str = "SysListView32";

/// 桌面层级探测结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopHierarchy {
    /// Progman 根窗口。
    pub progman: HWND,
    /// 持有 SHELLDLL_DefView 的窗口（通常是 WorkerW；DefView 不存在时为 None）。
    pub worker: Option<HWND>,
    /// 真实桌面图标视图 `SHELLDLL_DefView`。
    pub def_view: Option<HWND>,
    /// 真实图标列表 `SysListView32`（DefView 的子窗口）。
    pub list_view: Option<HWND>,
}

impl DesktopHierarchy {
    /// overlay 窗口应挂靠的父窗口：优先 DefView 所在层级，
    /// 无 DefView（用户隐藏了图标）时退回 Progman。
    pub fn overlay_parent(&self) -> HWND {
        self.worker.or(self.def_view).unwrap_or(self.progman)
    }

    /// 隐藏真实图标列表。优先动态查找当前桌面 `SysListView32`（防止 Explorer 重启后
    /// 缓存句柄失效），找不到时退回缓存句柄。
    pub fn hide_icons(&self) -> bool {
        if hide_desktop_icons() {
            return true;
        }
        match self.list_view {
            Some(lv) if !lv.is_invalid() => unsafe {
                let _hid = ShowWindow(lv, SW_HIDE);
                !IsWindowVisible(lv).as_bool()
            },
            _ => false,
        }
    }

    /// 恢复真实图标列表。优先动态查找当前桌面 `SysListView32`，确保 Explorer 重启后仍能恢复。
    pub fn restore_icons(&self) {
        if restore_desktop_icons() {
            return;
        }
        if let Some(lv) = self.list_view
            && !lv.is_invalid()
        {
            let _shw = unsafe { ShowWindow(lv, SW_SHOW) };
        }
    }
}

/// 动态查找并隐藏当前桌面图标列表（不依赖缓存句柄）。
/// 若受 Windows UIPI 权限隔离限制导致 `ShowWindow(SW_HIDE)` 未生效，返回 `false` 并记告警。
pub fn hide_desktop_icons() -> bool {
    let Some(def_view) = find_def_view() else {
        return false;
    };
    let Some(list_view) = find_class_child(def_view, CLASS_LISTVIEW) else {
        return false;
    };
    unsafe {
        let _ = ShowWindow(list_view, SW_HIDE);
        if IsWindowVisible(list_view).as_bool() {
            return false;
        }
    }
    true
}

/// 恢复当前桌面图标列表（不发送 WM_SPAWN_WORKERW、不依赖本次进程的探测结果）。
///
/// 供独立恢复守卫进程使用：父进程崩溃后，守卫重新查找当前 SHELLDLL_DefView
/// 下的 SysListView32 并 ShowWindow(SW_SHOW)。Explorer 重启后窗口句柄会变，
/// 因此不能缓存父进程探测到的 HWND。
pub fn restore_desktop_icons() -> bool {
    let Some(def_view) = find_def_view() else {
        return false;
    };
    let Some(list_view) = find_class_child(def_view, CLASS_LISTVIEW) else {
        return false;
    };
    unsafe {
        let _ = ShowWindow(list_view, SW_SHOW);
    }
    true
}

/// 判断 `hwnd` 是否真正属于桌面窗口树（Progman 或 Explorer 拥有的顶层 WorkerW），
/// 严格排除第三方应用（资源管理器 CabinetWClass、任务管理器、7-Zip、打开/保存对话框等）
/// 内部的 `SysListView32` 或 `WorkerW`。
pub fn is_desktop_background_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    if class_of(hwnd)
        .map(|c| c.starts_with("Sylva"))
        .unwrap_or(false)
    {
        return false;
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if root.is_invalid() {
        return false;
    }
    let Some(root_class) = class_of(root) else {
        return false;
    };
    if root_class == CLASS_PROGMAN {
        return true;
    }
    if root_class != CLASS_WORKERW {
        return false;
    }
    // 顶层 WorkerW 必须属于 Progman 所在的 Explorer 进程，或者直接承载 SHELLDLL_DefView
    if find_class_child(root, CLASS_DEFVIEW).is_some() {
        return true;
    }
    let Some(progman) = find_class_window(CLASS_PROGMAN) else {
        return false;
    };
    let mut progman_pid = 0u32;
    let mut root_pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(progman, Some(&mut progman_pid));
        GetWindowThreadProcessId(root, Some(&mut root_pid));
    }
    progman_pid != 0 && root_pid == progman_pid
}

/// 探测桌面窗口层级。
///
/// 流程：
/// 1. 定位 Progman；
/// 2. 带超时发送 spawn-worker 消息，确保图标层存在；
/// 3. 搜索持有 `SHELLDLL_DefView` 的窗口（Progman 子树 + 所有顶层 WorkerW）；
/// 4. 从 DefView 定位 `SysListView32` 与父 WorkerW。
pub fn probe() -> Option<DesktopHierarchy> {
    let progman = find_class_window(CLASS_PROGMAN)?;
    // 带超时触发 WorkerW / DefView 生成（幂等，防止 Explorer 卡顿时阻塞启动）
    let mut _result = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(
            progman,
            WM_SPAWN_WORKERW,
            WPARAM(0),
            LPARAM(0),
            SMTO_NORMAL,
            1000,
            Some(&mut _result),
        );
    }

    let def_view = find_def_view();
    let worker = def_view
        .and_then(|dv| unsafe { GetParent(dv) }.ok())
        .filter(|p| !p.is_invalid());
    let list_view = def_view.and_then(|dv| find_class_child(dv, CLASS_LISTVIEW));

    Some(DesktopHierarchy {
        progman,
        worker,
        def_view,
        list_view,
    })
}

/// 查找指定类名的顶层窗口。
fn find_class_window(class_name: &str) -> Option<HWND> {
    let class = wide(class_name);
    let hwnd = unsafe { FindWindowW(PCWSTR(class.as_ptr()), None) }.ok()?;
    (!hwnd.is_invalid()).then_some(hwnd)
}

/// 查找桌面 `SHELLDLL_DefView`：
/// 1. 先查 `Progman` 子树（Win11 24H2+ 常见位置）；
/// 2. 再枚举全部顶层 `WorkerW` 窗口的直接子窗口（Win10、Win11 ≤23H2 及 Wallpaper Engine 常见位置）；
/// 3. 最后兜底查顶层 `SHELLDLL_DefView`。
fn find_def_view() -> Option<HWND> {
    if let Some(progman) = find_class_window(CLASS_PROGMAN)
        && let Some(dv) = find_class_descendant(progman, CLASS_DEFVIEW)
    {
        return Some(dv);
    }
    let worker_class = wide(CLASS_WORKERW);
    let mut prev: Option<HWND> = None;
    loop {
        let next = unsafe { FindWindowExW(None, prev, PCWSTR(worker_class.as_ptr()), None) }.ok();
        let Some(worker) = next.filter(|h| !h.is_invalid()) else {
            break;
        };
        if let Some(dv) = find_class_child(worker, CLASS_DEFVIEW) {
            return Some(dv);
        }
        prev = Some(worker);
    }
    find_class_window(CLASS_DEFVIEW)
}

/// 在 `hwnd` 的直接子窗口中查找指定类名的窗口。
fn find_class_child(hwnd: HWND, class_name: &str) -> Option<HWND> {
    let class = wide(class_name);
    unsafe { FindWindowExW(Some(hwnd), None, PCWSTR(class.as_ptr()), None) }
        .ok()
        .filter(|h| !h.is_invalid())
}

/// 递归枚举回调的上下文。
struct FindCtx {
    class_name: String,
    found: Option<HWND>,
}

/// 在 `hwnd` 子树中递归查找指定类名的窗口（返回第一个匹配）。
fn find_class_descendant(hwnd: HWND, class_name: &str) -> Option<HWND> {
    let mut ctx = FindCtx {
        class_name: class_name.to_string(),
        found: None,
    };
    // 无尾分号：让 BOOL 作为块值，避免 unused_must_use
    let _enum = unsafe {
        EnumChildWindows(
            Some(hwnd),
            Some(enum_child_cb),
            LPARAM(&mut ctx as *mut _ as isize),
        )
    };
    ctx.found
}

unsafe extern "system" fn enum_child_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        let ctx = &mut *(lparam.0 as *mut FindCtx);
        if ctx.found.is_some() {
            return BOOL(0); // 已找到，停止
        }
        if class_of(hwnd).as_deref() == Some(ctx.class_name.as_str()) {
            ctx.found = Some(hwnd);
            BOOL(0)
        } else {
            BOOL(1) // 继续枚举
        }
    }
}

/// 读取窗口类名。
fn class_of(hwnd: HWND) -> Option<String> {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
}

/// 转换 `&str` 为以 NUL 结尾的 UTF-16 宽字符串。
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_conversion_roundtrip() {
        assert_eq!(wide_to_string_test(&wide("Progman")), "Progman");
        assert_eq!(
            wide_to_string_test(&wide("SHELLDLL_DefView")),
            "SHELLDLL_DefView"
        );
    }

    fn wide_to_string_test(w: &[u16]) -> String {
        let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        String::from_utf16_lossy(&w[..end])
    }

    #[test]
    fn probe_compiles_and_is_consistent() {
        // 真实桌面环境下运行；只要返回了 Progman，层级字段必须自洽。
        if let Some(h) = probe() {
            assert!(!h.progman.is_invalid());
            if let Some(dv) = h.def_view {
                assert_eq!(class_of(dv).as_deref(), Some(CLASS_DEFVIEW));
            }
            if let Some(w) = h.worker {
                // 父窗口要么是 WorkerW，要么是 Progman 本身
                let cls = class_of(w);
                assert!(cls.is_some());
            }
            if let Some(lv) = h.list_view {
                assert_eq!(class_of(lv).as_deref(), Some(CLASS_LISTVIEW));
            }
        }
    }
}
