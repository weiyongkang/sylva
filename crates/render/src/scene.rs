//! 场景模型：一次绘制所需的全部数据（应用无关）。
//!
//! 坐标全部为**物理像素**（虚拟屏幕坐标），与 overlay 窗口客户端坐标一致。

use sylva_core::config::ThemeMode;
use sylva_core::model::{
    CellSize, FenceKind, FenceLayout, FenceStyle, HoverEffect, IconShape, SidebarPosition,
};

use crate::overlay::{ConsoleZone, RectF};

/// 溢出格：可视容量放不下的图标折叠成一格九宫格缩略图。
#[derive(Debug, Clone, Default)]
pub struct OverflowCell {
    /// 被折叠的图标数量。
    pub count: usize,
    /// 缩略图位图 ID（最多 9 个，按 3×3 平铺）。
    pub thumbs: Vec<u64>,
}

/// 栅栏内的一个图标（位置由 App 层按主题网格/列表排布后填入）。
#[derive(Debug, Clone)]
pub struct SceneIcon {
    /// 图标文字（网格=下方，列表=名称列）。
    pub label: String,
    /// 对应 `IconStore` 中的位图 ID（`IconStore::insert` 返回）。
    pub bitmap_id: u64,
    /// 图标左上角（物理像素，虚拟屏幕坐标）。
    pub x: f32,
    pub y: f32,
    pub size: f32,
    /// 列表详情列文本：类型 / 修改日期 / 大小（网格模式下为空串）。
    pub col_type: String,
    pub col_modified: String,
    pub col_size: String,
    /// 悬停缩放 1.0=常态，>1 = 放大中（App 层按 hover 补间填值，绘制时以中心放大）。
    pub scale: f32,
    /// 路径失效（文件被外部删除/移动）：降透明度显示，双击不打开。
    pub invalid: bool,
    /// OLE 拖出进行中：原位降透明度显示（拖放源视觉反馈）。
    pub dragging: bool,
    /// 溢出格（Some = 该格画九宫格缩略图 + 计数，点击展开）。
    pub overflow: Option<OverflowCell>,
    /// 该图标在 `Fence.icon_ids` 中的真实下标（桌面收件箱开启过滤时与视觉位置解耦，防止点击/拖拽错位）。
    pub source_idx: usize,
}

/// 列表布局的详情列位置（绝对虚拟屏幕 x；名称列紧贴图标右侧，不入列）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ListColumns {
    pub type_x: f32,
    pub modified_x: f32,
    pub size_x: f32,
    /// 列表列头高度（绘制列头与滚动裁剪共用）。
    pub header_h: f32,
}

