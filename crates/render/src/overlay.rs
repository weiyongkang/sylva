//! overlay 窗口：挂在桌面壳层下的透明子窗口，承载 WinRT 合成视觉树。
//!
//! - 覆盖整个虚拟屏幕（多显示器），位置随父窗口屏幕坐标实时计算；
//! - `WS_EX_NOACTIVATE` 不抢焦点；窗口内容完全由 WinRT `Windows.UI.Composition`
//!   视觉树提供（`WS_EX_NOREDIRECTIONBITMAP` 无重定向位图——合成器直连窗口，
//!   `CreateDesktopWindowTarget` 才可用，且 BackdropBrush 才能采样到窗口背后
//!   真实的桌面，这是真·实时模糊的前置要求）；
//! - **点击穿透**：窗口区域被 `SetWindowRgn` 裁剪为全部栅栏矩形的并集
//!   （`CombineRgn(RGN_OR)`）。区域外的鼠标命中直接落到下方窗口（桌面/其他应用）。
//!   不用 `WM_NCHITTEST` 返回 `HTTRANSPARENT`——它只能把点击转发给**同一进程**
//!   的窗口，而 Explorer 桌面是不同进程，全屏 overlay 会变成点击死区；
//! - 交互：标题栏拖动栅栏、右下角手柄缩放、双击图标打开（窗口类需 `CS_DBLCLKS`）。
//!   事件以 `OverlayEvent` 交给 App 层回调处理；回调返回新的命中模型，窗口据此
//!   重建区域并更新命中数据（拖动过程每次移动都重建区域，栅栏随之移动/缩放）；
//! - 窗口状态（命中模型 / 拖拽状态 / 事件回调）保存在 `GWLP_USERDATA`，
//!   由 `OverlayWindow` 独占生命周期，同一线程读写，无需跨线程同步。

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, HBRUSH, HDC, HRGN, RGN_OR,
    SetBkColor, SetTextColor, SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::Ime::{
    GCS_COMPSTR, GCS_RESULTSTR, IME_COMPOSITION_STRING, ImmGetCompositionStringW, ImmGetContext,
    ImmReleaseContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, HOT_KEY_MODIFIERS, MOD_CONTROL, MOD_SHIFT, RegisterHotKey,
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    UnregisterHotKey, VK_CONTROL, VK_F10, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GWLP_USERDATA, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowThreadProcessId, HC_ACTION, HCURSOR, HHOOK, HICON, HTCLIENT,
    HTTRANSPARENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
    IDC_SIZENWSE, IDC_SIZEWE, IDI_APPLICATION, KillTimer, LoadCursorW, LoadIconW, MSG,
    MSLLHOOKSTRUCT, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SM_CXDOUBLECLK, SM_CXVIRTUALSCREEN, SM_CYDOUBLECLK, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_SHOWNA, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
    SWP_NOREDRAW, SWP_NOZORDER, SendMessageW, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage,
    UnhookWindowsHookEx, WH_MOUSE_LL, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_CTLCOLOREDIT,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_ERASEBKGND, WM_HOTKEY, WM_IME_COMPOSITION,
    WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KILLFOCUS,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST,
    WM_QUERYENDSESSION, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETICON, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
    WindowFromPoint,
};
use windows::core::{PCWSTR, Result};

use sylva_core::drag::{DropEffect, DropRejection};
use sylva_core::model::{FenceLayout, FenceStyle, SidebarPosition};
use sylva_core::sync::SyncDiff;

/// 窗口类名（全局唯一，单实例）。
pub const CLASS_NAME: &str = "SylvaOverlay";
/// 隐藏焦点代理窗口类名（独立顶层，离屏 1×1，DefWindowProc 处理即可）。
const PROXY_CLASS: &str = "SylvaFocusProxy";

/// 外部通知主循环退出的消息（WM_APP + 1）。
/// 由 `run_message_loop` 的调用方决定在退出前恢复现场（如恢复真实桌面图标）。
pub const WM_APP_QUIT: u32 = 0x8000 + 1;

/// App 层注入一个 `OverlayEvent`（WM_APP + 2）。`lParam` 指向一个
/// `Box<OverlayEvent>`（发送方 `Box::into_raw`，接收方 `Box::from_raw` 释放）。
/// 用途：就地重命名提交后，绕过鼠标消息直接触发一次完整重绘 + 命中模型重建。
pub const WM_SYLVA_INJECT: u32 = 0x8000 + 2;

/// 托盘图标回调消息（WM_APP + 3）：`lParam` 为托盘鼠标消息（WM_RBUTTONUP 等）。
pub const WM_TRAY: u32 = 0x8000 + 3;

/// 低层鼠标钩子捕获到“桌面空白处右键”（WM_APP + 4）：App 弹出新建栅栏菜单。
pub const WM_SYLVA_DESKTOP_MENU: u32 = 0x8000 + 4;

/// 桌面目录变动监听线程投递（WM_APP + 5）：通知 App 触发异步镜像同步（无附加数据）。
pub const WM_SYLVA_DESKTOP_CHANGED: u32 = 0x8000 + 5;

/// 低层鼠标钩子捕获到“桌面空白处左键双击”（WM_APP + 6）：App 切换 Quick Hide。
pub const WM_SYLVA_DESKTOP_DBLCLICK: u32 = 0x8000 + 6;

/// 重复启动唤醒已有实例并打开控制中心（WM_APP + 7）。
pub const WM_SYLVA_OPEN_CONSOLE: u32 = 0x8000 + 7;

/// 托盘图标 ID（进程内唯一）。
const TRAY_ID: u32 = 1;

/// 全局退出热键 ID（默认 Ctrl+Shift+F10）。
pub const QUIT_HOTKEY_ID: i32 = 1;

/// 控制台开关热键 ID（默认 Ctrl+Alt+T）。
pub const CONSOLE_HOTKEY_ID: i32 = 2;
/// Quick hide 热键 ID（默认 Ctrl+Alt+H）。
pub const QUICK_HIDE_HOTKEY_ID: i32 = 3;
/// 全局图标搜索热键 ID（默认 Ctrl+Alt+F）。
pub const SEARCH_HOTKEY_ID: i32 = 4;

/// 库同步定时器 ID：周期触发 `SyncLibrary`，App 检查库文件夹中已被外部删除的
/// 文件，同步移除栅栏对应项（「库内删除 → 栅栏项消失」）。
const SYNC_LIBRARY_TIMER: usize = 0x5311;
/// 库同步间隔（毫秒）。
const SYNC_LIBRARY_MS: u32 = 4000;

/// 动画定时器 ID：周期触发 `AnimTick`，App 推进控制台面板/待办行动画并重绘。
/// 无动画进行时由 App 通知停止（保持空闲 0% CPU）。
const ANIM_TIMER: usize = 0x5312;
/// 动画帧间隔（毫秒，≈60fps）。
const ANIM_MS: u32 = 16;

/// 图标拖出到桌面/资源管理器前的延迟定时器：给跨栅栏分类留出穿过空隙的时间。
const DRAG_OUT_TIMER: usize = 0x5313;
/// 延迟时长（毫秒）；按住 Shift 可立即拖出。
const DRAG_OUT_DELAY_MS: u32 = 400;

/// 底部 toast 自动消失定时器（3s 一次性，与 DRAG_OUT_TIMER 独立编号）。
const TOAST_TIMER: usize = 0x5314;
const TOAST_MS: u32 = 3000;

/// 折叠栅栏悬停自动展开/卷回延迟定时器（一次性）。
const PEEK_UNFOLD_TIMER: usize = 0x5315;

/// 右下角缩放手柄尺寸（物理像素）。App 层用同样数值生成手柄命中区域。
pub const GRIP_SIZE: f32 = 26.0;
/// 左/右/下边缘的缩放松动距离（物理像素），拖边缘即可改宽/改高。
pub const EDGE_RESIZE: f32 = 9.0;
/// 非手柄角的缩放松动距离（物理像素，左下/右上角）。
pub const CORNER_RESIZE: f32 = 12.0;
/// 按下与松开间鼠标位移小于该值即视为「单击」（选中图标，如资源管理器）；
/// 超过则视为拖动（移动栅栏）。
pub const CLICK_DRAG_THRESHOLD: f32 = 5.0;
/// 侧边栏图标拖动排序的启动阈值（像素）：按下后移动超过此距离才进入 reorder 模式。
const REORDER_THRESHOLD: f32 = 8.0;
/// 栅栏内图标拖出（OLE 拖放）的启动阈值（像素）。
const DRAG_OUT_THRESHOLD: f32 = 6.0;

/// 类只注册一次（同一 HINSTANCE）。
static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();
static PROXY_CLASS_REGISTERED: OnceLock<()> = OnceLock::new();
/// 低层鼠标钩子回调使用的原子状态（禁止在钩子中解引用 `GWLP_USERDATA` 造成可变别名 UB）。
static DESKTOP_HOOK_HWND: AtomicIsize = AtomicIsize::new(0);
static DESKTOP_MENU_ENABLED: AtomicBool = AtomicBool::new(true);
static DOUBLE_CLICK_HIDE_ENABLED: AtomicBool = AtomicBool::new(false);
static LAST_DESK_CLICK_MS: AtomicU32 = AtomicU32::new(0);
static LAST_DESK_CLICK_X: AtomicI32 = AtomicI32::new(0);
static LAST_DESK_CLICK_Y: AtomicI32 = AtomicI32::new(0);

/// 矩形（虚拟屏幕坐标，物理像素）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    /// 点是否在矩形内（含边界）。
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// 一个栅栏的命中数据：整体矩形（区域 + 兜底命中）、标题栏（移动把手）、
/// 右下角手柄（缩放把手）。`id` 是 App 层 `desk.fences` 的下标。
#[derive(Debug, Clone, Copy)]
pub struct FenceHit {
    pub body: RectF,
    pub title: RectF,
    pub grip: RectF,
    pub id: usize,
    /// 侧边栏悬停工具提示矩形（可延伸到栅栏之外）；None = 无。用于把工具提示
    /// 区域并入窗口区域，否则区域外的绘制不可见。
    pub tooltip: Option<RectF>,
    /// 是否为侧边栏布局（用于拖动排序判定）。
    pub is_sidebar: bool,
    /// 是否显示标题文字；false 时标题命中高度为 0，空白拖动用于移动栅栏。
    pub show_title: bool,
    /// 是否接受图标拖入（文件夹门户为只读镜像，false）。
    pub accepts_drop: bool,
}

/// 一个图标的命中数据。`fence` / `icon` 分别是 App 层 `desk.fences` 下标
/// 与该栅栏 `icon_ids` 下标（与场景中图标的排列一一对应）。
#[derive(Debug, Clone, Copy)]
pub struct IconHit {
    pub rect: RectF,
    pub fence: usize,
    pub icon: usize,
    /// 该格是溢出格（九宫格缩略图）：点击 = 展开/收起，不打开文件。
    pub overflow: bool,
}

/// 控制台面板内可点击的控件。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ConsoleZone {
    /// 关闭控制台面板（折叠为胶囊，不销毁）。
    Close,
    /// 点击折叠胶囊 / 空白：展开面板。
    Expand,
    /// 标题栏「切换桌面」按钮：栅栏 ⇄ 原始桌面。
    DesktopToggle,
    /// 左侧导航「系统与桌面」。
    NavSystem,
    /// 左侧导航「恢复与快捷键」。
    NavRecovery,
    /// 栅栏管理页：选中第 `index` 个栅栏显示详情控制。
    FenceSelect(usize),
    /// 左侧栅栏列表悬停一键显隐按钮。
    FenceQuickHide(usize),
    /// 网格单元格档位：小 / 中 / 大。
    FenceCellSize(sylva_core::model::CellSize),
    /// 系统控制：快速隐藏全部栅栏。
    QuickHide,
    /// 系统控制：一键折叠全部可折叠栅栏。
    FoldAllFences,
    /// 系统控制：一键展开全部栅栏。
    ExpandAllFences,
    /// 系统控制：一键等距整理排布全部普通/门户栅栏。
    TidyFences,
    /// 系统控制：切换深色/浅色/跟随系统主题。
    ThemeMode(sylva_core::config::ThemeMode),
    /// 系统控制：切换开机自启。
    ToggleAutostart,
    /// 系统控制：允许/禁止栅栏相互叠加。
    ToggleFenceOverlap,
    /// 系统控制：锁定所有栅栏的位置与尺寸（防止误拖/误缩放）。
    ToggleLockFences,
    /// 系统控制：双击桌面空白处切换快速隐藏。
    ToggleDoubleClickHide,
    /// 系统控制：桌面收件箱显示「此电脑 / 回收站」。
    ToggleSystemIcons,
    /// 恢复与快捷键页：点击录制第 idx 项全局热键。
    RecordHotkey(u8),
    /// 恢复与快捷键页：恢复全部默认全局热键。
    ResetHotkeys,
    /// 系统控制：栅栏间距 −/+（方向 ±1，步长由 App 决定）。
    SettingGap(i32),
    /// 系统控制：桌面留白 −/+。
    SettingInset(i32),
    /// 系统控制：重置控制中心为屏幕 1/3 默认尺寸与安全位置。
    ResetConsoleSize,
    /// 恢复与快捷键页：撤销上一步。
    UndoLast,
    /// 恢复与快捷键页：手动创建快照。
    CreateSnapshot,
    /// 恢复与快捷键页：恢复指定 ID 快照。
    RestoreSnapshot(u64),
    /// 恢复与快捷键页：打开数据目录。
    OpenDataDir,
    /// 恢复与快捷键页：导出布局配置到 JSON 文件。
    ExportConfig,
    /// 恢复与快捷键页：从 JSON 文件导入布局配置。
    ImportConfig,
    FenceLayout(FenceLayout),
    FenceStyle(FenceStyle),
    /// 栅栏管理页：设置侧边栏停靠位置（仅 Sidebar 布局有效）。
    FenceSidebarPos(SidebarPosition),
    FenceTint(Option<[f32; 3]>),
    /// 是否显示标题文字。
    FenceShowTitle(bool),
    /// 是否显示图标名称。
    FenceShowLabels(bool),
    /// 网格容量不足时的处理方式：九宫格折叠 / 换行滚动。
    FenceOverflow(sylva_core::model::OverflowMode),
    /// 图标显示形状：方角 / 圆角 / 圆形。
    FenceIconShape(sylva_core::model::IconShape),
    /// 图标悬停效果：关闭 / 高亮 / 放大。
    FenceHoverEffect(sylva_core::model::HoverEffect),
    /// 网格选择器：选择第 (列, 行) 个小格。
    GridPicker(u32, u32),
    /// 网格选择器：恢复自动行列（0×0）。
    GridResetAuto,
    /// 栅栏快捷排序（名称 / 类型 / 修改时间）。
    SortFence(sylva_core::commands::SortBy),
    /// 桌面收件箱：是否隐藏已被其他栅栏收录的项。
    FenceHideClassified(bool),
    /// 折叠态下悬停标题栏自动展开。
    FenceAutoUnfold(bool),
    /// 是否渲染该栅栏（true = 隐藏）。
    FenceHidden(bool),
    /// 重命名当前选中的栅栏。
    RenameFence,
    /// 折叠 / 展开当前选中的栅栏（Roll-up）。
    ToggleFenceFold,
    /// 网格列数增量（±1；0 = 自动）。
    FenceGridCols(i32),
    /// 网格可见行数增量（±1；0 = 自动）。
    FenceGridRows(i32),
    /// 背景填充不透明度档位。
    FenceOpacity(f32),
    /// 打开系统颜色选择器自定义色调。
    FenceCustomColor,
    /// 栅栏管理页：「添加栅栏」按钮。
    AddFence,
    /// 栅栏管理页：发起删除栅栏（进入二次确认）。
    RemoveFence,
    /// 栅栏管理页：确认删除栅栏。
    ConfirmDeleteFence,
    /// 栅栏管理页：取消删除栅栏。
    CancelDeleteFence,
    /// 栅栏管理页：清理当前栅栏的失效引用。
    CleanInvalidRefs,
    /// 文件夹门户：在资源管理器中打开目录。
    OpenPortalFolder,
    /// 文件夹门户：更改绑定目录。
    ChangeStoragePath,
    /// 文件夹门户：解除门户链接转为普通栅栏。
    DetachPortal,
    /// 栅栏外观卡：将当前栅栏的视觉外观同步应用到全部栅栏。
    ApplyAppearanceToAll,
}

