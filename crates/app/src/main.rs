//! Sylva —— 桌面栅栏整理器入口。
//!
// 发布版不弹终端窗口（双击直接运行，关掉启动它的 cmd 不影响本进程）；
// 调试版保留控制台便于看日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//!
//! 启动流程：
//! 1. 进程 DPI 感知 + COM 初始化 + 日志；
//! 2. 壳层接管：探测层级，隐藏真实图标（只隐藏 `SysListView32`，不碰其他窗口树，WE 共存）；
//! 3. GPU 上下文 + overlay 窗口 + 合成器；
//! 4. 枚举真实桌面图标，提取全部图标位图；首次运行创建演示栅栏布局；
//! 5. 按主题网格排布多栅栏并呈现；设置命中模型（`SetWindowRgn` 把窗口区域裁剪为
//!    栅栏并集，区域外点击穿透到桌面——修复全屏死区）；
//! 6. 进入消息循环：标题栏拖动栅栏、右下角缩放（高度自适应内容）、双击图标打开，
//!    变更实时重绘并持久化；Ctrl+C / Ctrl+Shift+F10 恢复真实图标并干净退出。

mod anim;
mod autostart;
mod console_ui;
mod context_menu;
mod editing;
mod file_ops;
mod guard;
mod history;
mod logging;
mod memory;
mod persist;
mod scene;
mod shell_menu;
mod snapshot;
mod store;
mod watchdog;

pub(crate) use std::cell::RefCell;
pub(crate) use std::collections::HashMap;
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::rc::Rc;
pub(crate) use std::sync::OnceLock;
pub(crate) use std::time::Instant;

pub(crate) use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT, WPARAM,
};
pub(crate) use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
pub(crate) use windows::Win32::System::Console::{
    CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
};
pub(crate) use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
pub(crate) use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
pub(crate) use windows::Win32::System::Ole::OleInitialize;
pub(crate) use windows::Win32::System::Threading::CreateMutexW;
pub(crate) use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
pub(crate) use windows::Win32::UI::Input::Ime::{
    CFS_POINT, COMPOSITIONFORM, ImmGetContext, ImmReleaseContext, ImmSetCompositionWindow,
};
pub(crate) use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT,
    VK_UP,
};
pub(crate) use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETSTATE, ABM_GETTASKBARPOS, ABS_AUTOHIDE,
    APPBARDATA, DragQueryFileW, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, HDROP,
    IFileOpenDialog, IShellItem, SHAppBarMessage, SIGDN_FILESYSPATH,
};
pub(crate) use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, FindWindowW, GetCursorPos, GetSystemMetrics, HMENU,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, PostMessageW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWORKAREA,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetProcessDPIAware, SystemParametersInfoW, TPM_NONOTIFY,
    TPM_RETURNCMD, TrackPopupMenu,
};
pub(crate) use windows::core::{BOOL, PCWSTR, PWSTR};

pub(crate) use sylva_core::config::AppSettings;
pub(crate) use sylva_core::drag::{DropEffect, DropOutcome, DropRejectReason, DropRejection};
pub(crate) use sylva_core::magnet::{
    FreeSides, SNAP_DIST, alignment_guides, settle_move, settle_resize, snap_move, snap_resize,
};
pub(crate) use sylva_core::model::{
    Desk, Fence, FenceAppearance, FenceKind, FenceLayout, FenceState, FenceStyle, HoverEffect,
    Icon, Rect, SidebarPosition, Vec2,
};
pub(crate) use sylva_core::storage::DeskStore;
pub(crate) use sylva_core::sync::SyncDiff;
pub(crate) use sylva_render::{
    CLASS_NAME, Compositor, ConsoleHit, ConsolePage, ConsoleZone, FenceHit, GRIP_SIZE, GuideLine,
    HitModel, IconHit, ListColumns, OverlayEvent, OverlayWindow, RectF, RenderDevice, ResizeZone,
    Scene, SceneConsole, SceneEdit, SceneFence, SceneHud, SceneIcon, SceneToast, Theme, ToastHit,
    WM_APP_QUIT, WM_SYLVA_DESKTOP_CHANGED, WM_SYLVA_INJECT, WM_SYLVA_OPEN_CONSOLE,
    run_message_loop,
};
pub(crate) use sylva_shell::desktop_watch::DesktopWatcher;
pub(crate) use sylva_shell::icons::IconData;
pub(crate) use sylva_shell::items::DesktopItem;
pub(crate) use sylva_shell::takeover::DesktopHierarchy;

use crate::anim::*;
use crate::context_menu::*;
use crate::editing::*;
use crate::file_ops::*;
use crate::history::{capture_fence, capture_items, record, undo_last};
use crate::persist::commit_or_rollback;
use crate::scene::*;
use sylva_core::commands::{self, ClassifyMode};
use sylva_core::history::UndoAction;

/// 栅栏最小宽度（缩放下限，物理像素）。
pub(crate) const MIN_FENCE_W: f32 = 200.0;

/// 栅栏最小高度（缩放下限，物理像素）。
pub(crate) const MIN_FENCE_H: f32 = 60.0;

/// 栅栏之间的最小间距（物理像素）= 全局设置 × DPI。
fn fence_gap(rt: &Runtime) -> f32 {
    rt.desk.settings.fence_gap * rt.theme.scale
}

/// 桌面安全区（物理像素）= 全局设置 × DPI。
fn desktop_inset(rt: &Runtime) -> f32 {
    rt.desk.settings.desktop_inset * rt.theme.scale
}

/// 图标提取边长（物理像素）。取高于所有渲染尺寸的值（最大图标 64、名称关闭时
/// 80、列表 20），渲染时向下采样才清晰；若按渲染尺寸提取再放大，高 DPI 下发糊。
pub(crate) const ICON_EXTRACT_SIZE: u32 = 96;

// 右键菜单项 ID（分段避免冲突）。

// ---- 控制中心布局常量（DIP，× scale 变物理像素）----
/// 控制台面板最小宽/高（缩放钳制，避免缩到无法交互）。
pub(crate) const CONSOLE_MIN_W: f32 = 540.0;
pub(crate) const CONSOLE_MIN_H: f32 = 360.0;
/// 控制台与屏幕右/上边距（未拖动时的默认摆放位置）。
pub(crate) const CONSOLE_MARGIN: f32 = 24.0;
/// 栅栏管理页：左侧导航每行高度。
pub(crate) const CONSOLE_FENCE_ROW_H: f32 = 36.0;
/// 背景色调预设（标签, RGB 0..1）：菜单项顺序即此处顺序（+1 起）。
pub(crate) const TINT_PRESETS: &[(&str, [f32; 3])] = &[
    ("蓝", [0.32, 0.55, 0.95]),
    ("青", [0.30, 0.80, 0.85]),
    ("绿", [0.40, 0.75, 0.45]),
    ("黄", [0.95, 0.85, 0.40]),
    ("橙", [0.98, 0.62, 0.30]),
    ("红", [0.92, 0.35, 0.35]),
    ("紫", [0.66, 0.45, 0.90]),
    ("白", [0.92, 0.93, 0.96]),
    ("灰", [0.56, 0.58, 0.62]),
];

/// RAII：隐藏的真实图标在退出（含错误路径）时无条件恢复。
/// 反冲突约束的兜底——任何退出路径都不能让桌面图标永久消失。
///
/// 同时启动独立恢复守卫进程，覆盖 TerminateProcess / 强杀这类 Drop 不会执行的路径：
/// 主进程崩溃后守卫会重新探测桌面层级并显示真实图标（见 guard.rs）。
struct IconGuard {
    hierarchy: DesktopHierarchy,
    marker: guard::RecoveryMarker,
    guard: Option<guard::GuardHandle>,
}

impl IconGuard {
    fn new(hierarchy: DesktopHierarchy, data_dir: &std::path::Path) -> Self {
        let marker = guard::RecoveryMarker::new(data_dir);
        let guard = if hierarchy.list_view.is_some() {
            guard::start_guard(data_dir)
        } else {
            None
        };
        if hierarchy.list_view.is_some()
            && let Err(e) = marker.begin()
        {
            tracing::warn!("写入崩溃恢复标记失败（下次启动兜底恢复将不可用）: {e}");
        }
        let hidden = hierarchy.hide_icons();
        if !hidden {
            if hierarchy.list_view.is_some() {
                tracing::warn!(
                    "隐藏真实桌面图标未生效（可能受 Windows UIPI 权限隔离限制：Explorer 权限高于 Sylva）"
                );
            }
            // 没有成功隐藏真实图标视图：不需要恢复守卫。
            marker.clear();
        }
        Self {
            hierarchy,
            marker,
            guard,
        }
    }
}

impl Drop for IconGuard {
    fn drop(&mut self) {
        self.hierarchy.restore_icons();
        self.marker.clear();
        if let Some(g) = self.guard.take() {
            g.shutdown();
        }
    }
}

/// Ctrl+C 通知主循环退出的 overlay 窗口句柄（仅信号，不做窗口访问）。
static OVERLAY_HWND: OnceLock<usize> = OnceLock::new();

/// App 运行时：领域模型 + 渲染 + 持久化的组合根。
///
/// 由 `OverlayEvent` 回调持有（`Rc<RefCell>`），事件在主线程 wnd_proc 中同步处理，
/// 无跨线程竞争。
pub(crate) struct Runtime {
    pub(crate) desk: Desk,
    pub(crate) items: Vec<DesktopItem>,
    /// item id → items 下标（双击打开时反查）。
    pub(crate) item_index: HashMap<String, usize>,
    /// item id → 已上传的位图 id。
    pub(crate) bitmap_ids: HashMap<String, u64>,
    /// 单调递增位图 ID 分配器（永不复用已删除项 ID，防止 GPU IconStore 纹理碰撞）。
    pub(crate) next_bitmap_id: u64,
    pub(crate) compositor: Compositor,
    pub(crate) theme: Theme,
    pub(crate) vw: f32,
    pub(crate) vh: f32,
    /// overlay 窗口在屏幕上的位置 = 虚拟屏原点（客户端 (0,0) = 虚拟 (0,0)）。
    /// 多屏时副屏在左/上可为负；主显示器工作区（`SPI_GETWORKAREA` 为屏幕坐标）
    /// 转虚拟坐标需减去它。显示拓扑变化时随 `DisplayChange` 更新。
    pub(crate) origin: (f32, f32),
    pub(crate) store: Box<dyn DeskStore>,
    /// 当前悬停的图标（栅栏下标, 图标下标）；None = 无悬停。
    pub(crate) hover: Option<(usize, usize)>,
    /// 最近一次光标位置（虚拟屏幕物理坐标）；侧边栏 Dock 放大据此连续计算。
    pub(crate) cursor: Option<(f32, f32)>,
    /// 当前选中的图标集合（框选 / Ctrl 单击多选 / Shift 连选，如资源管理器）。空 = 无选中。
    pub(crate) selected: Vec<(usize, usize)>,
    /// Shift+单击连选锚点（所属栅栏下标, model 图标下标）。
    pub(crate) select_anchor: Option<(usize, usize)>,
    /// 框选橡皮筋矩形（所属栅栏下标 + 物理像素矩形）；None = 未在框选。
    pub(crate) select_band: Option<(usize, RectF)>,
    /// overlay 窗口句柄（右键菜单 owner / 就地编辑框父窗口）。
    pub(crate) hwnd: HWND,
    /// 当前激活的 D2D 内联文本编辑（None = 无编辑；键盘/IME 事件直达）。
    pub(crate) edit: Option<InlineEdit>,
    /// 上次 WM_CHAR 的高位代理（emoji 等增补平面字符由两个 WM_CHAR 组成）。
    pub(crate) edit_high: Option<u16>,
    /// 控制台面板动画状态（`AnimTick` 推进；idle 时停止定时器保持 0% CPU）。
    pub(crate) console_anim: ConsoleAnim,
    /// 当前连续动画批次开始时间；超过安全上限强制停止，防止状态机卡死持续重绘。
    pub(crate) anim_started: Option<Instant>,
    /// 桌面切换时栅栏整体淡出/淡入补间（None = 无动画，按 `desk.desktop_mode` 取最终值）。
    pub(crate) desktop_fade: Option<PanelTween>,
    /// 栅栏管理页当前选中的栅栏下标。
    pub(crate) selected_fence: usize,
    /// 控制中心当前标签页。
    pub(crate) console_page: ConsolePage,
    /// 当前悬停的控制台控件（绘制高亮反馈用）。
    pub(crate) console_hover: Option<ConsoleZone>,
    /// 栅栏管理页列表滚动偏移（物理像素）。
    pub(crate) fence_scroll: f32,
    /// 右侧栅栏设置页滚动偏移/最大值（物理像素）。
    pub(crate) detail_scroll: f32,
    pub(crate) detail_scroll_max: f32,
    /// 各栅栏最近一次实际渲染高度（物理像素，`build_scene` 每帧回写）。
    /// 自动高度栅栏 `bounds.h == 0`，碰撞检测/夹屏需要真实高度入算；下标与 `fences` 对齐。
    pub(crate) last_layout_h: Vec<f32>,
    /// 栅栏拖动/缩放补间（多个栅栏可同时动；结束自动移除）。
    pub(crate) fence_tweens: Vec<FenceTween>,
    /// 图标悬停放大补间（一次只有一个悬停图标）。
    pub(crate) icon_hover: Option<IconHoverAnim>,
    /// 桌面层级（保留句柄副本；「切换桌面」时反复隐藏/恢复真实图标）。
    pub(crate) hierarchy: DesktopHierarchy,
    /// overlay 窗口原始指针（动画定时器的启停需要访问它；与进程存活期一致）。
    pub(crate) overlay_ptr: *mut OverlayWindow,
    /// 本次事件中新添加图标的位图（`handle_event` 末尾随场景一起上传）。
    pub(crate) pending_uploads: Vec<(u64, IconData)>,
    /// 最近一次用户交互时间（空闲时修剪工作集用；后台 `SyncLibrary` 不计）。
    pub(crate) last_activity: std::time::Instant,
    /// 最近一次工作集修剪时间（限频：空闲时最多每 60s 一次）。
    pub(crate) last_trim: std::time::Instant,
    /// 侧边栏图标拖动排序状态：Some((fence_idx, icon_idx, cursor_x, cursor_y))。
    pub(crate) sidebar_reorder: Option<(usize, usize, f32, f32)>,
    /// 拖动排序时的图标顺序（fence_idx → Vec<usize>），由 build_scene 每帧计算。
    pub(crate) reorder_slot_order: std::collections::HashMap<usize, Vec<usize>>,
    /// 当前帧各图标渲染位置（fence_idx → Vec<(x, y)>），每帧更新，用于 lerp 动画。
    pub(crate) current_icon_positions: std::collections::HashMap<usize, Vec<(f32, f32)>>,
    /// OLE 拖放目标（单 overlay 注册一次；Drop 时自动撤销）。
    pub(crate) drop_target: Option<sylva_shell::drag::DropHandle>,
    /// 当前拖放悬停目标与效果（绘制高亮；DragLeave/Drop 后清除）。
    pub(crate) drop_hover: Option<(usize, DropEffect)>,
    /// 正在 OLE 拖出的图标（fence_idx, icon_idx）；原位降透明度显示。
    pub(crate) dragging_icon: Option<(usize, usize)>,
    /// Quick hide：只隐藏本应用视觉，不持久化，重启默认显示。
    pub(crate) quick_hide: bool,
    /// 拖动/缩放中的对齐参考线（虚拟屏幕坐标；空闲时为空）。
    pub(crate) guides: Vec<GuideLine>,
    /// 拖动/缩放中的尺寸徽标（空闲时 None）。
    pub(crate) hud: Option<SceneHud>,
    /// 栅栏内拖拽排序预览：(栅栏, 原下标, 插入槽, 光标 x, 光标 y)。
    pub(crate) grid_reorder: Option<(usize, usize, usize, f32, f32)>,
    /// 展开溢出格的栅栏下标（点击九宫格缩略图后显示全部图标）。
    pub(crate) grid_peek: Option<usize>,
    /// 控制中心左侧栅栏列表的可视矩形与滚动范围（上一帧场景回写，滚轮判定用）。
    pub(crate) console_list_view: Option<RectF>,
    pub(crate) fence_scroll_max: f32,
    /// 正在拖动/缩放的栅栏下标（绘制抬升用；FenceDragEnd 清除）。
    pub(crate) active_drag_fence: Option<usize>,
    /// 底部撤销 toast；None = 不显示。3s 后由 overlay 定时器清除。
    pub(crate) toast: Option<Toast>,
    /// 桌面目录变动监听（事件驱动收件箱同步）；None = 监听不可用，退回 4s 轮询。
    pub(crate) desktop_watcher: Option<DesktopWatcher>,
    /// 周期同步是否已在后台执行（避免 4s 定时器叠加线程）。
    pub(crate) sync_inflight: bool,
    /// 当前后台同步开始时间（超时兜底，防止消息被模态循环丢弃后永久 inflight）。
    pub(crate) sync_started: Option<Instant>,
    /// 后台同步代次：防止超时后新旧线程竞态乱序应用。
    pub(crate) sync_gen: u64,
    /// 当前目录不可用的门户栅栏 ID 集合（渲染与控制中心据此显示“目录不可用”提示）。
    pub(crate) portal_unavailable: std::collections::HashSet<u64>,
    /// 上一次光标所在的栅栏下标（用于 CursorMove 降噪，仅在进出栅栏时重绘滚动条）。
    pub(crate) last_hovered_fence: Option<usize>,
    /// 折叠/展开视觉高度补间（一次一个栅栏）。
    pub(crate) fold_anim: Option<FoldAnim>,
    /// 控制中心二次确认删除态：Some(fence_id) 表示正在确认删除该栅栏。
    pub(crate) confirm_delete_fence: Option<u64>,
    /// 控制中心栅栏头卡标题矩形（用于面板内就地重命名）。
    pub(crate) console_rename_rect: Option<RectF>,
    /// 应用数据目录（exe 同级 data/，供诊断页一键打开）。
    pub(crate) data_dir: PathBuf,
    /// 当前因“折叠悬停自动展开”而临时展开的栅栏下标。
    pub(crate) peek_unfold: Option<usize>,
    /// 待触发的悬停展开/卷回动作 `(fence_idx, true=展开 / false=卷回)`。
    pub(crate) peek_pending: Option<(usize, bool)>,
    /// 顶部浮层搜索条当前查询串（None = 未开启搜索）。
    pub(crate) search_query: Option<String>,
    /// 搜索条 IME 正在组合中的预编辑串。
    pub(crate) search_comp: String,
    /// 全局搜索下拉结果列表当前键盘选中下标。
    pub(crate) search_selected: usize,
    /// 全局搜索下拉结果列表当前鼠标悬停下标。
    pub(crate) search_hover: Option<usize>,
    /// 最近一次生效的显示器拓扑签名（用于拔插屏幕前先保存旧拓扑布局）。
    pub(crate) last_topology_sig: String,
    /// 控制中心快捷键页正在录制的全局热键动作。
    pub(crate) recording_hotkey: Option<sylva_core::config::HotkeyAction>,
    /// 注册失败（与系统/其他软件冲突）的全局热键 ID 集合。
    pub(crate) hotkey_conflicts: std::collections::HashSet<i32>,
}

impl Runtime {
    /// 分配一个全局唯一的 GPU 位图 ID。
    pub(crate) fn alloc_bitmap_id(&mut self) -> u64 {
        let id = self.next_bitmap_id;
        self.next_bitmap_id = self.next_bitmap_id.saturating_add(1);
        id
    }

    /// 保持 `last_layout_h` 长度与 `desk.fences` 一致（增删栅栏后调用）。
    pub(crate) fn sync_layout_h_len(&mut self) {
        self.last_layout_h.resize(self.desk.fences.len(), 0.0);
    }
}

/// Watchdog RAII 守卫：确保 `handle_event` 的任何早退路径都自动回到 `IDLE`，
/// 防止 `ENTER` 阶段泄漏造成 `data/logs/hang.log` 误报 `STALL`。
struct WatchdogIdleGuard;

impl Drop for WatchdogIdleGuard {
    fn drop(&mut self) {
        watchdog::idle();
    }
}

/// 模态弹窗/菜单/拖拽守卫：进入模态前切 `MODAL`，离开自动恢复 `HANDLE`。
pub(crate) struct WatchdogModalGuard;

impl WatchdogModalGuard {
    pub(crate) fn enter() -> Self {
        watchdog::phase(watchdog::MODAL);
        Self
    }
}

impl Drop for WatchdogModalGuard {
    fn drop(&mut self) {
        watchdog::phase(watchdog::HANDLE);
    }
}

/// 底部轻量反馈（撤销/结果摘要）。
#[derive(Debug, Clone)]
pub(crate) struct Toast {
    pub(crate) text: String,
    pub(crate) action: ToastAction,
    pub(crate) until: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastAction {
    Undo,
    Info,
    DismissOnboarding,
}

// 事件处理器再入守卫：`handle_event` 打开模态菜单/属性页（`TrackPopupMenu`、Shell 动词
// 的对话框）期间，嵌套消息循环会派发定时器、悬停、注入等其它事件再入回调。外层仍持有
// `Runtime` 可变借用，再入必然 RefCell 借用冲突崩溃；守卫置位后，再入回调直接丢弃事件。
// `ReentryGuard` 在回调结束时（含 panic）自动复位，避免标志位残留卡死后续事件。
thread_local! {
    static HANDLING: RefCell<bool> = const { RefCell::new(false) };
}

struct ReentryGuard;

impl Drop for ReentryGuard {
    fn drop(&mut self) {
        HANDLING.with(|h| *h.borrow_mut() = false);
    }
}

fn main() {
    // 恢复守卫模式：同二进制的隐藏子进程，不进入 GUI/单实例初始化。
    // 必须在创建单实例 mutex 之前分流，否则守卫会被误判为“重复启动”。
    if let Some(parent_pid) = guard::guard_mode() {
        guard::run(parent_pid);
        return;
    }

    // 单实例锁：防止重复启动导致多个全屏 overlay 叠层拦截输入（历史故障根因）。
    // 互斥名不带命名空间前缀 = 当前登录会话命名空间，无需管理员特权。
    // 句柄 `_mutex` 保持到 main 退出（进程生命周期），期间重复启动会立即在此退出。
    let name: Vec<u16> = "Sylva.Desktop.Fences"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let _mutex = match unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) } {
        Ok(h) => h,
        Err(e) => {
            eprintln!("单实例互斥创建失败: {e}");
            return;
        }
    };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // 已有实例运行时重复启动 exe：唤醒已有实例并直接打开控制中心，避免用户误以为程序无响应。
        let cls: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if let Ok(existing) = unsafe { FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) }
            && !existing.is_invalid()
        {
            unsafe {
                let _ = PostMessageW(Some(existing), WM_SYLVA_OPEN_CONSOLE, WPARAM(0), LPARAM(0));
            }
        }
        eprintln!("Sylva 已在运行，已唤醒已有实例打开控制中心");
        return;
    }

    // 全部使用物理像素，必须声明进程 DPI 感知。
    // 首选 Per-Monitor v2：窗口按真实物理像素渲染，DWM 不再对整窗位图缩放
    // （消除高缩放下「整窗发糊 + 拖拽/动画重采样与合成竞争 → 闪烁」），
    // 并支持 WM_DPICHANGED 实时重排。旧系统不支持时回退系统感知。
    unsafe {
        let pmv2 = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if pmv2.is_err() {
            // Win8.1/部分环境不支持 PerMonitorV2：降级为系统感知（GetDpiForSystem 仍可用）。
            let _ = SetProcessDPIAware();
        }
    }
    // COM：图标枚举/提取需要（APARTMENTTHREADED）
    let _com = sylva_shell::com::init();
    // OLE 剪贴板：Shell 右键菜单的复制/剪切/粘贴依赖 OleInitialize
    // （IContextMenu::InvokeCommand 内部调用 OleSetClipboard，未初始化 OLE 时静默失败）
    let _ole = unsafe { OleInitialize(None) };

    // 数据目录：exe 同级的 data 文件夹（与安装器约定一致——安装器在 <安装目录>/data 创建
    // 空目录，卸载时随安装目录一并删除；不再用 %APPDATA%，否则卸载不保留数据也清不掉）。
    let data_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("data");
    // 从旧位置（%APPDATA%\Sylva）迁移：旧版数据不在 exe 同级时搬过来，一次完成。
    if !data_dir.join("desk.json").exists()
        && let Ok(appdata) = std::env::var("APPDATA")
    {
        let old_dir = PathBuf::from(appdata).join("Sylva");
        if old_dir.join("desk.json").exists() {
            let _ = std::fs::create_dir_all(&data_dir);
            // 逐文件迁移（跨卷 rename 会失败，fallback 到 copy）
            for entry in std::fs::read_dir(&old_dir).into_iter().flatten().flatten() {
                let src = entry.path();
                let dst = data_dir.join(entry.file_name());
                if std::fs::rename(&src, &dst).is_err() {
                    let _ = std::fs::copy(&src, &dst);
                    let _ = std::fs::remove_file(&src);
                }
            }
            tracing::info!(
                "已从 {} 迁移数据到 {}",
                old_dir.display(),
                data_dir.display()
            );
        }
    }

    // 界面线程卡死看门狗：早于任何窗口/COM 代码启动，卡住时能落盘。
    watchdog::init(&data_dir);
    let _guard = match logging::init(&data_dir.join("logs")) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("日志初始化失败: {e}");
            return;
        }
    };
    // Release 版无控制台窗口，捕获未处理 panic 写入日志，避免无声退出难以排查。
    std::panic::set_hook(Box::new(|info| {
        tracing::error!("未捕获 panic: {info}");
    }));

    if let Err(e) = run(&data_dir) {
        tracing::error!("启动失败: {e:?}");
    }
}

