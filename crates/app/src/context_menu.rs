//! 右键/托盘菜单：菜单构建、动作分发、剪贴板与文件选择。

use crate::*;

pub(crate) const MENU_ICON_OPEN: usize = 1;
const MENU_ICON_COPY: usize = 3;

/// “添加栅栏”菜单动作。
pub(crate) enum AddFenceAction {
    Blank,
    LinkedFolder,
    DesktopInbox,
}

const MENU_ADD_BLANK: usize = 8300;
const MENU_ADD_LINKED: usize = 8301;
const MENU_ADD_INBOX: usize = 8302;

/// 文件夹拖入空白栅栏时的选择。
pub(crate) enum DropFolderAction {
    FolderIcon,
    FolderPortal,
}

const MENU_DROP_FOLDER_ICON: usize = 8310;
const MENU_DROP_FOLDER_PORTAL: usize = 8311;
pub(crate) const MENU_ICON_REMOVE: usize = 2;
pub(crate) const MENU_PASTE: usize = 2500;
pub(crate) const MENU_DELETE_FENCE: usize = 5000;
pub(crate) const MENU_RENAME_FENCE: usize = 6000;
const MENU_CHANGE_FENCE_FOLDER: usize = 6101;
const MENU_DETACH_PORTAL: usize = 6102;
const MENU_MANAGE_FENCE: usize = 6104;
const MENU_SELECT_ALL: usize = 6105;
const MENU_TOGGLE_HIDDEN: usize = 6106;
const MENU_TOGGLE_FOLD: usize = 6108;
const MENU_OPEN_PORTAL_DIR: usize = 6109;
const MENU_SORT_NAME: usize = 6110;
const MENU_SORT_KIND: usize = 6111;
const MENU_SORT_TIME: usize = 6112;
const MENU_TOGGLE_HIDE_CLASSIFIED: usize = 6113;
const MENU_TOGGLE_AUTO_UNFOLD: usize = 6114;

