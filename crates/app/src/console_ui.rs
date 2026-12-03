//! 控制中心布局与命中模型：动态流式卡片排版 + 严格视口裁剪命中。
//!
//! 彻底解决旧版硬编码 `660px` 高度导致的：
//! - 列表/侧边栏 270px 空白黑洞与底部按钮裁切；
//! - 系统页无滚动直接溢出面板；
//! - 滚出视口的隐藏按钮劫持标题栏/删除按钮点击；
//! - 窄屏下 8×8 网格与色板横向溢出。

use sylva_core::commands::SortBy;
use sylva_core::config::ThemeMode;
use sylva_core::model::{
    CellSize, FenceKind, FenceLayout, FenceStyle, HoverEffect, IconShape, OverflowMode,
    SidebarPosition,
};
use sylva_render::{
    ConsolePage, ConsoleZone, RectF, SceneConsole, SceneFenceDetail, SceneFenceRow,
    SceneRecoveryView, SceneSnapshotRow, SceneSystemView,
};

use crate::scene::{console_geometry, primary_screen_size};
use crate::*;

/// 矩形交集（用于将滚动区控件严格裁剪在可视视口内，防止滚出控件劫持点击）。
pub(crate) fn intersect_rect(a: RectF, b: RectF) -> Option<RectF> {
    if a.w <= 0.5 || a.h <= 0.5 || b.w <= 0.5 || b.h <= 0.5 {
        return None;
    }
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = (a.x + a.w).min(b.x + b.w);
    let y2 = (a.y + a.h).min(b.y + b.h);
    if x2 > x1 + 0.5 && y2 > y1 + 0.5 {
        Some(RectF {
            x: x1,
            y: y1,
            w: x2 - x1,
            h: y2 - y1,
        })
    } else {
        None
    }
}

fn push_clipped(zones: &mut Vec<(ConsoleZone, RectF)>, view: RectF, zone: ConsoleZone, r: RectF) {
    if let Some(clipped) = intersect_rect(r, view) {
        zones.push((zone, clipped));
    }
}

/// 在水平区域内等分出 `n` 个带间距的按钮矩形。
fn split_row(x: f32, y: f32, total_w: f32, h: f32, n: usize, gap: f32) -> Vec<RectF> {
    if n == 0 {
        return Vec::new();
    }
    let w = ((total_w - gap * (n as f32 - 1.0)) / n as f32).max(24.0);
    (0..n)
        .map(|i| RectF {
            x: x + i as f32 * (w + gap),
            y,
            w,
            h,
        })
        .collect()
}

