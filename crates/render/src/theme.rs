//! 主题：配色与尺寸（全部物理像素）。
//!
//! 与应用无关：App 层负责把逻辑尺寸 × DPI 换算后填入。
//! 颜色为直通 alpha（straight alpha），绘制时由 D2D 内部转换为预乘。

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// 直通 alpha 的 RGBA 颜色（浮点，0..1）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// 转成 D2D 颜色。
    pub fn to_d2d(&self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

/// 文本样式。
#[derive(Debug, Clone, Copy)]
pub struct TextStyle {
    pub font_family: &'static str,
    pub size: f32,
    pub color: Color,
}

/// 主题：栅栏外观、标题、图标网格与文字。
///
/// 渲染目标固定为 96 DPI（1 DIP = 1 物理像素），因此**全部尺寸都是物理像素**。
/// App 层在 `Theme::default()` 后按 `scale = 系统DPI / 96` 把每个 DIP 度量放大；
/// `scale` 同时供绘制层的固定偏移（按钮留白、控制台边距等）按同一比例缩放，
/// 保证高 DPI 下布局比例一致、文字行列不重叠。
#[derive(Debug, Clone)]
pub struct Theme {
    /// 是否浅色主题（由系统 `AppsUseLightTheme` 或用户设置决定）。
    pub is_light: bool,
    /// DPI 缩放系数（系统 DPI / 96）；默认 1.0 = 100% 缩放。
    pub scale: f32,
    // 栅栏外观
    pub fence_bg: Color,
    pub fence_border: Color,
    pub fence_corner_radius: f32,
    /// 边框描边宽度（物理像素）：常态 1px 细线，选中时用强调色 2px。
    pub fence_border_width: f32,
    /// 模糊背景高斯标准偏差（物理像素，`GaussianBlurEffect::SetStandardDeviation`）。
    pub blur_stddev: f32,
    // 控制中心与通用 Fluent 语义色（双主题完整覆盖，禁止 draw.rs 写死深色常量）
    pub panel_bg: Color,
    pub panel_border: Color,
    pub sidebar_bg: Color,
    pub card_bg: Color,
    pub card_border: Color,
    pub control_bg: Color,
    pub control_hover: Color,
    pub control_active: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    // 强调色（单一来源）：选中框、滑轨、按钮激活态、拨动开关共用。
    pub accent: [f32; 4],
    pub accent_soft: Color,
    pub danger: Color,
    pub danger_soft: Color,
    pub warning: Color,
    pub warning_soft: Color,
    // 视觉层次：栅栏/面板内侧阴影与顶部高光
    pub shadow: Color,
    pub highlight: Color,
    // 桌面文字可读性描边（复杂/高对比壁纸下的 1px 暗/亮晕）
    pub text_halo: Color,
    pub scrollbar_thumb: Color,
    // 底部撤销 toast
    pub toast_bg: Color,
    pub toast_edge: Color,
    pub toast_text: Color,
    // 空栅栏提示与只读锁标
    pub empty_fg: Color,
    pub empty_hint: Color,
    pub read_only_fg: Color,
    // 标题
    /// 栅栏标题（13 semibold）。
    pub fence_title: TextStyle,
    /// 控制中心标题（15 semibold）。
    pub title: TextStyle,
    // 图标
    pub list_row_gap: f32,
    pub list_label_gap: f32,
    // 文字
    pub label: TextStyle,
    /// 辅助说明 / 列头（11）。
    pub detail_size: f32,
}

impl Theme {
    /// 深色主题（默认）。
    pub fn dark() -> Self {
        Self {
            is_light: false,
            scale: 1.0,
            fence_bg: Color::rgba(0.11, 0.13, 0.17, 0.60),
            fence_border: Color::rgba(1.0, 1.0, 1.0, 0.24),
            fence_corner_radius: 12.0,
            fence_border_width: 1.0,
            blur_stddev: 20.0,
            panel_bg: Color::rgba(0.086, 0.098, 0.125, 0.90),
            panel_border: Color::rgba(1.0, 1.0, 1.0, 0.16),
            sidebar_bg: Color::rgba(1.0, 1.0, 1.0, 0.03),
            card_bg: Color::rgba(1.0, 1.0, 1.0, 0.048),
            card_border: Color::rgba(1.0, 1.0, 1.0, 0.09),
            control_bg: Color::rgba(1.0, 1.0, 1.0, 0.075),
            control_hover: Color::rgba(1.0, 1.0, 1.0, 0.14),
            control_active: Color::rgba(1.0, 1.0, 1.0, 0.20),
            text_primary: Color::rgba(1.0, 1.0, 1.0, 0.94),
            text_secondary: Color::rgba(1.0, 1.0, 1.0, 0.66),
            text_muted: Color::rgba(1.0, 1.0, 1.0, 0.44),
            accent: [0.23, 0.51, 0.96, 0.96],
            accent_soft: Color::rgba(0.23, 0.51, 0.96, 0.22),
            danger: Color::rgba(0.97, 0.44, 0.44, 0.96),
            danger_soft: Color::rgba(0.94, 0.27, 0.27, 0.18),
            warning: Color::rgba(0.98, 0.75, 0.14, 0.96),
            warning_soft: Color::rgba(0.96, 0.62, 0.04, 0.18),
            shadow: Color::rgba(0.0, 0.0, 0.0, 0.28),
            highlight: Color::rgba(1.0, 1.0, 1.0, 0.11),
            text_halo: Color::rgba(0.0, 0.0, 0.0, 0.58),
            scrollbar_thumb: Color::rgba(1.0, 1.0, 1.0, 0.38),
            toast_bg: Color::rgba(0.09, 0.10, 0.13, 0.95),
            toast_edge: Color::rgba(1.0, 1.0, 1.0, 0.18),
            toast_text: Color::rgba(1.0, 1.0, 1.0, 0.94),
            empty_fg: Color::rgba(1.0, 1.0, 1.0, 0.22),
            empty_hint: Color::rgba(1.0, 1.0, 1.0, 0.52),
            read_only_fg: Color::rgba(1.0, 1.0, 1.0, 0.64),
            fence_title: TextStyle {
                font_family: "Microsoft YaHei UI",
                size: 13.0,
                color: Color::rgba(1.0, 1.0, 1.0, 0.94),
            },
            title: TextStyle {
                font_family: "Microsoft YaHei UI",
                size: 15.0,
                color: Color::rgba(1.0, 1.0, 1.0, 0.94),
            },
            list_row_gap: 8.0,
            list_label_gap: 10.0,
            label: TextStyle {
                font_family: "Microsoft YaHei UI",
                size: 12.0,
                color: Color::rgba(1.0, 1.0, 1.0, 0.90),
            },
            detail_size: 11.0,
        }
    }

    /// 浅色主题（需求 §7.2.7：完整面板、文字、边框、强调色浅色变体）。
    pub fn light() -> Self {
        Self {
            is_light: true,
            scale: 1.0,
            fence_bg: Color::rgba(0.97, 0.98, 0.99, 0.68),
            fence_border: Color::rgba(0.06, 0.09, 0.16, 0.20),
            fence_corner_radius: 12.0,
            fence_border_width: 1.0,
            blur_stddev: 20.0,
            panel_bg: Color::rgba(0.96, 0.97, 0.99, 0.92),
            panel_border: Color::rgba(0.06, 0.09, 0.16, 0.14),
            sidebar_bg: Color::rgba(0.06, 0.09, 0.16, 0.035),
            card_bg: Color::rgba(1.0, 1.0, 1.0, 0.78),
            card_border: Color::rgba(0.06, 0.09, 0.16, 0.10),
            control_bg: Color::rgba(0.06, 0.09, 0.16, 0.055),
            control_hover: Color::rgba(0.06, 0.09, 0.16, 0.10),
            control_active: Color::rgba(0.06, 0.09, 0.16, 0.15),
            text_primary: Color::rgba(0.06, 0.09, 0.16, 0.92),
            text_secondary: Color::rgba(0.06, 0.09, 0.16, 0.64),
            text_muted: Color::rgba(0.06, 0.09, 0.16, 0.45),
            accent: [0.15, 0.39, 0.92, 0.96],
            accent_soft: Color::rgba(0.15, 0.39, 0.92, 0.14),
            danger: Color::rgba(0.86, 0.15, 0.15, 0.96),
            danger_soft: Color::rgba(0.86, 0.15, 0.15, 0.12),
            warning: Color::rgba(0.80, 0.47, 0.03, 0.96),
            warning_soft: Color::rgba(0.85, 0.47, 0.02, 0.14),
            shadow: Color::rgba(0.06, 0.09, 0.16, 0.12),
            highlight: Color::rgba(1.0, 1.0, 1.0, 0.72),
            text_halo: Color::rgba(1.0, 1.0, 1.0, 0.70),
            scrollbar_thumb: Color::rgba(0.06, 0.09, 0.16, 0.30),
            toast_bg: Color::rgba(0.98, 0.99, 1.0, 0.96),
            toast_edge: Color::rgba(0.06, 0.09, 0.16, 0.14),
            toast_text: Color::rgba(0.06, 0.09, 0.16, 0.92),
            empty_fg: Color::rgba(0.06, 0.09, 0.16, 0.22),
            empty_hint: Color::rgba(0.06, 0.09, 0.16, 0.56),
            read_only_fg: Color::rgba(0.06, 0.09, 0.16, 0.62),
            fence_title: TextStyle {
                font_family: "Microsoft YaHei UI",
                size: 13.0,
                color: Color::rgba(0.06, 0.09, 0.16, 0.92),
            },
            title: TextStyle {
                font_family: "Microsoft YaHei UI",
                size: 15.0,
                color: Color::rgba(0.06, 0.09, 0.16, 0.92),
            },
            list_row_gap: 8.0,
            list_label_gap: 10.0,
            label: TextStyle {
                font_family: "Microsoft YaHei UI",
                size: 12.0,
                color: Color::rgba(0.06, 0.09, 0.16, 0.90),
            },
            detail_size: 11.0,
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_metrics_are_sane() {
        let t = Theme::default();
        assert!(t.fence_border_width > 0.0);
        assert!(t.fence_corner_radius >= 0.0);
        assert!(t.fence_title.size > 0.0 && t.title.size > 0.0);
        assert!(t.detail_size >= 10.0);
        assert!(t.label.size >= t.detail_size);
        assert!(t.title.size > t.fence_title.size);
    }

    #[test]
    fn color_converts_to_d2d_matching_input() {
        let c = Color::rgba(0.2, 0.4, 0.6, 0.8);
        let d = c.to_d2d();
        assert!((d.r - 0.2).abs() < 1e-6);
        assert!((d.a - 0.8).abs() < 1e-6);
    }

    #[test]
    fn light_and_dark_themes_have_distinct_surfaces_and_contrast() {
        let d = Theme::dark();
        let l = Theme::light();
        assert!(!d.is_light && l.is_light);
        assert!(d.panel_bg.r < 0.2 && l.panel_bg.r > 0.85);
        assert!(d.text_primary.r > 0.85 && l.text_primary.r < 0.2);
    }
}
