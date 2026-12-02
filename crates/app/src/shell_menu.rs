//! 真实 Shell 上下文菜单（IShellView + IContextMenu2/3）：
//! - 桌面空白处：优先通过 `SHGetDesktopFolder().CreateViewObject::<IShellView>` →
//!   `GetItemObject(SVGIO_BACKGROUND)` 获取与 Windows 桌面一致的完整背景菜单（含
//!   查看 / 排序方式 / 分组依据 / 刷新 / 粘贴 / 新建 / 显示设置 / 个性化 / 第三方扩展），
//!   并在分隔线末尾追加 1 项「Sylva」子菜单；
//! - 栅栏内图标（含桌面收件箱、文件夹门户及多选）：通过 `IShellItem` / `IShellItemArray`
//!   弹出完整 Windows 原生文件右键菜单，隐藏会真实删除磁盘文件的原生「删除」动词，
//!   并在分隔线末尾追加 1 项「Sylva」子菜单。
//!
//! ## 关键 Win32 生命周期约束
//! - 宿主使用 0×0 隐藏 `WS_POPUP` 窗口（而非无法置前台的 `HWND_MESSAGE`），弹出前调用
//!   `SetForegroundWindow`、结束后发送 `WM_NULL`（MSDN KB135788），确保点击菜单外必收起。
//! - `menu`（`HMENU`）、`view`（`IShellView`）与 `host`（`HWND`）必须**保持存活至
//!   `InvokeCommand` 返回之后**再销毁——Windows 的「新建（NewMenu）」扩展在
//!   `InvokeCommand` 期间会读取 `HMENU` 条目信息与 `IShellView` 站点，提前销毁会导致
//!   「新建文件夹 / 文本文档」静默失败。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::mem::{ManuallyDrop, size_of};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, KEY_READ, RegCloseKey, RegOpenKeyExW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_PTINVOKE,
    CMINVOKECOMMANDINFOEX, DEFCONTEXTMENU, FOLDERID_Desktop, GCS_VERBW, IContextMenu,
    IContextMenu2, IContextMenu3, ILCreateFromPathW, ILFree, IShellFolder, IShellItem,
    IShellItemArray, IShellView, SEE_MASK_UNICODE, SHBindToObject, SHCreateDefaultContextMenu,
    SHCreateItemFromParsingName, SHCreateShellItemArrayFromIDLists, SHGetDesktopFolder,
    SHGetKnownFolderIDList, SVGIO_BACKGROUND,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetMenuItemCount, GetMenuItemID, GetMenuItemInfoW, GetMenuStringW,
    GetMessageW, HMENU, MENUITEMINFOW, MF_BYPOSITION, MF_POPUP, MF_SEPARATOR, MF_STRING,
    MFT_SEPARATOR, MIIM_FTYPE, MSG, PostMessageW, PostQuitMessage, RegisterClassW, RemoveMenu,
    SW_SHOWNORMAL, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WINDOW_EX_STYLE, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
    WM_MENUCOMMAND, WM_MENUDRAG, WM_MENURBUTTONUP, WM_NULL, WNDCLASS_STYLES, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{Interface, PCSTR, PCWSTR, PSTR};

/// Shell 项命令 ID 区间（`QueryContextMenu` 的 idCmdFirst..=idCmdLast）。
const SHELL_CMD_FIRST: u32 = 0x7000;
const SHELL_CMD_LAST: u32 = 0x7FFF;

/// 注入的 Sylva 命令 ID（在 Shell 区间之外，避免冲突）。
pub const CMD_REMOVE: usize = 0x8000;
const CMD_RENAME: usize = 0x8001;
const CMD_TOGGLE_DESKTOP: usize = 0x8002;
const CMD_OPEN_CONSOLE: usize = 0x8003;

/// 图标 Shell 菜单选项。
#[derive(Debug, Clone, Copy)]
pub struct IconMenuOptions {
    /// 只读镜像（桌面收件箱 / 文件夹门户）：不显示移出/重命名，同时隐藏 Shell 删除/剪切/重命名。
    pub read_only: bool,
    /// 手动收纳项（true = 「移除引用」，false = 「移出栅栏」）。
    pub managed: bool,
    pub desktop_mode: bool,
}

/// 菜单动作结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellMenuResult {
    /// 点击了 Sylva 注入的「移出栅栏 / 移除引用」。
    Remove,
    /// 点击了 Sylva 注入的「重命名」。
    Rename,
    /// 点击了 Sylva 注入的「打开控制中心」。
    OpenConsole,
    /// 点击了 Sylva 注入的「切换栅栏/桌面」。
    ToggleDesktop,
    /// 点击了 Shell 真实命令（已通过 `InvokeCommand` 执行）。
    Invoked,
    /// 用户取消菜单（Esc / 点击别处关闭）。
    Canceled,
    /// 菜单无法创建（路径无效 / COM 失败 / 资源不足等）。
    Failed,
}