fn run(data_dir: &std::path::Path) -> sylva_core::Result<()> {
    // M0 桌面状态：加载/校验/回写，确保配置目录就绪。
    // 存储后端由 `store::open` 选择（当前 JSON，后续 redb），加载结果已归一化。
    let store = store::open(data_dir);
    // 主配置损坏时回退最近快照（需求 §3.4 / backlog P0-03）；快照与主配置分离存储，
    // 因此 desk.json 解析失败 / redb 主表损坏时仍可能读出快照。
    let mut desk = match store.load() {
        Ok(Some(desk)) => desk,
        Ok(None) => match snapshot::latest(store.as_ref()) {
            Ok(Some(snapshot)) => {
                tracing::warn!(reason = %snapshot.reason, "主配置为空，回退最近快照");
                store.save(&snapshot.desk)?;
                snapshot.desk
            }
            Ok(None) => Desk::new(AppSettings::default()),
            Err(e) => {
                tracing::warn!("读取快照失败: {e}");
                Desk::new(AppSettings::default())
            }
        },
        Err(e) => {
            tracing::error!("主配置加载失败，尝试最近快照: {e}");
            match snapshot::latest(store.as_ref()) {
                Ok(Some(snapshot)) => {
                    tracing::warn!(reason = %snapshot.reason, "已回退最近快照并写回主配置");
                    store.save(&snapshot.desk)?;
                    snapshot.desk
                }
                Ok(None) => return Err(e),
                Err(snapshot_err) => {
                    return Err(sylva_core::CoreError::Storage(format!(
                        "主配置加载失败（{e}），快照读取也失败（{snapshot_err}）"
                    )));
                }
            }
        }
    };
    // 开机自启对账：安装器写入的 Run 项在首次启动时采纳为设置，已勾选则对齐当前 exe。
    if autostart::reconcile(&mut desk.settings) {
        let _ = store.save(&desk);
    }
    tracing::info!(
        fences = desk.fences.len(),
        icons = desk.icons.len(),
        "桌面状态已加载"
    );

    // 1) 壳层接管：探测层级并隐藏真实图标（反冲突约束：不重挂/不销毁他人窗口）。
    //    守卫确保后续任何失败都会恢复图标。
    let hierarchy = sylva_shell::takeover::probe()
        .ok_or_else(|| sylva_core::CoreError::Shell("未找到桌面根窗口 Progman".into()))?;
    // 上次异常退出（崩溃/强杀）可能留下隐藏的 SysListView32：先恢复再启动本次会话。
    let recovery = guard::RecoveryMarker::new(data_dir);
    if recovery.recover_if_needed(&hierarchy) {
        tracing::warn!("检测到上次异常退出，已先恢复真实桌面图标");
    }
    let _guard = IconGuard::new(hierarchy, data_dir);

    // 2) GPU 上下文 + overlay + 合成器
    let device = RenderDevice::new()
        .map_err(|e| sylva_core::CoreError::Render(format!("RenderDevice: {e}")))?;
    let overlay = OverlayWindow::create(hierarchy.overlay_parent())
        .map_err(|e| sylva_core::CoreError::Render(format!("OverlayWindow: {e}")))?;
    let (vw, vh) = (overlay.width, overlay.height);
    tracing::info!(vw, vh, "overlay 覆盖虚拟屏幕");

    // OLE 拖放目标：整个 overlay 注册一次，按 App 同步的栅栏矩形分发。
    let drop_target = sylva_shell::drag::register(overlay.hwnd)
        .map_err(|e| sylva_core::CoreError::Shell(format!("注册拖放目标失败: {e}")))?;
    let drop_hwnd = overlay.hwnd;
    drop_target.set_callback(Box::new(move |event| {
        use sylva_shell::drag::DropEvent;
        match event {
            DropEvent::Enter { fence, effect } | DropEvent::Over { fence, effect } => {
                if let Some(fence) = fence {
                    post_overlay_event(
                        drop_hwnd,
                        OverlayEvent::DragHover {
                            fence: Some(fence),
                            effect,
                        },
                    );
                    effect
                } else {
                    post_overlay_event(drop_hwnd, OverlayEvent::DragLeave);
                    DropEffect::None
                }
            }
            DropEvent::Leave => {
                post_overlay_event(drop_hwnd, OverlayEvent::DragLeave);
                DropEffect::None
            }
            DropEvent::Drop { fence, outcome } => {
                let Some(fence) = fence else {
                    post_overlay_event(drop_hwnd, OverlayEvent::DragLeave);
                    return DropEffect::None;
                };
                if outcome.accepted.is_empty() && outcome.rejected.is_empty() {
                    post_overlay_event(drop_hwnd, OverlayEvent::DragLeave);
                    return DropEffect::None;
                }
                let effect = if outcome.accepted.is_empty() {
                    DropEffect::None
                } else {
                    outcome.effect
                };
                post_overlay_event(
                    drop_hwnd,
                    OverlayEvent::FilesDropped {
                        fence,
                        paths: outcome.accepted,
                        rejected: outcome.rejected,
                        effect,
                    },
                );
                effect
            }
        }
    }));

    // 主题字号按 DPI 放大：渲染层把渲染目标固定为 96 DPI（1 DIP = 1 物理像素），
    // 布局/字号全部走物理像素，200% 缩放下图标与文字才会以像素级分辨率渲染（清晰）。
    // 图标位图也按物理尺寸提取（见 ICON_EXTRACT_SIZE），不再把小图放大导致发糊。
    // 注意：所有 DIP 度量必须**一起**缩放（字号、图标、间距、内边距、列宽、控制台），
    // 只放大文字不放大行距/间距正是「行列间重叠」的根因。
    let mut theme = base_theme_for_desk(&desk);
    // Per-Monitor v2 下用 overlay 所在显示器的 DPI（系统感知回退则同 GetDpiForSystem）。
    // overlay 已在上一步创建，hwnd 可用。
    let dpi = unsafe { GetDpiForWindow(overlay.hwnd) };
    let (primary_w, primary_h) = primary_screen_size();
    let dpi_scale = theme_scale_for(dpi, primary_w as u32, primary_h as u32);
    apply_theme_scale(&mut theme, dpi_scale);
    tracing::info!(dpi, scale = dpi_scale, "主题按 DPI + 屏幕尺寸缩放");
    // 侧边栏栅栏启动归一化：旧数据可能存了超屏/离屏 bounds（图标多时曾按内容全高
    // 计算导致 top 为负），重新停靠到屏幕内。折叠按钮已移除，历史折叠状态强制展开。
    let mut dock_reanchor = 0;
    for f in desk.fences.iter_mut() {
        if f.appearance.layout == FenceLayout::Sidebar {
            if f.sidebar_collapsed {
                f.sidebar_collapsed = false;
                dock_reanchor += 1;
            }
            let wa = work_area_rect(overlay.x as f32, overlay.y as f32, vw as f32, vh as f32)
                .inset(desk.settings.desktop_inset * theme.scale);
            let b = sidebar_dock_rect(theme.scale, f, &wa);
            // 夹在桌面安全区内（扣除任务栏与桌面留白边距），与普通栅栏保持一致边距
            let b = clamp_sidebar_work_rect(b, wa, f.appearance.sidebar_pos);
            if f.bounds != b {
                f.bounds = b;
                dock_reanchor += 1;
            }
        }
    }
    if dock_reanchor > 0 {
        tracing::info!(dock_reanchor, "侧边栏栅栏边界已重新停靠到屏幕内");
        let _ = store.save(&desk);
    }
    let compositor = Compositor::new(device, overlay.hwnd, theme.clone())
        .map_err(|e| sylva_core::CoreError::Render(format!("Compositor: {e}")))?;

    // 3) 枚举真实桌面图标（IShellFolder 枚举，不依赖 DefView）
    let mut items = sylva_shell::items::enumerate_desktop_items()
        .map_err(|e| sylva_core::CoreError::Shell(e.to_string()))?;
    tracing::info!(count = items.len(), "桌面图标枚举完成");

    // 4) 首次运行：无栅栏布局时按稳定顺序创建演示栅栏并持久化。
    //    之后布局由用户拖动/缩放决定，栅栏是显式成员列表（无自动分类）。
    seed_fences(&mut desk, &items, &theme);
    // 旧数据可能只有“桌面”链接栅栏：升级为唯一桌面收件箱。
    if ensure_desktop_inbox(&mut desk, shell_desktop_path().as_deref()) {
        let _ = store.save(&desk);
    }
    store.save(&desk)?;

    // 5) 图标元数据补齐 + 添加项恢复：
    //    - 枚举项：登记 path/详情（added=false），缺失的补进 desk.icons；
    //    - 上次拖入/粘贴的项（desk.icons 里带 path 但不在枚举中）：从路径重建
    //      DesktopItem 追加进 items 池，重启后仍能显示图标、双击打开。
    for it in &items {
        let ic = desk.icons.entry(it.id.clone()).or_insert_with(|| {
            let mut i = Icon::new(it.id.clone(), it.display_name.clone(), it.kind);
            i.path = it.path.clone();
            i
        });
        ic.path = it.path.clone();
        ic.mark_desktop();
        if let Some(p) = it.path.as_deref() {
            file_ops::enrich_icon_from_path(ic, p);
        }
    }
    let mut item_index: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .map(|(i, it)| (it.id.clone(), i))
        .collect();
    let mut restored = 0usize;
    for (id, ic) in &desk.icons {
        if item_index.contains_key(id) {
            continue;
        }
        if let Some(path) = ic.path.as_deref()
            && let Ok(dt) = sylva_shell::items::item_from_path(path)
        {
            item_index.insert(dt.id.clone(), items.len());
            items.push(dt);
            restored += 1;
        }
    }
    if restored > 0 {
        tracing::info!(restored, "恢复上次添加的图标");
    }

    // 图标索引 + 位图映射 + 首次上传数据（正式版放后台加载线程）
    let mut bitmap_ids = HashMap::new();
    let mut uploads = Vec::new();
    for (i, item) in items.iter().enumerate() {
        match sylva_shell::icons::extract_icon(item, ICON_EXTRACT_SIZE) {
            Ok(data) => {
                bitmap_ids.insert(item.id.clone(), i as u64);
                uploads.push((i as u64, data));
            }
            Err(e) => tracing::warn!(name = %item.display_name, "图标提取失败: {e}"),
        }
    }
    tracing::info!(loaded = uploads.len(), "图标位图提取完成");

    tracing::info!(icons = items.len(), "开始提取图标位图（初始化阶段）");
    memory::report("图标提取前");

    // 手动运行 exe（非开机自启参数）时直接打开控制中心，方便用户立即可见并配置；
    // 开机自启传 `--autostart` 时保持静默驻留。
    let is_autostart = std::env::args().any(|a| a == "--autostart");
    if !is_autostart {
        desk.console_open = true;
    }
    // 5) 初始场景 + 呈现 + 命中模型
    // 读取控制台开关（供动画器初始面板进度）——先取值再构造 Runtime，避免字段求值移动冲突。
    let console_open = desk.console_open;
    let overlay_ptr = &overlay as *const OverlayWindow as *mut OverlayWindow;
    // 上次退出时若处于「原始桌面」模式：恢复真实图标（IconGuard 刚隐藏过），
    // 栅栏保持隐藏（fence_alpha 取 0，不播放动画）。
    if desk.desktop_mode {
        hierarchy.restore_icons();
    }
    // 真实高度缓冲：与栅栏一一对应，`build_scene` 每帧回写（移动 desk 前取长度）。
    let last_layout_h = vec![0.0; desk.fences.len()];
    let next_bitmap_id = items.len() as u64;
    let mut rt = Runtime {
        desk,
        items,
        item_index,
        bitmap_ids,
        next_bitmap_id,
        compositor,
        theme: theme.clone(),
        vw: vw as f32,
        vh: vh as f32,
        origin: (overlay.x as f32, overlay.y as f32),
        store,
        hover: None,
        cursor: None,
        selected: Vec::new(),
        select_anchor: None,
        select_band: None,
        hwnd: overlay.hwnd,
        edit: None,
        edit_high: None,
        console_anim: ConsoleAnim::new(console_open),
        anim_started: None,
        desktop_fade: None,
        selected_fence: 0,
        console_page: ConsolePage::System,
        console_hover: None,
        fence_scroll: 0.0,
        detail_scroll: 0.0,
        detail_scroll_max: 0.0,
        last_layout_h,
        fence_tweens: Vec::new(),
        icon_hover: None,
        hierarchy,
        overlay_ptr,
        pending_uploads: Vec::new(),
        last_activity: std::time::Instant::now(),
        last_trim: std::time::Instant::now(),
        sidebar_reorder: None,
        reorder_slot_order: std::collections::HashMap::new(),
        current_icon_positions: std::collections::HashMap::new(),
        drop_target: Some(drop_target),
        drop_hover: None,
        dragging_icon: None,
        quick_hide: false,
        guides: Vec::new(),
        hud: None,
        grid_reorder: None,
        grid_peek: None,
        console_list_view: None,
        fence_scroll_max: 0.0,
        active_drag_fence: None,
        toast: None,
        desktop_watcher: None,
        sync_inflight: false,
        sync_started: None,
        sync_gen: 0,
        portal_unavailable: std::collections::HashSet::new(),
        last_hovered_fence: None,
        fold_anim: None,
        confirm_delete_fence: None,
        console_rename_rect: None,
        data_dir: data_dir.to_path_buf(),
        peek_unfold: None,
        peek_pending: None,
        search_query: None,
        search_comp: String::new(),
        search_selected: 0,
        search_hover: None,
        last_topology_sig: String::new(),
        recording_hotkey: None,
        hotkey_conflicts: std::collections::HashSet::new(),
    };
    // 桌面 + 文件夹门户目录变动监听（事件驱动）。失败只告警，4s SyncLibrary 继续兜底。
    restart_watchers(&mut rt);
    if rt.desktop_watcher.is_none() {
        tracing::warn!("桌面图标变动监听启动失败，使用 4s SyncLibrary 轮询兜底");
    }
    // 原始桌面模式/Quick hide 时不要劫持 Explorer 的桌面右键；栅栏模式才启用。
    unsafe {
        (*rt.overlay_ptr).set_desktop_menu_enabled(true);
        (*rt.overlay_ptr).set_double_click_hide_enabled(
            !rt.desk.desktop_mode && rt.desk.settings.double_click_hide,
        );
    }
    apply_hotkeys(&mut rt);
    // 启动先归一化布局：旧版本/异常退出可能留下越界 bounds（栅栏左侧被屏幕裁掉）。
    // 再做一次同步；若同步改变了图标数，侧边栏 bounds 需要按新内容重算。
    let mut layout_changed = reanchor_fences(&mut rt);
    if reconcile_fences(&mut rt) {
        layout_changed = true;
        // 链接文件夹同步后图标数变了，侧边栏 bounds 需要重新计算（reanchor 时是空的）
        reanchor_fences(&mut rt);
    }
    let init_sig = current_topology_signature(&rt);
    rt.last_topology_sig = init_sig.clone();
    if rt.desk.restore_monitor_layout(&init_sig) {
        layout_changed = true;
        reanchor_fences(&mut rt);
    } else if !rt.desk.monitor_layouts.contains_key(&init_sig) {
        rt.desk.record_monitor_layout(&init_sig);
        layout_changed = true;
    }
    if layout_changed {
        let _ = rt.store.save(&rt.desk);
    }
    if overlay.is_degraded() {
        rt.toast = Some(Toast {
            text: "桌面接管受权限隔离限制 (0x80070005)：Explorer 权限高于 Sylva，请右键「以管理员身份运行」"
                .to_string(),
            until: Instant::now() + std::time::Duration::from_secs(12),
            action: ToastAction::Info,
        });
    } else if !rt.desk.settings.onboarding_dismissed {
        rt.toast = Some(Toast {
            text: "Sylva 仅引用不移动磁盘文件 · 右键桌面空白新建栅栏或切回原桌面 · 双击标题折叠"
                .to_string(),
            until: Instant::now() + std::time::Duration::from_secs(86400),
            action: ToastAction::DismissOnboarding,
        });
    }
    // 高度策略：`bounds.h == 0` 表示未手动缩放，按内容自适应（增删应用自动长高）。
    // 不在此冻结高度——用户拖边缘/角缩放后才落为具体值。
    let mut scene = build_scene(&mut rt, Instant::now());
    // 启动重叠消解：真实高度已由上面首帧 layout 写入 `last_layout_h`（自动高度栅栏
    // 的 0 高此时可换算成真实可见高度）。历史布局若存在重叠（朋友机「两个栅栏突然
    // 重叠」即由此而来）→ 推离并持久化，随后重排一帧供首帧呈现使用。
    if resolve_overlaps(&mut rt) {
        tracing::info!("启动重叠消解：存在重叠栅栏，已推离并保存");
        let _ = rt.store.save(&rt.desk);
        scene = build_scene(&mut rt, Instant::now());
    }
    // 首帧上传：图标位图（新增项的位图在 build_scene 内推入 pending_uploads）
    let mut upload_refs: Vec<(u64, &sylva_shell::icons::IconData)> =
        uploads.iter().map(|(id, d)| (*id, d)).collect();
    upload_refs.extend(rt.pending_uploads.iter().map(|(id, d)| (*id, d)));
    rt.compositor
        .present(&scene, &upload_refs)
        .map_err(|e| sylva_core::CoreError::Render(e.to_string()))?;
    let model = hit_model_from(&rt.theme, &scene, &rt.desk);
    memory::report("首帧呈现后");
    // Shell 右键菜单预热：**默认关闭**（`SYLVA_PRIME_SHELL=1` 可恢复）。
    //
    // 预热会把 Shell 上下文菜单扩展（网盘/压缩/云同步等）在本进程里加载并初始化。
    // 这些扩展不是线程安全的：在后台线程创建 `IContextMenu` 后，其 STA 对象可能与
    // 主线程的 Shell 调用互相等待，表现为整窗「未响应」（Event Log: AppHangB1,
    // 退出码 0xCFFFFFFF），UI 线程卡在 Shell/COM 调用里。
    //
    // 现在改为按需预热：右键时 `shell_menu::show` 会先 `ensure_primed`，等待期间
    // 泵送消息（窗口保持响应），代价只是**每个文件类型的第一次右键稍慢**。
    if std::env::var_os("SYLVA_PRIME_SHELL").is_some() {
        let paths: Vec<String> = rt
            .desk
            .icons
            .values()
            .filter_map(|ic| ic.path.clone())
            .collect();
        shell_menu::prime_startup(&paths);
        shell_menu::prime_desktop_startup();
        tracing::info!(
            types = paths.len(),
            "Shell 菜单预热已启用（SYLVA_PRIME_SHELL）"
        );
    }
    // 启动期一次性分配已就绪：把不再活跃的内存页换出工作集（D3D/场景构建等），
    // 降低常驻内存。GPU 侧资源由驱动管理不受影响，用到时自动换回。
    memory::trim();
    memory::report("工作集修剪后");

    // 6) 事件回路：App 处理交互 → 重绘 → 返回新命中模型（overlay 据此更新区域）
    sync_drop_target(&rt, &model);
    let runtime = Rc::new(RefCell::new(rt));
    let runtime2 = runtime.clone();
    overlay.set_event_handler(Box::new(move |ev| {
        // 模态菜单 / 属性页 / Shell 动词执行期间，嵌套消息循环会派发定时器、悬停、
        // 注入等其它事件再入本回调。此时外层 `handle_event` 仍持有 `Runtime` 的可变
        // 借用，再入必然 RefCell 借用冲突崩溃——一律丢弃再入事件，保持当前命中模型。
        if HANDLING.with(|h| h.replace(true)) {
            return None;
        }
        let _reentry = ReentryGuard;
        // edition 2024 会先析构尾表达式中的 RefMut 临时值、再析构局部变量。
        // 这里显式绑定借用，固定析构顺序（先释放借用，再复位再入标志）。
        let mut rt = runtime2.borrow_mut();
        handle_event(&mut rt, ev)
    }));
    overlay.set_model(model);

    // 7) Ctrl+C：通知消息循环干净退出（图标由 _guard 在返回时恢复）
    let _ = OVERLAY_HWND.set(overlay.hwnd.0 as usize);
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
    }

    // 测试钩子：设置 SYLVA_AUTOSTOP_MS 后到点自动干净退出（CI/自动验证用）。
    if let Some(ms) = std::env::var("SYLVA_AUTOSTOP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        let hwnd = overlay.hwnd.0 as usize; // HWND 非 Send，转 usize 跨线程
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut core::ffi::c_void)),
                    WM_APP_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
        tracing::info!(ms, "SYLVA_AUTOSTOP_MS 已设置，到点自动退出");
    }

    // 所有启动初始化（COM 枚举、图标提取、首帧呈现）已全部完成，即将进入消息循环：
    // 此时再安装 WH_MOUSE_LL 钩子，避免启动耗时触发 Windows LowLevelHooksTimeout 静默摘钩。
    overlay.install_desktop_hook();

    tracing::info!(
        "Sylva 已就绪：拖边缘/角缩放、标题栏拖动、双击打开、文件拖入/粘贴添加；Ctrl+Shift+T 控制中心，Ctrl+Shift+H 快速隐藏，Ctrl+Shift+F 搜索，Ctrl+Shift+F10 退出"
    );
    run_message_loop();

    memory::report("退出前");
    tracing::info!("已退出");
    Ok(())
}

