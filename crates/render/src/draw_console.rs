//! 控制中心（管理端）D2D 绘制模块：Windows 原生 Fluent 卡片风 + 深/浅色双主题。
//!
//! 全部色值均来自 `Theme` 语义 Token，零硬编码深色常量；
//! 全部滚动区均与可视视口严格裁剪并配悬停/常驻细滚动条。

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE, D2D1_LAYER_PARAMETERS, D2D1_ROUNDED_RECT,
    ID2D1RenderTarget, ID2D1SolidColorBrush,
};
use windows::core::Result;

use sylva_core::commands::SortBy;
use sylva_core::config::ThemeMode;
use sylva_core::model::{
    CellSize, FenceKind, FenceLayout, FenceStyle, HoverEffect, IconShape, OverflowMode,
    SidebarPosition,
};

use crate::draw::{TextFormats, color, draw_text, draw_text_centered};
use crate::overlay::{ConsoleZone, RectF};
use crate::scene::{
    ConsolePage, SceneConsole, SceneFenceDetail, SceneRecoveryView, SceneSystemView,
};
use crate::theme::{Color, Theme};

/// 预设色板（与 App 层 TINT_PRESETS 顺序一致）。
const TINT_COLORS: &[[f32; 3]] = &[
    [0.32, 0.55, 0.95],
    [0.30, 0.80, 0.85],
    [0.40, 0.75, 0.45],
    [0.95, 0.85, 0.40],
    [0.98, 0.62, 0.30],
    [0.92, 0.35, 0.35],
    [0.66, 0.45, 0.90],
    [0.92, 0.93, 0.96],
    [0.56, 0.58, 0.62],
];

fn rgba_c(c: Color) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

fn brush(target: &ID2D1RenderTarget, c: Color) -> Result<ID2D1SolidColorBrush> {
    unsafe { target.CreateSolidColorBrush(&c.to_d2d(), None) }
}

fn brush4(target: &ID2D1RenderTarget, c: [f32; 4]) -> Result<ID2D1SolidColorBrush> {
    unsafe { target.CreateSolidColorBrush(&color(c), None) }
}

fn d2d_rect(r: RectF) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.x + r.w,
        bottom: r.y + r.h,
    }
}

fn rr(r: RectF, rad: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: d2d_rect(r),
        radiusX: rad,
        radiusY: rad,
    }
}

fn non_empty(r: RectF) -> bool {
    r.w > 0.5 && r.h > 0.5
}

/// 绘制控制中心整体面板（带开合透明度图层 + 面板边界裁剪，消除动画溢出）。
pub(crate) fn draw_console(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    c: &SceneConsole,
    formats: &TextFormats,
) -> Result<()> {
    let a = c.panel.clamp(0.0, 1.0);
    if a <= 0.01 || c.width < 4.0 || c.height < 4.0 {
        return Ok(());
    }
    let bounds = D2D_RECT_F {
        left: c.x,
        top: c.y,
        right: c.x + c.width,
        bottom: c.y + c.height,
    };
    if a < 0.999 {
        let lp = D2D1_LAYER_PARAMETERS {
            contentBounds: bounds,
            opacity: a,
            ..Default::default()
        };
        unsafe { target.PushLayer(&lp, None) };
        let res = draw_console_inner(target, theme, c, formats);
        unsafe { target.PopLayer() };
        res
    } else {
        draw_console_inner(target, theme, c, formats)
    }
}