/// 菜单消息宿主窗口类名（仅用于转发菜单 owner-draw 消息与承载前台焦点）。
const MENU_HOST_CLASS: &str = "SylvaMenuHost";

// 菜单期间持有 Shell 菜单接口，供宿主窗口过程转发 owner-draw 消息。
// 菜单全程在主线程模态运行（TrackPopupMenu 阻塞），无跨线程访问。
thread_local! {
    static MENU_CTX2: RefCell<Option<IContextMenu2>> = const { RefCell::new(None) };
    static MENU_CTX3: RefCell<Option<IContextMenu3>> = const { RefCell::new(None) };
}

/// 菜单宿主窗口类只注册一次。
static MENU_CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

/// 已预热（加载并初始化过 Shell 扩展）的文件类型键集合。
static PRIMED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn primed_set() -> std::sync::MutexGuard<'static, HashSet<String>> {
    PRIMED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap()
}

/// RAII：释放单个 `ITEMIDLIST`。
struct PidlGuard(*mut ITEMIDLIST);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ILFree(Some(self.0)) };
        }
    }
}

/// RAII：批量释放注册表句柄。
struct HkeyListGuard(Vec<HKEY>);

impl Drop for HkeyListGuard {
    fn drop(&mut self) {
        for k in self.0.drain(..) {
            if !k.is_invalid() {
                unsafe {
                    let _ = RegCloseKey(k);
                }
            }
        }
    }
}

/// RAII：`HMENU` 守卫（保证在 `InvokeCommand` 完成之后才销毁，防止「新建」扩展读不到条目）。
struct MenuGuard(HMENU);

impl Drop for MenuGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyMenu(self.0);
            }
        }
    }
}

/// RAII：菜单宿主窗口守卫（保证在 `InvokeCommand` 完成之后才销毁）。
struct MenuHostGuard(HWND);

impl MenuHostGuard {
    fn create(sx: i32, sy: i32) -> Option<Self> {
        let hinst = unsafe { GetModuleHandleW(None) }
            .ok()
            .map(|m| HINSTANCE(m.0))?;
        if !ensure_menu_host_class(hinst) {
            return None;
        }
        let host = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0),
                PCWSTR(wide(MENU_HOST_CLASS).as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                sx,
                sy,
                0,
                0,
                None,
                None,
                Some(hinst),
                None,
            )
        }
        .ok()?;
        Some(Self(host))
    }

    fn hwnd(&self) -> HWND {
        self.0
    }
}