/// Ctrl+C / 关闭终端 / 注销 / 关机：恢复桌面图标并通知主循环退出。
unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> BOOL {
    unsafe {
        match ctrl_type {
            CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
                // 信号线程不能访问 Runtime，但可以直接探测当前桌面并显示真实图标。
                let restored = sylva_shell::takeover::restore_desktop_icons();
                tracing::warn!(restored, "注销/关机信号：已恢复真实桌面图标");
            }
            _ => {
                if let Some(hwnd) = OVERLAY_HWND.get() {
                    let _ = PostMessageW(
                        Some(HWND(*hwnd as *mut core::ffi::c_void)),
                        WM_APP_QUIT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        BOOL(1) // 已处理，阻止默认终止行为（让主循环干净退出）
    }
}

/// 栅栏用于碰撞/夹屏的真实矩形：自动高度（`bounds.h <= 0`）时用最近一次布局
/// 渲染高度。视觉矩形 = 模型矩形（拖拽已无补间），碰撞检测与实际可见区域一致。
fn fence_collision_rect(rt: &Runtime, i: usize) -> Rect {
    let f = &rt.desk.fences[i];
    Rect::new(f.bounds.x, f.bounds.y, f.bounds.w, fence_height(rt, i))
}

/// 除 `skip` 外其它栅栏的碰撞矩形（真实高度入算——自动高度栅栏不再以 0 高漏检，
/// 两个栅栏叠加到同一个自动高度栅栏上就是旧版「栅栏重叠」的根因之一）。
fn other_bounds(rt: &Runtime, skip: usize) -> Vec<Rect> {
    (0..rt.desk.fences.len())
        // 隐藏的栅栏不占位：不可见的东西不该挡住拖动/新建/对齐。
        .filter(|&i| i != skip && !rt.desk.fences[i].appearance.hidden)
        .map(|i| fence_collision_rect(rt, i))
        .collect()
}

/// 启动重叠消解：加载的布局可能因历史 bug / DPI 变化存在重叠（尤其自动高度栅栏，
/// 旧版碰撞检测把 0 高当真高）。按序把每个栅栏与其它栅栏推离（真实高度入算），
/// 保证互不重叠且都在屏幕内。返回是否有变化（有变化才持久化 + 重排一帧）。
/// 依赖 `last_layout_h` 已由首帧 `build_scene` 填充，故须在首帧布局之后调用。
fn resolve_overlaps(rt: &mut Runtime) -> bool {
    if rt.desk.settings.allow_fence_overlap {
        return false;
    }
    let mut changed = false;
    let screen = screen_rect(rt);
    for i in 0..rt.desk.fences.len() {
        // 隐藏的栅栏不参与启动消解：它不占位，也不该被可见栅栏推着跑。
        if rt.desk.fences[i].appearance.hidden {
            continue;
        }
        let others = other_bounds(rt, i);
        let cur = fence_collision_rect(rt, i);
        let out = settle_move(&cur, &others, &screen, fence_gap(rt));
        // 只修位置（不改变用户已设的尺寸），并圆整到整数物理像素。
        if (out.x - cur.x).abs() > 0.5 || (out.y - cur.y).abs() > 0.5 {
            rt.desk.fences[i].bounds.x = out.x.round();
            rt.desk.fences[i].bounds.y = out.y.round();
            changed = true;
        }
    }
    changed
}

/// 虚拟屏幕边界（物理像素；栅栏活动范围）。
fn screen_rect(rt: &Runtime) -> Rect {
    Rect::new(0.0, 0.0, rt.vw, rt.vh)
}

/// 主显示器工作区（任务栏扣除后；物理像素）。
/// `SPI_GETWORKAREA` 返回的是**屏幕坐标**（主显示器左上 = (0,0)），而栅栏布局用
/// 虚拟/客户端坐标（客户端 (0,0) = 虚拟屏 (0,0) = 屏幕 (ox, oy)）——转虚拟坐标
/// 需减去 `(ox, oy)`。单屏时 (0,0) 减了无感；多屏主屏非虚拟原点时少了这一步
/// 侧边栏夹屏会整体错位。失败回退整个虚拟屏幕。
/// 任务栏占用的屏幕边（仅自动隐藏时需要额外预留）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenEdge {
    Top,
    Right,
    Bottom,
    Left,
}

/// 任务栏为「自动隐藏」时，它的厚度仍会占用屏幕边缘：`rcWork` 此时等于整屏，
/// 栅栏贴边就会挡住任务栏弹出（鼠标移到边缘唤不出任务栏）。
///
/// 通过 `SHAppBarMessage` 读取任务栏矩形与状态；只有同时满足
/// 「自动隐藏」且「任务栏与当前显示器相交」才返回预留边与厚度。
/// 可见任务栏已由 `rcWork` 扣除，这里返回 None，避免重复扣减。
fn taskbar_reservation(origin: (f32, f32), work: &Rect) -> Option<(ScreenEdge, f32)> {
    let mut pos = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    if unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut pos) } == 0 {
        return None;
    }
    let mut st = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut st) };
    if state & (ABS_AUTOHIDE as usize) == 0 {
        return None;
    }
    let tb = Rect::new(
        pos.rc.left as f32 - origin.0,
        pos.rc.top as f32 - origin.1,
        (pos.rc.right - pos.rc.left) as f32,
        (pos.rc.bottom - pos.rc.top) as f32,
    );
    // 任务栏不在当前显示器：不预留
    if tb.right() <= work.x
        || tb.x >= work.right()
        || tb.bottom() <= work.y
        || tb.y >= work.bottom()
    {
        return None;
    }
    let (edge, thickness) = if pos.uEdge == ABE_BOTTOM {
        (ScreenEdge::Bottom, tb.h)
    } else if pos.uEdge == ABE_TOP {
        (ScreenEdge::Top, tb.h)
    } else if pos.uEdge == ABE_LEFT {
        (ScreenEdge::Left, tb.w)
    } else if pos.uEdge == ABE_RIGHT {
        (ScreenEdge::Right, tb.w)
    } else {
        return None;
    };
    (thickness > 1.0).then_some((edge, thickness))
}

/// 光标所在（或栅栏中心所在）显示器的**工作区**（任务栏扣除后），不含安全区。
///
/// 多显示器下按栅栏矩形做 MonitorFromRect，不会像主屏 SPI_GETWORKAREA 那样
/// 把副屏上的栅栏夹回主屏。失败时退回主屏工作区。
pub(crate) fn monitor_work_area(rt: &Runtime, rect: &Rect) -> Rect {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
    };
    let rc = RECT {
        left: (rect.x + rt.origin.0).round() as i32,
        top: (rect.y + rt.origin.1).round() as i32,
        right: (rect.right() + rt.origin.0).round() as i32,
        bottom: (rect.bottom() + rt.origin.1).round() as i32,
    };
    unsafe {
        let mon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let w = mi.rcWork;
            let mut out = Rect::new(
                w.left as f32 - rt.origin.0,
                w.top as f32 - rt.origin.1,
                (w.right - w.left) as f32,
                (w.bottom - w.top) as f32,
            );
            // 自动隐藏的任务栏不占 rcWork：在它所在的那条边上补预留，
            // 避免栅栏贴边后挡住任务栏弹出。可见任务栏已由 rcWork 扣除。
            if let Some((edge, thickness)) = taskbar_reservation(rt.origin, &out) {
                match edge {
                    ScreenEdge::Top => {
                        out.y += thickness;
                        out.h -= thickness;
                    }
                    ScreenEdge::Bottom => out.h -= thickness,
                    ScreenEdge::Left => {
                        out.x += thickness;
                        out.w -= thickness;
                    }
                    ScreenEdge::Right => out.w -= thickness,
                }
                out.w = out.w.max(1.0);
                out.h = out.h.max(1.0);
            }
            return out;
        }
    }
    work_area_rect(rt.origin.0, rt.origin.1, rt.vw, rt.vh)
}

/// 栅栏可放置区域 = 所在显示器工作区向内收 DESKTOP_INSET（四边留白）。
pub(crate) fn fence_placement(rt: &Runtime, rect: &Rect) -> Rect {
    monitor_work_area(rt, rect).inset(desktop_inset(rt))
}

fn work_area_rect(ox: f32, oy: f32, vw: f32, vh: f32) -> Rect {
    let mut rc = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rc as *mut RECT as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() || rc.right <= rc.left || rc.bottom <= rc.top {
        return Rect::new(0.0, 0.0, vw, vh);
    }
    Rect::new(
        rc.left as f32 - ox,
        rc.top as f32 - oy,
        (rc.right - rc.left) as f32,
        (rc.bottom - rc.top) as f32,
    )
}

/// 该事件是否代表「用户真正点/拖了某处」（内联编辑打开时据此提交/失焦）。
/// 悬停、滚轮、定时器、注入重绘等非交互事件不在此列——它们不该关掉刚打开的编辑框。
fn is_popup_dismiss_event(ev: &OverlayEvent) -> bool {
    matches!(
        ev,
        OverlayEvent::FenceMove { .. }
            | OverlayEvent::FenceResize { .. }
            | OverlayEvent::IconClicked { .. }
            | OverlayEvent::IconDoubleClicked { .. }
            | OverlayEvent::IconDragOut { .. }
            | OverlayEvent::IconDropToBlank { .. }
            | OverlayEvent::IconClassifyDrop { .. }
            | OverlayEvent::SelectDrag { .. }
            | OverlayEvent::ContextMenu { .. }
            | OverlayEvent::FilesDropped { .. }
            | OverlayEvent::FenceScroll { .. }
            // 控制台交互（点按钮/滚待办/拖动面板/热键开关）都是真实交互，编辑期间应提交。
            | OverlayEvent::ConsoleClick { .. }
            | OverlayEvent::ConsoleScroll { .. }
            | OverlayEvent::ConsoleMove { .. }
            | OverlayEvent::ConsoleResize { .. }
            | OverlayEvent::ConsoleResizeEnd
            | OverlayEvent::ConsoleToggle
    )
}

/// 把一个 `OverlayEvent` 投递到 overlay 主线程（投递失败时立即释放 Box 防泄漏）。
fn post_overlay_event(hwnd: HWND, event: OverlayEvent) {
    let raw = Box::into_raw(Box::new(event));
    let ok = unsafe { PostMessageW(Some(hwnd), WM_SYLVA_INJECT, WPARAM(0), LPARAM(raw as isize)) };
    if ok.is_err() {
        unsafe {
            let _ = Box::from_raw(raw);
        }
    }
}

/// 发起一次后台异步同步（目录枚举与 Path::exists 全部在后台线程完成，不阻塞 UI）。
fn spawn_background_sync(rt: &mut Runtime) {
    let stale = rt
        .sync_started
        .is_some_and(|t| t.elapsed() > std::time::Duration::from_secs(30));
    if rt.sync_inflight && !stale {
        return;
    }
    rt.sync_inflight = true;
    rt.sync_started = Some(Instant::now());
    rt.sync_gen = rt.sync_gen.saturating_add(1);
    let snapshot = capture_sync_snapshot(rt);
    let hwnd_raw = rt.hwnd.0 as isize;
    if let Err(e) = std::thread::Builder::new()
        .name("sylva-sync".into())
        .spawn(move || {
            let diff = compute_sync_diff(snapshot);
            let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            post_overlay_event(hwnd, OverlayEvent::SyncDiff(Box::new(diff)));
        })
    {
        rt.sync_inflight = false;
        rt.sync_started = None;
        tracing::warn!(%e, "后台同步线程启动失败，下一周期重试");
    }
}

/// 立即按当前模型重建并呈现一帧（拖出前显示“拖拽中”状态）。
fn present_now(rt: &mut Runtime) {
    let scene = build_scene(rt, Instant::now());
    let uploads = std::mem::take(&mut rt.pending_uploads);
    let refs: Vec<(u64, &IconData)> = uploads.iter().map(|(id, data)| (*id, data)).collect();
    if let Err(e) = rt.compositor.present(&scene, &refs) {
        tracing::warn!("拖出前重绘失败: {e}");
    }
}

/// 在主线程应用后台同步差异（只做模型/位图注册与镜像消失清理，不枚举目录）。
fn apply_sync_diff(rt: &mut Runtime, diff: &SyncDiff) -> bool {
    let mut changed = false;
    for (id, invalid) in &diff.invalid {
        if let Some(icon) = rt.desk.icons.get_mut(id)
            && icon.invalid != *invalid
        {
            icon.invalid = *invalid;
            changed = true;
        }
    }
    let mut removed_candidates = Vec::new();
    for fence_diff in &diff.fences {
        let Some(idx) = rt
            .desk
            .fences
            .iter()
            .position(|f| f.id == fence_diff.fence_id)
        else {
            continue;
        };
        // 校验栅栏期间未被解除门户或更改目录（防止后台慢同步把旧目录文件注入新栅栏）。
        let still_matches =
            rt.desk.fences.get(idx).is_some_and(|f| {
                f.kind.is_mirrored() && f.storage_path == fence_diff.expected_storage
            });
        if !still_matches {
            rt.portal_unavailable.remove(&fence_diff.fence_id);
            continue;
        }
        let was_unavail = rt.portal_unavailable.contains(&fence_diff.fence_id);
        if fence_diff.root_available {
            rt.portal_unavailable.remove(&fence_diff.fence_id);
        } else {
            rt.portal_unavailable.insert(fence_diff.fence_id);
        }
        if was_unavail != !fence_diff.root_available {
            changed = true;
        }
        if !fence_diff.removed_ids.is_empty() {
            if let Some(f) = rt.desk.fences.get_mut(idx) {
                let before_len = f.icon_ids.len();
                f.icon_ids.retain(|id| !fence_diff.removed_ids.contains(id));
                if f.icon_ids.len() != before_len {
                    changed = true;
                }
            }
            removed_candidates.extend(fence_diff.removed_ids.iter().cloned());
        }
        for path in &fence_diff.added_paths {
            let lower = path.to_ascii_lowercase();
            let suppressed = rt
                .desk
                .fences
                .get(idx)
                .is_some_and(|f| f.suppressed_paths.iter().any(|p| p == &lower));
            if suppressed {
                continue;
            }
            if register_fence_item(rt, idx, path) {
                changed = true;
            }
        }
    }
    if !removed_candidates.is_empty() {
        prune_unreferenced_icons(rt, &removed_candidates);
        let live_bmps: std::collections::HashSet<u64> = rt.bitmap_ids.values().copied().collect();
        rt.compositor.retain_icons(&live_bmps);
    }
    changed
}

/// 切换栅栏折叠/展开，并启动 160ms 视觉高度补间。
pub(crate) fn toggle_fence_fold(rt: &mut Runtime, fence: usize) {
    let Some(current) = rt.desk.fences.get(fence) else {
        return;
    };
    // 侧边栏或无标题栅栏不支持折叠，避免状态与 UI 按钮脱节。
    if current.appearance.layout == FenceLayout::Sidebar || !current.appearance.show_title {
        return;
    }
    let from_h = rt
        .last_layout_h
        .get(fence)
        .copied()
        .filter(|&h| h > 1.0)
        .unwrap_or(current.bounds.h)
        .max(1.0);
    let before = rt.desk.clone();
    if let Some(f) = rt.desk.fences.get_mut(fence) {
        f.state = if f.state == FenceState::Expanded {
            FenceState::Folded
        } else {
            FenceState::Expanded
        };
        f.scroll = 0.0;
    }
    if !commit_or_rollback(rt, before, "折叠/展开栅栏") {
        return;
    }
    rt.grid_peek = None;
    rt.peek_unfold = None;
    rt.peek_pending = None;
    unsafe { (*rt.overlay_ptr).cancel_peek_timer() };
    rt.fold_anim = Some(FoldAnim {
        fence,
        from_h,
        t0: Instant::now(),
        dur: 0.16,
    });
    arm_anim_timer(rt);
}

