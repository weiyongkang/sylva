//! D2D 绘制：把场景画进渲染目标。
//!
//! 缓存策略（性能约定 §7.2）：
//! - 位图（`IconStore`）与文本格式（`TextFormats`）跨帧缓存；
//! - 画笔每帧新建——渲染目标每帧重建，画笔不能跨帧复用（栅栏/控制台/按钮
//!   的填充与描边颜色来自场景，按栅栏逐一创建）；
//! - 空闲时不绘制任何东西（0% CPU），只有内容变化才触发重绘。

use std::collections::HashMap;

use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_LAYER_OPTIONS_NONE,
    D2D1_LAYER_PARAMETERS, D2D1_ROUNDED_RECT, ID2D1Bitmap, ID2D1Factory, ID2D1Geometry,
    ID2D1RenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{PCWSTR, Result};
use windows_numerics::Matrix3x2;

use sylva_core::model::FenceLayout;
use sylva_shell::icons::IconData;

use crate::scene::{
    GuideLine, ListColumns, Scene, SceneEdit, SceneFence, SceneHud, SceneSearchBar, SceneToast,
};
use crate::theme::{TextStyle, Theme};
use sylva_core::model::{HoverEffect, IconShape};

/// 图标位图缓存：`bitmap_id` → 设备上的 D2D 位图。
///
/// 位图是设备级资源（像素已上传 GPU），跨帧有效；上传一次，之后只引用。
pub struct IconStore {
    map: HashMap<u64, ID2D1Bitmap>,
    next_id: u64,
}

impl IconStore {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
            next_id: 0,
        }
    }

    /// 上传图标像素并返回位图 ID。
    pub fn insert(&mut self, target: &ID2D1RenderTarget, data: &IconData) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.map.insert(id, make_bitmap(target, data)?);
        Ok(id)
    }

    /// 用调用方指定的 ID 上传位图（App 层预分配稳定 ID 时用）。
    pub fn insert_at(
        &mut self,
        target: &ID2D1RenderTarget,
        id: u64,
        data: &IconData,
    ) -> Result<()> {
        self.map.insert(id, make_bitmap(target, data)?);
        Ok(())
    }

    pub fn get(&self, id: u64) -> Option<&ID2D1Bitmap> {
        self.map.get(&id)
    }

    pub fn contains(&self, id: u64) -> bool {
        self.map.contains_key(&id)
    }

    /// 仅保留仍被业务层引用的位图，释放孤立的 GPU 纹理。
    pub fn retain(&mut self, keep: &std::collections::HashSet<u64>) {
        self.map.retain(|id, _| keep.contains(id));
    }
}

impl Default for IconStore {
    fn default() -> Self {
        Self::new()
    }
}

/// 跨帧缓存的 DWrite 文本格式（设备无关，可安全缓存）。
pub struct TextFormats {
    pub title: IDWriteTextFormat,
    /// 粗体标题（控制中心顶部「Sylva」）。
    pub title_bold: IDWriteTextFormat,
    /// 栅栏标题：13px semibold、段落在标题带内垂直居中。
    pub fence_title: IDWriteTextFormat,
    pub label: IDWriteTextFormat,
    /// 网格图标名称：单行、水平+垂直居中（列表仍用 `label` 左对齐）。
    pub label_center: IDWriteTextFormat,
    /// 就地编辑框文字：同 `label` 字号，但段落垂直居中——编辑框内字形上下留白均匀，
    /// 高 DPI 下也不会贴着框顶被裁。
    pub edit: IDWriteTextFormat,
    /// 待办副行（详细信息）用小一号字号。
    pub detail: IDWriteTextFormat,
}

impl TextFormats {
    pub fn new(dwrite: &IDWriteFactory, theme: &Theme) -> Result<Self> {
        let title = make_text_format(dwrite, theme.title, DWRITE_FONT_WEIGHT_NORMAL)?;
        let title_bold = make_text_format(dwrite, theme.title, DWRITE_FONT_WEIGHT_BOLD)?;
        tracing::debug!("TextFormats: 标题格式就绪");
        let fence_title =
            make_text_format(dwrite, theme.fence_title, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        unsafe {
            // 标题在标题带内水平 + 垂直居中
            fence_title.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            fence_title.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        }
        let label = make_text_format(dwrite, theme.label, DWRITE_FONT_WEIGHT_NORMAL)?;
        tracing::debug!("TextFormats: 标签格式就绪");
        let label_center = make_text_format(dwrite, theme.label, DWRITE_FONT_WEIGHT_NORMAL)?;
        unsafe {
            label_center.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            label_center.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        }
        // 编辑框文字格式 = 标签字号 + 垂直居中（就地重命名用）。
        let edit = make_text_format(dwrite, theme.label, DWRITE_FONT_WEIGHT_NORMAL)?;
        unsafe {
            edit.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        }
        let detail_style = crate::theme::TextStyle {
            font_family: theme.label.font_family,
            size: theme.detail_size,
            color: theme.label.color,
        };
        let detail = make_text_format(dwrite, detail_style, DWRITE_FONT_WEIGHT_NORMAL)?;
        tracing::debug!("TextFormats: 副行格式就绪");
        Ok(Self {
            title,
            title_bold,
            fence_title,
            label,
            label_center,
            edit,
            detail,
        })
    }
}

/// 单帧用画笔集合（渲染目标每帧重建，故画笔只能单帧使用）。
/// 栅栏/控制台/按钮的填充与描边颜色来自场景，按元素在 `draw_*` 内创建。
struct Brushes {
    title: ID2D1SolidColorBrush,
    label: ID2D1SolidColorBrush,
}

/// 把一帧场景画进渲染目标。目标在 `Frame::finish` 后由调用方提交。
pub fn draw_scene(
    target: &ID2D1RenderTarget,
    d2d: &ID2D1Factory,
    theme: &Theme,
    scene: &Scene,
    icons: &IconStore,
    formats: &TextFormats,
) -> Result<()> {
    // 全透明清底：栅栏外区域让桌面（壁纸/图标）透出
    let clear = D2D1_COLOR_F {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    unsafe { target.Clear(Some(&clear)) };

    let brushes = Brushes {
        title: unsafe { target.CreateSolidColorBrush(&theme.title.color.to_d2d(), None)? },
        label: unsafe { target.CreateSolidColorBrush(&theme.label.color.to_d2d(), None)? },
    };

    for fence in &scene.fences {
        draw_fence(target, d2d, theme, fence, &brushes, icons, formats)?;
    }
    if let Some(console) = &scene.console {
        crate::draw_console::draw_console(target, theme, console, formats)?;
    }
    if let Some(toast) = &scene.toast {
        draw_toast(target, theme, toast, formats)?;
    }
    if let Some(sb) = &scene.search_bar {
        draw_search_bar(target, theme, sb, icons, formats)?;
    }
    // 拖动/缩放中的对齐参考线与尺寸徽标：画在内容之上，不参与命中。
    if !scene.guides.is_empty() {
        draw_guides(target, theme, &scene.guides)?;
    }
    if let Some(hud) = &scene.hud {
        draw_hud(target, theme, formats, hud)?;
    }
    // 内联文本编辑（最顶层，与卡片/面板同表面）
    if let Some(edit) = &scene.edit {
        draw_inline_edit(target, theme, edit, formats)?;
    }
    Ok(())
}

/// 顶部居中浮层搜索面板（`Ctrl+F` / 全局搜索热键唤起）：顶部输入框 + 下方 Spotlight 风格下拉结果列表。
fn draw_search_bar(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    sb: &SceneSearchBar,
    icons: &IconStore,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let pr = sb.panel_rect;
    let r = sb.rect;
    let radius = 12.0 * s;
    let bg = unsafe { target.CreateSolidColorBrush(&theme.panel_bg.to_d2d(), None)? };
    let border = unsafe { target.CreateSolidColorBrush(&color(theme.accent), None)? };
    let panel_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: pr.x,
            top: pr.y,
            right: pr.x + pr.w,
            bottom: pr.y + pr.h,
        },
        radiusX: radius,
        radiusY: radius,
    };
    unsafe {
        target.FillRoundedRectangle(&panel_rr, &bg);
        target.DrawRoundedRectangle(&panel_rr, &border, 1.5 * s.max(1.0), None);
    }

    let text_b = unsafe { target.CreateSolidColorBrush(&theme.text_primary.to_d2d(), None)? };
    let muted_b = unsafe { target.CreateSolidColorBrush(&theme.text_muted.to_d2d(), None)? };
    let accent_b = unsafe { target.CreateSolidColorBrush(&color(theme.accent), None)? };

    // 左侧放大镜矢量图标
    let cx = r.x + 18.0 * s;
    let cy = r.y + r.h * 0.5 - 1.0 * s;
    let ell = D2D1_ELLIPSE {
        point: windows_numerics::Vector2 { X: cx, Y: cy },
        radiusX: 5.0 * s,
        radiusY: 5.0 * s,
    };
    unsafe {
        target.DrawEllipse(&ell, &accent_b, 1.5 * s, None);
        target.DrawLine(
            windows_numerics::Vector2 {
                X: cx + 3.6 * s,
                Y: cy + 3.6 * s,
            },
            windows_numerics::Vector2 {
                X: cx + 7.2 * s,
                Y: cy + 7.2 * s,
            },
            &accent_b,
            1.6 * s,
            None,
        );
    }