/// 构建新版控制中心场景（三页统一走流式布局 + 独立裁剪视口）。
pub(crate) fn build_console(rt: &Runtime, anim: &ConsoleAnim) -> SceneConsole {
    let desk = &rt.desk;
    let theme = &rt.theme;
    let s = theme.scale;
    let (screen_w, screen_h) = primary_screen_size();
    let panel = console_geometry(
        desk,
        theme,
        rt.vw,
        rt.vh,
        anim.panel,
        rt.console_page,
        screen_w,
        screen_h,
    );

    let title_h = 44.0 * s;
    let pad = 12.0 * s;
    let nav_w = (panel.w * 0.29).clamp(164.0 * s, 200.0 * s);
    let nav_x = panel.x + pad;
    let close_sz = 28.0 * s;
    let close = RectF {
        x: panel.x + panel.w - close_sz - 10.0 * s,
        y: panel.y + (title_h - close_sz) * 0.5,
        w: close_sz,
        h: close_sz,
    };

    // 左侧导航几何
    let nav_row_h = 34.0 * s;
    let nav_top = panel.y + title_h + 24.0 * s;
    let system_nav = RectF {
        x: nav_x,
        y: nav_top,
        w: nav_w,
        h: nav_row_h,
    };
    let recovery_nav = RectF {
        x: nav_x,
        y: system_nav.y + nav_row_h + 4.0 * s,
        w: nav_w,
        h: nav_row_h,
    };

    let add_h = 34.0 * s;
    let add_fence = RectF {
        x: nav_x,
        y: panel.y + panel.h - pad - add_h,
        w: nav_w,
        h: add_h,
    };

    let list_top = recovery_nav.y + nav_row_h + 26.0 * s;
    let list_bottom = (add_fence.y - 10.0 * s).max(list_top + nav_row_h);
    let list_h = (list_bottom - list_top).max(nav_row_h);
    let fence_row_h = 36.0 * s;
    let fence_n = desk.fences.len();
    let list_content_h = fence_n as f32 * fence_row_h;
    let fence_scroll_max = (list_content_h - list_h).max(0.0);
    let fence_scroll = rt.fence_scroll.clamp(0.0, fence_scroll_max);
    let fence_list_view = RectF {
        x: nav_x,
        y: list_top,
        w: nav_w,
        h: list_h,
    };

    let sel = rt.selected_fence.min(fence_n.saturating_sub(1));
    let eye_w = 24.0 * s;
    let eye_h = 22.0 * s;
    let fence_rows: Vec<SceneFenceRow> = desk
        .fences
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let row_r = RectF {
                x: nav_x,
                y: list_top + i as f32 * fence_row_h - fence_scroll,
                w: nav_w - if fence_scroll_max > 0.5 { 6.0 * s } else { 0.0 },
                h: fence_row_h - 2.0 * s,
            };
            let eye_btn = RectF {
                x: row_r.x + row_r.w - eye_w - 4.0 * s,
                y: row_r.y + (row_r.h - eye_h) * 0.5,
                w: eye_w,
                h: eye_h,
            };
            SceneFenceRow {
                rect: row_r,
                title: f.title.clone().unwrap_or_else(|| format!("栅栏 {}", i + 1)),
                selected: i == sel,
                kind: f.kind,
                item_count: f.icon_ids.len(),
                hidden: f.appearance.hidden,
                folded: f.state == FenceState::Folded,
                eye_btn,
            }
        })
        .collect();

    // 右侧统一裁剪视口（System / Recovery / Fence 三页共用）：左右对称 14*s 留白，
    // 仅在内容超出需要滚动条时再给右侧细滚动条预留 6*s 轨道，消除右侧多余空白带。
    let sep_x = panel.x + nav_w + 24.0 * s;
    let content_x = sep_x + 14.0 * s;
    let content_top = panel.y + title_h + 12.0 * s;
    let content_w = (panel.x + panel.w - 14.0 * s - content_x).max(200.0 * s);
    let content_h = (panel.y + panel.h - 12.0 * s - content_top).max(120.0 * s);
    let detail_view = RectF {
        x: content_x,
        y: content_top,
        w: content_w,
        h: content_h,
    };

    let (system_view, recovery_view, fence_detail, content_total_h) = match rt.console_page {
        ConsolePage::System => {
            let (sv, h) = build_system_view(rt, content_x, content_top, content_w, 0.0);
            let max_s = (h - content_h).max(0.0);
            let scroll = rt.detail_scroll.clamp(0.0, max_s);
            let (sv, h) = if max_s > 0.5 {
                let card_w = (content_w - 6.0 * s).max(180.0 * s);
                build_system_view(rt, content_x, content_top, card_w, scroll)
            } else {
                (sv, h)
            };
            (Some(sv), None, None, h)
        }
        ConsolePage::Recovery => {
            let (rv, h) = build_recovery_view(rt, content_x, content_top, content_w, 0.0);
            let max_s = (h - content_h).max(0.0);
            let scroll = rt.detail_scroll.clamp(0.0, max_s);
            let (rv, h) = if max_s > 0.5 {
                let card_w = (content_w - 6.0 * s).max(180.0 * s);
                build_recovery_view(rt, content_x, content_top, card_w, scroll)
            } else {
                (rv, h)
            };
            (None, Some(rv), None, h)
        }
        ConsolePage::Fence => {
            if fence_n > 0 {
                let (fd, h) =
                    build_fence_detail_view(rt, sel, content_x, content_top, content_w, 0.0);
                let max_s = (h - content_h).max(0.0);
                let scroll = rt.detail_scroll.clamp(0.0, max_s);
                let (fd, h) = if max_s > 0.5 {
                    let card_w = (content_w - 6.0 * s).max(180.0 * s);
                    build_fence_detail_view(rt, sel, content_x, content_top, card_w, scroll)
                } else {
                    (fd, h)
                };
                (None, None, Some(fd), h)
            } else {
                (None, None, None, 0.0)
            }
        }
    };

    let detail_scroll_max = (content_total_h - content_h).max(0.0);
    let detail_scroll = rt.detail_scroll.clamp(0.0, detail_scroll_max);
    let mode_txt = if desk.desktop_mode {
        "原始桌面"
    } else if rt.quick_hide {
        "已隐藏"
    } else {
        "栅栏模式"
    };
    let status_summary = format!("{mode_txt} · {fence_n} 个栅栏");

    SceneConsole {
        system_nav,
        recovery_nav,
        page: rt.console_page,
        selected_fence: sel,
        x: panel.x,
        y: panel.y,
        width: panel.w,
        height: panel.h,
        title_h,
        nav_w,
        status_summary,
        close,
        fence_gap: desk.settings.fence_gap,
        desktop_inset: desk.settings.desktop_inset,
        fence_rows,
        fence_list_view,
        fence_scroll,
        fence_scroll_max,
        add_fence,
        detail_view,
        detail_scroll,
        detail_scroll_max,
        system_view,
        recovery_view,
        fence_detail,
        fill_color: [
            theme.panel_bg.r,
            theme.panel_bg.g,
            theme.panel_bg.b,
            theme.panel_bg.a,
        ],
        border_color: [
            theme.panel_border.r,
            theme.panel_border.g,
            theme.panel_border.b,
            theme.panel_border.a,
        ],
        panel: anim.panel,
        hover_zone: if anim.panel >= 0.5 {
            rt.console_hover
        } else {
            None
        },
        desktop_mode: desk.desktop_mode,
        autostart: desk.settings.autostart,
        fence_overlap: desk.settings.allow_fence_overlap,
        lock_fences: desk.settings.lock_fences,
        double_click_hide: desk.settings.double_click_hide,
        show_system_icons: desk.settings.show_system_icons,
    }
}