impl Drop for MenuHostGuard {
    fn drop(&mut self) {
        MENU_CTX2.with(|c| *c.borrow_mut() = None);
        MENU_CTX3.with(|c| *c.borrow_mut() = None);
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

/// 桌面背景 `IContextMenu` 及其关联存活资源（`IShellView` / PIDL / 注册表键）。
struct DesktopMenuContext {
    ctx: IContextMenu,
    _view: Option<IShellView>,
    _pidl: Option<PidlGuard>,
    _keys: HkeyListGuard,
}

/// 按住 Shift 右键时追加 `CMF_EXTENDEDVERBS`（与资源管理器一致）。
fn query_menu_flags() -> u32 {
    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
    CMF_NORMAL | CMF_EXPLORE | if shift { CMF_EXTENDEDVERBS } else { 0 }
}

/// 打开 `HKEY_CLASSES_ROOT` 下存在的子键列表（用于 `DEFCONTEXTMENU` 回退）。
fn open_hkcr_keys(subkeys: &[&str]) -> HkeyListGuard {
    let mut keys = Vec::with_capacity(subkeys.len());
    for sub in subkeys {
        let mut hkey = HKEY::default();
        let w = wide(sub);
        let err = unsafe {
            RegOpenKeyExW(
                HKEY_CLASSES_ROOT,
                PCWSTR(w.as_ptr()),
                Some(0),
                KEY_READ,
                &mut hkey,
            )
        };
        if err.is_ok() && !hkey.is_invalid() {
            keys.push(hkey);
        }
    }
    HkeyListGuard(keys)
}

/// 弹出一个或多个路径对应的真实 Shell 右键菜单并执行选中命令。
pub fn show_items(
    paths: &[String],
    hwnd: HWND,
    sx: i32,
    sy: i32,
    opts: IconMenuOptions,
) -> ShellMenuResult {
    if paths.is_empty() {
        return ShellMenuResult::Failed;
    }
    if let Some(first) = paths.first() {
        ensure_primed(first, hwnd);
    }
    run_items_menu(paths, hwnd, sx, sy, opts)
}

/// 后台预热桌面背景 Shell 菜单：把扩展首次加载/初始化成本移出 UI 线程。
pub fn prime_desktop_startup() {
    let _ = std::thread::Builder::new()
        .name("sylva-desktop-menu-prime".into())
        .spawn(|| {
            let _ = sylva_shell::com::init();
            let _ = std::panic::catch_unwind(|| {
                if let Some(dmc) = create_desktop_context_menu(HWND::default())
                    && let Ok(ctx2) = dmc.ctx.cast::<IContextMenu2>()
                {
                    let menu = unsafe { CreatePopupMenu().unwrap_or_default() };
                    if !menu.is_invalid() {
                        let _g = MenuGuard(menu);
                        let _ = unsafe {
                            ctx2.QueryContextMenu(
                                menu,
                                0,
                                SHELL_CMD_FIRST,
                                SHELL_CMD_LAST,
                                CMF_NORMAL | CMF_EXPLORE,
                            )
                        };
                    }
                }
            });
        });
}

pub fn prime_startup(paths: &[String]) {
    let keys = unique_type_keys(paths);
    if keys.is_empty() {
        return;
    }
    let by_key: HashMap<String, String> = paths.iter().map(|p| (type_key(p), p.clone())).collect();
    let _ = std::thread::Builder::new()
        .name("sylva-menu-prime".into())
        .spawn(move || {
            let _ = sylva_shell::com::init();
            for key in &keys {
                if let Some(path) = by_key.get(key) {
                    let _ = std::panic::catch_unwind(|| prime_one(path));
                }
                primed_set().insert(key.clone());
            }
        });
}

fn ensure_primed(path: &str, hwnd: HWND) {
    let key = type_key(path);
    if primed_set().contains(&key) {
        return;
    }
    let Some(rx) = prime_path_async(path, hwnd) else {
        return;
    };
    let _ = pump_until(rx);
}

fn prime_path_async(path: &str, hwnd: HWND) -> Option<std::sync::mpsc::Receiver<()>> {
    let key = type_key(path);
    let path = path.to_string();
    let hwnd_usize = hwnd.0 as usize;
    let (tx, rx) = std::sync::mpsc::channel();
    let ok = std::thread::Builder::new()
        .name("sylva-menu-prime".into())
        .spawn(move || {
            let _ = sylva_shell::com::init();
            let _ = std::panic::catch_unwind(|| prime_one(&path));
            primed_set().insert(key);
            let _ = tx.send(());
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd_usize as *mut core::ffi::c_void)),
                    WM_NULL,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        })
        .is_ok();
    if ok { Some(rx) } else { None }
}

fn prime_one(path: &str) -> bool {
    let wide_path = wide(path);
    let item: IShellItem = match unsafe {
        SHCreateItemFromParsingName::<PCWSTR, Option<&IBindCtx>, IShellItem>(
            PCWSTR(wide_path.as_ptr()),
            None,
        )
    } {
        Ok(i) => i,
        Err(e) => {
            tracing::warn!(path, "预热: SHCreateItemFromParsingName 失败: {e}");
            return false;
        }
    };
    let ctx: IContextMenu = match unsafe {
        item.BindToHandler::<Option<&IBindCtx>, IContextMenu>(None, &BHID_SFUIObject)
    } {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(path, "预热: BindToHandler(IContextMenu) 失败: {e}");
            return false;
        }
    };
    let ctx2: IContextMenu2 = match ctx.cast::<IContextMenu2>() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(path, "预热: 获取 IContextMenu2 失败: {e}");
            return false;
        }
    };
    let menu = unsafe { CreatePopupMenu().unwrap_or_default() };
    if menu.is_invalid() {
        return false;
    }
    let _g = MenuGuard(menu);
    let _ = unsafe {
        ctx2.QueryContextMenu(
            menu,
            0,
            SHELL_CMD_FIRST,
            SHELL_CMD_LAST,
            CMF_NORMAL | CMF_EXPLORE,
        )
    };
    true
}

fn type_key(path: &str) -> String {
    let p = std::path::Path::new(path);
    if let Some(ext) = p.extension() {
        let ext = ext.to_string_lossy().to_lowercase();
        if !ext.is_empty() {
            return format!(".{ext}");
        }
    }
    if p.is_dir() {
        "\u{0}folder".to_string()
    } else {
        "\u{0}file".to_string()
    }
}

fn unique_type_keys(paths: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in paths {
        let k = type_key(p);
        if seen.insert(k.clone()) {
            out.push(k);
        }
    }
    out
}