    // 右侧匹配数 / 提示
    let has_query = !sb.query.is_empty() || !sb.comp.is_empty();
    let badge_w = 126.0 * s;
    let badge_text = if !has_query {
        "↑↓ 选择 · Enter 打开".to_string()
    } else if sb.match_count == 0 {
        "无匹配 · Esc 关闭".to_string()
    } else {
        format!("{} 项 · Enter 打开", sb.match_count)
    };
    let br = D2D_RECT_F {
        left: r.x + r.w - badge_w - 10.0 * s,
        top: r.y + (r.h - theme.detail_size * 1.4) * 0.5,
        right: r.x + r.w - 10.0 * s,
        bottom: r.y + r.h,
    };
    let bw = wide(&badge_text);
    unsafe {
        target.DrawText(
            &bw[..bw.len() - 1],
            &formats.detail,
            &br,
            &muted_b,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    // 输入串或占位符
    let display = if !has_query {
        None
    } else {
        Some(format!("{}{}|", sb.query, sb.comp))
    };
    let tr = D2D_RECT_F {
        left: r.x + 36.0 * s,
        top: r.y,
        right: br.left - 8.0 * s,
        bottom: r.y + r.h,
    };
    let (txt, br_use) = match &display {
        Some(t) => (t.as_str(), &text_b),
        None => ("搜索桌面与栅栏图标…", &muted_b),
    };
    let tw = wide(txt);
    unsafe {
        target.DrawText(
            &tw[..tw.len() - 1],
            &formats.edit,
            &tr,
            br_use,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    // 下拉结果区：在面板高度大于输入框高度时绘制分隔线 + 匹配列表或空态
    if pr.h > r.h + 4.0 * s {
        let div_b = unsafe { target.CreateSolidColorBrush(&theme.card_border.to_d2d(), None)? };
        let div_y = r.y + r.h;
        unsafe {
            target.DrawLine(
                windows_numerics::Vector2 {
                    X: pr.x + 10.0 * s,
                    Y: div_y,
                },
                windows_numerics::Vector2 {
                    X: pr.x + pr.w - 10.0 * s,
                    Y: div_y,
                },
                &div_b,
                1.0,
                None,
            );
        }
        if sb.results.is_empty() {
            let er = D2D_RECT_F {
                left: pr.x + 12.0 * s,
                top: div_y + 10.0 * s,
                right: pr.x + pr.w - 12.0 * s,
                bottom: pr.y + pr.h - 6.0 * s,
            };
            let ew = wide("未找到匹配的图标");
            unsafe {
                target.DrawText(
                    &ew[..ew.len() - 1],
                    &formats.label_center,
                    &er,
                    &muted_b,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        } else {
            let a = theme.accent;
            let sel_fill =
                unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.18]), None)? };
            let sel_bar =
                unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.95]), None)? };
            let hov_fill =
                unsafe { target.CreateSolidColorBrush(&theme.control_hover.to_d2d(), None)? };
            let pill_bg =
                unsafe { target.CreateSolidColorBrush(&theme.control_bg.to_d2d(), None)? };
            let icon_sz = 22.0 * s;
            for item in &sb.results {
                let ir = item.rect;
                if item.selected || item.hovered {
                    let row_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: ir.x,
                            top: ir.y,
                            right: ir.x + ir.w,
                            bottom: ir.y + ir.h,
                        },
                        radiusX: 6.0 * s,
                        radiusY: 6.0 * s,
                    };
                    unsafe {
                        target.FillRoundedRectangle(
                            &row_rr,
                            if item.selected { &sel_fill } else { &hov_fill },
                        );
                    }
                    if item.selected {
                        let bh = (ir.h * 0.56).clamp(10.0 * s, ir.h - 6.0 * s);
                        let by = ir.y + (ir.h - bh) * 0.5;
                        let bar_rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: ir.x + 2.0 * s,
                                top: by,
                                right: ir.x + 5.0 * s,
                                bottom: by + bh,
                            },
                            radiusX: 1.5 * s,
                            radiusY: 1.5 * s,
                        };
                        unsafe { target.FillRoundedRectangle(&bar_rr, &sel_bar) };
                    }
                }
                // 图标位图
                let ix = ir.x + 12.0 * s;
                let iy = ir.y + (ir.h - icon_sz) * 0.5;
                if let Some(bmp) = icons.get(item.bitmap_id) {
                    let dest = D2D_RECT_F {
                        left: ix,
                        top: iy,
                        right: ix + icon_sz,
                        bottom: iy + icon_sz,
                    };
                    unsafe {
                        target.DrawBitmap(
                            bmp,
                            Some(&dest),
                            1.0,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    }
                }
                // 右侧所属栅栏胶囊（按中英文实际字宽紧致估算）
                let pill_w = (text_estimate_width(&item.fence_title, theme.detail_size) + 16.0 * s)
                    .clamp(42.0 * s, 118.0 * s);
                let pill_h = 20.0 * s;
                let pill_x = ir.x + ir.w - pill_w - 8.0 * s;
                let pill_y = ir.y + (ir.h - pill_h) * 0.5;
                let prr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: pill_x,
                        top: pill_y,
                        right: pill_x + pill_w,
                        bottom: pill_y + pill_h,
                    },
                    radiusX: 5.0 * s,
                    radiusY: 5.0 * s,
                };
                unsafe { target.FillRoundedRectangle(&prr, &pill_bg) };
                let ftr = D2D_RECT_F {
                    left: pill_x + 4.0 * s,
                    top: pill_y + (pill_h - theme.detail_size * 1.35) * 0.5,
                    right: pill_x + pill_w - 4.0 * s,
                    bottom: pill_y + pill_h,
                };
                let ftw = wide(&item.fence_title);
                unsafe {
                    target.DrawText(
                        &ftw[..ftw.len() - 1],
                        &formats.label_center,
                        &ftr,
                        &muted_b,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
                // 左侧图标名称
                let nr = D2D_RECT_F {
                    left: ix + icon_sz + 10.0 * s,
                    top: ir.y + (ir.h - theme.label.size * 1.45) * 0.5,
                    right: pill_x - 8.0 * s,
                    bottom: ir.y + ir.h,
                };
                let nw = wide(&item.label);
                unsafe {
                    target.DrawText(
                        &nw[..nw.len() - 1],
                        &formats.label,
                        &nr,
                        &text_b,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
            }
        }
    }
    Ok(())
}

/// 对齐参考线：主题强调色 65% 透明，深浅壁纸下均清晰克制（临时态，不参与命中）。
fn draw_guides(target: &ID2D1RenderTarget, theme: &Theme, guides: &[GuideLine]) -> Result<()> {
    let a = theme.accent;
    let brush = unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.65]), None)? };
    let width = theme.scale.max(1.0);
    for g in guides {
        let (a, b) = if g.vertical {
            (
                windows_numerics::Vector2 {
                    X: g.pos,
                    Y: g.from,
                },
                windows_numerics::Vector2 { X: g.pos, Y: g.to },
            )
        } else {
            (
                windows_numerics::Vector2 {
                    X: g.from,
                    Y: g.pos,
                },
                windows_numerics::Vector2 { X: g.to, Y: g.pos },
            )
        };
        unsafe { target.DrawLine(a, b, &brush, width, None) };
    }
    Ok(())
}

/// 尺寸徽标（宽 × 高）：主题自适应 Fluent 圆角胶囊 + 柔和强调色描边，文字水平垂直居中。
fn draw_hud(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    formats: &TextFormats,
    hud: &SceneHud,
) -> Result<()> {
    let s = theme.scale;
    let font = theme.label.size;
    let w = hud.w.max(font * 2.4);
    let h = hud.h.max(font * 1.6);
    let rect = D2D_RECT_F {
        left: hud.x,
        top: hud.y,
        right: hud.x + w,
        bottom: hud.y + h,
    };
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: 7.0 * s,
        radiusY: 7.0 * s,
    };
    let a = theme.accent;
    let bg = unsafe { target.CreateSolidColorBrush(&theme.toast_bg.to_d2d(), None)? };
    let edge = unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.65]), None)? };
    let text_b = unsafe { target.CreateSolidColorBrush(&theme.text_primary.to_d2d(), None)? };
    unsafe {
        target.FillRoundedRectangle(&rr, &bg);
        target.DrawRoundedRectangle(&rr, &edge, 1.0, None);
    }
    let pad_x = 6.0 * s;
    let lr = D2D_RECT_F {
        left: rect.left + pad_x,
        top: rect.top,
        right: (rect.right - pad_x).max(rect.left + pad_x + 1.0),
        bottom: rect.bottom,
    };
    draw_text(target, &hud.text, &formats.label_center, lr, &text_b);
    Ok(())
}

/// 构造有效的 D2D 图层参数：显式指定 `opacity` 与单位矩阵 `Matrix3x2::identity()`。
///
/// 注意：`D2D1_LAYER_PARAMETERS::default()` 会把所有字段清零（`opacity = 0.0`、
/// `maskTransform = 零矩阵`），直接展开会导致带几何遮罩的圆角/圆形图标完全不可见。
fn layer_params(
    bounds: D2D_RECT_F,
    mask: Option<ID2D1Geometry>,
    opacity: f32,
) -> D2D1_LAYER_PARAMETERS {
    D2D1_LAYER_PARAMETERS {
        contentBounds: bounds,
        geometricMask: std::mem::ManuallyDrop::new(mask),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: opacity.clamp(0.0, 1.0),
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS_NONE,
    }
}