fn handle_event(rt: &mut Runtime, ev: OverlayEvent) -> Option<HitModel> {
    let _wd_guard = WatchdogIdleGuard;
    watchdog::event(watchdog::code(&ev));
    watchdog::phase(watchdog::ENTER);
    // 空闲修剪门控：排除周期同步、后台差异应用、目录监听、动画帧与定时消失，
    // 确保空闲 30s 后 `memory::trim()` 能真实触发。
    if !matches!(
        ev,
        OverlayEvent::SyncLibrary
            | OverlayEvent::SyncDiff(_)
            | OverlayEvent::DesktopChanged
            | OverlayEvent::AnimTick
            | OverlayEvent::ToastExpired
    ) {
        rt.last_activity = std::time::Instant::now();
    }
    if rt.edit.is_some() && is_popup_dismiss_event(&ev) {
        dismiss_edit(rt);
    }
    let mut redraw = true;
    match ev {
        OverlayEvent::FenceMove { fence, pos } => {
            rt.active_drag_fence = Some(fence);
            let (x, y) = pos;
            let cur = rt
                .desk
                .fences
                .get(fence)
                .map(|f| (f.bounds.w, fence_height(rt, fence).max(MIN_FENCE_H)));
            if let Some((w, h)) = cur {
                // 全局允许叠加时不再推挤其它栅栏，只做屏幕边界夹取。
                let others = if rt.desk.settings.allow_fence_overlap {
                    Vec::new()
                } else {
                    other_bounds(rt, fence)
                };
                let cand = Rect::new(x, y, w, h);
                // 侧边栏贴边停靠（dock 语义），普通栅栏留出桌面安全区。
                let wa = monitor_work_area(rt, &cand);
                let is_sidebar = rt
                    .desk
                    .fences
                    .get(fence)
                    .is_some_and(|f| f.appearance.layout == FenceLayout::Sidebar);
                let place = if is_sidebar {
                    wa
                } else {
                    fence_placement(rt, &cand)
                };
                // 对齐吸附：拖到邻居边/中线附近时轻轻贴上（Alt 临时关闭）。
                let threshold = if is_alt_down() {
                    0.0
                } else {
                    SNAP_DIST * rt.theme.scale
                };
                let snapped = snap_move(&cand, &others, &place, threshold);
                let mut out = settle_move(&snapped, &others, &place, fence_gap(rt));
                if is_sidebar && let Some(f) = rt.desk.fences.get(fence) {
                    out = clamp_sidebar_work_rect(out, wa, f.appearance.sidebar_pos);
                }
                set_drag_feedback(rt, &out, &others, &place);
                if let Some(f) = rt.desk.fences.get_mut(fence) {
                    f.bounds.x = out.x;
                    f.bounds.y = out.y;
                }
            }
        }
        OverlayEvent::FenceResize { fence, zone, rect } => {
            rt.active_drag_fence = Some(fence);
            // 拖边缘/角标：只动可动边，被其它栅栏挡住时停在交界边（不侵入），
            // 边接近时吸附对齐；锚定边不动，最小尺寸/屏幕边界约束在算法内完成。
            // 直接落到目标（无补间），视觉 = 模型 = 鼠标，即时跟手。
            let (nx, ny, nw, nh) = rect;
            let others = if rt.desk.settings.allow_fence_overlap {
                Vec::new()
            } else {
                other_bounds(rt, fence)
            };
            let free = match zone {
                ResizeZone::Right => FreeSides::Right,
                ResizeZone::Bottom => FreeSides::Bottom,
                ResizeZone::BottomRight => FreeSides::BottomRight,
                ResizeZone::Left => FreeSides::Left,
                ResizeZone::BottomLeft => FreeSides::BottomLeft,
                ResizeZone::TopRight => FreeSides::TopRight,
            };
            let cand = Rect::new(nx, ny, nw, nh);
            let place = fence_placement(rt, &cand);
            // 缩放吸附：只吸可动边（锚定边纹丝不动）。
            let threshold = if is_alt_down() {
                0.0
            } else {
                SNAP_DIST * rt.theme.scale
            };
            let snapped = snap_resize(&cand, &others, &place, free, threshold);
            let mut out = settle_resize(
                &snapped,
                &others,
                &place,
                free,
                MIN_FENCE_W,
                MIN_FENCE_H,
                fence_gap(rt),
            );
            // 侧边栏 dock：厚度轴锁定为「紧贴放大图标」的停靠值——纵向锁 x/w、
            // 横向锁 y/h，只保留用户拖动的那一轴，宽度/高度弹回锁定值，放大图标不再被裁。
            if let Some(f) = rt.desk.fences.get(fence)
                && f.appearance.layout == FenceLayout::Sidebar
            {
                let d = sidebar_dock_rect(rt.theme.scale, f, &place);
                out = if f.appearance.sidebar_pos == SidebarPosition::Top {
                    Rect::new(out.x, d.y, out.w, d.h)
                } else {
                    Rect::new(d.x, out.y, d.w, out.h)
                };
                // 夹在桌面安全区内（任务栏与桌面留白边距扣除后），与普通栅栏保持一致边距
                out = clamp_sidebar_work_rect(out, place, f.appearance.sidebar_pos);
            }
            set_drag_feedback(rt, &out, &others, &place);
            if let Some(f) = rt.desk.fences.get_mut(fence) {
                // 用户手动拖底边/顶角改高度后解除固定行数派生，否则高度会被布局覆盖显得拖不动。
                if matches!(
                    zone,
                    ResizeZone::Bottom
                        | ResizeZone::BottomRight
                        | ResizeZone::BottomLeft
                        | ResizeZone::TopRight
                ) {
                    f.appearance.grid_rows = 0;
                }
                f.bounds = out;
            }
        }
        OverlayEvent::IconDoubleClicked { fence, icon } => {
            // 双击栅栏内图标：若属于多选集合则全部打开，否则打开双击项（资源管理器行为）
            if rt.selected.len() > 1 && rt.selected.contains(&(fence, icon)) {
                let targets = rt.selected.clone();
                for (f, i) in targets {
                    launch_fence_icon(rt, f, i);
                }
            } else {
                launch_fence_icon(rt, fence, icon);
            }
        }
        OverlayEvent::IconDragOut { fence, icon } => {
            clear_reorder_and_drop_state(rt);
            let key = (fence, icon);
            let ids: Vec<String> = if rt.selected.len() > 1 && rt.selected.contains(&key) {
                selected_ids(rt)
            } else {
                rt.desk
                    .fences
                    .get(fence)
                    .and_then(|f| f.icon_ids.get(icon))
                    .cloned()
                    .into_iter()
                    .collect()
            };
            let paths: Vec<String> = ids
                .iter()
                .filter_map(|id| rt.desk.icons.get(id).and_then(|ic| ic.path.clone()))
                .collect();
            if paths.is_empty() {
                // 即使无有效路径可拖出，也放行到尾部重绘以清理拖拽预览态。
            } else {
                // 先画一帧“拖拽中”状态，再进入 OLE 模态循环（切入 MODAL 防止 watchdog 误报 STALL）。
                rt.dragging_icon = Some((fence, icon));
                present_now(rt);
                let copy_only = rt
                    .desk
                    .fences
                    .get(fence)
                    .map(|f| f.kind.is_read_only())
                    .unwrap_or(false)
                    || (rt.selected.len() > 1
                        && rt.selected.contains(&key)
                        && selection_has_read_only(rt));
                let result = {
                    let _modal = WatchdogModalGuard::enter();
                    if copy_only {
                        sylva_shell::drag::start_drag_copy(rt.hwnd, &paths)
                    } else {
                        sylva_shell::drag::start_drag(rt.hwnd, &paths)
                    }
                };
                rt.dragging_icon = None;
                match result {
                    Ok(effect) => {
                        tracing::info!(count = paths.len(), ?effect, "拖出完成");
                        // 若从普通栅栏拖出后释放在桌面空白处（非 Esc 取消且非拖到其他应用/资源管理器）：
                        // 从当前栅栏移除引用，并在桌面收件箱自动刷新取消隐藏。
                        if effect == DropEffect::None
                            && !copy_only
                            && is_cursor_on_desktop_blank(rt)
                        {
                            remove_dragged_to_blank(rt, fence, icon);
                        }
                    }
                    Err(e) => tracing::warn!("拖出失败: {e}"),
                }
                // 拖出可能被目标移动/删除：重新校验引用（失效项标记 invalid，不猜新路径）。
                let before = rt.desk.clone();
                if reconcile_fences(rt) {
                    commit_or_rollback(rt, before, "拖出后同步引用");
                }
            }
        }
        OverlayEvent::IconDropToBlank { fence, icon } => {
            clear_reorder_and_drop_state(rt);
            if is_cursor_on_desktop_blank(rt) {
                remove_dragged_to_blank(rt, fence, icon);
            }
        }
        OverlayEvent::IconClassifyDrag {
            to,
            ctrl,
            from,
            icon,
        } => {
            // 从栅栏内排序（GridReorder / SidebarReorder）切入跨栅栏分类时，
            // 立即清除栅栏内重排预览态，避免源栅栏图标错位或残留悬浮影子。
            clear_reorder_state(rt);
            let source_read_only = rt
                .desk
                .fences
                .get(from)
                .map(|f| f.kind.is_read_only())
                .unwrap_or(false);
            let effect = to.and_then(|idx| rt.desk.fences.get(idx)).map(|f| {
                if f.kind.is_read_only() {
                    DropEffect::None
                } else if ctrl || source_read_only {
                    DropEffect::Copy
                } else {
                    DropEffect::Move
                }
            });
            let _ = icon;
            rt.drop_hover = to.zip(effect);
        }
        OverlayEvent::IconClassifyCancel => {
            clear_reorder_and_drop_state(rt);
        }
        OverlayEvent::IconClassifyDrop {
            from,
            icon,
            to,
            ctrl,
        } => {
            // 无论成功、拒绝还是无变更，都必须清除拖拽/重排临时态并走到尾部重新绘制与重建命中模型，
            // 绝不 `return None` 早退，否则源栅栏重排预览与目标悬停高亮会残留导致画面混乱。
            clear_reorder_and_drop_state(rt);
            let target_info = rt
                .desk
                .fences
                .get(to)
                .map(|f| (f.id, f.kind.is_read_only()));
            if let Some((target_id, target_read_only)) = target_info {
                if target_read_only {
                    tracing::info!("只读镜像栅栏（收件箱/文件夹门户）拒绝拖入分类");
                    show_toast(rt, "只读镜像栅栏不可拖入项目", ToastAction::Info);
                } else {
                    let key = (from, icon);
                    let ids: Vec<String> = if rt.selected.len() > 1 && rt.selected.contains(&key) {
                        selected_ids(rt)
                    } else {
                        rt.desk
                            .fences
                            .get(from)
                            .and_then(|f| f.icon_ids.get(icon))
                            .cloned()
                            .into_iter()
                            .collect()
                    };
                    if !ids.is_empty() {
                        let before = rt.desk.clone();
                        let action = UndoAction::RestoreItems {
                            items: capture_items(rt, &ids),
                        };
                        let source_read_only = rt
                            .desk
                            .fences
                            .get(from)
                            .map(|f| f.kind.is_read_only())
                            .unwrap_or(false);
                        // 只读镜像（收件箱 / 文件夹门户）：拖到分类栅栏只能是复制引用，不能移出源栅栏。
                        let copy = ctrl || source_read_only;
                        let mode = if copy {
                            ClassifyMode::Copy
                        } else {
                            ClassifyMode::Move
                        };
                        record(
                            rt,
                            if copy {
                                "复制到栅栏"
                            } else {
                                "移动到栅栏"
                            },
                            action,
                        );
                        match commands::classify_move(&mut rt.desk, &ids, target_id, mode) {
                            Ok(change) => {
                                if change.ids.is_empty() {
                                    rt.desk = before;
                                } else {
                                    // 成员下标已变化：清理旧选中/悬停/展开态并重算侧边栏或边界。
                                    rt.selected.clear();
                                    rt.hover = None;
                                    rt.grid_peek = None;
                                    reanchor_fences(rt);
                                    commit_or_rollback(rt, before, "跨栅栏分类");
                                    tracing::info!(
                                        from_fence = from,
                                        to_fence = to,
                                        count = change.ids.len(),
                                        ?mode,
                                        "图标已分类"
                                    );
                                }
                            }
                            Err(e) => {
                                rt.desk = before;
                                tracing::warn!("跨栅栏分类失败: {e}");
                            }
                        }
                    }
                }
            }
        }
        OverlayEvent::IconClicked {
            fence,
            icon,
            ctrl,
            shift,
        } => {
            clear_drag_feedback(rt);
            // 单击选中（如资源管理器）：Shift+单击范围连选，Ctrl+单击切换多选，普通单击单选。
            let key = (fence, icon);
            if shift
                && let Some((af, ai)) = rt.select_anchor
                && af == fence
            {
                let vis = rt.desk.visible_icon_indices(fence);
                if let (Some(p0), Some(p1)) = (
                    vis.iter().position(|&idx| idx == ai),
                    vis.iter().position(|&idx| idx == icon),
                ) {
                    let (lo, hi) = if p0 <= p1 { (p0, p1) } else { (p1, p0) };
                    let range: Vec<(usize, usize)> =
                        vis[lo..=hi].iter().map(|&idx| (fence, idx)).collect();
                    if ctrl {
                        for k in range {
                            if !rt.selected.contains(&k) {
                                rt.selected.push(k);
                            }
                        }
                    } else {
                        rt.selected = range;
                    }
                } else {
                    rt.selected = vec![key];
                    rt.select_anchor = Some(key);
                }
            } else if ctrl {
                if rt.selected.contains(&key) {
                    rt.selected.retain(|&k| k != key);
                } else {
                    rt.selected.push(key);
                }
                rt.select_anchor = Some(key);
            } else {
                rt.selected = vec![key];
                rt.select_anchor = Some(key);
            }
        }
        OverlayEvent::SelectDrag {
            fence,
            rect,
            selected,
        } => {
            clear_drag_feedback(rt);
            // 框选拖拽：更新选择集合 + 橡皮筋矩形（App 持有，供绘制）
            rt.selected = selected;
            rt.select_band = Some((
                fence,
                RectF {
                    x: rect.0,
                    y: rect.1,
                    w: rect.2,
                    h: rect.3,
                },
            ));
        }
        OverlayEvent::SelectEnd => {
            clear_drag_feedback(rt);
            // 框选结束：清除橡皮筋显示（选择结果保留）
            rt.select_band = None;
        }
        OverlayEvent::CursorMove { x, y } => {
            rt.cursor = Some((x, y));
            let cur_fence = fence_under_cursor(rt, x, y);
            let fence_changed = cur_fence != rt.last_hovered_fence;
            rt.last_hovered_fence = cur_fence;
            // 折叠态悬停自动展开：进入开启了 auto_unfold 的折叠栅栏 200ms 后临时展开；
            // 移出当前临时展开的栅栏 300ms 后自动卷回。
            if rt.edit.is_none() && rt.active_drag_fence.is_none() {
                if let Some(cf) = cur_fence
                    && let Some(f) = rt.desk.fences.get(cf)
                    && f.state == FenceState::Folded
                    && f.appearance.show_title
                    && f.appearance.layout != FenceLayout::Sidebar
                    && f.appearance.auto_unfold
                    && rt.peek_unfold != Some(cf)
                {
                    if rt.peek_pending != Some((cf, true)) {
                        rt.peek_pending = Some((cf, true));
                        unsafe { (*rt.overlay_ptr).schedule_peek_timer(200) };
                    }
                } else if let Some(pf) = rt.peek_unfold {
                    if cur_fence == Some(pf) {
                        if rt.peek_pending == Some((pf, false)) {
                            rt.peek_pending = None;
                            unsafe { (*rt.overlay_ptr).cancel_peek_timer() };
                        }
                    } else if rt.peek_pending != Some((pf, false)) {
                        rt.peek_pending = Some((pf, false));
                        unsafe { (*rt.overlay_ptr).schedule_peek_timer(300) };
                    }
                } else if rt.peek_pending.is_some() {
                    rt.peek_pending = None;
                    unsafe { (*rt.overlay_ptr).cancel_peek_timer() };
                }
            }
            // 只有存在开启放大效果的可见侧边栏且光标靠近它，或光标进出栅栏（滚动条悬停显形）才重绘，
            // 避免普通鼠标移动持续触发全量 D2D 重绘。
            redraw = fence_changed || cursor_near_active_sidebar(rt, x, y);
        }
        OverlayEvent::CursorLeave => {
            let had_hover = rt.last_hovered_fence.take().is_some();
            let had_sidebar = rt
                .cursor
                .is_some_and(|(x, y)| cursor_near_active_sidebar(rt, x, y));
            rt.cursor = None;
            if let Some(pf) = rt.peek_unfold
                && rt.peek_pending != Some((pf, false))
            {
                rt.peek_pending = Some((pf, false));
                unsafe { (*rt.overlay_ptr).schedule_peek_timer(300) };
            }
            redraw = had_hover || had_sidebar;
        }
        OverlayEvent::PeekTimer => {
            if let Some((fence, unfold)) = rt.peek_pending.take() {
                if unfold {
                    if rt
                        .desk
                        .fences
                        .get(fence)
                        .is_some_and(|f| f.state == FenceState::Folded && f.appearance.auto_unfold)
                        && rt.last_hovered_fence == Some(fence)
                    {
                        let from_h = rt
                            .last_layout_h
                            .get(fence)
                            .copied()
                            .filter(|&h| h > 1.0)
                            .unwrap_or(40.0);
                        rt.peek_unfold = Some(fence);
                        rt.fold_anim = Some(FoldAnim {
                            fence,
                            from_h,
                            t0: Instant::now(),
                            dur: 0.16,
                        });
                        arm_anim_timer(rt);
                    }
                } else if rt.peek_unfold == Some(fence) && rt.last_hovered_fence != Some(fence) {
                    let from_h = rt
                        .last_layout_h
                        .get(fence)
                        .copied()
                        .filter(|&h| h > 1.0)
                        .unwrap_or(160.0);
                    rt.peek_unfold = None;
                    rt.fold_anim = Some(FoldAnim {
                        fence,
                        from_h,
                        t0: Instant::now(),
                        dur: 0.16,
                    });
                    arm_anim_timer(rt);
                }
            }
        }
        OverlayEvent::HoverEnter { fence, icon } => {
            rt.hover = Some((fence, icon));
            // 悬停放大补间：从当前状态继续（进入 = 放大方向）
            let base = rt
                .icon_hover
                .filter(|h| h.fence == fence && h.icon == icon)
                .map(|h| h.progress(Instant::now()))
                .unwrap_or(0.0);
            rt.icon_hover = Some(IconHoverAnim {
                fence,
                icon,
                t0: Instant::now(),
                dur: 0.14,
                from: base,
                to: 1.0,
            });
            arm_anim_timer(rt);
        }
        OverlayEvent::HoverLeave => {
            rt.hover = None;
            if let Some(h) = rt.icon_hover {
                let p = h.progress(Instant::now());
                rt.icon_hover = Some(IconHoverAnim {
                    fence: h.fence,
                    icon: h.icon,
                    t0: Instant::now(),
                    dur: 0.18,
                    from: p,
                    to: 0.0,
                });
                arm_anim_timer(rt);
            }
        }
        OverlayEvent::ContextMenu { fence, icon, pos } => {
            // 右键菜单是模态的：菜单开着时 UI 线程本就停在 TrackPopupMenu 里，
            // 标记为 MODAL 让看门狗跳过告警（菜单一旦返回会立刻恢复阶段）。
            watchdog::phase(watchdog::MODAL);
            handle_context_menu(rt, fence, icon, pos);
            watchdog::phase(watchdog::HANDLE);
        }
        OverlayEvent::FilesDropped {
            fence,
            paths,
            rejected,
            effect,
        } => {
            rt.drop_hover = None;
            tracing::info!(
                fence,
                count = paths.len(),
                rejected = rejected.len(),
                ?effect,
                "OLE 拖入"
            );
            let target_kind = rt.desk.fences.get(fence).map(|f| f.kind);
            if let Some(kind) = target_kind {
                if kind.is_read_only() {
                    tracing::info!(fence, "只读镜像栅栏（收件箱/文件夹门户）拒绝拖入");
                } else if paths.is_empty() {
                    if !rejected.is_empty() {
                        show_toast(
                            rt,
                            format!("拖入失败：{} 项（系统保护或无效路径）", rejected.len()),
                            ToastAction::Info,
                        );
                    }
                } else if kind == FenceKind::Manual
                    && paths.len() == 1
                    && Path::new(&paths[0]).is_dir()
                {
                    let choice = {
                        let _modal = WatchdogModalGuard::enter();
                        drop_folder_menu(rt.hwnd)
                    };
                    match choice {
                        Some(DropFolderAction::FolderIcon) => {
                            let before = rt.desk.clone();
                            let mut outcome = add_paths_to_fence(rt, fence, &paths);
                            outcome.rejected.extend(rejected);
                            let saved = commit_or_rollback(rt, before, "拖入文件夹图标");
                            if saved && !outcome.rejected.is_empty() {
                                let text = if outcome.accepted.is_empty() {
                                    format!("拖入失败：{} 项", outcome.rejected.len())
                                } else {
                                    format!(
                                        "已添加 {} 项 · {} 项失败",
                                        outcome.accepted.len(),
                                        outcome.rejected.len()
                                    )
                                };
                                show_toast(rt, text, ToastAction::Info);
                            }
                        }
                        Some(DropFolderAction::FolderPortal) => {
                            convert_fence_to_portal(rt, fence, &paths[0]);
                        }
                        None => {}
                    }
                } else {
                    let before = rt.desk.clone();
                    let mut outcome = add_paths_to_fence(rt, fence, &paths);
                    outcome.rejected.extend(rejected);
                    let saved = commit_or_rollback(rt, before, "拖入添加");
                    if saved && !outcome.rejected.is_empty() {
                        tracing::warn!(
                            accepted = outcome.accepted.len(),
                            rejected = ?outcome.rejected,
                            "拖入部分失败"
                        );
                        let text = if outcome.accepted.is_empty() {
                            format!("拖入失败：{} 项", outcome.rejected.len())
                        } else {
                            format!(
                                "已添加 {} 项 · {} 项失败",
                                outcome.accepted.len(),
                                outcome.rejected.len()
                            )
                        };
                        show_toast(rt, text, ToastAction::Info);
                    }
                }
            }
        }
        OverlayEvent::DragHover { fence, effect } => {
            rt.drop_hover = fence.map(|fence| (fence, effect));
        }
        OverlayEvent::DragLeave => {
            rt.drop_hover = None;
        }
        OverlayEvent::FenceScroll { fence, delta } => {
            // 滚轮滚动：正=向上（回到开头），负=向下（看更多）。上界由 layout 钳制。
            if let Some(f) = rt.desk.fences.get_mut(fence) {
                let s = rt.theme.scale;
                let step = match f.appearance.layout {
                    FenceLayout::List => LIST_ICON_SIZE * s + rt.theme.list_row_gap,
                    // 侧边栏实际步距 = icon + (gap + icon/2)，与 sidebar_eff_gap 一致。
                    FenceLayout::Sidebar => (f.appearance.cell.icon() * 1.5 + f.appearance.gap) * s,
                    FenceLayout::Grid => f.appearance.cell.cell_h() * s,
                };
                f.scroll = (f.scroll - (delta as f32 / 120.0) * step).max(0.0);
            }
            if let Err(e) = rt.store.save(&rt.desk) {
                tracing::warn!("滚动位置持久化失败: {e}");
            }
        }
        OverlayEvent::FenceDragEnd { .. } => {
            // 拖动结束：清掉临时视觉（参考线/尺寸徽标/排序预览/悬停高亮），记录当前多屏拓扑布局再持久化
            clear_drag_feedback(rt);
            clear_reorder_and_drop_state(rt);
            let sig = current_topology_signature(rt);
            rt.desk.record_monitor_layout(&sig);
            if let Err(e) = rt.store.save(&rt.desk) {
                tracing::warn!("布局持久化失败: {e}");
            }
        }
        OverlayEvent::OverflowClicked { fence } => {
            // 溢出格：点一下展开（忽略容量显示全部+滚动），再点收起。
            rt.grid_peek = if rt.grid_peek == Some(fence) {
                None
            } else {
                Some(fence)
            };
        }
        OverlayEvent::GridReorderDrag {
            fence,
            icon,
            mx,
            my,
        } => {
            let insert = rt
                .desk
                .fences
                .get(fence)
                .map(|f| slot_index_at(&rt.theme, f, mx, my))
                .unwrap_or(icon);
            // 只读镜像（收件箱/门户）顺序由目录决定，不显示排序预览。
            if rt
                .desk
                .fences
                .get(fence)
                .is_some_and(|f| !f.kind.is_read_only())
            {
                rt.grid_reorder = Some((fence, icon, insert, mx, my));
            }
        }
        OverlayEvent::GridReorderEnd {
            fence,
            icon,
            mx,
            my,
        } => {
            let insert = rt
                .desk
                .fences
                .get(fence)
                .map(|f| slot_index_at(&rt.theme, f, mx, my))
                .unwrap_or(icon);
            rt.grid_reorder = None;
            let fence_id = rt.desk.fences.get(fence).map(|f| f.id);
            let read_only = rt
                .desk
                .fences
                .get(fence)
                .map(|f| f.kind.is_read_only())
                .unwrap_or(true);
            if !read_only
                && insert != icon
                && let Some(fid) = fence_id
            {
                let before = rt.desk.clone();
                let n = rt.desk.fences[fence].icon_ids.len();
                let dst = if insert > icon { insert - 1 } else { insert }.min(n.saturating_sub(1));
                if let Ok(true) = commands::reorder_icon(&mut rt.desk, fid, icon, dst) {
                    commit_or_rollback(rt, before, "栅栏内排序");
                }
            }
        }
        OverlayEvent::FenceClicked { fence } => {
            clear_drag_feedback(rt);
            // 单击栅栏标题：选中它；控制中心开着就切到该栅栏的设置页（联动）。
            rt.grid_peek = None;
            rt.selected_fence = fence.min(rt.desk.fences.len().saturating_sub(1));
            rt.console_page = ConsolePage::Fence;
            if rt.desk.console_open {
                // 列表自动滚动到选中项（行高 36，可视行数由面板高度决定）
                let s = rt.theme.scale;
                rt.fence_scroll = clamp_fence_list_scroll(rt, rt.selected_fence, s);
            }
        }
        OverlayEvent::FenceDoubleClicked { fence } => {
            clear_drag_feedback(rt);
            // 双击标题：折叠 / 展开（带 160ms 视觉高度过渡）。
            toggle_fence_fold(rt, fence);
        }
        OverlayEvent::ConsoleClick { zone } => {
            clear_drag_feedback(rt);
            match zone {
                ConsoleZone::Close => {
                    rt.confirm_delete_fence = None;
                    rt.desk.console_open = false;
                    if let Err(e) = rt.store.save(&rt.desk) {
                        tracing::warn!("控制台状态持久化失败: {e}");
                    }
                    start_panel_tween(rt, 0.0);
                }
                ConsoleZone::Expand => {
                    rt.desk.console_open = true;
                    if let Err(e) = rt.store.save(&rt.desk) {
                        tracing::warn!("控制台状态持久化失败: {e}");
                    }
                    start_panel_tween(rt, 1.0);
                }
                ConsoleZone::DesktopToggle => {
                    toggle_desktop(rt);
                }
                ConsoleZone::NavSystem => {
                    rt.console_page = ConsolePage::System;
                    rt.detail_scroll = 0.0;
                    rt.confirm_delete_fence = None;
                }
                ConsoleZone::NavRecovery => {
                    rt.console_page = ConsolePage::Recovery;
                    rt.detail_scroll = 0.0;
                    rt.confirm_delete_fence = None;
                }
                ConsoleZone::FenceSelect(i) => {
                    if i < rt.desk.fences.len() {
                        rt.selected_fence = i;
                        rt.console_page = ConsolePage::Fence;
                        rt.detail_scroll = 0.0;
                        rt.confirm_delete_fence = None;
                    }
                }
                ConsoleZone::FenceQuickHide(i) => {
                    if i < rt.desk.fences.len() {
                        let before = rt.desk.clone();
                        rt.desk.fences[i].appearance.hidden = !rt.desk.fences[i].appearance.hidden;
                        commit_or_rollback(rt, before, "切换栅栏显隐");
                    }
                }
                ConsoleZone::QuickHide => toggle_quick_hide(rt),
                ConsoleZone::FoldAllFences => {
                    let before = rt.desk.clone();
                    let mut changed = false;
                    for f in &mut rt.desk.fences {
                        if f.appearance.layout != FenceLayout::Sidebar
                            && f.appearance.show_title
                            && f.state != FenceState::Folded
                        {
                            f.state = FenceState::Folded;
                            changed = true;
                        }
                    }
                    if changed && commit_or_rollback(rt, before, "全部收起") {
                        show_toast(rt, "已收起全部可折叠栅栏", ToastAction::Info);
                    }
                }
                ConsoleZone::ExpandAllFences => {
                    let before = rt.desk.clone();
                    let mut changed = false;
                    for f in &mut rt.desk.fences {
                        if f.state == FenceState::Folded {
                            f.state = FenceState::Expanded;
                            changed = true;
                        }
                    }
                    if changed && commit_or_rollback(rt, before, "全部展开") {
                        show_toast(rt, "已展开全部栅栏", ToastAction::Info);
                    }
                }
                ConsoleZone::TidyFences => {
                    tidy_all_fences(rt);
                }
                ConsoleZone::ThemeMode(mode) => {
                    if rt.desk.settings.theme_mode != mode {
                        let before = rt.desk.clone();
                        rt.desk.settings.theme_mode = mode;
                        if commit_or_rollback(rt, before, "切换主题模式") {
                            refresh_runtime_theme(rt);
                        }
                    }
                }
                ConsoleZone::UndoLast => {
                    undo_last(rt);
                }
                ConsoleZone::CreateSnapshot => {
                    match crate::snapshot::snapshot_before(rt, "手动备份") {
                        Ok(_) => show_toast(rt, "已保存当前桌面快照", ToastAction::Info),
                        Err(e) => {
                            tracing::warn!("手动创建快照失败: {e}");
                            show_toast(rt, "保存快照失败", ToastAction::Info);
                        }
                    }
                }
                ConsoleZone::RestoreSnapshot(id) => {
                    if crate::snapshot::restore_by_id(rt, id) {
                        rt.confirm_delete_fence = None;
                    }
                }
                ConsoleZone::OpenDataDir => {
                    let dir = rt.data_dir.to_string_lossy().into_owned();
                    open_folder_in_explorer(&dir);
                }
                ConsoleZone::ExportConfig => {
                    let _modal = WatchdogModalGuard::enter();
                    if let Some(dest) = pick_export_json(rt.hwnd) {
                        match serde_json::to_string_pretty(&rt.desk) {
                            Ok(json) => {
                                let tmp = format!("{dest}.tmp");
                                let ok = std::fs::write(&tmp, json.as_bytes())
                                    .and_then(|()| std::fs::rename(&tmp, &dest));
                                match ok {
                                    Ok(()) => {
                                        show_toast(rt, "已导出 Sylva 布局配置", ToastAction::Info)
                                    }
                                    Err(e) => {
                                        let _ = std::fs::remove_file(&tmp);
                                        tracing::warn!(dest, "导出配置失败: {e}");
                                        show_toast(rt, format!("导出失败：{e}"), ToastAction::Info);
                                    }
                                }
                            }
                            Err(e) => {
                                show_toast(rt, format!("序列化失败：{e}"), ToastAction::Info);
                            }
                        }
                    }
                }
                ConsoleZone::ImportConfig => {
                    let _modal = WatchdogModalGuard::enter();
                    if let Some(src) = pick_import_json(rt.hwnd) {
                        match std::fs::read_to_string(&src)
                            .map_err(|e| e.to_string())
                            .and_then(|s| {
                                serde_json::from_str::<Desk>(&s).map_err(|e| e.to_string())
                            }) {
                            Ok(parsed) => {
                                let _ = snapshot::snapshot_before(rt, "导入配置前");
                                let before = rt.desk.clone();
                                let mut imported = sylva_core::config::normalize(parsed);
                                imported.undo = before.undo.clone();
                                rt.desk = imported;
                                crate::snapshot::rebuild_runtime_items(rt);
                                reanchor_fences(rt);
                                reconcile_fences(rt);
                                apply_hotkeys(rt);
                                restart_watchers(rt);
                                refresh_runtime_theme(rt);
                                if persist::commit_or_rollback(rt, before, "导入布局配置") {
                                    show_toast(
                                        rt,
                                        "已导入布局配置（可在快照列表随时恢复导入前状态）",
                                        ToastAction::Info,
                                    );
                                }
                            }
                            Err(e) => {
                                tracing::warn!(src, "导入配置解析失败: {e}");
                                show_toast(rt, "导入失败：配置文件格式无效", ToastAction::Info);
                            }
                        }
                    }
                }
                ConsoleZone::ToggleFenceOverlap => {
                    rt.desk.settings.allow_fence_overlap = !rt.desk.settings.allow_fence_overlap;
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::ToggleLockFences => {
                    rt.desk.settings.lock_fences = !rt.desk.settings.lock_fences;
                    let _ = rt.store.save(&rt.desk);
                    let msg = if rt.desk.settings.lock_fences {
                        "已锁定栅栏布局（防止误拖/误缩放）"
                    } else {
                        "已解锁栅栏布局"
                    };
                    show_toast(rt, msg, ToastAction::Info);
                }
                ConsoleZone::ToggleDoubleClickHide => {
                    rt.desk.settings.double_click_hide = !rt.desk.settings.double_click_hide;
                    unsafe {
                        (*rt.overlay_ptr).set_double_click_hide_enabled(
                            !rt.desk.desktop_mode && rt.desk.settings.double_click_hide,
                        );
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::ToggleSystemIcons => {
                    rt.desk.settings.show_system_icons = !rt.desk.settings.show_system_icons;
                    reconcile_fences(rt);
                    let _ = rt.store.save(&rt.desk);
                    let msg = if rt.desk.settings.show_system_icons {
                        "已在桌面收件箱显示「此电脑 / 回收站」"
                    } else {
                        "已从桌面收件箱隐藏「此电脑 / 回收站」"
                    };
                    show_toast(rt, msg, ToastAction::Info);
                }
                ConsoleZone::FenceAutoUnfold(on) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.auto_unfold = on;
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::RecordHotkey(idx) => {
                    rt.recording_hotkey = sylva_core::config::HotkeyAction::from_index(idx);
                    if rt.recording_hotkey.is_some() {
                        focus_overlay(rt);
                    }
                }
                ConsoleZone::ResetHotkeys => {
                    rt.recording_hotkey = None;
                    rt.desk.settings.hotkeys.reset_defaults();
                    apply_hotkeys(rt);
                    let _ = rt.store.save(&rt.desk);
                    show_toast(rt, "已恢复全部默认全局快捷键", ToastAction::Info);
                }
                ConsoleZone::ApplyAppearanceToAll => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(fid) = rt.desk.fences.get(i).map(|f| f.id) {
                        let _ = snapshot::snapshot_before(rt, "同步栅栏外观");
                        let before = rt.desk.clone();
                        match commands::apply_appearance_to_all(&mut rt.desk, fid) {
                            Ok(n) if n > 0 => {
                                if persist::commit_or_rollback(rt, before, "同步栅栏外观") {
                                    reanchor_fences(rt);
                                    show_toast(
                                        rt,
                                        format!("已将当前外观应用到其余 {n} 个栅栏"),
                                        ToastAction::Info,
                                    );
                                }
                            }
                            Ok(_) => {
                                show_toast(rt, "所有栅栏已与当前外观一致", ToastAction::Info);
                            }
                            Err(e) => {
                                tracing::warn!("应用外观到全部栅栏失败: {e}");
                            }
                        }
                    }
                }
                ConsoleZone::SettingGap(dir) => {
                    let v = rt.desk.settings.fence_gap;
                    let nv = (v + dir as f32 * 4.0).clamp(4.0, 48.0);
                    if (nv - v).abs() > 0.01 {
                        rt.desk.settings.fence_gap = nv;
                        let _ = rt.store.save(&rt.desk);
                    }
                }
                ConsoleZone::SettingInset(dir) => {
                    let v = rt.desk.settings.desktop_inset;
                    let nv = (v + dir as f32 * 4.0).clamp(0.0, 48.0);
                    if (nv - v).abs() > 0.01 {
                        rt.desk.settings.desktop_inset = nv;
                        // 安全区变了：重新夹一遍现有栅栏位置（可能往里收），再统一保存。
                        reanchor_fences(rt);
                        let _ = rt.store.save(&rt.desk);
                    }
                }
                ConsoleZone::ResetConsoleSize => {
                    rt.desk.console_size = None;
                    let _ = rt.store.save(&rt.desk);
                    tracing::info!("控制中心尺寸已重置为屏幕 1/3");
                }
                ConsoleZone::ToggleAutostart => {
                    let enable = !rt.desk.settings.autostart;
                    match crate::autostart::set_enabled(enable) {
                        Ok(()) => {
                            rt.desk.settings.autostart = enable;
                            let _ = rt.store.save(&rt.desk);
                        }
                        Err(e) => tracing::warn!("开机自启设置失败: {e}"),
                    }
                }
                ConsoleZone::ToggleFenceFold => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    toggle_fence_fold(rt, i);
                }
                ConsoleZone::RenameFence => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    start_inplace_rename_at(
                        rt,
                        EditTarget::FenceTitle { fence: i },
                        rt.console_rename_rect,
                    );
                }
                ConsoleZone::GridResetAuto => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.grid_cols = 0;
                        f.appearance.grid_rows = 0;
                        f.bounds.h = 0.0;
                        let _ = rt.store.save(&rt.desk);
                    }
                }
                ConsoleZone::SortFence(by) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(fid) = rt.desk.fences.get(i).map(|f| f.id) {
                        let before = rt.desk.clone();
                        match commands::sort_fence_icons(&mut rt.desk, fid, by) {
                            Ok(true) => {
                                if commit_or_rollback(rt, before, "栅栏排序") {
                                    show_toast(rt, "已重新排序栅栏项目", ToastAction::Info);
                                }
                            }
                            Ok(false) => {}
                            Err(_) => {
                                show_toast(rt, "只读镜像栅栏不支持手动排序", ToastAction::Info);
                            }
                        }
                    }
                }
                ConsoleZone::OpenPortalFolder => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(dir) = rt.desk.fences.get(i).and_then(|f| f.storage_path.clone()) {
                        open_folder_in_explorer(&dir);
                    }
                }
                ConsoleZone::DetachPortal => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if rt
                        .desk
                        .fences
                        .get(i)
                        .is_some_and(|f| f.kind == FenceKind::FolderPortal)
                    {
                        let _ = crate::snapshot::snapshot_before(rt, "转为普通栅栏");
                        let before = rt.desk.clone();
                        let fid = rt.desk.fences[i].id;
                        rt.desk.fences[i].kind = FenceKind::Manual;
                        rt.desk.fences[i].storage_path = None;
                        rt.desk.fences[i].suppressed_paths.clear();
                        rt.portal_unavailable.remove(&fid);
                        if commit_or_rollback(rt, before, "转为普通栅栏") {
                            show_toast(
                                rt,
                                "已解除文件夹链接并转为普通栅栏（原目录文件不受影响）",
                                ToastAction::Info,
                            );
                        }
                    }
                }
                ConsoleZone::CleanInvalidRefs => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some((fid, read_only, bad_ids)) = rt.desk.fences.get(i).map(|f| {
                        let ids: Vec<String> = f
                            .icon_ids
                            .iter()
                            .filter(|id| rt.desk.icons.get(*id).is_some_and(|ic| ic.invalid))
                            .cloned()
                            .collect();
                        (f.id, f.kind.is_read_only(), ids)
                    }) && !read_only
                        && !bad_ids.is_empty()
                    {
                        let before = rt.desk.clone();
                        let action = UndoAction::RestoreItems {
                            items: crate::history::capture_items_in_fence(rt, i, &bad_ids),
                        };
                        record(rt, "清理失效引用", action);
                        if let Ok((removed, orphaned)) =
                            commands::remove_from_fence(&mut rt.desk, fid, &bad_ids)
                            && !removed.is_empty()
                        {
                            prune_unreferenced_icons(rt, &orphaned);
                            if commit_or_rollback(rt, before, "清理失效引用") {
                                show_toast(
                                    rt,
                                    format!("已清理 {} 个失效引用", removed.len()),
                                    ToastAction::Undo,
                                );
                            }
                        } else {
                            rt.desk = before;
                        }
                    }
                }
                ConsoleZone::FenceLayout(l) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    let prev_layout = rt.desk.fences.get(i).map(|f| f.appearance.layout);
                    if prev_layout == Some(l) {
                        // 已是目标布局，无需重复改写尺寸。
                    } else {
                        let from_h = rt
                            .last_layout_h
                            .get(i)
                            .copied()
                            .filter(|&h| h > 1.0)
                            .or_else(|| rt.desk.fences.get(i).map(|f| f.bounds.h))
                            .unwrap_or(160.0)
                            .max(1.0);
                        match l {
                            FenceLayout::List => {
                                let cur_bounds =
                                    rt.desk.fences.get(i).map(|f| f.bounds).unwrap_or_default();
                                let place = fence_placement(rt, &cur_bounds);
                                let (lw, lh) = default_list_size(rt.theme.scale, &place);
                                if let Some(f) = rt.desk.fences.get_mut(i) {
                                    f.appearance.layout = l;
                                    f.sidebar_collapsed = false;
                                    f.scroll = 0.0;
                                    f.bounds.w = lw;
                                    // 默认列表布局栅栏：1/4 屏宽 × 1/4 屏高。
                                    f.bounds.h = lh;
                                }
                            }
                            FenceLayout::Grid => {
                                let w = grid_auto_width(rt, i);
                                if let Some(f) = rt.desk.fences.get_mut(i) {
                                    f.appearance.layout = l;
                                    f.sidebar_collapsed = false;
                                    f.scroll = 0.0;
                                    f.bounds.w = w;
                                    // 切到网格时重置为自适应高度（按新列数与内容行数或固定行数动态贴合）。
                                    f.bounds.h = 0.0;
                                }
                            }
                            FenceLayout::Sidebar => {
                                let cur_bounds =
                                    rt.desk.fences.get(i).map(|f| f.bounds).unwrap_or_default();
                                let wa = fence_placement(rt, &cur_bounds);
                                if let Some(f) = rt.desk.fences.get_mut(i) {
                                    f.appearance.layout = l;
                                    f.sidebar_collapsed = false;
                                    f.scroll = 0.0;
                                    // 侧边栏不支持折叠，切入时自动展开。
                                    if f.state == FenceState::Folded {
                                        f.state = FenceState::Expanded;
                                    }
                                    let b = sidebar_dock_rect(rt.theme.scale, f, &wa);
                                    f.bounds =
                                        clamp_sidebar_work_rect(b, wa, f.appearance.sidebar_pos);
                                }
                            }
                        }
                        rt.grid_peek = None;
                        rt.peek_unfold = None;
                        rt.peek_pending = None;
                        reanchor_fences(rt);
                        rt.fold_anim = Some(FoldAnim {
                            fence: i,
                            from_h,
                            t0: Instant::now(),
                            dur: 0.16,
                        });
                        arm_anim_timer(rt);
                        let sig = current_topology_signature(rt);
                        rt.desk.record_monitor_layout(&sig);
                        let _ = rt.store.save(&rt.desk);
                    }
                }
                ConsoleZone::FenceCellSize(size) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    let s = rt.theme.scale;
                    let vw = rt.vw;
                    // 自动列数时：按旧格宽算当前列数，切档后按新格宽回推宽度，
                    // 保持"列数不变"——否则切到大档会突然少一列、内容溢出。
                    let prev = rt.desk.fences.get(i).map(|f| {
                        (
                            f.appearance.cell,
                            f.appearance.layout,
                            f.appearance.grid_cols,
                            f.bounds.w,
                            f.appearance.padding,
                        )
                    });
                    if let Some((old_cell, layout, cols, w, pad)) = prev
                        && let Some(f) = rt.desk.fences.get_mut(i)
                    {
                        f.appearance.cell = size;
                        if layout == FenceLayout::Grid && cols == 0 && w > 0.0 {
                            let old_w = sylva_core::layout::cell_metrics(
                                old_cell,
                                f.appearance.show_labels,
                                s,
                            )
                            .cell_w;
                            let new_w =
                                sylva_core::layout::cell_metrics(size, f.appearance.show_labels, s)
                                    .cell_w;
                            let n = (((w - 2.0 * pad * s) / old_w).floor() as usize).max(1);
                            f.bounds.w = (n as f32 * new_w + 2.0 * pad * s)
                                .min(vw.max(MIN_FENCE_W * s))
                                .round();
                        }
                    }
                    // 档位变了，宽高再按固定行列约束重算一遍。
                    resize_fence_to_grid(rt, i);
                    // 侧边栏 Dock 的厚度由图标尺寸派生，切档后重新停靠一次。
                    if rt
                        .desk
                        .fences
                        .get(i)
                        .is_some_and(|f| f.appearance.layout == FenceLayout::Sidebar)
                    {
                        let _ = reanchor_fences(rt);
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceStyle(style) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.bg_style = style;
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceTint(tint) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.tint = tint;
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceShowTitle(show) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.show_title = show;
                    }
                    resize_fence_to_grid(rt, i);
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceOverflow(mode) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.overflow = mode;
                    }
                    // 切换后不再是展开态（换行模式没有溢出格）
                    rt.grid_peek = None;
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceShowLabels(show) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.show_labels = show;
                    }
                    resize_fence_to_grid(rt, i);
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceIconShape(shape) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.icon_shape = shape;
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceHoverEffect(effect) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.hover_effect = effect;
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceHidden(hidden) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.hidden = hidden;
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceHideClassified(hide) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    let before = rt.desk.clone();
                    let changed = if let Some(f) = rt.desk.fences.get_mut(i)
                        && f.kind == FenceKind::DesktopInbox
                    {
                        f.appearance.hide_classified = hide;
                        true
                    } else {
                        false
                    };
                    if changed && persist::commit_or_rollback(rt, before, "切换收件箱已归类过滤")
                    {
                        rt.selected.clear();
                        rt.hover = None;
                        rt.grid_peek = None;
                        reanchor_fences(rt);
                    }
                }
                ConsoleZone::GridPicker(cols, rows) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.grid_cols = cols.clamp(1, 8);
                        f.appearance.grid_rows = rows.clamp(1, 8);
                    }
                    resize_fence_to_grid(rt, i);
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceGridCols(delta) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.grid_cols = step_grid_value(f.appearance.grid_cols, delta);
                    }
                    resize_fence_to_grid(rt, i);
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceGridRows(delta) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.grid_rows = step_grid_value(f.appearance.grid_rows, delta);
                    }
                    // 行数变化同步改栅栏实际高度；0 = 自动高度。
                    resize_fence_to_grid(rt, i);
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceOpacity(opacity) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.fill_opacity = opacity.clamp(0.0, 1.0);
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceCustomColor => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    let initial = rt.desk.fences.get(i).and_then(|f| f.appearance.tint);
                    if let Some(rgb) = pick_tint(rt.hwnd, initial)
                        && let Some(f) = rt.desk.fences.get_mut(i)
                    {
                        f.appearance.tint = Some(rgb);
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::FenceSidebarPos(pos) => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    let cur_bounds = rt.desk.fences.get(i).map(|f| f.bounds).unwrap_or_default();
                    let wa = fence_placement(rt, &cur_bounds);
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.sidebar_pos = pos;
                        // 位置切换：重新停靠到新的一侧（保留桌面安全区边距）
                        if f.appearance.layout == FenceLayout::Sidebar {
                            let b = sidebar_dock_rect(rt.theme.scale, f, &wa);
                            f.bounds = clamp_sidebar_work_rect(b, wa, f.appearance.sidebar_pos);
                        }
                    }
                    let _ = rt.store.save(&rt.desk);
                }
                ConsoleZone::AddFence => {
                    // 新建栅栏：空白栅栏（手动成员）或链接文件夹（门户）。
                    match add_fence_menu(rt.hwnd) {
                        Some(AddFenceAction::Blank) => create_blank_fence(rt),
                        Some(AddFenceAction::DesktopInbox) => create_desktop_inbox(rt),
                        Some(AddFenceAction::LinkedFolder) => {
                            if let Some(dir) = pick_folder(rt.hwnd) {
                                if let Err(e) = crate::snapshot::snapshot_before(rt, "新增栅栏")
                                {
                                    tracing::warn!("新增栅栏前保存快照失败，取消操作: {e}");
                                    return None;
                                }
                                let before = rt.desk.clone();
                                // 用文件夹名作为栅栏标题
                                let title = std::path::Path::new(&dir)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| format!("栅栏 {}", rt.desk.next_fence_id()));
                                let id = rt.desk.next_fence_id();
                                let bounds = default_fence_bounds(rt);
                                rt.desk.fences.push(Fence {
                                    id,
                                    title: Some(title),
                                    monitor_id: 0,
                                    bounds,
                                    state: FenceState::Expanded,
                                    icon_ids: Vec::new(),
                                    appearance: FenceAppearance::default_grid(),
                                    kind: FenceKind::FolderPortal,
                                    scroll: 0.0,
                                    storage_path: Some(dir),
                                    sidebar_collapsed: false,
                                    suppressed_paths: Vec::new(),
                                });
                                rt.selected_fence = rt.desk.fences.len() - 1;
                                // 立即同步链接文件夹内容
                                if reconcile_fences(rt) {
                                    tracing::info!("新栅栏已链接文件夹并同步内容");
                                }
                                commit_or_rollback(rt, before, "新增栅栏");
                            }
                        }
                        None => {}
                    }
                }
                ConsoleZone::RemoveFence => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if let Some(f) = rt.desk.fences.get(i) {
                        if f.kind == FenceKind::DesktopInbox {
                            show_toast(
                                rt,
                                "桌面收件箱为系统桌面镜像，不支持删除（可隐藏）",
                                ToastAction::Info,
                            );
                        } else {
                            rt.confirm_delete_fence = Some(f.id);
                        }
                    }
                }
                ConsoleZone::ConfirmDeleteFence => {
                    rt.confirm_delete_fence = None;
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    if i < rt.desk.fences.len() {
                        delete_fence_at(rt, i);
                    }
                }
                ConsoleZone::CancelDeleteFence => {
                    rt.confirm_delete_fence = None;
                }
                ConsoleZone::ChangeStoragePath => {
                    let i = rt
                        .selected_fence
                        .min(rt.desk.fences.len().saturating_sub(1));
                    let new_dir = {
                        let _modal = WatchdogModalGuard::enter();
                        pick_folder(rt.hwnd)
                    };
                    if let Some(new_dir) = new_dir {
                        change_fence_storage(rt, i, &new_dir);
                    }
                }
            }
        }
        OverlayEvent::ConsoleControlDrag { zone } => {
            let i = rt
                .selected_fence
                .min(rt.desk.fences.len().saturating_sub(1));
            match zone {
                ConsoleZone::FenceOpacity(v) => {
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.fill_opacity = v.clamp(0.0, 1.0);
                    }
                }
                ConsoleZone::GridPicker(cols, rows) => {
                    if let Some(f) = rt.desk.fences.get_mut(i) {
                        f.appearance.grid_cols = cols.clamp(1, 8);
                        f.appearance.grid_rows = rows.clamp(1, 8);
                    }
                    resize_fence_to_grid(rt, i);
                }
                _ => {}
            }
        }
        OverlayEvent::ConsoleControlDragEnd => {
            let _ = rt.store.save(&rt.desk);
        }
        OverlayEvent::ConsoleScroll { delta, pos } => {
            // 光标在左侧栅栏列表上 → 滚列表；否则三页（系统/恢复/栅栏）统一滚右侧卡片区。
            let s = rt.theme.scale;
            let in_list = rt.console_list_view.is_some_and(|r| {
                pos.0 >= r.x && pos.0 <= r.x + r.w && pos.1 >= r.y && pos.1 <= r.y + r.h
            });
            if in_list {
                let step = CONSOLE_FENCE_ROW_H * s;
                let max = rt.fence_scroll_max;
                rt.fence_scroll = (rt.fence_scroll - (delta as f32 / 120.0) * step).clamp(0.0, max);
            } else {
                let step = 36.0 * s;
                rt.detail_scroll = (rt.detail_scroll - (delta as f32 / 120.0) * step)
                    .clamp(0.0, rt.detail_scroll_max);
            }
        }
        OverlayEvent::ConsoleHover { zone } => {
            // 控件悬停：存下供下一帧绘制高亮（仅展开面板内上报）
            rt.console_hover = zone;
        }
        OverlayEvent::KeyDown {
            vk,
            ctrl,
            shift,
            alt,
        } => {
            // 1) 快捷键录制模式优先拦截按键。
            if let Some(action) = rt.recording_hotkey {
                if vk == VK_ESCAPE.0 as u32 {
                    rt.recording_hotkey = None;
                } else if !matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
                    let mut mods = 0u32;
                    if alt {
                        mods |= sylva_core::config::HK_MOD_ALT;
                    }
                    if ctrl {
                        mods |= sylva_core::config::HK_MOD_CTRL;
                    }
                    if shift {
                        mods |= sylva_core::config::HK_MOD_SHIFT;
                    }
                    if let Some(spec) = sylva_core::config::format_hotkey(mods, vk) {
                        rt.desk
                            .settings
                            .hotkeys
                            .set_spec(action, Some(spec.clone()));
                        rt.recording_hotkey = None;
                        apply_hotkeys(rt);
                        let _ = rt.store.save(&rt.desk);
                        let hk_id = hotkey_id_for(action);
                        let msg = if rt.hotkey_conflicts.contains(&hk_id) {
                            format!("热键 {spec} 已被其他程序占用，请换一组组合键")
                        } else {
                            format!("已更新「{}」为 {spec}", action.label())
                        };
                        show_toast(rt, msg, ToastAction::Info);
                    } else {
                        show_toast(
                            rt,
                            "请同时按下修饰键（Ctrl/Alt/Shift）与字母/数字/F1-F12",
                            ToastAction::Info,
                        );
                    }
                }
            } else if rt.search_query.is_some() {
                // 2) 顶部全局搜索面板激活态：↑↓ 选择下拉结果，Enter 打开选中项，Esc 关闭。
                if vk == VK_ESCAPE.0 as u32 {
                    close_search_bar(rt);
                } else if vk == VK_BACK.0 as u32 {
                    if let Some(q) = rt.search_query.as_mut() {
                        q.pop();
                    }
                    rt.search_selected = 0;
                    rt.search_hover = None;
                } else if vk == VK_UP.0 as u32 {
                    rt.search_selected = rt.search_selected.saturating_sub(1);
                } else if vk == VK_DOWN.0 as u32 {
                    let q = format!(
                        "{}{}",
                        rt.search_query.as_deref().unwrap_or_default(),
                        rt.search_comp
                    );
                    let total = crate::scene::collect_search_matches(rt, &q).len().min(8);
                    if total > 0 {
                        rt.search_selected = (rt.search_selected + 1).min(total - 1);
                    }
                } else if vk == VK_RETURN.0 as u32 {
                    launch_selected_search_match(rt);
                    close_search_bar(rt);
                } else if ctrl && vk == b'F' as u32 {
                    close_search_bar(rt);
                }
            } else if ctrl && vk == b'F' as u32 && rt.edit.is_none() {
                // 3) Ctrl+F 打开顶部即时搜索条。
                open_search_bar(rt);
            } else if ctrl && vk == b'Z' as u32 && rt.edit.is_none() {
                undo_last(rt);
            } else if ctrl && vk == b'A' as u32 && rt.edit.is_none() {
                // 全选当前栅栏（悬停所在栅栏，否则控制中心选中的栅栏）
                select_all_in_fence(rt);
            } else if ctrl && vk == b'C' as u32 && rt.edit.is_none() && !rt.selected.is_empty() {
                let paths = selected_paths(rt);
                if !paths.is_empty() {
                    set_clipboard_paths(&paths);
                    show_toast(
                        rt,
                        format!("已复制 {} 项到剪贴板", paths.len()),
                        ToastAction::Info,
                    );
                }
            } else if ctrl && vk == b'V' as u32 && rt.edit.is_none() {
                paste_into_active_fence(rt);
            } else if vk == VK_RETURN.0 as u32 && rt.edit.is_none() && !rt.selected.is_empty() {
                open_selected(rt);
            } else if rt.edit.is_none()
                && (vk == VK_LEFT.0 as u32
                    || vk == VK_RIGHT.0 as u32
                    || vk == VK_UP.0 as u32
                    || vk == VK_DOWN.0 as u32)
            {
                navigate_selection(rt, vk, shift);
            } else if vk == VK_DELETE.0 as u32 && rt.edit.is_none() && !rt.selected.is_empty() {
                // 只移除引用，不删磁盘文件（与右键「移出栅栏」同义）
                remove_selected(rt);
            } else if vk == VK_F2.0 as u32 && rt.edit.is_none() {
                rename_first_selected(rt);
            } else if vk == VK_ESCAPE.0 as u32 && rt.edit.is_none() && rt.grid_peek.is_some() {
                // Esc 优先收起溢出的九宫格展开态
                rt.grid_peek = None;
            } else if vk == VK_ESCAPE.0 as u32 && rt.edit.is_none() && rt.desk.console_open {
                // Esc 关闭控制中心（避免展开后"困在里面"）
                rt.desk.console_open = false;
                start_panel_tween(rt, 0.0);
                let _ = rt.store.save(&rt.desk);
            } else {
                edit_key(rt, vk, ctrl);
            }
        }
        OverlayEvent::Char { ch } => {
            if let Some(q) = rt.search_query.as_mut() {
                if ch >= 0x20
                    && let Some(c) = char::from_u32(ch as u32)
                {
                    q.push(c);
                    rt.search_selected = 0;
                    rt.search_hover = None;
                }
            } else {
                edit_char(rt, ch);
            }
        }
        OverlayEvent::EditCaret { x } => {
            // 鼠标点编辑框内文本：光标跳到对应字符（不触发「点击别处提交」，
            // 该事件由 overlay 命中模型把框内点击单独路由而来）
            edit_click(rt, x);
        }
        OverlayEvent::ImeStart => {
            if rt.search_query.is_some() {
                rt.search_comp.clear();
            } else if let Some(e) = rt.edit.as_mut() {
                e.composing = true;
                e.comp.clear();
                position_ime_window(rt);
            }
        }
        OverlayEvent::ImeCompose { text, caret } => {
            if rt.search_query.is_some() {
                rt.search_comp = text;
                let _ = caret;
            } else if let Some(e) = rt.edit.as_mut() {
                e.composing = true;
                e.comp = text;
                let _ = caret;
                position_ime_window(rt);
            }
        }
        OverlayEvent::ImeResult { text } => {
            if let Some(q) = rt.search_query.as_mut() {
                q.push_str(&text);
                rt.search_comp.clear();
                rt.search_selected = 0;
                rt.search_hover = None;
            } else if let Some(e) = rt.edit.as_mut() {
                e.committing = true;
                e.commit_ime(&text);
                e.committing = false;
                e.composing = false;
            }
        }
        OverlayEvent::ImeEnd => {
            if rt.search_query.is_some() {
                rt.search_comp.clear();
            } else if let Some(e) = rt.edit.as_mut() {
                e.composing = false;
                e.comp.clear();
            }
        }
        OverlayEvent::OverlayFocusLost => {
            clear_drag_feedback(rt);
            rt.recording_hotkey = None;
            // 焦点离开 overlay：内联编辑失焦（待办输入/便签提交文本，重命名提交）
            dismiss_edit(rt);
        }
        OverlayEvent::ConsoleMove { pos } => {
            // 拖动标题栏移动面板：夹在虚拟屏内，避免拖出屏幕后找不回来。
            let (sw, sh) = primary_screen_size();
            let cur = console_geometry(
                &rt.desk,
                &rt.theme,
                rt.vw,
                rt.vh,
                1.0,
                rt.console_page,
                sw,
                sh,
            );
            rt.desk.console_pos = Some(Vec2 {
                x: pos.0.clamp(0.0, (rt.vw - cur.w).max(0.0)),
                y: pos.1.clamp(0.0, (rt.vh - cur.h).max(0.0)),
            });
        }
        OverlayEvent::ConsoleDragEnd => {
            // 拖动结束：持久化面板位置
            if let Err(e) = rt.store.save(&rt.desk) {
                tracing::warn!("控制台位置持久化失败: {e}");
            }
        }
        OverlayEvent::ConsoleResize { rect } => {
            // 拖右/下边缘缩放面板：宽度直接生效；高度按 panel 进度反解为完整展开高度。
            let s = rt.theme.scale;
            let panel = rt.console_anim.panel.max(0.1);
            let full_w = rect.2.max(CONSOLE_MIN_W * s);
            let full_h = (rect.3 / panel).max(CONSOLE_MIN_H * s);
            rt.desk.console_size = Some((full_w, full_h));
        }
        OverlayEvent::ConsoleResizeEnd => {
            // 缩放结束：持久化面板尺寸
            if let Err(e) = rt.store.save(&rt.desk) {
                tracing::warn!("控制台尺寸持久化失败: {e}");
            }
        }
        OverlayEvent::ConsoleToggle => {
            // 热键 Ctrl+Alt+T：展开/折叠面板（胶囊始终可见，热键只是切换形态）
            let open = !rt.desk.console_open;
            rt.desk.console_open = open;
            if let Err(e) = rt.store.save(&rt.desk) {
                tracing::warn!("控制台状态持久化失败: {e}");
            }
            if open {
                start_panel_tween(rt, 1.0);
            } else {
                start_panel_tween(rt, 0.0);
            }
        }
        OverlayEvent::QuickHideToggle => {
            toggle_quick_hide(rt);
        }
        OverlayEvent::SearchToggle => {
            if rt.search_query.is_some() {
                close_search_bar(rt);
            } else {
                open_search_bar(rt);
            }
        }
        OverlayEvent::SearchResultClick { fence, icon } => {
            launch_fence_icon(rt, fence, icon);
            close_search_bar(rt);
        }
        OverlayEvent::SearchResultHover { index } => {
            rt.search_hover = index;
            if let Some(idx) = index {
                rt.search_selected = idx;
            }
        }
        OverlayEvent::ToastAction => {
            match rt.toast.as_ref().map(|t| t.action) {
                Some(ToastAction::Undo) => {
                    undo_last(rt);
                    tracing::info!("toast 撤销：已恢复上一步删除/移出");
                }
                Some(ToastAction::DismissOnboarding) => {
                    rt.desk.settings.onboarding_dismissed = true;
                    let _ = rt.store.save(&rt.desk);
                }
                _ => {}
            }
            clear_toast(rt);
        }
        OverlayEvent::ToastExpired => {
            clear_toast(rt);
        }
        OverlayEvent::SystemShutdown => {
            // 系统注销/关机：同步恢复真实桌面图标（动态查找当前 DefView，防 Explorer 重启失效）。
            rt.hierarchy.restore_icons();
            tracing::warn!("系统注销/关机，已恢复真实桌面图标");
        }
        OverlayEvent::SystemThemeChanged => {
            refresh_runtime_theme(rt);
        }
        OverlayEvent::TrayToggle => {
            let open = !rt.desk.console_open;
            if open {
                rt.quick_hide = false;
            }
            rt.desk.console_open = open;
            let _ = rt.store.save(&rt.desk);
            start_panel_tween(rt, if open { 1.0 } else { 0.0 });
        }
        OverlayEvent::OpenConsole => {
            rt.quick_hide = false;
            rt.desk.console_open = true;
            let _ = rt.store.save(&rt.desk);
            start_panel_tween(rt, 1.0);
        }
        OverlayEvent::TrayMenu => {
            let _modal = WatchdogModalGuard::enter();
            handle_tray_menu(rt);
        }
        OverlayEvent::DesktopMenu => {
            let _modal = WatchdogModalGuard::enter();
            handle_desktop_menu(rt);
        }
        OverlayEvent::DesktopDoubleClick => {
            if !rt.desk.desktop_mode && rt.desk.settings.double_click_hide {
                toggle_quick_hide(rt);
            }
        }
        OverlayEvent::EditCommitted => {
            // 就地重命名提交后的注入事件：数据已改好，这里只需让尾部重建场景。
        }
        OverlayEvent::AnimTick => {
            // 动画帧：推进面板/行补间；全部结束后停用定时器，回到空闲 0% CPU。
            // 加安全上限：任何状态机异常都不得让 16ms 定时器永久运行（否则持续
            // 全量重绘、日志暴涨，Windows 会以应用无响应终止进程）。
            if rt.anim_started.is_none() {
                rt.anim_started = Some(Instant::now());
            }
            let still = advance_anim(rt);
            let elapsed = rt
                .anim_started
                .map(|t| t.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            if still && elapsed > 2.0 {
                tracing::warn!(elapsed, "动画运行超过 2s，强制停止以避免无响应");
                rt.icon_hover = None;
                rt.desktop_fade = None;
                rt.fence_tweens.clear();
                rt.fold_anim = None;
                if let Some(pt) = rt.console_anim.panel_tween.take() {
                    rt.console_anim.panel = pt.to;
                }
                unsafe { (*rt.overlay_ptr).set_anim_active(false) };
                rt.anim_started = None;
            } else if !still {
                unsafe { (*rt.overlay_ptr).set_anim_active(false) };
                rt.anim_started = None;
            }
        }
        OverlayEvent::DesktopChanged => {
            // 监听线程经防抖后报“有变化”：触发后台异步同步，绝不在 UI 线程阻塞 read_dir / exists。
            spawn_background_sync(rt);
            redraw = false;
        }
        OverlayEvent::SyncDiff(diff) => {
            rt.sync_inflight = false;
            rt.sync_started = None;
            let before = rt.desk.clone();
            let changed = apply_sync_diff(rt, &diff);
            if changed {
                commit_or_rollback(rt, before, "周期同步");
            }
            redraw = changed;
        }
        OverlayEvent::SyncLibrary => {
            spawn_background_sync(rt);
            const IDLE_TRIM_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
            const TRIM_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);
            if rt.last_activity.elapsed() >= IDLE_TRIM_AFTER
                && rt.last_trim.elapsed() >= TRIM_MIN_INTERVAL
            {
                rt.last_trim = std::time::Instant::now();
                watchdog::phase(watchdog::TRIM);
                memory::trim();
                watchdog::phase(watchdog::HANDLE);
            }
            redraw = false;
        }
        OverlayEvent::DpiChanged { dpi } => {
            // 所在显示器 DPI 变化（Per-Monitor v2）：重算主题缩放（覆盖旧的缩放
            // 字段），并重排栅栏——侧边栏停靠尺寸随缩放变化，普通栅栏夹回屏内。
            let (primary_w, primary_h) = primary_screen_size();
            let scale = theme_scale_for(dpi, primary_w as u32, primary_h as u32);
            if (scale - rt.theme.scale).abs() < 1e-4 {
                // DPI 实际未变（PerMonitorV2 下窗口跨显示器移动也可能触发）：
                // 无需重画。
                redraw = false;
            } else {
                let mut t = base_theme_for_desk(&rt.desk);
                apply_theme_scale(&mut t, scale);
                rt.theme = t;
                if let Err(e) = rt.compositor.set_theme(&rt.theme) {
                    tracing::warn!("DPI 变化后重建文本格式失败: {e}");
                }
                if reanchor_fences(rt) {
                    let _ = rt.store.save(&rt.desk);
                }
                tracing::info!(dpi, scale, "DPI 变化：主题已重缩放并重排栅栏");
            }
        }
        OverlayEvent::DisplayChange => {
            // 多显示器拓扑/分辨率变化（含多屏拔插切换回单屏）：
            // 1. 先保存旧拓扑下各栅栏位置；
            // 2. 重设 overlay 虚拟屏尺寸，并按虚拟屏原点偏移平移仍在屏上的栅栏；
            // 3. 若新拓扑有历史记忆则自动还原，否则夹回存活显示器工作区并消解重叠。
            let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
            let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
            let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) } as u32;
            let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) } as u32;
            let old_origin = rt.origin;
            let new_origin = (vx as f32, vy as f32);
            let monitors = enumerate_all_monitors();
            let new_sig = if monitors.is_empty() {
                current_topology_signature(rt)
            } else {
                sylva_core::model::monitor_topology_signature(&monitors)
            };
            let geom_changed = (vw as f32 - rt.vw).abs() > 0.5
                || (vh as f32 - rt.vh).abs() > 0.5
                || new_origin.0 != old_origin.0
                || new_origin.1 != old_origin.1;
            let topo_changed = geom_changed || new_sig != rt.last_topology_sig;
            if topo_changed {
                if !rt.last_topology_sig.is_empty() && rt.last_topology_sig != new_sig {
                    rt.desk.record_monitor_layout(&rt.last_topology_sig);
                }
                unsafe { (*rt.overlay_ptr).resize(vx, vy, vw, vh) };
                rt.vw = vw as f32;
                rt.vh = vh as f32;
                rt.origin = new_origin;
                // 若虚拟屏原点变化（例如拔掉左侧/上方副屏），平移栅栏保持主屏栅栏物理位置不变。
                let dx = old_origin.0 - new_origin.0;
                let dy = old_origin.1 - new_origin.1;
                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                    for f in &mut rt.desk.fences {
                        f.bounds.x += dx;
                        f.bounds.y += dy;
                    }
                    if let Some(p) = rt.desk.console_pos.as_mut() {
                        p.x += dx;
                        p.y += dy;
                    }
                }
                // 屏幕尺寸变化后重新计算字体/控件缩放（DPI 不变也要重算）。
                let dpi = unsafe { GetDpiForWindow(rt.hwnd) };
                let (primary_w, primary_h) = primary_screen_size();
                let scale = theme_scale_for(dpi, primary_w as u32, primary_h as u32);
                if (scale - rt.theme.scale).abs() > 1e-4 {
                    let mut t = base_theme_for_desk(&rt.desk);
                    apply_theme_scale(&mut t, scale);
                    rt.theme = t;
                    if let Err(e) = rt.compositor.set_theme(&rt.theme) {
                        tracing::warn!("显示尺寸变化后重建文本格式失败: {e}");
                    }
                    tracing::info!(dpi, scale, "显示尺寸变化：主题已按新屏幕重新缩放");
                }
                // 控制中心位置同样夹回新虚拟屏内，避免副屏断开后失联。
                if rt.desk.console_pos.is_some() {
                    let cur = console_geometry(
                        &rt.desk,
                        &rt.theme,
                        rt.vw,
                        rt.vh,
                        1.0,
                        rt.console_page,
                        primary_w,
                        primary_h,
                    );
                    if let Some(p) = rt.desk.console_pos.as_mut() {
                        p.x = p.x.clamp(0.0, (rt.vw - cur.w).max(0.0));
                        p.y = p.y.clamp(0.0, (rt.vh - cur.h).max(0.0));
                    }
                }
                let restored_topo = rt.desk.restore_monitor_layout(&new_sig);
                let reanchored = reanchor_fences(rt);
                let separated = if !rt.desk.settings.allow_fence_overlap {
                    resolve_overlaps(rt)
                } else {
                    false
                };
                rt.last_topology_sig = new_sig.clone();
                if !restored_topo {
                    rt.desk.record_monitor_layout(&new_sig);
                }
                if restored_topo || reanchored || separated || dx.abs() > 0.5 || dy.abs() > 0.5 {
                    let _ = rt.store.save(&rt.desk);
                }
                let mon_cnt = monitors.len().max(1);
                let toast_msg = if restored_topo {
                    format!("已自动还原 {mon_cnt} 屏布局")
                } else if mon_cnt == 1 {
                    "已切换为单屏模式，副屏栅栏已自动移回主屏".to_string()
                } else {
                    format!("已检测到 {mon_cnt} 台显示器，栅栏布局已适配")
                };
                show_toast(rt, toast_msg, ToastAction::Info);
                tracing::info!(
                    vx,
                    vy,
                    vw,
                    vh,
                    monitors = mon_cnt,
                    restored_topo,
                    "显示拓扑变化：overlay 已重设并同步多屏栅栏布局"
                );
            }
        }
        OverlayEvent::SidebarReorderDrag {
            fence,
            icon,
            mx,
            my,
        } => {
            if rt
                .desk
                .fences
                .get(fence)
                .is_some_and(|f| !f.kind.is_read_only())
            {
                rt.sidebar_reorder = Some((fence, icon, mx, my));
            }
            redraw = true;
        }
        OverlayEvent::SidebarReorderEnd { fence, from, to } => {
            rt.sidebar_reorder = None;
            rt.reorder_slot_order.clear();
            rt.current_icon_positions.clear();
            let fence_id = rt.desk.fences.get(fence).map(|f| f.id);
            let read_only = rt
                .desk
                .fences
                .get(fence)
                .map(|f| f.kind.is_read_only())
                .unwrap_or(true);
            if !read_only
                && let Some(fid) = fence_id
                && from != to
            {
                let before = rt.desk.clone();
                let n = rt.desk.fences[fence].icon_ids.len();
                let dst = if to > from { to - 1 } else { to }.min(n.saturating_sub(1));
                if let Ok(true) = commands::reorder_icon(&mut rt.desk, fid, from, dst) {
                    commit_or_rollback(rt, before, "侧边栏排序");
                    tracing::info!(from, dst, "侧边栏图标已重排");
                }
            }
            redraw = true;
        }
    }

    if !redraw {
        return None;
    }

    watchdog::phase(watchdog::SCENE);
    let scene = build_scene(rt, Instant::now());
    let ups = std::mem::take(&mut rt.pending_uploads);
    let upload_refs: Vec<(u64, &IconData)> = ups.iter().map(|(id, d)| (*id, d)).collect();
    watchdog::phase(watchdog::PRESENT);
    watchdog::frame();
    if let Err(e) = rt.compositor.present(&scene, &upload_refs) {
        if Compositor::is_device_lost(&e) {
            tracing::warn!("检测到 GPU 设备丢失，正在自动重建合成器: {e}");
            if recover_gpu_compositor(rt, &scene) {
                tracing::info!("GPU 合成器自动恢复成功");
            }
        } else {
            tracing::warn!("重绘失败: {e}");
        }
    }
    watchdog::phase(watchdog::HIT);
    let model = hit_model_from(&rt.theme, &scene, &rt.desk);
    sync_drop_target(rt, &model);
    Some(model)
}

