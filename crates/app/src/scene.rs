//! 场景构建：从领域模型 + 主题排布出渲染场景（栅栏/侧边栏/控制台/命中模型）。

use crate::*;
use sylva_render::scene::ReorderDrag;
/// 主显示器尺寸（物理像素）：控制中心默认 1/3 以主屏为基准，避免多屏虚拟宽度
/// 把面板算得过大。
pub(crate) fn primary_screen_size() -> (f32, f32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN) as f32,
            GetSystemMetrics(SM_CYSCREEN) as f32,
        )
    }
}

pub(crate) fn system_dark_mode() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut data: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    status.is_ok() && data == 0
}

/// 网格布局下建议的栅栏宽度（纯计算，便于单测）：
/// - 若用户显式设定了固定列数 `grid_cols > 0`，按设定列数 × 单元格宽 + 左右内边距；
/// - 否则按可见项目数自动选取均衡列数（空栏 4 列，少项 2~4 列，多项最多 5 列），并限制在工作区宽度内。
pub(crate) fn grid_auto_width_for(
    cell: sylva_core::model::CellSize,
    show_labels: bool,
    padding: f32,
    grid_cols: u32,
    visible_count: usize,
    scale: f32,
    max_w: f32,
) -> f32 {
    let m = sylva_core::layout::cell_metrics(cell, show_labels, scale);
    let pad = padding * scale;
    let cols = if grid_cols > 0 {
        grid_cols as f32
    } else if visible_count == 0 {
        4.0
    } else {
        (visible_count as f32).sqrt().ceil().clamp(2.0, 5.0)
    };
    let ideal = cols * m.cell_w + 2.0 * pad;
    let min_w = m.cell_w + 2.0 * pad;
    ideal.clamp(min_w, max_w.max(min_w))
}

/// 网格布局下建议的栅栏宽度（切回网格时动态收放，避免沿用列表过宽或侧边栏过窄尺寸）。
pub(crate) fn grid_auto_width(rt: &Runtime, fence: usize) -> f32 {
    let f = &rt.desk.fences[fence];
    let s = rt.theme.scale;
    let wa = work_area_rect(rt.origin.0, rt.origin.1, rt.vw, rt.vh);
    let max_w = (wa.w - 2.0 * rt.desk.settings.desktop_inset * s).max(220.0 * s);
    let visible = rt.desk.visible_icon_indices(fence).len();
    grid_auto_width_for(
        f.appearance.cell,
        f.appearance.show_labels,
        f.appearance.padding,
        f.appearance.grid_cols,
        visible,
        s,
        max_w,
    )
}

/// 粗略估算标签文本宽度（CJK 按字号宽，ASCII 按 0.62 倍宽）。
pub(crate) fn label_width(text: &str, font_size: f32) -> f32 {
    let units: f32 = text
        .chars()
        .map(|c| if c.is_ascii() { 0.62 } else { 1.0 })
        .sum();
    units * font_size
}

/// 首次运行：把全部图标按稳定顺序平分成两个演示栅栏，并建立图标元数据。
/// 已有布局时不作任何改动（栅栏是用户显式成员列表）。
/// 用 Shell API 获取用户桌面文件夹的真实路径。
/// 支持用户自定义桌面位置（如移到 D 盘），比 `USERPROFILE\Desktop` 可靠。
pub(crate) fn shell_desktop_path() -> Option<String> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Desktop)
}

/// 公共桌面（`C:\\Users\\Public\\Desktop`，或系统重定向后的路径）。
/// Windows 桌面视图 = 用户桌面 + 公共桌面；只镜像前者会漏掉“所有用户”快捷方式。
pub(crate) fn shell_public_desktop_path() -> Option<String> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_PublicDesktop)
}

fn known_folder_path(id: &windows::core::GUID) -> Option<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
    unsafe {
        let pwstr = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let path = pwstr.to_string().ok()?;
        CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
        if std::path::Path::new(&path).is_dir() {
            Some(path)
        } else {
            None
        }
    }
}

/// 默认列表布局栅栏的初始尺寸：主屏四分之一宽度 × 四分之一高度（夹紧在工作区与最小尺寸内）。
pub(crate) fn default_list_size(scale: f32, wa: &Rect) -> (f32, f32) {
    let (screen_w, screen_h) = primary_screen_size();
    let max_w = wa.w.max(MIN_FENCE_W * scale);
    let max_h = wa.h.max(MIN_FENCE_H * scale);
    let w = (screen_w / 4.0).clamp(MIN_FENCE_W * scale, max_w).round();
    let h = (screen_h / 4.0).clamp(MIN_FENCE_H * scale, max_h).round();
    (w, h)
}

pub(crate) fn seed_fences(desk: &mut Desk, _items: &[DesktopItem], _theme: &Theme) {
    if !desk.fences.is_empty() {
        return;
    }
    // 默认创建一个列表布局的桌面收件箱栅栏，链接到用户桌面文件夹；
    // 初始尺寸为 1/4 屏宽 × 1/4 屏高（由启动 reanchor_fences 按工作区锚定）。
    let desktop_dir = shell_desktop_path().unwrap_or_default();
    let appearance = FenceAppearance::default_list();
    let storage = if desktop_dir.is_empty() {
        None
    } else {
        Some(desktop_dir)
    };
    tracing::info!(
        storage = storage.as_deref().unwrap_or("(无)"),
        "首次运行：已创建默认桌面列表栅栏（内容将由文件夹同步填充）"
    );
    let f = Fence {
        id: desk.next_fence_id(),
        title: Some("桌面".into()),
        monitor_id: 0,
        bounds: Rect::new(0.0, 0.0, 0.0, 0.0), // 启动 reanchor_fences 按 1/4 屏锚定
        state: FenceState::Expanded,
        icon_ids: Vec::new(), // 空——由 reconcile_fences 从文件夹同步填充
        appearance,
        kind: FenceKind::DesktopInbox,
        scroll: 0.0,
        storage_path: storage,
        sidebar_collapsed: false,
        suppressed_paths: Vec::new(),
    };
    desk.fences.push(f);
}

/// 确保有且只有一个桌面收件箱：优先保留已有 DesktopInbox；否则把镜像桌面目录的
/// 旧栅栏升级为收件箱。多个收件箱时其余降级为文件夹门户。返回是否修改了模型。
pub(crate) fn ensure_desktop_inbox(desk: &mut Desk, desktop: Option<&str>) -> bool {
    let desktop_key = desktop.map(|p| p.to_ascii_lowercase());
    let mut changed = false;

    let mut inbox = desk
        .fences
        .iter()
        .position(|f| f.kind == FenceKind::DesktopInbox);
    if inbox.is_none()
        && let Some(key) = &desktop_key
        && let Some(i) = desk.fences.iter().position(|f| {
            f.storage_path
                .as_deref()
                .map(|p| p.eq_ignore_ascii_case(key))
                .unwrap_or(false)
        })
    {
        desk.fences[i].kind = FenceKind::DesktopInbox;
        inbox = Some(i);
        changed = true;
    }

    if let Some(inbox_idx) = inbox {
        for (i, fence) in desk.fences.iter_mut().enumerate() {
            if i != inbox_idx && fence.kind == FenceKind::DesktopInbox {
                // 多余的收件箱降级为空白栅栏，并清空镜像成员，避免和唯一收件箱重复显示。
                fence.kind = FenceKind::Manual;
                fence.storage_path = None;
                fence.icon_ids.clear();
                fence.suppressed_paths.clear();
                changed = true;
            }
        }
        if desk.fences[inbox_idx].storage_path.is_none()
            && let Some(path) = desktop
        {
            desk.fences[inbox_idx].storage_path = Some(path.to_string());
            changed = true;
        }
    } else if let Some(path) = desktop {
        // 已有其它栅栏但没有收件箱（例如用户删除了默认桌面栏）：自动补一个，
        // 否则桌面图标不会出现在任何地方，用户会以为“收纳箱丢了”。
        let id = desk.next_fence_id();
        desk.fences.push(Fence {
            id,
            title: Some("桌面".into()),
            monitor_id: 0,
            bounds: Rect::default(),
            state: FenceState::Expanded,
            icon_ids: Vec::new(),
            appearance: FenceAppearance::default_list(),
            kind: FenceKind::DesktopInbox,
            scroll: 0.0,
            storage_path: Some(path.to_string()),
            sidebar_collapsed: false,
            suppressed_paths: Vec::new(),
        });
        changed = true;
        tracing::info!("未找到桌面收件箱，已自动创建默认桌面收件箱");
    } else {
        tracing::warn!("未找到桌面收件箱：桌面图标不会出现在任何栅栏，请从右键菜单设置");
    }
    changed
}