fn build_system_view(
    rt: &Runtime,
    x: f32,
    top: f32,
    w: f32,
    scroll: f32,
) -> (SceneSystemView, f32) {
    let s = rt.theme.scale;
    let pad = 12.0 * s;
    let inner_x = x + pad;
    let inner_w = (w - 2.0 * pad).max(160.0 * s);
    let card_gap = 12.0 * s;
    let btn_h = 30.0 * s;
    let row_h = 32.0 * s;
    let mut y = top - scroll;

    // 卡片 1：工作模式与快捷操作
    let c1_top = y;
    let r1 = split_row(inner_x, c1_top + 32.0 * s, inner_w, btn_h, 2, 8.0 * s);
    let r2 = split_row(
        inner_x,
        c1_top + 32.0 * s + btn_h + 8.0 * s,
        inner_w,
        btn_h,
        3,
        8.0 * s,
    );
    let c1_h = 32.0 * s + btn_h * 2.0 + 8.0 * s + pad;
    let card_quick = RectF {
        x,
        y: c1_top,
        w,
        h: c1_h,
    };
    y += c1_h + card_gap;

    // 卡片 2：外观主题
    let c2_top = y;
    let t_btns = split_row(
        inner_x + 2.0 * s,
        c2_top + 34.0 * s,
        inner_w - 4.0 * s,
        28.0 * s,
        3,
        4.0 * s,
    );
    let c2_h = 34.0 * s + 28.0 * s + 14.0 * s;
    let card_theme = RectF {
        x,
        y: c2_top,
        w,
        h: c2_h,
    };
    y += c2_h + card_gap;

    // 卡片 3：桌面排布与系统
    let c3_top = y;
    let mut ry = c3_top + 30.0 * s;
    let sw_w = 38.0 * s;
    let sw_h = 20.0 * s;
    let make_row = |yy: f32| RectF {
        x: inner_x,
        y: yy,
        w: inner_w,
        h: row_h,
    };
    let autostart_row = make_row(ry);
    let autostart_toggle = RectF {
        x: inner_x + inner_w - sw_w - 4.0 * s,
        y: ry + (row_h - sw_h) * 0.5,
        w: sw_w,
        h: sw_h,
    };
    ry += row_h + 4.0 * s;

    let overlap_row = make_row(ry);
    let overlap_toggle = RectF {
        x: inner_x + inner_w - sw_w - 4.0 * s,
        y: ry + (row_h - sw_h) * 0.5,
        w: sw_w,
        h: sw_h,
    };
    ry += row_h + 4.0 * s;

    let lock_fences_row = make_row(ry);
    let lock_fences_toggle = RectF {
        x: inner_x + inner_w - sw_w - 4.0 * s,
        y: ry + (row_h - sw_h) * 0.5,
        w: sw_w,
        h: sw_h,
    };
    ry += row_h + 4.0 * s;

    let dblclick_hide_row = make_row(ry);
    let dblclick_hide_toggle = RectF {
        x: inner_x + inner_w - sw_w - 4.0 * s,
        y: ry + (row_h - sw_h) * 0.5,
        w: sw_w,
        h: sw_h,
    };
    ry += row_h + 4.0 * s;

    let sys_icons_row = make_row(ry);
    let sys_icons_toggle = RectF {
        x: inner_x + inner_w - sw_w - 4.0 * s,
        y: ry + (row_h - sw_h) * 0.5,
        w: sw_w,
        h: sw_h,
    };
    ry += row_h + 4.0 * s;

    let step = 26.0 * s;
    let gap_row = make_row(ry);
    let gap_plus = RectF {
        x: inner_x + inner_w - step - 4.0 * s,
        y: ry + (row_h - step) * 0.5,
        w: step,
        h: step,
    };
    let gap_minus = RectF {
        x: gap_plus.x - step - 6.0 * s,
        y: gap_plus.y,
        w: step,
        h: step,
    };
    ry += row_h + 4.0 * s;

    let inset_row = make_row(ry);
    let inset_plus = RectF {
        x: inner_x + inner_w - step - 4.0 * s,
        y: ry + (row_h - step) * 0.5,
        w: step,
        h: step,
    };
    let inset_minus = RectF {
        x: inset_plus.x - step - 6.0 * s,
        y: inset_plus.y,
        w: step,
        h: step,
    };
    ry += row_h + 10.0 * s;

    let reset_size_btn = RectF {
        x: inner_x,
        y: ry,
        w: inner_w,
        h: btn_h,
    };
    ry += btn_h + pad;
    let card_layout = RectF {
        x,
        y: c3_top,
        w,
        h: ry - c3_top,
    };
    y = ry + 6.0 * s;

    let total_h = (y + scroll - top).max(0.0);
    (
        SceneSystemView {
            card_quick,
            card_theme,
            card_layout,
            desktop_btn: r1[0],
            quick_hide_btn: r1[1],
            fold_all_btn: r2[0],
            expand_all_btn: r2[1],
            tidy_fences_btn: r2[2],
            theme_mode: rt.desk.settings.theme_mode,
            theme_system: t_btns[0],
            theme_dark: t_btns[1],
            theme_light: t_btns[2],
            autostart_row,
            autostart_toggle,
            overlap_row,
            overlap_toggle,
            lock_fences_row,
            lock_fences_toggle,
            dblclick_hide_row,
            dblclick_hide_toggle,
            sys_icons_row,
            sys_icons_toggle,
            gap_row,
            gap_minus,
            gap_plus,
            inset_row,
            inset_minus,
            inset_plus,
            reset_size_btn,
        },
        total_h,
    )
}