/// GPU 设备丢失恢复（TDR / 驱动更新 / 休眠 / RDP 重连）：重建合成器并重传全部存活位图。
fn recover_gpu_compositor(rt: &mut Runtime, scene: &Scene) -> bool {
    let device = match RenderDevice::new() {
        Ok(d) => d,
        Err(e) => {
            tracing::error!("重建 RenderDevice 失败: {e}");
            return false;
        }
    };
    let compositor = match Compositor::new(device, rt.hwnd, rt.theme.clone()) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("重建 Compositor 失败: {e}");
            return false;
        }
    };
    rt.compositor = compositor;
    let mut reuploads = Vec::new();
    for (id, &bmp_id) in &rt.bitmap_ids {
        if let Some(&idx) = rt.item_index.get(id)
            && let Some(item) = rt.items.get(idx)
            && let Ok(data) = sylva_shell::icons::extract_icon(item, ICON_EXTRACT_SIZE)
        {
            reuploads.push((bmp_id, data));
        }
    }
    let refs: Vec<(u64, &IconData)> = reuploads.iter().map(|(id, d)| (*id, d)).collect();
    rt.compositor.present(scene, &refs).is_ok()
}

/// 重新计算运行时深/浅色主题并同步到合成器（响应系统切换或控制中心主题切换）。
pub(crate) fn refresh_runtime_theme(rt: &mut Runtime) {
    let scale = rt.theme.scale;
    let mut theme = base_theme_for_desk(&rt.desk);
    apply_theme_scale(&mut theme, scale);
    rt.theme = theme.clone();
    if let Err(e) = rt.compositor.set_theme(&theme) {
        tracing::warn!("刷新主题文本格式失败: {e}");
    }
}