/// 控制台（插件面板）的命中数据：整体矩形（窗口区域 + 命中判定范围）、
/// 标题栏（拖动把手）、各控件矩形。
#[derive(Debug, Clone)]
pub struct ConsoleHit {
    /// 整个面板矩形（区域并集 + 命中范围；点在此矩形外不视为控制台点击）。
    pub rect: RectF,
    /// 标题栏（拖动控制台移动）。
    pub title: RectF,
    /// 控件矩形列表（与命中测试顺序一致，先命中的生效）。
    pub zones: Vec<(ConsoleZone, RectF)>,
}

/// 底部 toast 的命中数据：整块矩形 + 「撤销」动作矩形。
#[derive(Debug, Clone, Copy)]
pub struct ToastHit {
    pub rect: RectF,
    pub action: Option<RectF>,
}

/// 顶部全局搜索面板的命中数据：整个浮层面板 + 每行结果 `(fence, icon, rect)`。
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub panel: RectF,
    pub rows: Vec<(usize, usize, RectF)>,
}

/// 命中模型：窗口区域 + 交互命中测试的数据源。
#[derive(Debug, Clone, Default)]
pub struct HitModel {
    pub fences: Vec<FenceHit>,
    pub icons: Vec<IconHit>,
    /// 控制台面板；None = 未打开。
    pub console: Option<ConsoleHit>,
    /// 当前内联编辑框矩形（浮于栅栏之上）：点击内部用于定位光标，不再落到
    /// 下面的栅栏/图标（否则会误触发「点击别处提交编辑」）。
    pub edit_rect: Option<RectF>,
    /// 拖动/缩放时的对齐参考线条带（只并入窗口区域用于显示，不参与命中）。
    pub guides: Vec<RectF>,
    /// 底部撤销 toast；None = 未显示。
    pub toast: Option<ToastHit>,
    /// 顶部浮层搜索面板（输入框 + 下拉列表）；None = 未开启搜索。
    pub search: Option<SearchHit>,
    /// 是否锁定所有栅栏位置与尺寸（true 时禁止拖动/缩放栅栏本体，图标与点击不受影响）。
    pub lock_fences: bool,
}

impl HitModel {
    /// 是否没有任何可交互/可绘制内容（空区域判定用）。
    pub fn is_empty(&self) -> bool {
        self.fences.is_empty()
            && self.console.is_none()
            && self.edit_rect.is_none()
            && self.toast.is_none()
            && self.search.is_none()
    }
}

/// 缩放拖拽所作用的栅栏区域（决定改宽 / 改高 / 是否随动左上角）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeZone {
    /// 右边缘：只改宽度。
    Right,
    /// 下边缘：只改高度。
    Bottom,
    /// 右下角：宽高一起改。
    BottomRight,
    /// 左边缘：改宽度并随动 x。
    Left,
    /// 左下角：宽高一起改并随动 x。
    BottomLeft,
    /// 右上角：宽高一起改并随动 y。
    TopRight,
}

/// 用户交互事件（坐标全部为虚拟屏幕物理像素）。
#[derive(Debug, Clone)]
pub enum OverlayEvent {
    /// 拖动标题栏移动栅栏：目标位置（左上角）。
    FenceMove { fence: usize, pos: (f32, f32) },
    /// 单击栅栏标题（按下+松开且位移很小）：选中该栅栏，控制中心据此切页。
    FenceClicked { fence: usize },
    /// 双击栅栏标题：折叠 / 展开该栅栏。
    FenceDoubleClicked { fence: usize },
    /// 拖边缘/角标缩放：目标矩形（左上角 x, y 与新宽高 w, h）与作用的边。
    FenceResize {
        fence: usize,
        zone: ResizeZone,
        rect: (f32, f32, f32, f32),
    },
    /// 一次拖动结束（App 在此持久化布局）。
    FenceDragEnd { fence: usize },
    /// 双击栅栏内的图标。
    IconDoubleClicked { fence: usize, icon: usize },
    /// 单击栅栏内的图标（按下+松开且位移很小）：用于选中高亮，如资源管理器。
    /// `ctrl` = 切换多选，`shift` = 连续范围多选。
    IconClicked {
        fence: usize,
        icon: usize,
        ctrl: bool,
        shift: bool,
    },
    /// 图标被拖出栅栏（位移超过阈值）：App 解析路径并调用 OLE `SHDoDragDrop`。
    IconDragOut { fence: usize, icon: usize },
    /// 图标从普通栅栏拖到桌面空白处松手：从源栅栏移除引用并在桌面收件箱恢复显示。
    IconDropToBlank { fence: usize, icon: usize },
    /// 网格/列表内拖动图标排序：光标位置（App 据此算插入槽并出预览）。
    GridReorderDrag {
        fence: usize,
        icon: usize,
        mx: f32,
        my: f32,
    },
    /// 网格/列表内排序松手：App 按落点计算最终槽位并落库。
    GridReorderEnd {
        fence: usize,
        icon: usize,
        mx: f32,
        my: f32,
    },
    /// 点击溢出格（九宫格缩略图）：展开/收起该栅栏的全部图标。
    OverflowClicked { fence: usize },
    /// 跨栅栏分类拖拽中：目标栅栏（None = 当前不在任何其他栅栏上）。
    IconClassifyDrag {
        from: usize,
        icon: usize,
        to: Option<usize>,
        ctrl: bool,
    },
    /// 跨栅栏分类释放：App 执行移动/复制；门户目标由 App 拒绝。
    IconClassifyDrop {
        from: usize,
        icon: usize,
        to: usize,
        ctrl: bool,
    },
    /// 分类拖拽取消（离开目标/释放到空白）。
    IconClassifyCancel,
    /// 框选拖拽（橡皮筋）：`rect` 是当前框选矩形，`selected` 是框中的图标（拖动中逐帧上报）。
    SelectDrag {
        fence: usize,
        rect: (f32, f32, f32, f32),
        selected: Vec<(usize, usize)>,
    },
    /// 框选拖拽结束：清除橡皮筋显示（选择结果已在最后一次 `SelectDrag` 中生效）。
    SelectEnd,
    /// 就地重命名提交后由 App 注入：仅用于触发一次完整重绘 + 命中模型重建
    /// （场景数据已在注入前改好）。
    EditCommitted,
    /// 鼠标点在编辑框内：`x` 为虚拟屏幕物理坐标，App 据此把光标定位到对应字符。
    /// 点击编辑框不再穿透到下面的栅栏/图标（避免误触发「点击别处提交」）。
    EditCaret { x: f32 },
    /// 右键按下：`icon` 为 Some 表示点在图标的图标上，None 表示点在栅栏空白/标题上。
    /// `pos` 为虚拟屏幕坐标（App 层据此弹上下文菜单）。
    ContextMenu {
        fence: usize,
        icon: Option<usize>,
        pos: (f32, f32),
    },
    /// 鼠标悬停到某个图标（用于高亮反馈）。
    HoverEnter { fence: usize, icon: usize },
    /// 鼠标移出所有图标（清除高亮）。
    HoverLeave,
    /// 光标位置变化（虚拟屏幕物理坐标）：App 层据此做连续 Dock 放大，
    /// 位置未变时不上报（避免无谓重绘）。
    CursorMove { x: f32, y: f32 },
    /// 光标离开窗口（`WM_MOUSELEAVE`）：App 层清除 Dock 放大（恢复 1.0）。
    CursorLeave,
    /// 文件被拖入某个栅栏（OLE `IDropTarget`）：App 把这些路径加进该栅栏。
    FilesDropped {
        fence: usize,
        paths: Vec<String>,
        rejected: Vec<DropRejection>,
        effect: DropEffect,
    },
    /// OLE 拖放悬停：目标栅栏与当前放置效果（None = 光标不在栅栏/数据不支持）。
    DragHover {
        fence: Option<usize>,
        effect: DropEffect,
    },
    /// OLE 拖放离开窗口：清除悬停高亮。
    DragLeave,
    /// 鼠标滚轮滚动某栅栏：`delta` 是滚轮原始刻度（正=向上/远离，负=向下）。
    FenceScroll { fence: usize, delta: i32 },
    /// 托盘图标：右键（显示控制中心/退出菜单）。
    TrayMenu,
    /// 托盘图标：单击（切换控制中心开合）。
    TrayToggle,
    /// 外部请求打开控制中心（如重复启动 exe 唤醒已有实例）。
    OpenConsole,
    /// 控制台控件悬停变化（None = 移出所有控件；仅展开面板内上报）。
    ConsoleHover { zone: Option<ConsoleZone> },
    /// 控制台（插件面板）内点击某个控件。
    ConsoleClick { zone: ConsoleZone },
    /// 控制中心滑轨/网格拖动中的控件更新。
    ConsoleControlDrag { zone: ConsoleZone },
    /// 控制中心滑轨/网格拖动结束（持久化一次）。
    ConsoleControlDragEnd,
    /// 在控制台面板上滚动滚轮（待办列表滚动）：`delta` 是滚轮原始刻度，
    /// `pos` 是光标位置（区分"滚栅栏列表"还是"滚右侧设置页"）。
    ConsoleScroll { delta: i32, pos: (f32, f32) },
    /// 拖动控制台标题栏：目标左上角（虚拟屏幕坐标）。
    ConsoleMove { pos: (f32, f32) },
    /// 控制台拖动结束（App 在此持久化位置）。
    ConsoleDragEnd,
    /// 拖控制台右/下边缘或右下角：目标矩形（宽高随动，左上角锚定不变）。
    ConsoleResize { rect: (f32, f32, f32, f32) },
    /// 控制台缩放拖拽结束（App 在此持久化尺寸）。
    ConsoleResizeEnd,
    /// 全局热键 Ctrl+Alt+T：切换控制台开关。
    ConsoleToggle,
    /// 全局热键 Ctrl+Alt+H / 托盘菜单：隐藏或恢复全部栅栏视觉。
    QuickHideToggle,
    /// 全局热键（默认 Ctrl+Alt+F）：打开/关闭全局图标搜索条。
    SearchToggle,
    /// 点击全局搜索下拉列表中的某一项（直接打开并关闭搜索）。
    SearchResultClick { fence: usize, icon: usize },
    /// 光标悬停在全局搜索下拉列表的某一行（None = 移出列表）。
    SearchResultHover { index: Option<usize> },
    /// 折叠栅栏悬停展开/卷回延迟定时器到期。
    PeekTimer,
    /// 点击底部 toast 的「撤销」动作。
    ToastAction,
    /// toast 3s 定时器到期：清除 toast 并重绘。
    ToastExpired,
    /// 键盘按下（overlay 获得焦点时）：`vk` 虚拟键码与修饰键状态。
    /// 文本字符走 `Char`（经 TranslateMessage 转换）。
    KeyDown {
        vk: u32,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    /// 文本字符（非 IME 合成路径的普通输入）。
    Char { ch: u16 },
    /// IME 开始合成。
    ImeStart,
    /// IME 合成更新：`text` 为当前合成串，`caret` 为合成串内光标。
    ImeCompose { text: String, caret: usize },
    /// IME 合成结果上屏（最终提交的文本）。
    ImeResult { text: String },
    /// IME 合成结束（上屏）。
    ImeEnd,
    /// overlay 失去键盘焦点（内联编辑应取消聚焦但不丢文本）。
    OverlayFocusLost,
    /// 桌面目录变动监听：收件箱需要重新镜像（具体差异由 App 计算）。
    DesktopChanged,
    /// 后台周期同步完成：主线程应用结构化差异。
    SyncDiff(Box<SyncDiff>),
    /// 定时器周期触发：App 检查内部库文件夹，删除的库文件对应栅栏项同步移除。
    SyncLibrary,
    /// 动画定时器触发（ANIM_TIMER，16ms）：App 推进控制台面板/待办行动画。
    /// 无动画进行时 App 调用 `OverlayWindow::set_anim_active(false)` 停止本定时器。
    AnimTick,
    /// 所在显示器 DPI 变化（`WM_DPICHANGED`）：`dpi` 为新 x-DPI。
    /// App 据此重算主题缩放并重新夹屏 + 重绘（Per-Monitor v2 下的实时跟随）。
    DpiChanged { dpi: u32 },
    /// 显示拓扑/分辨率变化（`WM_DISPLAYCHANGE`）：虚拟屏宽高可能已变。
    /// App 据此重算虚拟屏尺寸并重新夹屏 + 重绘（找回超屏栅栏）。
    DisplayChange,
    /// 侧边栏图标拖动中（重排序）：`icon` 是被拖动的图标在 `icon_ids` 中的下标，
    /// `(mx, my)` 为当前光标位置（虚拟屏幕物理像素）。
    SidebarReorderDrag {
        fence: usize,
        icon: usize,
        mx: f32,
        my: f32,
    },
    /// 侧边栏图标拖动结束：`from` 是原始下标，`to` 是目标插入位置。
    SidebarReorderEnd {
        fence: usize,
        from: usize,
        to: usize,
    },
    /// 系统注销/关机（`WM_QUERYENDSESSION` / `WM_ENDSESSION`）：App 立即恢复真实桌面图标。
    SystemShutdown,
    /// 栅栏模式下右键桌面空白处：App 弹出“新建栅栏”菜单。
    DesktopMenu,
    /// 栅栏模式下双击桌面空白处：App 切换 Quick Hide。
    DesktopDoubleClick,
    /// 系统深/浅色主题变化（`WM_SETTINGCHANGE`）：App 重新计算主题 Token 并重绘。
    SystemThemeChanged,
}

/// 拖拽会话（按下到松开之间持续有效）。
#[derive(Debug, Clone, Copy)]
struct DragState {
    kind: DragKind,
    fence: usize,
    /// 按下时的鼠标位置（虚拟屏幕坐标）；原始目标 = `orig + (鼠标 - start)`。
    start: (f32, f32),
    /// 按下时栅栏的整体矩形（吸附/碰撞的基准原点）。
    orig: RectF,
    /// 按下点是否落在某图标上（该栅栏内图标下标）；用于单击选中判定。
    pressed_icon: Option<usize>,
    /// 按下时是否按住 Ctrl（单击时决定「切换选择」还是「单选」）。
    ctrl: bool,
    /// 本次拖拽是否已越过阈值并实际发出过 `FenceMove` / `FenceResize`：
    /// 保证纯单击手抖不会弹出参考线，且一旦发出过移动/缩放，松手必发 `FenceDragEnd` 清除参考线。
    moved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum DragKind {
    /// 标题栏/图标拖动 → 移动栅栏。
    Move,
    /// 空白处拖动 → 框选（橡皮筋多选，资源管理器行为）。
    Select,
    /// 边缘/角标拖动 → 缩放（记录作用于哪个区域）。
    Resize(ResizeZone),
    /// 控制台标题栏拖动 → 移动控制台面板。
    ConsoleMove,
    /// 控制台右/下边缘或右下角拖动 → 缩放面板（锚定左上角）。
    ConsoleResize(ResizeZone),
    /// 侧边栏图标拖动 → 重新排序。
    SidebarReorder,
    /// 网格/列表内拖动图标 → 重排（松手才落库）。
    GridReorder,
    /// 跨栅栏分类拖拽（目标栅栏；None = 暂未命中）。
    Classify { target: Option<usize> },
    /// 控制中心透明度滑轨拖动。
    ConsoleSlider,
    /// 控制中心网格选择器拖动。
    ConsoleGrid,
}

struct WindowState {
    model: HitModel,
    /// overlay 窗口在虚拟屏幕上的原点（屏幕坐标）。WM_MOUSEWHEEL 的坐标是屏幕坐标，
    /// 而命中模型是客户端/虚拟屏幕坐标，需要减去该原点（多屏负坐标尤其重要）。
    origin: (i32, i32),
    drag: Option<DragState>,
    /// 当前悬停目标（栅栏下标, 图标下标）；仅在变化时上报 Hover 事件。
    hovered: Option<(usize, Option<usize>)>,
    /// 当前悬停的控制台控件（仅在变化时上报 ConsoleHover 事件）。
    console_hovered: Option<ConsoleZone>,
    /// 当前悬停的全局搜索下拉结果行下标。
    search_hovered: Option<usize>,
    /// 上次上报的光标位置（仅位置变化才发 CursorMove，避免无谓重绘）。
    last_cursor: Option<(f32, f32)>,
    /// 是否已安排“延迟拖出”定时器（避免每次鼠标移动都重置计时）。
    drag_out_timer: bool,
    /// 当前是否正在显示可自动关闭的 toast。
    toast_active: bool,
    /// 光标当前是否悬停在 toast 上（悬停暂停倒计时，离开恢复）。
    toast_hovered: bool,
    /// 上次 SetWindowRgn 的矩形快照：区域几何未变时跳过 SetWindowRgn，
    /// 不对系统已接管的旧 `HRGN` 调用 `EqualRgn`。
    last_region_rects: Vec<(i32, i32, i32, i32)>,
    /// App 层事件处理器；返回新的命中模型以同步区域与命中数据。
    ///
    /// 返回 `None` 表示丢弃本事件、保持当前命中模型：App 在模态菜单 / 属性页等
    /// 嵌套消息循环期间会再入本回调（定时器、悬停、注入事件），此时 `&mut Runtime`
    /// 借用已被外层占用，再入必然借用冲突崩溃，必须让事件静默丢弃。
    handler: Option<Box<dyn FnMut(OverlayEvent) -> Option<HitModel>>>,
    /// 编辑框（重命名/待办输入）背景画刷：`WM_CTLCOLOREDIT` 返回它让 EDIT 用深色底。
    edit_brush: HBRUSH,
}

/// overlay 窗口。
pub struct OverlayWindow {
    pub hwnd: HWND,
    /// 隐藏的焦点代理窗口（独立顶层，离屏 1×1）：内联编辑需要键盘焦点，
    /// 但 overlay 必须保持 `WS_EX_NOACTIVATE`（激活它会把桌面壳层提到应用之上）。
    /// 聚焦代理只负责「成为前台进程」，键盘焦点仍给 overlay。
    proxy: HWND,
    /// 窗口在虚拟屏幕上的左上角（物理像素；可含负值，如副屏在主屏左/上方时）。
    pub x: i32,
    pub y: i32,
    /// 覆盖的虚拟屏幕尺寸（物理像素）。
    pub width: u32,
    pub height: u32,
    /// 是否因桌面目标层嵌入失败而降级为普通悬浮窗（供控制中心诊断页查询）。
    degraded: bool,
    state: *mut WindowState,
    /// 低层鼠标钩子（桌面空白处右键）；Drop 时解除。
    mouse_hook: Cell<Option<HHOOK>>,
}

impl OverlayWindow {
    /// 让 overlay 获得键盘输入（前台交给隐藏代理，overlay 本体不被激活/提层）。
    pub fn focus_for_input(&self) {
        unsafe {
            // 前台锁：非前台进程的 SetForegroundWindow 会被系统拒绝。经典解法是把
            // 本线程暂时挂到当前前台线程，再设前台，最后解挂——无需真正激活 overlay，
            // 桌面壳层仍保持在应用之下。
            let cur = GetCurrentThreadId();
            let fg_hwnd = GetForegroundWindow();
            let fg = GetWindowThreadProcessId(fg_hwnd, None);
            let attached = cur != fg && fg != 0 && AttachThreadInput(cur, fg, true).0 != 0;
            let _ = SetForegroundWindow(self.proxy);
            let _ = SetFocus(Some(self.hwnd));
            if attached {
                let _ = AttachThreadInput(cur, fg, false);
            }
        }
    }