fn draw_console_inner(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    c: &SceneConsole,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let panel_rect = RectF {
        x: c.x,
        y: c.y,
        w: c.width,
        h: c.height,
    };
    let panel_rr = rr(panel_rect, 12.0 * s);

    // 1. 面板主底板 + 内高光/阴影 + 1px 精致外框
    let bg = brush(target, theme.panel_bg)?;
    let border = brush(target, theme.panel_border)?;
    unsafe {
        target.FillRoundedRectangle(&panel_rr, &bg);
    }

    // 裁剪全部子内容在面板矩形内（防止展开动画/窄窗溢出）
    unsafe { target.PushAxisAlignedClip(&d2d_rect(panel_rect), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };

    // 左侧导航栏底色区
    let sidebar_rect = RectF {
        x: c.x,
        y: c.y + c.title_h,
        w: c.nav_w + 24.0 * s,
        h: (c.height - c.title_h).max(0.0),
    };
    let sidebar_b = brush(target, theme.sidebar_bg)?;
    unsafe { target.FillRectangle(&d2d_rect(sidebar_rect), &sidebar_b) };

    // 顶部标题栏 + 底部细分隔线 + 侧栏右侧细分隔线
    let div_b = brush(target, theme.card_border)?;
    let sep_x = c.x + c.nav_w + 24.0 * s;
    unsafe {
        target.DrawLine(
            windows_numerics::Vector2 {
                X: c.x,
                Y: c.y + c.title_h,
            },
            windows_numerics::Vector2 {
                X: c.x + c.width,
                Y: c.y + c.title_h,
            },
            &div_b,
            1.0,
            None,
        );
        target.DrawLine(
            windows_numerics::Vector2 {
                X: sep_x,
                Y: c.y + c.title_h,
            },
            windows_numerics::Vector2 {
                X: sep_x,
                Y: c.y + c.height,
            },
            &div_b,
            1.0,
            None,
        );
    }

    // 2. 标题栏内容：品牌微标 + 标题 + 状态胶囊 + 关闭按钮
    draw_header_bar(target, theme, c, formats)?;

    // 3. 左侧导航栏：全局导航 + 栅栏列表（带类型图标/计数/悬停眼睛）+ 底部新建按钮
    draw_left_nav(target, theme, c, formats)?;

    // 4. 右侧统一可滚动卡片内容区
    if non_empty(c.detail_view) {
        unsafe {
            target.PushAxisAlignedClip(&d2d_rect(c.detail_view), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
        let res = match c.page {
            ConsolePage::System => {
                if let Some(sv) = &c.system_view {
                    draw_system_page(target, theme, c, sv, formats)
                } else {
                    Ok(())
                }
            }
            ConsolePage::Recovery => {
                if let Some(rv) = &c.recovery_view {
                    draw_recovery_page(target, theme, c, rv, formats)
                } else {
                    Ok(())
                }
            }
            ConsolePage::Fence => {
                if let Some(fd) = &c.fence_detail {
                    draw_fence_detail_page(target, theme, c, fd, formats)
                } else {
                    draw_empty_fence_placeholder(target, theme, c.detail_view, formats)
                }
            }
        };
        unsafe { target.PopAxisAlignedClip() };
        res?;

        if c.detail_scroll_max > 0.5 {
            draw_thin_scrollbar(
                target,
                theme,
                c.detail_view,
                c.detail_scroll,
                c.detail_scroll_max,
            )?;
        }
    }

    unsafe { target.PopAxisAlignedClip() };

    // 顶部高光、底部内阴影、外边框画在最上层
    let hi_b = brush(target, theme.highlight)?;
    let sh_b = brush(target, theme.shadow)?;
    let x1 = c.x + 14.0 * s;
    let x2 = c.x + c.width - 14.0 * s;
    if x2 > x1 {
        unsafe {
            target.DrawLine(
                windows_numerics::Vector2 {
                    X: x1,
                    Y: c.y + 1.5 * s,
                },
                windows_numerics::Vector2 {
                    X: x2,
                    Y: c.y + 1.5 * s,
                },
                &hi_b,
                1.0 * s,
                None,
            );
            target.DrawLine(
                windows_numerics::Vector2 {
                    X: x1,
                    Y: c.y + c.height - 1.5 * s,
                },
                windows_numerics::Vector2 {
                    X: x2,
                    Y: c.y + c.height - 1.5 * s,
                },
                &sh_b,
                2.0 * s,
                None,
            );
        }
    }
    unsafe { target.DrawRoundedRectangle(&panel_rr, &border, 1.0, None) };
    Ok(())
}

fn draw_header_bar(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    c: &SceneConsole,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    // 品牌强调圆点
    let dot_r = 4.5 * s;
    let dot = D2D1_ELLIPSE {
        point: windows_numerics::Vector2 {
            X: c.x + 18.0 * s,
            Y: c.y + c.title_h * 0.5,
        },
        radiusX: dot_r,
        radiusY: dot_r,
    };
    let acc_b = brush4(target, theme.accent)?;
    unsafe { target.FillEllipse(&dot, &acc_b) };

    let title_b = brush(target, theme.text_primary)?;
    let title_r = D2D_RECT_F {
        left: c.x + 30.0 * s,
        top: c.y + (c.title_h - theme.title.size * 1.4) * 0.5,
        right: c.x + 188.0 * s,
        bottom: c.y + c.title_h,
    };
    draw_text(
        target,
        "Sylva 控制中心",
        &formats.title_bold,
        title_r,
        &title_b,
    );

    // 右侧状态摘要（如 "栅栏模式 · 3 个栅栏"），按实际中英文字宽紧致贴合
    if !c.status_summary.is_empty() && c.close.x - (c.x + 195.0 * s) > 100.0 * s {
        let est_w = sylva_core::text::estimate_width(&c.status_summary, theme.detail_size);
        let pill_w = (est_w + 20.0 * s).min(c.close.x - (c.x + 200.0 * s));
        let pill_h = 22.0 * s;
        let pill_r = RectF {
            x: c.close.x - pill_w - 10.0 * s,
            y: c.y + (c.title_h - pill_h) * 0.5,
            w: pill_w,
            h: pill_h,
        };
        let pill_bg = brush(target, theme.control_bg)?;
        let pill_edge = brush(target, theme.card_border)?;
        let pill_fg = brush(target, theme.text_secondary)?;
        let prr = rr(pill_r, pill_h * 0.5);
        unsafe {
            target.FillRoundedRectangle(&prr, &pill_bg);
            target.DrawRoundedRectangle(&prr, &pill_edge, 1.0, None);
        }
        let tr = D2D_RECT_F {
            left: pill_r.x + 6.0 * s,
            top: pill_r.y + (pill_r.h - theme.detail_size * 1.35) * 0.5,
            right: pill_r.x + pill_r.w - 6.0 * s,
            bottom: pill_r.y + pill_r.h,
        };
        draw_text_centered(target, &c.status_summary, &formats.detail, tr, &pill_fg);
    }

    // 关闭按钮
    let close_hover = matches!(c.hover_zone, Some(ConsoleZone::Close));
    let close_bg = if close_hover {
        brush(target, theme.danger_soft)?
    } else {
        brush(target, theme.control_bg)?
    };
    let close_fg = if close_hover {
        brush(target, theme.danger)?
    } else {
        brush(target, theme.text_secondary)?
    };
    unsafe { target.FillRoundedRectangle(&rr(c.close, 7.0 * s), &close_bg) };
    let cr = D2D_RECT_F {
        left: c.close.x,
        top: c.close.y + (c.close.h - theme.label.size * 1.45) * 0.5,
        right: c.close.x + c.close.w,
        bottom: c.close.y + c.close.h,
    };
    draw_text_centered(target, "✕", &formats.label, cr, &close_fg);
    Ok(())
}

fn draw_left_nav(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    c: &SceneConsole,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let muted_b = brush(target, theme.text_muted)?;

    // 分组标题「全局」
    let g1 = D2D_RECT_F {
        left: c.system_nav.x + 6.0 * s,
        top: c.system_nav.y - 18.0 * s,
        right: c.system_nav.x + c.system_nav.w,
        bottom: c.system_nav.y,
    };
    draw_text(target, "全局", &formats.detail, g1, &muted_b);

    draw_nav_item(
        target,
        theme,
        c.system_nav,
        "系统与桌面",
        c.page == ConsolePage::System,
        matches!(c.hover_zone, Some(ConsoleZone::NavSystem)),
        NavGlyph::System,
        formats,
    )?;
    draw_nav_item(
        target,
        theme,
        c.recovery_nav,
        "恢复与快捷键",
        c.page == ConsolePage::Recovery,
        matches!(c.hover_zone, Some(ConsoleZone::NavRecovery)),
        NavGlyph::Recovery,
        formats,
    )?;

    // 分组标题「我的栅栏 (N)」
    let list_hdr = format!("我的栅栏 ({})", c.fence_rows.len());
    let g2 = D2D_RECT_F {
        left: c.fence_list_view.x + 6.0 * s,
        top: c.fence_list_view.y - 18.0 * s,
        right: c.fence_list_view.x + c.fence_list_view.w,
        bottom: c.fence_list_view.y,
    };
    draw_text(target, &list_hdr, &formats.detail, g2, &muted_b);

    // 可滚动栅栏列表
    if non_empty(c.fence_list_view) {
        unsafe {
            target.PushAxisAlignedClip(
                &d2d_rect(c.fence_list_view),
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            )
        };
        for (i, row) in c.fence_rows.iter().enumerate() {
            if row.rect.y + row.rect.h < c.fence_list_view.y
                || row.rect.y > c.fence_list_view.y + c.fence_list_view.h
            {
                continue;
            }
            let active = c.page == ConsolePage::Fence && row.selected;
            let row_hover = matches!(
                c.hover_zone,
                Some(ConsoleZone::FenceSelect(j)) | Some(ConsoleZone::FenceQuickHide(j)) if j == i
            );
            let eye_hover = matches!(c.hover_zone, Some(ConsoleZone::FenceQuickHide(j)) if j == i);
            draw_fence_nav_row(target, theme, row, active, row_hover, eye_hover, formats)?;
        }
        unsafe { target.PopAxisAlignedClip() };
        if c.fence_scroll_max > 0.5 {
            draw_thin_scrollbar(
                target,
                theme,
                c.fence_list_view,
                c.fence_scroll,
                c.fence_scroll_max,
            )?;
        }
    }

    // 底部主操作按钮「＋ 新建栅栏」
    let add_hover = matches!(c.hover_zone, Some(ConsoleZone::AddFence));
    let add_bg = if add_hover {
        brush4(target, theme.accent)?
    } else {
        brush(target, theme.accent_soft)?
    };
    let add_edge = brush4(
        target,
        [theme.accent[0], theme.accent[1], theme.accent[2], 0.50],
    )?;
    let add_fg = if add_hover {
        brush4(target, [1.0, 1.0, 1.0, 0.98])?
    } else {
        brush(target, theme.text_primary)?
    };
    unsafe {
        target.FillRoundedRectangle(&rr(c.add_fence, 8.0 * s), &add_bg);
        target.DrawRoundedRectangle(&rr(c.add_fence, 8.0 * s), &add_edge, 1.0, None);
    }
    let lr = D2D_RECT_F {
        left: c.add_fence.x,
        top: c.add_fence.y + (c.add_fence.h - theme.label.size * 1.45) * 0.5,
        right: c.add_fence.x + c.add_fence.w,
        bottom: c.add_fence.y + c.add_fence.h,
    };
    draw_text_centered(target, "＋ 新建栅栏", &formats.label, lr, &add_fg);
    Ok(())
}

#[derive(Clone, Copy)]
enum NavGlyph {
    System,
    Recovery,
}

#[allow(clippy::too_many_arguments)]
fn draw_nav_item(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    rect: RectF,
    label: &str,
    active: bool,
    hover: bool,
    glyph: NavGlyph,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    if active || hover {
        let fill = if active {
            theme.accent_soft
        } else {
            theme.control_hover
        };
        let b = brush(target, fill)?;
        unsafe { target.FillRoundedRectangle(&rr(rect, 7.0 * s), &b) };
    }
    if active {
        let bar = RectF {
            x: rect.x + 2.0 * s,
            y: rect.y + 7.0 * s,
            w: 3.0 * s,
            h: (rect.h - 14.0 * s).max(4.0 * s),
        };
        let ab = brush4(target, theme.accent)?;
        unsafe { target.FillRoundedRectangle(&rr(bar, 1.5 * s), &ab) };
    }
    let icon_color = if active {
        Color::rgba(theme.accent[0], theme.accent[1], theme.accent[2], 1.0)
    } else {
        theme.text_secondary
    };
    let ib = brush(target, icon_color)?;
    let ix = rect.x + 12.0 * s;
    let iy = rect.y + rect.h * 0.5;
    match glyph {
        NavGlyph::System => {
            // 简洁双滑块图标
            let r1 = RectF {
                x: ix,
                y: iy - 4.0 * s,
                w: 11.0 * s,
                h: 2.0 * s,
            };
            let r2 = RectF {
                x: ix,
                y: iy + 2.0 * s,
                w: 11.0 * s,
                h: 2.0 * s,
            };
            unsafe {
                target.FillRoundedRectangle(&rr(r1, 1.0 * s), &ib);
                target.FillRoundedRectangle(&rr(r2, 1.0 * s), &ib);
            }
        }
        NavGlyph::Recovery => {
            // 简洁时钟圆环图标
            let ell = D2D1_ELLIPSE {
                point: windows_numerics::Vector2 {
                    X: ix + 5.5 * s,
                    Y: iy,
                },
                radiusX: 5.0 * s,
                radiusY: 5.0 * s,
            };
            unsafe {
                target.DrawEllipse(&ell, &ib, 1.4 * s, None);
                target.DrawLine(
                    windows_numerics::Vector2 {
                        X: ix + 5.5 * s,
                        Y: iy,
                    },
                    windows_numerics::Vector2 {
                        X: ix + 5.5 * s,
                        Y: iy - 3.0 * s,
                    },
                    &ib,
                    1.3 * s,
                    None,
                );
                target.DrawLine(
                    windows_numerics::Vector2 {
                        X: ix + 5.5 * s,
                        Y: iy,
                    },
                    windows_numerics::Vector2 {
                        X: ix + 8.0 * s,
                        Y: iy + 1.0 * s,
                    },
                    &ib,
                    1.3 * s,
                    None,
                );
            }
        }
    }
    let fg = brush(
        target,
        if active {
            theme.text_primary
        } else {
            theme.text_secondary
        },
    )?;
    let lr = D2D_RECT_F {
        left: rect.x + 30.0 * s,
        top: rect.y + (rect.h - theme.label.size * 1.45) * 0.5,
        right: rect.x + rect.w - 8.0 * s,
        bottom: rect.y + rect.h,
    };
    draw_text(target, label, &formats.label, lr, &fg);
    Ok(())
}

fn draw_fence_nav_row(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    row: &crate::scene::SceneFenceRow,
    active: bool,
    row_hover: bool,
    eye_hover: bool,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    if active || row_hover {
        let fill = if active {
            theme.accent_soft
        } else {
            theme.control_hover
        };
        let b = brush(target, fill)?;
        unsafe { target.FillRoundedRectangle(&rr(row.rect, 7.0 * s), &b) };
    }
    if active {
        let bar = RectF {
            x: row.rect.x + 2.0 * s,
            y: row.rect.y + 7.0 * s,
            w: 3.0 * s,
            h: (row.rect.h - 14.0 * s).max(4.0 * s),
        };
        let ab = brush4(target, theme.accent)?;
        unsafe { target.FillRoundedRectangle(&rr(bar, 1.5 * s), &ab) };
    }
    // 左侧类型微图标（收件箱 / 门户 / 普通栅栏）
    let badge_color = match row.kind {
        FenceKind::DesktopInbox => {
            Color::rgba(theme.accent[0], theme.accent[1], theme.accent[2], 0.92)
        }
        FenceKind::FolderPortal => theme.warning,
        FenceKind::Manual => theme.text_secondary,
    };
    let bb = brush(target, badge_color)?;
    let ix = row.rect.x + 11.0 * s;
    let iy = row.rect.y + row.rect.h * 0.5;
    let box_r = RectF {
        x: ix,
        y: iy - 4.5 * s,
        w: 9.5 * s,
        h: 9.0 * s,
    };
    match row.kind {
        FenceKind::DesktopInbox => unsafe {
            target.DrawRoundedRectangle(&rr(box_r, 2.0 * s), &bb, 1.3 * s, None);
            target.DrawLine(
                windows_numerics::Vector2 {
                    X: box_r.x + 2.0 * s,
                    Y: iy + 1.0 * s,
                },
                windows_numerics::Vector2 {
                    X: box_r.x + box_r.w - 2.0 * s,
                    Y: iy + 1.0 * s,
                },
                &bb,
                1.3 * s,
                None,
            );
        },
        FenceKind::FolderPortal => unsafe {
            target.DrawRoundedRectangle(&rr(box_r, 3.0 * s), &bb, 1.3 * s, None);
            let dot = D2D1_ELLIPSE {
                point: windows_numerics::Vector2 {
                    X: ix + 4.75 * s,
                    Y: iy,
                },
                radiusX: 1.6 * s,
                radiusY: 1.6 * s,
            };
            target.FillEllipse(&dot, &bb);
        },
        FenceKind::Manual => unsafe {
            target.DrawRoundedRectangle(&rr(box_r, 2.0 * s), &bb, 1.2 * s, None);
        },
    }

    // 标题
    let fg_c = if row.hidden {
        theme.text_muted
    } else if active {
        theme.text_primary
    } else {
        theme.text_secondary
    };
    let fg = brush(target, fg_c)?;
    let right_limit = row.eye_btn.x - 4.0 * s;
    let lr = D2D_RECT_F {
        left: row.rect.x + 26.0 * s,
        top: row.rect.y + (row.rect.h - theme.label.size * 1.45) * 0.5,
        right: right_limit.max(row.rect.x + 40.0 * s),
        bottom: row.rect.y + row.rect.h,
    };
    draw_text(target, &row.title, &formats.label, lr, &fg);

    // 右侧：悬停或已隐藏时显示显隐快捷按钮，否则显示项目数量微标
    if row_hover || row.hidden {
        if eye_hover {
            let eb = brush(target, theme.control_active)?;
            unsafe { target.FillRoundedRectangle(&rr(row.eye_btn, 5.0 * s), &eb) };
        }
        let icon_txt = if row.hidden { "隐" } else { "显" };
        let ef = brush(
            target,
            if row.hidden {
                theme.warning
            } else {
                theme.text_secondary
            },
        )?;
        let er = D2D_RECT_F {
            left: row.eye_btn.x,
            top: row.eye_btn.y + (row.eye_btn.h - theme.detail_size * 1.4) * 0.5,
            right: row.eye_btn.x + row.eye_btn.w,
            bottom: row.eye_btn.y + row.eye_btn.h,
        };
        draw_text_centered(target, icon_txt, &formats.detail, er, &ef);
    } else {
        let cnt = format!("{}", row.item_count);
        let cf = brush(target, theme.text_muted)?;
        let cr = D2D_RECT_F {
            left: row.eye_btn.x,
            top: row.eye_btn.y + (row.eye_btn.h - theme.detail_size * 1.4) * 0.5,
            right: row.eye_btn.x + row.eye_btn.w,
            bottom: row.eye_btn.y + row.eye_btn.h,
        };
        draw_text_centered(target, &cnt, &formats.detail, cr, &cf);
    }
    Ok(())
}

// ============================================================================
// 系统与桌面页
// ============================================================================

fn draw_system_page(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    c: &SceneConsole,
    sv: &SceneSystemView,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;

    // 卡片 1：工作模式与快捷操作
    draw_section_card(target, theme, sv.card_quick, "工作模式与快捷操作", formats)?;
    draw_action_btn(
        target,
        theme,
        sv.desktop_btn,
        if c.desktop_mode {
            "回到栅栏桌面"
        } else {
            "切换到原始桌面"
        },
        c.desktop_mode,
        matches!(c.hover_zone, Some(ConsoleZone::DesktopToggle)),
        BtnTone::Primary,
        formats,
    )?;
    draw_action_btn(
        target,
        theme,
        sv.quick_hide_btn,
        "快速隐藏 (Ctrl+Shift+H)",
        false,
        matches!(c.hover_zone, Some(ConsoleZone::QuickHide)),
        BtnTone::Neutral,
        formats,
    )?;
    draw_action_btn(
        target,
        theme,
        sv.fold_all_btn,
        "全部折叠",
        false,
        matches!(c.hover_zone, Some(ConsoleZone::FoldAllFences)),
        BtnTone::Neutral,
        formats,
    )?;
    draw_action_btn(
        target,
        theme,
        sv.expand_all_btn,
        "全部展开",
        false,
        matches!(c.hover_zone, Some(ConsoleZone::ExpandAllFences)),
        BtnTone::Neutral,
        formats,
    )?;
    draw_action_btn(
        target,
        theme,
        sv.tidy_fences_btn,
        "智能一键整理",
        false,
        matches!(c.hover_zone, Some(ConsoleZone::TidyFences)),
        BtnTone::Neutral,
        formats,
    )?;

    // 卡片 2：外观主题
    draw_section_card(target, theme, sv.card_theme, "外观主题", formats)?;
    draw_seg_row(
        target,
        theme,
        &[
            (
                sv.theme_system,
                "跟随系统",
                sv.theme_mode == ThemeMode::System,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::ThemeMode(ThemeMode::System))
                ),
            ),
            (
                sv.theme_dark,
                "深色",
                sv.theme_mode == ThemeMode::Dark,
                matches!(c.hover_zone, Some(ConsoleZone::ThemeMode(ThemeMode::Dark))),
            ),
            (
                sv.theme_light,
                "浅色",
                sv.theme_mode == ThemeMode::Light,
                matches!(c.hover_zone, Some(ConsoleZone::ThemeMode(ThemeMode::Light))),
            ),
        ],
        formats,
    )?;

    // 卡片 3：桌面排布与系统
    draw_section_card(target, theme, sv.card_layout, "桌面排布与系统", formats)?;
    draw_toggle_row(
        target,
        theme,
        sv.autostart_row,
        "开机自动启动 Sylva",
        sv.autostart_toggle,
        c.autostart,
        matches!(c.hover_zone, Some(ConsoleZone::ToggleAutostart)),
        formats,
    )?;
    draw_toggle_row(
        target,
        theme,
        sv.overlap_row,
        "允许栅栏相互叠加",
        sv.overlap_toggle,
        c.fence_overlap,
        matches!(c.hover_zone, Some(ConsoleZone::ToggleFenceOverlap)),
        formats,
    )?;
    draw_toggle_row(
        target,
        theme,
        sv.lock_fences_row,
        "锁定栅栏布局（防误拖/误缩放）",
        sv.lock_fences_toggle,
        c.lock_fences,
        matches!(c.hover_zone, Some(ConsoleZone::ToggleLockFences)),
        formats,
    )?;
    draw_toggle_row(
        target,
        theme,
        sv.dblclick_hide_row,
        "双击桌面空白快速隐藏栅栏",
        sv.dblclick_hide_toggle,
        c.double_click_hide,
        matches!(c.hover_zone, Some(ConsoleZone::ToggleDoubleClickHide)),
        formats,
    )?;
    draw_toggle_row(
        target,
        theme,
        sv.sys_icons_row,
        "桌面收件箱显示「此电脑 / 回收站」",
        sv.sys_icons_toggle,
        c.show_system_icons,
        matches!(c.hover_zone, Some(ConsoleZone::ToggleSystemIcons)),
        formats,
    )?;
    draw_stepper_row(
        target,
        theme,
        sv.gap_row,
        "栅栏最小间距",
        &format!("{:.0} px", c.fence_gap),
        sv.gap_minus,
        sv.gap_plus,
        matches!(c.hover_zone, Some(ConsoleZone::SettingGap(d)) if d < 0),
        matches!(c.hover_zone, Some(ConsoleZone::SettingGap(d)) if d > 0),
        formats,
    )?;
    draw_stepper_row(
        target,
        theme,
        sv.inset_row,
        "桌面边缘安全留白",
        &format!("{:.0} px", c.desktop_inset),
        sv.inset_minus,
        sv.inset_plus,
        matches!(c.hover_zone, Some(ConsoleZone::SettingInset(d)) if d < 0),
        matches!(c.hover_zone, Some(ConsoleZone::SettingInset(d)) if d > 0),
        formats,
    )?;
    let _ = s;
    draw_action_btn(
        target,
        theme,
        sv.reset_size_btn,
        "重置控制中心尺寸与位置",
        false,
        matches!(c.hover_zone, Some(ConsoleZone::ResetConsoleSize)),
        BtnTone::Neutral,
        formats,
    )?;
    Ok(())
}

// ============================================================================
// 恢复与快捷键页
// ============================================================================

fn draw_recovery_page(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    c: &SceneConsole,
    rv: &SceneRecoveryView,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let prim_b = brush(target, theme.text_primary)?;
    let sec_b = brush(target, theme.text_secondary)?;
    let muted_b = brush(target, theme.text_muted)?;

    // 卡片 1：撤销队列
    draw_section_card(target, theme, rv.card_undo, "撤销队列", formats)?;
    let undo_desc = match &rv.undo_label {
        Some(lbl) => format!("可撤销 {} 步 · 最近：{}", rv.undo_count, lbl),
        None => "暂无可撤销操作（删除/移出引用后可随时撤销）".into(),
    };
    let u_rect = D2D_RECT_F {
        left: rv.card_undo.x + 12.0 * s,
        top: rv.undo_btn.y + (rv.undo_btn.h - theme.label.size * 1.45) * 0.5,
        right: rv.undo_btn.x - 10.0 * s,
        bottom: rv.undo_btn.y + rv.undo_btn.h,
    };
    draw_text(
        target,
        &undo_desc,
        &formats.label,
        u_rect,
        if rv.undo_count > 0 { &prim_b } else { &muted_b },
    );
    draw_action_btn(
        target,
        theme,
        rv.undo_btn,
        "撤销上一步",
        rv.undo_count > 0,
        matches!(c.hover_zone, Some(ConsoleZone::UndoLast)),
        if rv.undo_count > 0 {
            BtnTone::Primary
        } else {
            BtnTone::Disabled
        },
        formats,
    )?;

    // 卡片 2：布局快照（最近 10 份）
    draw_section_card(
        target,
        theme,
        rv.card_snapshots,
        "布局快照（最近 10 份）",
        formats,
    )?;
    draw_action_btn(
        target,
        theme,
        rv.create_snapshot_btn,
        "＋ 立即备份",
        false,
        matches!(c.hover_zone, Some(ConsoleZone::CreateSnapshot)),
        BtnTone::Primary,
        formats,
    )?;
    if rv.snapshots.is_empty() {
        let er = D2D_RECT_F {
            left: rv.card_snapshots.x + 12.0 * s,
            top: rv.card_snapshots.y + 38.0 * s,
            right: rv.card_snapshots.x + rv.card_snapshots.w - 12.0 * s,
            bottom: rv.card_snapshots.y + rv.card_snapshots.h - 10.0 * s,
        };
        draw_text(
            target,
            "暂无历史快照，批量变更或删栅栏前会自动生成备份",
            &formats.detail,
            er,
            &muted_b,
        );
    } else {
        for snap in &rv.snapshots {
            let row_bg = brush(target, theme.control_bg)?;
            unsafe { target.FillRoundedRectangle(&rr(snap.rect, 6.0 * s), &row_bg) };
            let title_r = D2D_RECT_F {
                left: snap.rect.x + 10.0 * s,
                top: snap.rect.y + 4.0 * s,
                right: snap.restore_btn.x - 8.0 * s,
                bottom: snap.rect.y + 20.0 * s,
            };
            draw_text(target, &snap.reason, &formats.label, title_r, &prim_b);
            let time_r = D2D_RECT_F {
                left: snap.rect.x + 10.0 * s,
                top: snap.rect.y + 20.0 * s,
                right: snap.restore_btn.x - 8.0 * s,
                bottom: snap.rect.y + snap.rect.h - 2.0 * s,
            };
            let meta_txt = format!("#{} · {}", snap.id, snap.time_text);
            draw_text(target, &meta_txt, &formats.detail, time_r, &muted_b);
            draw_action_btn(
                target,
                theme,
                snap.restore_btn,
                "恢复",
                false,
                matches!(c.hover_zone, Some(ConsoleZone::RestoreSnapshot(id)) if id == snap.id),
                BtnTone::Neutral,
                formats,
            )?;
        }
    }

    // 卡片 3：快捷键一览（可录制全局热键 + 栅栏内快捷键参考）
    draw_section_card(target, theme, rv.card_hotkeys, "全局与栅栏快捷键", formats)?;
    if non_empty(rv.reset_hotkeys_btn) {
        draw_action_btn(
            target,
            theme,
            rv.reset_hotkeys_btn,
            "恢复默认",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::ResetHotkeys)),
            BtnTone::Neutral,
            formats,
        )?;
    }
    let key_bg = brush(target, theme.control_bg)?;
    let key_edge = brush(target, theme.card_border)?;
    let rec_bg = brush(target, theme.accent_soft)?;
    let rec_edge = brush4(target, theme.accent)?;
    let err_b = brush(target, theme.danger)?;
    for hk in &rv.hotkey_bindings {
        let lr = D2D_RECT_F {
            left: hk.row_rect.x + 4.0 * s,
            top: hk.row_rect.y + (hk.row_rect.h - theme.label.size * 1.45) * 0.5,
            right: hk.btn_rect.x - 8.0 * s,
            bottom: hk.row_rect.y + hk.row_rect.h,
        };
        let label_txt = if hk.conflict {
            format!("{}（热键冲突）", hk.label)
        } else {
            hk.label.clone()
        };
        draw_text(
            target,
            &label_txt,
            &formats.label,
            lr,
            if hk.conflict { &err_b } else { &sec_b },
        );
        let hovered =
            matches!(c.hover_zone, Some(ConsoleZone::RecordHotkey(idx)) if idx == hk.action_idx);
        let bg = if hk.recording {
            &rec_bg
        } else if hovered {
            &brush(target, theme.control_hover)?
        } else {
            &key_bg
        };
        let edge = if hk.recording {
            &rec_edge
        } else if hk.conflict {
            &err_b
        } else {
            &key_edge
        };
        unsafe {
            target.FillRoundedRectangle(&rr(hk.btn_rect, 5.0 * s), bg);
            target.DrawRoundedRectangle(&rr(hk.btn_rect, 5.0 * s), edge, 1.0, None);
        }
        let kr = D2D_RECT_F {
            left: hk.btn_rect.x,
            top: hk.btn_rect.y + (hk.btn_rect.h - theme.detail_size * 1.4) * 0.5,
            right: hk.btn_rect.x + hk.btn_rect.w,
            bottom: hk.btn_rect.y + hk.btn_rect.h,
        };
        let cap_txt = if hk.recording {
            "请按组合键…"
        } else {
            hk.keys.as_str()
        };
        draw_text_centered(
            target,
            cap_txt,
            &formats.detail,
            kr,
            if hk.conflict { &err_b } else { &prim_b },
        );
    }
    for (desc, keys, row_r) in &rv.hotkeys {
        let lr = D2D_RECT_F {
            left: row_r.x + 4.0 * s,
            top: row_r.y + (row_r.h - theme.label.size * 1.45) * 0.5,
            right: row_r.x + row_r.w - 110.0 * s,
            bottom: row_r.y + row_r.h,
        };
        draw_text(target, desc, &formats.label, lr, &sec_b);
        let cap_w = (keys.len() as f32 * 7.2 * s + 16.0 * s).clamp(52.0 * s, 128.0 * s);
        let cap_h = 20.0 * s;
        let cap_r = RectF {
            x: row_r.x + row_r.w - cap_w,
            y: row_r.y + (row_r.h - cap_h) * 0.5,
            w: cap_w,
            h: cap_h,
        };
        unsafe {
            target.FillRoundedRectangle(&rr(cap_r, 5.0 * s), &key_bg);
            target.DrawRoundedRectangle(&rr(cap_r, 5.0 * s), &key_edge, 1.0, None);
        }
        let kr = D2D_RECT_F {
            left: cap_r.x,
            top: cap_r.y + (cap_r.h - theme.detail_size * 1.4) * 0.5,
            right: cap_r.x + cap_r.w,
            bottom: cap_r.y + cap_r.h,
        };
        draw_text_centered(target, keys, &formats.detail, kr, &prim_b);
    }

    // 卡片 4：运行诊断
    draw_section_card(target, theme, rv.card_diag, "运行诊断与数据目录", formats)?;
    let d1 = D2D_RECT_F {
        left: rv.card_diag.x + 12.0 * s,
        top: rv.card_diag.y + 34.0 * s,
        right: rv.open_data_dir_btn.x - 8.0 * s,
        bottom: rv.card_diag.y + 52.0 * s,
    };
    draw_text(target, &rv.store_label, &formats.detail, d1, &sec_b);
    let d2 = D2D_RECT_F {
        left: rv.card_diag.x + 12.0 * s,
        top: rv.card_diag.y + 52.0 * s,
        right: rv.open_data_dir_btn.x - 8.0 * s,
        bottom: rv.card_diag.y + 70.0 * s,
    };
    draw_text(target, &rv.takeover_label, &formats.detail, d2, &muted_b);
    draw_action_btn(
        target,
        theme,
        rv.open_data_dir_btn,
        "打开数据目录",
        false,
        matches!(c.hover_zone, Some(ConsoleZone::OpenDataDir)),
        BtnTone::Neutral,
        formats,
    )?;
    if non_empty(rv.export_config_btn) {
        draw_action_btn(
            target,
            theme,
            rv.export_config_btn,
            "导出配置…",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::ExportConfig)),
            BtnTone::Neutral,
            formats,
        )?;
    }
    if non_empty(rv.import_config_btn) {
        draw_action_btn(
            target,
            theme,
            rv.import_config_btn,
            "导入配置…",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::ImportConfig)),
            BtnTone::Neutral,
            formats,
        )?;
    }
    Ok(())
}