/// 弹出纯 Sylva 菜单的统一封装：先置前台再弹出，结束后发 `WM_NULL` 确保点外部必收起。
fn track_popup(menu: HMENU, hwnd: HWND, sx: i32, sy: i32) -> usize {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            sx,
            sy,
            Some(0),
            hwnd,
            None,
        )
        .0 as usize;
        let _ = PostMessageW(
            Some(hwnd),
            windows::Win32::UI::WindowsAndMessaging::WM_NULL,
            WPARAM(0),
            LPARAM(0),
        );
        cmd
    }
}
pub(crate) fn handle_tray_menu(rt: &mut Runtime) {
    const MENU_TRAY_CONSOLE: usize = 8200;
    const MENU_TRAY_QUIT: usize = 8201;
    const MENU_TRAY_UNDO: usize = 8202;
    const MENU_TRAY_SNAPSHOT: usize = 8203;
    const MENU_TRAY_QUICK_HIDE: usize = 8204;
    const MENU_TRAY_AUTOSTART: usize = 8205;
    const MENU_TRAY_LOCK_FENCES: usize = 8206;
    let menu = popup_menu();
    if menu.is_invalid() {
        return;
    }
    unsafe {
        let s = wide("显示 Sylva 控制中心");
        let _ = AppendMenuW(menu, MF_STRING, MENU_TRAY_CONSOLE, PCWSTR(s.as_ptr()));
        let undo_flags = if crate::history::can_undo(rt) {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let s = wide("撤销上一步删除");
        let _ = AppendMenuW(menu, undo_flags, MENU_TRAY_UNDO, PCWSTR(s.as_ptr()));
        let s = wide("恢复上一份快照");
        let _ = AppendMenuW(menu, MF_STRING, MENU_TRAY_SNAPSHOT, PCWSTR(s.as_ptr()));
        let hide_hk = rt
            .desk
            .settings
            .hotkeys
            .spec(sylva_core::config::HotkeyAction::QuickHide);
        let hide_label = if rt.quick_hide {
            format!("显示所有栅栏（{hide_hk}）")
        } else {
            format!("隐藏所有栅栏（{hide_hk}）")
        };
        let s = wide(&hide_label);
        let _ = AppendMenuW(menu, MF_STRING, MENU_TRAY_QUICK_HIDE, PCWSTR(s.as_ptr()));
        let lock_flags = if rt.desk.settings.lock_fences {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let s = wide("锁定栅栏布局");
        let _ = AppendMenuW(menu, lock_flags, MENU_TRAY_LOCK_FENCES, PCWSTR(s.as_ptr()));
        let autostart_flags = if rt.desk.settings.autostart {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let s = wide("开机自启");
        let _ = AppendMenuW(
            menu,
            autostart_flags,
            MENU_TRAY_AUTOSTART,
            PCWSTR(s.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let s = wide("退出 Sylva");
        let _ = AppendMenuW(menu, MF_STRING, MENU_TRAY_QUIT, PCWSTR(s.as_ptr()));
    }
    let (sx, sy) = cursor_screen();
    let cmd = track_popup(menu, rt.hwnd, sx, sy);
    unsafe {
        let _ = DestroyMenu(menu);
    }
    match cmd {
        MENU_TRAY_UNDO => {
            crate::history::undo_last(rt);
        }
        MENU_TRAY_SNAPSHOT => {
            crate::snapshot::restore_latest(rt);
        }
        MENU_TRAY_QUICK_HIDE => {
            crate::toggle_quick_hide(rt);
        }
        MENU_TRAY_LOCK_FENCES => {
            rt.desk.settings.lock_fences = !rt.desk.settings.lock_fences;
            let _ = rt.store.save(&rt.desk);
            let msg = if rt.desk.settings.lock_fences {
                "已锁定栅栏布局（防止误拖/误缩放）"
            } else {
                "已解锁栅栏布局"
            };
            crate::show_toast(rt, msg, ToastAction::Info);
        }
        MENU_TRAY_AUTOSTART => {
            let enable = !rt.desk.settings.autostart;
            match crate::autostart::set_enabled(enable) {
                Ok(()) => {
                    rt.desk.settings.autostart = enable;
                    let _ = rt.store.save(&rt.desk);
                    tracing::info!(enable, "开机自启已更新");
                }
                Err(e) => {
                    tracing::warn!("开机自启设置失败: {e}");
                }
            }
        }
        MENU_TRAY_CONSOLE => {
            let open = !rt.desk.console_open;
            rt.desk.console_open = open;
            let _ = rt.store.save(&rt.desk);
            start_panel_tween(rt, if open { 1.0 } else { 0.0 });
        }
        MENU_TRAY_QUIT => unsafe {
            let _ = PostMessageW(Some(rt.hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0));
        },
        _ => {}
    }
}

/// 图标右键菜单动作。
pub(crate) enum IconMenuAction {
    Open,
    Remove,
}

/// 栅栏右键菜单动作（悬浮在栅栏标题/空白位置时仅显示此专属菜单）。
pub(crate) enum FenceMenuAction {
    Paste,
    ToggleFold,
    Rename,
    Sort(sylva_core::commands::SortBy),
    SelectAll,
    ToggleHideClassified,
    ToggleAutoUnfold,
    OpenPortalDir,
    ChangeFolder,
    DetachPortal,
    ManageInConsole,
    ToggleHidden,
    Delete,
}

/// 处理右键：
/// - 落在栅栏内图标上（含桌面收件箱、文件夹门户及多选）：弹出完整 Windows 原生文件右键菜单
///   （隐藏会真删磁盘文件的原生删除动词），并在分隔线末尾追加 1 项「Sylva」子菜单；
/// - 落在栅栏标题/空白位置：只弹出 Sylva 栅栏专属右键菜单。
pub(crate) fn handle_context_menu(
    rt: &mut Runtime,
    fence: usize,
    icon: Option<usize>,
    _pos: (f32, f32),
) {
    let (sx, sy) = cursor_screen();
    if let Some(ii) = icon {
        let key = (fence, ii);
        let multi = rt.selected.len() > 1 && rt.selected.contains(&key);
        if !multi {
            rt.selected = vec![key];
        }
        let read_only = rt
            .desk
            .fences
            .get(fence)
            .map(|f| f.kind.is_read_only())
            .unwrap_or(false)
            || (multi && selection_has_read_only(rt));
        let managed = rt
            .desk
            .fences
            .get(fence)
            .and_then(|f| f.icon_ids.get(ii))
            .and_then(|id| rt.desk.icons.get(id))
            .map(|ic| ic.is_collected())
            .unwrap_or(false);
        let targets: Vec<(usize, usize)> = if multi {
            rt.selected.clone()
        } else {
            vec![key]
        };
        let paths: Vec<String> = targets
            .iter()
            .filter_map(|&(f_idx, i_idx)| {
                rt.desk
                    .fences
                    .get(f_idx)
                    .and_then(|f| f.icon_ids.get(i_idx))
                    .and_then(|id| rt.desk.icons.get(id))
                    .and_then(|ic| ic.path.clone())
            })
            .collect();

        if !paths.is_empty() {
            let opts = shell_menu::IconMenuOptions {
                read_only,
                managed,
                desktop_mode: rt.desk.desktop_mode,
            };
            match shell_menu::show_items(&paths, rt.hwnd, sx, sy, opts) {
                shell_menu::ShellMenuResult::Remove => {
                    if multi {
                        remove_selected(rt);
                    } else {
                        remove_fence_icon(rt, fence, ii);
                    }
                    return;
                }
                shell_menu::ShellMenuResult::Rename => {
                    if !read_only && !multi {
                        start_inplace_rename(rt, EditTarget::Item { fence, icon: ii });
                    }
                    return;
                }
                shell_menu::ShellMenuResult::OpenConsole => {
                    rt.selected_fence = fence.min(rt.desk.fences.len().saturating_sub(1));
                    rt.console_page = ConsolePage::Fence;
                    rt.desk.console_open = true;
                    rt.detail_scroll = 0.0;
                    let _ = rt.store.save(&rt.desk);
                    crate::start_panel_tween(rt, 1.0);
                    return;
                }
                shell_menu::ShellMenuResult::ToggleDesktop => {
                    crate::toggle_desktop(rt);
                    return;
                }
                shell_menu::ShellMenuResult::Invoked => {
                    let mut pruned = false;
                    let vanished: Vec<String> = targets
                        .iter()
                        .filter_map(|&(f_idx, i_idx)| {
                            let id = rt
                                .desk
                                .fences
                                .get(f_idx)
                                .and_then(|f| f.icon_ids.get(i_idx))?;
                            let p = rt.desk.icons.get(id)?.path.as_deref()?;
                            (!std::path::Path::new(p).exists()).then(|| id.clone())
                        })
                        .collect();
                    for id in vanished {
                        remove_icon_entirely(rt, &id);
                        pruned = true;
                    }
                    if pruned {
                        let _ = rt.store.save(&rt.desk);
                    }
                    return;
                }
                shell_menu::ShellMenuResult::Canceled => return,
                shell_menu::ShellMenuResult::Failed => {
                    tracing::warn!(count = paths.len(), "Shell 右键菜单创建失败，退回简版菜单");
                }
            }
        }

        // 仅在无路径（虚拟项）或 Shell COM 异常时退回简版菜单。
        if read_only {
            match read_only_icon_context_menu(rt.hwnd, sx, sy) {
                Some(ReadOnlyMenuAction::Open) => open_selected(rt),
                Some(ReadOnlyMenuAction::Copy) => copy_selected(rt),
                None => {}
            }
        } else if multi {
            match multi_icon_context_menu(rt.hwnd, sx, sy, managed) {
                Some(MultiMenuAction::Open) => open_selected(rt),
                Some(MultiMenuAction::Copy) => copy_selected(rt),
                Some(MultiMenuAction::Remove) => remove_selected(rt),
                Some(MultiMenuAction::Delete) => delete_selected(rt),
                None => {}
            }
        } else {
            match icon_context_menu(rt.hwnd, sx, sy, managed) {
                Some(IconMenuAction::Open) => launch_fence_icon(rt, fence, ii),
                Some(IconMenuAction::Remove) => remove_fence_icon(rt, fence, ii),
                None => {}
            }
        }
    } else if let Some(action) = fence_context_menu(rt, fence, sx, sy) {
        match action {
            FenceMenuAction::Paste => {
                let paths = clipboard_file_paths();
                if !paths.is_empty() {
                    let before = rt.desk.clone();
                    let outcome = add_paths_to_fence(rt, fence, &paths);
                    if crate::persist::commit_or_rollback(rt, before, "粘贴到栅栏")
                        && !outcome.rejected.is_empty()
                    {
                        let text = if outcome.accepted.is_empty() {
                            format!("粘贴失败：{} 项", outcome.rejected.len())
                        } else {
                            format!(
                                "已粘贴 {} 项 · {} 项失败",
                                outcome.accepted.len(),
                                outcome.rejected.len()
                            )
                        };
                        crate::show_toast(rt, text, ToastAction::Info);
                    }
                } else {
                    tracing::info!("剪贴板中没有文件，跳过粘贴");
                }
            }
            FenceMenuAction::ToggleFold => {
                crate::toggle_fence_fold(rt, fence);
            }
            FenceMenuAction::Rename => {
                start_inplace_rename(rt, EditTarget::FenceTitle { fence });
            }
            FenceMenuAction::Sort(by) => {
                if let Some(fid) = rt.desk.fences.get(fence).map(|f| f.id) {
                    let before = rt.desk.clone();
                    if let Ok(true) = sylva_core::commands::sort_fence_icons(&mut rt.desk, fid, by)
                        && crate::persist::commit_or_rollback(rt, before, "栅栏排序")
                    {
                        crate::show_toast(rt, "已重新排序栅栏项目", ToastAction::Info);
                    }
                }
            }
            FenceMenuAction::SelectAll => {
                rt.selected = rt
                    .desk
                    .visible_icon_indices(fence)
                    .into_iter()
                    .map(|i| (fence, i))
                    .collect();
            }
            FenceMenuAction::ToggleHideClassified => {
                let before = rt.desk.clone();
                let mut enabled = None;
                if let Some(f) = rt.desk.fences.get_mut(fence)
                    && f.kind == FenceKind::DesktopInbox
                {
                    f.appearance.hide_classified = !f.appearance.hide_classified;
                    enabled = Some(f.appearance.hide_classified);
                }
                if let Some(on) = enabled
                    && crate::persist::commit_or_rollback(rt, before, "切换收件箱已归类过滤")
                {
                    rt.selected.clear();
                    rt.hover = None;
                    rt.grid_peek = None;
                    crate::reanchor_fences(rt);
                    let msg = if on {
                        let hidden = rt.desk.hidden_classified_count(fence);
                        if hidden > 0 {
                            format!("已隐藏 {} 项已在其他栅栏中的桌面图标", hidden)
                        } else {
                            "已开启：隐藏其他栅栏已有项".to_string()
                        }
                    } else {
                        "已关闭过滤：显示全部桌面图标".to_string()
                    };
                    crate::show_toast(rt, msg, ToastAction::Info);
                }
            }
            FenceMenuAction::ToggleAutoUnfold => {
                let before = rt.desk.clone();
                let mut on = None;
                if let Some(f) = rt.desk.fences.get_mut(fence) {
                    f.appearance.auto_unfold = !f.appearance.auto_unfold;
                    on = Some(f.appearance.auto_unfold);
                }
                if let Some(enabled) = on
                    && crate::persist::commit_or_rollback(rt, before, "切换悬停自动展开")
                {
                    let msg = if enabled {
                        "已开启：折叠态悬停标题自动展开"
                    } else {
                        "已关闭：折叠态悬停自动展开"
                    };
                    crate::show_toast(rt, msg, ToastAction::Info);
                }
            }
            FenceMenuAction::OpenPortalDir => {
                if let Some(dir) = rt
                    .desk
                    .fences
                    .get(fence)
                    .and_then(|f| f.storage_path.clone())
                {
                    crate::open_folder_in_explorer(&dir);
                }
            }
            FenceMenuAction::ChangeFolder => {
                if let Some(dir) = pick_folder(rt.hwnd) {
                    change_fence_storage(rt, fence, &dir);
                }
            }
            FenceMenuAction::DetachPortal => {
                if let Err(e) = crate::snapshot::snapshot_before(rt, "解除文件夹门户") {
                    tracing::warn!("解除门户前保存快照失败，取消操作: {e}");
                    return;
                }
                let before = rt.desk.clone();
                if let Some(f) = rt.desk.fences.get_mut(fence) {
                    let fid = f.id;
                    f.kind = FenceKind::Manual;
                    f.storage_path = None;
                    f.suppressed_paths.clear();
                    rt.portal_unavailable.remove(&fid);
                }
                crate::persist::commit_or_rollback(rt, before, "解除文件夹门户");
                crate::restart_watchers(rt);
            }
            FenceMenuAction::ManageInConsole => {
                rt.selected_fence = fence;
                rt.console_page = ConsolePage::Fence;
                rt.desk.console_open = true;
                rt.detail_scroll = 0.0;
                let _ = rt.store.save(&rt.desk);
                crate::start_panel_tween(rt, 1.0);
            }
            FenceMenuAction::ToggleHidden => {
                if let Some(f) = rt.desk.fences.get_mut(fence) {
                    f.appearance.hidden = !f.appearance.hidden;
                }
                let _ = rt.store.save(&rt.desk);
            }
            FenceMenuAction::Delete => {
                crate::delete_fence_at(rt, fence);
            }
        }
    }
}

/// 只读图标菜单动作：打开 / 复制（只读镜像只能复制出去）。
pub(crate) enum ReadOnlyMenuAction {
    Open,
    Copy,
}

/// 只读镜像（收件箱 / 文件夹门户）图标菜单：打开 / 复制。
pub(crate) fn read_only_icon_context_menu(
    hwnd: HWND,
    sx: i32,
    sy: i32,
) -> Option<ReadOnlyMenuAction> {
    let menu = popup_menu();
    if menu.is_invalid() {
        return None;
    }
    unsafe {
        let s = wide("打开");
        let _ = AppendMenuW(menu, MF_STRING, MENU_ICON_OPEN, PCWSTR(s.as_ptr()));
        let c = wide("复制");
        let _ = AppendMenuW(menu, MF_STRING, MENU_ICON_COPY, PCWSTR(c.as_ptr()));
    }
    let cmd = track_popup(menu, hwnd, sx, sy);
    unsafe {
        let _ = DestroyMenu(menu);
    }
    match cmd {
        MENU_ICON_OPEN => Some(ReadOnlyMenuAction::Open),
        MENU_ICON_COPY => Some(ReadOnlyMenuAction::Copy),
        _ => None,
    }
}

/// 图标右键菜单（简版回退）：打开 / 移出栅栏（Sylva 管理项不提供移出，见 `handle_context_menu`）。
pub(crate) fn icon_context_menu(
    hwnd: HWND,
    sx: i32,
    sy: i32,
    managed: bool,
) -> Option<IconMenuAction> {
    let menu = popup_menu();
    if menu.is_invalid() {
        return None;
    }
    unsafe {
        let s = wide("打开");
        let _ = AppendMenuW(menu, MF_STRING, MENU_ICON_OPEN, PCWSTR(s.as_ptr()));
        if !managed {
            let s2 = wide("移出栅栏");
            let _ = AppendMenuW(menu, MF_STRING, MENU_ICON_REMOVE, PCWSTR(s2.as_ptr()));
        }
    }
    let cmd = track_popup(menu, hwnd, sx, sy);
    unsafe {
        let _ = DestroyMenu(menu);
    }
    match cmd {
        MENU_ICON_OPEN => Some(IconMenuAction::Open),
        MENU_ICON_REMOVE => Some(IconMenuAction::Remove),
        _ => None,
    }
}

/// 多选集合的右键菜单动作。
pub(crate) enum MultiMenuAction {
    Open,
    Copy,
    Remove,
    Delete,
}

/// 多选右键菜单：打开全部 / 复制 / 移出栅栏 / 删除。返回选中的动作。
/// `managed`（右键项为 Sylva 管理项，见 `handle_context_menu`）：移出与「删除」等价，
/// 跳过「移出栅栏」，只留 打开/复制/删除。
pub(crate) fn multi_icon_context_menu(
    hwnd: HWND,
    sx: i32,
    sy: i32,
    managed: bool,
) -> Option<MultiMenuAction> {
    const M_OPEN: usize = 1;
    const M_COPY: usize = 2;
    const M_REMOVE: usize = 3;
    const M_DELETE: usize = 4;
    let menu = popup_menu();
    if menu.is_invalid() {
        return None;
    }
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, M_OPEN, PCWSTR(wide("打开").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, M_COPY, PCWSTR(wide("复制").as_ptr()));
        if !managed {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, M_REMOVE, PCWSTR(wide("移出栅栏").as_ptr()));
        }
        let _ = AppendMenuW(menu, MF_STRING, M_DELETE, PCWSTR(wide("删除").as_ptr()));
    }
    let cmd = track_popup(menu, hwnd, sx, sy);
    unsafe {
        let _ = DestroyMenu(menu);
    }
    match cmd {
        M_OPEN => Some(MultiMenuAction::Open),
        M_COPY => Some(MultiMenuAction::Copy),
        M_REMOVE => Some(MultiMenuAction::Remove),
        M_DELETE => Some(MultiMenuAction::Delete),
        _ => None,
    }
}

/// 把一组路径写入剪贴板（CF_HDROP，与资源管理器「复制」同一格式）。
pub(crate) fn set_clipboard_paths(paths: &[String]) {
    // DROPFILES 头（20 字节）：pFiles 偏移 + 坐标 + 标志；随后每个路径 UTF-16LE + \0，
    // 列表以额外 \0 结束（末路径的 \0 + 结尾 \0 = 双 \0 终止）。
    let header = 20usize;
    let bytes_len: usize = header
        + paths
            .iter()
            .map(|p| p.encode_utf16().count() * 2 + 2)
            .sum::<usize>()
        + 2;
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, bytes_len) {
            let ptr = GlobalLock(hglobal);
            if !ptr.is_null() {
                let buf = std::slice::from_raw_parts_mut(ptr as *mut u8, bytes_len);
                buf.fill(0);
                // DROPFILES 头（20 字节）：pFiles=偏移20、pt 坐标、fNC、fWide
                buf[0..4].copy_from_slice(&(header as u32).to_le_bytes());
                buf[16..20].copy_from_slice(&1u32.to_le_bytes()); // fWide = TRUE（UTF-16）
                let mut off = header;
                for p in paths {
                    for u in p.encode_utf16() {
                        let bytes = u.to_le_bytes();
                        buf[off] = bytes[0];
                        buf[off + 1] = bytes[1];
                        off += 2;
                    }
                    off += 2; // 路径结尾 \0
                }
                let _ = GlobalUnlock(hglobal);
                if SetClipboardData(CF_HDROP, Some(HANDLE(hglobal.0))).is_err() {
                    let _ = windows::Win32::Foundation::GlobalFree(Some(hglobal));
                }
            } else {
                let _ = windows::Win32::Foundation::GlobalFree(Some(hglobal));
            }
        }
        let _ = CloseClipboard();
    }
}

/// 选择单个文件夹（新建栅栏/更改门户目录时用）：弹出系统文件夹选择对话框，返回选中路径。
pub(crate) fn pick_folder(owner: HWND) -> Option<String> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = PCWSTR(wide("选择栅栏链接的文件夹").as_ptr());
        dialog.SetTitle(title).ok()?;
        let opts = FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM;
        dialog.SetOptions(opts).ok()?;
        if dialog.Show(Some(owner)).is_err() {
            return None;
        }
        let item: IShellItem = dialog.GetResult().ok()?;
        let name: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let res = name.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
        res
    }
}