    /// 创建 overlay：优先嵌入桌面目标层；失败最多重试 3 次，仍失败则降级为普通悬浮窗。
    pub fn create(parent: HWND) -> Result<Self> {
        let mut last_err = None;
        if !parent.is_invalid() {
            for attempt in 0..=3 {
                match Self::create_with_parent(parent, false) {
                    Ok(window) => {
                        if attempt > 0 {
                            tracing::warn!(attempt, "overlay 重试后成功嵌入桌面层");
                        }
                        return Ok(window);
                    }
                    Err(err) => {
                        tracing::warn!(attempt, %err, "overlay 嵌桌面层失败，准备重试");
                        last_err = Some(err);
                    }
                }
            }
        }
        tracing::warn!(error = ?last_err, "overlay 嵌入目标层失败，降级为普通悬浮窗");
        Self::create_with_parent(HWND::default(), true)
    }

    /// 是否处于降级悬浮窗状态（需求 §4.1：桌面接管状态可独立查询）。
    pub fn is_degraded(&self) -> bool {
        self.degraded
    }

    /// 在桌面壳层下创建覆盖整个虚拟屏幕的 overlay 窗口。
    fn create_with_parent(parent: HWND, degraded: bool) -> Result<Self> {
        let hmodule = unsafe { GetModuleHandleW(None)? };
        let hinstance = HINSTANCE(hmodule.0);
        ensure_class(hinstance);

        let (vx, vy, vw, vh) = virtual_screen();

        // 编辑框暗色背景画刷（重命名/待办输入共用），与玻璃卡片面板填充色一致。
        let edit_brush = unsafe { CreateSolidBrush(COLORREF(0x00_22_16_10)) }; // RGB(16,22,34)
        let state = Box::new(WindowState {
            model: HitModel::default(),
            origin: (vx, vy),
            drag: None,
            hovered: None,
            console_hovered: None,
            search_hovered: None,
            last_cursor: None,
            drag_out_timer: false,
            toast_active: false,
            toast_hovered: false,
            last_region_rects: Vec::new(),
            handler: None,
            edit_brush,
        });
        let state_ptr = Box::into_raw(state);

        let parent_opt = (!parent.is_invalid()).then_some(parent);
        let hwnd = match unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(wide(CLASS_NAME).as_ptr()),
                PCWSTR(wide("Sylva").as_ptr()),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                parent_opt,
                None,
                Some(hinstance),
                Some(state_ptr as *const core::ffi::c_void),
            )
        } {
            Ok(h) => h,
            Err(e) => {
                // 创建失败时立刻回收 state 与画刷，避免重试循环泄漏。
                unsafe {
                    let st = Box::from_raw(state_ptr);
                    if !st.edit_brush.0.is_null() {
                        let _ = DeleteObject(st.edit_brush.into());
                    }
                }
                return Err(e);
            }
        };

        // 隐藏焦点代理先于托盘/热键创建，失败时只需销毁 hwnd + state，不会残留托盘与热键。
        ensure_proxy_class(hinstance);
        let proxy = match unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(wide(PROXY_CLASS).as_ptr()),
                PCWSTR(wide("SylvaFocusProxy").as_ptr()),
                WS_POPUP,
                -32000,
                -32000,
                1,
                1,
                None,
                None,
                Some(hinstance),
                None,
            )
        } {
            Ok(p) => p,
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                    let st = Box::from_raw(state_ptr);
                    if !st.edit_brush.0.is_null() {
                        let _ = DeleteObject(st.edit_brush.into());
                    }
                }
                return Err(e);
            }
        };

        // 创建完成、消息泵启动前写入状态，wnd_proc 从此刻起可安全读取
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize) };
        let hicon = app_icon(hinstance);
        unsafe {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(hicon.0 as isize)),
            );
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(hicon.0 as isize)),
            );
        }

        // 托盘图标（通知区）：右键 = 控制中心菜单，左键单击 = 切换控制中心开合。
        // 同时注册 TaskbarCreated 消息，Explorer 重启后自动补回托盘图标。
        let _ = taskbar_created_msg();
        register_tray_icon(hwnd, hicon);

        let empty = unsafe { CreateRectRgn(0, 0, 0, 0) };
        unsafe { SetWindowRgn(hwnd, Some(empty), false) };

        // 全局热键：默认全部使用 Ctrl+Shift+组合键，后续由 App 按 `AppSettings.hotkeys` 动态重绑。
        let _ = unsafe {
            RegisterHotKey(
                Some(hwnd),
                QUIT_HOTKEY_ID,
                MOD_CONTROL | MOD_SHIFT,
                VK_F10.0 as u32,
            )
        };
        let _ = unsafe {
            RegisterHotKey(
                Some(hwnd),
                CONSOLE_HOTKEY_ID,
                MOD_CONTROL | MOD_SHIFT,
                b'T' as u32,
            )
        };
        let _ = unsafe {
            RegisterHotKey(
                Some(hwnd),
                QUICK_HIDE_HOTKEY_ID,
                MOD_CONTROL | MOD_SHIFT,
                b'H' as u32,
            )
        };
        let _shown = unsafe { ShowWindow(hwnd, SW_SHOWNA) };
        unsafe {
            let _ = ShowWindow(proxy, SW_SHOWNOACTIVATE);
        }

        // 仅先记录窗口句柄与默认开关；低层鼠标钩子延迟到主循环启动前通过
        // `install_desktop_hook` 安装，避免启动期同步枚举/提图阻塞消息泵触发
        // Windows `LowLevelHooksTimeout` 静默摘钩。
        DESKTOP_HOOK_HWND.store(hwnd.0 as isize, Ordering::Release);
        DESKTOP_MENU_ENABLED.store(true, Ordering::Release);

        // 库同步定时器：周期触发 `SyncLibrary`（见 `WM_TIMER` 处理）
        let _ = unsafe { SetTimer(Some(hwnd), SYNC_LIBRARY_TIMER, SYNC_LIBRARY_MS, None) };

        Ok(Self {
            hwnd,
            proxy,
            x: vx,
            y: vy,
            width: vw as u32,
            height: vh as u32,
            degraded,
            state: state_ptr,
            mouse_hook: Cell::new(None),
        })
    }

    /// 安装桌面空白右键/双击低层鼠标钩子（应在首帧初始化完毕、即将进入消息循环前调用，
    /// 防止启动耗时导致 Windows `LowLevelHooksTimeout` 静默卸载钩子）。
    pub fn install_desktop_hook(&self) {
        if self.mouse_hook.get().is_some() {
            return;
        }
        let hinst = unsafe { GetModuleHandleW(None) }
            .ok()
            .map(|m| HINSTANCE(m.0));
        match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(desktop_mouse_hook), hinst, 0) } {
            Ok(hook) => {
                self.mouse_hook.set(Some(hook));
                tracing::info!("桌面右键/双击鼠标钩子已就绪");
            }
            Err(e) => {
                tracing::warn!("桌面空白处右键菜单钩子安装失败（{e}）；仍可从托盘/栅栏右键操作");
            }
        }
    }

    /// 应用命中模型：更新命中数据并把窗口区域裁剪为栅栏并集（区域外点击穿透）。
    pub fn set_model(&self, model: HitModel) {
        let state = unsafe { &mut *self.state };
        state.model = model;
        apply_region(self.hwnd, &state.model, &mut state.last_region_rects);
    }

    /// 控制桌面右键钩子是否生效。保留开关用于诊断/异常场景；正常运行时始终开启，
    /// 菜单本身仍保留 Windows 原始项。
    pub fn set_desktop_menu_enabled(&self, enabled: bool) {
        DESKTOP_MENU_ENABLED.store(enabled, Ordering::Release);
    }

    /// 控制“双击桌面空白处切换 Quick Hide”钩子开关（仅栅栏模式下启用，原始桌面下关闭避免误触真实图标）。
    pub fn set_double_click_hide_enabled(&self, enabled: bool) {
        DOUBLE_CLICK_HIDE_ENABLED.store(enabled, Ordering::Release);
        if !enabled {
            LAST_DESK_CLICK_MS.store(0, Ordering::Relaxed);
        }
    }

    /// 安排折叠栅栏悬停自动展开/卷回的一次性定时器。
    pub fn schedule_peek_timer(&self, ms: u32) {
        unsafe {
            let _ = SetTimer(Some(self.hwnd), PEEK_UNFOLD_TIMER, ms, None);
        }
    }

    /// 取消折叠栅栏悬停定时器。
    pub fn cancel_peek_timer(&self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), PEEK_UNFOLD_TIMER);
        }
    }

    /// 动态重绑全局热键：先注销旧热键再按 `(id, mods, vk)` 重新注册，返回注册失败（冲突）的 ID 列表。
    pub fn rebind_hotkeys(&self, bindings: &[(i32, u32, u32)]) -> Vec<i32> {
        let mut failed = Vec::new();
        for &(id, _, _) in bindings {
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
        }
        for &(id, mods, vk) in bindings {
            let ok =
                unsafe { RegisterHotKey(Some(self.hwnd), id, HOT_KEY_MODIFIERS(mods), vk).is_ok() };
            if !ok {
                failed.push(id);
            }
        }
        failed
    }

    /// 设置用户交互事件处理器。回调返回新的命中模型（由 App 根据新布局生成），
    /// overlay 随即更新命中数据与窗口区域。
    pub fn set_event_handler(&self, handler: Box<dyn FnMut(OverlayEvent) -> Option<HitModel>>) {
        unsafe { &mut *self.state }.handler = Some(handler);
    }

    /// 启用/重置 toast 自动消失定时器；`active = false` 时停表。
    pub fn set_toast_timer(&self, active: bool) {
        let state = unsafe { &mut *self.state };
        state.toast_active = active;
        if !active {
            state.toast_hovered = false;
        }
        unsafe {
            if active && !state.toast_hovered {
                let _ = SetTimer(Some(self.hwnd), TOAST_TIMER, TOAST_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TOAST_TIMER);
            }
        }
    }

    /// 启用/停用动画定时器（16ms 触发一次 `AnimTick`）。
    /// App 在启动动画时启用、动画全部结束后停用，保证空闲时 0% CPU。
    pub fn set_anim_active(&self, active: bool) {
        unsafe {
            if active {
                let _ = SetTimer(Some(self.hwnd), ANIM_TIMER, ANIM_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            }
        }
    }

    /// 显示拓扑变化后把 overlay 重设到新的虚拟屏幕（移动 + 缩放）。
    /// `(vx, vy)` 为新虚拟屏原点（副屏在左/上时可负），`w×h` 为虚拟屏尺寸。
    /// 客户端坐标始终 = 虚拟屏幕坐标，无需换算（见 `create`）。
    pub fn resize(&mut self, vx: i32, vy: i32, w: u32, h: u32) {
        self.x = vx;
        self.y = vy;
        self.width = w;
        self.height = h;
        // 滚轮消息用屏幕坐标，拓扑变化后同步客户端原点。
        unsafe { (&mut *self.state).origin = (vx, vy) };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                vx,
                vy,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOREDRAW,
            );
        }
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        // 先解除低层鼠标钩子并清空全局句柄，避免销毁期间再入。
        DESKTOP_HOOK_HWND.store(0, Ordering::Release);
        if let Some(hook) = self.mouse_hook.take() {
            unsafe {
                let _ = UnhookWindowsHookEx(hook);
            }
        }
        unsafe {
            let _ = UnregisterHotKey(Some(self.hwnd), QUIT_HOTKEY_ID);
            let _ = UnregisterHotKey(Some(self.hwnd), CONSOLE_HOTKEY_ID);
            let _ = UnregisterHotKey(Some(self.hwnd), QUICK_HIDE_HOTKEY_ID);
            let _ = UnregisterHotKey(Some(self.hwnd), SEARCH_HOTKEY_ID);
            let _ = KillTimer(Some(self.hwnd), SYNC_LIBRARY_TIMER);
            let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            let _ = KillTimer(Some(self.hwnd), DRAG_OUT_TIMER);
            let _ = KillTimer(Some(self.hwnd), TOAST_TIMER);
            let _ = KillTimer(Some(self.hwnd), PEEK_UNFOLD_TIMER);
        }
        // 在 DestroyWindow 之前先释放事件处理器（其持有 Runtime → DropHandle / Compositor），
        // 确保 RevokeDragDrop 与 DComp Target 都在 hwnd 仍有效时执行。
        unsafe {
            let _ = (*self.state).handler.take();
        }
        // 移除托盘图标（在窗口销毁前移除更干净）
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ID;
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
        let _ = unsafe { DestroyWindow(self.hwnd) };
        let _ = unsafe { DestroyWindow(self.proxy) };
        unsafe {
            let st = Box::from_raw(self.state);
            if !st.edit_brush.0.is_null() {
                let _ = DeleteObject(st.edit_brush.into());
            }
        }
    }
}