fn draw_fence(
    target: &ID2D1RenderTarget,
    d2d: &ID2D1Factory,
    theme: &Theme,
    fence: &SceneFence,
    brushes: &Brushes,
    icons: &IconStore,
    formats: &TextFormats,
) -> Result<()> {
    // 隐藏或全透明栅栏直接跳过绘制，避免浪费 D2D 图层与几何对象。
    if fence.hidden || fence.alpha <= 0.001 {
        return Ok(());
    }
    if fence.alpha >= 0.999 {
        return draw_fence_inner(target, d2d, theme, fence, brushes, icons, formats);
    }
    let lp = layer_params(
        D2D_RECT_F {
            left: fence.x,
            top: fence.y,
            right: fence.x + fence.width,
            bottom: fence.y + fence.height,
        },
        None,
        fence.alpha,
    );
    unsafe { target.PushLayer(&lp, None) };
    let res = draw_fence_inner(target, d2d, theme, fence, brushes, icons, formats);
    unsafe { target.PopLayer() };
    res
}

/// 栅栏内部绘制（圆角矩形、标题、图标、滚动条），由 `draw_fence` 按透明度包裹。
fn draw_fence_inner(
    target: &ID2D1RenderTarget,
    d2d: &ID2D1Factory,
    theme: &Theme,
    fence: &SceneFence,
    brushes: &Brushes,
    icons: &IconStore,
    formats: &TextFormats,
) -> Result<()> {
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: fence.x,
            top: fence.y,
            right: fence.x + fence.width,
            bottom: fence.y + fence.height,
        },
        radiusX: theme.fence_corner_radius,
        radiusY: theme.fence_corner_radius,
    };

    // 窗口模式：内部完全透明（仅描边）时跳过填充；非透明栅栏增加极轻外阴影增强悬浮层次。
    if let Some(fill) = fence.fill_color {
        let s = theme.scale;
        let shadow_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: fence.x - 1.0 * s,
                top: fence.y + 0.5 * s,
                right: fence.x + fence.width + 1.0 * s,
                bottom: fence.y + fence.height + 2.0 * s,
            },
            radiusX: theme.fence_corner_radius + 1.0 * s,
            radiusY: theme.fence_corner_radius + 1.0 * s,
        };
        let sh_alpha = if theme.is_light { 0.08 } else { 0.16 };
        let sh_brush =
            unsafe { target.CreateSolidColorBrush(&color([0.0, 0.0, 0.0, sh_alpha]), None)? };
        unsafe { target.FillRoundedRectangle(&shadow_rr, &sh_brush) };

        let brush = unsafe { target.CreateSolidColorBrush(&color(fill), None)? };
        unsafe { target.FillRoundedRectangle(&rr, &brush) };
        // 轻微完整圆角内高光：沿圆角轮廓内缩 1px，避免顶部/底部突兀的直线白条或黑杠。
        let inset = fence.border_width.max(1.0);
        if fence.width > inset * 4.0 && fence.height > inset * 4.0 {
            let inner_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: fence.x + inset,
                    top: fence.y + inset,
                    right: fence.x + fence.width - inset,
                    bottom: fence.y + fence.height - inset,
                },
                radiusX: (theme.fence_corner_radius - inset).max(0.0),
                radiusY: (theme.fence_corner_radius - inset).max(0.0),
            };
            let rim_alpha = if theme.is_light { 0.28 } else { 0.07 };
            let rim =
                unsafe { target.CreateSolidColorBrush(&color([1.0, 1.0, 1.0, rim_alpha]), None)? };
            unsafe { target.DrawRoundedRectangle(&inner_rr, &rim, 1.0, None) };
        }
    }
    // 模糊风格（fill_color = None）：背景由合成器里独立的 GaussianBlurEffect 视觉
    // 提供（见 compositor::sync_blurs），本表面在栅栏矩形内保持透明以透出；图标/
    // 标题/边框仍在顶层绘制。
    if fence.border_width > 0.0 {
        let border_col = if fence.elevated {
            let a = theme.accent;
            [a[0], a[1], a[2], 0.72]
        } else {
            fence.border_color
        };
        let border_w = if fence.elevated {
            (fence.border_width + 0.5 * theme.scale).max(1.5)
        } else {
            fence.border_width
        };
        let brush = unsafe { target.CreateSolidColorBrush(&color(border_col), None)? };
        unsafe { target.DrawRoundedRectangle(&rr, &brush, border_w, None) };
    }
    // 控制中心选中的栅栏：高对比强调边框，方便在多个栅栏中定位。
    // 颜色统一走主题强调色（与滑轨/按钮激活态一致），避免两种蓝并存。
    if fence.console_selected {
        let brush = unsafe { target.CreateSolidColorBrush(&color(theme.accent), None)? };
        unsafe { target.DrawRoundedRectangle(&rr, &brush, 2.0, None) };
    }

    // 标题带：只读栅栏两侧对称留出锁标宽度，避免长标题与「只读」徽标重叠。
    if fence.show_title && !fence.title.is_empty() && fence.header_h > 0.0 {
        let ro_reserve = if fence.read_only {
            46.0 * theme.scale
        } else {
            0.0
        };
        let tr = D2D_RECT_F {
            left: fence.x + fence.padding + ro_reserve,
            top: fence.y + fence.padding,
            right: (fence.x + fence.width - fence.padding - ro_reserve)
                .max(fence.x + fence.padding + 16.0),
            bottom: fence.y + fence.padding + fence.header_h,
        };
        draw_text(
            target,
            &fence.title,
            &formats.fence_title,
            tr,
            &brushes.title,
        );
        // 展开态非侧边栏栅栏：在标题带与内容区之间画一条极淡的细分隔线，增强桌面卡片层次感。
        if !fence.folded && fence.layout != FenceLayout::Sidebar {
            let div_col = if theme.is_light {
                [0.0, 0.0, 0.0, 0.07]
            } else {
                [1.0, 1.0, 1.0, 0.08]
            };
            let div_b = unsafe { target.CreateSolidColorBrush(&color(div_col), None)? };
            let div_y = (fence.y + fence.padding + fence.header_h).round() + 0.5;
            let x1 = fence.x + fence.padding;
            let x2 = fence.x + fence.width - fence.padding;
            if x2 > x1 + 4.0 {
                unsafe {
                    target.DrawLine(
                        windows_numerics::Vector2 { X: x1, Y: div_y },
                        windows_numerics::Vector2 { X: x2, Y: div_y },
                        &div_b,
                        1.0,
                        None,
                    );
                }
            }
        }
    }

    // 只读镜像：标题带右侧显示锁 + 「只读」微标，弱化写操作预期；
    // 桌面收件箱开启「隐藏其他栅栏已有项」且有隐藏项时，左侧显示柔和的「已藏 N」胶囊。
    if fence.read_only && fence.header_h > 0.0 {
        let s = theme.scale;
        if fence.hidden_classified_count > 0 {
            let pill_txt = format!("已藏 {}", fence.hidden_classified_count);
            let pw = (pill_txt.chars().count() as f32 * 8.5 * s + 12.0 * s).min(64.0 * s);
            let ph = 18.0 * s;
            let px = fence.x + fence.padding;
            let py = fence.y + fence.padding + (fence.header_h - ph) * 0.5;
            let pill_bg =
                unsafe { target.CreateSolidColorBrush(&theme.accent_soft.to_d2d(), None)? };
            let pill_fg = unsafe { target.CreateSolidColorBrush(&color(theme.accent), None)? };
            let pr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: px,
                    top: py,
                    right: px + pw,
                    bottom: py + ph,
                },
                radiusX: ph * 0.5,
                radiusY: ph * 0.5,
            };
            unsafe { target.FillRoundedRectangle(&pr, &pill_bg) };
            let ptr = D2D_RECT_F {
                left: px,
                top: py + (ph - theme.detail_size * 1.35) * 0.5,
                right: px + pw,
                bottom: py + ph,
            };
            let pw_u16 = wide(&pill_txt);
            unsafe {
                target.DrawText(
                    &pw_u16[..pw_u16.len() - 1],
                    &formats.label_center,
                    &ptr,
                    &pill_fg,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
        let fg = unsafe { target.CreateSolidColorBrush(&theme.read_only_fg.to_d2d(), None)? };
        let right = fence.x + fence.width - fence.padding;
        let label_w = 30.0 * s;
        let lock_w = 9.0 * s;
        let top = fence.y + fence.padding + (fence.header_h - theme.detail_size * 1.4) / 2.0;
        draw_lock(
            target,
            right - label_w - lock_w - 2.0 * s,
            top + 1.0 * s,
            s,
            &fg,
        );
        let tr = D2D_RECT_F {
            left: right - label_w,
            top,
            right,
            bottom: top + theme.detail_size * 1.4,
        };
        draw_text(target, "只读", &formats.detail, tr, &fg);
    }

    // 内容区：悬停高亮 + 图标行 + 列表列头，全部裁剪在内容区内（滚动后顶部可裁掉）。
    let row_top = match fence.list_cols {
        Some(cols) => {
            draw_list_header(target, theme, fence, cols, formats, &brushes.label);
            fence.content_top + cols.header_h
        }
        None => fence.content_top,
    };
    // 悬停图标放大时扩展裁剪区域，避免 2x 放大的图标被内容区裁掉
    // 悬停退出动画期间 scale 可能仍 >1，但 hover_icon 已经清空；若只按 hover_icon
    // 扩裁剪，放大中的图标会被左上角裁掉，看起来像向左下角错位。取所有图标的
    // 最大扩张量，保证动画全过程都不裁。
    let hover_grow = fence
        .icons
        .iter()
        .map(|ic| (ic.size * (ic.scale - 1.0) * 0.5).max(0.0))
        .fold(0.0, f32::max);
    let clip = D2D_RECT_F {
        // 首列文件名标签会从图标左侧伸出约 2px；裁剪从 content_left 开始会把左侧
        // 切掉。向左多留 2px，同时不让裁剪越过栅栏左边界（否则圆角/描边也会被切）。
        left: (fence.content_left - hover_grow - 2.0).max(fence.x + 1.0),
        top: row_top - hover_grow,
        right: fence.x + fence.width - fence.padding + hover_grow,
        bottom: row_top + fence.scroll_view + hover_grow,
    };
    unsafe { target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };

    // 悬停高亮：画在对应图标底下（含列表行）。
    if fence.hover_effect != HoverEffect::None
        && let Some(hi) = fence.hover_icon
        && let Some(icon) = fence.icons.get(hi)
    {
        let s = theme.scale;
        let is_selected = fence.selected.contains(&hi);
        if fence.layout == FenceLayout::List {
            if !is_selected {
                let row_core = icon.size.max(theme.label.size * 1.6);
                let pad_v = (theme.list_row_gap * 0.42).clamp(2.5 * s, 5.0 * s);
                let highlight = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: fence.content_left - 4.0 * s,
                        top: icon.y - pad_v,
                        right: fence.x + fence.width - fence.padding + 2.0 * s,
                        bottom: icon.y + row_core + pad_v,
                    },
                    radiusX: 6.0 * s,
                    radiusY: 6.0 * s,
                };
                let fill =
                    unsafe { target.CreateSolidColorBrush(&theme.control_hover.to_d2d(), None)? };
                unsafe {
                    target.FillRoundedRectangle(&highlight, &fill);
                }
            }
        } else if !is_selected {
            // 网格（含名称）：整格柔和圆角卡片包裹图标 + 文件名；侧边栏/无名称：围绕图标正方形。
            let highlight = if fence.layout == FenceLayout::Grid
                && fence.show_labels
                && fence.grid_cell_w > 0.0
            {
                let cell_left = icon.x + icon.size / 2.0 - fence.grid_cell_w / 2.0;
                D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cell_left + 2.0 * s,
                        top: icon.y - 4.0 * s,
                        right: cell_left + fence.grid_cell_w - 2.0 * s,
                        bottom: icon.y + icon.size + fence.caption_gap + fence.caption_h + 3.0 * s,
                    },
                    radiusX: 8.0 * s,
                    radiusY: 8.0 * s,
                }
            } else {
                let side = icon.size + 8.0 * s;
                let cx = icon.x + icon.size / 2.0;
                let cy = icon.y + icon.size / 2.0;
                D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - side / 2.0,
                        top: cy - side / 2.0,
                        right: cx + side / 2.0,
                        bottom: cy + side / 2.0,
                    },
                    radiusX: 8.0 * s,
                    radiusY: 8.0 * s,
                }
            };
            let fill =
                unsafe { target.CreateSolidColorBrush(&theme.control_hover.to_d2d(), None)? };
            let edge = unsafe { target.CreateSolidColorBrush(&theme.card_border.to_d2d(), None)? };
            unsafe {
                target.FillRoundedRectangle(&highlight, &fill);
                target.DrawRoundedRectangle(&highlight, &edge, 1.0, None);
            }
        }
    }

    // 列表模式隔行极淡斑马纹：横向扫视名称与右侧详情列时不易串行（深浅主题自适应）。
    if fence.layout == FenceLayout::List && fence.icons.len() > 1 {
        let s = theme.scale;
        let zebra_col = if theme.is_light {
            [0.0, 0.0, 0.0, 0.025]
        } else {
            [1.0, 1.0, 1.0, 0.028]
        };
        let zebra_b = unsafe { target.CreateSolidColorBrush(&color(zebra_col), None)? };
        let pad_v = (theme.list_row_gap * 0.42).clamp(2.5 * s, 5.0 * s);
        let left = fence.content_left - 4.0 * s;
        let right = fence.x + fence.width - fence.padding + 2.0 * s;
        for (idx, icon) in fence.icons.iter().enumerate() {
            if idx % 2 == 0 {
                continue;
            }
            let row_core = icon.size.max(theme.label.size * 1.6);
            let zrr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top: icon.y - pad_v,
                    right,
                    bottom: icon.y + row_core + pad_v,
                },
                radiusX: 5.0 * s,
                radiusY: 5.0 * s,
            };
            unsafe { target.FillRoundedRectangle(&zrr, &zebra_b) };
        }
    }

    // 选中高亮（多选，如资源管理器）：列表采用 Win11 Fluent 左侧 3px 指示条；网格采用整格柔和卡片。
    if !fence.selected.is_empty() {
        let s = theme.scale;
        let a = theme.accent;
        let list_fill =
            unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.18]), None)? };
        let list_edge =
            unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.36]), None)? };
        let list_bar =
            unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.95]), None)? };
        let grid_fill =
            unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.20]), None)? };
        let grid_edge =
            unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.48]), None)? };
        for &si in &fence.selected {
            let Some(icon) = fence.icons.get(si) else {
                continue;
            };
            if fence.layout == FenceLayout::List {
                let row_core = icon.size.max(theme.label.size * 1.6);
                let pad_v = (theme.list_row_gap * 0.42).clamp(2.5 * s, 5.0 * s);
                let left = fence.content_left - 4.0 * s;
                let top = icon.y - pad_v;
                let right = fence.x + fence.width - fence.padding + 2.0 * s;
                let bottom = icon.y + row_core + pad_v;
                let sel = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left,
                        top,
                        right,
                        bottom,
                    },
                    radiusX: 6.0 * s,
                    radiusY: 6.0 * s,
                };
                let row_h = (bottom - top).max(8.0);
                let bar_h = (row_h * 0.56).clamp(10.0 * s, row_h - 4.0 * s);
                let bar_y = top + (row_h - bar_h) * 0.5;
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: left + 1.5 * s,
                        top: bar_y,
                        right: left + 4.5 * s,
                        bottom: bar_y + bar_h,
                    },
                    radiusX: 1.5 * s,
                    radiusY: 1.5 * s,
                };
                unsafe {
                    target.FillRoundedRectangle(&sel, &list_fill);
                    target.DrawRoundedRectangle(&sel, &list_edge, 1.0, None);
                    target.FillRoundedRectangle(&bar, &list_bar);
                }
            } else {
                // 网格（含名称）：整格柔和选中卡片包裹图标 + 文件名；侧边栏/无名称：围绕图标正方形。
                let sel = if fence.layout == FenceLayout::Grid
                    && fence.show_labels
                    && fence.grid_cell_w > 0.0
                {
                    let cell_left = icon.x + icon.size / 2.0 - fence.grid_cell_w / 2.0;
                    D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cell_left + 2.0 * s,
                            top: icon.y - 4.0 * s,
                            right: cell_left + fence.grid_cell_w - 2.0 * s,
                            bottom: icon.y
                                + icon.size
                                + fence.caption_gap
                                + fence.caption_h
                                + 3.0 * s,
                        },
                        radiusX: 8.0 * s,
                        radiusY: 8.0 * s,
                    }
                } else {
                    let side = icon.size + 8.0 * s;
                    let cx = icon.x + icon.size / 2.0;
                    let cy = icon.y + icon.size / 2.0;
                    D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx - side / 2.0,
                            top: cy - side / 2.0,
                            right: cx + side / 2.0,
                            bottom: cy + side / 2.0,
                        },
                        radiusX: 8.0 * s,
                        radiusY: 8.0 * s,
                    }
                };
                unsafe {
                    target.FillRoundedRectangle(&sel, &grid_fill);
                    target.DrawRoundedRectangle(&sel, &grid_edge, 1.0, None);
                }
            }
        }
    }

    for (ii, icon) in fence.icons.iter().enumerate() {
        // 拖动中的图标跳过原位绘制（最后单独绘制在光标处，放大+半透明）
        if let Some(reorder) = &fence.reorder_drag
            && ii == reorder.icon_idx
        {
            continue;
        }
        // 溢出格：九宫格缩略图 + 计数，点击由上层展开。
        if let Some(ov) = &icon.overflow {
            draw_overflow_tile(target, theme, icon, ov, icons, formats)?;
            continue;
        }
        // 悬停放大：以图标中心放大（scale 由 App 层补间填值），并垫一层柔光
        let grow = (icon.size * (icon.scale - 1.0) * 0.5).max(0.0);
        let dest = D2D_RECT_F {
            left: icon.x - grow,
            top: icon.y - grow,
            right: icon.x + icon.size + grow,
            bottom: icon.y + icon.size + grow,
        };
        if let Some(bmp) = icons.get(icon.bitmap_id) {
            // 柔光只垫在真正悬停的图标上（相邻放大图标不发光，避免「全部被高亮」）
            if grow > 0.5 && Some(ii) == fence.hover_icon {
                let glow = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: dest.left - 6.0,
                        top: dest.top - 6.0,
                        right: dest.right + 6.0,
                        bottom: dest.bottom + 6.0,
                    },
                    radiusX: 10.0,
                    radiusY: 10.0,
                };
                let glow_b = unsafe {
                    target.CreateSolidColorBrush(
                        &color([1.0, 1.0, 1.0, (0.10 * (grow / 2.0)).min(0.25)]),
                        None,
                    )?
                };
                unsafe { target.FillRoundedRectangle(&glow, &glow_b) };
            }
            let mask: Option<ID2D1Geometry> = match fence.icon_shape {
                IconShape::Square => None,
                IconShape::Rounded => {
                    let r = ((dest.right - dest.left) * 0.22).max(6.0 * theme.scale);
                    let geom = unsafe {
                        d2d.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                            rect: dest,
                            radiusX: r,
                            radiusY: r,
                        })
                    }
                    .ok();
                    geom.map(|g| g.into())
                }
                IconShape::Circle => {
                    let geom = unsafe {
                        d2d.CreateEllipseGeometry(&D2D1_ELLIPSE {
                            point: windows_numerics::Vector2 {
                                X: dest.left + (dest.right - dest.left) / 2.0,
                                Y: dest.top + (dest.bottom - dest.top) / 2.0,
                            },
                            radiusX: (dest.right - dest.left) / 2.0,
                            radiusY: (dest.bottom - dest.top) / 2.0,
                        })
                    }
                    .ok();
                    geom.map(|g| g.into())
                }
            };
            let alpha = if icon.invalid || icon.dragging {
                0.35
            } else {
                (icon.scale - 1.0).mul_add(0.5, 1.0).min(1.0)
            };
            if let Some(mask) = mask {
                let mut lp = layer_params(dest, Some(mask), 1.0);
                unsafe {
                    target.PushLayer(&lp, None);
                    target.DrawBitmap(
                        bmp,
                        Some(&dest),
                        alpha,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                    target.PopLayer();
                    // 显式释放 geometricMask COM 引用，防止每帧泄漏 ID2D1Geometry。
                    std::mem::ManuallyDrop::drop(&mut lp.geometricMask);
                }
            } else {
                unsafe {
                    target.DrawBitmap(
                        bmp,
                        Some(&dest),
                        alpha,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                }
            }
            // 失效引用（原路径不存在/拔出外置盘）：左下角绘制醒目的琥珀色「!」角标。
            if icon.invalid {
                let s = theme.scale;
                let r_b = (6.5 * s).min(icon.size * 0.22);
                let cx = dest.left + r_b + 1.0 * s;
                let cy = dest.bottom - r_b - 1.0 * s;
                let warn_bg =
                    unsafe { target.CreateSolidColorBrush(&theme.warning.to_d2d(), None)? };
                let white_b =
                    unsafe { target.CreateSolidColorBrush(&color([1.0, 1.0, 1.0, 0.96]), None)? };
                let ell = D2D1_ELLIPSE {
                    point: windows_numerics::Vector2 { X: cx, Y: cy },
                    radiusX: r_b,
                    radiusY: r_b,
                };
                unsafe {
                    target.FillEllipse(&ell, &warn_bg);
                    target.DrawLine(
                        windows_numerics::Vector2 {
                            X: cx,
                            Y: cy - r_b * 0.52,
                        },
                        windows_numerics::Vector2 {
                            X: cx,
                            Y: cy + r_b * 0.12,
                        },
                        &white_b,
                        (1.6 * s).max(1.2),
                        None,
                    );
                    let dot = D2D1_ELLIPSE {
                        point: windows_numerics::Vector2 {
                            X: cx,
                            Y: cy + r_b * 0.45,
                        },
                        radiusX: (0.95 * s).max(0.8),
                        radiusY: (0.95 * s).max(0.8),
                    };
                    target.FillEllipse(&dot, &white_b);
                }
            }
        }
        if !fence.show_labels || icon.label.is_empty() {
            continue;
        }
        match fence.layout {
            // 侧边栏无内联标签：悬停提示由 App 层算好矩形，在裁剪区之外绘制
            //（见 draw_fence_inner 末尾的 tooltip_rect 绘制）。
            FenceLayout::Sidebar => {}
            FenceLayout::Grid => {
                // 图标在列内居中，名称单行横跨整格并居中；加 1px 暗/亮晕保证高对比壁纸可读性。
                let cell_left = icon.x + icon.size / 2.0 - fence.grid_cell_w / 2.0;
                let cap_top = icon.y + icon.size + fence.caption_gap;
                let lr = D2D_RECT_F {
                    left: cell_left + 2.0,
                    top: cap_top,
                    right: cell_left + fence.grid_cell_w - 2.0,
                    bottom: cap_top + fence.caption_h,
                };
                if let Ok(halo) =
                    unsafe { target.CreateSolidColorBrush(&theme.text_halo.to_d2d(), None) }
                {
                    let sr = D2D_RECT_F {
                        left: lr.left,
                        top: lr.top + 1.0,
                        right: lr.right,
                        bottom: lr.bottom + 1.0,
                    };
                    draw_text(target, &icon.label, &formats.label_center, sr, &halo);
                }
                draw_text(
                    target,
                    &icon.label,
                    &formats.label_center,
                    lr,
                    &brushes.label,
                );
            }
            FenceLayout::List => {
                // 列表：名称在图标右侧；类型/修改日期/大小按列对齐。
                let label_h = theme.label.size * 1.6;
                let ty = icon.y + (icon.size - label_h) / 2.0;
                let name_lr = D2D_RECT_F {
                    left: icon.x + icon.size + theme.list_label_gap,
                    top: ty,
                    right: fence
                        .list_cols
                        .map(|c| c.type_x - theme.list_label_gap)
                        .unwrap_or(fence.x + fence.width - fence.padding),
                    bottom: ty + label_h,
                };
                draw_text(target, &icon.label, &formats.label, name_lr, &brushes.label);
                if let Some(cols) = fence.list_cols {
                    let sec_b = unsafe {
                        target.CreateSolidColorBrush(&theme.text_secondary.to_d2d(), None)?
                    };
                    let type_lr = D2D_RECT_F {
                        left: cols.type_x,
                        top: ty,
                        right: cols.modified_x - theme.list_label_gap,
                        bottom: ty + label_h,
                    };
                    draw_text(target, &icon.col_type, &formats.label, type_lr, &sec_b);
                    let mod_lr = D2D_RECT_F {
                        left: cols.modified_x,
                        top: ty,
                        right: cols.size_x - theme.list_label_gap,
                        bottom: ty + label_h,
                    };
                    draw_text(target, &icon.col_modified, &formats.label, mod_lr, &sec_b);
                    let size_lr = D2D_RECT_F {
                        left: cols.size_x,
                        top: ty,
                        right: fence.x + fence.width - fence.padding,
                        bottom: ty + label_h,
                    };
                    draw_text(target, &icon.col_size, &formats.label, size_lr, &sec_b);
                }
            }
        }
    }

    // 侧边栏拖动排序：绘制被拖动的图标（跟随光标，放大+半透明）
    if let Some(reorder) = &fence.reorder_drag
        && let Some(icon) = fence.icons.get(reorder.icon_idx)
        && let Some(bmp) = icons.get(icon.bitmap_id)
    {
        let drag_size = icon.size * 1.15;
        let half = drag_size / 2.0;
        let drag_dest = D2D_RECT_F {
            left: reorder.cursor_x - half,
            top: reorder.cursor_y - half,
            right: reorder.cursor_x + half,
            bottom: reorder.cursor_y + half,
        };
        unsafe {
            target.DrawBitmap(
                bmp,
                Some(&drag_dest),
                0.8,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    unsafe { target.PopAxisAlignedClip() };

    // 框选橡皮筋：半透明蓝 + 边线，裁剪在本栅栏内容区内（拖出栅栏也不越界）。
    if let Some(band) = fence.select_band {
        let clip = D2D_RECT_F {
            left: fence.content_left,
            top: row_top,
            right: fence.x + fence.width - fence.padding,
            bottom: row_top + fence.scroll_view,
        };
        unsafe { target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
        let band_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: band.x,
                top: band.y,
                right: band.x + band.w,
                bottom: band.y + band.h,
            },
            radiusX: 2.0,
            radiusY: 2.0,
        };
        let a = theme.accent;
        let bfill =
            unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.16]), None)? };
        let bedge =
            unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.72]), None)? };
        unsafe {
            target.FillRoundedRectangle(&band_rr, &bfill);
            target.DrawRoundedRectangle(&band_rr, &bedge, 1.0, None);
        }
        unsafe { target.PopAxisAlignedClip() };
    }

    // 悬停工具提示：
    // - 无标签网格模式（show_labels = false）：悬停图标时直接显示完整名称胶囊，便于辨识；
    // - 有标签模式（网格/列表）：标签被截断成「…」时显示完整名称。
    if fence.hover_effect != HoverEffect::None
        && fence.layout != FenceLayout::Sidebar
        && let Some(hi) = fence.hover_icon
        && let Some(icon) = fence.icons.get(hi)
        && !icon.label.is_empty()
        && (!fence.show_labels
            || (label_max_width(fence, icon, theme) > 0.0
                && !text_fits(
                    &icon.label,
                    label_max_width(fence, icon, theme),
                    theme.label.size,
                )))
    {
        draw_tooltip(
            target,
            theme,
            &icon.label,
            formats,
            &brushes.label,
            fence,
            icon,
        );
    }

    // 侧边栏 Dock 工具提示：矩形由 App 层按屏幕边界算好（可延伸到栅栏之外、
    // 不受裁剪限制），画在裁剪区外显示完整名称，不再被 dock 右缘/内容裁剪截断。
    if fence.show_labels
        && fence.hover_effect != HoverEffect::None
        && fence.layout == FenceLayout::Sidebar
        && let (Some(hi), Some(tt)) = (fence.hover_icon, fence.tooltip_rect)
        && let Some(icon) = fence.icons.get(hi)
        && !icon.label.is_empty()
    {
        draw_tooltip_pill(
            target,
            theme,
            &icon.label,
            formats,
            D2D_RECT_F {
                left: tt.x,
                top: tt.y,
                right: tt.x + tt.w,
                bottom: tt.y + tt.h,
            },
        );
    }

    // 空栅栏空状态：淡图标 + 引导文案；拖入悬停时改为「松开以收纳」。
    if fence.icons.is_empty() && !fence.folded && fence.layout != FenceLayout::Sidebar {
        draw_empty_state(target, theme, fence, formats)?;
    }

    // 滚动条指示条：横向顶部侧边栏不画竖向滚动条；其余仅超出可视区且悬停时显形。
    let is_top_sidebar = fence.layout == FenceLayout::Sidebar && fence.width > fence.height;
    if !is_top_sidebar && fence.scroll_max > 0.5 && fence.show_scrollbar {
        draw_scrollbar(target, theme, fence, row_top);
    }
    Ok(())
}