/// 一个栅栏。
#[derive(Debug, Clone)]
pub struct SceneFence {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub title: String,
    /// 是否显示标题文字（false 时标题栏仍是拖动把手）。
    pub show_title: bool,
    /// 栅栏四边内边距（物理像素，唯一来源：标题、内容区、滚动条、裁剪共用）。
    pub padding: f32,
    /// 标题带高度（物理像素）= 一个网格单元格高；无标题时为 0。
    pub header_h: f32,
    /// 网格名称行高（物理像素；不显示名称时为 0）。
    pub caption_h: f32,
    /// 图标与名称之间的间距（物理像素；不显示名称时为 0）。
    pub caption_gap: f32,
    /// 是否显示图标名称标签。
    pub show_labels: bool,
    /// 图标形状：方角 / 圆角 / 圆形。
    pub icon_shape: IconShape,
    /// 图标悬停效果。
    pub hover_effect: HoverEffect,
    /// 用户是否隐藏该栅栏。
    pub hidden: bool,
    /// 是否只读镜像（收件箱 / 文件夹门户）：绘制「只读」锁标，弱化写操作。
    pub read_only: bool,
    /// 桌面收件箱因开启「隐藏其他栅栏已有项」而被过滤掉的项数（用于空状态友好文案）。
    pub hidden_classified_count: usize,
    /// 当前是否处于全局搜索过滤状态（用于空状态文案切换为「无匹配项」）。
    pub search_active: bool,
    /// 是否处于折叠态（Roll-up）：折叠时只画标题带，不画空状态提示。
    pub folded: bool,
    /// 当前是否是文件拖入的悬停目标：空状态提示改为「松开以收纳」。
    pub drop_hover: bool,
    /// 是否正在拖动/缩放（绘制抬升：更强内阴影 + 略降不透明度）。
    pub elevated: bool,
    /// 是否显示滚动条（悬停栅栏时才显形，避免常驻细条）。
    pub show_scrollbar: bool,
    /// 控制中心当前选中的栅栏：绘制高对比边框。
    pub console_selected: bool,
    pub icons: Vec<SceneIcon>,
    /// 布局格式：网格 / 列表。
    pub layout: FenceLayout,
    /// 列表布局的详情列位置；网格布局为 None。
    pub list_cols: Option<ListColumns>,
    /// 网格布局的格宽（物理像素）；列表/侧边栏为 0。网格标签两行排布与
    /// 悬停工具提示是否截断的判断共用（标签横跨整格绘制）。
    pub grid_cell_w: f32,
    /// 当前内容滚动偏移（物理像素）。
    pub scroll: f32,
    /// 可滚动范围（0 = 内容不超出可视区，无滚动条）。
    pub scroll_max: f32,
    /// 内容可视区高度（滚动条比例用）。
    pub scroll_view: f32,
    /// 内容区顶边（绝对 y）：列表列头与网格第一行从这里开始，绘制裁剪用。
    pub content_top: f32,
    /// 内容区左边（绝对 x）：行/列头/滚动条以此为左基准（与栅栏内边距一致）。
    pub content_left: f32,
    /// 当前鼠标悬停的图标下标（布局中的顺序，与 `icons` 一致）；None = 无悬停。
    pub hover_icon: Option<usize>,
    /// 当前选中的图标下标（多选：框选 / Ctrl 单击，与资源管理器一致；顺序与 `icons` 一致）。
    pub selected: Vec<usize>,
    /// 框选橡皮筋矩形（物理像素）；None = 未在框选。绘制时裁剪在本栅栏内容区内。
    pub select_band: Option<RectF>,
    /// 边框描边宽度（物理像素）；0 = 不描边。
    pub border_width: f32,
    /// 边框颜色（直通 alpha）。
    pub border_color: [f32; 4],
    /// 背景填充颜色（直通 alpha）；None = 内部完全透明（仅描边 / 模糊）。
    pub fill_color: Option<[f32; 4]>,
    /// 模糊背景（FenceStyle::Blur）：背景由合成器里独立的 GaussianBlurEffect 视觉
    /// 绘制（GPU，实时），本栅栏内容区保持透明以透出；合成器据此建/删模糊视觉。
    pub blur: bool,
    /// 整体透明度 0..1（桌面切换淡出/淡入用；绘制时乘到所有颜色上）。
    pub alpha: f32,
    /// 侧边栏悬停工具提示矩形（物理像素，由 App 层按屏幕边界计算好，
    /// 可延伸到栅栏之外）；None = 不显示。非侧边栏布局恒为 None。
    pub tooltip_rect: Option<RectF>,
    /// 侧边栏图标拖动排序状态：Some 时绘制拖动中的图标位置。
    pub reorder_drag: Option<ReorderDrag>,
}

/// 侧边栏图标拖动排序的渲染状态。
#[derive(Debug, Clone, Copy)]
pub struct ReorderDrag {
    /// 被拖动的图标在 `icon_ids` 中的下标。
    pub icon_idx: usize,
    /// 当前光标位置（虚拟屏幕物理像素，图标中心跟随此位置）。
    pub cursor_x: f32,
    pub cursor_y: f32,
}

/// 控制中心右侧内容页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConsolePage {
    /// 系统与桌面：模式切换、主题、排布参数、一键整理。
    #[default]
    System,
    /// 恢复与快捷键：撤销、历史快照列表、快捷键一览与诊断。
    Recovery,
    /// 当前选中栅栏的布局/外观/维护设置。
    Fence,
}

impl SceneFence {
    /// 点是否落在栅栏矩形内（命中测试用）。
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.width && py >= self.y && py <= self.y + self.height
    }
}