fn build_recovery_view(
    rt: &Runtime,
    x: f32,
    top: f32,
    w: f32,
    scroll: f32,
) -> (SceneRecoveryView, f32) {
    let s = rt.theme.scale;
    let pad = 12.0 * s;
    let inner_x = x + pad;
    let inner_w = (w - 2.0 * pad).max(160.0 * s);
    let card_gap = 12.0 * s;
    let mut y = top - scroll;

    // 卡片 1：撤销队列
    let c1_top = y;
    let undo_btn_w = 92.0 * s;
    let undo_btn = RectF {
        x: inner_x + inner_w - undo_btn_w,
        y: c1_top + 32.0 * s,
        w: undo_btn_w,
        h: 28.0 * s,
    };
    let card_undo = RectF {
        x,
        y: c1_top,
        w,
        h: 32.0 * s + 28.0 * s + pad,
    };
    y += card_undo.h + card_gap;

    // 卡片 2：布局快照（最近 10 份）
    let c2_top = y;
    let snap_btn_w = 92.0 * s;
    let create_snapshot_btn = RectF {
        x: inner_x + inner_w - snap_btn_w,
        y: c2_top + 6.0 * s,
        w: snap_btn_w,
        h: 24.0 * s,
    };
    let metas = crate::snapshot::list_recent(rt);
    let mut sy = c2_top + 36.0 * s;
    let mut snapshots = Vec::new();
    let row_h = 38.0 * s;
    for meta in metas.into_iter().take(10) {
        let row_r = RectF {
            x: inner_x,
            y: sy,
            w: inner_w,
            h: row_h,
        };
        let restore_btn = RectF {
            x: row_r.x + row_r.w - 58.0 * s - 6.0 * s,
            y: row_r.y + (row_h - 24.0 * s) * 0.5,
            w: 58.0 * s,
            h: 24.0 * s,
        };
        let time_text = sylva_shell::time::format_local(meta.created_at as i64);
        snapshots.push(SceneSnapshotRow {
            id: meta.id,
            reason: meta.reason,
            time_text,
            rect: row_r,
            restore_btn,
        });
        sy += row_h + 6.0 * s;
    }
    if snapshots.is_empty() {
        sy += 26.0 * s;
    }
    let card_snapshots = RectF {
        x,
        y: c2_top,
        w,
        h: (sy - c2_top) + 6.0 * s,
    };
    y += card_snapshots.h + card_gap;

    // 卡片 3：快捷键一览（全局热键可点击录制 + 栅栏内快捷键参考）
    let c3_top = y;
    let reset_hk_w = 72.0 * s;
    let reset_hotkeys_btn = RectF {
        x: inner_x + inner_w - reset_hk_w,
        y: c3_top + 6.0 * s,
        w: reset_hk_w,
        h: 24.0 * s,
    };
    let mut ky = c3_top + 34.0 * s;
    let hk_h = 28.0 * s;
    let mut hotkey_bindings = Vec::with_capacity(4);
    for (idx, action) in sylva_core::config::HotkeyAction::ALL
        .into_iter()
        .enumerate()
    {
        let hk_id = crate::hotkey_id_for(action);
        let keys = rt.desk.settings.hotkeys.spec(action).to_string();
        let row_rect = RectF {
            x: inner_x,
            y: ky,
            w: inner_w,
            h: hk_h,
        };
        let btn_w = 122.0 * s;
        let btn_h_hk = 22.0 * s;
        let btn_rect = RectF {
            x: row_rect.x + row_rect.w - btn_w,
            y: row_rect.y + (hk_h - btn_h_hk) * 0.5,
            w: btn_w,
            h: btn_h_hk,
        };
        hotkey_bindings.push(sylva_render::SceneHotkeyRow {
            action_idx: idx as u8,
            label: action.label().to_string(),
            keys,
            conflict: rt.hotkey_conflicts.contains(&hk_id),
            recording: rt.recording_hotkey == Some(action),
            row_rect,
            btn_rect,
        });
        ky += hk_h + 2.0 * s;
    }
    ky += 4.0 * s;
    let hk_items = [
        ("当前栅栏 / 全局即时搜索", "Ctrl+F"),
        ("撤销上一步移出 / 删除", "Ctrl+Z"),
        ("全选当前栅栏项目", "Ctrl+A"),
        ("复制 / 粘贴文件引用", "Ctrl+C / V"),
        ("方向键导航 / 打开选中项", "方向键 / Enter"),
        ("移除选中项引用", "Delete"),
        ("就地重命名项目", "F2"),
        ("关闭控制中心 / 搜索 / 展开", "Esc"),
    ];
    let mut hotkeys = Vec::with_capacity(hk_items.len());
    let ref_h = 24.0 * s;
    for (desc, keys) in hk_items {
        hotkeys.push((
            desc.to_string(),
            keys.to_string(),
            RectF {
                x: inner_x,
                y: ky,
                w: inner_w,
                h: ref_h,
            },
        ));
        ky += ref_h + 2.0 * s;
    }
    let card_hotkeys = RectF {
        x,
        y: c3_top,
        w,
        h: (ky - c3_top) + 8.0 * s,
    };
    y += card_hotkeys.h + card_gap;

    // 卡片 4：运行诊断与数据备份（数据目录 / 导出配置 / 导入配置）
    let c4_top = y;
    let diag_btns = split_row(inner_x, c4_top + 74.0 * s, inner_w, 28.0 * s, 3, 8.0 * s);
    let (open_data_dir_btn, export_config_btn, import_config_btn) =
        (diag_btns[0], diag_btns[1], diag_btns[2]);
    let card_diag = RectF {
        x,
        y: c4_top,
        w,
        h: 114.0 * s,
    };
    y += card_diag.h + 8.0 * s;

    let store_label = format!("存储引擎：{:?}（{}）", rt.store.kind(), rt.store.location());
    let degraded = unsafe { (*rt.overlay_ptr).is_degraded() };
    let takeover_label = if degraded {
        "桌面接管：降级悬浮窗模式（退出仍自动恢复桌面）".to_string()
    } else {
        "桌面接管：已嵌入 WorkerW / Progman 桌面层".to_string()
    };

    let total_h = (y + scroll - top).max(0.0);
    (
        SceneRecoveryView {
            card_undo,
            card_snapshots,
            card_hotkeys,
            card_diag,
            undo_count: rt.desk.undo.len(),
            undo_label: rt.desk.undo.entries.last().map(|e| e.label.clone()),
            undo_btn,
            create_snapshot_btn,
            snapshots,
            hotkey_bindings,
            reset_hotkeys_btn,
            hotkeys,
            store_label,
            takeover_label,
            open_data_dir_btn,
            export_config_btn,
            import_config_btn,
        },
        total_h,
    )
}