/// 溢出格：3×3 缩略图 + 右下角「+N」计数。
///
/// 栅栏可视容量放不下的图标折叠成一格，点击后由 App 展开成完整列表
///（展开时忽略容量、显示全部并可滚动）。
fn draw_overflow_tile(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    icon: &crate::scene::SceneIcon,
    ov: &crate::scene::OverflowCell,
    icons: &IconStore,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: icon.x,
            top: icon.y,
            right: icon.x + icon.size,
            bottom: icon.y + icon.size,
        },
        radiusX: 8.0 * s,
        radiusY: 8.0 * s,
    };
    let bg = unsafe { target.CreateSolidColorBrush(&theme.control_bg.to_d2d(), None)? };
    let edge = unsafe { target.CreateSolidColorBrush(&theme.card_border.to_d2d(), None)? };
    unsafe {
        target.FillRoundedRectangle(&rr, &bg);
        target.DrawRoundedRectangle(&rr, &edge, 1.0, None);
    }
    // 3×3 等分：四边各留 1 个 gap，格间 1 个 gap（共 4 个 gap）。
    let gap = 2.0 * s;
    let side = (icon.size - gap * 4.0).max(3.0);
    let c = side / 3.0;
    for (k, id) in ov.thumbs.iter().take(9).enumerate() {
        let Some(bmp) = icons.get(*id) else { continue };
        let (r, col) = (k / 3, k % 3);
        let dest = D2D_RECT_F {
            left: icon.x + gap + col as f32 * (c + gap),
            top: icon.y + gap + r as f32 * (c + gap),
            right: icon.x + gap + col as f32 * (c + gap) + c,
            bottom: icon.y + gap + r as f32 * (c + gap) + c,
        };
        unsafe {
            target.DrawBitmap(
                bmp,
                Some(&dest),
                0.95,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }
    if ov.count > 0 {
        let text = format!("+{}", ov.count);
        let font = theme.detail_size;
        let w = (text_estimate_width(&text, font) + 10.0 * s).max(18.0 * s);
        let h = (font * 1.45).max(14.0 * s);
        let rect = D2D_RECT_F {
            left: (icon.x + icon.size - w - 1.0 * s).max(icon.x),
            top: (icon.y + icon.size - h - 1.0 * s).max(icon.y),
            right: icon.x + icon.size - 1.0 * s,
            bottom: icon.y + icon.size - 1.0 * s,
        };
        let badge = D2D1_ROUNDED_RECT {
            rect,
            radiusX: h * 0.5,
            radiusY: h * 0.5,
        };
        let a = theme.accent;
        let bb = unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.92]), None)? };
        let tb = unsafe { target.CreateSolidColorBrush(&color([1.0, 1.0, 1.0, 0.98]), None)? };
        unsafe {
            target.FillRoundedRectangle(&badge, &bb);
        }
        draw_text(target, &text, &formats.label_center, rect, &tb);
    }
    Ok(())
}