/// 把整个桌面状态排布成场景（每个栅栏按网格/列表排布；内容超出滚动）。
pub(crate) fn build_scene(rt: &mut Runtime, now: Instant) -> Scene {
    // Quick hide：不绘制任何栅栏/控制台/编辑框；命中模型为空 → 窗口区域清空，
    // 鼠标完全穿透到桌面（需求 backlog P0-04）。
    if rt.quick_hide {
        return Scene::new(rt.vw, rt.vh);
    }
    // toast 到期兜底：即使 `ToastExpired` 被模态菜单丢弃，下一次重绘也会清掉。
    if rt.toast.as_ref().is_some_and(|t| t.until <= Instant::now()) {
        rt.toast = None;
        unsafe {
            (*rt.overlay_ptr).set_toast_timer(false);
        }
    }
    let alpha = fence_alpha(rt, now);
    let mut scene = Scene::new(rt.vw, rt.vh);
    rt.sync_layout_h_len();
    for i in 0..rt.desk.fences.len() {
        // 视觉矩形：拖拽/缩放补间期间用插值（模型已是目标值，场景跟随动画）
        let mut f = rt.desk.fences[i].clone();
        f.bounds = fence_visual_rect(rt, i);
        // 栅栏几何圆整到整数物理像素：D2D 在非整数坐标上描 2px 圆角边会发虚，
        // 圆整后边界落在像素网格上，配合 Per-Monitor V2（无 DWM 位图缩放）即清晰锐利。
        // 自动高度栅栏 bounds.h==0 圆整后仍是 0，真实高度由 layout_fence 计算后再圆整。
        f.bounds.x = f.bounds.x.round();
        f.bounds.y = f.bounds.y.round();
        f.bounds.w = f.bounds.w.round();
        f.bounds.h = f.bounds.h.round();
        // 侧边栏兜底：旧数据/首次创建可能把 h 存成 0（自动高度），或内容增长后
        // 超过工作区。这里按工作区重新钉一次高度，保证内容超出时 scroll_max > 0，
        // 滚轮才有可滚动范围（侧边栏「不能滚动」故障根因之一）。
        if f.appearance.layout == FenceLayout::Sidebar {
            // 多显示器 + 桌面留白边距：按该侧边栏所在显示器的安全工作区计算，与普通栅栏边距对齐。
            let wa = crate::fence_placement(rt, &f.bounds);
            let horizontal = f.appearance.sidebar_pos == SidebarPosition::Top;
            let overflow = f.bounds.h <= 0.5
                || f.bounds.h > wa.h + 0.5
                || f.bounds.x < wa.x - 0.5
                || f.bounds.y < wa.y - 0.5
                || (horizontal && (f.bounds.w <= 0.5 || f.bounds.w > wa.w + 0.5));
            if overflow {
                let dock = sidebar_dock_rect(rt.theme.scale, &f, &wa);
                f.bounds = clamp_sidebar_work_rect(dock, wa, f.appearance.sidebar_pos);
                rt.desk.fences[i].bounds = f.bounds;
            }
        }
        // 全局搜索采用顶部下拉结果列表展示，不修改或过滤各栅栏内部显示。
        let mut sf = layout_fence_with_opts(
            &rt.theme,
            &f,
            &rt.desk,
            &rt.bitmap_ids,
            rt.hover,
            &rt.selected,
            rt.select_band,
            i,
            rt.grid_peek == Some(i),
            rt.peek_unfold == Some(i),
            None,
        );
        // 折叠/展开：目标布局已按新状态算好，这里插值视觉高度并同步裁剪高度，
        // 避免高度瞬跳；图标布局仍按目标态，靠裁剪逐步揭示/收起。
        if let Some(anim) = rt.fold_anim
            && anim.fence == i
        {
            let now = Instant::now();
            if let Some(p) = anim.progress(now) {
                let target = sf.height;
                let h = anim.from_h + (target - anim.from_h) * ease_out_cubic(p);
                let list_header = sf.list_cols.map(|c| c.header_h).unwrap_or(0.0);
                sf.height = h.max(1.0);
                sf.scroll_view =
                    (sf.height - 2.0 * sf.padding - sf.header_h - list_header).max(0.0);
            }
        }
        // 正在重命名栅栏标题/图标时，隐藏原始文字避免与编辑框重叠（编辑框独立绘制）
        if let Some(edit) = &rt.edit {
            match edit.target {
                EditTarget::FenceTitle { fence: ef } if ef == i => sf.title.clear(),
                EditTarget::Item {
                    fence: ef,
                    icon: ei,
                } if ef == i => {
                    if let Some(ic) = sf
                        .icons
                        .iter_mut()
                        .find(|ic| ic.overflow.is_none() && ic.source_idx == ei)
                    {
                        ic.label.clear();
                    }
                }
                _ => {}
            }
        }
        // 侧边栏布局：不显示标题（Dock 无标题）；固定为完整 dock，无折叠状态。
        if f.appearance.layout == FenceLayout::Sidebar {
            sf.title.clear();
        }
        // 正在拖出的图标：原位降透明度（系统拖拽图像之外的源项反馈）。
        if let Some((drag_fence, drag_icon)) = rt.dragging_icon
            && drag_fence == i
            && let Some(icon) = sf
                .icons
                .iter_mut()
                .find(|ic| ic.overflow.is_none() && ic.source_idx == drag_icon)
        {
            icon.dragging = true;
        }
        // 只读镜像 / 空状态 / 滚动条 / 拖拽抬升的逐帧视觉状态。
        sf.drop_hover = rt.drop_hover.map(|(fi, _)| fi) == Some(i);
        sf.elevated = rt.active_drag_fence == Some(i);
        sf.show_scrollbar = rt
            .cursor
            .map(|(cx, cy)| {
                cx >= sf.x && cx <= sf.x + sf.width && cy >= sf.y && cy <= sf.y + sf.height
            })
            .unwrap_or(false);
        // OLE 拖放悬停高亮：目标栅栏描边换成强调色并加粗。
        if let Some((hover_fence, effect)) = rt.drop_hover
            && hover_fence == i
        {
            sf.border_color = match effect {
                DropEffect::Link => [0.35, 0.72, 1.0, 0.95],
                DropEffect::Copy => [0.35, 0.85, 0.55, 0.95],
                DropEffect::Move => [1.0, 0.62, 0.25, 0.95],
                DropEffect::None => [1.0, 0.35, 0.35, 0.85],
            };
            sf.border_width = (sf.border_width + 2.0).max(3.0);
        }
        // 控制中心选中栅栏：高对比边框（只在栅栏页生效）。
        sf.console_selected = rt.desk.console_open
            && rt.console_page == ConsolePage::Fence
            && i == rt
                .selected_fence
                .min(rt.desk.fences.len().saturating_sub(1));
        // 桌面切换整体淡入淡出 + 拖拽抬升 0.96 透明度（顺序不能颠倒，避免被覆盖）。
        sf.alpha = if f.appearance.hidden {
            0.0
        } else if sf.elevated {
            alpha * 0.96
        } else {
            alpha
        };
        // 悬停放大：普通布局（网格/列表）在循环内做；侧边栏 Dock 放大
        // 依赖全部栅栏的真实几何，放到循环结束后统一处理（见 build_dock_magnify）。
        if !f.appearance.hidden
            && f.appearance.layout != FenceLayout::Sidebar
            && let Some((hf, hi)) = rt.hover
            && hf == i
            && let Some(ic) = sf
                .icons
                .iter_mut()
                .find(|ic| ic.overflow.is_none() && ic.source_idx == hi)
        {
            ic.scale = if f.appearance.hover_effect == HoverEffect::Scale {
                icon_hover_scale(rt, hf, hi, now)
            } else {
                1.0
            };
        }
        // 回写钳制后的滚动偏移（滚轮事件在 layout 内被限制在 [0, max_scroll]）
        rt.desk.fences[i].scroll = sf.scroll;
        // 回写实际渲染高度：自动高度栅栏（bounds.h==0）的碰撞检测/夹屏按真实高度算。
        // 只在有对应下标时回写（AddFence 后同一帧 scene 已重建，长度必对齐）。
        if i < rt.last_layout_h.len() {
            rt.last_layout_h[i] = sf.height;
        }
        // 模糊风格无需任何截图/CPU 处理：`sf.blur` 已由 layout_fence 置位，
        // 合成器据此建/删该栅栏的 BackdropBrush + GaussianBlurEffect 视觉（GPU 实时）。
        scene.fences.push(sf);
    }
    // 栅栏内拖拽排序预览：只改渲染顺序（不落库），松手才写回 icon_ids。
    if let Some((fence_idx, from, insert, mx, my)) = rt.grid_reorder
        && let Some(sf) = scene.fences.get_mut(fence_idx)
        && from < sf.icons.len()
    {
        let slots: Vec<(f32, f32)> = sf.icons.iter().map(|i| (i.x, i.y)).collect();
        let dragged = sf.icons.remove(from);
        let adj = (if insert > from { insert - 1 } else { insert }).min(sf.icons.len());
        sf.icons.insert(adj, dragged);
        for (k, ic) in sf.icons.iter_mut().enumerate() {
            if k == adj {
                continue;
            }
            if let Some((x, y)) = slots.get(k) {
                ic.x = *x;
                ic.y = *y;
            }
        }
        sf.reorder_drag = Some(ReorderDrag {
            icon_idx: adj,
            cursor_x: mx,
            cursor_y: my,
        });
    }
    // 侧边栏 Dock 放大（第二遍：全部栅栏真实几何已就绪，光标若落在其他栅栏内则
    // 不放大，避免影响半径越过网格/列表抢走它们的悬停焦点）。
    build_dock_magnify(rt, &mut scene.fences);
    // 控制中心：关闭后完全不渲染（不留胶囊）；展开动画期间 panel > 0 才画。
    let panel = rt.console_anim.panel;
    if rt.desk.console_open || panel > 0.01 {
        let c = build_console(rt, &rt.console_anim);
        rt.detail_scroll_max = c.detail_scroll_max;
        rt.detail_scroll = rt.detail_scroll.clamp(0.0, rt.detail_scroll_max);
        rt.console_list_view = Some(c.fence_list_view);
        rt.console_rename_rect = c.fence_detail.as_ref().map(|d| d.title_rect);
        rt.fence_scroll_max = c.fence_scroll_max;
        rt.fence_scroll = rt.fence_scroll.clamp(0.0, rt.fence_scroll_max);
        scene.console = Some(c);
    } else {
        rt.console_list_view = None;
        rt.console_rename_rect = None;
    }
    // 拖动/缩放参考线与尺寸徽标：临时视觉，只在拖拽期间出现。
    scene.guides = rt.guides.clone();
    scene.hud = rt.hud.clone();
    // 内联编辑（最后绘制，浮于所有内容之上）
    scene.edit = rt.edit.as_ref().map(|e| SceneEdit {
        rect: e.rect,
        lines: e.lines.clone(),
        line: e.line,
        col: e.col,
        placeholder: e.placeholder.clone(),
        single_line: e.single_line,
        focused: e.focused,
        composing: e.composing,
        comp: e.comp.clone(),
    });
    // 底部撤销 toast：工作区底部居中，3s 自动消失（overlay 定时器负责清除）。
    if let Some(t) = &rt.toast
        && t.until > Instant::now()
    {
        let wa = work_area_rect(rt.origin.0, rt.origin.1, rt.vw, rt.vh);
        let s = rt.theme.scale;
        let action_w = match t.action {
            ToastAction::Undo => 52.0 * s,
            ToastAction::DismissOnboarding => 72.0 * s,
            ToastAction::Info => 0.0,
        };
        let pad = 14.0 * s;
        let text_w = estimate_text_width(&t.text, rt.theme.label.size);
        let raw_w = if action_w > 0.0 {
            text_w + action_w + pad * 2.5
        } else {
            text_w + pad * 2.0 + 4.0 * s
        };
        let w = raw_w.min((wa.w - 32.0 * s).max(180.0 * s)).round();
        let h = 36.0 * s;
        let x = wa.x + (wa.w - w) / 2.0;
        let y = wa.y + wa.h - h - 24.0 * s;
        let (action_label, action) = match t.action {
            ToastAction::Undo => (
                "撤销".to_string(),
                Some(RectF {
                    x: x + w - action_w - pad,
                    y,
                    w: action_w,
                    h,
                }),
            ),
            ToastAction::DismissOnboarding => (
                "我知道了".to_string(),
                Some(RectF {
                    x: x + w - action_w - pad,
                    y,
                    w: action_w,
                    h,
                }),
            ),
            ToastAction::Info => (String::new(), None),
        };
        scene.toast = Some(SceneToast {
            text: t.text.clone(),
            action_label,
            rect: RectF { x, y, w, h },
            action,
        });
    }
    // 顶部浮层全局搜索面板（Ctrl+F / 全局搜索热键唤起）：下方展示下拉匹配列表，不改动栅栏内容。
    if let Some(q) = &rt.search_query {
        let wa = work_area_rect(rt.origin.0, rt.origin.1, rt.vw, rt.vh);
        let s = rt.theme.scale;
        let w = (460.0 * s).min((wa.w - 32.0 * s).max(260.0 * s));
        let input_h = 40.0 * s;
        let x = wa.x + (wa.w - w) * 0.5;
        let y = wa.y + 24.0 * s;
        let full_q = format!("{q}{}", rt.search_comp);
        let trimmed = full_q.trim();
        let matches = collect_search_matches(rt, trimmed);
        let match_count = matches.len();
        let max_show = 8usize;
        let row_h = 36.0 * s;
        let pad_x = 6.0 * s;
        let pad_y = 6.0 * s;
        let mut results = Vec::new();
        let sel_idx = if match_count > 0 {
            rt.search_selected.min(match_count.min(max_show) - 1)
        } else {
            0
        };
        if !trimmed.is_empty() {
            for (idx, &(fi, orig_i)) in matches.iter().take(max_show).enumerate() {
                if let Some(f) = rt.desk.fences.get(fi)
                    && let Some(id) = f.icon_ids.get(orig_i)
                    && let Some(ic) = rt.desk.icons.get(id)
                {
                    let fence_title = f
                        .title
                        .clone()
                        .unwrap_or_else(|| format!("栅栏 {}", fi + 1));
                    let ry = y + input_h + pad_y + idx as f32 * row_h;
                    results.push(sylva_render::SceneSearchResult {
                        fence: fi,
                        icon: orig_i,
                        label: ic.display_name.clone(),
                        fence_title,
                        bitmap_id: rt.bitmap_ids.get(id).copied().unwrap_or(u64::MAX),
                        rect: RectF {
                            x: x + pad_x,
                            y: ry,
                            w: w - 2.0 * pad_x,
                            h: row_h - 2.0 * s,
                        },
                        selected: idx == sel_idx,
                        hovered: rt.search_hover == Some(idx),
                    });
                }
            }
        }
        let panel_h = if trimmed.is_empty() {
            input_h
        } else if results.is_empty() {
            input_h + 40.0 * s
        } else {
            input_h + pad_y * 2.0 + results.len() as f32 * row_h
        };
        scene.search_bar = Some(sylva_render::SceneSearchBar {
            panel_rect: RectF {
                x,
                y,
                w,
                h: panel_h,
            },
            rect: RectF {
                x,
                y,
                w,
                h: input_h,
            },
            query: q.clone(),
            comp: rt.search_comp.clone(),
            match_count,
            results,
        });
    }
    scene
}