/// 待办插件的一条（渲染用）。二级结构：名称 + 详细信息。
#[derive(Debug, Clone)]
pub struct SceneTodoRow {
    /// 事项名称（一级）。
    pub name: String,
    /// 详细信息（二级）；空串 = 无副标题。
    pub detail: String,
    pub done: bool,
    /// 行不透明度 0..1（入场淡入 / 删除幽灵淡出）。
    pub alpha: f32,
    /// 完成状态交叉淡化 0..1（0=旧状态，1=新状态）。
    pub done_progress: f32,
}

/// 待办插件渲染数据：条目 + 滚动状态 + 内容区几何。
#[derive(Debug, Clone, Default)]
pub struct SceneTodo {
    pub rows: Vec<SceneTodoRow>,
    /// 列表滚动偏移（物理像素，向上卷出顶部）。
    pub scroll: f32,
    /// 可滚动范围（0 = 不超出可视区）。
    pub scroll_max: f32,
    /// 首行内容的绝对 y（输入行之下）。
    pub rows_top: f32,
    /// 单行高（物理像素）。
    pub row_h: f32,
}

/// 栅栏管理页左侧导航行：包含类型微标、项目计数、隐藏/折叠态与快速显隐按钮。
#[derive(Debug, Clone)]
pub struct SceneFenceRow {
    pub rect: RectF,
    pub title: String,
    pub selected: bool,
    pub kind: FenceKind,
    pub item_count: usize,
    pub hidden: bool,
    pub folded: bool,
    pub eye_btn: RectF,
}

/// 系统与桌面页（右侧卡片流布局）。
#[derive(Debug, Clone, Default)]
pub struct SceneSystemView {
    pub card_quick: RectF,
    pub card_theme: RectF,
    pub card_layout: RectF,
    pub desktop_btn: RectF,
    pub quick_hide_btn: RectF,
    pub fold_all_btn: RectF,
    pub expand_all_btn: RectF,
    pub tidy_fences_btn: RectF,
    pub theme_mode: ThemeMode,
    pub theme_system: RectF,
    pub theme_dark: RectF,
    pub theme_light: RectF,
    pub autostart_row: RectF,
    pub autostart_toggle: RectF,
    pub overlap_row: RectF,
    pub overlap_toggle: RectF,
    pub lock_fences_row: RectF,
    pub lock_fences_toggle: RectF,
    pub dblclick_hide_row: RectF,
    pub dblclick_hide_toggle: RectF,
    pub sys_icons_row: RectF,
    pub sys_icons_toggle: RectF,
    pub gap_row: RectF,
    pub gap_minus: RectF,
    pub gap_plus: RectF,
    pub inset_row: RectF,
    pub inset_minus: RectF,
    pub inset_plus: RectF,
    pub reset_size_btn: RectF,
}

/// 快照列表行（恢复与快捷键页）。
#[derive(Debug, Clone)]
pub struct SceneSnapshotRow {
    pub id: u64,
    pub reason: String,
    pub time_text: String,
    pub rect: RectF,
    pub restore_btn: RectF,
}

/// 可自定义全局热键行（恢复与快捷键页）。
#[derive(Debug, Clone)]
pub struct SceneHotkeyRow {
    pub action_idx: u8,
    pub label: String,
    pub keys: String,
    pub conflict: bool,
    pub recording: bool,
    pub row_rect: RectF,
    pub btn_rect: RectF,
}

/// 恢复与快捷键页（右侧卡片流布局）。
#[derive(Debug, Clone, Default)]
pub struct SceneRecoveryView {
    pub card_undo: RectF,
    pub card_snapshots: RectF,
    pub card_hotkeys: RectF,
    pub card_diag: RectF,
    pub undo_count: usize,
    pub undo_label: Option<String>,
    pub undo_btn: RectF,
    pub create_snapshot_btn: RectF,
    pub snapshots: Vec<SceneSnapshotRow>,
    pub hotkey_bindings: Vec<SceneHotkeyRow>,
    pub reset_hotkeys_btn: RectF,
    pub hotkeys: Vec<(String, String, RectF)>,
    pub store_label: String,
    pub takeover_label: String,
    pub open_data_dir_btn: RectF,
    pub export_config_btn: RectF,
    pub import_config_btn: RectF,
}