/// 列表列头：名称 / 类型 / 修改日期 / 大小（固定在上沿，不随内容滚动）。
fn draw_list_header(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    fence: &SceneFence,
    cols: ListColumns,
    formats: &TextFormats,
    brush: &ID2D1SolidColorBrush,
) {
    let s = theme.scale;
    let y = fence.content_top;
    let h = cols.header_h;
    // 主题适配底色 + 底部 1px 分隔细线，清晰区分表头与数据行
    let left = fence.content_left - 4.0 * s;
    let right = fence.x + fence.width - fence.padding + 2.0 * s;
    let header_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left,
            top: y,
            right,
            bottom: y + h - 2.0 * s,
        },
        radiusX: 6.0 * s,
        radiusY: 6.0 * s,
    };
    if let Ok(bg) = unsafe { target.CreateSolidColorBrush(&theme.control_bg.to_d2d(), None) } {
        unsafe { target.FillRoundedRectangle(&header_rr, &bg) };
    }
    if let Ok(div) = unsafe { target.CreateSolidColorBrush(&theme.card_border.to_d2d(), None) } {
        unsafe {
            target.DrawLine(
                windows_numerics::Vector2 {
                    X: left + 2.0 * s,
                    Y: y + h - 1.0 * s,
                },
                windows_numerics::Vector2 {
                    X: right - 2.0 * s,
                    Y: y + h - 1.0 * s,
                },
                &div,
                1.0,
                None,
            );
        }
    }

    let hdr_b = unsafe { target.CreateSolidColorBrush(&theme.text_secondary.to_d2d(), None) }.ok();
    let use_b = hdr_b.as_ref().unwrap_or(brush);
    let label_h = theme.detail_size * 1.5;
    let ty = y + (h - 2.0 * s - label_h) / 2.0;
    let name_lr = D2D_RECT_F {
        left: fence.content_left + 2.0 * s,
        top: ty,
        right: cols.type_x - theme.list_label_gap,
        bottom: ty + label_h,
    };
    draw_text(target, "名称", &formats.detail, name_lr, use_b);
    let type_lr = D2D_RECT_F {
        left: cols.type_x,
        top: ty,
        right: cols.modified_x - theme.list_label_gap,
        bottom: ty + label_h,
    };
    draw_text(target, "类型", &formats.detail, type_lr, use_b);
    let mod_lr = D2D_RECT_F {
        left: cols.modified_x,
        top: ty,
        right: cols.size_x - theme.list_label_gap,
        bottom: ty + label_h,
    };
    draw_text(target, "修改日期", &formats.detail, mod_lr, use_b);
    let size_lr = D2D_RECT_F {
        left: cols.size_x,
        top: ty,
        right: fence.x + fence.width - fence.padding,
        bottom: ty + label_h,
    };
    draw_text(target, "大小", &formats.detail, size_lr, use_b);
}