fn pump_until<T>(rx: std::sync::mpsc::Receiver<T>) -> Option<T> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match rx.try_recv() {
            Ok(v) => return Some(v),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        if std::time::Instant::now() >= deadline {
            tracing::warn!("Shell 菜单预热等待超时，放弃等待");
            return None;
        }
        let mut msg = MSG::default();
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
        if ret <= 0 {
            if ret == 0 {
                unsafe {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
            }
            return None;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
}

/// 判断给定动词或显示名是否应被隐藏：
/// - 任何栅栏一律隐藏原生「删除」（防误删磁盘文件）；
/// - 只读镜像（收件箱 / 门户）额外隐藏「剪切」与「重命名」。
fn should_hide_verb(verb_lower: &str, display_lower: &str, read_only: bool) -> bool {
    let is_delete = verb_lower == "delete"
        || verb_lower.contains("删除")
        || display_lower == "delete"
        || display_lower.starts_with("delete ")
        || display_lower.contains("删除");
    if is_delete {
        return true;
    }
    if read_only {
        let is_cut = verb_lower == "cut"
            || display_lower == "cut"
            || display_lower.starts_with("cut ")
            || display_lower == "剪切"
            || display_lower.starts_with("剪切(");
        let is_rename = verb_lower == "rename"
            || display_lower == "rename"
            || display_lower.starts_with("rename ")
            || display_lower == "重命名"
            || display_lower.starts_with("重命名(");
        return is_cut || is_rename;
    }
    false
}

/// 隐藏会破坏引用语义或只读镜像约束的 Shell 原生动词，并清理冗余分隔线。
fn hide_unsafe_shell_verbs(
    menu: HMENU,
    ctx: &IContextMenu2,
    first_shell_pos: usize,
    read_only: bool,
) {
    let count = unsafe { GetMenuItemCount(Some(menu)) };
    if count <= 0 {
        return;
    }
    for pos in (first_shell_pos..count as usize).rev() {
        let id = unsafe { GetMenuItemID(menu, pos as i32) };
        if !(SHELL_CMD_FIRST..=SHELL_CMD_LAST).contains(&id) {
            continue;
        }
        let mut buf = [0u16; 64];
        let offset = (id - SHELL_CMD_FIRST) as usize;
        let verb = if unsafe {
            ctx.GetCommandString(
                offset,
                GCS_VERBW,
                None,
                PSTR(buf.as_mut_ptr() as *mut u8),
                buf.len() as u32,
            )
        }
        .is_ok()
        {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end]).to_ascii_lowercase()
        } else {
            String::new()
        };

        let mut text = [0u16; 128];
        let n = unsafe { GetMenuStringW(menu, pos as u32, Some(&mut text), MF_BYPOSITION) };
        let display = if n > 0 {
            let raw = String::from_utf16_lossy(&text[..n as usize]);
            raw.replace('&', "").trim().to_ascii_lowercase()
        } else {
            String::new()
        };

        if should_hide_verb(&verb, &display, read_only) {
            unsafe {
                let _ = RemoveMenu(menu, pos as u32, MF_BYPOSITION);
            }
            tracing::debug!(pos, verb, "已隐藏受限 Shell 原生动词");
        }
    }
    cleanup_separators(menu);
}

/// 判断菜单某位置是否为分隔线。
fn is_separator(menu: HMENU, pos: u32) -> bool {
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE,
        ..Default::default()
    };
    let ok = unsafe { GetMenuItemInfoW(menu, pos, true, &mut info).is_ok() };
    ok && (info.fType.0 & MFT_SEPARATOR.0) != 0
}

/// 清理移除动词后可能留下的首尾或连续重复分隔线。
fn cleanup_separators(menu: HMENU) {
    let mut prev_sep = true;
    let mut pos = 0u32;
    loop {
        let count = unsafe { GetMenuItemCount(Some(menu)) };
        if count <= 0 || pos >= count as u32 {
            break;
        }
        if is_separator(menu, pos) {
            if prev_sep {
                unsafe {
                    let _ = RemoveMenu(menu, pos, MF_BYPOSITION);
                }
                continue;
            }
            prev_sep = true;
        } else {
            prev_sep = false;
        }
        pos += 1;
    }
    loop {
        let count = unsafe { GetMenuItemCount(Some(menu)) };
        if count <= 0 {
            break;
        }
        let last = (count - 1) as u32;
        if is_separator(menu, last) {
            unsafe {
                let _ = RemoveMenu(menu, last, MF_BYPOSITION);
            }
        } else {
            break;
        }
    }
}