/// 根据配置与系统主题返回未缩放的基础 Theme。
pub(crate) fn base_theme_for_desk(desk: &Desk) -> Theme {
    match desk.settings.theme_mode {
        sylva_core::config::ThemeMode::Dark => Theme::dark(),
        sylva_core::config::ThemeMode::Light => Theme::light(),
        sylva_core::config::ThemeMode::System => {
            if crate::scene::system_dark_mode() {
                Theme::dark()
            } else {
                Theme::light()
            }
        }
    }
}

/// 在资源管理器中打开指定文件夹（数据目录或文件夹门户路径）。
pub(crate) fn open_folder_in_explorer(path: &str) {
    if path.is_empty() {
        return;
    }
    if let Err(e) = std::process::Command::new("explorer.exe").arg(path).spawn() {
        tracing::warn!(path, "打开文件夹失败: {e}");
    }
}

/// 一键智能整理桌面（参考左右分区美学布局）：
/// 1. 自动分析桌面收件箱中的未归类图标内容（类型、扩展名与中英文语义关键词），
///    按规则创建/复用默认 `3×2` 小图标九宫格折叠分类栅栏并批量归类（严格经由 `classify_move`，不移动磁盘文件）；
/// 2. 默认桌面收件箱采用列表布局（1/4 屏宽 × 1/4 屏高），固定锚定在**左上角**留白安全区；
/// 3. 其余可见非侧边栏栅栏全部在**右侧**从最右列开始**自上而下**精确填充，满列后依次向左开新列，
///    四周保留统一外边距与栅栏间距，并自动避开左上角桌面收件箱，杜绝重叠与贴边；
/// 4. 全程自动创建布局快照并单事务提交，支持一键撤销/回滚。
fn tidy_all_fences(rt: &mut Runtime) {
    let _ = crate::snapshot::snapshot_before(rt, "智能一键整理");
    let before = rt.desk.clone();
    let prev_len = rt.desk.fences.len();

    let s = rt.theme.scale;
    let wa = work_area_rect(rt.origin.0, rt.origin.1, rt.vw, rt.vh);
    // 保证四周至少 16 DIP 舒适外边距、栅栏间至少 12 DIP 间距，绝不贴边。
    let inset = desktop_inset(rt).max(16.0 * s);
    let gap = fence_gap(rt).max(12.0 * s);
    let base_place = Rect::new(
        wa.x + inset,
        wa.y + inset,
        (wa.w - 2.0 * inset).max(200.0),
        (wa.h - 2.0 * inset).max(200.0),
    );

    // 默认桌面栅栏统一采用列表布局（1/4 屏宽 × 1/4 屏高），固定置于左上角安全区。
    let (list_w, list_h) = default_list_size(s, &base_place);
    if let Some(inbox) = rt
        .desk
        .fences
        .iter_mut()
        .find(|f| f.kind == FenceKind::DesktopInbox)
        && (inbox.appearance.layout == FenceLayout::Sidebar
            || inbox.bounds.w <= 0.5
            || inbox.bounds.h <= 0.5)
    {
        inbox.appearance.layout = FenceLayout::List;
        inbox.appearance.show_title = true;
        inbox.appearance.show_labels = true;
        inbox.sidebar_collapsed = false;
        inbox.scroll = 0.0;
        inbox.bounds.w = list_w;
        inbox.bounds.h = list_h;
    }

    let report = sylva_core::organize::auto_organize_desk(&mut rt.desk);
    if rt.desk.fences.len() != prev_len {
        rt.last_layout_h.resize(rt.desk.fences.len(), 0.0);
        // 新建的 3×2 默认网格栅栏按固定 3 列小尺寸精确算宽，高度自动派生贴合 2 行。
        for i in prev_len..rt.desk.fences.len() {
            let w = grid_auto_width(rt, i);
            rt.desk.fences[i].bounds.w = w.round();
            rt.desk.fences[i].bounds.h = 0.0;
        }
    }

    let visible: Vec<usize> = rt
        .desk
        .fences
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.appearance.hidden && f.appearance.layout != FenceLayout::Sidebar)
        .map(|(i, _)| i)
        .collect();
    if visible.is_empty() && report.classified_count == 0 {
        show_toast(rt, "没有可整理的桌面图标或栅栏", ToastAction::Info);
        return;
    }

    // 若主屏存在仍处于侧边栏停靠的可见栅栏，主动让出其占用区避免重叠。
    let mut left_edge = base_place.x;
    let mut top_edge = base_place.y;
    let mut right_edge = base_place.right();
    let bottom_edge = base_place.bottom();
    for f in &rt.desk.fences {
        if f.appearance.hidden || f.appearance.layout != FenceLayout::Sidebar {
            continue;
        }
        if f.bounds.right() < wa.x || f.bounds.x > wa.right() {
            continue;
        }
        match f.appearance.sidebar_pos {
            SidebarPosition::Top => top_edge = top_edge.max(f.bounds.bottom() + gap),
            SidebarPosition::Left => left_edge = left_edge.max(f.bounds.right() + gap),
            SidebarPosition::Right => right_edge = right_edge.min(f.bounds.x - gap),
        }
    }
    let place = Rect::new(
        left_edge,
        top_edge,
        (right_edge - left_edge).max(200.0),
        (bottom_edge - top_edge).max(200.0),
    );

    // 1. 左上角：固定摆放默认桌面收件箱（保留左侧与顶部外边距）。
    let mut inbox_rect: Option<Rect> = None;
    let mut right_fences: Vec<usize> = Vec::with_capacity(visible.len());
    for i in visible {
        if rt.desk.fences[i].kind == FenceKind::DesktopInbox {
            let w = rt.desk.fences[i].bounds.w.max(MIN_FENCE_W * s).min(place.w);
            let h = exact_fence_tidy_height(rt, i).min(place.h);
            rt.desk.fences[i].bounds.x = place.x.round();
            rt.desk.fences[i].bounds.y = place.y.round();
            inbox_rect = Some(Rect::new(place.x.round(), place.y.round(), w.round(), h));
        } else {
            right_fences.push(i);
        }
    }

    // 同类宽度归组：网格分类栅栏优先排在最右列起，列表/门户栅栏紧随其后，每列左右齐平无锯齿。
    right_fences.sort_by_key(|&i| match rt.desk.fences[i].appearance.layout {
        FenceLayout::Grid => 0usize,
        FenceLayout::List => 1usize,
        FenceLayout::Sidebar => 2usize,
    });

    // 2. 右侧区域：从最右列开始自上而下填充，满列后依次向左开新列，自动避开左上角桌面收件箱。
    let mut right_cursor = place.right();
    let mut cy = place.y;
    let mut col_w = 0.0f32;
    for i in right_fences {
        let w = rt.desk.fences[i]
            .bounds
            .w
            .max(MIN_FENCE_W * s)
            .min(place.w)
            .round();
        let h = exact_fence_tidy_height(rt, i);
        let width_mismatch = col_w > 0.0 && (w - col_w).abs() > 32.0 * s;
        if cy > place.y && (cy + h > place.bottom() + 0.5 || width_mismatch) {
            right_cursor -= col_w + gap;
            cy = place.y;
            col_w = 0.0;
        }
        let nx = (right_cursor - w).clamp(place.x, (place.right() - w).max(place.x));
        // 若向左延伸到与左上角桌面收件箱水平重叠，则该列从桌面收件箱下方起排。
        if let Some(ib) = inbox_rect
            && nx < ib.right() + gap
            && cy < ib.bottom() + gap
        {
            cy = (ib.bottom() + gap).min((place.bottom() - h).max(place.y));
        }
        let ny = cy.clamp(place.y, (place.bottom() - h).max(place.y));
        rt.desk.fences[i].bounds.x = nx.round();
        rt.desk.fences[i].bounds.y = ny.round();
        cy = ny + h + gap;
        col_w = col_w.max(w);
    }
    if commit_or_rollback(rt, before, "智能一键整理") {
        let msg = if report.classified_count > 0 {
            format!(
                "已智能归类 {} 项到 {} 个栅栏（桌面在左，分类从右向左整齐排布）",
                report.classified_count, report.touched_fences
            )
        } else {
            "已按左右分区自动整理全部栅栏布局".to_string()
        };
        show_toast(rt, msg, ToastAction::Info);
    }
}