/// 栅栏管理页：选中栅栏的分组流式详情区（头卡 + 门户卡 + 布局卡 + 外观卡 + 维护/危险区）。
#[derive(Debug, Clone)]
pub struct SceneFenceDetail {
    pub rect: RectF,
    pub title: String,
    pub kind: FenceKind,
    pub item_count: usize,
    pub invalid_count: usize,
    pub storage_path: Option<String>,
    pub portal_unavailable: bool,
    /// 卡片几何（全部动态流式计算，无硬编码高度与 270px 黑洞）。
    pub header_card: RectF,
    pub title_rect: RectF,
    pub inbox_card: Option<RectF>,
    pub hide_classified: bool,
    pub hidden_classified_count: usize,
    pub hide_classified_toggle: RectF,
    pub portal_card: Option<RectF>,
    pub layout_card: RectF,
    pub appearance_card: RectF,
    pub danger_card: RectF,
    /// 头卡快捷按钮。
    pub rename_btn: RectF,
    pub fold_btn: RectF,
    pub visibility_toggle: RectF,
    pub folded: bool,
    pub hidden: bool,
    /// 门户卡按钮（仅 FolderPortal 显示）。
    pub open_portal_btn: RectF,
    pub storage_btn: RectF,
    pub detach_portal_btn: RectF,
    /// 当前值。
    pub layout: FenceLayout,
    pub cell: CellSize,
    pub style: FenceStyle,
    pub tint: Option<[f32; 3]>,
    pub sidebar_pos: SidebarPosition,
    pub show_title: bool,
    pub show_labels: bool,
    pub overflow: sylva_core::model::OverflowMode,
    pub grid_cols: u32,
    pub grid_rows: u32,
    pub fill_opacity: f32,
    pub icon_shape: IconShape,
    pub hover_effect: HoverEffect,
    pub auto_unfold: bool,
    /// 布局卡控件。
    pub layout_grid: RectF,
    pub layout_list: RectF,
    pub layout_sidebar: RectF,
    pub size_s: RectF,
    pub size_m: RectF,
    pub size_l: RectF,
    pub sidebar_left: RectF,
    pub sidebar_top: RectF,
    pub sidebar_right: RectF,
    pub overflow_fold: RectF,
    pub overflow_wrap: RectF,
    pub grid_picker: RectF,
    pub grid_picker_cell: f32,
    pub grid_reset_auto: RectF,
    pub grid_hint: Option<String>,
    pub sort_name: RectF,
    pub sort_kind: RectF,
    pub sort_time: RectF,
    pub auto_unfold_toggle: RectF,
    /// 外观卡控件。
    pub style_glass: RectF,
    pub style_outline: RectF,
    pub style_filled: RectF,
    pub style_blur: RectF,
    pub tint_default: RectF,
    pub tints: Vec<RectF>,
    pub custom_color: RectF,
    pub opacity_track: RectF,
    pub opacity_steps: Vec<RectF>,
    pub title_toggle: RectF,
    pub labels_toggle: RectF,
    pub shape_square: RectF,
    pub shape_rounded: RectF,
    pub shape_circle: RectF,
    pub hover_none: RectF,
    pub hover_highlight: RectF,
    pub hover_scale: RectF,
    pub apply_all_style_btn: RectF,
    /// 维护与危险区控件。
    pub clean_invalid_btn: RectF,
    pub confirm_delete: bool,
    pub delete_btn: RectF,
    pub delete_confirm_btn: RectF,
    pub delete_cancel_btn: RectF,
}