/// 创建桌面背景 `IContextMenu`：
/// 1. 优先通过 `SHGetDesktopFolder().CreateViewObject::<IShellView>(owner)` →
///    `view.GetItemObject::<IContextMenu>(SVGIO_BACKGROUND)`，与 Explorer 桌面右键完全同源
///    （完整包含 查看 / 排序方式 / 分组依据 / 刷新 / 粘贴 / 新建 / 显示设置 / 个性化 / 第三方扩展）；
/// 2. 失败时回退 `SHCreateDefaultContextMenu`（加载 `DesktopBackground` + `Directory\Background`）
///    或 `SHGetDesktopFolder::CreateViewObject::<IContextMenu>`。
fn create_desktop_context_menu(owner: HWND) -> Option<DesktopMenuContext> {
    if let Ok(desktop) = unsafe { SHGetDesktopFolder() }
        && let Ok(view) = unsafe { desktop.CreateViewObject::<IShellView>(owner) }
        && let Ok(ctx) = unsafe { view.GetItemObject::<IContextMenu>(SVGIO_BACKGROUND) }
    {
        return Some(DesktopMenuContext {
            ctx,
            _view: Some(view),
            _pidl: None,
            _keys: HkeyListGuard(Vec::new()),
        });
    }

    let keys = open_hkcr_keys(&["DesktopBackground", r"Directory\Background"]);
    if let Ok(pidl_raw) = unsafe { SHGetKnownFolderIDList(&FOLDERID_Desktop, 0, None) }
        && !pidl_raw.is_null()
    {
        let pidl_guard = PidlGuard(pidl_raw);
        let folder: Option<IShellFolder> = unsafe { SHBindToObject(None, pidl_guard.0, None) }
            .ok()
            .or_else(|| unsafe { SHGetDesktopFolder() }.ok());
        if let Some(psf) = folder {
            let mut dcm = DEFCONTEXTMENU {
                hwnd: owner,
                pcmcb: ManuallyDrop::new(None),
                pidlFolder: pidl_guard.0,
                psf: ManuallyDrop::new(Some(psf)),
                cidl: 0,
                apidl: std::ptr::null_mut(),
                punkAssociationInfo: ManuallyDrop::new(None),
                cKeys: keys.0.len() as u32,
                aKeys: if keys.0.is_empty() {
                    std::ptr::null()
                } else {
                    keys.0.as_ptr()
                },
            };
            let res: windows::core::Result<IContextMenu> =
                unsafe { SHCreateDefaultContextMenu(&dcm) };
            unsafe {
                ManuallyDrop::drop(&mut dcm.psf);
                ManuallyDrop::drop(&mut dcm.pcmcb);
                ManuallyDrop::drop(&mut dcm.punkAssociationInfo);
            }
            if let Ok(ctx) = res {
                return Some(DesktopMenuContext {
                    ctx,
                    _view: None,
                    _pidl: Some(pidl_guard),
                    _keys: keys,
                });
            }
        }
    }

    let desktop = unsafe { SHGetDesktopFolder() }.ok()?;
    let ctx: IContextMenu = unsafe { desktop.CreateViewObject(owner) }.ok()?;
    Some(DesktopMenuContext {
        ctx,
        _view: None,
        _pidl: None,
        _keys: keys,
    })
}

/// 桌面空白右键结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopMenuResult {
    AddBlank,
    AddLinked,
    AddInbox,
    OpenConsole,
    ToggleDesktop,
    Invoked,
    Canceled,
    Failed,
}

const CMD_DESKTOP_BLANK: usize = 0x8100;
const CMD_DESKTOP_LINKED: usize = 0x8101;
const CMD_DESKTOP_INBOX: usize = 0x8102;
const CMD_DESKTOP_CONSOLE: usize = 0x8103;
const CMD_DESKTOP_TOGGLE: usize = 0x8104;