/// 精确计算栅栏在整理排布时的真实渲染高度（与 `layout_fence_with_opts` 同源，杜绝估算偏差导致的重叠或间距不均）。
fn exact_fence_tidy_height(rt: &Runtime, i: usize) -> f32 {
    let Some(f) = rt.desk.fences.get(i) else {
        return MIN_FENCE_H * rt.theme.scale;
    };
    let sf = layout_fence_with_opts(
        &rt.theme,
        f,
        &rt.desk,
        &rt.bitmap_ids,
        None,
        &[],
        None,
        i,
        false,
        false,
        None,
    );
    sf.height.max(MIN_FENCE_H * rt.theme.scale).round()
}

/// 把命中模型中的栅栏矩形同步给 OLE 拖放目标（屏幕坐标 = 虚拟坐标 + overlay 原点）。
fn sync_drop_target(rt: &Runtime, model: &HitModel) {
    let Some(target) = &rt.drop_target else {
        return;
    };
    let fences = model
        .fences
        .iter()
        .filter(|f| {
            rt.desk
                .fences
                .get(f.id)
                .map(|fence| !fence.kind.is_read_only())
                .unwrap_or(true)
        })
        .map(|f| {
            (
                f.id,
                Rect::new(
                    f.body.x + rt.origin.0,
                    f.body.y + rt.origin.1,
                    f.body.w,
                    f.body.h,
                ),
            )
        })
        .collect();
    target.set_fences(fences);
}

/// 光标是否位于某可见栅栏内（返回栅栏下标），用于控制悬停滚动条进出重绘。
fn fence_under_cursor(rt: &Runtime, x: f32, y: f32) -> Option<usize> {
    rt.desk.fences.iter().enumerate().rev().find_map(|(i, f)| {
        if f.appearance.hidden {
            return None;
        }
        let h = rt.last_layout_h.get(i).copied().unwrap_or(f.bounds.h);
        (x >= f.bounds.x && x <= f.bounds.x + f.bounds.w && y >= f.bounds.y && y <= f.bounds.y + h)
            .then_some(i)
    })
}

/// 光标是否靠近开启了放大效果的可见侧边栏 Dock（仅此场景需逐像素重绘）。
fn cursor_near_active_sidebar(rt: &Runtime, x: f32, y: f32) -> bool {
    let margin = 96.0 * rt.theme.scale;
    rt.desk.fences.iter().enumerate().any(|(i, f)| {
        if f.appearance.hidden
            || f.appearance.layout != FenceLayout::Sidebar
            || f.appearance.hover_effect != HoverEffect::Scale
        {
            return false;
        }
        let h = rt.last_layout_h.get(i).copied().unwrap_or(f.bounds.h);
        x >= f.bounds.x - margin
            && x <= f.bounds.x + f.bounds.w + margin
            && y >= f.bounds.y - margin
            && y <= f.bounds.y + h + margin
    })
}

/// 屏幕尺寸因子：以 1920×1080 为 1.0，按面积比开方，限制在 0.9..=1.35。
fn resolution_scale(vw: u32, vh: u32) -> f32 {
    if vw == 0 || vh == 0 {
        return 1.0;
    }
    let area = (vw as f32 * vh as f32) / (1920.0 * 1080.0);
    area.sqrt().clamp(0.9, 1.35)
}

/// 实际 UI 缩放 = DPI 缩放 × 屏幕尺寸因子。
fn theme_scale_for(dpi: u32, vw: u32, vh: u32) -> f32 {
    (dpi as f32 / 96.0) * resolution_scale(vw, vh)
}

/// 把默认主题按 DPI/屏幕缩放系数放大（`scale = DPI/96 × 屏幕因子`）。
fn apply_theme_scale(theme: &mut Theme, scale: f32) {
    theme.scale = scale;
    theme.title.size *= scale;
    theme.fence_title.size *= scale;
    theme.label.size *= scale;
    theme.detail_size *= scale;
    theme.fence_border_width *= scale;
    theme.fence_corner_radius *= scale;
    theme.blur_stddev *= scale;
    theme.list_row_gap *= scale;
    theme.list_label_gap *= scale;
}

/// 光标是否按住 Alt（拖动时临时关闭对齐吸附）。
fn is_alt_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_MENU};
    unsafe { GetKeyState(VK_MENU.0 as i32) < 0 }
}

/// 清除拖动/缩放临时反馈（对齐辅助线、尺寸徽标、抬升态）。
fn clear_drag_feedback(rt: &mut Runtime) {
    rt.active_drag_fence = None;
    rt.guides.clear();
    rt.hud = None;
}

/// 清除栅栏内拖拽重排预览态（切换跨栅栏分类、拖出、取消或捕获丢失时调用）。
fn clear_reorder_state(rt: &mut Runtime) {
    rt.grid_reorder = None;
    rt.sidebar_reorder = None;
    rt.reorder_slot_order.clear();
    rt.current_icon_positions.clear();
}

/// 清除栅栏内重排预览态与跨栅栏拖放悬停态。
fn clear_reorder_and_drop_state(rt: &mut Runtime) {
    clear_reorder_state(rt);
    rt.drop_hover = None;
}

/// 拖动/缩放反馈：对齐参考线 + 尺寸徽标（松手时由 FenceDragEnd 清空）。
fn set_drag_feedback(rt: &mut Runtime, rect: &Rect, others: &[Rect], place: &Rect) {
    rt.guides = alignment_guides(rect, others, place, 0.75)
        .into_iter()
        .map(|g| GuideLine {
            vertical: g.vertical,
            pos: g.pos,
            from: g.from,
            to: g.to,
        })
        .collect();
    let s = rt.theme.scale.max(0.01);
    let text = format!(
        "{:.0} × {:.0}",
        (rect.w / s).round().max(0.0),
        (rect.h / s).round().max(0.0)
    );
    // 徽标贴在栅栏右下角**内侧**：拖动时不会跑到合成表面之外，也不遮挡图标区。
    let font = rt.theme.label.size;
    let w = sylva_core::text::estimate_width(&text, font) + 16.0 * s;
    let h = font * 1.6 + 8.0 * s;
    rt.hud = Some(SceneHud {
        text,
        x: (rect.right() - w - 10.0 * s).max(rect.x + 6.0 * s),
        y: (rect.bottom() - h - 10.0 * s).max(rect.y + 6.0 * s),
        w,
        h,
    });
}

/// 栅栏当前实际高度（物理像素）：`bounds.h > 0` 为固定高度；否则（自动高度）用
/// 最近一次布局渲染高度。碰撞检测与夹屏都必须按真实高度入算——自动高度栅栏
/// `bounds.h == 0`，直接当 0 高会把碰撞检测和夹屏一起带偏。
fn fence_height(rt: &Runtime, i: usize) -> f32 {
    match rt.desk.fences.get(i) {
        // 折叠态：视觉高度恒为「一格标题带」，与 bounds.h 无关
        Some(Fence {
            state: FenceState::Folded,
            ..
        }) => rt.last_layout_h.get(i).copied().unwrap_or(0.0),
        Some(f) if f.bounds.h > 0.0 => f.bounds.h,
        _ => rt.last_layout_h.get(i).copied().unwrap_or(0.0),
    }
}

/// 把矩形左上角夹进给定区域内（宽高不变；区域比矩形小时贴左/上边缘）。
fn clamp_into_rect(x: f32, y: f32, w: f32, h: f32, area: &Rect) -> (f32, f32) {
    (
        x.clamp(area.x, (area.right() - w).max(area.x)),
        y.clamp(area.y, (area.bottom() - h).max(area.y)),
    )
}

/// DPI / 显示拓扑变化后的统一重排：
/// - 侧边栏 Dock：尺寸随主题缩放，重新停靠到屏边（任务栏扣除）。
/// - 普通栅栏：夹回虚拟屏内（真实高度参与，超屏即找回）。
///
/// 返回是否有变化（有变化才需要持久化）。启动恢复与 `WM_DPICHANGED`/
/// `WM_DISPLAYCHANGE` 都走这里，保证同一套语义。
fn reanchor_fences(rt: &mut Runtime) -> bool {
    let mut changed = false;
    for i in 0..rt.desk.fences.len() {
        let bounds = rt.desk.fences[i].bounds;
        if rt.desk.fences[i].appearance.layout == FenceLayout::Sidebar {
            // 侧边栏按所在显示器安全工作区重钉（保留桌面留白边距，多屏时不再被夹回主屏）
            let wa = fence_placement(rt, &bounds);
            let b = sidebar_dock_rect(rt.theme.scale, &rt.desk.fences[i], &wa);
            let b = clamp_sidebar_work_rect(b, wa, rt.desk.fences[i].appearance.sidebar_pos);
            if rt.desk.fences[i].bounds != b {
                rt.desk.fences[i].bounds = b;
                changed = true;
            }
        } else {
            // 普通/列表栅栏：夹回所在显示器的"工作区 − 安全区"，与拖动时同一套边界；
            // 首次创建的默认列表桌面栅栏（宽高为 0）按 1/4 屏宽 × 1/4 屏高锚定至左上角安全区。
            let place = fence_placement(rt, &bounds);
            let mut b = bounds;
            if rt.desk.fences[i].appearance.layout == FenceLayout::List
                && (b.w <= 0.5 || b.h <= 0.5)
            {
                let (lw, lh) = default_list_size(rt.theme.scale, &place);
                b.w = lw;
                b.h = lh;
                b.x = place.x.round();
                b.y = place.y.round();
            }
            let eff_h = if b.h > 0.5 { b.h } else { fence_height(rt, i) };
            let (nx, ny) = clamp_into_rect(b.x, b.y, b.w, eff_h, &place);
            b.x = nx;
            b.y = ny;
            if b != rt.desk.fences[i].bounds {
                rt.desk.fences[i].bounds = b;
                changed = true;
            }
        }
    }
    // 夹屏之后再清"行数派生"的旧高度（顺序很重要：先按旧高度夹住位置，
    // 再交给布局收缩，否则高度先归零会让夹屏按 0 高计算，可能把栅栏放到屏幕外）。
    for f in &mut rt.desk.fences {
        if f.appearance.layout == FenceLayout::Grid
            && f.appearance.grid_rows > 0
            && f.bounds.h != 0.0
        {
            f.bounds.h = 0.0;
            changed = true;
        }
    }
    changed
}

/// 把 overlay 窗口设为前台并聚焦（内联编辑接收键盘/IME 的前提）。
fn focus_overlay(rt: &Runtime) {
    // 前台交给隐藏焦点代理，overlay 本体保持 WS_EX_NOACTIVATE（不把桌面壳层提到应用之上）。
    unsafe { (*rt.overlay_ptr).focus_for_input() };
}

/// 内联编辑失焦/点击别处：重命名提交（资源管理器行为）。
fn launch_fence_icon(rt: &mut Runtime, fence: usize, icon: usize) {
    let target = rt
        .desk
        .fences
        .get(fence)
        .and_then(|f| f.icon_ids.get(icon))
        .and_then(|id| rt.item_index.get(id))
        .and_then(|&i| rt.items.get(i));
    if let Some(item) = target {
        tracing::info!(name = %item.display_name, "打开桌面图标");
        item.launch();
    }
}

/// 显示底部撤销 toast，并启动 3s 自动消失定时器。
fn show_toast(rt: &mut Runtime, text: impl Into<String>, action: ToastAction) {
    rt.toast = Some(Toast {
        text: text.into(),
        action,
        until: Instant::now() + std::time::Duration::from_secs(3),
    });
    unsafe {
        (*rt.overlay_ptr).set_toast_timer(true);
    }
}

/// 清除 toast 并停止自动消失定时器。
fn clear_toast(rt: &mut Runtime) {
    rt.toast = None;
    unsafe {
        (*rt.overlay_ptr).set_toast_timer(false);
    }
}

/// 删除指定下标的栅栏（保护桌面收件箱，不误伤其他栅栏/收件箱的共享图标，不删磁盘文件）。
pub(crate) fn delete_fence_at(rt: &mut Runtime, idx: usize) -> bool {
    let Some(fence) = rt.desk.fences.get(idx) else {
        return false;
    };
    if fence.kind == FenceKind::DesktopInbox {
        show_toast(
            rt,
            "桌面收件箱为系统桌面镜像，不支持删除（可隐藏）",
            ToastAction::Info,
        );
        return false;
    }
    if let Err(e) = crate::snapshot::snapshot_before(rt, "删除栅栏") {
        tracing::warn!("删除栅栏前保存快照失败，取消操作: {e}");
        show_toast(rt, "保存快照失败，已取消删除", ToastAction::Info);
        return false;
    }
    let before = rt.desk.clone();
    if let Some((fence_snapshot, index, items)) = capture_fence(rt, idx) {
        record(
            rt,
            "删除栅栏",
            UndoAction::RestoreFence {
                fence: Box::new(fence_snapshot),
                index,
                items,
            },
        );
    }
    let removed_fence = rt.desk.fences.remove(idx);
    rt.portal_unavailable.remove(&removed_fence.id);
    // 仅清理已不被任何其他栅栏引用的孤立图标，绝不触碰收件箱/其他普通栅栏的副本。
    prune_unreferenced_icons(rt, &removed_fence.icon_ids);
    rt.selected.clear();
    rt.hover = None;
    rt.grid_peek = None;
    rt.fold_anim = None;
    rt.active_drag_fence = None;
    rt.grid_reorder = None;
    rt.sidebar_reorder = None;
    rt.edit = None;
    rt.last_hovered_fence = None;
    rt.sync_layout_h_len();
    rt.selected_fence = rt
        .selected_fence
        .saturating_sub(usize::from(idx <= rt.selected_fence))
        .min(rt.desk.fences.len().saturating_sub(1));
    if commit_or_rollback(rt, before, "删除栅栏") {
        if removed_fence.kind == FenceKind::FolderPortal {
            restart_watchers(rt);
        }
        let live_bmps: std::collections::HashSet<u64> = rt.bitmap_ids.values().copied().collect();
        rt.compositor.retain_icons(&live_bmps);
        show_toast(rt, "已删除栅栏（磁盘文件未受影响）", ToastAction::Undo);
        true
    } else {
        rt.sync_layout_h_len();
        false
    }
}

/// 把普通栅栏内第 `icon` 个图标移除引用（仅从当前栅栏移除，绝不触碰收件箱/其他栅栏副本/磁盘文件）。
fn remove_fence_icon(rt: &mut Runtime, fence: usize, icon: usize) {
    let Some((fence_id, read_only, id)) = rt.desk.fences.get(fence).and_then(|f| {
        f.icon_ids
            .get(icon)
            .cloned()
            .map(|id| (f.id, f.kind.is_read_only(), id))
    }) else {
        return;
    };
    if read_only {
        tracing::info!("只读镜像栅栏（收件箱/文件夹门户）拒绝移出");
        show_toast(rt, "只读镜像栅栏不可移出项目", ToastAction::Info);
        return;
    }
    let before = rt.desk.clone();
    let action = UndoAction::RestoreItems {
        items: crate::history::capture_items_in_fence(rt, fence, std::slice::from_ref(&id)),
    };
    record(rt, "移出栅栏", action);
    match commands::remove_from_fence(&mut rt.desk, fence_id, std::slice::from_ref(&id)) {
        Ok((removed, orphaned)) if !removed.is_empty() => {
            prune_unreferenced_icons(rt, &orphaned);
            rt.selected.clear();
            if commit_or_rollback(rt, before, "移出栅栏") {
                show_toast(rt, "已移出 1 项", ToastAction::Undo);
            }
        }
        Ok(_) => {
            rt.desk = before;
        }
        Err(e) => {
            rt.desk = before;
            tracing::warn!("移出栅栏失败: {e}");
        }
    }
}

/// 选中集合的 id 快照（先收集后操作，避免移除过程中下标/栅栏顺序变化）。
/// Ctrl+A：全选「当前栅栏」的图标（优先光标所在栅栏）。
fn select_all_in_fence(rt: &mut Runtime) {
    let fence = rt.hover.map(|(f, _)| f).unwrap_or_else(|| {
        rt.selected_fence
            .min(rt.desk.fences.len().saturating_sub(1))
    });
    if rt.desk.fences.get(fence).is_some() {
        rt.selected = rt
            .desk
            .visible_icon_indices(fence)
            .into_iter()
            .map(|i| (fence, i))
            .collect();
    }
}

pub(crate) fn hotkey_id_for(action: sylva_core::config::HotkeyAction) -> i32 {
    use sylva_core::config::HotkeyAction as A;
    match action {
        A::Console => sylva_render::CONSOLE_HOTKEY_ID,
        A::QuickHide => sylva_render::QUICK_HIDE_HOTKEY_ID,
        A::Search => sylva_render::SEARCH_HOTKEY_ID,
        A::Quit => sylva_render::QUIT_HOTKEY_ID,
    }
}

/// 重启目录变动监听：同时监听用户桌面、公共桌面以及全部 `FolderPortal` 链接目录（去重，上限 60）。
pub(crate) fn restart_watchers(rt: &mut Runtime) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if dirs.len() >= 60 {
            return;
        }
        let lower = p.to_string_lossy().to_ascii_lowercase();
        if !dirs
            .iter()
            .any(|d| d.to_string_lossy().to_ascii_lowercase() == lower)
        {
            dirs.push(p);
        }
    };
    if let Some(d) = shell_desktop_path() {
        push_unique(PathBuf::from(d));
    }
    if let Some(d) = shell_public_desktop_path() {
        push_unique(PathBuf::from(d));
    }
    for f in &rt.desk.fences {
        if f.kind == FenceKind::FolderPortal
            && let Some(sp) = &f.storage_path
        {
            push_unique(PathBuf::from(sp));
        }
    }
    rt.desktop_watcher = DesktopWatcher::start(dirs, rt.hwnd, WM_SYLVA_DESKTOP_CHANGED);
}

/// 枚举当前所有物理显示器的屏幕几何 `(left, top, width, height)`。
fn enumerate_all_monitors() -> Vec<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };

    unsafe extern "system" fn cb(hmon: HMONITOR, _hdc: HDC, _rc: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<(i32, i32, i32, i32)>) };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
            let r = mi.rcMonitor;
            out.push((r.left, r.top, r.right - r.left, r.bottom - r.top));
        }
        BOOL(1)
    }

    let mut list: Vec<(i32, i32, i32, i32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut list as *mut Vec<(i32, i32, i32, i32)> as isize),
        );
    }
    list
}

/// 当前显示器拓扑签名（优先枚举全部物理显示器几何，精确区分单屏/双屏/三屏及排列方向）。
fn current_topology_signature(rt: &Runtime) -> String {
    let monitors = enumerate_all_monitors();
    if !monitors.is_empty() {
        return sylva_core::model::monitor_topology_signature(&monitors);
    }
    let (pw, ph) = primary_screen_size();
    let mut fallback = vec![(0, 0, pw as i32, ph as i32)];
    let virt = (
        rt.origin.0 as i32,
        rt.origin.1 as i32,
        rt.vw as i32,
        rt.vh as i32,
    );
    if virt != fallback[0] {
        fallback.push(virt);
    }
    sylva_core::model::monitor_topology_signature(&fallback)
}

/// 按 `desk.settings.hotkeys` 动态重绑 4 个全局热键，并记录冲突项供控制中心红字提示。
fn apply_hotkeys(rt: &mut Runtime) {
    let mut bindings = Vec::with_capacity(4);
    for action in sylva_core::config::HotkeyAction::ALL {
        let spec = rt.desk.settings.hotkeys.spec(action);
        if let Some((mods, vk)) = sylva_core::config::parse_hotkey(spec)
            .or_else(|| sylva_core::config::parse_hotkey(action.default_spec()))
        {
            bindings.push((hotkey_id_for(action), mods, vk));
        }
    }
    let failed = unsafe { (*rt.overlay_ptr).rebind_hotkeys(&bindings) };
    rt.hotkey_conflicts = failed.into_iter().collect();
    if !rt.hotkey_conflicts.is_empty() {
        tracing::warn!(conflicts = ?rt.hotkey_conflicts, "部分全局热键注册失败（可能被其他程序占用）");
    }
}

fn open_search_bar(rt: &mut Runtime) {
    if rt.quick_hide {
        toggle_quick_hide(rt);
    }
    rt.search_query = Some(String::new());
    rt.search_comp.clear();
    rt.search_selected = 0;
    rt.search_hover = None;
    focus_overlay(rt);
}

fn close_search_bar(rt: &mut Runtime) {
    rt.search_query = None;
    rt.search_comp.clear();
    rt.search_selected = 0;
    rt.search_hover = None;
}

fn launch_selected_search_match(rt: &mut Runtime) {
    let query = format!(
        "{}{}",
        rt.search_query.as_deref().unwrap_or_default(),
        rt.search_comp
    );
    let matches = crate::scene::collect_search_matches(rt, &query);
    if matches.is_empty() {
        return;
    }
    let idx = rt.search_selected.min(matches.len().min(8) - 1);
    let (fi, orig_i) = matches[idx];
    launch_fence_icon(rt, fi, orig_i);
}