/// 控制中心面板矩形（物理像素，虚拟屏幕坐标）。
///
/// 未拖动过（`console_pos == None`）时默认摆右上角；拖动后记住 `console_pos`
/// 左上角。高度按 `panel` 进度（0..1）在「折叠胶囊」与「完整面板」间插值——
/// 胶囊始终可见（控制中心入口不会再找不到）。
///
/// 尺寸策略：未手动缩放过（`console_size == None`）时宽高各取屏幕的 1/3；
/// 用户拖边缘/角缩放后
/// `console_size` 落为具体宽高（钳制在最小尺寸之上），之后高度固定、超出滚动。
#[allow(clippy::too_many_arguments)]
pub(crate) fn console_geometry(
    desk: &Desk,
    theme: &Theme,
    vw: f32,
    _vh: f32,
    panel: f32,
    _page: ConsolePage,
    screen_w: f32,
    screen_h: f32,
) -> RectF {
    let s = theme.scale;
    let margin = CONSOLE_MARGIN * s;
    // 默认按主屏（单屏）的 1/3 计算；虚拟屏宽度在多显示器时会过大。
    let max_h = (screen_h - 2.0 * margin).max(CONSOLE_MIN_H * s);
    let max_w = (screen_w - 2.0 * margin).max(CONSOLE_MIN_W * s);
    let (w, full_h) = match desk.console_size {
        Some((w, h)) => (
            w.max(CONSOLE_MIN_W * s).min(max_w),
            h.max(CONSOLE_MIN_H * s).min(max_h),
        ),
        // 默认尺寸 = 屏幕的 1/3 × 1/3；用户缩放后持久化自己的尺寸。
        None => (
            (screen_w / 3.0).clamp(CONSOLE_MIN_W * s, max_w),
            (screen_h / 3.0).clamp(CONSOLE_MIN_H * s, max_h),
        ),
    };
    // 允许小幅过冲（展开回弹），1.12 上限避免面板瞬时过高
    let h = full_h * panel.clamp(0.0, 1.12);
    let (x, y) = match desk.console_pos {
        Some(p) => (
            p.x.clamp(0.0, (vw - w).max(0.0)),
            p.y.clamp(0.0, (_vh - full_h).max(0.0)),
        ),
        None => ((vw - w - margin).max(8.0 * s), margin.max(8.0 * s)),
    };
    RectF { x, y, w, h }
}

/// 构建控制中心面板场景（委托给 `console_ui` 流式卡片排版引擎）。
pub(crate) fn build_console(rt: &Runtime, anim: &ConsoleAnim) -> SceneConsole {
    crate::console_ui::build_console(rt, anim)
}

/// 构建一个桌面小组件的场景（待办/便签卡片；位置尺寸 = DIP × scale）。
/// 列表布局详情列的固定宽度与间距（物理像素）。
pub(crate) const LIST_TYPE_W: f32 = 90.0;
pub(crate) const LIST_MOD_W: f32 = 140.0;
pub(crate) const LIST_SIZE_W: f32 = 80.0;
pub(crate) const LIST_COL_GAP: f32 = 16.0;
/// 列表行内的小图标尺寸（详情列表风格，与「图标大小」无关）。
pub(crate) const LIST_ICON_SIZE: f32 = 20.0;
/// 列表未手动缩放时的最大可见行数（超出滚动）。
pub(crate) const LIST_AUTO_ROWS: usize = 8;

/// 单个栅栏的排布（网格 / 列表）。
///
/// - 宽度：用户控制的 `fence.bounds.w`（列表切过去时按最长标签自动收窄）；
/// - 高度：未手动缩放过（`bounds.h <= 0`）时按内容自适应——网格长满、列表最多
///   8 行（超出滚动）；手动缩放过则固定，内容超出后用滚轮滚动（右缘有指示条）；
/// - 网格：自左向右、自上而下排布，标签在图标下方；
/// - 列表：单列纵向，名称/类型/修改日期/大小四列 + 固定列头，滚轮滚动。
/// - 滚动：所有图标都在场景里（位置按 `scroll` 平移），绘制时用内容区裁剪，
///   命中模型跳过滚出可视区的项。返回的 `SceneFence.scroll` 已被钳制，
///   `build_scene` 据此回写 `desk.fences[i].scroll`。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_fence(
    theme: &Theme,
    fence: &Fence,
    desk: &Desk,
    bitmap_ids: &HashMap<String, u64>,
    hover: Option<(usize, usize)>,
    selected: &[(usize, usize)],
    select_band: Option<(usize, RectF)>,
    fence_idx: usize,
    expand_overflow: bool,
) -> SceneFence {
    layout_fence_with_opts(
        theme,
        fence,
        desk,
        bitmap_ids,
        hover,
        selected,
        select_band,
        fence_idx,
        expand_overflow,
        false,
        None,
    )
}

pub(crate) fn icon_matches_query(icon: &Icon, query_lower: &str) -> bool {
    if icon.display_name.to_lowercase().contains(query_lower) {
        return true;
    }
    if let Some(p) = icon.path.as_deref()
        && let Some(fname) = std::path::Path::new(p).file_name()
        && fname.to_string_lossy().to_lowercase().contains(query_lower)
    {
        return true;
    }
    false
}