/// 桌面空白处右键：保留完整 Windows 桌面背景菜单，并在分隔线末尾追加 1 项「Sylva」子菜单。
pub fn show_desktop(hwnd: HWND, sx: i32, sy: i32, desktop_mode: bool) -> DesktopMenuResult {
    let Some(host) = MenuHostGuard::create(sx, sy) else {
        tracing::warn!("创建桌面菜单宿主窗口失败");
        return DesktopMenuResult::Failed;
    };
    let Some(dmc) = create_desktop_context_menu(host.hwnd()) else {
        tracing::warn!("创建桌面背景 IContextMenu 失败");
        return DesktopMenuResult::Failed;
    };
    let ctx3: Option<IContextMenu3> = dmc.ctx.cast::<IContextMenu3>().ok();
    let ctx2: IContextMenu2 = match dmc.ctx.cast::<IContextMenu2>() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("桌面菜单不支持 IContextMenu2: {e}");
            return DesktopMenuResult::Failed;
        }
    };
    let menu_raw = unsafe { CreatePopupMenu().unwrap_or_default() };
    if menu_raw.is_invalid() {
        return DesktopMenuResult::Failed;
    }
    // _menu_guard 与 host、dmc（含 IShellView）均保持存活至 InvokeCommand 结束后再析构！
    let _menu_guard = MenuGuard(menu_raw);

    let _ = unsafe {
        ctx2.QueryContextMenu(
            menu_raw,
            0,
            SHELL_CMD_FIRST,
            SHELL_CMD_LAST,
            query_menu_flags(),
        )
    };
    cleanup_separators(menu_raw);

    let sub = unsafe { CreatePopupMenu().unwrap_or_default() };
    if sub.is_invalid() {
        return DesktopMenuResult::Failed;
    }
    unsafe {
        let _ = AppendMenuW(
            sub,
            MF_STRING,
            CMD_DESKTOP_BLANK,
            PCWSTR(wide("新建空白栅栏").as_ptr()),
        );
        let _ = AppendMenuW(
            sub,
            MF_STRING,
            CMD_DESKTOP_LINKED,
            PCWSTR(wide("链接文件夹…").as_ptr()),
        );
        let _ = AppendMenuW(
            sub,
            MF_STRING,
            CMD_DESKTOP_INBOX,
            PCWSTR(wide("新建桌面收件箱").as_ptr()),
        );
        let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            sub,
            MF_STRING,
            CMD_DESKTOP_CONSOLE,
            PCWSTR(wide("打开控制中心").as_ptr()),
        );
        let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
        let toggle_label = if desktop_mode {
            "切换回栅栏桌面"
        } else {
            "切换到原始桌面"
        };
        let _ = AppendMenuW(
            sub,
            MF_STRING,
            CMD_DESKTOP_TOGGLE,
            PCWSTR(wide(toggle_label).as_ptr()),
        );
        if GetMenuItemCount(Some(menu_raw)) > 0 {
            let _ = AppendMenuW(menu_raw, MF_SEPARATOR, 0, PCWSTR::null());
        }
        let _ = AppendMenuW(
            menu_raw,
            MF_POPUP | MF_STRING,
            sub.0 as usize,
            PCWSTR(wide("Sylva").as_ptr()),
        );
    }

    let cmd = track_on_host(menu_raw, host.hwnd(), sx, sy, &ctx2, ctx3);

    match cmd {
        CMD_DESKTOP_BLANK => DesktopMenuResult::AddBlank,
        CMD_DESKTOP_LINKED => DesktopMenuResult::AddLinked,
        CMD_DESKTOP_INBOX => DesktopMenuResult::AddInbox,
        CMD_DESKTOP_CONSOLE => DesktopMenuResult::OpenConsole,
        CMD_DESKTOP_TOGGLE => DesktopMenuResult::ToggleDesktop,
        0 => DesktopMenuResult::Canceled,
        c if (SHELL_CMD_FIRST as usize..=SHELL_CMD_LAST as usize).contains(&c) => {
            let dir = crate::scene::shell_desktop_path();
            // 传入常驻窗口 hwnd 作为对话框父窗口（防止属性/新建快捷方式等非模态对话框随 host 销毁而关闭），
            // 同时 _menu_guard / dmc（含 IShellView）/ host 均保持存活至 InvokeCommand 结束后再析构。
            let invoke_owner = if !hwnd.is_invalid() {
                hwnd
            } else {
                host.hwnd()
            };
            invoke_shell_command(&dmc.ctx, invoke_owner, c, sx, sy, dir.as_deref());
            DesktopMenuResult::Invoked
        }
        _ => DesktopMenuResult::Canceled,
    }
}

/// 为单个或多个文件路径创建真实 Windows `IContextMenu`（多路径支持跨目录）。
fn create_items_context_menu(paths: &[String]) -> Option<IContextMenu> {
    if paths.len() == 1 {
        let wide_path = wide(&paths[0]);
        let item: IShellItem = unsafe {
            SHCreateItemFromParsingName::<PCWSTR, Option<&IBindCtx>, IShellItem>(
                PCWSTR(wide_path.as_ptr()),
                None,
            )
        }
        .ok()?;
        return unsafe {
            item.BindToHandler::<Option<&IBindCtx>, IContextMenu>(None, &BHID_SFUIObject)
        }
        .ok();
    }

    let mut guards = Vec::with_capacity(paths.len());
    let mut raw_ptrs = Vec::with_capacity(paths.len());
    for p in paths {
        let wp = wide(p);
        let pidl = unsafe { ILCreateFromPathW(PCWSTR(wp.as_ptr())) };
        if !pidl.is_null() {
            raw_ptrs.push(pidl as *const ITEMIDLIST);
            guards.push(PidlGuard(pidl));
        }
    }
    if raw_ptrs.is_empty() {
        return None;
    }
    let arr: IShellItemArray = unsafe { SHCreateShellItemArrayFromIDLists(&raw_ptrs) }.ok()?;
    unsafe { arr.BindToHandler::<Option<&IBindCtx>, IContextMenu>(None, &BHID_SFUIObject) }.ok()
}