/// 虚拟屏幕范围（屏幕坐标，物理像素）。
fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// 系统通知区重建广播消息（Explorer 重启时重新注册托盘图标）。
fn taskbar_created_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| {
        let name = wide("TaskbarCreated");
        unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
    })
}

/// 注册（或刷新）系统托盘图标；失败时记告警，避免静默丢失通知区入口。
fn register_tray_icon(hwnd: HWND, hicon: HICON) {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = hicon;
    let tip = wide("Sylva 桌面栅栏");
    for (i, c) in tip.iter().take(127).enumerate() {
        nid.szTip[i] = *c;
    }
    let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool()
        || unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool();
    if !ok {
        let err = windows::core::Error::from_thread();
        tracing::warn!(%err, "系统托盘图标注册失败");
    }
}

/// 加载 exe 内嵌主图标（资源 ID 1 = sylva.ico），缺失时回退系统默认应用图标，
/// 确保托盘图标与窗口图标永不为空。
fn app_icon(hinstance: HINSTANCE) -> HICON {
    // MAKEINTRESOURCE(1)：资源 ID 1 = sylva.ico（不是真正的指针，clippy 误报时放行）
    #[allow(clippy::manual_dangling_ptr)]
    let icon = unsafe { LoadIconW(Some(hinstance), PCWSTR(1 as *const u16)) }.ok();
    if let Some(h) = icon
        && !h.is_invalid()
    {
        return h;
    }
    unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default()
}

fn ensure_class(hinstance: HINSTANCE) {
    CLASS_REGISTERED.get_or_init(|| {
        let class_name = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            // CS_DBLCLKS：没有它双击会被拆成两次 WM_LBUTTONDOWN，
            // WM_LBUTTONDBLCLK 永远不会到达。
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            // 主图标 = exe 内嵌的 sylva.ico（资源 ID 1）。WNDCLASSW 无 hIconSm 字段，
            // 小图标在窗口创建后经 WM_SETICON(ICON_SMALL) 显式设置（任务栏按钮优先取它）。
            hIcon: app_icon(hinstance),
            hCursor: Default::default(),
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
        };
        let _atom = unsafe { RegisterClassW(&wc) };
        // 类重名时返回 0（唯一实例，忽略）
    });
}