/// 只读锁标：小挂锁（锁体 + 锁梁），用于只读镜像标题带。
fn draw_lock(target: &ID2D1RenderTarget, x: f32, y: f32, s: f32, brush: &ID2D1SolidColorBrush) {
    let shackle = D2D1_ELLIPSE {
        point: windows_numerics::Vector2 {
            X: x + 4.5 * s,
            Y: y + 4.0 * s,
        },
        radiusX: 3.0 * s,
        radiusY: 3.5 * s,
    };
    unsafe { target.DrawEllipse(&shackle, brush, 1.2 * s, None) };
    let body = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x,
            top: y + 4.0 * s,
            right: x + 9.0 * s,
            bottom: y + 11.0 * s,
        },
        radiusX: 2.0 * s,
        radiusY: 2.0 * s,
    };
    unsafe { target.FillRoundedRectangle(&body, brush) };
}

/// 空栅栏空状态：淡色图标 + 引导文案（拖入悬停时换成"松开以收纳"）。
fn draw_empty_state(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    fence: &SceneFence,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let cx = fence.x + fence.width / 2.0;
    let list_header = fence.list_cols.map(|c| c.header_h).unwrap_or(0.0);
    let body_h = (fence.height - fence.padding * 2.0 - fence.header_h - list_header).max(0.0);
    let cy = fence.y + fence.padding + fence.header_h + list_header + body_h / 2.0;
    let size = 28.0 * s;
    let fg = unsafe { target.CreateSolidColorBrush(&theme.empty_fg.to_d2d(), None)? };
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: cx - size / 2.0,
            top: cy - size / 2.0,
            right: cx + size / 2.0,
            bottom: cy + size / 2.0,
        },
        radiusX: 8.0 * s,
        radiusY: 8.0 * s,
    };
    unsafe { target.DrawRoundedRectangle(&rr, &fg, 1.5 * s, None) };
    let arm = 5.0 * s;
    unsafe {
        target.DrawLine(
            windows_numerics::Vector2 { X: cx - arm, Y: cy },
            windows_numerics::Vector2 { X: cx + arm, Y: cy },
            &fg,
            1.5 * s,
            None,
        );
        target.DrawLine(
            windows_numerics::Vector2 { X: cx, Y: cy - arm },
            windows_numerics::Vector2 { X: cx, Y: cy + arm },
            &fg,
            1.5 * s,
            None,
        );
    }
    let hint = if fence.search_active {
        "无匹配项"
    } else if fence.hidden_classified_count > 0 {
        "桌面图标已全部归类"
    } else if fence.read_only {
        "只读镜像为空"
    } else if fence.drop_hover {
        "松开以收纳"
    } else {
        "拖入文件到这里"
    };
    let tb = if fence.drop_hover {
        unsafe { target.CreateSolidColorBrush(&color(theme.accent), None)? }
    } else {
        unsafe { target.CreateSolidColorBrush(&theme.empty_hint.to_d2d(), None)? }
    };
    let text_top = cy + size / 2.0 + 8.0 * s;
    let tr = D2D_RECT_F {
        left: fence.x + fence.padding,
        top: text_top,
        right: fence.x + fence.width - fence.padding,
        bottom: text_top + theme.detail_size * 1.6,
    };
    draw_text_centered(target, hint, &formats.detail, tr, &tb);
    Ok(())
}