/// 跨全部栅栏收集匹配 `query` 的图标 `(fence_idx, icon_idx)`：
/// 优先前缀匹配，其次包含匹配，按 `ItemId` 去重（避免收件箱与普通栅栏的并存副本重复出现）。
pub(crate) fn collect_search_matches(rt: &Runtime, query: &str) -> Vec<(usize, usize)> {
    let ql = query.trim().to_lowercase();
    if ql.is_empty() {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut prefix_hits = Vec::new();
    let mut sub_hits = Vec::new();
    for (fi, f) in rt.desk.fences.iter().enumerate() {
        for (orig_i, id) in f.icon_ids.iter().enumerate() {
            let Some(ic) = rt.desk.icons.get(id) else {
                continue;
            };
            if !icon_matches_query(ic, &ql) {
                continue;
            }
            let dedup_key = ic
                .path
                .as_deref()
                .map(|p| p.to_ascii_lowercase())
                .unwrap_or_else(|| id.clone());
            if !seen.insert(dedup_key) {
                continue;
            }
            if ic.display_name.to_lowercase().starts_with(&ql) {
                prefix_hits.push((fi, orig_i));
            } else {
                sub_hits.push((fi, orig_i));
            }
        }
    }
    prefix_hits.extend(sub_hits);
    prefix_hits
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_fence_with_opts(
    theme: &Theme,
    fence: &Fence,
    desk: &Desk,
    bitmap_ids: &HashMap<String, u64>,
    hover: Option<(usize, usize)>,
    selected: &[(usize, usize)],
    select_band: Option<(usize, RectF)>,
    fence_idx: usize,
    // 展开溢出格：true 时忽略容量、显示全部图标（点击九宫格缩略图后）。
    expand_overflow: bool,
    // 悬停自动临时展开：true 时忽略 FenceState::Folded。
    peek_unfolded: bool,
    // 即时搜索过滤词（None = 不过滤）。
    search_query: Option<&str>,
) -> SceneFence {
    let app = &fence.appearance;
    // 模型里的外观是 DIP 逻辑值（持久化，跨 DPI 稳定），布局时 × scale 变物理像素。
    let scale = theme.scale;
    let pad = app.padding * scale;
    // 桌面收件箱开启「隐藏其他栅栏已有项」时只投影未归类项，底层 icon_ids 不变。
    let base_visible: Vec<usize> = if desk.fences.get(fence_idx).map(|f| f.id) == Some(fence.id) {
        desk.visible_icon_indices(fence_idx)
    } else {
        (0..fence.icon_ids.len()).collect()
    };
    let hidden_classified_count = fence.icon_ids.len().saturating_sub(base_visible.len());
    let query_lower = search_query.map(|q| q.trim().to_lowercase());
    let search_active = query_lower.as_deref().is_some_and(|q| !q.is_empty());
    let visible_indices: Vec<usize> =
        if let Some(ql) = query_lower.as_deref().filter(|q| !q.is_empty()) {
            base_visible
                .into_iter()
                .filter(|&orig_i| {
                    fence
                        .icon_ids
                        .get(orig_i)
                        .and_then(|id| desk.icons.get(id))
                        .is_some_and(|ic| icon_matches_query(ic, ql))
                })
                .collect()
        } else {
            base_visible
        };
    let n = visible_indices.len();
    // 单元格度量：档位同时决定格宽、格高、图标与名称行（布局/绘制/编辑框共用）。
    let cell = sylva_core::layout::cell_metrics(app.cell, app.show_labels, scale);
    // 标题带 = 半格高（放得下标题字为下限）：既不白白占掉一整格，又与网格同节奏。
    let header_h =
        sylva_core::layout::header_height(cell.cell_h, theme.fence_title.size, pad, app.show_title);
    // 侧边栏无标题栏：内容顶边 = 栅栏顶部 + 内边距。否则标题带高度会把顶部
    // 图标整体裁掉（内容裁剪区从 content_top 起算，而侧边栏图标从 y+pad 起排）。
    let content_top = if app.layout == FenceLayout::Sidebar {
        fence.bounds.y + pad
    } else {
        fence.bounds.y + pad + header_h
    };
    let content_left = fence.bounds.x + pad;
    let inner_w = (fence.bounds.w - 2.0 * pad).max(1.0);
    // 折叠态：只留标题带，不放内容；悬停临时展开或正在搜索时展开内容。
    let folded = fence.state == FenceState::Folded && app.show_title && !peek_unfolded;

    // 预取名称 + 位图 + 详情列文本（布局与绘制共用，按可见下标投影）。
    let rows: Vec<(String, u64, String, String, String)> = visible_indices
        .iter()
        .filter_map(|&orig_i| fence.icon_ids.get(orig_i))
        .map(|id| {
            let ic = desk.icons.get(id);
            let label = ic.map(|i| i.display_name.clone()).unwrap_or_default();
            let bitmap = bitmap_ids.get(id).copied().unwrap_or(u64::MAX);
            match ic {
                Some(i) => (
                    label,
                    bitmap,
                    i.type_label.clone(),
                    sylva_shell::time::format_modified(i.modified_secs),
                    sylva_core::details::format_size(i.size_bytes),
                ),
                None => (label, bitmap, String::new(), String::new(), String::new()),
            }
        })
        .collect();

    // hover / selected 持有的是真实 icon_ids 下标，映射回当前可见槽位下标供绘制高亮。
    let hover_icon = hover
        .filter(|&(fi, _)| fi == fence_idx)
        .and_then(|(_, orig)| visible_indices.iter().position(|&v| v == orig));
    let selected: Vec<usize> = selected
        .iter()
        .filter(|&&(fi, _)| fi == fence_idx)
        .filter_map(|&(_, orig)| visible_indices.iter().position(|&v| v == orig))
        .collect();
    let select_band = select_band
        .filter(|&(fi, _)| fi == fence_idx)
        .map(|(_, r)| r);

    let (mut icons, scroll, scroll_max, scroll_view, list_cols, grid_cell_w, height) =
        match app.layout {
            FenceLayout::Grid => {
                // 格宽/格高/图标全部来自档位：三档可预期，名称开关只改图标大小。
                let nominal_w = cell.cell_w;
                let row_h = cell.cell_h;
                let auto_cols = ((inner_w / nominal_w).floor() as usize).max(1);
                // 固定列数（8×8 选择器设定）是**硬约束**：列数不变，格宽在
                // [图标 + 8, 档位格宽] 之间自适应。否则栅栏宽度差几像素就会
                // 「静默少一列、图标挤到下一行」，与用户设定完全不符。
                let (cols, cell_w) = if app.grid_cols > 0 {
                    let cols = (app.grid_cols as usize).clamp(1, 64);
                    // 列数固定时格宽**铺满**栅栏：2×2 就该是左右均分的两格，
                    // 不能因为栅栏比"列数×标称格宽"宽就在右侧留一条空白。
                    let min_w = (cell.icon + 8.0 * scale).min(nominal_w);
                    (cols, (inner_w / cols as f32).max(min_w))
                } else {
                    (auto_cols, nominal_w)
                };
                let rows_n = n.div_ceil(cols).max(1);
                // 可视容量（能真正摆下的格数）：
                // - 设了可见行数 → 行数 × 列数；
                // - 手动拉高的栅栏 → 按高度能放几行；
                // - 自动高度 → 不限（栅栏会长高，不折叠）。
                let manual_h = fence.bounds.h > 0.0 && app.grid_rows == 0;
                let capacity = if folded {
                    0
                } else if app.grid_rows > 0 {
                    (app.grid_rows.min(64) as usize) * cols
                } else if manual_h {
                    let v = (fence.bounds.h - pad - header_h - pad).max(0.0);
                    ((v / row_h).floor() as usize).max(1) * cols
                } else {
                    usize::MAX
                };
                // 放不下时：最后一个可视格变成"溢出格"（九宫格缩略图），
                // 点击展开（expand_overflow）时忽略容量、显示全部并滚动。
                let overflowing = app.overflow == sylva_core::model::OverflowMode::Fold
                    && !expand_overflow
                    && capacity >= 2
                    && n > capacity;
                let shown = if overflowing { capacity - 1 } else { n };
                let content_full = if overflowing {
                    shown.div_ceil(cols).max(1) as f32 * row_h
                } else {
                    rows_n as f32 * row_h
                };
                // 固定可见行数：只影响自动高度，超出后滚动；0 = 全显示。
                let visible_full = if app.grid_rows > 0 {
                    app.grid_rows.min(64) as f32 * row_h
                } else {
                    content_full
                };
                let auto_h = pad + header_h + visible_full + pad;
                // 设了「可见行数」的栅栏，高度由行数派生（不采信持久化的旧高度）：
                // 标题带/格高变化后若继续用旧高度，底部会空出一截（用户看到的
                // 「右边比左边高、下面多一块」就是旧高度没跟着指标重算）。
                let height_is_derived = app.grid_rows > 0;
                let h = if folded {
                    pad * 2.0 + header_h
                } else if fence.bounds.h > 0.0 && !height_is_derived {
                    fence.bounds.h.max(MIN_FENCE_H)
                } else {
                    auto_h
                };
                let view = if folded {
                    0.0
                } else {
                    (h - pad - header_h - pad).max(0.0)
                };
                // 亚像素舍入不算"可滚动"：否则自动高度/固定行列栅栏会冒出
                // 一条无内容可滚的滚动条（用户可见的"假滚动条"）。
                let scroll_max = if overflowing {
                    0.0
                } else {
                    scroll_range(content_full, view)
                };
                let scroll = fence.scroll.clamp(0.0, scroll_max);
                let mut icons = if folded {
                    Vec::new()
                } else {
                    grid_icons(
                        &rows[..shown.min(n)],
                        cols,
                        cell_w,
                        &cell,
                        content_top,
                        content_left,
                        scroll,
                    )
                };
                if overflowing && !folded {
                    // 溢出格放在最后一个可视槽位
                    let idx = shown;
                    let (row, col) = (idx / cols, idx % cols);
                    let thumbs: Vec<u64> = rows[shown..].iter().take(9).map(|r| r.1).collect();
                    icons.push(SceneIcon {
                        label: String::new(),
                        bitmap_id: u64::MAX,
                        x: content_left + col as f32 * cell_w + (cell_w - cell.icon) / 2.0,
                        y: content_top + row as f32 * row_h + cell.icon_top() - scroll,
                        size: cell.icon,
                        col_type: String::new(),
                        col_modified: String::new(),
                        col_size: String::new(),
                        scale: 1.0,
                        invalid: false,
                        dragging: false,
                        overflow: Some(sylva_render::scene::OverflowCell {
                            count: n - shown,
                            thumbs,
                        }),
                        source_idx: usize::MAX,
                    });
                }
                (icons, scroll, scroll_max, view, None, cell_w, h)
            }
            FenceLayout::List => {
                let labels = app.show_labels;
                let label_h = theme.label.size * 1.6;
                let list_icon = LIST_ICON_SIZE * scale;
                // 行高至少容纳标签高（或图标高），再加行距；否则 24px 文字叠进下一行。
                // 隐藏名称时退化为纯图标行，不保留列头。
                let row_h = if labels {
                    list_icon.max(label_h) + theme.list_row_gap
                } else {
                    list_icon + theme.list_row_gap
                };
                let list_header_h = if labels { label_h + 8.0 * scale } else { 0.0 };
                // 内容总高（所有行）
                let content_full = if n > 0 {
                    n as f32 * row_h - theme.list_row_gap
                } else {
                    0.0
                };
                // 未手动缩放：最多显示 LIST_AUTO_ROWS 行，超出滚动
                let auto_rows = n.clamp(1, LIST_AUTO_ROWS);
                let auto_rows_h = (auto_rows as f32 * row_h - theme.list_row_gap).max(0.0);
                let auto_h = pad + header_h + list_header_h + auto_rows_h + pad;
                let h = if folded {
                    pad * 2.0 + header_h
                } else if fence.bounds.h > 0.0 {
                    fence.bounds.h.max(MIN_FENCE_H)
                } else {
                    auto_h
                };
                let view = if folded {
                    0.0
                } else {
                    (h - pad - header_h - list_header_h - pad).max(0.0)
                };
                let scroll_max = scroll_range(content_full, view);
                let scroll = fence.scroll.clamp(0.0, scroll_max);
                // 四列：名称列吃剩余宽度，其余固定（列宽同样 × scale）
                let type_w = LIST_TYPE_W * scale;
                let mod_w = LIST_MOD_W * scale;
                let size_w = LIST_SIZE_W * scale;
                let col_gap = LIST_COL_GAP * scale;
                let name_w = (inner_w - col_gap * 3.0 - type_w - mod_w - size_w).max(60.0 * scale);
                let type_x = content_left + name_w + col_gap;
                let modified_x = type_x + type_w + col_gap;
                let size_x = modified_x + mod_w + col_gap;
                let cols = ListColumns {
                    type_x,
                    modified_x,
                    size_x,
                    header_h: list_header_h,
                };
                let icons = if folded {
                    Vec::new()
                } else {
                    list_icons(
                        theme,
                        fence,
                        &rows,
                        content_top,
                        content_left,
                        list_header_h,
                        row_h,
                        scroll,
                        list_icon,
                    )
                };
                let list_cols = (!folded && labels).then_some(cols);
                (icons, scroll, scroll_max, view, list_cols, 0.0, h)
            }
            FenceLayout::Sidebar => {
                let icon_size = app.cell.icon() * scale;
                let gap = app.gap * scale;
                let is_vert = app.sidebar_pos != SidebarPosition::Top;
                // 侧边栏：无标题栏、无标签，仅图标排列。间距用有效间距（放大不重叠）。
                let eff_gap = sidebar_eff_gap(icon_size, gap);
                let content_full = if n > 0 {
                    n as f32 * (icon_size + eff_gap) - eff_gap
                } else {
                    0.0
                };
                if is_vert {
                    // 纵向（左/右）：宽 = 紧贴放大图标的停靠宽（图标水平居中），
                    // 高 = 内容自适应或用户缩放。
                    let auto_h = pad + content_full + pad;
                    let h = if fence.bounds.h > 0.0 {
                        fence.bounds.h.max(MIN_FENCE_H)
                    } else {
                        auto_h
                    };
                    let view = (h - pad - pad).max(0.0);
                    let scroll_max = (content_full - view).max(0.0);
                    let scroll = fence.scroll.clamp(0.0, scroll_max);
                    // 图标在 dock 内水平居中：放大围绕中心展开，1.5× 时两侧对称留白。
                    let dock_w = fence.bounds.w.max(icon_size);
                    let start_x = fence.bounds.x + (dock_w - icon_size) / 2.0;
                    let icons = sidebar_icons(
                        &rows,
                        icon_size,
                        eff_gap,
                        start_x,
                        fence.bounds.y + pad,
                        scroll,
                        true,
                    );
                    (icons, scroll, scroll_max, view, None, 0.0, h)
                } else {
                    // 横向（上侧）：厚度 = 紧贴放大图标的停靠高（图标垂直居中），
                    // 宽 = 内容自适应或用户缩放。
                    let auto_w = pad + content_full + pad;
                    let w = if fence.bounds.w > 0.0 {
                        fence.bounds.w.max(MIN_FENCE_W)
                    } else {
                        auto_w
                    };
                    let view = (w - pad - pad).max(0.0);
                    let scroll_max = (content_full - view).max(0.0);
                    let scroll = fence.scroll.clamp(0.0, scroll_max);
                    let h = sidebar_dock_thickness(icon_size, scale);
                    let start_y = fence.bounds.y + (h - icon_size) / 2.0;
                    let icons = sidebar_icons(
                        &rows,
                        icon_size,
                        eff_gap,
                        fence.bounds.x + pad,
                        start_y,
                        scroll,
                        false,
                    );
                    (icons, scroll, scroll_max, view, None, 0.0, h)
                }
            }
        };

    // 失效引用降级 + 回填真实 icon_ids 下标（跳过溢出九宫格）。
    for (vis_i, icon) in icons.iter_mut().enumerate() {
        if icon.overflow.is_some() {
            icon.invalid = false;
            icon.source_idx = usize::MAX;
            continue;
        }
        let orig_i = visible_indices.get(vis_i).copied().unwrap_or(vis_i);
        icon.source_idx = orig_i;
        icon.invalid = fence
            .icon_ids
            .get(orig_i)
            .and_then(|id| desk.icons.get(id))
            .map(|ic| ic.invalid)
            .unwrap_or(false);
    }

    // 背景填充按「背景风格」决定（玻璃 / 透明 / 颜色 / 模糊），底色统一跟随当前深/浅主题：
    // - 颜色（Filled）：纯色，颜色 = 背景色调（未选时用主题默认栅栏底色）；
    // - 玻璃（Glass）：半透明玻璃底，主题底色向「背景色调」靠拢 45%；
    // - 透明（Outline）：完全透明，只留圆角描边；
    // - 模糊（Blur）：由合成器中独立的 BackdropBrush + GaussianBlurEffect 提供实时毛玻璃。
    let bg = [theme.fence_bg.r, theme.fence_bg.g, theme.fence_bg.b];
    let tint_rgb = match app.tint {
        Some(t) => [t[0], t[1], t[2]],
        None => bg,
    };
    let glass_rgb = match app.tint {
        Some(t) => [
            bg[0] + (t[0] - bg[0]) * 0.45,
            bg[1] + (t[1] - bg[1]) * 0.45,
            bg[2] + (t[2] - bg[2]) * 0.45,
        ],
        None => bg,
    };
    let fill_alpha = app.fill_opacity.clamp(0.0, 1.0);
    let glass_base_a = if theme.is_light { 0.68 } else { 0.58 };
    let fill_color = match app.bg_style {
        FenceStyle::Filled => Some([tint_rgb[0], tint_rgb[1], tint_rgb[2], fill_alpha]),
        FenceStyle::Glass => Some([
            glass_rgb[0],
            glass_rgb[1],
            glass_rgb[2],
            glass_base_a * fill_alpha,
        ]),
        FenceStyle::Outline => None,
        FenceStyle::Blur => None,
    };
    // 圆角矩形边框直接取当前 Theme（不再每帧查注册表）。
    let border_color = [
        theme.fence_border.r,
        theme.fence_border.g,
        theme.fence_border.b,
        theme.fence_border.a,
    ];
    let border_width = theme.fence_border_width.round().max(1.0);

    SceneFence {
        x: fence.bounds.x.round(),
        y: fence.bounds.y.round(),
        width: fence.bounds.w.round(),
        height: height.round(),
        title: fence.title.clone().unwrap_or_default(),
        show_title: app.show_title,
        padding: pad,
        header_h,
        caption_h: cell.caption_h,
        caption_gap: cell.caption_gap,
        show_labels: app.show_labels,
        icon_shape: app.icon_shape,
        hover_effect: app.hover_effect,
        hidden: app.hidden,
        read_only: fence.kind.is_read_only(),
        hidden_classified_count,
        search_active,
        folded,
        drop_hover: false,
        elevated: false,
        show_scrollbar: false,
        console_selected: false,
        icons,
        layout: app.layout,
        list_cols,
        grid_cell_w,
        scroll,
        scroll_max,
        scroll_view,
        content_top,
        content_left,
        hover_icon,
        selected,
        select_band,
        border_width,
        border_color,
        fill_color,
        // 模糊风格：合成器据此为该栅栏建 BackdropBrush + 高斯模糊视觉（GPU 实时）
        blur: app.bg_style == FenceStyle::Blur,
        alpha: 1.0,
        // 侧边栏工具提示矩形由 build_dock_magnify 在第二遍计算后填入
        tooltip_rect: None,
        reorder_drag: None,
    }
}

/// 可滚动范围：扣掉亚像素舍入误差（< 0.5px 视为放得下）。
///
/// 自动高度按内容算、固定行列按格子算，两者都可能因为浮点/取整差 0.2~0.4px，
/// 直接 `content - view` 会让栅栏画出一条"没有内容可滚"的滚动条。
fn scroll_range(content: f32, view: f32) -> f32 {
    let raw = content - view;
    if raw > 0.5 { raw } else { 0.0 }
}

/// 光标落在的插入槽位（栅栏内拖拽排序用），范围 `0..=n`。
///
/// 光标在槽位右半边（列表为下半边）时插到该槽之后，左半边插到之前——
/// 与资源管理器/桌面图标重排的手感一致。
pub(crate) fn slot_index_at(theme: &Theme, fence: &Fence, mx: f32, my: f32) -> usize {
    let app = &fence.appearance;
    let s = theme.scale;
    let pad = app.padding * s;
    let n = fence.icon_ids.len();
    if n == 0 {
        return 0;
    }
    let cell = sylva_core::layout::cell_metrics(app.cell, app.show_labels, s);
    let header_h =
        sylva_core::layout::header_height(cell.cell_h, theme.fence_title.size, pad, app.show_title);
    let content_top = fence.bounds.y + pad + header_h;
    let content_left = fence.bounds.x + pad;
    let inner_w = (fence.bounds.w - 2.0 * pad).max(1.0);
    match app.layout {
        FenceLayout::Grid => {
            let auto_cols = ((inner_w / cell.cell_w).floor() as usize).max(1);
            let (cols, cell_w) = if app.grid_cols > 0 {
                let cols = (app.grid_cols as usize).clamp(1, 64);
                let min_w = (cell.icon + 8.0 * s).min(cell.cell_w);
                (cols, (inner_w / cols as f32).max(min_w))
            } else {
                (auto_cols, cell.cell_w)
            };
            let rel_y = (my - content_top + fence.scroll).max(0.0);
            let row = (rel_y / cell.cell_h).floor() as usize;
            let rel_x = (mx - content_left).max(0.0);
            let col = ((rel_x / cell_w).floor() as usize).min(cols - 1);
            let within = (rel_x - col as f32 * cell_w) / cell_w.max(1.0);
            let slot = row * cols + col;
            (if within > 0.5 { slot + 1 } else { slot }).min(n)
        }
        FenceLayout::List => {
            let label_h = theme.label.size * 1.6;
            let list_icon = LIST_ICON_SIZE * s;
            let row_h = if app.show_labels {
                list_icon.max(label_h) + theme.list_row_gap
            } else {
                list_icon + theme.list_row_gap
            };
            let list_header_h = if app.show_labels {
                label_h + 8.0 * s
            } else {
                0.0
            };
            let rel = (my - content_top - list_header_h + fence.scroll).max(0.0);
            let row = (rel / row_h).floor() as usize;
            let within = (rel - row as f32 * row_h) / row_h.max(1.0);
            (if within > 0.5 { row + 1 } else { row }).min(n)
        }
        FenceLayout::Sidebar => 0,
    }
}

/// 网格排布全部图标位置（不裁剪；滚动用 `scroll` 平移，绘制时裁剪）。
///
/// 图标在格内水平居中；有名称时贴在格内上部，无名称时垂直居中——这样开关
/// 名称只改图标大小，格子位置不变。
pub(crate) fn grid_icons(
    rows: &[(String, u64, String, String, String)],
    cols: usize,
    cell_w: f32,
    cell: &sylva_core::layout::CellMetrics,
    content_top: f32,
    content_left: f32,
    scroll: f32,
) -> Vec<SceneIcon> {
    rows.iter()
        .enumerate()
        .map(|(i, (label, bitmap, ct, cm, cs))| SceneIcon {
            label: label.clone(),
            bitmap_id: *bitmap,
            x: content_left + (i % cols) as f32 * cell_w + (cell_w - cell.icon) / 2.0,
            y: content_top + (i / cols) as f32 * cell.cell_h + cell.icon_top() - scroll,
            size: cell.icon,
            col_type: ct.clone(),
            col_modified: cm.clone(),
            col_size: cs.clone(),
            scale: 1.0,
            invalid: false,
            dragging: false,
            overflow: None,
            source_idx: i,
        })
        .collect()
}

/// 列表排布全部图标位置（单列纵向；滚动用 `scroll` 平移，绘制时裁剪）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn list_icons(
    theme: &Theme,
    fence: &Fence,
    rows: &[(String, u64, String, String, String)],
    content_top: f32,
    content_left: f32,
    header_h: f32,
    row_h: f32,
    scroll: f32,
    size: f32,
) -> Vec<SceneIcon> {
    let _ = (theme, fence);
    rows.iter()
        .enumerate()
        .map(|(i, (label, bitmap, ct, cm, cs))| SceneIcon {
            label: label.clone(),
            bitmap_id: *bitmap,
            x: content_left,
            y: content_top + header_h + i as f32 * row_h - scroll,
            size,
            col_type: ct.clone(),
            col_modified: cm.clone(),
            col_size: cs.clone(),
            scale: 1.0,
            invalid: false,
            dragging: false,
            overflow: None,
            source_idx: i,
        })
        .collect()
}

/// 计算侧边栏的推荐停靠矩形（位置切换 / 首次切换 / 启动归一化共用）。
///
/// 侧边栏 dock 厚度（纵向 dock 的宽 / 横向 dock 的高）：放大后最大图标宽（1.5×图标）
/// 加两侧呼吸边（每侧 6 逻辑 px）。紧贴放大图标——放大到 1.5× 的图标恰在 dock 内居中，
/// 两侧各留少量边距，不被 dock 边缘裁掉。
pub(crate) fn sidebar_dock_thickness(icon_size: f32, scale: f32) -> f32 {
    let margin = 6.0 * scale;
    icon_size * 1.5 + margin * 2.0
}

/// 侧边栏有效图标间距：把间距调大到「相邻两图标都放大到 1.5× 时恰好不相叠」。
/// `step = icon_size + eff_gap = 1.5×icon_size`（默认 icon 32：间距 10 → 26 逻辑）。
/// 布局/放大/dock 尺寸三处统一用它，口径一致。
fn sidebar_eff_gap(icon_size: f32, gap: f32) -> f32 {
    gap + icon_size * 0.5
}

/// 把侧边栏 dock 夹在工作区内（任务栏扣除后，`wa` 由 `SPI_GETWORKAREA` 取得）：
/// 纵向（左/右）dock 的下沿不越过任务栏——限 `h` 到工作区高、`y` 夹到
/// `[wa.y, wa.bottom-h]`；横向（上）dock 右沿同理限 `w`/`x`，`y` 也夹进工作区。
/// 拖动、缩放高度、切换停靠边与启动 re-anchor 统一用它，dock 永远进不了任务栏以下。
pub(crate) fn clamp_sidebar_work_rect(r: Rect, wa: Rect, pos: SidebarPosition) -> Rect {
    let mut out = r;
    match pos {
        SidebarPosition::Left | SidebarPosition::Right => {
            if out.h > wa.h {
                out.h = wa.h;
            }
            out.y = out.y.clamp(wa.y, (wa.bottom() - out.h).max(wa.y));
        }
        SidebarPosition::Top => {
            if out.w > wa.w {
                out.w = wa.w;
            }
            out.x = out.x.clamp(wa.x, (wa.right() - out.w).max(wa.x));
            if out.h > wa.h {
                out.h = wa.h;
            }
            out.y = out.y.clamp(wa.y, (wa.bottom() - out.h).max(wa.y));
        }
    }
    out
}

/// 夹到工作区内：纵向（左/右）宽 = 紧贴放大图标（1.5×图标 + 两侧 6 逻辑 px 呼吸边），
/// 高随图标数自适应但不超过工作区高（超出则滚动）；横向（上）厚度对称于纵向、
/// 宽自适应但不超过工作区宽。`fence.appearance.sidebar_pos` 决定停靠在哪一侧。
/// `wa` 为工作区矩形（扣除任务栏后），dock 不会越过任务栏。
pub(crate) fn sidebar_dock_rect(scale: f32, fence: &Fence, wa: &Rect) -> Rect {
    let icon_size = fence.appearance.cell.icon() * scale;
    let gap = fence.appearance.gap * scale;
    let pad = 12.0 * scale;
    let n = fence.icon_ids.len();
    let eff_gap = sidebar_eff_gap(icon_size, gap);
    let content = if n > 0 {
        n as f32 * (icon_size + eff_gap) - eff_gap
    } else {
        0.0
    };
    match fence.appearance.sidebar_pos {
        SidebarPosition::Left | SidebarPosition::Right => {
            // 紧贴放大图标：宽 = 1.5×图标 + 两侧呼吸边，图标在 dock 内居中（放大围绕
            // 中心展开），1.5× 时恰被完整容纳。高 = 内容 + 上下内边距，夹到工作区内。
            let w = sidebar_dock_thickness(icon_size, scale);
            let max_h = wa.h.max(0.0);
            let h = (content + pad * 2.0).clamp((100.0 * scale).min(max_h), max_h);
            let x = if fence.appearance.sidebar_pos == SidebarPosition::Left {
                wa.x
            } else {
                (wa.right() - w).max(wa.x)
            };
            Rect::new(x, wa.y + ((wa.h - h) / 2.0).max(0.0), w, h)
        }
        SidebarPosition::Top => {
            // 横向 dock：厚度对称于纵向（1.5×图标 + 两侧呼吸边），宽随内容自适应。
            let h = sidebar_dock_thickness(icon_size, scale);
            let max_w = wa.w.max(0.0);
            let w = (content + pad * 2.0).clamp((100.0 * scale).min(max_w), max_w);
            Rect::new(wa.x + ((wa.w - w) / 2.0).max(0.0), wa.y, w, h)
        }
    }
}

/// 侧边栏排布全部图标位置（单行/单列，无标签；滚动用 `scroll` 平移）。
/// `vertical` = true 时纵向排列（左/右停靠），false 时横向排列（上侧停靠）。
/// 不处理排序——排序在 build_scene 中用实际渲染位置后处理。
pub(crate) fn sidebar_icons(
    rows: &[(String, u64, String, String, String)],
    icon_size: f32,
    gap: f32,
    start_x: f32,
    start_y: f32,
    scroll: f32,
    vertical: bool,
) -> Vec<SceneIcon> {
    let step = icon_size + gap;
    rows.iter()
        .enumerate()
        .map(|(i, (label, bitmap, ct, cm, cs))| {
            let (x, y) = if vertical {
                (start_x, start_y + i as f32 * step - scroll)
            } else {
                (start_x + i as f32 * step - scroll, start_y)
            };
            SceneIcon {
                label: label.clone(),
                bitmap_id: *bitmap,
                x,
                y,
                size: icon_size,
                col_type: ct.clone(),
                col_modified: cm.clone(),
                col_size: cs.clone(),
                scale: 1.0,
                invalid: false,
                dragging: false,
                overflow: None,
                source_idx: i,
            }
        })
        .collect()
}

/// 侧边栏 Dock 放大效果：根据鼠标位置计算每个图标的缩放。
/// 返回 (hovered_index, scales)，scales[i] 是第 i 个图标的缩放因子。
/// 鼠标未悬停在任何图标上时返回 (None, vec![1.0; n])。
/// 侧边栏 Dock 放大：按光标到每个图标中心的**距离**连续缩放，跨图标平滑过渡。
///
/// 影响半径 = 4 个图标步距（icon_size + gap）；中心 1.5x、每远一步递减，
/// 与旧的分级曲线 1.5/1.3/1.15/1.05 一致，但每个像素都是平滑的：
/// 光标在两个图标之间移动时，两个图标各自按距离连续变化，不再跳档。
/// 返回 `(最近图标, 各图标缩放)`；光标离开影响半径后返回 `(None, 全 1.0)`。
pub(crate) fn sidebar_magnify(
    icons: &[SceneIcon],
    cursor: Option<(f32, f32)>,
    icon_size: f32,
    gap: f32,
) -> (Option<usize>, Vec<f32>) {
    let n = icons.len();
    if n == 0 {
        return (None, Vec::new());
    }
    let Some((mx, my)) = cursor else {
        return (None, vec![1.0; n]);
    };
    let step = (icon_size + gap).max(1.0);
    let radius = 4.0 * step;
    let max_scale = 1.5;
    let mut scales = vec![1.0f32; n];
    let mut nearest: Option<usize> = None;
    let mut nearest_d = f32::INFINITY;
    for (i, ic) in icons.iter().enumerate() {
        let cx = ic.x + ic.size / 2.0;
        let cy = ic.y + ic.size / 2.0;
        let dx = mx - cx;
        let dy = my - cy;
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < nearest_d {
            nearest_d = dist;
            nearest = Some(i);
        }
        if dist >= radius {
            continue;
        }
        // 二次衰减：t=1 在圆心（1.5x），t=0 在半径边缘（1.0x）
        let t = (1.0 - dist / radius).max(0.0);
        scales[i] = 1.0 + (max_scale - 1.0) * t * t;
    }
    // 光标离所有图标都超出影响半径 → 视为未悬停（全部复位，避免 Dock 悬空）
    if nearest_d > radius {
        nearest = None;
    }
    (nearest, scales)
}

/// 侧边栏 Dock 放大（第二遍，全部栅栏真实几何就绪后调用）。
///
/// 只有光标**不在任何非侧边栏栅栏内**时才放大：否则 Dock 的影响半径会越过
/// 网格/列表并抢走它们的悬停焦点（Dock 放大与工具提示跟随最近图标）。
pub(crate) fn build_dock_magnify(rt: &mut Runtime, scene_fences: &mut [SceneFence]) {
    let Some((mx, my)) = rt.cursor else {
        return;
    };
    // 光标落在某个非侧边栏栅栏（且未淡出）内 → 本帧所有 Dock 都不放大
    let in_other = scene_fences.iter().enumerate().any(|(j, of)| {
        rt.desk.fences[j].appearance.layout != FenceLayout::Sidebar
            && of.alpha > 0.01
            && mx >= of.x
            && mx <= of.x + of.width
            && my >= of.y
            && my <= of.y + of.height
    });
    // 光标落在控制中心面板内 → 同样不放大（避免面板上方触发 Dock 工具提示）
    let in_console = rt.desk.console_open && {
        let (screen_w, screen_h) = primary_screen_size();
        let cp = console_geometry(
            &rt.desk,
            &rt.theme,
            rt.vw,
            rt.vh,
            1.0,
            rt.console_page,
            screen_w,
            screen_h,
        );
        mx >= cp.x && mx <= cp.x + cp.w && my >= cp.y && my <= cp.y + cp.h
    };
    // 拖动排序期间保持放大但禁用工具提示（避免 tooltip 反复触发 surface 重建）
    let cursor = if in_other || in_console {
        None
    } else {
        Some((mx, my))
    };
    for (i, sf) in scene_fences.iter_mut().enumerate() {
        let layout = rt.desk.fences[i].appearance.layout;
        if layout != FenceLayout::Sidebar || rt.desk.fences[i].appearance.hidden {
            continue;
        }
        let icon_size = rt.desk.fences[i].appearance.cell.icon() * rt.theme.scale;
        let gap = rt.desk.fences[i].appearance.gap * rt.theme.scale;
        let effect = rt.desk.fences[i].appearance.hover_effect;
        let (mut hovered, mut scales) = sidebar_magnify(
            &sf.icons,
            cursor,
            icon_size,
            sidebar_eff_gap(icon_size, gap),
        );
        if effect != HoverEffect::Scale {
            scales.fill(1.0);
        }
        if effect == HoverEffect::None {
            hovered = None;
        }
        for (ic, &sc) in sf.icons.iter_mut().zip(scales.iter()) {
            ic.scale = sc;
        }
        // 悬停目标跟随光标最近的图标（高亮/工具提示与放大一致）。
        // 仅当光标进入影响半径（hovered 为 Some）才覆盖 rt.hover，否则会把
        // 其他栅栏上的悬停一并清掉。
        sf.hover_icon = hovered;
        // 拖动排序期间抑制工具提示（避免反复出现/消失导致 surface 重建闪烁）
        if let Some(hi) = hovered {
            let model_idx = sf.icons.get(hi).map(|ic| ic.source_idx).unwrap_or(hi);
            rt.hover = Some((i, model_idx));
            if rt.sidebar_reorder.is_none()
                && let Some(icon) = sf.icons.get(hi)
            {
                let geom = SidebarGeom {
                    vw: rt.vw,
                    vh: rt.vh,
                    font_size: rt.theme.label.size,
                    scale: rt.theme.scale,
                    pos: rt.desk.fences[i].appearance.sidebar_pos,
                };
                sf.tooltip_rect = Some(sidebar_tooltip_rect(&geom, icon, &icon.label));
            }
        } else {
            sf.tooltip_rect = None;
        }
        // 侧边栏拖动排序状态传递给场景
        if let Some((fence_idx, icon_idx, cursor_x, cursor_y)) = rt.sidebar_reorder
            && fence_idx == i
        {
            sf.reorder_drag = Some(ReorderDrag {
                icon_idx,
                cursor_x,
                cursor_y,
            });
        }
    }
}

/// 估算文本物理宽度（委托 core 统一口径：CJK 按字号宽，ASCII 按 0.62 倍宽）。
pub(crate) fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    sylva_core::text::estimate_width(text, font_size)
}