/// 注册焦点代理窗口类（纯 DefWindowProc，不接收任何特殊消息）。
fn ensure_proxy_class(hinstance: HINSTANCE) {
    PROXY_CLASS_REGISTERED.get_or_init(|| {
        let class_name = wide(PROXY_CLASS);
        let wc = WNDCLASSW {
            style: Default::default(),
            lpfnWndProc: Some(proxy_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: Default::default(),
            hCursor: Default::default(),
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
        };
        let _atom = unsafe { RegisterClassW(&wc) };
    });
}

/// 焦点代理窗口过程：全部消息交给默认处理；额外监听 TaskbarCreated（无主顶层窗必收广播），
/// 在 Explorer 重启后自动为 overlay 补回托盘图标。
unsafe extern "system" fn proxy_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb = taskbar_created_msg();
    if tb != 0 && msg == tb {
        let raw = DESKTOP_HOOK_HWND.load(Ordering::Acquire);
        let overlay_hwnd = HWND(raw as *mut _);
        if !overlay_hwnd.is_invalid() {
            let hinst = unsafe { GetModuleHandleW(None) }
                .map(|m| HINSTANCE(m.0))
                .unwrap_or_default();
            register_tray_icon(overlay_hwnd, app_icon(hinst));
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 把命中模型的栅栏矩形并集设为窗口区域。区域外点击穿透。
///
/// 使用矩形整数快照判等，避免对已交给系统的旧 `HRGN` 调用 `EqualRgn`。
fn apply_region(hwnd: HWND, model: &HitModel, cached: &mut Vec<(i32, i32, i32, i32)>) {
    let rects = collect_region_rects(model);
    if *cached == rects {
        return;
    }
    let rgn =
        build_region_from_rects(&rects).unwrap_or_else(|| unsafe { CreateRectRgn(0, 0, 0, 0) });
    unsafe { SetWindowRgn(hwnd, Some(rgn), true) };
    *cached = rects;
}

/// 收集构成窗口区域的全部非空整数矩形列表。
fn collect_region_rects(model: &HitModel) -> Vec<(i32, i32, i32, i32)> {
    let mut out = Vec::new();
    let mut push = |r: RectF| {
        let x1 = r.x as i32;
        let y1 = r.y as i32;
        let x2 = (r.x + r.w) as i32;
        let y2 = (r.y + r.h) as i32;
        if x2 > x1 && y2 > y1 {
            out.push((x1, y1, x2, y2));
        }
    };
    for f in &model.fences {
        push(RectF {
            x: f.body.x - 2.0,
            y: f.body.y - 2.0,
            w: f.body.w + 4.0,
            h: f.body.h + 4.0,
        });
        if let Some(tt) = f.tooltip {
            push(tt);
        }
    }
    if let Some(er) = model.edit_rect {
        push(er);
    }
    if let Some(c) = &model.console {
        push(c.rect);
    }
    if let Some(t) = &model.toast {
        push(t.rect);
    }
    if let Some(s) = &model.search {
        push(s.panel);
    }
    for g in &model.guides {
        push(*g);
    }
    out
}

fn build_region_from_rects(rects: &[(i32, i32, i32, i32)]) -> Option<HRGN> {
    let mut acc: Option<HRGN> = None;
    for &(x1, y1, x2, y2) in rects {
        let rect = unsafe { CreateRectRgn(x1, y1, x2, y2) };
        match acc {
            None => acc = Some(rect),
            Some(dst) => {
                unsafe { CombineRgn(Some(dst), Some(dst), Some(rect), RGN_OR) };
                unsafe {
                    let _ = DeleteObject(rect.into());
                }
            }
        }
    }
    acc
}

/// 把全部栅栏矩形 + 侧边栏工具提示 + 内联编辑框 + 控制台面板合并成一个区域（供测试复用）。
#[cfg(test)]
fn build_region(model: &HitModel) -> Option<HRGN> {
    build_region_from_rects(&collect_region_rects(model))
}

/// 低层鼠标钩子：只在右键真正落在桌面背景（Progman / Explorer 顶层 WorkerW）时拦截，
/// 弹出保留 Windows 原始项的桌面菜单 + Sylva 子菜单。
///
/// 安全保证：
/// - 绝不在钩子内解引用 `GWLP_USERDATA`（彻底消除与 `wnd_proc`/模态循环的 `&mut WindowState` 别名 UB）；
/// - 严格通过 `sylva_shell::takeover::is_desktop_background_hwnd` 验证顶层根窗口为 Progman 或 Explorer WorkerW，
///   不拦截资源管理器、任务管理器、7-Zip、对话框等任何第三方应用的 `SysListView32`；
/// - 光标在栅栏/控制中心/toast 上时，`WindowFromPoint` 返回 `SylvaOverlay`，自然被放行给 overlay 处理。
unsafe extern "system" fn desktop_mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = wparam.0 as u32;
    if code == HC_ACTION as i32 {
        let raw_hwnd = DESKTOP_HOOK_HWND.load(Ordering::Acquire);
        let hwnd = HWND(raw_hwnd as *mut _);
        if !hwnd.is_invalid() {
            if (msg == WM_RBUTTONDOWN || msg == WM_RBUTTONUP)
                && DESKTOP_MENU_ENABLED.load(Ordering::Acquire)
            {
                let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
                let target = unsafe { WindowFromPoint(info.pt) };
                if target != hwnd && sylva_shell::takeover::is_desktop_background_hwnd(target) {
                    if msg == WM_RBUTTONUP {
                        unsafe {
                            let _ = PostMessageW(
                                Some(hwnd),
                                WM_SYLVA_DESKTOP_MENU,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    return LRESULT(1);
                }
            } else if msg == WM_LBUTTONDOWN && DOUBLE_CLICK_HIDE_ENABLED.load(Ordering::Acquire) {
                let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
                let target = unsafe { WindowFromPoint(info.pt) };
                if target != hwnd && sylva_shell::takeover::is_desktop_background_hwnd(target) {
                    let now = info.time.max(1);
                    let prev = LAST_DESK_CLICK_MS.load(Ordering::Relaxed);
                    let prev_x = LAST_DESK_CLICK_X.load(Ordering::Relaxed);
                    let prev_y = LAST_DESK_CLICK_Y.load(Ordering::Relaxed);
                    let max_dt = unsafe { GetDoubleClickTime() }.max(200);
                    let max_dx = (unsafe { GetSystemMetrics(SM_CXDOUBLECLK) } / 2).max(4);
                    let max_dy = (unsafe { GetSystemMetrics(SM_CYDOUBLECLK) } / 2).max(4);
                    if prev != 0
                        && now.wrapping_sub(prev) <= max_dt
                        && (info.pt.x - prev_x).abs() <= max_dx
                        && (info.pt.y - prev_y).abs() <= max_dy
                    {
                        LAST_DESK_CLICK_MS.store(0, Ordering::Relaxed);
                        unsafe {
                            let _ = PostMessageW(
                                Some(hwnd),
                                WM_SYLVA_DESKTOP_DBLCLICK,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    } else {
                        LAST_DESK_CLICK_MS.store(now, Ordering::Relaxed);
                        LAST_DESK_CLICK_X.store(info.pt.x, Ordering::Relaxed);
                        LAST_DESK_CLICK_Y.store(info.pt.y, Ordering::Relaxed);
                    }
                } else {
                    LAST_DESK_CLICK_MS.store(0, Ordering::Relaxed);
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            // 区域外的点根本不会进入本窗口（区域已裁剪为栅栏并集），
            // 能到达这里的一定在栅栏内 → HTCLIENT。状态未就绪时穿透兜底。
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return LRESULT(HTTRANSPARENT as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        // 合成器接管绘制，擦除由合成器完成
        WM_ERASEBKGND => LRESULT(1),
        // 边缘/角标缩放光标：像普通窗口一样给拖拽手势反馈（减去虚拟屏原点以兼容多屏负坐标）
        WM_SETCURSOR => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let state = unsafe { &mut *ptr };
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            let (cx, cy) = screen_to_client(pt, state.origin);
            let cur = cursor_at(&state.model, cx, cy);
            unsafe {
                let _ = SetCursor(Some(cur));
            }
            LRESULT(1)
        }
        // 滚轮滚动：控制台 / toast 优先，其次顶层栅栏（逆序匹配）。
        WM_MOUSEWHEEL => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let state = unsafe { &mut *ptr };
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
            if delta != 0 {
                let (px, py) = screen_to_client(pt, state.origin);
                if state
                    .model
                    .toast
                    .as_ref()
                    .is_some_and(|t| t.rect.contains(px, py))
                {
                    return LRESULT(0);
                }
                if let Some(c) = &state.model.console
                    && c.rect.contains(px, py)
                {
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::ConsoleScroll {
                            delta,
                            pos: (px, py),
                        },
                    );
                    return LRESULT(0);
                }
                if let Some(f) = state
                    .model
                    .fences
                    .iter()
                    .rev()
                    .find(|f| f.body.contains(px, py))
                {
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::FenceScroll { fence: f.id, delta },
                    );
                }
            }
            LRESULT(0)
        }
        // 拖拽途中鼠标捕获被外部打断（Alt+Tab / Win / UAC 等）：清理拖拽状态防止永久卡死。
        WM_CAPTURECHANGED => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                cancel_drag_out_timer(hwnd, state);
                if let Some(drag) = state.drag.take() {
                    match drag.kind {
                        DragKind::Select => emit_event(hwnd, state, OverlayEvent::SelectEnd),
                        DragKind::Classify { .. } => {
                            emit_event(hwnd, state, OverlayEvent::IconClassifyCancel)
                        }
                        DragKind::GridReorder
                        | DragKind::SidebarReorder
                        | DragKind::Move
                        | DragKind::Resize(_) => emit_event(
                            hwnd,
                            state,
                            OverlayEvent::FenceDragEnd { fence: drag.fence },
                        ),
                        DragKind::ConsoleMove => {
                            emit_event(hwnd, state, OverlayEvent::ConsoleDragEnd)
                        }
                        DragKind::ConsoleResize(_) => {
                            emit_event(hwnd, state, OverlayEvent::ConsoleResizeEnd)
                        }
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let state = unsafe { &mut *ptr };
            let (mx, my) = client_point(lparam);
            match msg {
                WM_LBUTTONDOWN => on_button_down(hwnd, state, mx, my),
                WM_LBUTTONUP => on_button_up(hwnd, state, mx, my),
                WM_LBUTTONDBLCLK => on_double_click(hwnd, state, mx, my),
                _ => unreachable!(),
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let state = unsafe { &mut *ptr };
            let (mx, my) = client_point(lparam);
            unsafe {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            // Toast 悬停暂停 3s 自动消失倒计时，离开恢复（需求 §7.2.7）。
            let over_toast = state
                .model
                .toast
                .as_ref()
                .is_some_and(|t| t.rect.contains(mx, my));
            if over_toast != state.toast_hovered {
                state.toast_hovered = over_toast;
                if state.toast_active {
                    unsafe {
                        if over_toast {
                            let _ = KillTimer(Some(hwnd), TOAST_TIMER);
                        } else {
                            let _ = SetTimer(Some(hwnd), TOAST_TIMER, TOAST_MS, None);
                        }
                    }
                }
            }
            // 非拖拽期间跟踪悬停：目标变化才上报（避免每帧重绘）。
            if state.drag.is_none() {
                let key = hover_key(&state.model, mx, my);
                if key != state.hovered {
                    state.hovered = key;
                    match key {
                        Some((f, Some(i))) => {
                            tracing::trace!(fence = f, icon = i, "悬停进入图标");
                            emit_event(hwnd, state, OverlayEvent::HoverEnter { fence: f, icon: i });
                        }
                        _ => emit_event(hwnd, state, OverlayEvent::HoverLeave),
                    }
                }
                let cz = state
                    .model
                    .console
                    .as_ref()
                    .filter(|c| c.rect.contains(mx, my))
                    .and_then(|c| console_zone_at(c, mx, my));
                if cz != state.console_hovered {
                    state.console_hovered = cz;
                    emit_event(hwnd, state, OverlayEvent::ConsoleHover { zone: cz });
                }
                let sh = state
                    .model
                    .search
                    .as_ref()
                    .and_then(|s| s.rows.iter().position(|(_, _, r)| r.contains(mx, my)));
                if sh != state.search_hovered {
                    state.search_hovered = sh;
                    emit_event(hwnd, state, OverlayEvent::SearchResultHover { index: sh });
                }
            }
            if state.last_cursor != Some((mx, my)) {
                state.last_cursor = Some((mx, my));
                emit_event(hwnd, state, OverlayEvent::CursorMove { x: mx, y: my });
            }
            on_mouse_move(hwnd, state, mx, my);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let state = unsafe { &mut *ptr };
            let (cx, cy) = cursor_client(state);
            if state.toast_hovered {
                let still_toast = state
                    .model
                    .toast
                    .as_ref()
                    .is_some_and(|t| t.rect.contains(cx, cy));
                if !still_toast {
                    state.toast_hovered = false;
                    if state.toast_active {
                        unsafe {
                            let _ = SetTimer(Some(hwnd), TOAST_TIMER, TOAST_MS, None);
                        }
                    }
                }
            }
            if let Some(key) = hover_key(&state.model, cx, cy) {
                if state.hovered != Some(key) {
                    state.hovered = Some(key);
                    match key {
                        (f, Some(i)) => {
                            emit_event(hwnd, state, OverlayEvent::HoverEnter { fence: f, icon: i })
                        }
                        _ => emit_event(hwnd, state, OverlayEvent::HoverLeave),
                    }
                }
                state.last_cursor = Some((cx, cy));
                unsafe {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                return LRESULT(0);
            }
            state.hovered = None;
            state.console_hovered = None;
            state.last_cursor = None;
            emit_event(hwnd, state, OverlayEvent::HoverLeave);
            emit_event(hwnd, state, OverlayEvent::CursorLeave);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let state = unsafe { &mut *ptr };
            let (mx, my) = client_point(lparam);
            // 命中：toast → 控制台 → 顶层图标/栅栏（逆序优先）。
            if state
                .model
                .toast
                .as_ref()
                .is_some_and(|t| t.rect.contains(mx, my))
            {
                return LRESULT(0);
            }
            if let Some(c) = &state.model.console
                && c.rect.contains(mx, my)
            {
                return LRESULT(0);
            }
            if let Some(f) = state
                .model
                .fences
                .iter()
                .rev()
                .find(|f| f.body.contains(mx, my))
            {
                if let Some(icon) = state
                    .model
                    .icons
                    .iter()
                    .find(|i| i.fence == f.id && i.rect.contains(mx, my))
                {
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::ContextMenu {
                            fence: icon.fence,
                            icon: Some(icon.icon),
                            pos: (mx, my),
                        },
                    );
                } else {
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::ContextMenu {
                            fence: f.id,
                            icon: None,
                            pos: (mx, my),
                        },
                    );
                }
            }
            LRESULT(0)
        }
        // 全局退出热键触发：与 WM_APP_QUIT 相同，走干净退出
        WM_HOTKEY if wparam.0 as i32 == QUIT_HOTKEY_ID => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // 控制台开关热键（Ctrl+Alt+T）：交给 App 切换插件面板
        WM_HOTKEY if wparam.0 as i32 == CONSOLE_HOTKEY_ID => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::ConsoleToggle);
            }
            LRESULT(0)
        }
        // Quick hide 热键（默认 Ctrl+Alt+H）
        WM_HOTKEY if wparam.0 as i32 == QUICK_HIDE_HOTKEY_ID => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::QuickHideToggle);
            }
            LRESULT(0)
        }
        // 全局图标搜索热键（默认 Ctrl+Alt+F）
        WM_HOTKEY if wparam.0 as i32 == SEARCH_HOTKEY_ID => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::SearchToggle);
            }
            LRESULT(0)
        }
        // 折叠栅栏悬停展开/卷回延迟定时器到期
        WM_TIMER if wparam.0 == PEEK_UNFOLD_TIMER => {
            unsafe {
                let _ = KillTimer(Some(hwnd), PEEK_UNFOLD_TIMER);
            }
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::PeekTimer);
            }
            LRESULT(0)
        }
        // 托盘图标回调：右键 → 控制中心菜单；左键单击 → 切换控制中心开合
        WM_TRAY if lparam.0 as u32 == WM_RBUTTONUP => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::TrayMenu);
            }
            LRESULT(0)
        }
        WM_TRAY if lparam.0 as u32 == WM_LBUTTONUP => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::TrayToggle);
            }
            LRESULT(0)
        }
        // 图标拖出延迟定时器：光标离开源栅栏且暂时没有命中其他栅栏时，给用户
        // 穿过空隙进入目标栅栏的时间；超时仍在外侧才真正启动 OLE 拖出。
        WM_TIMER if wparam.0 == DRAG_OUT_TIMER => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let state = unsafe { &mut *ptr };
            state.drag_out_timer = false;
            unsafe {
                let _ = KillTimer(Some(hwnd), DRAG_OUT_TIMER);
            }
            if let Some(drag) = state.drag
                && let Some(icon_idx) = drag.pressed_icon
            {
                let (mx, my) = cursor_client(state);
                if let Some(target) = other_fence_hit(&state.model, drag.fence, mx, my) {
                    state.drag = Some(DragState {
                        kind: DragKind::Classify {
                            target: Some(target.id),
                        },
                        fence: drag.fence,
                        start: drag.start,
                        orig: drag.orig,
                        pressed_icon: Some(icon_idx),
                        ctrl: is_ctrl_down(),
                        moved: true,
                    });
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::IconClassifyDrag {
                            from: drag.fence,
                            icon: icon_idx,
                            to: Some(target.id),
                            ctrl: is_ctrl_down(),
                        },
                    );
                } else if outside_source(&state.model, drag.fence, mx, my) {
                    begin_drag_out(hwnd, state, drag.fence, icon_idx);
                }
            }
            LRESULT(0)
        }
        // 库同步定时器：周期触发，App 同步移除已被删除的库文件对应栅栏项
        WM_TIMER if wparam.0 == SYNC_LIBRARY_TIMER => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::SyncLibrary);
            }
            LRESULT(0)
        }
        // toast 定时器：3s 到点，交给 App 清除并重绘。
        WM_TIMER if wparam.0 == TOAST_TIMER => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::ToastExpired);
            }
            LRESULT(0)
        }
        // 动画定时器：App 推进控制台/待办行动画并重绘（无动画时 App 自行停表）
        WM_TIMER if wparam.0 == ANIM_TIMER => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::AnimTick);
            }
            LRESULT(0)
        }
        // 所在显示器 DPI 变化（Per-Monitor v2）：`wParam` 低位 = 新 x-DPI。
        // App 重算主题缩放 + 重新夹屏 + 重绘，栅栏/文字实时跟随缩放（不再等 DWM 拉伸）。
        WM_DPICHANGED => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::DpiChanged {
                        dpi: (wparam.0 & 0xFFFF) as u32,
                    },
                );
            }
            LRESULT(0)
        }
        // 显示拓扑/分辨率变化：虚拟屏宽高可能已变，App 重算并夹回超屏栅栏。
        WM_DISPLAYCHANGE => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::DisplayChange);
            }
            LRESULT(0)
        }
        // —— 内联文本编辑：键盘与 IME 直达 App（overlay 获得焦点时）——
        WM_KEYDOWN => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::KeyDown {
                        vk: wparam.0 as u32,
                        ctrl: is_ctrl_down(),
                        shift: is_shift_down(),
                        alt: is_alt_down(),
                    },
                );
            }
            LRESULT(0)
        }
        WM_CHAR => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::Char {
                        ch: wparam.0 as u16,
                    },
                );
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::ImeStart);
            }
            LRESULT(0)
        }
        WM_IME_COMPOSITION => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                let flags = lparam.0 as u32;
                // 中文输入法常在同一条消息中同时携带结果串与新组合串，必须分别处理。
                if flags & GCS_RESULTSTR.0 != 0 {
                    let text = ime_string(hwnd, GCS_RESULTSTR);
                    emit_event(hwnd, state, OverlayEvent::ImeEnd);
                    emit_event(hwnd, state, OverlayEvent::ImeResult { text });
                }
                if flags & GCS_COMPSTR.0 != 0 {
                    let text = ime_string(hwnd, GCS_COMPSTR);
                    emit_event(hwnd, state, OverlayEvent::ImeCompose { text, caret: 0 });
                }
            }
            LRESULT(0)
        }
        WM_IME_ENDCOMPOSITION => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::ImeEnd);
            }
            LRESULT(0)
        }
        WM_IME_SETCONTEXT => {
            // 关闭系统默认合成框（文本由 D2D 内联编辑自己绘制），候选窗口仍跟随光标
            let lp = lparam.0 & !(0x8000_0000isize);
            unsafe { DefWindowProcW(hwnd, msg, wparam, LPARAM(lp)) }
        }
        WM_KILLFOCUS => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::OverlayFocusLost);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // 编辑框（重命名/待办输入，owner = 本窗口）绘制背景/文字色。
        // 返回暗色画刷 + 设置文字色，消除默认纯白底；底色与面板填充色一致。
        WM_CTLCOLOREDIT => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if ptr.is_null() {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            let state = unsafe { &mut *ptr };
            let hdc = HDC(lparam.0 as *mut core::ffi::c_void);
            unsafe {
                let _ = SetTextColor(hdc, COLORREF(0x00_FA_F2_EE)); // RGB(238,242,250)
                let _ = SetBkColor(hdc, COLORREF(0x00_22_16_10)); // RGB(16,22,34) 面板底色
            }
            LRESULT(state.edit_brush.0 as isize)
        }
        // 低层鼠标钩子捕获到“桌面空白处右键”：交给 App 弹出新建栅栏菜单。
        WM_SYLVA_DESKTOP_MENU => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::DesktopMenu);
            }
            LRESULT(0)
        }
        WM_SYLVA_DESKTOP_DBLCLICK => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::DesktopDoubleClick);
            }
            LRESULT(0)
        }
        WM_SYLVA_OPEN_CONSOLE => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::OpenConsole);
            }
            LRESULT(0)
        }
        // 系统主题/深浅色切换（ImmersiveColorSet）：通知 App 刷新主题 Token。
        WM_SETTINGCHANGE => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::SystemThemeChanged);
            }
            LRESULT(0)
        }
        // 系统注销/关机：在允许关机前恢复真实桌面图标（恢复守卫进程可能来不及被调度）。
        WM_QUERYENDSESSION => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::SystemShutdown);
            }
            LRESULT(1)
        }
        WM_ENDSESSION if wparam.0 != 0 => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::SystemShutdown);
            }
            LRESULT(0)
        }
        // 外部信号：干净退出消息循环
        WM_APP_QUIT => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // 桌面目录变动：监听线程只投递“有变化”，这里转成 App 事件触发异步镜像同步。
        WM_SYLVA_DESKTOP_CHANGED => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, OverlayEvent::DesktopChanged);
            }
            LRESULT(0)
        }
        // App 注入事件：无论窗口状态是否就绪都先接管 Box 释放所有权，避免内存泄漏。
        WM_SYLVA_INJECT if lparam.0 != 0 => {
            let ev = unsafe { Box::from_raw(lparam.0 as *mut OverlayEvent) };
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                emit_event(hwnd, state, *ev);
            }
            LRESULT(0)
        }
        _ => {
            let tb = taskbar_created_msg();
            if tb != 0 && msg == tb {
                let hinst = unsafe { GetModuleHandleW(None) }
                    .map(|m| HINSTANCE(m.0))
                    .unwrap_or_default();
                register_tray_icon(hwnd, app_icon(hinst));
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// 控制台面板内命中的控件（先匹配的生效；控件矩形已含「仅面板内」的前提）。
fn console_zone_at(c: &ConsoleHit, mx: f32, my: f32) -> Option<ConsoleZone> {
    c.zones
        .iter()
        .find(|(_, r)| r.contains(mx, my))
        .map(|(z, _)| *z)
}

/// 控制台面板右/下边缘与右下角的缩放区（面板锚定左上角，只缩放不位移）。
/// 缩放区判定在标题栏移动之前，保证抓右/下边即缩放（标准窗口行为）。
fn console_resize_zone_at(c: &ConsoleHit, mx: f32, my: f32) -> Option<ResizeZone> {
    let right = c.rect.x + c.rect.w;
    let bottom = c.rect.y + c.rect.h;
    if mx >= right - CORNER_RESIZE && my >= bottom - CORNER_RESIZE {
        return Some(ResizeZone::BottomRight);
    }
    if mx >= right - EDGE_RESIZE {
        return Some(ResizeZone::Right);
    }
    if my >= bottom - EDGE_RESIZE {
        return Some(ResizeZone::Bottom);
    }
    None
}

/// 按下：命中控制台控件/标题栏、边缘/角标开始缩放；命中栅栏标题栏/空白开始移动。
/// 拖拽类动作都捕获鼠标以跟踪拖出窗口的移动。
fn on_button_down(hwnd: HWND, state: &mut WindowState, mx: f32, my: f32) {
    // 内联编辑框优先：点编辑框内部 = 把光标定位到点击处，不落到下面的栅栏/图标
    // （否则会触发「点击别处提交编辑」，用户根本无法点击文本）。
    if let Some(er) = state.model.edit_rect
        && er.contains(mx, my)
    {
        emit_event(hwnd, state, OverlayEvent::EditCaret { x: mx });
        return;
    }
    // 顶部全局搜索面板优先：点中结果行立即启动，点中面板其余区域吞掉点击。
    if let Some(s) = &state.model.search
        && s.panel.contains(mx, my)
    {
        if let Some(&(fence, icon, _)) = s.rows.iter().find(|(_, _, r)| r.contains(mx, my)) {
            emit_event(hwnd, state, OverlayEvent::SearchResultClick { fence, icon });
        }
        return;
    }
    // toast 在最上层：点在动作上触发撤销，点在其它区域吞掉（不穿透到栅栏）。
    if let Some(t) = &state.model.toast {
        if t.action.is_some_and(|a| a.contains(mx, my)) {
            emit_event(hwnd, state, OverlayEvent::ToastAction);
            return;
        }
        if t.rect.contains(mx, my) {
            return;
        }
    }
    // 控制台优先：面板上的点击不落到栅栏/图标。控件（关闭/勾选/删除/添加）优先于
    // 标题栏拖动——关闭按钮就在标题栏内，先判控件才能「点 × 即关」而非开始拖动。
    if let Some(c) = &state.model.console
        && c.rect.contains(mx, my)
    {
        let console_rect = c.rect;
        if let Some(zone) = console_zone_at(c, mx, my) {
            emit_event(hwnd, state, OverlayEvent::ConsoleClick { zone });
            // 透明度滑轨 / 网格选择器：按下后保持捕获，移动时连续更新。
            let kind = match zone {
                ConsoleZone::FenceOpacity(_) => Some(DragKind::ConsoleSlider),
                ConsoleZone::GridPicker(_, _) => Some(DragKind::ConsoleGrid),
                _ => None,
            };
            if let Some(kind) = kind {
                state.drag = Some(DragState {
                    kind,
                    fence: usize::MAX,
                    start: (mx, my),
                    orig: console_rect,
                    pressed_icon: None,
                    ctrl: false,
                    moved: false,
                });
                unsafe { SetCapture(hwnd) };
            }
            return;
        }
        // 右/下边缘与右下角 → 缩放（抓边即缩放，标准窗口行为）
        if let Some(zone) = console_resize_zone_at(c, mx, my) {
            state.drag = Some(DragState {
                kind: DragKind::ConsoleResize(zone),
                fence: usize::MAX,
                start: (mx, my),
                orig: c.rect,
                pressed_icon: None,
                ctrl: false,
                moved: false,
            });
            unsafe {
                let _ = SetCursor(Some(zone_cursor(zone)));
            }
            unsafe { SetCapture(hwnd) };
            return;
        }
        if c.title.contains(mx, my) {
            state.drag = Some(DragState {
                kind: DragKind::ConsoleMove,
                fence: usize::MAX,
                start: (mx, my),
                orig: c.rect,
                pressed_icon: None,
                ctrl: false,
                moved: false,
            });
            unsafe {
                let cur = LoadCursorW(None, IDC_SIZEALL).unwrap_or_default();
                let _ = SetCursor(Some(cur));
            }
            unsafe { SetCapture(hwnd) };
            return;
        }
        return; // 面板空白：吞掉点击
    }
    // 优先级：缩放区域 > 标题栏 > 空白（逆序遍历，确保重叠栅栏时顶层优先）。
    for f in state.model.fences.iter().rev() {
        if f.body.contains(mx, my) {
            if !state.model.lock_fences
                && let Some(zone) = resize_zone_at(f, mx, my)
            {
                state.drag = Some(DragState {
                    kind: DragKind::Resize(zone),
                    fence: f.id,
                    start: (mx, my),
                    orig: f.body,
                    pressed_icon: None,
                    ctrl: false,
                    moved: false,
                });
                unsafe {
                    let _ = SetCursor(Some(zone_cursor(zone)));
                }
                unsafe { SetCapture(hwnd) };
                return;
            }
            // 命中顶层栅栏（非缩放边），不再穿透到底层栅栏。
            let pressed_icon = state
                .model
                .icons
                .iter()
                .find(|i| i.fence == f.id && i.rect.contains(mx, my))
                .map(|i| i.icon);
            if pressed_icon.is_none() && f.title.contains(mx, my) {
                state.drag = Some(DragState {
                    kind: DragKind::Move,
                    fence: f.id,
                    start: (mx, my),
                    orig: f.body,
                    pressed_icon: None,
                    ctrl: false,
                    moved: false,
                });
                if !state.model.lock_fences {
                    unsafe {
                        let cur = LoadCursorW(None, IDC_SIZEALL).unwrap_or_default();
                        let _ = SetCursor(Some(cur));
                    }
                }
                unsafe { SetCapture(hwnd) };
                return;
            }
            if pressed_icon.is_none() {
                if !f.show_title {
                    state.drag = Some(DragState {
                        kind: DragKind::Move,
                        fence: f.id,
                        start: (mx, my),
                        orig: f.body,
                        pressed_icon: None,
                        ctrl: false,
                        moved: false,
                    });
                    unsafe { SetCapture(hwnd) };
                    return;
                }
                let ctrl = is_ctrl_down();
                state.drag = Some(DragState {
                    kind: DragKind::Select,
                    fence: f.id,
                    start: (mx, my),
                    orig: f.body,
                    pressed_icon: None,
                    ctrl,
                    moved: false,
                });
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::SelectDrag {
                        fence: f.id,
                        rect: (mx, my, 0.0, 0.0),
                        selected: Vec::new(),
                    },
                );
                unsafe { SetCapture(hwnd) };
                return;
            }
            // 图标按下：保持箭头光标（不切 IDC_SIZEALL），等待判断单击/重排/分类/拖出。
            state.drag = Some(DragState {
                kind: DragKind::Move,
                fence: f.id,
                start: (mx, my),
                orig: f.body,
                pressed_icon,
                ctrl: is_ctrl_down(),
                moved: false,
            });
            unsafe { SetCapture(hwnd) };
            return;
        }
    }
}

/// Ctrl 是否处于按下状态（框选/多选判定）。
fn is_ctrl_down() -> bool {
    unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 }
}