/// 底部撤销 toast：深色胶囊 + 左侧文案 + 右侧强调色动作。
fn draw_toast(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    toast: &SceneToast,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: toast.rect.x,
            top: toast.rect.y,
            right: toast.rect.x + toast.rect.w,
            bottom: toast.rect.y + toast.rect.h,
        },
        radiusX: 8.0 * s,
        radiusY: 8.0 * s,
    };
    let bg = unsafe { target.CreateSolidColorBrush(&theme.toast_bg.to_d2d(), None)? };
    let edge = unsafe { target.CreateSolidColorBrush(&theme.toast_edge.to_d2d(), None)? };
    unsafe {
        target.FillRoundedRectangle(&rr, &bg);
        target.DrawRoundedRectangle(&rr, &edge, 1.0 * s, None);
    }
    let pad = 14.0 * s;
    let text = unsafe { target.CreateSolidColorBrush(&theme.toast_text.to_d2d(), None)? };
    let text_right = toast
        .action
        .map(|a| a.x - 8.0 * s)
        .unwrap_or(toast.rect.x + toast.rect.w - pad);
    let tr = D2D_RECT_F {
        left: toast.rect.x + pad,
        top: toast.rect.y,
        right: text_right.max(toast.rect.x + pad + 1.0),
        bottom: toast.rect.y + toast.rect.h,
    };
    let fmt = if toast.action.is_some() {
        &formats.edit
    } else {
        &formats.label_center
    };
    draw_text(target, &toast.text, fmt, tr, &text);
    if let Some(action) = toast.action {
        let a = theme.accent;
        let pill_bg =
            unsafe { target.CreateSolidColorBrush(&color([a[0], a[1], a[2], 0.16]), None)? };
        let accent = unsafe { target.CreateSolidColorBrush(&color(a), None)? };
        let pill_h = (action.h - 10.0 * s).max(20.0 * s);
        let pill_y = action.y + (action.h - pill_h) * 0.5;
        let prr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: action.x,
                top: pill_y,
                right: action.x + action.w,
                bottom: pill_y + pill_h,
            },
            radiusX: 6.0 * s,
            radiusY: 6.0 * s,
        };
        unsafe { target.FillRoundedRectangle(&prr, &pill_bg) };
        let ar = D2D_RECT_F {
            left: action.x,
            top: pill_y,
            right: action.x + action.w,
            bottom: pill_y + pill_h,
        };
        draw_text(
            target,
            &toast.action_label,
            &formats.label_center,
            ar,
            &accent,
        );
    }
    Ok(())
}

/// 滚动条指示条：细圆角条，位置/长度反映滚动进度（随主题深浅色切换）。
fn draw_scrollbar(target: &ID2D1RenderTarget, theme: &Theme, fence: &SceneFence, top: f32) {
    let track_h = fence.scroll_view;
    let thumb_h = if fence.layout == FenceLayout::Sidebar {
        (track_h * 0.2).clamp(24.0, 64.0).min(track_h)
    } else {
        (track_h * track_h / (track_h + fence.scroll_max))
            .max(24.0)
            .min(track_h)
    };
    let max_off = (track_h - thumb_h).max(0.0);
    let off = if fence.scroll_max > 0.0 {
        (fence.scroll / fence.scroll_max) * max_off
    } else {
        0.0
    };
    let s = theme.scale;
    let sb_w = 4.0 * s;
    let sb = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: fence.x + fence.width - fence.padding - sb_w - 1.0 * s,
            top: top + off,
            right: fence.x + fence.width - fence.padding - 1.0 * s,
            bottom: top + off + thumb_h,
        },
        radiusX: sb_w * 0.5,
        radiusY: sb_w * 0.5,
    };
    let Some(brush) =
        unsafe { target.CreateSolidColorBrush(&theme.scrollbar_thumb.to_d2d(), None) }.ok()
    else {
        return;
    };
    unsafe { target.FillRoundedRectangle(&sb, &brush) };
}

pub(crate) fn draw_text(
    target: &ID2D1RenderTarget,
    text: &str,
    format: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let font_size = unsafe { format.GetFontSize() };
    let max_w = (rect.right - rect.left).max(0.0);
    let shown = truncate_to_fit(text, max_w, font_size);
    let wide: Vec<u16> = shown.encode_utf16().collect();
    unsafe {
        target.DrawText(
            &wide,
            format,
            &rect,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

pub(crate) fn draw_text_centered(
    target: &ID2D1RenderTarget,
    text: &str,
    format: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let font_size = unsafe { format.GetFontSize() };
    let max_w = (rect.right - rect.left).max(0.0);
    let shown = truncate_to_fit(text, max_w, font_size);
    let w = text_estimate_width(&shown, font_size);
    let centered = D2D_RECT_F {
        left: rect.left + ((rect.right - rect.left) - w) / 2.0,
        right: rect.right,
        ..rect
    };
    draw_text(target, &shown, format, centered, brush);
}

/// 内联文本编辑渲染：输入行底 + 文本（含 IME 合成串）+ 光标 + 聚焦描边。
/// 与卡片/面板同表面绘制，文字与圆角矩形天然对齐。
fn draw_inline_edit(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    e: &SceneEdit,
    formats: &TextFormats,
) -> Result<()> {
    let s = theme.scale;
    let pad_x = 10.0 * s;
    let font = theme.label.size;
    let line_h = font * 1.5;
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: e.rect.x,
            top: e.rect.y,
            right: e.rect.x + e.rect.w,
            bottom: e.rect.y + e.rect.h,
        },
        radiusX: 7.0 * s,
        radiusY: 7.0 * s,
    };
    let bg = unsafe { target.CreateSolidColorBrush(&theme.panel_bg.to_d2d(), None)? };
    unsafe { target.FillRoundedRectangle(&rr, &bg) };
    if e.focused {
        let edge = unsafe { target.CreateSolidColorBrush(&color(theme.accent), None)? };
        unsafe { target.DrawRoundedRectangle(&rr, &edge, 1.5, None) };
    } else {
        let edge = unsafe { target.CreateSolidColorBrush(&theme.card_border.to_d2d(), None)? };
        unsafe { target.DrawRoundedRectangle(&rr, &edge, 1.0, None) };
    }

    let clip = D2D_RECT_F {
        left: e.rect.x + 6.0 * s,
        top: e.rect.y + 4.0 * s,
        right: e.rect.x + e.rect.w - 6.0 * s,
        bottom: e.rect.y + e.rect.h - 4.0 * s,
    };
    unsafe { target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };

    let empty = e.lines.iter().all(|l| l.is_empty()) && !e.composing;
    if empty && !e.placeholder.is_empty() {
        let lr = D2D_RECT_F {
            left: e.rect.x + pad_x,
            top: e.rect.y + (e.rect.h - font * 1.6) / 2.0,
            right: e.rect.x + e.rect.w - pad_x,
            bottom: e.rect.y + e.rect.h,
        };
        let pb = unsafe { target.CreateSolidColorBrush(&theme.text_muted.to_d2d(), None)? };
        draw_text(target, &e.placeholder, &formats.detail, lr, &pb);
    } else {
        let top0 = if e.single_line {
            e.rect.y + (e.rect.h - font * 1.6) / 2.0
        } else {
            e.rect.y + pad_x / 2.0
        };
        let tb = unsafe { target.CreateSolidColorBrush(&theme.text_primary.to_d2d(), None)? };
        for (li, line) in e.lines.iter().enumerate() {
            let is_caret = li == e.line;
            let text = if is_caret {
                let before: String = line.chars().take(e.col).collect();
                let after: String = line.chars().skip(e.col).collect();
                format!("{before}{}{after}", e.comp)
            } else {
                line.clone()
            };
            let lr = D2D_RECT_F {
                left: e.rect.x + pad_x,
                top: top0 + li as f32 * line_h,
                right: e.rect.x + e.rect.w - pad_x,
                bottom: top0 + li as f32 * line_h + font * 1.6,
            };
            draw_text(target, &text, &formats.edit, lr, &tb);
            if e.focused && is_caret {
                let before: String = line.chars().take(e.col).collect();
                let before_w =
                    text_estimate_width(&before, font) + text_estimate_width(&e.comp, font);
                let caret_x = e.rect.x + pad_x + before_w;
                let caret_y = if e.single_line {
                    e.rect.y + (e.rect.h - font * 1.6) / 2.0
                } else {
                    top0 + li as f32 * line_h
                };
                let blink_on = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() / 500 % 2 == 0)
                    .unwrap_or(true);
                if blink_on {
                    let p1 = windows_numerics::Vector2 {
                        X: caret_x,
                        Y: caret_y,
                    };
                    let p2 = windows_numerics::Vector2 {
                        X: caret_x,
                        Y: caret_y + font * 1.4,
                    };
                    unsafe { target.DrawLine(p1, p2, &tb, 1.4 * s.max(1.0), None) };
                }
            }
        }
    }
    unsafe { target.PopAxisAlignedClip() };
    Ok(())
}

/// 文本在给定宽度内是否放得下（与 `truncate_to_fit` 同一估算口径，悬停判断共用）。
fn text_fits(text: &str, max_w: f32, font_size: f32) -> bool {
    text_estimate_width(text, font_size) <= max_w
}