/// 侧边栏工具提示所需的屏幕/主题几何（虚拟屏尺寸、字号、缩放、停靠边），
/// 供 `sidebar_tooltip_rect` 归组传参，避免长参数列表。
#[derive(Debug, Clone, Copy)]
pub(crate) struct SidebarGeom {
    pub vw: f32,
    pub vh: f32,
    pub font_size: f32,
    pub scale: f32,
    pub pos: SidebarPosition,
}

/// 侧边栏悬停工具提示矩形：完整名称放在放大后图标的旁侧，钳制到虚拟屏幕内。
///
/// 纵向 dock（左/右）放图标右侧/左侧、垂直居中对齐；横向 dock（上）放图标下方、
/// 水平居中对齐。偏移计入悬停放大半径，避免气泡压住放大后的图标。
pub(crate) fn sidebar_tooltip_rect(geom: &SidebarGeom, icon: &SceneIcon, label: &str) -> RectF {
    let s = geom.scale;
    let pad_x = 10.0 * s;
    let pad_y = 5.0 * s;
    let max_w = (geom.vw - 16.0 * s).max(60.0 * s);
    let w = (estimate_text_width(label, geom.font_size) + pad_x * 2.0 + 4.0 * s)
        .clamp(44.0 * s, max_w)
        .round();
    let h = (geom.font_size * 1.35 + pad_y * 2.0).round();
    let gap = 8.0 * s;
    let extra = icon.size * (icon.scale - 1.0).max(0.0) * 0.5;
    let (mut x, mut y) = match geom.pos {
        SidebarPosition::Left => {
            let y = icon.y + icon.size / 2.0 - h / 2.0;
            (icon.x + icon.size + extra + gap, y)
        }
        SidebarPosition::Right => {
            let y = icon.y + icon.size / 2.0 - h / 2.0;
            (icon.x - extra - gap - w, y)
        }
        SidebarPosition::Top => {
            let x = icon.x + icon.size / 2.0 - w / 2.0;
            (x, icon.y + icon.size + extra + gap)
        }
    };
    let margin = 6.0 * s;
    let max_x = (geom.vw - w - margin).max(margin);
    let max_y = (geom.vh - h - margin).max(margin);
    x = x.clamp(margin, max_x).round();
    y = y.clamp(margin, max_y).round();
    RectF { x, y, w, h }
}