/// Ctrl+V：将剪贴板中的文件路径粘贴到当前悬停或选中的可写栅栏。
fn paste_into_active_fence(rt: &mut Runtime) {
    let fence = rt
        .hover
        .map(|(f, _)| f)
        .or(rt.last_hovered_fence)
        .or_else(|| rt.selected.first().map(|(f, _)| *f))
        .unwrap_or_else(|| {
            rt.selected_fence
                .min(rt.desk.fences.len().saturating_sub(1))
        });
    let Some(f) = rt.desk.fences.get(fence) else {
        return;
    };
    if f.kind.is_read_only() {
        show_toast(rt, "只读镜像栅栏不允许粘贴文件", ToastAction::Info);
        return;
    }
    let paths = clipboard_file_paths();
    if paths.is_empty() {
        return;
    }
    let before = rt.desk.clone();
    let outcome = add_paths_to_fence(rt, fence, &paths);
    if persist::commit_or_rollback(rt, before, "粘贴到栅栏") {
        let msg = if outcome.rejected.is_empty() {
            format!("已粘贴 {} 项", outcome.accepted.len())
        } else if outcome.accepted.is_empty() {
            format!("粘贴失败：{} 项", outcome.rejected.len())
        } else {
            format!(
                "已粘贴 {} 项 · {} 项失败",
                outcome.accepted.len(),
                outcome.rejected.len()
            )
        };
        show_toast(rt, msg, ToastAction::Info);
    }
}

/// 方向键导航当前栅栏的可见图标（支持网格多列上下跳行、列表单列、Shift 连续扩选）。
fn navigate_selection(rt: &mut Runtime, vk: u32, shift: bool) {
    let fence = rt
        .selected
        .last()
        .map(|&(f, _)| f)
        .or_else(|| rt.hover.map(|(f, _)| f))
        .or(rt.last_hovered_fence)
        .unwrap_or_else(|| {
            rt.selected_fence
                .min(rt.desk.fences.len().saturating_sub(1))
        });
    let Some(f) = rt.desk.fences.get(fence) else {
        return;
    };
    let vis = rt.desk.visible_icon_indices(fence);
    if vis.is_empty() {
        return;
    }
    let cols = match f.appearance.layout {
        FenceLayout::List => 1usize,
        FenceLayout::Sidebar => match f.appearance.sidebar_pos {
            SidebarPosition::Top => vis.len().max(1),
            SidebarPosition::Left | SidebarPosition::Right => 1,
        },
        FenceLayout::Grid => {
            if f.appearance.grid_cols > 0 {
                f.appearance.grid_cols as usize
            } else {
                let s = rt.theme.scale;
                let cell_w = f.appearance.cell.cell_w() * s;
                let pad = f.appearance.padding * s;
                let inner_w = (f.bounds.w - 2.0 * pad).max(cell_w);
                (inner_w / cell_w).floor().max(1.0) as usize
            }
        }
    };
    let cur_pos = rt.selected.last().and_then(|&(sf, si)| {
        if sf == fence {
            vis.iter().position(|&idx| idx == si)
        } else {
            None
        }
    });
    let next_pos = match cur_pos {
        None => 0,
        Some(p) => {
            let max_p = vis.len() - 1;
            if vk == VK_LEFT.0 as u32 {
                p.saturating_sub(1)
            } else if vk == VK_RIGHT.0 as u32 {
                (p + 1).min(max_p)
            } else if vk == VK_UP.0 as u32 {
                p.saturating_sub(cols)
            } else {
                (p + cols).min(max_p)
            }
        }
    };
    let target = (fence, vis[next_pos]);
    if shift {
        let anchor_pos = rt
            .select_anchor
            .and_then(|(af, ai)| {
                if af == fence {
                    vis.iter().position(|&idx| idx == ai)
                } else {
                    None
                }
            })
            .unwrap_or(cur_pos.unwrap_or(next_pos));
        let (lo, hi) = if anchor_pos <= next_pos {
            (anchor_pos, next_pos)
        } else {
            (next_pos, anchor_pos)
        };
        rt.selected = vis[lo..=hi].iter().map(|&idx| (fence, idx)).collect();
        rt.select_anchor.get_or_insert((fence, vis[anchor_pos]));
    } else {
        rt.selected = vec![target];
        rt.select_anchor = Some(target);
    }
}

/// F2：重命名第一个选中项（没有选中时用悬停项）。
fn rename_first_selected(rt: &mut Runtime) {
    let target = rt.selected.first().copied().or(rt.hover);
    if let Some((fence, icon)) = target {
        start_inplace_rename(rt, EditTarget::Item { fence, icon });
    }
}

fn selected_ids(rt: &Runtime) -> Vec<String> {
    rt.selected
        .iter()
        .filter_map(|&(f, i)| {
            rt.desk
                .fences
                .get(f)
                .and_then(|f| f.icon_ids.get(i))
                .cloned()
        })
        .collect()
}

/// 选中集合是否包含只读镜像栅栏（收件箱 / 文件夹门户）的项。
fn selection_has_read_only(rt: &Runtime) -> bool {
    rt.selected.iter().any(|&(f, _)| {
        rt.desk
            .fences
            .get(f)
            .map(|fence| fence.kind.is_read_only())
            .unwrap_or(false)
    })
}

/// 判断当前鼠标位置是否落在桌面空白处（非栅栏/非其他应用窗口，且未按 Esc 取消）。
fn is_cursor_on_desktop_blank(rt: &Runtime) -> bool {
    let esc_down = unsafe {
        windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(VK_ESCAPE.0 as i32) < 0
    };
    if esc_down {
        return false;
    }
    let (sx, sy) = cursor_screen();
    let pt = POINT { x: sx, y: sy };
    let target = unsafe { windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(pt) };
    if target == rt.hwnd || !sylva_shell::takeover::is_desktop_background_hwnd(target) {
        return false;
    }
    let vx = sx as f32 - rt.origin.0;
    let vy = sy as f32 - rt.origin.1;
    !rt.desk.fences.iter().enumerate().any(|(i, f)| {
        if f.appearance.hidden {
            return false;
        }
        let h = fence_height(rt, i).max(f.bounds.h);
        vx >= f.bounds.x && vx <= f.bounds.right() && vy >= f.bounds.y && vy <= f.bounds.y + h
    })
}

/// 图标从普通栅栏拖到桌面空白处松手：从当前栅栏移除引用（不删磁盘文件），
/// 桌面收件箱因「隐藏其他栅栏已有项」自动取消隐藏并刷新显示。
fn remove_dragged_to_blank(rt: &mut Runtime, fence: usize, icon: usize) {
    let read_only = rt
        .desk
        .fences
        .get(fence)
        .map(|f| f.kind.is_read_only())
        .unwrap_or(true);
    if read_only {
        return;
    }
    let key = (fence, icon);
    if rt.selected.len() > 1 && rt.selected.contains(&key) {
        remove_selected_with_label(rt, "拖到空白移出栅栏", "已移出栅栏");
    } else {
        remove_fence_icon(rt, fence, icon);
    }
    spawn_background_sync(rt);
}

/// 选中集合的路径快照（复制到剪贴板用）。
fn selected_paths(rt: &Runtime) -> Vec<String> {
    selected_ids(rt)
        .iter()
        .filter_map(|id| rt.desk.icons.get(id).and_then(|ic| ic.path.clone()))
        .collect()
}

/// 打开全部选中项。
fn open_selected(rt: &mut Runtime) {
    let targets = rt.selected.clone();
    for (f, i) in targets {
        launch_fence_icon(rt, f, i);
    }
}

/// 复制全部选中项到剪贴板（CF_HDROP，与资源管理器「复制」一致，可粘贴到任意文件夹）。
fn copy_selected(rt: &mut Runtime) {
    let paths = selected_paths(rt);
    if paths.is_empty() {
        return;
    }
    set_clipboard_paths(&paths);
}

/// 移出/删除选中项通用实现：仅从选中项所属的普通栅栏移除引用，绝不删除磁盘文件、
/// 绝不触碰桌面收件箱或文件夹门户的并存副本（AGENTS §4 / 需求 §2.5）。
fn remove_selected_with_label(rt: &mut Runtime, snap_reason: &str, toast_verb: &str) {
    if selection_has_read_only(rt) {
        tracing::info!("只读镜像栅栏（收件箱/文件夹门户）拒绝移出或删除引用");
        show_toast(rt, "只读镜像栅栏不可移出项目", ToastAction::Info);
        return;
    }
    // 按栅栏分组收集 (fence_idx, fence_id, Vec<icon_id>)
    let mut per_fence: Vec<(usize, u64, Vec<String>)> = Vec::new();
    let mut total = 0usize;
    for &(f_idx, i_idx) in &rt.selected {
        let Some(f) = rt.desk.fences.get(f_idx) else {
            continue;
        };
        if f.kind.is_read_only() {
            continue;
        }
        let Some(id) = f.icon_ids.get(i_idx).cloned() else {
            continue;
        };
        if let Some(entry) = per_fence.iter_mut().find(|(idx, _, _)| *idx == f_idx) {
            if !entry.2.contains(&id) {
                entry.2.push(id);
                total += 1;
            }
        } else {
            per_fence.push((f_idx, f.id, vec![id]));
            total += 1;
        }
    }
    if total == 0 {
        return;
    }
    if total > 1
        && let Err(e) = crate::snapshot::snapshot_before(rt, snap_reason)
    {
        tracing::warn!("批量操作前保存快照失败，取消操作: {e}");
        return;
    }
    let before = rt.desk.clone();
    let mut restored_items = Vec::new();
    for (f_idx, _, ids) in &per_fence {
        restored_items.extend(crate::history::capture_items_in_fence(rt, *f_idx, ids));
    }
    record(
        rt,
        format!("{toast_verb} {total} 项"),
        UndoAction::RestoreItems {
            items: restored_items,
        },
    );
    let mut all_orphaned = Vec::new();
    for (_, fid, ids) in &per_fence {
        if let Ok((_, orphaned)) = commands::remove_from_fence(&mut rt.desk, *fid, ids) {
            all_orphaned.extend(orphaned);
        }
    }
    prune_unreferenced_icons(rt, &all_orphaned);
    rt.selected.clear();
    if commit_or_rollback(rt, before, snap_reason) {
        show_toast(rt, format!("已{toast_verb} {total} 项"), ToastAction::Undo);
    }
}

/// 移出栅栏：选中项全部移出（仅移除引用，磁盘文件不变）。
fn remove_selected(rt: &mut Runtime) {
    remove_selected_with_label(rt, "批量移出栅栏", "移出");
}

/// 删除选中项：只移除引用，绝不删除磁盘文件（AGENTS §4 / 需求 §2.5）。
fn delete_selected(rt: &mut Runtime) {
    remove_selected_with_label(rt, "批量删除", "移除引用");
}

/// 让控制中心左侧栅栏列表滚到能看见第 `idx` 行（选中联动时用）。
fn clamp_fence_list_scroll(rt: &Runtime, idx: usize, scale: f32) -> f32 {
    let row_h = CONSOLE_FENCE_ROW_H * scale;
    // 可视行数由面板高度决定（见 build_console），直接用场景回写的滚动上限。
    let max_scroll = rt.fence_scroll_max;
    let view_rows = ((rt.console_list_view.map(|r| r.h).unwrap_or(row_h * 5.0)) / row_h).max(1.0);
    let mut scroll = rt.fence_scroll.clamp(0.0, max_scroll);
    let top = idx as f32 * row_h;
    let bottom = top + row_h;
    if top < scroll {
        scroll = top;
    } else if bottom > scroll + view_rows * row_h {
        scroll = (bottom - view_rows * row_h).min(max_scroll);
    }
    scroll.max(0.0)
}

/// 新建默认网格栅栏的矩形（3×2 小图标无标签网格，高度自动派生，从右侧安全区避让落位）。
fn default_fence_bounds(rt: &Runtime) -> Rect {
    let s = rt.theme.scale;
    let def = FenceAppearance::default_grid();
    let wa = work_area_rect(rt.origin.0, rt.origin.1, rt.vw, rt.vh);
    let max_w = (wa.w - 40.0 * s).max(MIN_FENCE_W * s);
    let w = grid_auto_width_for(
        def.cell,
        def.show_labels,
        def.padding,
        def.grid_cols,
        6,
        s,
        max_w,
    )
    .round();
    let cell = sylva_core::layout::cell_metrics(def.cell, def.show_labels, s);
    let pad = def.padding * s;
    let est_h = (pad * 2.0 + cell.cell_h * 0.5 + def.grid_rows as f32 * cell.cell_h)
        .max(MIN_FENCE_H * s)
        .round();
    let place = fence_placement(rt, &wa);
    let start = Rect::new((place.right() - w).max(place.x), place.y, w, est_h);
    let others = other_bounds(rt, usize::MAX);
    let out = settle_move(&start, &others, &place, fence_gap(rt));
    // bounds.h = 0.0 使渲染按固定 3×2 行列精确派生高度，底部不留空白。
    Rect::new(out.x.round(), out.y.round(), w, 0.0)
}

/// 桌面空白处右键：Windows 原始桌面菜单 + Sylva 子菜单。
fn handle_desktop_menu(rt: &mut Runtime) {
    let (sx, sy) = cursor_screen();
    match shell_menu::show_desktop(rt.hwnd, sx, sy, rt.desk.desktop_mode) {
        shell_menu::DesktopMenuResult::AddBlank => create_blank_fence(rt),
        shell_menu::DesktopMenuResult::AddLinked => {
            if let Some(dir) = pick_folder(rt.hwnd) {
                create_portal_fence(rt, &dir);
            }
        }
        shell_menu::DesktopMenuResult::AddInbox => create_desktop_inbox(rt),
        shell_menu::DesktopMenuResult::OpenConsole => {
            rt.desk.console_open = true;
            let _ = rt.store.save(&rt.desk);
            start_panel_tween(rt, 1.0);
        }
        shell_menu::DesktopMenuResult::ToggleDesktop => toggle_desktop(rt),
        shell_menu::DesktopMenuResult::Invoked => {
            // 执行系统「新建 / 粘贴 / 刷新」等桌面动词后立即触发一次后台同步，
            // 让新建的文件夹或文件第一时间出现在桌面收件箱中。
            spawn_background_sync(rt);
        }
        shell_menu::DesktopMenuResult::Canceled => {}
        shell_menu::DesktopMenuResult::Failed => {
            // 极少数环境拿不到桌面 IContextMenu：退回 Sylva 简化菜单。
            tracing::warn!("桌面 Shell 菜单创建失败，退回简化菜单");
            match add_fence_menu(rt.hwnd) {
                Some(AddFenceAction::Blank) => create_blank_fence(rt),
                Some(AddFenceAction::DesktopInbox) => create_desktop_inbox(rt),
                Some(AddFenceAction::LinkedFolder) => {
                    if let Some(dir) = pick_folder(rt.hwnd) {
                        create_portal_fence(rt, &dir);
                    }
                }
                None => {}
            }
        }
    }
}

fn step_grid_value(value: u32, delta: i32) -> u32 {
    if delta < 0 {
        value.saturating_sub(1)
    } else {
        (value + 1).min(8)
    }
}

/// 用户调整固定列/行时同步改变栅栏实际宽高，而不是只改内部排布。
fn resize_fence_to_grid(rt: &mut Runtime, i: usize) {
    let s = rt.theme.scale;
    let vw = rt.vw;
    let Some(f) = rt.desk.fences.get_mut(i) else {
        return;
    };
    if f.appearance.layout != FenceLayout::Grid {
        return;
    }
    let app = &f.appearance;
    let pad = app.padding * s;
    // 格宽/格高来自档位（与布局、绘制同源），不再用图标 + gap 现推。
    let cell = sylva_core::layout::cell_metrics(app.cell, app.show_labels, s);
    if app.grid_cols > 0 {
        let w = (pad * 2.0 + app.grid_cols as f32 * cell.cell_w)
            .max(MIN_FENCE_W * s)
            .min((vw - f.bounds.x).max(MIN_FENCE_W * s));
        f.bounds.w = w.round();
    }
    // 高度一律交给布局派生：行数由 grid_rows 表达（0 = 全部行），
    // bounds.h 只表示"用户手动拉伸过"。这里清掉，避免旧指标写死的值
    // 在标题带/格高变化后留下一条空白。
    f.bounds.h = 0.0;
}

/// Windows 原生颜色选择器；返回 RGB 0..1。取消返回 None。
fn pick_tint(owner: HWND, initial: Option<[f32; 3]>) -> Option<[f32; 3]> {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::Controls::Dialogs::{
        CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW,
    };
    const CUSTOM_COLORS: usize = 16;
    let mut custom = [COLORREF(0); CUSTOM_COLORS];
    let init = initial
        .map(|rgb| {
            let r = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u32;
            let g = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u32;
            let b = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u32;
            r | (g << 8) | (b << 16)
        })
        .unwrap_or(0x0020_2020);
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: COLORREF(init),
        lpCustColors: custom.as_mut_ptr(),
        Flags: windows::Win32::UI::Controls::Dialogs::CHOOSECOLOR_FLAGS(
            CC_RGBINIT.0 | CC_FULLOPEN.0,
        ),
        ..Default::default()
    };
    unsafe { ChooseColorW(&mut cc) }.as_bool().then(|| {
        let c = cc.rgbResult.0;
        [
            (c & 0xff) as f32 / 255.0,
            ((c >> 8) & 0xff) as f32 / 255.0,
            ((c >> 16) & 0xff) as f32 / 255.0,
        ]
    })
}

/// 新建文件夹门户栅栏。
fn create_portal_fence(rt: &mut Runtime, dir: &str) {
    if let Err(e) = crate::snapshot::snapshot_before(rt, "新增文件夹门户") {
        tracing::warn!("新增文件夹门户前保存快照失败，取消操作: {e}");
        return;
    }
    let before = rt.desk.clone();
    let id = rt.desk.next_fence_id();
    let title = Path::new(dir)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("门户 {id}"));
    rt.desk.fences.push(Fence {
        id,
        title: Some(title),
        monitor_id: 0,
        bounds: default_fence_bounds(rt),
        state: FenceState::Expanded,
        icon_ids: Vec::new(),
        appearance: FenceAppearance::default_grid(),
        kind: FenceKind::FolderPortal,
        scroll: 0.0,
        storage_path: Some(dir.to_string()),
        sidebar_collapsed: false,
        suppressed_paths: Vec::new(),
    });
    rt.selected_fence = rt.desk.fences.len() - 1;
    if reconcile_fences(rt) {
        tracing::info!("新文件夹门户已同步内容");
    }
    commit_or_rollback(rt, before, "新增文件夹门户");
}

/// 把空白普通栅栏转换为文件夹门户；非空栅栏不原地转换，另建门户栅栏。
fn convert_fence_to_portal(rt: &mut Runtime, fence_idx: usize, dir: &str) {
    let Some(fence) = rt.desk.fences.get(fence_idx) else {
        return;
    };
    if fence.kind == FenceKind::DesktopInbox {
        tracing::warn!("桌面收件箱不能转换为文件夹门户");
        return;
    }
    if !fence.icon_ids.is_empty() {
        create_portal_fence(rt, dir);
        return;
    }
    if let Err(e) = crate::snapshot::snapshot_before(rt, "转换文件夹门户") {
        tracing::warn!("转换文件夹门户前保存快照失败，取消操作: {e}");
        return;
    }
    let before = rt.desk.clone();
    if let Some(f) = rt.desk.fences.get_mut(fence_idx) {
        f.kind = FenceKind::FolderPortal;
        f.storage_path = Some(dir.to_string());
        f.suppressed_paths.clear();
        if f.title
            .as_deref()
            .map(|t| t.trim().is_empty() || t.starts_with("新栅栏"))
            .unwrap_or(true)
        {
            f.title = Path::new(dir)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
        }
    }
    if reconcile_fences(rt) {
        tracing::info!("栅栏已转换为文件夹门户并同步内容");
    }
    commit_or_rollback(rt, before, "转换文件夹门户");
}

/// 显式创建/恢复桌面收件箱（若已存在则提示，不重复创建）。
fn create_desktop_inbox(rt: &mut Runtime) {
    if rt
        .desk
        .fences
        .iter()
        .any(|f| f.kind == FenceKind::DesktopInbox)
    {
        tracing::info!("桌面收件箱已存在");
        return;
    }
    let Some(desktop) = shell_desktop_path() else {
        tracing::warn!("未找到桌面路径，无法创建桌面收件箱");
        return;
    };
    if let Err(e) = crate::snapshot::snapshot_before(rt, "新建桌面收件箱") {
        tracing::warn!("新建桌面收件箱前保存快照失败，取消操作: {e}");
        return;
    }
    let before = rt.desk.clone();
    if !ensure_desktop_inbox(&mut rt.desk, Some(&desktop)) {
        tracing::warn!("桌面收件箱创建失败");
        return;
    }
    if let Some(idx) = rt
        .desk
        .fences
        .iter()
        .position(|f| f.kind == FenceKind::DesktopInbox)
    {
        rt.selected_fence = idx;
    }
    if reconcile_fences(rt) {
        tracing::info!("桌面收件箱已同步桌面图标");
    }
    commit_or_rollback(rt, before, "新建桌面收件箱");
}

/// 新建空白栅栏：不绑定目录、成员为空，后续由用户拖入分类。
fn create_blank_fence(rt: &mut Runtime) {
    if let Err(e) = crate::snapshot::snapshot_before(rt, "新增空白栅栏") {
        tracing::warn!("新增空白栅栏前保存快照失败，取消操作: {e}");
        return;
    }
    let before = rt.desk.clone();
    let id = rt.desk.next_fence_id();
    let title = format!("新栅栏 {id}");
    rt.desk.fences.push(Fence {
        id,
        title: Some(title),
        monitor_id: 0,
        bounds: default_fence_bounds(rt),
        state: FenceState::Expanded,
        icon_ids: Vec::new(),
        appearance: FenceAppearance::default_grid(),
        kind: FenceKind::Manual,
        scroll: 0.0,
        storage_path: None,
        sidebar_collapsed: false,
        suppressed_paths: Vec::new(),
    });
    rt.selected_fence = rt.desk.fences.len() - 1;
    commit_or_rollback(rt, before, "新增空白栅栏");
}

/// Quick hide（双击桌面空白 / Ctrl+Alt+H / 托盘）：仅隐藏或恢复全部栅栏视觉（不切换到原始桌面，
/// 不恢复真实桌面图标，保留纯净壁纸）；若需恢复系统原生图标请使用「切换到原始桌面」。
fn toggle_quick_hide(rt: &mut Runtime) {
    rt.quick_hide = !rt.quick_hide;
    unsafe {
        (*rt.overlay_ptr).set_desktop_menu_enabled(true);
    }
    if rt.quick_hide {
        rt.drop_hover = None;
        close_search_bar(rt);
        tracing::info!("Quick hide 开启：已隐藏全部栅栏");
    } else {
        if !rt.desk.desktop_mode {
            rt.hierarchy.hide_icons();
        }
        tracing::info!("Quick hide 关闭：已恢复显示全部栅栏");
    }
}

/// 一键切换桌面模式：栅栏 ⇄ 原始桌面。
///
/// 切到原始桌面：立即恢复真实图标，栅栏 0.22s 淡出（淡完不再接收命中）；
/// 切回栅栏：隐藏真实图标，栅栏淡入。控制中心本身始终可见，保证随时能切回。
fn toggle_desktop(rt: &mut Runtime) {
    // 桌面模式与 Quick hide 互斥：进入桌面切换前先恢复栅栏视觉，避免两个隐藏状态叠加。
    rt.quick_hide = false;
    rt.desk.desktop_mode = !rt.desk.desktop_mode;
    unsafe {
        (*rt.overlay_ptr).set_desktop_menu_enabled(true);
        (*rt.overlay_ptr).set_double_click_hide_enabled(
            !rt.desk.desktop_mode && rt.desk.settings.double_click_hide,
        );
    }
    if rt.desk.desktop_mode {
        rt.hierarchy.restore_icons();
        rt.desktop_fade = Some(PanelTween {
            t0: Instant::now(),
            dur: 0.22,
            from: 1.0,
            to: 0.0,
        });
    } else {
        rt.hierarchy.hide_icons();
        rt.desktop_fade = Some(PanelTween {
            t0: Instant::now(),
            dur: 0.22,
            from: 0.0,
            to: 1.0,
        });
    }
    arm_anim_timer(rt);
    if let Err(e) = rt.store.save(&rt.desk) {
        tracing::warn!("桌面模式持久化失败: {e}");
    }
}

/// 当前光标在虚拟屏幕的物理坐标（右键菜单弹出位置 / IME 窗口定位用）。
fn cursor_screen() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}