/// 导出布局配置：弹出系统「另存为」对话框（默认 `sylva-backup.json`）。
pub(crate) fn pick_export_json(owner: HWND) -> Option<String> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileSaveDialog, IFileSaveDialog};
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = wide("导出 Sylva 布局配置");
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let name = wide("sylva-backup.json");
        let _ = dialog.SetFileName(PCWSTR(name.as_ptr()));
        let ext = wide("json");
        let _ = dialog.SetDefaultExtension(PCWSTR(ext.as_ptr()));
        let fname = wide("Sylva 配置文件 (*.json)");
        let fspec = wide("*.json");
        let filters = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(fname.as_ptr()),
            pszSpec: PCWSTR(fspec.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetOptions(FOS_FORCEFILESYSTEM);
        if dialog.Show(Some(owner)).is_err() {
            return None;
        }
        let item: IShellItem = dialog.GetResult().ok()?;
        let out: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let res = out.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(out.0 as *const core::ffi::c_void));
        res
    }
}

/// 导入布局配置：弹出系统「打开文件」对话框（过滤 `*.json`）。
pub(crate) fn pick_import_json(owner: HWND) -> Option<String> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = wide("导入 Sylva 布局配置");
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let fname = wide("Sylva 配置文件 (*.json)");
        let fspec = wide("*.json");
        let filters = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(fname.as_ptr()),
            pszSpec: PCWSTR(fspec.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetOptions(FOS_FORCEFILESYSTEM);
        if dialog.Show(Some(owner)).is_err() {
            return None;
        }
        let item: IShellItem = dialog.GetResult().ok()?;
        let out: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let res = out.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(out.0 as *const core::ffi::c_void));
        res
    }
}