fn build_fence_detail_view(
    rt: &Runtime,
    sel: usize,
    x: f32,
    top: f32,
    w: f32,
    scroll: f32,
) -> (SceneFenceDetail, f32) {
    let s = rt.theme.scale;
    let f = &rt.desk.fences[sel];
    let app = &f.appearance;
    let pad = 12.0 * s;
    let inner_x = x + pad;
    let inner_w = (w - 2.0 * pad).max(180.0 * s);
    let label_w = 56.0 * s;
    let ctrl_x = inner_x + label_w;
    let ctrl_w = (inner_w - label_w).max(120.0 * s);
    let card_gap = 12.0 * s;
    let row_gap = 8.0 * s;
    let btn_h = 26.0 * s;
    let mut y = top - scroll;

    // 1. 顶部头卡
    let h_top = y;
    let hdr_btn_h = 26.0 * s;
    let rename_w = 58.0 * s;
    let hide_w = 48.0 * s;
    let fold_w = 48.0 * s;
    let rename_btn = RectF {
        x: inner_x + inner_w - rename_w,
        y: h_top + 10.0 * s,
        w: rename_w,
        h: hdr_btn_h,
    };
    let visibility_toggle = RectF {
        x: rename_btn.x - hide_w - 6.0 * s,
        y: rename_btn.y,
        w: hide_w,
        h: hdr_btn_h,
    };
    let can_fold = app.layout != FenceLayout::Sidebar && app.show_title;
    let fold_btn = if can_fold {
        RectF {
            x: visibility_toggle.x - fold_w - 6.0 * s,
            y: rename_btn.y,
            w: fold_w,
            h: hdr_btn_h,
        }
    } else {
        RectF::default()
    };
    let title_right = if can_fold {
        fold_btn.x - 8.0 * s
    } else {
        visibility_toggle.x - 8.0 * s
    };
    let title_rect = RectF {
        x: inner_x,
        y: h_top + 8.0 * s,
        w: (title_right - inner_x).max(60.0 * s),
        h: 28.0 * s,
    };
    let header_card = RectF {
        x,
        y: h_top,
        w,
        h: 66.0 * s,
    };
    y += header_card.h + card_gap;

    // 2a. 桌面收件箱过滤卡（仅 DesktopInbox 显示）
    let mut hide_classified_toggle = RectF::default();
    let hidden_classified_count = rt.desk.hidden_classified_count(sel);
    let inbox_card = if f.kind == FenceKind::DesktopInbox {
        let i_top = y;
        let sw_w = 38.0 * s;
        let sw_h = 20.0 * s;
        hide_classified_toggle = RectF {
            x: inner_x + inner_w - sw_w - 2.0 * s,
            y: i_top + 32.0 * s,
            w: sw_w,
            h: sw_h,
        };
        let ic = RectF {
            x,
            y: i_top,
            w,
            h: 78.0 * s,
        };
        y += ic.h + card_gap;
        Some(ic)
    } else {
        None
    };

    // 2b. 文件夹门户管理卡（仅 FolderPortal 显示）
    let mut open_portal_btn = RectF::default();
    let mut storage_btn = RectF::default();
    let mut detach_portal_btn = RectF::default();
    let portal_card = if f.kind == FenceKind::FolderPortal {
        let p_top = y;
        let btns = split_row(inner_x, p_top + 54.0 * s, inner_w, 28.0 * s, 3, 8.0 * s);
        open_portal_btn = btns[0];
        storage_btn = btns[1];
        detach_portal_btn = btns[2];
        let pc = RectF {
            x,
            y: p_top,
            w,
            h: 94.0 * s,
        };
        y += pc.h + card_gap;
        Some(pc)
    } else {
        None
    };

    // 3. 分组卡片 1：布局与排列（严格动态流式排版，只为适用控件分配高度！）
    let l_top = y;
    let mut ly = l_top + 32.0 * s;

    let lay_btns = split_row(ctrl_x + 2.0 * s, ly, ctrl_w - 4.0 * s, btn_h, 3, 4.0 * s);
    let (layout_grid, layout_list, layout_sidebar) = (lay_btns[0], lay_btns[1], lay_btns[2]);
    ly += btn_h + row_gap + 2.0 * s;

    let (size_s, size_m, size_l) = if app.layout != FenceLayout::List {
        let sz_btns = split_row(ctrl_x + 2.0 * s, ly, ctrl_w - 4.0 * s, btn_h, 3, 4.0 * s);
        ly += btn_h + row_gap + 2.0 * s;
        (sz_btns[0], sz_btns[1], sz_btns[2])
    } else {
        (RectF::default(), RectF::default(), RectF::default())
    };

    let (sidebar_left, sidebar_top, sidebar_right) = if app.layout == FenceLayout::Sidebar {
        let sp = split_row(ctrl_x + 2.0 * s, ly, ctrl_w - 4.0 * s, btn_h, 3, 4.0 * s);
        ly += btn_h + row_gap + 2.0 * s;
        (sp[0], sp[1], sp[2])
    } else {
        (RectF::default(), RectF::default(), RectF::default())
    };

    let (overflow_fold, overflow_wrap) = if app.layout == FenceLayout::Grid {
        let ov = split_row(ctrl_x + 2.0 * s, ly, ctrl_w - 4.0 * s, btn_h, 2, 4.0 * s);
        ly += btn_h + row_gap + 2.0 * s;
        (ov[0], ov[1])
    } else {
        (RectF::default(), RectF::default())
    };

    // 8×8 网格选择器：仅网格布局时出现，格边长按可用宽度自适应，绝不横向溢出！
    let mut grid_picker = RectF::default();
    let mut grid_picker_cell = 0.0;
    let mut grid_reset_auto = RectF::default();
    let mut grid_hint = None;
    if app.layout == FenceLayout::Grid {
        let side_reserve = 82.0 * s;
        let max_grid_w = (ctrl_w - side_reserve).max(128.0 * s);
        let cell_sz = (max_grid_w / 8.0).clamp(16.0 * s, 24.0 * s);
        let gp_w = cell_sz * 8.0;
        grid_picker_cell = cell_sz;
        grid_picker = RectF {
            x: ctrl_x,
            y: ly,
            w: gp_w,
            h: gp_w,
        };
        grid_reset_auto = RectF {
            x: grid_picker.x + gp_w + 10.0 * s,
            y: grid_picker.y + 32.0 * s,
            w: (ctrl_x + ctrl_w - (grid_picker.x + gp_w + 10.0 * s)).clamp(56.0 * s, 84.0 * s),
            h: 26.0 * s,
        };
        if app.grid_cols > 0 {
            let f_pad = app.padding * s;
            let inner_w = (f.bounds.w - 2.0 * f_pad).max(1.0);
            let cell_m = sylva_core::layout::cell_metrics(app.cell, app.show_labels, s);
            let min_w = (cell_m.icon + 8.0 * s).min(cell_m.cell_w);
            let max_cols = (inner_w / min_w).floor().max(1.0) as u32;
            if app.grid_cols > max_cols {
                grid_hint = Some(format!("受当前宽度限制：实际最多 {max_cols} 列"));
            }
        }
        ly += gp_w
            + if grid_hint.is_some() {
                24.0 * s
            } else {
                8.0 * s
            };
    }

    // 快捷排序（仅可写普通栅栏显示）
    let (sort_name, sort_kind, sort_time) = if !f.kind.is_read_only() {
        let sb = split_row(ctrl_x + 2.0 * s, ly, ctrl_w - 4.0 * s, btn_h, 3, 4.0 * s);
        ly += btn_h + row_gap;
        (sb[0], sb[1], sb[2])
    } else {
        (RectF::default(), RectF::default(), RectF::default())
    };

    // 折叠态悬停自动展开（非侧边栏且显示标题时可用）
    let auto_unfold_toggle = if app.layout != FenceLayout::Sidebar && app.show_title {
        let r = RectF {
            x: ctrl_x,
            y: ly,
            w: ctrl_w,
            h: btn_h + 2.0 * s,
        };
        ly += btn_h + row_gap + 2.0 * s;
        r
    } else {
        RectF::default()
    };

    let layout_card = RectF {
        x,
        y: l_top,
        w,
        h: (ly - l_top) + 6.0 * s,
    };
    y += layout_card.h + card_gap;

    // 4. 分组卡片 2：视觉与外观
    let a_top = y;
    let mut ay = a_top + 32.0 * s;

    let st_btns = split_row(ctrl_x + 2.0 * s, ay, ctrl_w - 4.0 * s, btn_h, 4, 4.0 * s);
    let (style_glass, style_outline, style_filled, style_blur) =
        (st_btns[0], st_btns[1], st_btns[2], st_btns[3]);
    ay += btn_h + row_gap + 4.0 * s;

    // 色调行（预设色块 + 自定义按钮合并同行；Blur 下自动隐藏）
    let mut tint_default = RectF::default();
    let mut tints = Vec::new();
    let mut custom_color = RectF::default();
    if app.bg_style != FenceStyle::Blur {
        let cust_w = 62.0 * s;
        let swatches_avail = (ctrl_w - cust_w - 8.0 * s).max(120.0 * s);
        let count = 1 + TINT_PRESETS.len();
        let sw_gap = 5.0 * s;
        let sw_sz = ((swatches_avail - sw_gap * (count as f32 - 1.0)) / count as f32)
            .clamp(13.0 * s, 18.0 * s);
        let sw_y = ay + (btn_h - sw_sz) * 0.5;
        tint_default = RectF {
            x: ctrl_x,
            y: sw_y,
            w: sw_sz,
            h: sw_sz,
        };
        for k in 0..TINT_PRESETS.len() {
            tints.push(RectF {
                x: ctrl_x + (k + 1) as f32 * (sw_sz + sw_gap),
                y: sw_y,
                w: sw_sz,
                h: sw_sz,
            });
        }
        custom_color = RectF {
            x: ctrl_x + ctrl_w - cust_w,
            y: ay,
            w: cust_w,
            h: btn_h,
        };
        ay += btn_h + row_gap + 2.0 * s;
    }

    // 透明度滑轨（仅 Glass / Filled 生效，避免 Outline / Blur 下出现无效滑块）
    let mut opacity_track = RectF::default();
    let mut opacity_steps = Vec::new();
    if matches!(app.bg_style, FenceStyle::Glass | FenceStyle::Filled) {
        let track_h = 6.0 * s;
        let track_w = (ctrl_w - 42.0 * s).max(100.0 * s);
        let track_y = ay + (btn_h - track_h) * 0.5;
        opacity_track = RectF {
            x: ctrl_x,
            y: track_y,
            w: track_w,
            h: track_h,
        };
        let step_w = track_w / 21.0;
        for k in 0..21usize {
            opacity_steps.push(RectF {
                x: ctrl_x + k as f32 * step_w,
                y: ay,
                w: step_w.max(1.0),
                h: btn_h,
            });
        }
        ay += btn_h + row_gap + 2.0 * s;
    }

    // 标题 / 图标名称拨动开关（非侧边栏显示）
    let (title_toggle, labels_toggle) = if app.layout != FenceLayout::Sidebar {
        let tg = split_row(ctrl_x, ay, ctrl_w, btn_h + 2.0 * s, 2, 10.0 * s);
        ay += btn_h + row_gap + 4.0 * s;
        (tg[0], tg[1])
    } else {
        (RectF::default(), RectF::default())
    };

    // 图标形状
    let sh_btns = split_row(ctrl_x + 2.0 * s, ay, ctrl_w - 4.0 * s, btn_h, 3, 4.0 * s);
    let (shape_square, shape_rounded, shape_circle) = (sh_btns[0], sh_btns[1], sh_btns[2]);
    ay += btn_h + row_gap + 2.0 * s;

    // 悬停效果
    let hv_btns = split_row(ctrl_x + 2.0 * s, ay, ctrl_w - 4.0 * s, btn_h, 3, 4.0 * s);
    let (hover_none, hover_highlight, hover_scale) = (hv_btns[0], hv_btns[1], hv_btns[2]);
    ay += btn_h + row_gap + 4.0 * s;

    // 样式一键同步到全部栅栏（多于 1 个栅栏时显示）
    let apply_all_style_btn = if rt.desk.fences.len() > 1 {
        let r = RectF {
            x: inner_x,
            y: ay,
            w: inner_w,
            h: 28.0 * s,
        };
        ay += 28.0 * s + row_gap;
        r
    } else {
        RectF::default()
    };

    let appearance_card = RectF {
        x,
        y: a_top,
        w,
        h: (ay - a_top) + 6.0 * s,
    };
    y += appearance_card.h + card_gap;

    // 5. 分组卡片 3：维护与危险区（需求 §7.2.7）
    let invalid_count = f
        .icon_ids
        .iter()
        .filter(|id| rt.desk.icons.get(*id).is_some_and(|ic| ic.invalid))
        .count();
    let d_top = y;
    let mut dy = d_top + 32.0 * s;
    let clean_invalid_btn = if !f.kind.is_read_only() && invalid_count > 0 {
        let r = RectF {
            x: inner_x,
            y: dy,
            w: inner_w,
            h: 28.0 * s,
        };
        dy += 28.0 * s + 8.0 * s;
        r
    } else {
        RectF::default()
    };

    let confirm_delete = rt.confirm_delete_fence == Some(f.id);
    let mut delete_btn = RectF::default();
    let mut delete_confirm_btn = RectF::default();
    let mut delete_cancel_btn = RectF::default();
    if f.kind == FenceKind::DesktopInbox {
        dy += 24.0 * s;
    } else if confirm_delete {
        let cw = 54.0 * s;
        let kw = 76.0 * s;
        delete_cancel_btn = RectF {
            x: inner_x + inner_w - cw,
            y: dy,
            w: cw,
            h: 28.0 * s,
        };
        delete_confirm_btn = RectF {
            x: delete_cancel_btn.x - kw - 6.0 * s,
            y: dy,
            w: kw,
            h: 28.0 * s,
        };
        dy += 28.0 * s;
    } else {
        let dw = 92.0 * s;
        delete_btn = RectF {
            x: inner_x + inner_w - dw,
            y: dy,
            w: dw,
            h: 28.0 * s,
        };
        dy += 28.0 * s;
    }
    let danger_card = RectF {
        x,
        y: d_top,
        w,
        h: (dy - d_top) + pad,
    };
    y += danger_card.h + 10.0 * s;

    let total_h = (y + scroll - top).max(0.0);
    let detail = SceneFenceDetail {
        rect: RectF {
            x,
            y: top - scroll,
            w,
            h: total_h,
        },
        title: f
            .title
            .clone()
            .unwrap_or_else(|| format!("栅栏 {}", sel + 1)),
        kind: f.kind,
        item_count: f.icon_ids.len(),
        invalid_count,
        storage_path: f.storage_path.clone(),
        portal_unavailable: rt.portal_unavailable.contains(&f.id),
        header_card,
        title_rect,
        inbox_card,
        hide_classified: app.hide_classified,
        hidden_classified_count,
        hide_classified_toggle,
        portal_card,
        layout_card,
        appearance_card,
        danger_card,
        rename_btn,
        fold_btn,
        visibility_toggle,
        folded: f.state == FenceState::Folded,
        hidden: app.hidden,
        open_portal_btn,
        storage_btn,
        detach_portal_btn,
        layout: app.layout,
        cell: app.cell,
        style: app.bg_style,
        tint: app.tint,
        sidebar_pos: app.sidebar_pos,
        show_title: app.show_title,
        show_labels: app.show_labels,
        overflow: app.overflow,
        grid_cols: app.grid_cols,
        grid_rows: app.grid_rows,
        fill_opacity: app.fill_opacity,
        icon_shape: app.icon_shape,
        hover_effect: app.hover_effect,
        auto_unfold: app.auto_unfold,
        layout_grid,
        layout_list,
        layout_sidebar,
        size_s,
        size_m,
        size_l,
        sidebar_left,
        sidebar_top,
        sidebar_right,
        overflow_fold,
        overflow_wrap,
        grid_picker,
        grid_picker_cell,
        grid_reset_auto,
        grid_hint,
        sort_name,
        sort_kind,
        sort_time,
        auto_unfold_toggle,
        style_glass,
        style_outline,
        style_filled,
        style_blur,
        tint_default,
        tints,
        custom_color,
        opacity_track,
        opacity_steps,
        title_toggle,
        labels_toggle,
        shape_square,
        shape_rounded,
        shape_circle,
        hover_none,
        hover_highlight,
        hover_scale,
        apply_all_style_btn,
        clean_invalid_btn,
        confirm_delete,
        delete_btn,
        delete_confirm_btn,
        delete_cancel_btn,
    };
    (detail, total_h)
}