/// 两个矩形是否相交（含边接触）——框选命中判定。
fn rect_overlap(a: RectF, b: RectF) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// 计算框选矩形命中的图标：只在本栅栏内取与矩形相交的图标（布局下标）。
fn band_selection(model: &HitModel, fence: usize, band: RectF) -> Vec<(usize, usize)> {
    model
        .icons
        .iter()
        .filter(|i| i.fence == fence && rect_overlap(i.rect, band))
        .map(|i| (i.fence, i.icon))
        .collect()
}

/// 点所在栅栏的缩放区域（角优先、边其次）。不在任何缩放区返回 None。
fn resize_zone_at(f: &FenceHit, mx: f32, my: f32) -> Option<ResizeZone> {
    let left = f.body.x;
    let right = f.body.x + f.body.w;
    let bottom = f.body.y + f.body.h;
    // 角（优先级最高）
    if mx >= right - CORNER_RESIZE && my >= bottom - CORNER_RESIZE {
        return Some(ResizeZone::BottomRight);
    }
    if mx <= left + CORNER_RESIZE && my >= bottom - CORNER_RESIZE {
        return Some(ResizeZone::BottomLeft);
    }
    if mx >= right - CORNER_RESIZE && my <= f.body.y + CORNER_RESIZE {
        return Some(ResizeZone::TopRight);
    }
    // 边
    if mx >= right - EDGE_RESIZE {
        return Some(ResizeZone::Right);
    }
    if mx <= left + EDGE_RESIZE {
        return Some(ResizeZone::Left);
    }
    if my >= bottom - EDGE_RESIZE {
        return Some(ResizeZone::Bottom);
    }
    None
}

/// 缩放区域对应的系统光标。
fn zone_cursor(zone: ResizeZone) -> HCURSOR {
    let id = match zone {
        ResizeZone::Left | ResizeZone::Right => IDC_SIZEWE,
        ResizeZone::Bottom => IDC_SIZENS,
        ResizeZone::BottomRight => IDC_SIZENWSE,
        ResizeZone::BottomLeft | ResizeZone::TopRight => IDC_SIZENESW,
    };
    unsafe { LoadCursorW(None, id).unwrap_or_default() }
}

/// 光标处的形状（参考 Windows 资源管理器：只有标题栏/缩放区有特殊光标）：
/// 边缘/角 → 对应 resize 光标；标题栏 → 移动光标；图标/空白一律普通箭头。
/// 侧边栏：图标上保持箭头（点击打开），空白处才显示移动把手。
fn cursor_at(model: &HitModel, mx: f32, my: f32) -> HCURSOR {
    if model
        .toast
        .as_ref()
        .is_some_and(|t| t.rect.contains(mx, my))
    {
        return unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    }
    // 控制台面板：控件优先于边缘缩放（与 on_button_down 保持一致，避免关闭按钮右侧误显缩放光标）
    if let Some(c) = &model.console
        && c.rect.contains(mx, my)
    {
        if console_zone_at(c, mx, my).is_some() {
            return unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
        }
        if let Some(zone) = console_resize_zone_at(c, mx, my) {
            return zone_cursor(zone);
        }
        if c.title.contains(mx, my) {
            return unsafe { LoadCursorW(None, IDC_SIZEALL).unwrap_or_default() };
        }
        return unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    }
    let Some(f) = model
        .fences
        .iter()
        .rev()
        .find(|f| f.body.contains(mx, my) || f.title.contains(mx, my))
    else {
        return unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    };
    if !model.lock_fences
        && let Some(zone) = resize_zone_at(f, mx, my)
    {
        return zone_cursor(zone);
    }
    let on_icon = model
        .icons
        .iter()
        .any(|i| i.fence == f.id && i.rect.contains(mx, my));
    if on_icon {
        return unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    }
    if !model.lock_fences && f.title.contains(mx, my) {
        return unsafe { LoadCursorW(None, IDC_SIZEALL).unwrap_or_default() };
    }
    unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() }
}

/// 悬停目标：先 toast/控制台遮挡，再按顶层优先查找栅栏与图标。
fn hover_key(model: &HitModel, mx: f32, my: f32) -> Option<(usize, Option<usize>)> {
    if model
        .toast
        .as_ref()
        .is_some_and(|t| t.rect.contains(mx, my))
    {
        return None;
    }
    if let Some(c) = &model.console
        && c.rect.contains(mx, my)
    {
        return None;
    }
    for f in model.fences.iter().rev() {
        if f.body.contains(mx, my) {
            if let Some(icon) = model
                .icons
                .iter()
                .find(|i| i.fence == f.id && i.rect.contains(mx, my))
            {
                return Some((icon.fence, Some(icon.icon)));
            }
            return Some((f.id, None));
        }
    }
    None
}

/// Shift 是否按下：按住 Shift 拖图标时立即进入 OLE 拖出（跳过延迟）。
fn is_shift_down() -> bool {
    unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
}

fn is_alt_down() -> bool {
    unsafe { GetKeyState(VK_MENU.0 as i32) < 0 }
}

/// 当前光标位置转 overlay 客户端坐标。
fn cursor_client(state: &WindowState) -> (f32, f32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    screen_to_client(pt, state.origin)
}

fn cancel_drag_out_timer(hwnd: HWND, state: &mut WindowState) {
    state.drag_out_timer = false;
    unsafe {
        let _ = KillTimer(Some(hwnd), DRAG_OUT_TIMER);
    }
}

fn schedule_drag_out_timer(hwnd: HWND, state: &mut WindowState) {
    if state.drag_out_timer {
        return;
    }
    state.drag_out_timer = true;
    unsafe {
        let _ = SetTimer(Some(hwnd), DRAG_OUT_TIMER, DRAG_OUT_DELAY_MS, None);
    }
}

/// 真正开始 OLE 拖出：清掉本地拖拽状态并通知 App。
fn begin_drag_out(hwnd: HWND, state: &mut WindowState, fence: usize, icon: usize) {
    cancel_drag_out_timer(hwnd, state);
    state.drag = None;
    unsafe {
        let _ = ReleaseCapture();
    }
    emit_event(hwnd, state, OverlayEvent::IconDragOut { fence, icon });
}

/// 光标下除源栅栏之外的顶层栅栏（用于分类目标，逆序匹配与点击/悬停一致）。
fn other_fence_hit(model: &HitModel, source: usize, mx: f32, my: f32) -> Option<FenceHit> {
    model
        .fences
        .iter()
        .rev()
        .find(|f| f.id != source && f.body.contains(mx, my))
        .copied()
}

/// 光标是否已离开源栅栏（侧边栏留 24px 活动余量）。
fn outside_source(model: &HitModel, source: usize, mx: f32, my: f32) -> bool {
    model
        .fences
        .iter()
        .find(|f| f.id == source)
        .map(|f| {
            mx < f.body.x - 24.0
                || mx > f.body.x + f.body.w + 24.0
                || my < f.body.y - 24.0
                || my > f.body.y + f.body.h + 24.0
        })
        .unwrap_or(true)
}