// ============================================================================
// 栅栏详情页（分组流式卡片：头卡 + 门户卡 + 布局卡 + 外观卡 + 维护/危险区）
// ============================================================================

fn draw_fence_detail_page(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    c: &SceneConsole,
    d: &SceneFenceDetail,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let prim_b = brush(target, theme.text_primary)?;
    let sec_b = brush(target, theme.text_secondary)?;
    let muted_b = brush(target, theme.text_muted)?;

    // 1. 顶部头卡：标题 + 类型胶囊 + 项目统计 + 快捷按钮（折叠/隐藏/重命名）
    draw_card_box(target, theme, d.header_card)?;
    let title_lr = D2D_RECT_F {
        left: d.title_rect.x,
        top: d.title_rect.y + (d.title_rect.h - theme.title.size * 1.4) * 0.5,
        right: d.title_rect.x + d.title_rect.w,
        bottom: d.title_rect.y + d.title_rect.h,
    };
    draw_text(target, &d.title, &formats.title_bold, title_lr, &prim_b);

    // 副行：类型胶囊 + 项目数 / 失效数
    let (kind_label, kind_bg, kind_fg) = match d.kind {
        FenceKind::Manual => ("普通栅栏", theme.control_bg, theme.text_secondary),
        FenceKind::DesktopInbox => (
            "桌面收件箱 · 只读",
            theme.accent_soft,
            Color::rgba(theme.accent[0], theme.accent[1], theme.accent[2], 1.0),
        ),
        FenceKind::FolderPortal => ("文件夹门户 · 只读", theme.warning_soft, theme.warning),
    };
    let badge_w = (kind_label.chars().count() as f32 * 10.5 * s + 14.0 * s).min(132.0 * s);
    let badge_r = RectF {
        x: d.header_card.x + 12.0 * s,
        y: d.header_card.y + 38.0 * s,
        w: badge_w,
        h: 20.0 * s,
    };
    draw_badge(
        target, theme, badge_r, kind_label, kind_bg, kind_fg, formats,
    )?;

    let stat_text = if d.invalid_count > 0 {
        format!("{} 项 · {} 项失效引用", d.item_count, d.invalid_count)
    } else if d.hidden_classified_count > 0 {
        format!(
            "{} 项可见 · 已隐藏 {} 项",
            d.item_count.saturating_sub(d.hidden_classified_count),
            d.hidden_classified_count
        )
    } else {
        format!("{} 项", d.item_count)
    };
    let stat_r = D2D_RECT_F {
        left: badge_r.x + badge_r.w + 8.0 * s,
        top: badge_r.y + (badge_r.h - theme.detail_size * 1.4) * 0.5,
        right: d.header_card.x + d.header_card.w - 12.0 * s,
        bottom: badge_r.y + badge_r.h,
    };
    let stat_b = if d.invalid_count > 0 {
        brush(target, theme.warning)?
    } else {
        brush(target, theme.text_muted)?
    };
    draw_text(target, &stat_text, &formats.detail, stat_r, &stat_b);

    // 头卡右上快捷按钮
    if non_empty(d.fold_btn) {
        draw_action_btn(
            target,
            theme,
            d.fold_btn,
            if d.folded { "展开" } else { "折叠" },
            d.folded,
            matches!(c.hover_zone, Some(ConsoleZone::ToggleFenceFold)),
            BtnTone::Neutral,
            formats,
        )?;
    }
    if non_empty(d.visibility_toggle) {
        draw_action_btn(
            target,
            theme,
            d.visibility_toggle,
            if d.hidden { "显示" } else { "隐藏" },
            d.hidden,
            matches!(c.hover_zone, Some(ConsoleZone::FenceHidden(_))),
            BtnTone::Neutral,
            formats,
        )?;
    }
    if non_empty(d.rename_btn) {
        draw_action_btn(
            target,
            theme,
            d.rename_btn,
            "重命名",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::RenameFence)),
            BtnTone::Neutral,
            formats,
        )?;
    }

    // 2a. 桌面收件箱过滤卡（仅 DesktopInbox 显示）
    if let Some(ic) = d.inbox_card {
        draw_section_card(target, theme, ic, "桌面收件箱过滤", formats)?;
        let title_r = D2D_RECT_F {
            left: ic.x + 12.0 * s,
            top: ic.y + 32.0 * s,
            right: d.hide_classified_toggle.x - 10.0 * s,
            bottom: ic.y + 52.0 * s,
        };
        draw_text(
            target,
            "隐藏其他栅栏已有项",
            &formats.label,
            title_r,
            &prim_b,
        );
        let sub_txt = if d.hide_classified {
            if d.hidden_classified_count > 0 {
                format!(
                    "已隐藏 {} 项已归类图标（移出其他栅栏后自动恢复显示）",
                    d.hidden_classified_count
                )
            } else {
                "已开启：拖入其他栅栏的桌面图标将自动在此隐藏".to_string()
            }
        } else {
            "关闭时显示全部桌面图标（拖出到其他栅栏仍保留副本）".to_string()
        };
        let sub_r = D2D_RECT_F {
            left: ic.x + 12.0 * s,
            top: ic.y + 52.0 * s,
            right: ic.x + ic.w - 12.0 * s,
            bottom: ic.y + 70.0 * s,
        };
        draw_text(target, &sub_txt, &formats.detail, sub_r, &sec_b);
        draw_toggle_pill(
            target,
            theme,
            d.hide_classified_toggle,
            d.hide_classified,
            matches!(c.hover_zone, Some(ConsoleZone::FenceHideClassified(_))),
        )?;
    }

    // 2b. 文件夹门户管理卡（仅 FolderPortal 显示）
    if let Some(pc) = d.portal_card {
        draw_section_card(target, theme, pc, "链接目录（只读镜像）", formats)?;
        let path_txt = d.storage_path.as_deref().unwrap_or("未绑定目录");
        let path_r = D2D_RECT_F {
            left: pc.x + 12.0 * s,
            top: pc.y + 32.0 * s,
            right: pc.x + pc.w - 12.0 * s,
            bottom: pc.y + 50.0 * s,
        };
        let warn_b = brush(target, theme.warning)?;
        draw_text(
            target,
            path_txt,
            &formats.detail,
            path_r,
            if d.portal_unavailable {
                &warn_b
            } else {
                &sec_b
            },
        );
        if d.portal_unavailable {
            let warn_r = RectF {
                x: pc.x + pc.w - 86.0 * s,
                y: pc.y + 8.0 * s,
                w: 74.0 * s,
                h: 18.0 * s,
            };
            draw_badge(
                target,
                theme,
                warn_r,
                "目录不可用",
                theme.warning_soft,
                theme.warning,
                formats,
            )?;
        }
        draw_action_btn(
            target,
            theme,
            d.open_portal_btn,
            "打开目录",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::OpenPortalFolder)),
            BtnTone::Neutral,
            formats,
        )?;
        draw_action_btn(
            target,
            theme,
            d.storage_btn,
            "更改目录…",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::ChangeStoragePath)),
            BtnTone::Neutral,
            formats,
        )?;
        draw_action_btn(
            target,
            theme,
            d.detach_portal_btn,
            "解除门户",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::DetachPortal)),
            BtnTone::Neutral,
            formats,
        )?;
    }

    // 3. 分组卡片 1：布局与排列
    draw_section_card(target, theme, d.layout_card, "布局与排列", formats)?;
    let lx = d.layout_card.x + 12.0 * s;
    let lw = 56.0 * s;

    draw_field_label(
        target,
        theme,
        lx,
        d.layout_grid.y,
        d.layout_grid.h,
        lw,
        "布局",
        formats,
    )?;
    draw_seg_row(
        target,
        theme,
        &[
            (
                d.layout_grid,
                "网格",
                d.layout == FenceLayout::Grid,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceLayout(FenceLayout::Grid))
                ),
            ),
            (
                d.layout_list,
                "列表",
                d.layout == FenceLayout::List,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceLayout(FenceLayout::List))
                ),
            ),
            (
                d.layout_sidebar,
                "侧边栏",
                d.layout == FenceLayout::Sidebar,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceLayout(FenceLayout::Sidebar))
                ),
            ),
        ],
        formats,
    )?;

    if non_empty(d.size_s) {
        draw_field_label(
            target,
            theme,
            lx,
            d.size_s.y,
            d.size_s.h,
            lw,
            "格尺寸",
            formats,
        )?;
        draw_seg_row(
            target,
            theme,
            &[
                (
                    d.size_s,
                    "小",
                    d.cell == CellSize::Small,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::FenceCellSize(CellSize::Small))
                    ),
                ),
                (
                    d.size_m,
                    "中",
                    d.cell == CellSize::Medium,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::FenceCellSize(CellSize::Medium))
                    ),
                ),
                (
                    d.size_l,
                    "大",
                    d.cell == CellSize::Large,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::FenceCellSize(CellSize::Large))
                    ),
                ),
            ],
            formats,
        )?;
    }

    if non_empty(d.sidebar_left) {
        draw_field_label(
            target,
            theme,
            lx,
            d.sidebar_left.y,
            d.sidebar_left.h,
            lw,
            "停靠边",
            formats,
        )?;
        draw_seg_row(
            target,
            theme,
            &[
                (
                    d.sidebar_left,
                    "左侧",
                    d.sidebar_pos == SidebarPosition::Left,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::FenceSidebarPos(SidebarPosition::Left))
                    ),
                ),
                (
                    d.sidebar_top,
                    "顶部",
                    d.sidebar_pos == SidebarPosition::Top,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::FenceSidebarPos(SidebarPosition::Top))
                    ),
                ),
                (
                    d.sidebar_right,
                    "右侧",
                    d.sidebar_pos == SidebarPosition::Right,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::FenceSidebarPos(SidebarPosition::Right))
                    ),
                ),
            ],
            formats,
        )?;
    }

    if non_empty(d.overflow_fold) {
        draw_field_label(
            target,
            theme,
            lx,
            d.overflow_fold.y,
            d.overflow_fold.h,
            lw,
            "溢出",
            formats,
        )?;
        draw_seg_row(
            target,
            theme,
            &[
                (
                    d.overflow_fold,
                    "九宫格折叠",
                    d.overflow == OverflowMode::Fold,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::FenceOverflow(OverflowMode::Fold))
                    ),
                ),
                (
                    d.overflow_wrap,
                    "换行滚动",
                    d.overflow == OverflowMode::Wrap,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::FenceOverflow(OverflowMode::Wrap))
                    ),
                ),
            ],
            formats,
        )?;
    }

    // 8×8 网格选择器（仅网格显示）：支持块级悬停预览 + 自动态显示 + 恢复自动按钮 + 钳制提示
    if d.grid_picker_cell > 0.0 && non_empty(d.grid_picker) {
        draw_field_label(
            target,
            theme,
            lx,
            d.grid_picker.y,
            26.0 * s,
            lw,
            "行列数",
            formats,
        )?;
        let hovered_cr = match c.hover_zone {
            Some(ConsoleZone::GridPicker(hc, hr)) => Some((hc, hr)),
            _ => None,
        };
        let is_auto = d.grid_cols == 0 && d.grid_rows == 0;
        let active_c = d.grid_cols.min(8);
        let active_r = d.grid_rows.min(8);
        let cell_sz = d.grid_picker_cell;
        let pad_g = 1.5 * s;
        let fill_sel = brush4(
            target,
            [theme.accent[0], theme.accent[1], theme.accent[2], 0.80],
        )?;
        let fill_hov = brush(target, theme.accent_soft)?;
        let fill_idle = brush(target, theme.control_bg)?;
        let edge_b = brush(target, theme.card_border)?;
        for row in 1..=8u32 {
            for col in 1..=8u32 {
                let cr = RectF {
                    x: d.grid_picker.x + (col - 1) as f32 * cell_sz + pad_g,
                    y: d.grid_picker.y + (row - 1) as f32 * cell_sz + pad_g,
                    w: (cell_sz - 2.0 * pad_g).max(4.0),
                    h: (cell_sz - 2.0 * pad_g).max(4.0),
                };
                let in_hover = hovered_cr.is_some_and(|(hc, hr)| col <= hc && row <= hr);
                let in_sel = !is_auto && col <= active_c && row <= active_r;
                let fb = if in_sel {
                    &fill_sel
                } else if in_hover {
                    &fill_hov
                } else {
                    &fill_idle
                };
                let cell_rr = rr(cr, 3.0 * s);
                unsafe {
                    target.FillRoundedRectangle(&cell_rr, fb);
                    target.DrawRoundedRectangle(&cell_rr, &edge_b, 0.8, None);
                }
            }
        }
        // 右侧说明文案与「恢复自动」按钮
        let dim_label = if let Some((hc, hr)) = hovered_cr {
            format!("{hc} × {hr}")
        } else if is_auto {
            "自动".to_string()
        } else {
            format!("{} × {}", active_c.max(1), active_r.max(1))
        };
        let dim_r = D2D_RECT_F {
            left: d.grid_picker.x + d.grid_picker.w + 10.0 * s,
            top: d.grid_picker.y + 4.0 * s,
            right: d.layout_card.x + d.layout_card.w - 10.0 * s,
            bottom: d.grid_picker.y + 26.0 * s,
        };
        draw_text(target, &dim_label, &formats.title_bold, dim_r, &prim_b);
        if non_empty(d.grid_reset_auto) {
            draw_action_btn(
                target,
                theme,
                d.grid_reset_auto,
                "恢复自动",
                is_auto,
                matches!(c.hover_zone, Some(ConsoleZone::GridResetAuto)),
                BtnTone::Neutral,
                formats,
            )?;
        }
        if let Some(hint) = &d.grid_hint {
            let warn_b = brush(target, theme.warning)?;
            let hr = D2D_RECT_F {
                left: d.grid_picker.x,
                top: d.grid_picker.y + d.grid_picker.h + 4.0 * s,
                right: d.layout_card.x + d.layout_card.w - 12.0 * s,
                bottom: d.grid_picker.y + d.grid_picker.h + 22.0 * s,
            };
            draw_text(target, hint, &formats.detail, hr, &warn_b);
        }
    }

    if non_empty(d.sort_name) {
        draw_field_label(
            target,
            theme,
            lx,
            d.sort_name.y,
            d.sort_name.h,
            lw,
            "排序",
            formats,
        )?;
        draw_seg_row(
            target,
            theme,
            &[
                (
                    d.sort_name,
                    "按名称",
                    false,
                    matches!(c.hover_zone, Some(ConsoleZone::SortFence(SortBy::Name))),
                ),
                (
                    d.sort_kind,
                    "按类型",
                    false,
                    matches!(c.hover_zone, Some(ConsoleZone::SortFence(SortBy::Kind))),
                ),
                (
                    d.sort_time,
                    "按时间",
                    false,
                    matches!(
                        c.hover_zone,
                        Some(ConsoleZone::SortFence(SortBy::ModifiedDesc))
                    ),
                ),
            ],
            formats,
        )?;
    }
    if non_empty(d.auto_unfold_toggle) {
        draw_field_label(
            target,
            theme,
            lx,
            d.auto_unfold_toggle.y,
            d.auto_unfold_toggle.h,
            lw,
            "折叠",
            formats,
        )?;
        draw_inline_toggle(
            target,
            theme,
            d.auto_unfold_toggle,
            "悬停标题自动展开",
            d.auto_unfold,
            matches!(c.hover_zone, Some(ConsoleZone::FenceAutoUnfold(_))),
            formats,
        )?;
    }

    // 4. 分组卡片 2：视觉与外观
    draw_section_card(target, theme, d.appearance_card, "视觉与外观", formats)?;
    draw_field_label(
        target,
        theme,
        lx,
        d.style_glass.y,
        d.style_glass.h,
        lw,
        "材质",
        formats,
    )?;
    draw_seg_row(
        target,
        theme,
        &[
            (
                d.style_glass,
                "玻璃",
                d.style == FenceStyle::Glass,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceStyle(FenceStyle::Glass))
                ),
            ),
            (
                d.style_outline,
                "描边",
                d.style == FenceStyle::Outline,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceStyle(FenceStyle::Outline))
                ),
            ),
            (
                d.style_filled,
                "纯色",
                d.style == FenceStyle::Filled,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceStyle(FenceStyle::Filled))
                ),
            ),
            (
                d.style_blur,
                "模糊",
                d.style == FenceStyle::Blur,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceStyle(FenceStyle::Blur))
                ),
            ),
        ],
        formats,
    )?;

    // 色调行（预设色块 + 自定义按钮合并同行；Blur 下隐藏）
    if non_empty(d.tint_default) {
        draw_field_label(
            target,
            theme,
            lx,
            d.tint_default.y - 3.0 * s,
            d.tint_default.h + 6.0 * s,
            lw,
            "色调",
            formats,
        )?;
        draw_tint_swatch(
            target,
            theme,
            d.tint_default,
            [theme.fence_bg.r, theme.fence_bg.g, theme.fence_bg.b],
            d.tint.is_none(),
            matches!(c.hover_zone, Some(ConsoleZone::FenceTint(None))),
        )?;
        let mut preset_matched = d.tint.is_none();
        for (idx, rect) in d.tints.iter().enumerate() {
            if let Some(&rgb) = TINT_COLORS.get(idx) {
                let active = d.tint.is_some_and(|t| {
                    (t[0] - rgb[0]).abs() < 0.02
                        && (t[1] - rgb[1]).abs() < 0.02
                        && (t[2] - rgb[2]).abs() < 0.02
                });
                if active {
                    preset_matched = true;
                }
                let hover = matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceTint(Some(ht)))
                        if (ht[0] - rgb[0]).abs() < 0.02
                            && (ht[1] - rgb[1]).abs() < 0.02
                            && (ht[2] - rgb[2]).abs() < 0.02
                );
                draw_tint_swatch(target, theme, *rect, rgb, active, hover)?;
            }
        }
        if non_empty(d.custom_color) {
            draw_action_btn(
                target,
                theme,
                d.custom_color,
                "自定义…",
                !preset_matched,
                matches!(c.hover_zone, Some(ConsoleZone::FenceCustomColor)),
                BtnTone::Neutral,
                formats,
            )?;
        }
    }

    // 填充不透明度滑轨（仅 Glass / Filled 显示）
    if non_empty(d.opacity_track) {
        draw_field_label(
            target,
            theme,
            lx,
            d.opacity_track.y - 8.0 * s,
            d.opacity_track.h + 16.0 * s,
            lw,
            "透明度",
            formats,
        )?;
        draw_slider(
            target,
            theme,
            d.opacity_track,
            d.fill_opacity.clamp(0.0, 1.0),
            matches!(c.hover_zone, Some(ConsoleZone::FenceOpacity(_))),
        )?;
        let pct = format!("{}%", (d.fill_opacity * 100.0).round() as u32);
        let pr = D2D_RECT_F {
            left: d.opacity_track.x + d.opacity_track.w + 10.0 * s,
            top: d.opacity_track.y - 6.0 * s,
            right: d.appearance_card.x + d.appearance_card.w - 10.0 * s,
            bottom: d.opacity_track.y + 14.0 * s,
        };
        draw_text(target, &pct, &formats.detail, pr, &sec_b);
    }

    // 标题与图标名称拨动开关（非侧边栏显示）
    if non_empty(d.title_toggle) {
        draw_field_label(
            target,
            theme,
            lx,
            d.title_toggle.y,
            d.title_toggle.h,
            lw,
            "标签",
            formats,
        )?;
        draw_inline_toggle(
            target,
            theme,
            d.title_toggle,
            "显示标题",
            d.show_title,
            matches!(c.hover_zone, Some(ConsoleZone::FenceShowTitle(_))),
            formats,
        )?;
        draw_inline_toggle(
            target,
            theme,
            d.labels_toggle,
            "图标名称",
            d.show_labels,
            matches!(c.hover_zone, Some(ConsoleZone::FenceShowLabels(_))),
            formats,
        )?;
    }

    // 图标形状
    draw_field_label(
        target,
        theme,
        lx,
        d.shape_square.y,
        d.shape_square.h,
        lw,
        "形状",
        formats,
    )?;
    draw_seg_row(
        target,
        theme,
        &[
            (
                d.shape_square,
                "方角",
                d.icon_shape == IconShape::Square,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceIconShape(IconShape::Square))
                ),
            ),
            (
                d.shape_rounded,
                "圆角",
                d.icon_shape == IconShape::Rounded,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceIconShape(IconShape::Rounded))
                ),
            ),
            (
                d.shape_circle,
                "圆形",
                d.icon_shape == IconShape::Circle,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceIconShape(IconShape::Circle))
                ),
            ),
        ],
        formats,
    )?;

    // 悬停效果
    draw_field_label(
        target,
        theme,
        lx,
        d.hover_none.y,
        d.hover_none.h,
        lw,
        "悬停",
        formats,
    )?;
    draw_seg_row(
        target,
        theme,
        &[
            (
                d.hover_none,
                "关闭",
                d.hover_effect == HoverEffect::None,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceHoverEffect(HoverEffect::None))
                ),
            ),
            (
                d.hover_highlight,
                "高亮",
                d.hover_effect == HoverEffect::Highlight,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceHoverEffect(HoverEffect::Highlight))
                ),
            ),
            (
                d.hover_scale,
                "放大",
                d.hover_effect == HoverEffect::Scale,
                matches!(
                    c.hover_zone,
                    Some(ConsoleZone::FenceHoverEffect(HoverEffect::Scale))
                ),
            ),
        ],
        formats,
    )?;
    if non_empty(d.apply_all_style_btn) {
        draw_action_btn(
            target,
            theme,
            d.apply_all_style_btn,
            "将此外观应用到全部栅栏",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::ApplyAppearanceToAll)),
            BtnTone::Neutral,
            formats,
        )?;
    }

    // 5. 分组卡片 3：维护与危险区（需求 §7.2.7）
    draw_section_card(target, theme, d.danger_card, "维护与危险区", formats)?;
    if non_empty(d.clean_invalid_btn) {
        let lbl = format!("清理 {} 项失效引用", d.invalid_count);
        draw_action_btn(
            target,
            theme,
            d.clean_invalid_btn,
            &lbl,
            false,
            matches!(c.hover_zone, Some(ConsoleZone::CleanInvalidRefs)),
            BtnTone::Neutral,
            formats,
        )?;
    }

    if d.kind == FenceKind::DesktopInbox {
        let tip_r = D2D_RECT_F {
            left: d.danger_card.x + 12.0 * s,
            top: d.danger_card.y + 34.0 * s,
            right: d.danger_card.x + d.danger_card.w - 12.0 * s,
            bottom: d.danger_card.y + d.danger_card.h - 10.0 * s,
        };
        draw_text(
            target,
            "桌面收件箱为系统桌面只读镜像，不支持删除；如不需要可在上方点击「隐藏」。",
            &formats.detail,
            tip_r,
            &muted_b,
        );
    } else if d.confirm_delete {
        let tip_r = D2D_RECT_F {
            left: d.danger_card.x + 12.0 * s,
            top: d.delete_confirm_btn.y + (d.delete_confirm_btn.h - theme.label.size * 1.45) * 0.5,
            right: d.delete_confirm_btn.x - 8.0 * s,
            bottom: d.delete_confirm_btn.y + d.delete_confirm_btn.h,
        };
        let warn_b = brush(target, theme.danger)?;
        draw_text(
            target,
            "确认删除此栅栏？（磁盘文件不会被删除）",
            &formats.label,
            tip_r,
            &warn_b,
        );
        draw_action_btn(
            target,
            theme,
            d.delete_confirm_btn,
            "确认删除",
            true,
            matches!(c.hover_zone, Some(ConsoleZone::ConfirmDeleteFence)),
            BtnTone::Danger,
            formats,
        )?;
        draw_action_btn(
            target,
            theme,
            d.delete_cancel_btn,
            "取消",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::CancelDeleteFence)),
            BtnTone::Neutral,
            formats,
        )?;
    } else if non_empty(d.delete_btn) {
        let tip_r = D2D_RECT_F {
            left: d.danger_card.x + 12.0 * s,
            top: d.delete_btn.y + (d.delete_btn.h - theme.detail_size * 1.4) * 0.5,
            right: d.delete_btn.x - 8.0 * s,
            bottom: d.delete_btn.y + d.delete_btn.h,
        };
        draw_text(
            target,
            "仅移除栅栏与引用，磁盘文件完整保留且可撤销",
            &formats.detail,
            tip_r,
            &muted_b,
        );
        draw_action_btn(
            target,
            theme,
            d.delete_btn,
            "删除此栅栏",
            false,
            matches!(c.hover_zone, Some(ConsoleZone::RemoveFence)),
            BtnTone::Danger,
            formats,
        )?;
    }
    Ok(())
}