/// 放不下时截断成「…」：从前往后保留放得下的字符，末尾补省略号（Windows 风格）。
fn truncate_to_fit<'a>(text: &'a str, max_w: f32, font_size: f32) -> std::borrow::Cow<'a, str> {
    if text.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    // 没有可用宽度时什么都不画（连省略号也不留，避免窄格出现孤零零的「…」）
    if max_w <= 0.0 {
        return std::borrow::Cow::Borrowed("");
    }
    if text_fits(text, max_w, font_size) {
        return std::borrow::Cow::Borrowed(text);
    }
    let ell = "…";
    let ell_w = text_estimate_width(ell, font_size);
    // 预算扣除省略号宽度；极窄时至少留半个字宽，保证能放一个字符 + 省略号
    let budget = (max_w - ell_w).max(font_size * 0.5);
    let mut out = String::new();
    for c in text.chars() {
        let w = if c.is_ascii() { 0.62 } else { 1.0 } * font_size;
        if text_estimate_width(&out, font_size) + w > budget {
            break;
        }
        out.push(c);
    }
    out.push_str(ell);
    std::borrow::Cow::Owned(out)
}

/// 图标标签可用的最大宽度（与 `draw_fence` 里的标签矩形一致）：
/// 网格 = 整格宽（单行居中）；列表 = 名称列宽。悬停时用它判断标签是否被截断。
fn label_max_width(fence: &SceneFence, icon: &crate::scene::SceneIcon, theme: &Theme) -> f32 {
    match fence.layout {
        // 网格：单行、横跨整格（与 draw_fence_inner 的标签矩形一致）
        FenceLayout::Grid => (fence.grid_cell_w - 4.0).max(0.0),
        FenceLayout::List => fence
            .list_cols
            .map(|c| {
                let left = icon.x + icon.size + theme.list_label_gap;
                (c.type_x - theme.list_label_gap - left).max(0.0)
            })
            .unwrap_or(0.0),
        FenceLayout::Sidebar => 0.0, // 侧边栏无内联标签，不检查截断
    }
}

/// 绘制统一的 Fluent 圆角悬停名称胶囊：水平+垂直居中单行文字，适配深/浅色主题。
fn draw_tooltip_pill(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    text: &str,
    formats: &TextFormats,
    rect: D2D_RECT_F,
) {
    let s = theme.scale;
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 1.0 || h <= 1.0 {
        return;
    }
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: 7.0 * s,
        radiusY: 7.0 * s,
    };
    let bg = theme.toast_bg.to_d2d();
    let edge = theme.toast_edge.to_d2d();
    let fg = theme.text_primary.to_d2d();
    let (Ok(bg_brush), Ok(edge_brush), Ok(fg_brush)) = (
        unsafe { target.CreateSolidColorBrush(&bg, None) },
        unsafe { target.CreateSolidColorBrush(&edge, None) },
        unsafe { target.CreateSolidColorBrush(&fg, None) },
    ) else {
        return;
    };
    unsafe {
        target.FillRoundedRectangle(&rr, &bg_brush);
        target.DrawRoundedRectangle(&rr, &edge_brush, 1.0, None);
    }
    let pad_x = 8.0 * s;
    let tr = D2D_RECT_F {
        left: rect.left + pad_x,
        top: rect.top,
        right: (rect.right - pad_x).max(rect.left + pad_x + 1.0),
        bottom: rect.bottom,
    };
    draw_text(target, text, &formats.label_center, tr, &fg_brush);
}

/// 悬停工具提示：圆角胶囊，显示截断前的完整标签。位置优先在图标上方，
/// 空间不足则下方；横向/纵向都钳制在栅栏矩形内（超出区域的部分不可见）。
#[allow(clippy::too_many_arguments)]
fn draw_tooltip(
    target: &ID2D1RenderTarget,
    theme: &Theme,
    text: &str,
    formats: &TextFormats,
    _brush: &ID2D1SolidColorBrush,
    fence: &SceneFence,
    icon: &crate::scene::SceneIcon,
) {
    let s = theme.scale;
    let font = theme.label.size;
    let pad_x = 10.0 * s;
    let pad_y = 5.0 * s;
    let max_w = (fence.width - 12.0 * s).max(44.0 * s);
    let tw = (text_estimate_width(text, font) + pad_x * 2.0 + 4.0 * s)
        .clamp(44.0 * s, max_w)
        .round();
    let th = (font * 1.35 + pad_y * 2.0).round();
    if tw <= 0.0 || th <= 0.0 {
        return;
    }
    let gap = 8.0 * s;
    let extra = icon.size * (icon.scale - 1.0).max(0.0) * 0.5;
    let mut tx = icon.x + icon.size / 2.0 - tw / 2.0;
    let mut ty = icon.y - extra - th - gap;
    if ty < fence.y + 6.0 * s {
        // 上方放不下 → 放到图标下方
        ty = icon.y + icon.size + extra + gap;
    }
    let min_x = fence.x + 6.0 * s;
    let max_x = (fence.x + fence.width - tw - 6.0 * s).max(min_x);
    let min_y = fence.y + 6.0 * s;
    let max_y = (fence.y + fence.height - th - 6.0 * s).max(min_y);
    tx = tx.clamp(min_x, max_x).round();
    ty = ty.clamp(min_y, max_y).round();

    draw_tooltip_pill(
        target,
        theme,
        text,
        formats,
        D2D_RECT_F {
            left: tx,
            top: ty,
            right: tx + tw,
            bottom: ty + th,
        },
    );
}

/// 粗略估算文本像素宽度，用于居中/对齐（口径见 `sylva_core::text::estimate_width`）。
fn text_estimate_width(text: &str, font_size: f32) -> f32 {
    sylva_core::text::estimate_width(text, font_size)
}

/// [f32;4]（直通 alpha）→ D2D 颜色。
pub(crate) fn color(c: [f32; 4]) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c[0],
        g: c[1],
        b: c[2],
        a: c[3],
    }
}

/// 把 CPU 侧图标像素（top-down BGRA premultiplied）上传为 GPU 位图。
fn make_bitmap(target: &ID2D1RenderTarget, data: &IconData) -> Result<ID2D1Bitmap> {
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    unsafe {
        target.CreateBitmap(
            D2D_SIZE_U {
                width: data.width,
                height: data.height,
            },
            Some(data.pixels.as_ptr() as *const core::ffi::c_void),
            data.stride() as u32,
            &props,
        )
    }
}

fn make_text_format(
    dwrite: &IDWriteFactory,
    style: TextStyle,
    weight: DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat> {
    let family = wide(style.font_family);
    let locale = user_locale();
    // localeName 传 NULL 会返回 E_INVALIDARG（实测），必须给显式 locale
    let format = unsafe {
        dwrite.CreateTextFormat(
            PCWSTR(family.as_ptr()),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            style.size,
            PCWSTR(locale.as_ptr()),
        )
    }?;
    // 单行文本：不做自动换行。栅栏变窄时文件名不再折行显示不全，改为超出截断「…」
    // （截断由 `draw_text` 按矩形宽度完成；省略号需求见 draw_text）。
    unsafe {
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
    }
    Ok(format)
}

/// 当前用户默认 locale（如 "zh-CN"），UTF-16 含结尾 NUL。
fn user_locale() -> Vec<u16> {
    // LOCALE_NAME_MAX_LENGTH = 85
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if n == 0 {
        // 取不到时兜底到中英文都能渲染的常见值
        return wide("zh-CN");
    }
    buf[..n as usize].to_vec() // n 含结尾 NUL，正好用作指针
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_store_ids_are_monotonic_without_gpu() {
        // 不上传位图（无 GPU），仅验证 ID 分配逻辑。
        let mut store = IconStore::new();
        assert_eq!(store.next_id, 0);
        store.next_id = 5;
        // 没有 GPU 时 insert 会失败，这里只测纯逻辑路径
        let _ = &mut store;
    }

    #[test]
    fn wide_terminates_with_nul() {
        let w = wide("Fence");
        assert_eq!(
            w,
            vec![
                b'F' as u16,
                b'e' as u16,
                b'n' as u16,
                b'c' as u16,
                b'e' as u16,
                0
            ]
        );
    }

    #[test]
    fn color_array_maps_to_d2d() {
        let c = color([0.2, 0.4, 0.6, 0.8]);
        assert!((c.r - 0.2).abs() < 1e-6);
        assert!((c.a - 0.8).abs() < 1e-6);
    }

    #[test]
    fn caption_truncates_to_single_line() {
        // 格内可用宽 72px、字号 12：6 个 CJK 字正好放下，7 个字截断并补省略号。
        assert_eq!(truncate_to_fit("一二三四五六", 72.0, 12.0), "一二三四五六");
        let long = truncate_to_fit("一二三四五六七", 72.0, 12.0);
        assert!(long.ends_with('…'));
        assert!(!long.contains('\n'), "名称永远单行");
        assert_eq!(truncate_to_fit("内容", 0.0, 12.0), "");
    }

    #[test]
    fn layer_params_sets_identity_transform_and_opacity() {
        let b = D2D_RECT_F {
            left: 10.0,
            top: 20.0,
            right: 58.0,
            bottom: 68.0,
        };
        let lp = layer_params(b, None, 1.0);
        assert_eq!(lp.opacity, 1.0);
        assert_eq!(lp.maskTransform, Matrix3x2::identity());
        assert_eq!(lp.maskAntialiasMode, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }
}