fn run_items_menu(
    paths: &[String],
    hwnd: HWND,
    sx: i32,
    sy: i32,
    opts: IconMenuOptions,
) -> ShellMenuResult {
    let Some(host) = MenuHostGuard::create(sx, sy) else {
        tracing::warn!("创建图标菜单宿主窗口失败");
        return ShellMenuResult::Failed;
    };
    let Some(ctx) = create_items_context_menu(paths) else {
        tracing::warn!(count = paths.len(), "创建文件 IContextMenu 失败");
        return ShellMenuResult::Failed;
    };
    let ctx3: Option<IContextMenu3> = ctx.cast::<IContextMenu3>().ok();
    let ctx2: IContextMenu2 = match ctx.cast::<IContextMenu2>() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("获取 IContextMenu2 失败: {e}");
            return ShellMenuResult::Failed;
        }
    };

    let menu_raw = unsafe { CreatePopupMenu().unwrap_or_default() };
    if menu_raw.is_invalid() {
        return ShellMenuResult::Failed;
    }
    // 保持 HMENU 与 host 存活至 InvokeCommand 结束后再析构。
    let _menu_guard = MenuGuard(menu_raw);

    unsafe {
        let _ = ctx2.QueryContextMenu(
            menu_raw,
            0,
            SHELL_CMD_FIRST,
            SHELL_CMD_LAST,
            query_menu_flags(),
        );
        // 统一隐藏原生「删除」防止绕过引用语义删磁盘文件；只读镜像额外隐藏剪切/重命名。
        hide_unsafe_shell_verbs(menu_raw, &ctx2, 0, opts.read_only);

        let sub = CreatePopupMenu().unwrap_or_default();
        if !sub.is_invalid() {
            if !opts.read_only {
                let remove_label = if paths.len() > 1 {
                    if opts.managed {
                        format!("移除选中的 {} 个引用", paths.len())
                    } else {
                        format!("移出选中的 {} 项", paths.len())
                    }
                } else if opts.managed {
                    "移除引用".to_string()
                } else {
                    "移出栅栏".to_string()
                };
                let _ = AppendMenuW(
                    sub,
                    MF_STRING,
                    CMD_REMOVE,
                    PCWSTR(wide(&remove_label).as_ptr()),
                );
                if paths.len() == 1 {
                    let _ =
                        AppendMenuW(sub, MF_STRING, CMD_RENAME, PCWSTR(wide("重命名").as_ptr()));
                }
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
            } else {
                let _ = AppendMenuW(
                    sub,
                    MF_STRING,
                    CMD_OPEN_CONSOLE,
                    PCWSTR(wide("打开控制中心").as_ptr()),
                );
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
            }
            let label = if opts.desktop_mode {
                "切换回栅栏桌面"
            } else {
                "切换到原始桌面"
            };
            let _ = AppendMenuW(
                sub,
                MF_STRING,
                CMD_TOGGLE_DESKTOP,
                PCWSTR(wide(label).as_ptr()),
            );
            if GetMenuItemCount(Some(menu_raw)) > 0 {
                let _ = AppendMenuW(menu_raw, MF_SEPARATOR, 0, PCWSTR::null());
            }
            let _ = AppendMenuW(
                menu_raw,
                MF_POPUP | MF_STRING,
                sub.0 as usize,
                PCWSTR(wide("Sylva").as_ptr()),
            );
        }
    }

    let cmd = track_on_host(menu_raw, host.hwnd(), sx, sy, &ctx2, ctx3);

    match cmd {
        CMD_REMOVE => ShellMenuResult::Remove,
        CMD_RENAME => ShellMenuResult::Rename,
        CMD_OPEN_CONSOLE => ShellMenuResult::OpenConsole,
        CMD_TOGGLE_DESKTOP => ShellMenuResult::ToggleDesktop,
        c if (SHELL_CMD_FIRST as usize..=SHELL_CMD_LAST as usize).contains(&c) => {
            let parent_dir = paths
                .first()
                .and_then(|p| std::path::Path::new(p).parent())
                .map(|p| p.to_string_lossy().into_owned());
            let invoke_owner = if !hwnd.is_invalid() {
                hwnd
            } else {
                host.hwnd()
            };
            invoke_shell_command(&ctx, invoke_owner, c, sx, sy, parent_dir.as_deref());
            ShellMenuResult::Invoked
        }
        _ => ShellMenuResult::Canceled,
    }
}