/// 控制中心面板：左侧导航 + 右侧统一可滚动卡片内容区。
#[derive(Debug, Clone)]
pub struct SceneConsole {
    /// 左侧导航：系统与桌面 / 恢复与快捷键。
    pub system_nav: RectF,
    pub recovery_nav: RectF,
    /// 当前右侧内容页。
    pub page: ConsolePage,
    /// 当前选中的栅栏下标（导航高亮/详情）。
    pub selected_fence: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// 标题栏高（拖动把手 + 状态摘要 + 关闭按钮）。
    pub title_h: f32,
    pub nav_w: f32,
    pub status_summary: String,
    /// 关闭按钮矩形（标题栏右上）。
    pub close: RectF,
    /// 通用常量当前值。
    pub fence_gap: f32,
    pub desktop_inset: f32,
    /// 左侧栅栏列表行与可视区。
    pub fence_rows: Vec<SceneFenceRow>,
    pub fence_list_view: RectF,
    pub fence_scroll: f32,
    pub fence_scroll_max: f32,
    /// 左侧底部「＋ 新建栅栏」按钮。
    pub add_fence: RectF,
    /// 右侧统一裁剪滚动视口（System / Recovery / Fence 三页共用）。
    pub detail_view: RectF,
    pub detail_scroll: f32,
    pub detail_scroll_max: f32,
    /// 三类右侧页面内容快照。
    pub system_view: Option<SceneSystemView>,
    pub recovery_view: Option<SceneRecoveryView>,
    pub fence_detail: Option<SceneFenceDetail>,
    pub fill_color: [f32; 4],
    pub border_color: [f32; 4],
    /// 面板展开进度 0..1（0=关闭，1=完整面板）。
    pub panel: f32,
    /// 当前悬停的控制台控件（绘制高亮反馈用）。
    pub hover_zone: Option<ConsoleZone>,
    pub desktop_mode: bool,
    pub autostart: bool,
    pub fence_overlap: bool,
    pub lock_fences: bool,
    pub double_click_hide: bool,
    pub show_system_icons: bool,
}

/// 内联文本编辑的渲染数据（App 层 InlineEdit 的只读快照，绘制用）。
#[derive(Debug, Clone)]
pub struct SceneEdit {
    pub rect: RectF,
    pub lines: Vec<String>,
    pub line: usize,
    pub col: usize,
    pub placeholder: String,
    pub single_line: bool,
    pub focused: bool,
    pub composing: bool,
    pub comp: String,
}

/// 对齐参考线（虚拟屏幕坐标）：拖动/缩放栅栏时与邻居或屏幕对齐的位置。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuideLine {
    /// true = 竖线（对齐 x），false = 横线（对齐 y）。
    pub vertical: bool,
    /// 线的位置（x 或 y，物理像素）。
    pub pos: f32,
    /// 线的起止（另一轴的区间）。
    pub from: f32,
    pub to: f32,
}

/// 拖拽/缩放时的尺寸徽标（如 `320 × 240`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SceneHud {
    pub text: String,
    /// 徽标左上角（物理像素）。
    pub x: f32,
    pub y: f32,
    /// 徽标尺寸（物理像素；由 App 按文本估算，绘制与合成表面共用）。
    pub w: f32,
    pub h: f32,
}

/// 撤销 toast：底部居中的轻量反馈，可带一个「撤销」动作。
#[derive(Debug, Clone)]
pub struct SceneToast {
    pub text: String,
    pub action_label: String,
    /// 整个 toast 矩形（命中区域）。
    pub rect: RectF,
    /// 动作按钮矩形（None = 纯信息 toast，无按钮）。
    pub action: Option<RectF>,
}

/// 全局搜索下拉列表单行结果。
#[derive(Debug, Clone)]
pub struct SceneSearchResult {
    pub fence: usize,
    pub icon: usize,
    pub label: String,
    pub fence_title: String,
    pub bitmap_id: u64,
    pub rect: RectF,
    pub selected: bool,
    pub hovered: bool,
}

/// 顶部居中浮层搜索面板（`Ctrl+F` / 全局搜索热键唤起，下方展示下拉匹配结果列表，不修改栅栏内容）。
#[derive(Debug, Clone)]
pub struct SceneSearchBar {
    /// 整个浮层面板矩形（顶部输入框 + 下方结果列表）。
    pub panel_rect: RectF,
    /// 顶部输入框矩形。
    pub rect: RectF,
    pub query: String,
    pub comp: String,
    pub match_count: usize,
    pub results: Vec<SceneSearchResult>,
}

/// 整屏场景（虚拟屏幕）。
#[derive(Debug, Default)]
pub struct Scene {
    /// 虚拟屏幕尺寸（物理像素）。
    pub width: f32,
    pub height: f32,
    pub fences: Vec<SceneFence>,
    /// 当前激活的内联文本编辑（None = 无）。
    pub edit: Option<SceneEdit>,
    /// 控制台面板（插件宿主）；None = 本帧不画。
    pub console: Option<SceneConsole>,
    /// 对齐参考线（拖动/缩放中；空闲时为空）。
    pub guides: Vec<GuideLine>,
    /// 尺寸徽标（拖动/缩放中；空闲时 None）。
    pub hud: Option<SceneHud>,
    /// 撤销 toast（3s 自动消失；空闲时 None）。
    pub toast: Option<SceneToast>,
    /// 顶部浮层搜索条（`Ctrl+F` 激活；空闲时 None）。
    pub search_bar: Option<SceneSearchBar>,
}