fn draw_empty_fence_placeholder(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    view: RectF,
    formats: &TextFormats,
) -> Result<()> {
    let b = brush(target, theme.text_muted)?;
    let r = D2D_RECT_F {
        left: view.x,
        top: view.y + view.h * 0.42,
        right: view.x + view.w,
        bottom: view.y + view.h * 0.60,
    };
    draw_text_centered(
        target,
        "还没有栅栏，点击左下角「＋ 新建栅栏」开始收纳桌面",
        &formats.label,
        r,
        &b,
    );
    Ok(())
}

// ============================================================================
// 统一 Fluent 控件原语
// ============================================================================

fn draw_card_box(target: &ID2D1RenderTarget, theme: &Theme, rect: RectF) -> Result<()> {
    let s = theme.scale;
    let card_rr = rr(rect, 9.0 * s);
    let bg = brush(target, theme.card_bg)?;
    let bd = brush(target, theme.card_border)?;
    unsafe {
        target.FillRoundedRectangle(&card_rr, &bg);
        target.DrawRoundedRectangle(&card_rr, &bd, 1.0, None);
    }
    Ok(())
}

fn draw_section_card(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    rect: RectF,
    title: &str,
    formats: &TextFormats,
) -> Result<()> {
    draw_card_box(target, theme, rect)?;
    let s = theme.scale;
    let tb = brush(target, theme.text_secondary)?;
    let tr = D2D_RECT_F {
        left: rect.x + 12.0 * s,
        top: rect.y + 8.0 * s,
        right: rect.x + rect.w - 12.0 * s,
        bottom: rect.y + 26.0 * s,
    };
    draw_text(target, title, &formats.detail, tr, &tb);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_field_label(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    x: f32,
    y: f32,
    h: f32,
    w: f32,
    label: &str,
    formats: &TextFormats,
) -> Result<()> {
    let b = brush(target, theme.text_secondary)?;
    let r = D2D_RECT_F {
        left: x,
        top: y + (h - theme.detail_size * 1.45) * 0.5,
        right: x + w,
        bottom: y + h,
    };
    draw_text(target, label, &formats.detail, r, &b);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnTone {
    Neutral,
    Primary,
    Danger,
    Disabled,
}

#[allow(clippy::too_many_arguments)]
fn draw_action_btn(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    rect: RectF,
    label: &str,
    active: bool,
    hover: bool,
    tone: BtnTone,
    formats: &TextFormats,
) -> Result<()> {
    if !non_empty(rect) {
        return Ok(());
    }
    let s = theme.scale;
    let (fill, edge, fg) = match tone {
        BtnTone::Disabled => (theme.control_bg, theme.card_border, theme.text_muted),
        BtnTone::Danger => {
            if active {
                (theme.danger, theme.danger, Color::rgba(1.0, 1.0, 1.0, 0.98))
            } else if hover {
                (theme.danger_soft, theme.danger, theme.danger)
            } else {
                (
                    theme.danger_soft,
                    Color::rgba(theme.danger.r, theme.danger.g, theme.danger.b, 0.35),
                    theme.danger,
                )
            }
        }
        BtnTone::Primary => {
            if active || hover {
                (
                    Color::rgba(theme.accent[0], theme.accent[1], theme.accent[2], 0.92),
                    Color::rgba(theme.accent[0], theme.accent[1], theme.accent[2], 1.0),
                    Color::rgba(1.0, 1.0, 1.0, 0.98),
                )
            } else {
                (
                    theme.accent_soft,
                    Color::rgba(theme.accent[0], theme.accent[1], theme.accent[2], 0.45),
                    theme.text_primary,
                )
            }
        }
        BtnTone::Neutral => {
            if active {
                (
                    theme.accent_soft,
                    Color::rgba(theme.accent[0], theme.accent[1], theme.accent[2], 0.65),
                    theme.text_primary,
                )
            } else if hover {
                (theme.control_hover, theme.card_border, theme.text_primary)
            } else {
                (theme.control_bg, theme.card_border, theme.text_primary)
            }
        }
    };
    let fb = brush(target, fill)?;
    let eb = brush(target, edge)?;
    let tb = brush(target, fg)?;
    let r = rr(rect, 7.0 * s);
    unsafe {
        target.FillRoundedRectangle(&r, &fb);
        target.DrawRoundedRectangle(&r, &eb, 1.0, None);
    }
    let lr = D2D_RECT_F {
        left: rect.x + 4.0 * s,
        top: rect.y + (rect.h - theme.label.size * 1.45) * 0.5,
        right: rect.x + rect.w - 4.0 * s,
        bottom: rect.y + rect.h,
    };
    draw_text_centered(target, label, &formats.label, lr, &tb);
    Ok(())
}

/// 统一底座分段控件（外轨道 + 选中强调滑块）。
fn draw_seg_row(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    items: &[(RectF, &str, bool, bool)],
    formats: &TextFormats,
) -> Result<()> {
    let valid: Vec<_> = items
        .iter()
        .copied()
        .filter(|(r, _, _, _)| non_empty(*r))
        .collect();
    if valid.is_empty() {
        return Ok(());
    }
    let s = theme.scale;
    let first = valid[0].0;
    let last = valid[valid.len() - 1].0;
    let track = RectF {
        x: first.x - 2.0 * s,
        y: first.y - 2.0 * s,
        w: (last.x + last.w - first.x) + 4.0 * s,
        h: first.h + 4.0 * s,
    };
    let track_b = brush(target, theme.control_bg)?;
    let track_e = brush(target, theme.card_border)?;
    unsafe {
        target.FillRoundedRectangle(&rr(track, 8.0 * s), &track_b);
        target.DrawRoundedRectangle(&rr(track, 8.0 * s), &track_e, 0.8, None);
    }
    for (rect, label, active, hover) in valid {
        if active {
            let ab = brush4(
                target,
                [theme.accent[0], theme.accent[1], theme.accent[2], 0.90],
            )?;
            unsafe { target.FillRoundedRectangle(&rr(rect, 6.0 * s), &ab) };
        } else if hover {
            let hb = brush(target, theme.control_hover)?;
            unsafe { target.FillRoundedRectangle(&rr(rect, 6.0 * s), &hb) };
        }
        let fg = if active {
            brush4(target, [1.0, 1.0, 1.0, 0.98])?
        } else {
            brush(target, theme.text_secondary)?
        };
        let lr = D2D_RECT_F {
            left: rect.x,
            top: rect.y + (rect.h - theme.label.size * 1.45) * 0.5,
            right: rect.x + rect.w,
            bottom: rect.y + rect.h,
        };
        draw_text_centered(target, label, &formats.label, lr, &fg);
    }
    Ok(())
}

/// 整行拨动开关（用于系统设置布尔项）。
#[allow(clippy::too_many_arguments)]
fn draw_toggle_row(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    row: RectF,
    label: &str,
    switch_rect: RectF,
    on: bool,
    hover: bool,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    if hover {
        let hb = brush(target, theme.control_hover)?;
        unsafe { target.FillRoundedRectangle(&rr(row, 6.0 * s), &hb) };
    }
    let tb = brush(target, theme.text_primary)?;
    let lr = D2D_RECT_F {
        left: row.x + 6.0 * s,
        top: row.y + (row.h - theme.label.size * 1.45) * 0.5,
        right: switch_rect.x - 10.0 * s,
        bottom: row.y + row.h,
    };
    draw_text(target, label, &formats.label, lr, &tb);
    draw_toggle_pill(target, theme, switch_rect, on, hover)
}

/// 行内带文字的小拨动开关（用于显示标题 / 图标名称）。
fn draw_inline_toggle(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    rect: RectF,
    label: &str,
    on: bool,
    hover: bool,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let sw_w = 34.0 * s;
    let sw_h = 18.0 * s;
    let sw = RectF {
        x: rect.x + rect.w - sw_w - 4.0 * s,
        y: rect.y + (rect.h - sw_h) * 0.5,
        w: sw_w,
        h: sw_h,
    };
    if hover {
        let hb = brush(target, theme.control_hover)?;
        unsafe { target.FillRoundedRectangle(&rr(rect, 6.0 * s), &hb) };
    }
    let tb = brush(target, theme.text_primary)?;
    let lr = D2D_RECT_F {
        left: rect.x + 4.0 * s,
        top: rect.y + (rect.h - theme.label.size * 1.45) * 0.5,
        right: sw.x - 6.0 * s,
        bottom: rect.y + rect.h,
    };
    draw_text(target, label, &formats.label, lr, &tb);
    draw_toggle_pill(target, theme, sw, on, hover)
}

fn draw_toggle_pill(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    rect: RectF,
    on: bool,
    hover: bool,
) -> Result<()> {
    let s = theme.scale;
    let bg_c = if on {
        Color::rgba(theme.accent[0], theme.accent[1], theme.accent[2], 0.94)
    } else if hover {
        theme.control_active
    } else {
        theme.control_bg
    };
    let bg = brush(target, bg_c)?;
    let edge = brush(target, theme.card_border)?;
    let pill = rr(rect, rect.h * 0.5);
    unsafe {
        target.FillRoundedRectangle(&pill, &bg);
        if !on {
            target.DrawRoundedRectangle(&pill, &edge, 1.0, None);
        }
    }
    let knob_r = (rect.h - 6.0 * s).max(4.0) * 0.5;
    let cx = if on {
        rect.x + rect.w - 3.0 * s - knob_r
    } else {
        rect.x + 3.0 * s + knob_r
    };
    let cy = rect.y + rect.h * 0.5;
    let knob = D2D1_ELLIPSE {
        point: windows_numerics::Vector2 { X: cx, Y: cy },
        radiusX: knob_r,
        radiusY: knob_r,
    };
    let kb = if on {
        brush4(target, [1.0, 1.0, 1.0, 0.98])?
    } else {
        brush(target, theme.text_secondary)?
    };
    unsafe { target.FillEllipse(&knob, &kb) };
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_stepper_row(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    row: RectF,
    label: &str,
    value: &str,
    minus: RectF,
    plus: RectF,
    hover_m: bool,
    hover_p: bool,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let prim_b = brush(target, theme.text_primary)?;
    let sec_b = brush(target, theme.text_secondary)?;
    let lr = D2D_RECT_F {
        left: row.x + 6.0 * s,
        top: row.y + (row.h - theme.label.size * 1.45) * 0.5,
        right: minus.x - 56.0 * s,
        bottom: row.y + row.h,
    };
    draw_text(target, label, &formats.label, lr, &prim_b);
    let vr = D2D_RECT_F {
        left: minus.x - 52.0 * s,
        top: row.y + (row.h - theme.detail_size * 1.45) * 0.5,
        right: minus.x - 6.0 * s,
        bottom: row.y + row.h,
    };
    draw_text_centered(target, value, &formats.detail, vr, &sec_b);
    draw_action_btn(
        target,
        theme,
        minus,
        "−",
        false,
        hover_m,
        BtnTone::Neutral,
        formats,
    )?;
    draw_action_btn(
        target,
        theme,
        plus,
        "+",
        false,
        hover_p,
        BtnTone::Neutral,
        formats,
    )?;
    Ok(())
}

fn draw_slider(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    track: RectF,
    ratio: f32,
    hover: bool,
) -> Result<()> {
    let s = theme.scale;
    let bg = brush(target, theme.control_bg)?;
    let fg = brush4(target, theme.accent)?;
    unsafe { target.FillRoundedRectangle(&rr(track, track.h * 0.5), &bg) };
    let filled_w = (track.w * ratio).max(track.h);
    let filled = RectF {
        x: track.x,
        y: track.y,
        w: filled_w.min(track.w),
        h: track.h,
    };
    unsafe { target.FillRoundedRectangle(&rr(filled, track.h * 0.5), &fg) };

    let knob_r = if hover { 7.0 * s } else { 6.0 * s };
    let kx = track.x + track.w * ratio;
    let ky = track.y + track.h * 0.5;
    let knob = D2D1_ELLIPSE {
        point: windows_numerics::Vector2 { X: kx, Y: ky },
        radiusX: knob_r,
        radiusY: knob_r,
    };
    let outer = brush4(target, [1.0, 1.0, 1.0, 0.98])?;
    unsafe {
        target.FillEllipse(&knob, &outer);
        target.DrawEllipse(&knob, &fg, 2.0 * s, None);
    }
    Ok(())
}

fn draw_tint_swatch(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    rect: RectF,
    rgb: [f32; 3],
    active: bool,
    hover: bool,
) -> Result<()> {
    let s = theme.scale;
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let r = rect.w * 0.5;
    if hover {
        let halo = D2D1_ELLIPSE {
            point: windows_numerics::Vector2 { X: cx, Y: cy },
            radiusX: r + 2.8 * s,
            radiusY: r + 2.8 * s,
        };
        let hb = brush(target, theme.control_hover)?;
        unsafe { target.FillEllipse(&halo, &hb) };
    }
    let fill = brush4(target, [rgb[0], rgb[1], rgb[2], 1.0])?;
    let ell = D2D1_ELLIPSE {
        point: windows_numerics::Vector2 { X: cx, Y: cy },
        radiusX: r,
        radiusY: r,
    };
    unsafe { target.FillEllipse(&ell, &fill) };
    let ring_c = if active {
        rgba_c(theme.text_primary)
    } else {
        rgba_c(theme.card_border)
    };
    let rb = brush4(target, ring_c)?;
    let ring = D2D1_ELLIPSE {
        point: windows_numerics::Vector2 { X: cx, Y: cy },
        radiusX: r + if active { 1.5 * s } else { 0.0 },
        radiusY: r + if active { 1.5 * s } else { 0.0 },
    };
    unsafe { target.DrawEllipse(&ring, &rb, if active { 1.8 * s } else { 0.8 }, None) };
    Ok(())
}

fn draw_badge(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    rect: RectF,
    label: &str,
    bg_c: Color,
    fg_c: Color,
    formats: &TextFormats,
) -> Result<()> {
    let bg = brush(target, bg_c)?;
    let fg = brush(target, fg_c)?;
    unsafe { target.FillRoundedRectangle(&rr(rect, rect.h * 0.5), &bg) };
    let tr = D2D_RECT_F {
        left: rect.x + 4.0 * theme.scale,
        top: rect.y + (rect.h - theme.detail_size * 1.4) * 0.5,
        right: rect.x + rect.w - 4.0 * theme.scale,
        bottom: rect.y + rect.h,
    };
    draw_text_centered(target, label, &formats.detail, tr, &fg);
    Ok(())
}

fn draw_thin_scrollbar(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    view: RectF,
    scroll: f32,
    scroll_max: f32,
) -> Result<()> {
    let s = theme.scale;
    let track_h = view.h;
    if track_h <= 4.0 || scroll_max <= 0.5 {
        return Ok(());
    }
    let thumb_h = (track_h * track_h / (track_h + scroll_max))
        .max(24.0 * s)
        .min(track_h);
    let max_off = (track_h - thumb_h).max(0.0);
    let off = (scroll / scroll_max).clamp(0.0, 1.0) * max_off;
    let bar = RectF {
        x: view.x + view.w - 4.0 * s,
        y: view.y + off,
        w: 3.0 * s,
        h: thumb_h,
    };
    let b = brush(target, theme.scrollbar_thumb)?;
    unsafe { target.FillRoundedRectangle(&rr(bar, 1.5 * s), &b) };
    Ok(())
}