/// 统一执行 Shell 命令（使用 `CMINVOKECOMMANDINFOEX` 携带调用点坐标与工作目录）。
fn invoke_shell_command(
    ctx: &IContextMenu,
    hwnd: HWND,
    cmd_id: usize,
    sx: i32,
    sy: i32,
    directory: Option<&str>,
) {
    let offset = (cmd_id - SHELL_CMD_FIRST as usize) as isize;
    let dir_w = directory.map(wide);
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: CMIC_MASK_PTINVOKE | SEE_MASK_UNICODE,
        hwnd,
        lpVerb: PCSTR::from_raw(offset as *const u8),
        lpVerbW: PCWSTR::from_raw(offset as *const u16),
        lpParameters: PCSTR::null(),
        lpParametersW: PCWSTR::null(),
        lpDirectory: PCSTR::null(),
        lpDirectoryW: dir_w
            .as_ref()
            .map(|w| PCWSTR(w.as_ptr()))
            .unwrap_or_else(PCWSTR::null),
        nShow: SW_SHOWNORMAL.0,
        dwHotKey: 0,
        hIcon: HANDLE::default(),
        lpTitle: PCSTR::null(),
        lpTitleW: PCWSTR::null(),
        ptInvoke: POINT { x: sx, y: sy },
    };
    if let Err(e) = unsafe { ctx.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const _) }
    {
        tracing::warn!(cmd_id, offset, "Shell InvokeCommand 失败: {e}");
    }
}

/// 在已创建的宿主窗口上弹出菜单并转发 owner-draw 消息（不提前销毁 `host` 或 `menu`）。
fn track_on_host(
    menu: HMENU,
    host: HWND,
    sx: i32,
    sy: i32,
    ctx2: &IContextMenu2,
    ctx3: Option<IContextMenu3>,
) -> usize {
    MENU_CTX2.with(|c| *c.borrow_mut() = Some(ctx2.clone()));
    MENU_CTX3.with(|c| *c.borrow_mut() = ctx3);
    unsafe {
        let _ = SetForegroundWindow(host);
    }
    // 严禁传 TPM_NONOTIFY！TPM_NONOTIFY 会阻止 Windows 向宿主窗口发送 WM_INITMENUPOPUP，
    // 导致「新建」「发送到」「打开方式」等延迟填充的 Shell 子菜单无法展开（只剩占位项且调用报 E_FAIL）。
    let cmd = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            sx,
            sy,
            Some(0),
            host,
            None,
        )
        .0 as usize
    };
    unsafe {
        let _ = PostMessageW(Some(host), WM_NULL, WPARAM(0), LPARAM(0));
    }
    MENU_CTX2.with(|c| *c.borrow_mut() = None);
    MENU_CTX3.with(|c| *c.borrow_mut() = None);
    cmd
}

fn ensure_menu_host_class(hinst: HINSTANCE) -> bool {
    if MENU_CLASS_REGISTERED.get().is_some() {
        return true;
    }
    let class_name = wide(MENU_HOST_CLASS);
    let wc = WNDCLASSW {
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(menu_host_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: Default::default(),
        hCursor: Default::default(),
        hbrBackground: Default::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
    };
    let atom = unsafe { RegisterClassW(&wc) };
    if atom == 0 {
        tracing::warn!("注册菜单宿主窗口类失败");
        return false;
    }
    let _ = MENU_CLASS_REGISTERED.set(());
    true
}

/// 优先转发至 `IContextMenu3::HandleMenuMsg2`，不可用时退回 `IContextMenu2::HandleMenuMsg`，
/// 确保 Win10/11 的「新建」子菜单与 owner-draw 扩展项都能完整初始化与绘制。
unsafe extern "system" fn menu_host_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR | WM_MENUDRAG
            | WM_MENUCOMMAND | WM_MENURBUTTONUP => {
                let r = MENU_CTX3.with(|c| {
                    if let Some(ctx) = c.borrow().as_ref() {
                        let mut lr = LRESULT(0);
                        if ctx
                            .HandleMenuMsg2(msg, wparam, lparam, Some(&mut lr))
                            .is_ok()
                        {
                            return Some(lr);
                        }
                    }
                    None
                });
                if let Some(lr) = r {
                    return lr;
                }
                if matches!(
                    msg,
                    WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
                ) {
                    let handled = MENU_CTX2.with(|c| {
                        if let Some(ctx) = c.borrow().as_ref() {
                            ctx.HandleMenuMsg(msg, wparam, lparam).is_ok()
                        } else {
                            false
                        }
                    });
                    if handled {
                        return LRESULT(0);
                    }
                }
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hide_verb_blocks_delete_always_and_cut_rename_on_read_only() {
        assert!(should_hide_verb("delete", "删除(d)", false));
        assert!(should_hide_verb("", "delete", false));
        assert!(!should_hide_verb("cut", "剪切(t)", false));
        assert!(!should_hide_verb("rename", "重命名(m)", false));
        assert!(should_hide_verb("cut", "剪切(t)", true));
        assert!(should_hide_verb("rename", "重命名(m)", true));
        assert!(!should_hide_verb("copy", "复制(c)", true));
        assert!(!should_hide_verb("properties", "属性(r)", true));
    }
}