impl Scene {
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            fences: Vec::new(),
            edit: None,
            console: None,
            guides: Vec::new(),
            hud: None,
            toast: None,
            search_bar: None,
        }
    }

    /// 全部内容的包围盒（虚拟屏幕坐标：全部栅栏 ∪ 控制台）。
    ///
    /// 合成器据此把合成表面缩到内容大小而非整屏（省内存）。没有内容时返回 None。
    pub fn content_rect(&self) -> Option<RectF> {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut any = false;
        for g in &self.guides {
            if g.vertical {
                min_x = min_x.min(g.pos);
                max_x = max_x.max(g.pos);
                min_y = min_y.min(g.from);
                max_y = max_y.max(g.to);
            } else {
                min_y = min_y.min(g.pos);
                max_y = max_y.max(g.pos);
                min_x = min_x.min(g.from);
                max_x = max_x.max(g.to);
            }
            any = true;
        }
        if let Some(h) = &self.hud {
            min_x = min_x.min(h.x);
            min_y = min_y.min(h.y);
            max_x = max_x.max(h.x + h.w);
            max_y = max_y.max(h.y + h.h);
            any = true;
        }
        for f in &self.fences {
            // 隐藏的栅栏不占合成表面：否则一个远处被隐藏的栅栏会把整块表面撑大。
            if f.hidden {
                continue;
            }
            min_x = min_x.min(f.x);
            min_y = min_y.min(f.y);
            max_x = max_x.max(f.x + f.width);
            max_y = max_y.max(f.y + f.height);
            any = true;
            // 侧边栏工具提示可延伸到栅栏之外，必须并入表面，否则区域外绘制不可见。
            if let Some(tt) = f.tooltip_rect {
                min_x = min_x.min(tt.x);
                min_y = min_y.min(tt.y);
                max_x = max_x.max(tt.x + tt.w);
                max_y = max_y.max(tt.y + tt.h);
            }
        }
        if let Some(c) = &self.console {
            min_x = min_x.min(c.x);
            min_y = min_y.min(c.y);
            max_x = max_x.max(c.x + c.width);
            max_y = max_y.max(c.y + c.height);
            any = true;
        }
        if let Some(t) = &self.toast {
            min_x = min_x.min(t.rect.x);
            min_y = min_y.min(t.rect.y);
            max_x = max_x.max(t.rect.x + t.rect.w);
            max_y = max_y.max(t.rect.y + t.rect.h);
            any = true;
        }
        if let Some(sb) = &self.search_bar {
            min_x = min_x.min(sb.panel_rect.x);
            min_y = min_y.min(sb.panel_rect.y);
            max_x = max_x.max(sb.panel_rect.x + sb.panel_rect.w);
            max_y = max_y.max(sb.panel_rect.y + sb.panel_rect.h);
            any = true;
        }
        if let Some(e) = &self.edit {
            min_x = min_x.min(e.rect.x);
            min_y = min_y.min(e.rect.y);
            max_x = max_x.max(e.rect.x + e.rect.w);
            max_y = max_y.max(e.rect.y + e.rect.h);
            any = true;
        }
        if !any {
            return None;
        }
        Some(RectF {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_fence() -> SceneFence {
        SceneFence {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 80.0,
            title: "测试".into(),
            show_title: true,
            padding: 12.0,
            header_h: 40.0,
            caption_h: 16.0,
            caption_gap: 4.0,
            show_labels: true,
            icon_shape: IconShape::Square,
            hover_effect: HoverEffect::Scale,
            hidden: false,
            read_only: false,
            search_active: false,
            folded: false,
            drop_hover: false,
            elevated: false,
            show_scrollbar: false,
            console_selected: false,
            icons: vec![],
            layout: FenceLayout::Grid,
            list_cols: None,
            grid_cell_w: 72.0,
            scroll: 0.0,
            scroll_max: 0.0,
            scroll_view: 0.0,
            content_top: 0.0,
            content_left: 0.0,
            hover_icon: None,
            selected: vec![],
            select_band: None,
            border_width: 1.0,
            border_color: [1.0, 1.0, 1.0, 0.1],
            fill_color: Some([0.08, 0.08, 0.12, 0.55]),
            blur: false,
            alpha: 1.0,
            tooltip_rect: None,
            reorder_drag: None,
            hidden_classified_count: 0,
        }
    }

    #[test]
    fn fence_contains_checks_rectangle() {
        let f = test_fence();
        assert!(f.contains(10.0, 20.0));
        assert!(f.contains(110.0, 100.0)); // 右下角（含边界）
        assert!(!f.contains(9.0, 20.0));
        assert!(!f.contains(10.0, 101.0));
    }

    #[test]
    fn fence_style_fields_are_plumbed() {
        let f = test_fence();
        assert_eq!(f.border_width, 1.0);
        assert!(f.fill_color.is_some());
        // 描边模式：无填充
        let outline = SceneFence {
            fill_color: None,
            border_width: 2.5,
            ..test_fence()
        };
        assert!(outline.fill_color.is_none());
        assert_eq!(outline.border_width, 2.5);
    }

    #[test]
    fn fence_scroll_and_columns_fields_exist() {
        let f = test_fence();
        assert_eq!(f.layout, FenceLayout::Grid);
        assert_eq!(f.scroll, 0.0);
        assert_eq!(f.scroll_max, 0.0);
        assert!(f.list_cols.is_none());
        assert!(f.hover_icon.is_none());
    }

    #[test]
    fn list_columns_store_absolute_x() {
        let c = ListColumns {
            type_x: 200.0,
            modified_x: 300.0,
            size_x: 450.0,
            header_h: 26.0,
        };
        assert_eq!(c.type_x, 200.0);
        assert!(c.size_x > c.modified_x);
        assert_eq!(c.header_h, 26.0);
    }

    #[test]
    fn content_rect_skips_hidden_fences() {
        let mut s = Scene::new(3072.0, 1920.0);
        let visible = test_fence();
        let hidden = SceneFence {
            x: 2000.0,
            y: 1000.0,
            width: 500.0,
            height: 500.0,
            hidden: true,
            ..test_fence()
        };
        s.fences = vec![visible, hidden];
        let r = s.content_rect().expect("可见栅栏应产生包围盒");
        // 隐藏栅栏不占位：包围盒只覆盖可见那一个
        assert!((r.x - 10.0).abs() < 0.01);
        assert!((r.w - 100.0).abs() < 0.01);
        assert!((r.h - 80.0).abs() < 0.01);
    }

    #[test]
    fn scene_defaults_empty() {
        let s = Scene::new(1920.0, 1080.0);
        assert!(s.fences.is_empty());
        assert_eq!(s.width, 1920.0);
        assert!(s.content_rect().is_none());
    }

    #[test]
    fn content_rect_includes_toast() {
        let mut s = Scene::new(1920.0, 1080.0);
        s.toast = Some(SceneToast {
            text: "已移出 1 项".into(),
            action_label: "撤销".into(),
            rect: RectF {
                x: 800.0,
                y: 1000.0,
                w: 240.0,
                h: 36.0,
            },
            action: Some(RectF {
                x: 980.0,
                y: 1000.0,
                w: 52.0,
                h: 36.0,
            }),
        });
        let r = s.content_rect().expect("toast 也应产生包围盒");
        assert_eq!(r.x, 800.0);
        assert_eq!(r.y, 1000.0);
        assert_eq!(r.w, 240.0);
        assert_eq!(r.h, 36.0);
    }

    #[test]
    fn content_rect_covers_fences() {
        let mut s = Scene::new(3072.0, 1920.0);
        let f1 = test_fence(); // (10,20,100,80)
        let f2 = SceneFence {
            x: 400.0,
            y: 300.0,
            width: 250.0,
            height: 120.0,
            ..test_fence()
        };
        s.fences = vec![f1, f2];
        let r = s.content_rect().expect("有内容应返回包围盒");
        assert_eq!(r.x, 10.0);
        assert_eq!(r.y, 20.0);
        assert_eq!(r.w, 640.0); // (400+250) - 10
        assert_eq!(r.h, 400.0); // (300+120) - 20
    }
}