/// 由场景几何生成命中模型：栅栏（标题移动把手 + 右下角缩放把手 + 整体区域）与
/// 图标（双击打开）。`fence`/`icon` 下标与 `desk.fences` / `icon_ids` 对应。
pub(crate) fn hit_model_from(theme: &Theme, scene: &Scene, desk: &Desk) -> HitModel {
    let mut fences = Vec::with_capacity(scene.fences.len());
    let mut icons = Vec::new();
    for (fi, f) in scene.fences.iter().enumerate() {
        // 桌面切换淡出中的栅栏不参与命中（区域随之收缩，点击穿透到桌面）
        if f.alpha <= 0.01 {
            continue;
        }
        let body = RectF {
            x: f.x,
            y: f.y,
            w: f.width,
            h: f.height,
        };
        // 标题带 = padding + 一格高（与绘制同源，收起后整块仍可拖动）
        let title_h = if f.show_title {
            (f.padding + f.header_h).min(f.height)
        } else {
            0.0
        };
        fences.push(FenceHit {
            body,
            title: RectF {
                x: f.x,
                y: f.y,
                w: f.width,
                h: title_h,
            },
            grip: RectF {
                x: f.x + f.width - GRIP_SIZE,
                y: f.y + f.height - GRIP_SIZE,
                w: GRIP_SIZE,
                h: GRIP_SIZE,
            },
            id: fi,
            tooltip: f.tooltip_rect,
            is_sidebar: f.layout == FenceLayout::Sidebar,
            show_title: f.show_title,
            accepts_drop: desk
                .fences
                .get(fi)
                .map(|f| !f.kind.is_read_only())
                .unwrap_or(true),
        });
        // 可视区（列头之下）：滚出可视区的图标不参与命中，避免误点。
        let view_top = f.content_top + f.list_cols.map(|c| c.header_h).unwrap_or(0.0);
        let view_bottom = view_top + f.scroll_view;
        for (ii, icon) in f.icons.iter().enumerate() {
            if icon.y + icon.size < view_top || icon.y > view_bottom {
                continue;
            }
            // 列表布局整行可点（图标 + 名称 + 详情列），双击/右键/悬停都对整行生效，
            // 不再只有那一小块图标有反应（列表栅栏「点了没反应」根因）。
            let rect = if f.layout == FenceLayout::List {
                let pad = f.content_left - f.x;
                let row_extent = icon.size.max(theme.label.size * 1.6) + theme.list_row_gap;
                RectF {
                    x: f.content_left,
                    y: icon.y,
                    w: (f.width - 2.0 * pad).max(1.0),
                    h: row_extent,
                }
            } else {
                RectF {
                    x: icon.x,
                    y: icon.y,
                    w: icon.size,
                    h: icon.size,
                }
            };
            icons.push(IconHit {
                rect,
                fence: fi,
                icon: if icon.overflow.is_some() {
                    ii
                } else {
                    icon.source_idx
                },
                overflow: icon.overflow.is_some(),
            });
        }
    }
    // 控制中心命中（与绘制几何同源，且所有滚动区控件严格裁剪在对应可视视口内）。
    let mut console = None;
    if let Some(c) = &scene.console {
        let body = RectF {
            x: c.x,
            y: c.y,
            w: c.width,
            h: c.height,
        };
        let zones = crate::console_ui::console_hit_zones(c);
        console = Some(ConsoleHit {
            rect: body,
            title: RectF {
                x: c.x,
                y: c.y,
                w: c.width,
                h: c.title_h,
            },
            zones,
        });
    }
    // 参考线并入窗口区域（只用于显示，不参与命中）：2px 宽的细条。
    let guides: Vec<RectF> = scene
        .guides
        .iter()
        .map(|g| {
            if g.vertical {
                RectF {
                    x: g.pos - 1.0,
                    y: g.from.min(g.to),
                    w: 2.0,
                    h: (g.to - g.from).abs(),
                }
            } else {
                RectF {
                    x: g.from.min(g.to),
                    y: g.pos - 1.0,
                    w: (g.to - g.from).abs(),
                    h: 2.0,
                }
            }
        })
        .collect();
    HitModel {
        fences,
        icons,
        console,
        // 内联编辑框浮于栅栏之上：overlay 据此把框内点击路由到 EditCaret（定位光标）
        edit_rect: scene.edit.as_ref().map(|e| e.rect),
        guides,
        toast: scene.toast.as_ref().map(|t| ToastHit {
            rect: t.rect,
            action: t.action,
        }),
        search: scene.search_bar.as_ref().map(|sb| sylva_render::SearchHit {
            panel: sb.panel_rect,
            rows: sb
                .results
                .iter()
                .map(|r| (r.fence, r.icon, r.rect))
                .collect(),
        }),
        lock_fences: desk.settings.lock_fences,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_fence(layout: FenceLayout) -> Fence {
        Fence {
            id: 1,
            title: Some("测试".into()),
            monitor_id: 0,
            bounds: Rect::default(),
            state: FenceState::Expanded,
            icon_ids: vec!["a".into(), "b".into(), "c".into()],
            appearance: FenceAppearance {
                layout,
                cell: sylva_core::model::CellSize::Medium,
                gap: 10.0,
                ..FenceAppearance::default()
            },
            kind: FenceKind::Manual,
            scroll: 0.0,
            storage_path: None,
            sidebar_collapsed: false,
            suppressed_paths: Vec::new(),
        }
    }

    /// 侧边栏内容超出 dock 高度时应产生可滚动范围，并把图标按 scroll 上移。
    #[test]
    fn sidebar_layout_exposes_scroll_range() {
        let mut desk = Desk::new(AppSettings::default());
        let icon_ids: Vec<String> = (0..20).map(|i| format!("i{i}")).collect();
        for id in &icon_ids {
            let mut ic = Icon::new(id.clone(), id.clone(), sylva_core::model::ItemKind::Doc);
            ic.path = Some(format!("C:\\tmp\\{id}.txt"));
            desk.icons.insert(id.clone(), ic);
        }
        let fence = Fence {
            id: 1,
            title: None,
            monitor_id: 0,
            bounds: Rect::new(0.0, 0.0, 120.0, 220.0),
            state: FenceState::Expanded,
            icon_ids,
            appearance: FenceAppearance {
                layout: FenceLayout::Sidebar,
                cell: sylva_core::model::CellSize::Small,
                gap: 4.0,
                ..FenceAppearance::default()
            },
            kind: FenceKind::Manual,
            scroll: 40.0,
            storage_path: None,
            sidebar_collapsed: false,
            suppressed_paths: Vec::new(),
        };
        let theme = Theme::default();
        let bitmap_ids = std::collections::HashMap::new();
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &bitmap_ids,
            None,
            &[],
            None,
            0,
            false,
        );
        assert!(scene.scroll_max > 0.0, "20 个图标应超出 220px dock");
        assert!(scene.scroll > 0.0, "scroll 应被保留并钳制在可滚动范围");
        assert!(scene.icons[0].y < fence.bounds.y + 20.0);
    }

    #[test]
    fn console_defaults_to_one_third_screen() {
        let desk = Desk::new(AppSettings::default());
        let theme = Theme::default();
        let r = console_geometry(
            &desk,
            &theme,
            1920.0,
            1080.0,
            1.0,
            ConsolePage::System,
            1920.0,
            1080.0,
        );
        assert!((r.w - 640.0).abs() < 1.0, "width = {}", r.w);
        assert!((r.h - 360.0).abs() < 1.0, "height = {}", r.h);
    }

    #[test]
    fn console_geometry_clamps_offscreen_position() {
        let mut desk = Desk::new(AppSettings::default());
        desk.console_pos = Some(Vec2 {
            x: 3200.0,
            y: 1800.0,
        });
        let theme = Theme::default();
        let r = console_geometry(
            &desk,
            &theme,
            1920.0,
            1080.0,
            1.0,
            ConsolePage::System,
            1920.0,
            1080.0,
        );
        assert!(r.x >= 0.0 && r.x + r.w <= 1920.0, "x={} w={}", r.x, r.w);
        assert!(r.y >= 0.0 && r.y + r.h <= 1080.0, "y={} h={}", r.y, r.h);
    }

    #[test]
    fn scroll_range_ignores_subpixel_rounding() {
        assert_eq!(scroll_range(108.0, 108.0), 0.0);
        // 0.3px 的舍入误差不应产生滚动条
        assert_eq!(scroll_range(108.2, 107.9), 0.0);
        // 真正放不下才可滚
        assert!((scroll_range(200.0, 108.0) - 92.0).abs() < 0.01);
    }

    #[test]
    fn fixed_rows_ignore_stale_height() {
        use sylva_core::model::CellSize;
        let desk = Desk::new(AppSettings::default());
        let theme = Theme::default();
        let mut fence = test_fence(FenceLayout::Grid);
        let (pad, show_title, show_labels, cell_size) = {
            let app = &mut fence.appearance;
            app.cell = CellSize::Medium;
            app.grid_cols = 3;
            app.grid_rows = 1;
            (app.padding, app.show_title, app.show_labels, app.cell)
        };
        // 旧指标时代写死的过高高度
        fence.bounds = Rect::new(0.0, 0.0, 240.0, 400.0);
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            false,
        );
        let cell = sylva_core::layout::cell_metrics(cell_size, show_labels, 1.0);
        let header =
            sylva_core::layout::header_height(cell.cell_h, theme.fence_title.size, pad, show_title);
        let expect = pad + header + cell.cell_h + pad;
        assert!(
            (scene.height - expect).abs() < 1.0,
            "固定行数时高度必须按行数派生（实际 {} 期望 {}）",
            scene.height,
            expect
        );
        assert_eq!(scene.scroll_max, 0.0);
    }

    #[test]
    fn manual_height_is_kept_without_fixed_rows() {
        use sylva_core::model::CellSize;
        let desk = Desk::new(AppSettings::default());
        let theme = Theme::default();
        let mut fence = test_fence(FenceLayout::Grid);
        {
            let app = &mut fence.appearance;
            app.cell = CellSize::Medium;
            app.grid_cols = 3;
            app.grid_rows = 0;
        }
        fence.bounds = Rect::new(0.0, 0.0, 240.0, 400.0);
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            false,
        );
        assert!((scene.height - 400.0).abs() < 1.0, "手动高度应保留");
    }

    #[test]
    fn fixed_rows_fence_has_no_fake_scrollbar() {
        use sylva_core::model::CellSize;
        let desk = Desk::new(AppSettings::default());
        let theme = Theme::default();
        let mut fence = test_fence(FenceLayout::Grid);
        let app = &mut fence.appearance;
        app.cell = CellSize::Medium;
        app.grid_cols = 3;
        app.grid_rows = 1;
        let cell = sylva_core::layout::cell_metrics(app.cell, app.show_labels, 1.0);
        let pad = app.padding;
        let header = sylva_core::layout::header_height(
            cell.cell_h,
            theme.fence_title.size,
            pad,
            app.show_title,
        );
        // resize_fence_to_grid 现在向上取整：高度刚好一行，不应有滚动范围
        fence.bounds = Rect::new(0.0, 0.0, 240.0, (pad + header + cell.cell_h + pad).ceil());
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            false,
        );
        assert_eq!(scene.scroll_max, 0.0, "刚好放下一行时不应出现假滚动条");
    }

    #[test]
    fn fixed_columns_fill_fence_width() {
        use sylva_core::model::CellSize;
        let desk = Desk::new(AppSettings::default());
        let theme = Theme::default();
        let mut fence = test_fence(FenceLayout::Grid);
        {
            let app = &mut fence.appearance;
            app.cell = CellSize::Medium;
            app.grid_cols = 2;
        }
        fence.bounds = Rect::new(0.0, 0.0, 400.0, 300.0);
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            false,
        );
        // 两列铺满内容宽（400 - 2*12 = 376）→ 每格 188，右侧不留空白
        assert!(
            (scene.grid_cell_w - 188.0).abs() < 0.01,
            "cell_w={}",
            scene.grid_cell_w
        );
        let second = &scene.icons[1];
        let content_left = 12.0;
        assert!(
            (second.x + second.size / 2.0 - (content_left + 188.0 + 94.0)).abs() < 0.5,
            "第二个图标应位于第二格中心"
        );
    }

    #[test]
    fn overflow_tile_folds_extra_icons_and_expands() {
        use sylva_core::model::CellSize;
        let desk = Desk::new(AppSettings::default());
        let theme = Theme::default();
        let mut fence = test_fence(FenceLayout::Grid);
        fence.icon_ids = (0..5).map(|i| format!("i{i}")).collect();
        {
            let app = &mut fence.appearance;
            app.cell = CellSize::Medium;
            app.grid_cols = 3;
            app.grid_rows = 1;
        }
        fence.bounds = Rect::new(0.0, 0.0, 300.0, 0.0);
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            false,
        );
        assert_eq!(scene.icons.len(), 3, "1 行 3 列 = 2 个图标 + 1 个溢出格");
        let last = scene.icons.last().unwrap();
        let ov = last.overflow.as_ref().expect("最后一格应是溢出格");
        assert_eq!(ov.count, 3);
        assert_eq!(scene.scroll_max, 0.0, "折叠成溢出格后不再滚动");

        let expanded = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            true,
        );
        assert_eq!(expanded.icons.len(), 5, "展开后显示全部图标");
        assert!(expanded.icons.iter().all(|i| i.overflow.is_none()));
        assert!(expanded.scroll_max > 0.0, "展开后放不下才滚动");
    }

    #[test]
    fn overflow_wrap_mode_keeps_all_icons_scrollable() {
        use sylva_core::model::{CellSize, OverflowMode};
        let desk = Desk::new(AppSettings::default());
        let theme = Theme::default();
        let mut fence = test_fence(FenceLayout::Grid);
        fence.icon_ids = (0..5).map(|i| format!("i{i}")).collect();
        {
            let app = &mut fence.appearance;
            app.cell = CellSize::Medium;
            app.grid_cols = 3;
            app.grid_rows = 1;
            app.overflow = OverflowMode::Wrap;
        }
        fence.bounds = Rect::new(0.0, 0.0, 300.0, 0.0);
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            false,
        );
        assert_eq!(scene.icons.len(), 5, "换行模式不折叠，全部图标都在");
        assert!(scene.icons.iter().all(|i| i.overflow.is_none()));
        assert!(scene.scroll_max > 0.0, "放不下时靠滚动");
    }

    #[test]
    fn fixed_columns_compress_cells_instead_of_wrapping() {
        let desk = Desk::new(AppSettings::default());
        let mut fence = test_fence(FenceLayout::Grid);
        fence.appearance.cell = sylva_core::model::CellSize::Medium;
        fence.appearance.grid_cols = 3;
        // 宽度只够 3×72：档位格宽 80 放不下，但固定列数必须保持 3 列（压缩格宽）
        fence.bounds = Rect::new(0.0, 0.0, 240.0, 300.0);
        let theme = Theme::default();
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            false,
        );
        assert_eq!(scene.icons.len(), 3);
        let y0 = scene.icons[0].y;
        for ic in &scene.icons {
            assert!((ic.y - y0).abs() < 0.01, "固定列数时三个图标应在同一行");
        }
        assert!(
            scene.grid_cell_w < 80.0,
            "格宽应压缩到栅栏内（实际 {}）",
            scene.grid_cell_w
        );
    }

    #[test]
    fn auto_columns_keep_nominal_cell_width() {
        let desk = Desk::new(AppSettings::default());
        let mut fence = test_fence(FenceLayout::Grid);
        fence.appearance.cell = sylva_core::model::CellSize::Medium;
        fence.appearance.grid_cols = 0;
        fence.bounds = Rect::new(0.0, 0.0, 400.0, 300.0);
        let theme = Theme::default();
        let scene = layout_fence(
            &theme,
            &fence,
            &desk,
            &HashMap::new(),
            None,
            &[],
            None,
            0,
            false,
        );
        // 自动列数：格宽保持档位值（80），列数随宽度变化
        assert!((scene.grid_cell_w - 80.0).abs() < 0.01);
    }

    #[test]
    fn grid_icons_are_centered_in_columns() {
        let rows = vec![
            (
                "a".to_string(),
                1,
                String::new(),
                String::new(),
                String::new(),
            ),
            (
                "b".to_string(),
                2,
                String::new(),
                String::new(),
                String::new(),
            ),
        ];
        let cell = sylva_core::layout::cell_metrics(sylva_core::model::CellSize::Medium, true, 1.0);
        let icons = grid_icons(&rows, 2, cell.cell_w, &cell, 0.0, 10.0, 0.0);
        // 图标在 80px 宽格内水平居中：10 + (80-48)/2 = 26
        assert_eq!(icons[0].x, 26.0);
        assert_eq!(icons[1].x, 26.0 + 80.0);
        // 固定列数时格宽自适应：同样的两列，格宽窄于档位时图标仍居中
        let narrow = grid_icons(&rows, 2, 60.0, &cell, 0.0, 10.0, 0.0);
        assert_eq!(narrow[0].x, 10.0 + (60.0 - 48.0) / 2.0);
    }

    #[test]
    fn ensure_desktop_inbox_creates_missing_inbox() {
        let mut desk = Desk::new(AppSettings::default());
        assert!(ensure_desktop_inbox(
            &mut desk,
            Some(r"C:\Users\alice\Desktop")
        ));
        assert_eq!(desk.fences.len(), 1);
        assert_eq!(desk.fences[0].kind, FenceKind::DesktopInbox);
        assert_eq!(
            desk.fences[0].storage_path.as_deref(),
            Some(r"C:\Users\alice\Desktop")
        );
    }

    #[test]
    fn ensure_desktop_inbox_promotes_desktop_and_demotes_duplicates() {
        let mut desk = Desk::new(AppSettings::default());
        let mut portal = test_fence(FenceLayout::Grid);
        portal.id = 1;
        portal.kind = FenceKind::FolderPortal;
        portal.storage_path = Some(r"C:\Users\alice\Desktop".into());
        desk.fences.push(portal);
        let mut manual = test_fence(FenceLayout::Grid);
        manual.id = 2;
        desk.fences.push(manual);

        assert!(ensure_desktop_inbox(
            &mut desk,
            Some(r"C:\Users\Alice\Desktop")
        ));
        assert_eq!(desk.fences[0].kind, FenceKind::DesktopInbox);
        assert_eq!(desk.fences[1].kind, FenceKind::Manual);

        desk.fences[1].kind = FenceKind::DesktopInbox;
        assert!(ensure_desktop_inbox(&mut desk, None));
        assert_eq!(desk.fences[0].kind, FenceKind::DesktopInbox);
        assert_eq!(desk.fences[1].kind, FenceKind::Manual);
    }

    /// 纵向 dock 被拖到任务栏以下 → 夹回工作区：下沿恰好贴住任务栏上沿。
    #[test]
    fn clamp_sidebar_work_rect_keeps_dock_above_taskbar() {
        // 工作区 = 全屏扣掉底部 120px 任务栏
        let wa = Rect::new(0.0, 0.0, 1920.0, 1560.0);
        let dock = Rect::new(0.0, 1580.0, 168.0, 472.0); // 底 2052 > wa.bottom
        let out = clamp_sidebar_work_rect(dock, wa, SidebarPosition::Left);
        assert_eq!(out.bottom(), wa.bottom());
        assert!(out.y >= wa.y);
    }

    /// 纵向 dock 高度超出工作区 → 收缩到工作区高并贴顶，不溢出。
    #[test]
    fn clamp_sidebar_work_rect_shrinks_oversized_dock() {
        let wa = Rect::new(0.0, 0.0, 1920.0, 1560.0);
        let dock = Rect::new(0.0, 0.0, 168.0, 3000.0);
        let out = clamp_sidebar_work_rect(dock, wa, SidebarPosition::Right);
        assert_eq!(out.h, wa.h);
        assert_eq!(out.y, wa.y);
        assert!(out.bottom() <= wa.bottom());
    }

    /// 横向 dock 右沿越出工作区 → 夹回工作区右缘，左边不越界。
    #[test]
    fn clamp_sidebar_work_rect_top_dock_horizontal() {
        let wa = Rect::new(0.0, 0.0, 1920.0, 1560.0);
        let dock = Rect::new(1800.0, 0.0, 400.0, 168.0); // 右 2200 > wa.right
        let out = clamp_sidebar_work_rect(dock, wa, SidebarPosition::Top);
        assert_eq!(out.right(), wa.right());
        assert!(out.x >= wa.x);
    }

    /// 已在工作区内的 dock 原样保留（不动）。
    #[test]
    fn clamp_sidebar_work_rect_untouched_when_inside() {
        let wa = Rect::new(0.0, 0.0, 1920.0, 1560.0);
        let dock = Rect::new(0.0, 400.0, 168.0, 472.0);
        assert_eq!(
            clamp_sidebar_work_rect(dock, wa, SidebarPosition::Left),
            dock
        );
    }

    /// 回归测试：带小数 inset 后 `(wa.x + wa.w) - wa.w` 可能因 f32 舍入小于 `wa.x`，
    /// `clamp_sidebar_work_rect` 不得因 `min > max` panic。
    #[test]
    fn clamp_sidebar_work_rect_inset_float_precision_never_panics() {
        let scale = 1.35_f32;
        let wa = Rect::new(0.0, 0.0, 2560.0, 1560.0).inset(12.0 * scale);
        let mut f = test_fence(FenceLayout::Sidebar);
        f.appearance.sidebar_pos = SidebarPosition::Top;
        f.icon_ids = (0..75).map(|i| format!("id_{i}")).collect();
        let dock = sidebar_dock_rect(scale, &f, &wa);
        let out = clamp_sidebar_work_rect(dock, wa, SidebarPosition::Top);
        assert!(out.x >= wa.x);
        assert!(out.y >= wa.y);
        assert!(out.w <= wa.w + 0.01);
    }

    /// 纵向 dock：宽 = 紧贴放大图标（1.5×图标 + 两侧 6 逻辑 px 呼吸边），
    /// 高随图标数自适应但不超过屏幕。
    #[test]
    fn sidebar_dock_rect_vertical_fits_within_screen() {
        // scale=2：icon=96, gap=20, eff_gap=68, pad=24；3 图标内容 = 3*96+2*68 = 424
        let f = test_fence(FenceLayout::Sidebar);
        let wa = Rect::new(0.0, 0.0, 3072.0, 1920.0);
        let r = sidebar_dock_rect(2.0, &f, &wa);
        assert_eq!(r.x, 0.0);
        assert_eq!(r.w, 168.0); // 96*1.5 + 6*2*2
        assert_eq!(r.h, 472.0); // 424 + 48
        assert_eq!(r.y, (1920.0 - 472.0) / 2.0);
        assert!(r.y >= 0.0 && r.y + r.h <= 1920.0);
    }

    /// 图标多到放不下时，高度被夹到屏幕高、顶部贴屏幕边缘（不会跑到屏幕外）。
    #[test]
    fn sidebar_dock_rect_clamps_full_height_for_many_icons() {
        let mut f = test_fence(FenceLayout::Sidebar);
        f.icon_ids = (0..29).map(|i| format!("icon{i}")).collect();
        let wa = Rect::new(0.0, 0.0, 1920.0, 1920.0);
        let r = sidebar_dock_rect(2.0, &f, &wa);
        assert_eq!(r.h, 1920.0);
        assert_eq!(r.y, 0.0);
        assert!(r.x + r.w <= 1920.0);
    }

    /// 右侧停靠：dock 贴屏幕右缘。
    #[test]
    fn sidebar_dock_rect_right_anchors_to_right_edge() {
        let mut f = test_fence(FenceLayout::Sidebar);
        f.appearance.sidebar_pos = SidebarPosition::Right;
        let wa = Rect::new(0.0, 0.0, 3072.0, 1920.0);
        let r = sidebar_dock_rect(2.0, &f, &wa);
        assert_eq!(r.x, 3072.0 - r.w);
        assert!(r.x >= 0.0);
    }

    /// 上侧停靠：横向 dock（厚度 = 紧贴放大图标、宽自适应），贴屏幕顶缘。
    #[test]
    fn sidebar_dock_rect_top_makes_horizontal_dock() {
        let mut f = test_fence(FenceLayout::Sidebar);
        f.appearance.sidebar_pos = SidebarPosition::Top;
        let wa = Rect::new(0.0, 0.0, 3072.0, 1920.0);
        let r = sidebar_dock_rect(2.0, &f, &wa);
        assert_eq!(r.h, 168.0); // 96*1.5 + 6*2*2
        assert_eq!(r.y, 0.0);
        assert_eq!(r.w, 472.0); // 424 + 48
        assert_eq!(r.x, (3072.0 - 472.0) / 2.0);
        assert!(r.x >= 0.0 && r.x + r.w <= 3072.0);
    }

    /// 空栅栏：至少留出一个可点击的最小 dock 尺寸。
    #[test]
    fn sidebar_dock_rect_empty_fence_keeps_min_size() {
        let mut f = test_fence(FenceLayout::Sidebar);
        f.icon_ids.clear();
        let wa = Rect::new(0.0, 0.0, 1920.0, 1920.0);
        let r = sidebar_dock_rect(2.0, &f, &wa);
        assert_eq!(r.h, 200.0); // clamp 下限 100*scale
        assert_eq!(r.w, 168.0); // 96*1.5 + 6*2*2
    }

    /// 有效间距：step = icon + eff_gap ≥ 1.5×icon，相邻两图标都放大到 1.5× 时不相叠。
    #[test]
    fn sidebar_eff_gap_prevents_magnified_overlap() {
        let icon = 48.0;
        let gap = 10.0;
        let eff = sidebar_eff_gap(icon, gap);
        assert_eq!(eff, gap + icon * 0.5);
        let step = icon + eff;
        assert!(step >= icon * 1.5, "step {step} 应 ≥ 1.5×图标");
        // 两图标都放大到 1.5× 时，相邻边缘应不相交（≥ 恰好贴合）
        assert!(step - icon * 1.5 >= -0.001);
    }

    fn test_icon(x: f32, y: f32, size: f32) -> SceneIcon {
        SceneIcon {
            label: String::new(),
            bitmap_id: 0,
            x,
            y,
            size,
            col_type: String::new(),
            col_modified: String::new(),
            col_size: String::new(),
            scale: 1.0,
            invalid: false,
            dragging: false,
            overflow: None,
            source_idx: 0,
        }
    }

    /// 光标不在任何图标附近：全部复位 1.0，无悬停。
    #[test]
    fn magnify_resets_when_cursor_far() {
        let icons = vec![test_icon(0.0, 0.0, 48.0), test_icon(0.0, 116.0, 48.0)];
        // 影响半径 = 4*(48+10)=232，中心约在 (24, 24)/(24, 140)
        let (hovered, scales) = sidebar_magnify(&icons, Some((24.0, 1000.0)), 48.0, 10.0);
        assert!(hovered.is_none());
        assert!(scales.iter().all(|&s| s == 1.0));
    }

    /// 光标在图标正中心：该图标 1.5x，最近 = 该图标。
    #[test]
    fn magnify_peak_at_icon_center() {
        let icons = vec![test_icon(0.0, 0.0, 48.0), test_icon(0.0, 116.0, 48.0)];
        let (hovered, scales) = sidebar_magnify(&icons, Some((24.0, 24.0)), 48.0, 10.0);
        assert_eq!(hovered, Some(0));
        assert!((scales[0] - 1.5).abs() < 0.001);
        assert!(scales[1] > 1.0 && scales[1] < 1.5);
    }

    /// 在两个图标中点：两个图标缩放相等（连续过渡不跳档），最近 = 先遇到的。
    #[test]
    fn magnify_is_continuous_between_icons() {
        let icons = vec![test_icon(0.0, 0.0, 48.0), test_icon(0.0, 116.0, 48.0)];
        // 中点 y=58（图标中心 24 与 140 的中点）
        let (hovered, scales) = sidebar_magnify(&icons, Some((24.0, 82.0)), 48.0, 10.0);
        assert_eq!(hovered, Some(0)); // 距离相等时保持先遇到的
        assert!((scales[0] - scales[1]).abs() < 0.001);
        assert!(scales[0] > 1.0);
    }

    /// 越靠近图标中心缩放越大（单调）；靠近中心一侧的图标更大。
    #[test]
    fn magnify_monotonic_toward_center() {
        let icons = vec![test_icon(0.0, 0.0, 48.0), test_icon(0.0, 116.0, 48.0)];
        let center = (24.0, 24.0);
        let (_, s_at_center) = sidebar_magnify(&icons, Some(center), 48.0, 10.0);
        let (_, s_mid) = sidebar_magnify(&icons, Some((24.0, 60.0)), 48.0, 10.0);
        // 中心图标在自身中心处比靠近中点时更大
        assert!(s_at_center[0] > s_mid[0]);
        // 靠近中点时第二个图标开始被带起来
        assert!(s_mid[1] > 1.0);
    }

    #[test]
    fn grid_auto_width_adapts_to_item_count_and_fixed_cols() {
        use sylva_core::model::CellSize;
        let w_empty = grid_auto_width_for(CellSize::Medium, true, 12.0, 0, 0, 1.0, 1600.0);
        assert!((w_empty - (4.0 * 80.0 + 24.0)).abs() < 0.01);

        let w_small = grid_auto_width_for(CellSize::Medium, true, 12.0, 0, 3, 1.0, 1600.0);
        assert!((w_small - (2.0 * 80.0 + 24.0)).abs() < 0.01);

        let w_many = grid_auto_width_for(CellSize::Medium, true, 12.0, 0, 30, 1.0, 1600.0);
        assert!((w_many - (5.0 * 80.0 + 24.0)).abs() < 0.01);

        let w_fixed = grid_auto_width_for(CellSize::Medium, true, 12.0, 3, 20, 1.0, 1600.0);
        assert!((w_fixed - (3.0 * 80.0 + 24.0)).abs() < 0.01);

        let w_clamped = grid_auto_width_for(CellSize::Large, true, 12.0, 8, 20, 1.0, 400.0);
        assert!((w_clamped - 400.0).abs() < 0.01);
    }
}