/// 生成控制中心全部命中区域（所有可滚动区域控件严格裁剪到对应视口，绝不越界劫持点击）。
pub(crate) fn console_hit_zones(c: &SceneConsole) -> Vec<(ConsoleZone, RectF)> {
    let mut zones = Vec::new();
    if c.panel < 0.5 {
        return zones;
    }
    // 固定壳层控件（始终在视口之外，最先匹配）
    zones.push((ConsoleZone::Close, c.close));
    zones.push((ConsoleZone::NavSystem, c.system_nav));
    zones.push((ConsoleZone::NavRecovery, c.recovery_nav));
    zones.push((ConsoleZone::AddFence, c.add_fence));

    // 左侧可滚动栅栏列表（先压 eye_btn，再压整行，且全部严格裁剪到 fence_list_view）
    for (i, r) in c.fence_rows.iter().enumerate() {
        push_clipped(
            &mut zones,
            c.fence_list_view,
            ConsoleZone::FenceQuickHide(i),
            r.eye_btn,
        );
        push_clipped(
            &mut zones,
            c.fence_list_view,
            ConsoleZone::FenceSelect(i),
            r.rect,
        );
    }

    // 右侧统一可滚动内容区（全部严格裁剪到 c.detail_view）
    let view = c.detail_view;
    match c.page {
        ConsolePage::System => {
            if let Some(sv) = &c.system_view {
                push_clipped(&mut zones, view, ConsoleZone::DesktopToggle, sv.desktop_btn);
                push_clipped(&mut zones, view, ConsoleZone::QuickHide, sv.quick_hide_btn);
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FoldAllFences,
                    sv.fold_all_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ExpandAllFences,
                    sv.expand_all_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::TidyFences,
                    sv.tidy_fences_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ThemeMode(ThemeMode::System),
                    sv.theme_system,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ThemeMode(ThemeMode::Dark),
                    sv.theme_dark,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ThemeMode(ThemeMode::Light),
                    sv.theme_light,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ToggleAutostart,
                    sv.autostart_row,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ToggleFenceOverlap,
                    sv.overlap_row,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ToggleLockFences,
                    sv.lock_fences_row,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ToggleDoubleClickHide,
                    sv.dblclick_hide_row,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ToggleSystemIcons,
                    sv.sys_icons_row,
                );
                push_clipped(&mut zones, view, ConsoleZone::SettingGap(-1), sv.gap_minus);
                push_clipped(&mut zones, view, ConsoleZone::SettingGap(1), sv.gap_plus);
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::SettingInset(-1),
                    sv.inset_minus,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::SettingInset(1),
                    sv.inset_plus,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ResetConsoleSize,
                    sv.reset_size_btn,
                );
            }
        }
        ConsolePage::Recovery => {
            if let Some(rv) = &c.recovery_view {
                if rv.undo_count > 0 {
                    push_clipped(&mut zones, view, ConsoleZone::UndoLast, rv.undo_btn);
                }
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::CreateSnapshot,
                    rv.create_snapshot_btn,
                );
                for snap in &rv.snapshots {
                    push_clipped(
                        &mut zones,
                        view,
                        ConsoleZone::RestoreSnapshot(snap.id),
                        snap.restore_btn,
                    );
                }
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ResetHotkeys,
                    rv.reset_hotkeys_btn,
                );
                for hk in &rv.hotkey_bindings {
                    push_clipped(
                        &mut zones,
                        view,
                        ConsoleZone::RecordHotkey(hk.action_idx),
                        hk.btn_rect,
                    );
                }
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::OpenDataDir,
                    rv.open_data_dir_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ExportConfig,
                    rv.export_config_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ImportConfig,
                    rv.import_config_btn,
                );
            }
        }
        ConsolePage::Fence => {
            if let Some(d) = &c.fence_detail {
                push_clipped(&mut zones, view, ConsoleZone::RenameFence, d.rename_btn);
                push_clipped(&mut zones, view, ConsoleZone::ToggleFenceFold, d.fold_btn);
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceHidden(!d.hidden),
                    d.visibility_toggle,
                );
                if d.inbox_card.is_some() {
                    push_clipped(
                        &mut zones,
                        view,
                        ConsoleZone::FenceHideClassified(!d.hide_classified),
                        d.hide_classified_toggle,
                    );
                }
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::OpenPortalFolder,
                    d.open_portal_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ChangeStoragePath,
                    d.storage_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::DetachPortal,
                    d.detach_portal_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceLayout(FenceLayout::Grid),
                    d.layout_grid,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceLayout(FenceLayout::List),
                    d.layout_list,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceLayout(FenceLayout::Sidebar),
                    d.layout_sidebar,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceCellSize(CellSize::Small),
                    d.size_s,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceCellSize(CellSize::Medium),
                    d.size_m,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceCellSize(CellSize::Large),
                    d.size_l,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceSidebarPos(SidebarPosition::Left),
                    d.sidebar_left,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceSidebarPos(SidebarPosition::Top),
                    d.sidebar_top,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceSidebarPos(SidebarPosition::Right),
                    d.sidebar_right,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceOverflow(OverflowMode::Fold),
                    d.overflow_fold,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceOverflow(OverflowMode::Wrap),
                    d.overflow_wrap,
                );
                if d.grid_picker_cell > 0.0 {
                    for row in 0..8u32 {
                        for col in 0..8u32 {
                            push_clipped(
                                &mut zones,
                                view,
                                ConsoleZone::GridPicker(col + 1, row + 1),
                                RectF {
                                    x: d.grid_picker.x + col as f32 * d.grid_picker_cell,
                                    y: d.grid_picker.y + row as f32 * d.grid_picker_cell,
                                    w: d.grid_picker_cell,
                                    h: d.grid_picker_cell,
                                },
                            );
                        }
                    }
                    push_clipped(
                        &mut zones,
                        view,
                        ConsoleZone::GridResetAuto,
                        d.grid_reset_auto,
                    );
                }
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::SortFence(SortBy::Name),
                    d.sort_name,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::SortFence(SortBy::Kind),
                    d.sort_kind,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::SortFence(SortBy::ModifiedDesc),
                    d.sort_time,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceAutoUnfold(!d.auto_unfold),
                    d.auto_unfold_toggle,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceStyle(FenceStyle::Glass),
                    d.style_glass,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceStyle(FenceStyle::Outline),
                    d.style_outline,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceStyle(FenceStyle::Filled),
                    d.style_filled,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceStyle(FenceStyle::Blur),
                    d.style_blur,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceTint(None),
                    d.tint_default,
                );
                for (i, r) in d.tints.iter().enumerate() {
                    if let Some((_, rgb)) = TINT_PRESETS.get(i) {
                        push_clipped(&mut zones, view, ConsoleZone::FenceTint(Some(*rgb)), *r);
                    }
                }
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceCustomColor,
                    d.custom_color,
                );
                for (i, r) in d.opacity_steps.iter().enumerate() {
                    push_clipped(
                        &mut zones,
                        view,
                        ConsoleZone::FenceOpacity(i as f32 / 20.0),
                        *r,
                    );
                }
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceShowTitle(!d.show_title),
                    d.title_toggle,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceShowLabels(!d.show_labels),
                    d.labels_toggle,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceIconShape(IconShape::Square),
                    d.shape_square,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceIconShape(IconShape::Rounded),
                    d.shape_rounded,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceIconShape(IconShape::Circle),
                    d.shape_circle,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceHoverEffect(HoverEffect::None),
                    d.hover_none,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceHoverEffect(HoverEffect::Highlight),
                    d.hover_highlight,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::FenceHoverEffect(HoverEffect::Scale),
                    d.hover_scale,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ApplyAppearanceToAll,
                    d.apply_all_style_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::CleanInvalidRefs,
                    d.clean_invalid_btn,
                );
                push_clipped(&mut zones, view, ConsoleZone::RemoveFence, d.delete_btn);
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::ConfirmDeleteFence,
                    d.delete_confirm_btn,
                );
                push_clipped(
                    &mut zones,
                    view,
                    ConsoleZone::CancelDeleteFence,
                    d.delete_cancel_btn,
                );
            }
        }
    }
    zones
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersect_rect_drops_scrolled_out_controls() {
        let view = RectF {
            x: 200.0,
            y: 60.0,
            w: 360.0,
            h: 300.0,
        };
        let above = RectF {
            x: 210.0,
            y: 10.0,
            w: 100.0,
            h: 30.0,
        };
        let below = RectF {
            x: 210.0,
            y: 370.0,
            w: 100.0,
            h: 30.0,
        };
        let partial = RectF {
            x: 210.0,
            y: 345.0,
            w: 100.0,
            h: 30.0,
        };
        assert!(intersect_rect(above, view).is_none());
        assert!(intersect_rect(below, view).is_none());
        let clipped = intersect_rect(partial, view).expect("partial overlap should clip");
        assert_eq!(clipped.y, 345.0);
        assert_eq!(clipped.h, 15.0);
    }
}