/// 栅栏专属右键菜单（仅在悬浮于栅栏标题/空白位置右键时弹出，不混入系统桌面项）：
/// 分组：① 当前栅栏操作（粘贴/折叠/重命名/排序/全选）② 门户与管理 ③ 危险区（收件箱隐藏）。
pub(crate) fn fence_context_menu(
    rt: &mut Runtime,
    fence: usize,
    sx: i32,
    sy: i32,
) -> Option<FenceMenuAction> {
    let hwnd = rt.hwnd;
    let f = rt.desk.fences.get(fence)?;
    let kind = f.kind;
    let hidden = f.appearance.hidden;
    let hide_classified = f.appearance.hide_classified;
    let auto_unfold = f.appearance.auto_unfold;
    let folded = f.state == FenceState::Folded;
    let foldable = f.appearance.layout != FenceLayout::Sidebar && f.appearance.show_title;
    let has_items = !rt.desk.visible_icon_indices(fence).is_empty();
    let has_clip_files = !kind.is_read_only() && !clipboard_file_paths().is_empty();

    let main = popup_menu();
    if main.is_invalid() {
        return None;
    }
    unsafe {
        // 1. 当前栅栏操作
        if !kind.is_read_only() {
            let flags = if has_clip_files {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            let s = wide("粘贴文件");
            let _ = AppendMenuW(main, flags, MENU_PASTE, PCWSTR(s.as_ptr()));
        }
        if foldable {
            let s = wide(if folded {
                "展开此栅栏"
            } else {
                "折叠此栅栏"
            });
            let _ = AppendMenuW(main, MF_STRING, MENU_TOGGLE_FOLD, PCWSTR(s.as_ptr()));
            let au_flags = if auto_unfold {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let s = wide("折叠时悬停自动展开");
            let _ = AppendMenuW(main, au_flags, MENU_TOGGLE_AUTO_UNFOLD, PCWSTR(s.as_ptr()));
        }
        let s = wide("重命名栅栏");
        let _ = AppendMenuW(main, MF_STRING, MENU_RENAME_FENCE, PCWSTR(s.as_ptr()));
        if !kind.is_read_only() && has_items {
            let sort_sub = popup_menu();
            if !sort_sub.is_invalid() {
                let _ = AppendMenuW(
                    sort_sub,
                    MF_STRING,
                    MENU_SORT_NAME,
                    PCWSTR(wide("按名称").as_ptr()),
                );
                let _ = AppendMenuW(
                    sort_sub,
                    MF_STRING,
                    MENU_SORT_KIND,
                    PCWSTR(wide("按类型").as_ptr()),
                );
                let _ = AppendMenuW(
                    sort_sub,
                    MF_STRING,
                    MENU_SORT_TIME,
                    PCWSTR(wide("按修改时间").as_ptr()),
                );
                let _ = AppendMenuW(
                    main,
                    windows::Win32::UI::WindowsAndMessaging::MF_POPUP | MF_STRING,
                    sort_sub.0 as usize,
                    PCWSTR(wide("排序").as_ptr()),
                );
            }
        }
        let sel_flags = if has_items {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let s = wide("选择全部项目");
        let _ = AppendMenuW(main, sel_flags, MENU_SELECT_ALL, PCWSTR(s.as_ptr()));

        // 2. 门户与管理
        let _ = AppendMenuW(main, MF_SEPARATOR, 0, PCWSTR::null());
        if kind == FenceKind::DesktopInbox {
            let hc_flags = if hide_classified {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let s = wide("隐藏其他栅栏已有项");
            let _ = AppendMenuW(
                main,
                hc_flags,
                MENU_TOGGLE_HIDE_CLASSIFIED,
                PCWSTR(s.as_ptr()),
            );
            let _ = AppendMenuW(main, MF_SEPARATOR, 0, PCWSTR::null());
        }
        if kind == FenceKind::FolderPortal {
            let s = wide("打开所在文件夹");
            let _ = AppendMenuW(main, MF_STRING, MENU_OPEN_PORTAL_DIR, PCWSTR(s.as_ptr()));
            let s = wide("更改链接文件夹…");
            let _ = AppendMenuW(
                main,
                MF_STRING,
                MENU_CHANGE_FENCE_FOLDER,
                PCWSTR(s.as_ptr()),
            );
            let s = wide("解除门户（转为普通栅栏）");
            let _ = AppendMenuW(main, MF_STRING, MENU_DETACH_PORTAL, PCWSTR(s.as_ptr()));
            let _ = AppendMenuW(main, MF_SEPARATOR, 0, PCWSTR::null());
        }
        let s = wide("在控制中心管理此栅栏");
        let _ = AppendMenuW(main, MF_STRING, MENU_MANAGE_FENCE, PCWSTR(s.as_ptr()));
        let s = wide(if hidden {
            "显示此栅栏"
        } else {
            "隐藏此栅栏"
        });
        let _ = AppendMenuW(main, MF_STRING, MENU_TOGGLE_HIDDEN, PCWSTR(s.as_ptr()));

        // 3. 危险区（桌面收件箱为系统桌面镜像，不显示无效的删除项）
        if kind != FenceKind::DesktopInbox {
            let _ = AppendMenuW(main, MF_SEPARATOR, 0, PCWSTR::null());
            let s = wide("删除栅栏");
            let _ = AppendMenuW(main, MF_STRING, MENU_DELETE_FENCE, PCWSTR(s.as_ptr()));
        }
    }
    let cmd = track_popup(main, hwnd, sx, sy);
    unsafe {
        let _ = DestroyMenu(main);
    }
    match cmd {
        MENU_PASTE => Some(FenceMenuAction::Paste),
        MENU_TOGGLE_FOLD => Some(FenceMenuAction::ToggleFold),
        MENU_RENAME_FENCE => Some(FenceMenuAction::Rename),
        MENU_SORT_NAME => Some(FenceMenuAction::Sort(sylva_core::commands::SortBy::Name)),
        MENU_SORT_KIND => Some(FenceMenuAction::Sort(sylva_core::commands::SortBy::Kind)),
        MENU_SORT_TIME => Some(FenceMenuAction::Sort(
            sylva_core::commands::SortBy::ModifiedDesc,
        )),
        MENU_SELECT_ALL => Some(FenceMenuAction::SelectAll),
        MENU_TOGGLE_HIDE_CLASSIFIED => Some(FenceMenuAction::ToggleHideClassified),
        MENU_TOGGLE_AUTO_UNFOLD => Some(FenceMenuAction::ToggleAutoUnfold),
        MENU_OPEN_PORTAL_DIR => Some(FenceMenuAction::OpenPortalDir),
        MENU_CHANGE_FENCE_FOLDER => Some(FenceMenuAction::ChangeFolder),
        MENU_DETACH_PORTAL => Some(FenceMenuAction::DetachPortal),
        MENU_MANAGE_FENCE => Some(FenceMenuAction::ManageInConsole),
        MENU_TOGGLE_HIDDEN => Some(FenceMenuAction::ToggleHidden),
        MENU_DELETE_FENCE => Some(FenceMenuAction::Delete),
        _ => None,
    }
}

/// 文件夹拖入空白栅栏后的选择菜单。
pub(crate) fn drop_folder_menu(hwnd: HWND) -> Option<DropFolderAction> {
    let menu = popup_menu();
    if menu.is_invalid() {
        return None;
    }
    unsafe {
        let s = wide("添加为文件夹图标");
        let _ = AppendMenuW(menu, MF_STRING, MENU_DROP_FOLDER_ICON, PCWSTR(s.as_ptr()));
        let s = wide("链接为文件夹门户（只读镜像）");
        let _ = AppendMenuW(menu, MF_STRING, MENU_DROP_FOLDER_PORTAL, PCWSTR(s.as_ptr()));
    }
    let (sx, sy) = crate::cursor_screen();
    let cmd = track_popup(menu, hwnd, sx, sy);
    unsafe {
        let _ = DestroyMenu(menu);
    }
    match cmd {
        MENU_DROP_FOLDER_ICON => Some(DropFolderAction::FolderIcon),
        MENU_DROP_FOLDER_PORTAL => Some(DropFolderAction::FolderPortal),
        _ => None,
    }
}

/// “添加栅栏”菜单：空白栅栏 / 链接文件夹。
pub(crate) fn add_fence_menu(hwnd: HWND) -> Option<AddFenceAction> {
    let menu = popup_menu();
    if menu.is_invalid() {
        return None;
    }
    unsafe {
        let s = wide("空白栅栏");
        let _ = AppendMenuW(menu, MF_STRING, MENU_ADD_BLANK, PCWSTR(s.as_ptr()));
        let s = wide("链接文件夹…");
        let _ = AppendMenuW(menu, MF_STRING, MENU_ADD_LINKED, PCWSTR(s.as_ptr()));
        let s = wide("桌面收件箱");
        let _ = AppendMenuW(menu, MF_STRING, MENU_ADD_INBOX, PCWSTR(s.as_ptr()));
    }
    let (sx, sy) = crate::cursor_screen();
    let cmd = track_popup(menu, hwnd, sx, sy);
    unsafe {
        let _ = DestroyMenu(menu);
    }
    match cmd {
        MENU_ADD_BLANK => Some(AddFenceAction::Blank),
        MENU_ADD_LINKED => Some(AddFenceAction::LinkedFolder),
        MENU_ADD_INBOX => Some(AddFenceAction::DesktopInbox),
        _ => None,
    }
}

/// 创建一个弹出菜单句柄（失败返回无效句柄，后续用 `is_invalid` 判空）。
pub(crate) fn popup_menu() -> HMENU {
    unsafe { CreatePopupMenu().unwrap_or_default() }
}

/// 把字符串转成 UTF-16（含结尾 NUL），供 Win32 宽字符 API 使用。
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