/// 移动：拖动中连续上报新位置/新尺寸。目标一律用**原始矩形 + 鼠标总位移**
/// （`drag.orig + (鼠标 - 按下点)`），即「原始目标」——App 层对每个原始目标
/// 独立做碰撞/吸附。若用上一帧已生效矩形做增量，吸附是粘性的：被吸住后
/// 每帧的小增量（几像素 < 吸附阈值）都会再次触发吸附，栅栏永远跳不出去。
/// 原始目标保证：鼠标一旦移出吸附阈值（超过 24px），吸附自然解除。
fn on_mouse_move(hwnd: HWND, state: &mut WindowState, mx: f32, my: f32) {
    let Some(drag) = state.drag else {
        return;
    };
    let orig = drag.orig;
    match drag.kind {
        DragKind::Move => {
            // 按下点在图标上：拖到另一个栅栏 = 分类移动/复制；拖到所有栅栏之外 =
            // OLE 拖出。图标上按下不再移动整个栅栏，避免与两种拖拽语义冲突。
            if let Some(icon_idx) = drag.pressed_icon {
                // 溢出格只响应单击/双击展开，禁止拖出、重排或分类。
                if state
                    .model
                    .icons
                    .iter()
                    .any(|i| i.fence == drag.fence && i.icon == icon_idx && i.overflow)
                {
                    return;
                }
                let source = state
                    .model
                    .fences
                    .iter()
                    .find(|f| f.id == drag.fence)
                    .copied();
                let is_sidebar = source.map(|f| f.is_sidebar).unwrap_or(false);
                let dx = mx - drag.start.0;
                let dy = my - drag.start.1;
                let moved2 = dx * dx + dy * dy;
                if moved2 <= DRAG_OUT_THRESHOLD * DRAG_OUT_THRESHOLD {
                    return;
                }

                // 另一个栅栏命中 → 进入分类拖拽（门户目标也先进入，由 App 拒绝）。
                let target = other_fence_hit(&state.model, drag.fence, mx, my);
                if let Some(target) = target {
                    cancel_drag_out_timer(hwnd, state);
                    state.drag = Some(DragState {
                        kind: DragKind::Classify {
                            target: Some(target.id),
                        },
                        fence: drag.fence,
                        start: drag.start,
                        orig: drag.orig,
                        pressed_icon: Some(icon_idx),
                        ctrl: is_ctrl_down(),
                        moved: true,
                    });
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::IconClassifyDrag {
                            from: drag.fence,
                            icon: icon_idx,
                            to: Some(target.id),
                            ctrl: is_ctrl_down(),
                        },
                    );
                    return;
                }

                // 光标是否已离开源栅栏（侧边栏留 24px 活动余量）。
                let outside = outside_source(&state.model, drag.fence, mx, my);

                if is_sidebar {
                    if outside {
                        // 不要立刻 OLE：先给用户穿过栅栏间空隙、进入目标栅栏的时间。
                        if is_shift_down() || state.model.fences.len() <= 1 {
                            begin_drag_out(hwnd, state, drag.fence, icon_idx);
                        } else {
                            schedule_drag_out_timer(hwnd, state);
                        }
                    } else if moved2 > REORDER_THRESHOLD * REORDER_THRESHOLD {
                        cancel_drag_out_timer(hwnd, state);
                        state.drag = Some(DragState {
                            kind: DragKind::SidebarReorder,
                            fence: drag.fence,
                            start: drag.start,
                            orig: drag.orig,
                            pressed_icon: Some(icon_idx),
                            ctrl: false,
                            moved: true,
                        });
                        emit_event(
                            hwnd,
                            state,
                            OverlayEvent::SidebarReorderDrag {
                                fence: drag.fence,
                                icon: icon_idx,
                                mx,
                                my,
                            },
                        );
                    }
                    return;
                }

                // 网格/列表：仍在源栅栏内等待；离开源栅栏后延迟启动 OLE，
                // 期间若进入另一个栅栏则切换为分类拖拽。
                if outside {
                    if is_shift_down() || state.model.fences.len() <= 1 {
                        begin_drag_out(hwnd, state, drag.fence, icon_idx);
                    } else {
                        schedule_drag_out_timer(hwnd, state);
                    }
                } else if moved2 > REORDER_THRESHOLD * REORDER_THRESHOLD {
                    // 仍在源栅栏内且拖出一定距离：进入「栅栏内排序」，
                    // 不再等待拖出（离开栅栏时下面 GridReorder 分支会切回拖出/分类）。
                    cancel_drag_out_timer(hwnd, state);
                    state.drag = Some(DragState {
                        kind: DragKind::GridReorder,
                        fence: drag.fence,
                        start: drag.start,
                        orig: drag.orig,
                        pressed_icon: Some(icon_idx),
                        ctrl: drag.ctrl,
                        moved: true,
                    });
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::GridReorderDrag {
                            fence: drag.fence,
                            icon: icon_idx,
                            mx,
                            my,
                        },
                    );
                } else {
                    cancel_drag_out_timer(hwnd, state);
                }
                return;
            }
            // 锁定布局时禁止拖动栅栏本体（仍保留单击选中与双击折叠）。
            if state.model.lock_fences {
                return;
            }
            // 标题栏/空白拖动：未越过单击阈值前不触发 FenceMove，避免纯单击手抖弹出辅助线；
            // 一旦越过阈值即置 moved=true，松手时保证发出 FenceDragEnd 彻底清除辅助线。
            let dx = mx - drag.start.0;
            let dy = my - drag.start.1;
            let moved2 = dx * dx + dy * dy;
            if !drag.moved && moved2 < CLICK_DRAG_THRESHOLD * CLICK_DRAG_THRESHOLD {
                return;
            }
            if let Some(d) = state.drag.as_mut() {
                d.moved = true;
            }
            let raw_x = orig.x + dx;
            let raw_y = orig.y + dy;
            let event = OverlayEvent::FenceMove {
                fence: drag.fence,
                pos: (raw_x, raw_y),
            };
            emit_event(hwnd, state, event);
        }
        DragKind::SidebarReorder => {
            if let Some(icon_idx) = drag.pressed_icon {
                // 已经进入排序模式后，光标移到另一个栅栏仍应切换为分类拖拽；
                // 否则从桌面收件箱拖到分类栅栏时会被“排序”状态劫持。
                if let Some(target) = other_fence_hit(&state.model, drag.fence, mx, my) {
                    cancel_drag_out_timer(hwnd, state);
                    state.drag = Some(DragState {
                        kind: DragKind::Classify {
                            target: Some(target.id),
                        },
                        fence: drag.fence,
                        start: drag.start,
                        orig: drag.orig,
                        pressed_icon: Some(icon_idx),
                        ctrl: is_ctrl_down(),
                        moved: true,
                    });
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::IconClassifyDrag {
                            from: drag.fence,
                            icon: icon_idx,
                            to: Some(target.id),
                            ctrl: is_ctrl_down(),
                        },
                    );
                    return;
                }
                // 离开 Dock 后进入“等待拖出”窗口；Shift 立即拖出。
                if outside_source(&state.model, drag.fence, mx, my) {
                    if is_shift_down() || state.model.fences.len() <= 1 {
                        begin_drag_out(hwnd, state, drag.fence, icon_idx);
                    } else {
                        schedule_drag_out_timer(hwnd, state);
                    }
                    return;
                }
                cancel_drag_out_timer(hwnd, state);
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::SidebarReorderDrag {
                        fence: drag.fence,
                        icon: icon_idx,
                        mx,
                        my,
                    },
                );
            }
        }
        DragKind::GridReorder => {
            if let Some(icon_idx) = drag.pressed_icon {
                // 拖到另一个栅栏 → 分类；离开源栅栏 → 拖出。语义与侧边栏排序一致。
                if let Some(target) = other_fence_hit(&state.model, drag.fence, mx, my) {
                    cancel_drag_out_timer(hwnd, state);
                    state.drag = Some(DragState {
                        kind: DragKind::Classify {
                            target: Some(target.id),
                        },
                        fence: drag.fence,
                        start: drag.start,
                        orig: drag.orig,
                        pressed_icon: Some(icon_idx),
                        ctrl: is_ctrl_down(),
                        moved: true,
                    });
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::IconClassifyDrag {
                            from: drag.fence,
                            icon: icon_idx,
                            to: Some(target.id),
                            ctrl: is_ctrl_down(),
                        },
                    );
                    return;
                }
                if outside_source(&state.model, drag.fence, mx, my) {
                    if is_shift_down() || state.model.fences.len() <= 1 {
                        begin_drag_out(hwnd, state, drag.fence, icon_idx);
                    } else {
                        schedule_drag_out_timer(hwnd, state);
                    }
                    return;
                }
                cancel_drag_out_timer(hwnd, state);
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::GridReorderDrag {
                        fence: drag.fence,
                        icon: icon_idx,
                        mx,
                        my,
                    },
                );
            }
        }
        DragKind::Classify { target } => {
            if let Some(icon_idx) = drag.pressed_icon {
                let next = other_fence_hit(&state.model, drag.fence, mx, my).map(|f| f.id);
                if next.is_some() {
                    cancel_drag_out_timer(hwnd, state);
                } else if outside_source(&state.model, drag.fence, mx, my) {
                    if is_shift_down() {
                        begin_drag_out(hwnd, state, drag.fence, icon_idx);
                        return;
                    }
                    schedule_drag_out_timer(hwnd, state);
                }
                if next != target {
                    state.drag = Some(DragState {
                        kind: DragKind::Classify { target: next },
                        fence: drag.fence,
                        start: drag.start,
                        orig: drag.orig,
                        pressed_icon: Some(icon_idx),
                        ctrl: is_ctrl_down(),
                        moved: true,
                    });
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::IconClassifyDrag {
                            from: drag.fence,
                            icon: icon_idx,
                            to: next,
                            ctrl: is_ctrl_down(),
                        },
                    );
                }
            }
        }
        DragKind::Select => {
            // 橡皮筋框选：从按下点到当前点围成矩形，框中的本栅栏图标全部选中
            let (x1, y1) = drag.start;
            let band = RectF {
                x: x1.min(mx),
                y: y1.min(my),
                w: (mx - x1).abs(),
                h: (my - y1).abs(),
            };
            let selected = band_selection(&state.model, drag.fence, band);
            let event = OverlayEvent::SelectDrag {
                fence: drag.fence,
                rect: (band.x, band.y, band.w, band.h),
                selected,
            };
            emit_event(hwnd, state, event);
        }
        DragKind::ConsoleSlider | DragKind::ConsoleGrid => {
            // 滑轨 / 网格拖动期间按最近命中区钳制坐标，防止鼠标纵向偏离 1px 就断触。
            let slider = matches!(drag.kind, DragKind::ConsoleSlider);
            if let Some(c) = &state.model.console {
                let best = if slider {
                    c.zones
                        .iter()
                        .filter(|(z, _)| matches!(z, ConsoleZone::FenceOpacity(_)))
                        .min_by(|(_, a), (_, b)| {
                            let ca = a.x + a.w * 0.5;
                            let cb = b.x + b.w * 0.5;
                            (ca - mx).abs().total_cmp(&(cb - mx).abs())
                        })
                        .map(|(z, _)| *z)
                } else {
                    c.zones
                        .iter()
                        .filter(|(z, _)| matches!(z, ConsoleZone::GridPicker(_, _)))
                        .min_by(|(_, a), (_, b)| {
                            let da =
                                (a.x + a.w * 0.5 - mx).powi(2) + (a.y + a.h * 0.5 - my).powi(2);
                            let db =
                                (b.x + b.w * 0.5 - mx).powi(2) + (b.y + b.h * 0.5 - my).powi(2);
                            da.total_cmp(&db)
                        })
                        .map(|(z, _)| *z)
                };
                if let Some(zone) = best {
                    emit_event(hwnd, state, OverlayEvent::ConsoleControlDrag { zone });
                }
            }
        }
        DragKind::ConsoleMove => {
            // 目标左上角 = 按下时面板左上角 + 鼠标相对按下点的位移
            let raw_x = orig.x + (mx - drag.start.0);
            let raw_y = orig.y + (my - drag.start.1);
            emit_event(
                hwnd,
                state,
                OverlayEvent::ConsoleMove {
                    pos: (raw_x, raw_y),
                },
            );
        }
        DragKind::ConsoleResize(zone) => {
            // 面板锚定左上角：只调宽高（宽/高可随动，左上角不动）
            let (dx, dy) = (mx - drag.start.0, my - drag.start.1);
            let mut r = orig;
            match zone {
                ResizeZone::Right => r.w += dx,
                ResizeZone::Bottom => r.h += dy,
                ResizeZone::BottomRight => {
                    r.w += dx;
                    r.h += dy;
                }
                _ => {}
            }
            emit_event(
                hwnd,
                state,
                OverlayEvent::ConsoleResize {
                    rect: (r.x, r.y, r.w, r.h),
                },
            );
        }
        DragKind::Resize(zone) => {
            let (dx, dy) = (mx - drag.start.0, my - drag.start.1);
            if !drag.moved && dx.abs() < 1.0 && dy.abs() < 1.0 {
                return;
            }
            if let Some(d) = state.drag.as_mut() {
                d.moved = true;
            }
            // 原始目标矩形：被拖的边跟随鼠标，锚定边保持按下时位置
            let mut r = orig;
            match zone {
                ResizeZone::Right => r.w += dx,
                ResizeZone::Bottom => r.h += dy,
                ResizeZone::BottomRight => {
                    r.w += dx;
                    r.h += dy;
                }
                ResizeZone::Left => {
                    r.x += dx;
                    r.w -= dx;
                }
                ResizeZone::BottomLeft => {
                    r.x += dx;
                    r.w -= dx;
                    r.h += dy;
                }
                ResizeZone::TopRight => {
                    r.y += dy;
                    r.h -= dy;
                }
            }
            let event = OverlayEvent::FenceResize {
                fence: drag.fence,
                zone,
                rect: (r.x, r.y, r.w, r.h),
            };
            emit_event(hwnd, state, event);
        }
    }
}

/// 松开：结束拖拽会话。位移小于阈值且按在图标上 → 视为「单击选中」；
/// 否则是拖动（无论是否移动，都通知 App 持久化布局）。
fn on_button_up(hwnd: HWND, state: &mut WindowState, mx: f32, my: f32) {
    cancel_drag_out_timer(hwnd, state);
    if let Some(drag) = state.drag.take() {
        let moved2 = (mx - drag.start.0).powi(2) + (my - drag.start.1).powi(2);
        // 溢出格只响应"点击展开"，不参与拖动/拖出/排序（它不对应真实图标）。
        if let Some(icon) = drag.pressed_icon
            && drag.kind == DragKind::Move
            && state
                .model
                .icons
                .iter()
                .any(|i| i.fence == drag.fence && i.icon == icon && i.overflow)
        {
            if moved2 < CLICK_DRAG_THRESHOLD * CLICK_DRAG_THRESHOLD {
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::OverflowClicked { fence: drag.fence },
                );
            }
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }
        let over_other = drag
            .pressed_icon
            .and_then(|_| other_fence_hit(&state.model, drag.fence, mx, my))
            .map(|f| f.id);
        let outside = outside_source(&state.model, drag.fence, mx, my);

        // 释放前若已跨过空隙、但仍未进入目标栅栏且落在空白处：
        // 直接按「拖到桌面空白移出」处理（此时左键已松开，不再无效启动 OLE 拖放）。
        if drag.pressed_icon.is_some()
            && moved2 > DRAG_OUT_THRESHOLD * DRAG_OUT_THRESHOLD
            && over_other.is_none()
            && outside
            && matches!(
                drag.kind,
                DragKind::Move | DragKind::SidebarReorder | DragKind::GridReorder
            )
        {
            emit_event(
                hwnd,
                state,
                OverlayEvent::IconDropToBlank {
                    fence: drag.fence,
                    icon: drag.pressed_icon.unwrap_or_default(),
                },
            );
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }
        // 尚未进入 Classify 状态但释放时已在目标栅栏上：直接分类释放。
        if let Some(to) = over_other
            && drag.pressed_icon.is_some()
            && moved2 > DRAG_OUT_THRESHOLD * DRAG_OUT_THRESHOLD
            && matches!(
                drag.kind,
                DragKind::Move | DragKind::SidebarReorder | DragKind::GridReorder
            )
        {
            emit_event(
                hwnd,
                state,
                OverlayEvent::IconClassifyDrop {
                    from: drag.fence,
                    icon: drag.pressed_icon.unwrap_or_default(),
                    to,
                    ctrl: is_ctrl_down(),
                },
            );
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }

        if matches!(drag.kind, DragKind::ConsoleSlider | DragKind::ConsoleGrid) {
            emit_event(hwnd, state, OverlayEvent::ConsoleControlDragEnd);
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }

        if drag.kind == DragKind::GridReorder {
            // 栅栏内排序松手：把落点交给 App 计算最终槽位并落库。
            emit_event(
                hwnd,
                state,
                OverlayEvent::GridReorderEnd {
                    fence: drag.fence,
                    icon: drag.pressed_icon.unwrap_or_default(),
                    mx,
                    my,
                },
            );
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }

        if drag.kind == DragKind::Move {
            let dx = mx - drag.start.0;
            let dy = my - drag.start.1;
            let moved = dx * dx + dy * dy;
            let t = CLICK_DRAG_THRESHOLD;
            if !drag.moved && moved < t * t {
                match drag.pressed_icon {
                    Some(icon) => {
                        let overflow = state
                            .model
                            .icons
                            .iter()
                            .any(|i| i.fence == drag.fence && i.icon == icon && i.overflow);
                        if overflow {
                            emit_event(
                                hwnd,
                                state,
                                OverlayEvent::OverflowClicked { fence: drag.fence },
                            );
                        } else {
                            emit_event(
                                hwnd,
                                state,
                                OverlayEvent::IconClicked {
                                    fence: drag.fence,
                                    icon,
                                    ctrl: drag.ctrl,
                                    shift: is_shift_down(),
                                },
                            );
                        }
                    }
                    // 标题/空白拖动但没有位移 = 单击栅栏：选中并联动控制中心。
                    None => emit_event(
                        hwnd,
                        state,
                        OverlayEvent::FenceClicked { fence: drag.fence },
                    ),
                }
            }
        } else if let DragKind::Classify { target } = drag.kind {
            if let Some(icon) = drag.pressed_icon {
                match target {
                    Some(to) => emit_event(
                        hwnd,
                        state,
                        OverlayEvent::IconClassifyDrop {
                            from: drag.fence,
                            icon,
                            to,
                            ctrl: is_ctrl_down(),
                        },
                    ),
                    None => {
                        if outside {
                            emit_event(
                                hwnd,
                                state,
                                OverlayEvent::IconDropToBlank {
                                    fence: drag.fence,
                                    icon,
                                },
                            );
                        } else {
                            emit_event(hwnd, state, OverlayEvent::IconClassifyCancel);
                        }
                    }
                }
            }
        } else if drag.kind == DragKind::Select {
            // 框选结束：清除橡皮筋显示（选择结果已在最后一次 SelectDrag 中生效）
            emit_event(hwnd, state, OverlayEvent::SelectEnd);
        } else if drag.kind == DragKind::ConsoleMove {
            // 控制台拖动结束：App 持久化位置
            emit_event(hwnd, state, OverlayEvent::ConsoleDragEnd);
        } else if let DragKind::ConsoleResize(_) = drag.kind {
            // 控制台缩放结束：App 持久化尺寸
            emit_event(hwnd, state, OverlayEvent::ConsoleResizeEnd);
        } else if drag.kind == DragKind::SidebarReorder {
            // 侧边栏拖动排序结束：通知 App 执行重排
            if let Some(icon_idx) = drag.pressed_icon {
                // 计算目标位置：根据光标位置在侧边栏中的相对偏移推算插入下标
                let to = compute_reorder_target(&state.model, drag.fence, icon_idx, mx, my);
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::SidebarReorderEnd {
                        fence: drag.fence,
                        from: icon_idx,
                        to,
                    },
                );
            }
        }
        // 只要本次拖拽曾经发出过 FenceMove 或 FenceResize（drag.moved == true），
        // 松手必发 FenceDragEnd 彻底清除参考线与尺寸徽标（即使拖出去又拖回原点）。
        if drag.moved
            && (matches!(drag.kind, DragKind::Resize(_))
                || (drag.kind == DragKind::Move && drag.pressed_icon.is_none()))
        {
            emit_event(
                hwnd,
                state,
                OverlayEvent::FenceDragEnd { fence: drag.fence },
            );
        }
        unsafe {
            let _ = ReleaseCapture();
        }
    }
}

/// 根据光标位置计算侧边栏图标重排的目标插入位置。
/// 返回值为插入下标（0..=图标总数）：图标将被插入到该下标之前。
fn compute_reorder_target(
    model: &HitModel,
    fence_id: usize,
    _from: usize,
    mx: f32,
    my: f32,
) -> usize {
    // 收集该栅栏的所有图标，按 x 坐标排序（横向侧边栏）或 y 坐标排序（纵向）
    let mut icons: Vec<_> = model.icons.iter().filter(|i| i.fence == fence_id).collect();
    if icons.is_empty() {
        return 0;
    }
    // 判断侧边栏方向：如果图标 x 变化大于 y 变化，为横向（top），否则纵向（left/right）
    let first = &icons[0];
    let is_horizontal = if icons.len() > 1 {
        let second = &icons[1];
        (second.rect.x - first.rect.x).abs() > (second.rect.y - first.rect.y).abs()
    } else {
        true // 单图标默认横向
    };
    if is_horizontal {
        // 横向：按 x 排序，找光标 x 落在哪两个图标之间
        icons.sort_by(|a, b| a.rect.x.partial_cmp(&b.rect.x).unwrap());
        for (i, icon) in icons.iter().enumerate() {
            let mid = icon.rect.x + icon.rect.w / 2.0;
            if mx < mid {
                return i;
            }
        }
        icons.len()
    } else {
        // 纵向：按 y 排序，找光标 y 落在哪两个图标之间
        icons.sort_by(|a, b| a.rect.y.partial_cmp(&b.rect.y).unwrap());
        for (i, icon) in icons.iter().enumerate() {
            let mid = icon.rect.y + icon.rect.h / 2.0;
            if my < mid {
                return i;
            }
        }
        icons.len()
    }
}

/// 双击：优先拦截编辑框、toast、控制中心，再按顶层优先匹配栅栏/图标。
fn on_double_click(hwnd: HWND, state: &mut WindowState, mx: f32, my: f32) {
    if let Some(er) = state.model.edit_rect
        && er.contains(mx, my)
    {
        return;
    }
    if let Some(t) = &state.model.toast
        && t.rect.contains(mx, my)
    {
        if t.action.is_some_and(|a| a.contains(mx, my)) {
            emit_event(hwnd, state, OverlayEvent::ToastAction);
        }
        return;
    }
    // 控制台面板不穿透到底层桌面/栅栏；快速连点控件（如步进 +/-）按单击继续生效。
    if let Some(c) = &state.model.console
        && c.rect.contains(mx, my)
    {
        if let Some(zone) = console_zone_at(c, mx, my) {
            emit_event(hwnd, state, OverlayEvent::ConsoleClick { zone });
        }
        return;
    }
    for f in state.model.fences.iter().rev() {
        if f.body.contains(mx, my) {
            if let Some(icon) = state
                .model
                .icons
                .iter()
                .find(|i| i.fence == f.id && i.rect.contains(mx, my))
            {
                if icon.overflow {
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::OverflowClicked { fence: icon.fence },
                    );
                } else {
                    emit_event(
                        hwnd,
                        state,
                        OverlayEvent::IconDoubleClicked {
                            fence: icon.fence,
                            icon: icon.icon,
                        },
                    );
                }
                return;
            }
            if f.title.contains(mx, my) {
                emit_event(
                    hwnd,
                    state,
                    OverlayEvent::FenceDoubleClicked { fence: f.id },
                );
            }
            return;
        }
    }
}

/// 把事件交给 App 回调，并用回调返回的新命中模型更新区域与命中数据。
fn emit_event(hwnd: HWND, state: &mut WindowState, event: OverlayEvent) {
    if let Some(handler) = &mut state.handler {
        // None = 模态期间再入被丢弃，保持当前命中模型（见 `set_event_handler` 注释）
        if let Some(model) = handler(event) {
            state.model = model;
            apply_region(hwnd, &state.model, &mut state.last_region_rects);
        }
    }
}

/// 读取 IME 合成/结果字符串（GCS_COMPSTR / GCS_RESULTSTR）。
fn ime_string(hwnd: HWND, index: IME_COMPOSITION_STRING) -> String {
    let ctx = unsafe { ImmGetContext(hwnd) };
    if ctx.0.is_null() {
        return String::new();
    }
    let len = unsafe { ImmGetCompositionStringW(ctx, index, None, 0) };
    let mut out = String::new();
    if len > 0 {
        let mut buf = vec![0u16; (len as usize) / 2];
        unsafe {
            ImmGetCompositionStringW(
                ctx,
                index,
                Some(buf.as_mut_ptr() as *mut _ as *mut core::ffi::c_void),
                len as u32,
            );
        }
        out = String::from_utf16_lossy(&buf);
    }
    unsafe {
        let _ = ImmReleaseContext(hwnd, ctx);
    }
    out
}

/// 屏幕坐标 → overlay 客户端坐标（客户端 (0,0) = 虚拟屏原点）。
///
/// `WM_MOUSEWHEEL` 携带屏幕坐标；overlay 覆盖虚拟屏时客户端原点 = 虚拟屏原点，
/// 多屏下该原点可能为负（副屏在主屏左/上），必须减去 origin 再命中栅栏。
fn screen_to_client(pt: POINT, origin: (i32, i32)) -> (f32, f32) {
    (pt.x as f32 - origin.0 as f32, pt.y as f32 - origin.1 as f32)
}

/// 鼠标消息 lParam → 客户端坐标（低/高 16 位有符号）。
fn client_point(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 as u16) as i16 as i32;
    let y = ((lparam.0 >> 16) as u16) as i16 as i32;
    (x as f32, y as f32)
}

/// 处理消息直到收到 `WM_QUIT`（`PostQuitMessage`）。返回后线程退出。
pub fn run_message_loop() {
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 != 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectf_contains_checks_rectangle() {
        let r = RectF {
            x: 100.0,
            y: 200.0,
            w: 300.0,
            h: 400.0,
        };
        assert!(r.contains(100.0, 200.0));
        assert!(r.contains(400.0, 600.0));
        assert!(!r.contains(99.0, 200.0));
        assert!(!r.contains(100.0, 601.0));
    }

    fn hit(id: usize, x: f32, y: f32, w: f32, h: f32) -> FenceHit {
        FenceHit {
            body: RectF { x, y, w, h },
            title: RectF { x, y, w, h: 20.0 },
            grip: RectF::default(),
            id,
            tooltip: None,
            is_sidebar: false,
            show_title: true,
            accepts_drop: true,
        }
    }

    #[test]
    fn classify_drag_helpers_hit_other_fence() {
        let model = HitModel {
            fences: vec![
                hit(0, 0.0, 0.0, 100.0, 100.0),
                hit(1, 200.0, 0.0, 100.0, 100.0),
            ],
            ..HitModel::default()
        };
        assert_eq!(
            other_fence_hit(&model, 0, 250.0, 50.0).map(|f| f.id),
            Some(1)
        );
        assert!(other_fence_hit(&model, 0, 50.0, 50.0).is_none());
        assert!(!outside_source(&model, 0, 50.0, 50.0));
        assert!(outside_source(&model, 0, 250.0, 50.0));
    }

    #[test]
    fn wheel_screen_point_subtracts_virtual_origin() {
        let pt = POINT { x: -1800, y: 100 };
        assert_eq!(screen_to_client(pt, (-1920, 0)), (120.0, 100.0));
        assert_eq!(screen_to_client(pt, (0, 0)), (-1800.0, 100.0));
    }

    #[test]
    fn client_point_sign_extension() {
        // 负坐标（主屏左侧的副屏）：低/高 16 位带符号
        let lp = LPARAM(0xFF0C_FE0Cu32 as i32 as isize); // 低 16 位 x=-500，高 16 位 y=-244
        let (x, y) = client_point(lp);
        assert_eq!(x, -500.0);
        assert_eq!(y, -244.0);
    }

    #[test]
    fn drag_resolve_delta_from_orig() {
        // 模拟移动拖拽的坐标运算：始终相对按下时的原始矩形，避免累计漂移。
        let orig = RectF {
            x: 120.0,
            y: 90.0,
            w: 400.0,
            h: 240.0,
        };
        let start = (300.0, 150.0);
        let now = (360.0, 220.0);
        let pos = (orig.x + (now.0 - start.0), orig.y + (now.1 - start.1));
        assert_eq!(pos, (180.0, 160.0));

        let size = (orig.w + (now.0 - start.0), orig.h + (now.1 - start.1));
        assert_eq!(size, (460.0, 310.0));
    }

    #[test]
    fn empty_hit_model_has_no_region() {
        let model = HitModel::default();
        assert!(model.is_empty());
        assert!(build_region(&model).is_none());
    }

    #[test]
    fn hit_model_with_console_is_not_empty() {
        let model = HitModel {
            console: Some(ConsoleHit {
                rect: RectF {
                    x: 0.0,
                    y: 0.0,
                    w: 10.0,
                    h: 10.0,
                },
                title: RectF::default(),
                zones: Vec::new(),
            }),
            ..HitModel::default()
        };
        assert!(!model.is_empty());
    }

    #[test]
    fn toast_makes_hit_model_non_empty() {
        let model = HitModel {
            toast: Some(ToastHit {
                rect: RectF {
                    x: 10.0,
                    y: 10.0,
                    w: 200.0,
                    h: 36.0,
                },
                action: Some(RectF {
                    x: 180.0,
                    y: 10.0,
                    w: 24.0,
                    h: 36.0,
                }),
            }),
            ..HitModel::default()
        };
        assert!(!model.is_empty());
    }

    #[test]
    fn build_region_unions_without_panic() {
        // 纯 GDI 区域运算（无需 GPU/窗口）：验证合并逻辑可跑且能正确释放中间资源。
        let model = HitModel {
            fences: vec![
                FenceHit {
                    body: RectF {
                        x: 10.0,
                        y: 10.0,
                        w: 100.0,
                        h: 80.0,
                    },
                    title: RectF {
                        x: 10.0,
                        y: 10.0,
                        w: 100.0,
                        h: 40.0,
                    },
                    grip: RectF {
                        x: 84.0,
                        y: 64.0,
                        w: 26.0,
                        h: 26.0,
                    },
                    id: 0,
                    tooltip: None,
                    is_sidebar: false,
                    show_title: true,
                    accepts_drop: true,
                },
                FenceHit {
                    body: RectF {
                        x: 60.0,
                        y: 50.0,
                        w: 120.0,
                        h: 90.0,
                    },
                    title: RectF {
                        x: 60.0,
                        y: 50.0,
                        w: 120.0,
                        h: 40.0,
                    },
                    grip: RectF {
                        x: 154.0,
                        y: 114.0,
                        w: 26.0,
                        h: 26.0,
                    },
                    id: 1,
                    tooltip: None,
                    is_sidebar: false,
                    show_title: true,
                    accepts_drop: true,
                },
            ],
            icons: vec![],
            console: None,
            edit_rect: None,
            guides: vec![],
            toast: None,
            search: None,
            lock_fences: false,
        };
        let rgn = build_region(&model).expect("有栅栏就应有区域");
        unsafe {
            let _ = DeleteObject(rgn.into());
        }
    }

    #[test]
    fn custom_messages_and_timers_are_unique() {
        let msgs = [
            WM_APP_QUIT,
            WM_SYLVA_INJECT,
            WM_TRAY,
            WM_SYLVA_DESKTOP_MENU,
            WM_SYLVA_DESKTOP_CHANGED,
            WM_SYLVA_DESKTOP_DBLCLICK,
        ];
        for i in 0..msgs.len() {
            for j in (i + 1)..msgs.len() {
                assert_ne!(
                    msgs[i], msgs[j],
                    "custom message ID collision at {i} and {j}"
                );
            }
        }
        let timers = [SYNC_LIBRARY_TIMER, ANIM_TIMER, DRAG_OUT_TIMER, TOAST_TIMER];
        for i in 0..timers.len() {
            for j in (i + 1)..timers.len() {
                assert_ne!(timers[i], timers[j], "timer ID collision at {i} and {j}");
            }
        }
    }
}
