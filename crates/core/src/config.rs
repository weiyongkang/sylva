//! 应用级设置与「加载后归一化」。
//!
//! 具体存储后端（JSON / redb）不在这里实现——见 `crate::storage` 的契约；
//! 本模块只保留与平台无关的设置类型和版本迁移逻辑。

use serde::{Deserialize, Serialize};

use crate::model::Desk;

/// 界面外观主题模式（深色 / 浅色 / 跟随 Windows 系统主题）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

/// 全局设置，随 `Desk` 一起持久化。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// 是否显示未分组图标区。
    pub show_free_area: bool,
    /// 未分组图标区高度（逻辑 px）。
    pub free_area_height: f32,
    pub hotkeys: HotkeyConfig,
    /// 是否开机自启。
    pub autostart: bool,
    /// 是否允许栅栏相互叠加（关闭时移动/缩放强制保持间距）。
    #[serde(default)]
    pub allow_fence_overlap: bool,
    /// 栅栏之间的最小间距（逻辑 px）。
    #[serde(default = "default_fence_gap")]
    pub fence_gap: f32,
    /// 栅栏离屏幕/工作区边缘的安全留白（逻辑 px）。
    #[serde(default = "default_desktop_inset")]
    pub desktop_inset: f32,
    /// 主题模式：跟随系统 / 深色 / 浅色。
    #[serde(default)]
    pub theme_mode: ThemeMode,
    /// 是否锁定所有栅栏的位置与尺寸（防止日常操作误拖/误缩放，图标交互不受影响）。
    #[serde(default)]
    pub lock_fences: bool,
    /// 双击桌面空白处是否切换 Quick Hide（快速隐藏/恢复所有栅栏）。
    #[serde(default = "default_true")]
    pub double_click_hide: bool,
    /// 是否在桌面收件箱中显示系统虚拟图标（此电脑 / 回收站）。
    #[serde(default = "default_true")]
    pub show_system_icons: bool,
    /// 是否已关闭首次启动轻引导提示。
    #[serde(default)]
    pub onboarding_dismissed: bool,
}

fn default_true() -> bool {
    true
}

fn default_fence_gap() -> f32 {
    12.0
}

fn default_desktop_inset() -> f32 {
    12.0
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            show_free_area: true,
            free_area_height: 90.0,
            hotkeys: HotkeyConfig::default(),
            autostart: false,
            allow_fence_overlap: false,
            fence_gap: 12.0,
            desktop_inset: 12.0,
            theme_mode: ThemeMode::System,
            lock_fences: false,
            double_click_hide: true,
            show_system_icons: true,
            onboarding_dismissed: false,
        }
    }
}

/// 全局热键配置。值为可解析的键位描述（如 `"Ctrl+Alt+T"`）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub console: Option<String>,
    pub quick_hide: Option<String>,
    pub quit: Option<String>,
    pub collapse_all: Option<String>,
    pub expand_all: Option<String>,
    pub search: Option<String>,
}

/// 可自定义的全局热键动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    Console = 0,
    QuickHide = 1,
    Search = 2,
    Quit = 3,
}

impl HotkeyAction {
    pub const ALL: [HotkeyAction; 4] = [Self::Console, Self::QuickHide, Self::Search, Self::Quit];

    pub fn from_index(idx: u8) -> Option<Self> {
        match idx {
            0 => Some(Self::Console),
            1 => Some(Self::QuickHide),
            2 => Some(Self::Search),
            3 => Some(Self::Quit),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Console => "打开 / 关闭控制中心",
            Self::QuickHide => "快速隐藏全部栅栏",
            Self::Search => "打开全局图标搜索",
            Self::Quit => "安全退出并恢复桌面",
        }
    }

    pub fn default_spec(self) -> &'static str {
        match self {
            Self::Console => "Ctrl+Shift+T",
            Self::QuickHide => "Ctrl+Shift+H",
            Self::Search => "Ctrl+Shift+F",
            Self::Quit => "Ctrl+Shift+F10",
        }
    }
}

impl HotkeyConfig {
    pub fn spec(&self, action: HotkeyAction) -> &str {
        let custom = match action {
            HotkeyAction::Console => self.console.as_deref(),
            HotkeyAction::QuickHide => self.quick_hide.as_deref(),
            HotkeyAction::Search => self.search.as_deref(),
            HotkeyAction::Quit => self.quit.as_deref(),
        };
        custom
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| action.default_spec())
    }

    pub fn set_spec(&mut self, action: HotkeyAction, spec: Option<String>) {
        match action {
            HotkeyAction::Console => self.console = spec,
            HotkeyAction::QuickHide => self.quick_hide = spec,
            HotkeyAction::Search => self.search = spec,
            HotkeyAction::Quit => self.quit = spec,
        }
    }

    pub fn reset_defaults(&mut self) {
        self.console = None;
        self.quick_hide = None;
        self.search = None;
        self.quit = None;
    }
}

/// 修饰键位掩码（与 Win32 `MOD_ALT/MOD_CONTROL/MOD_SHIFT/MOD_WIN` 一致）。
pub const HK_MOD_ALT: u32 = 0x0001;
pub const HK_MOD_CTRL: u32 = 0x0002;
pub const HK_MOD_SHIFT: u32 = 0x0004;
pub const HK_MOD_WIN: u32 = 0x0008;

/// 将快捷键描述串（如 `"Ctrl+Alt+T"`、`"Ctrl+Shift+F10"`）解析为 `(mods, vk)`。
/// 至少需包含一个修饰键和一个有效主键（A-Z / 0-9 / F1-F12 / Space）。
pub fn parse_hotkey(spec: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut vk: Option<u32> = None;
    for raw in spec.split('+') {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        let upper = tok.to_ascii_uppercase();
        match upper.as_str() {
            "CTRL" | "CONTROL" => mods |= HK_MOD_CTRL,
            "ALT" => mods |= HK_MOD_ALT,
            "SHIFT" => mods |= HK_MOD_SHIFT,
            "WIN" | "SUPER" => mods |= HK_MOD_WIN,
            "SPACE" => vk = Some(0x20),
            _ if upper.len() == 1 => {
                let b = upper.as_bytes()[0];
                if b.is_ascii_uppercase() || b.is_ascii_digit() {
                    vk = Some(b as u32);
                } else {
                    return None;
                }
            }
            _ if upper.starts_with('F') => {
                let n: u32 = upper[1..].parse().ok()?;
                if (1..=12).contains(&n) {
                    vk = Some(0x70 + (n - 1));
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let key = vk?;
    if mods == 0 {
        return None;
    }
    Some((mods, key))
}

/// 将 `(mods, vk)` 格式化为规范快捷键串（如 `"Ctrl+Alt+T"`）。
pub fn format_hotkey(mods: u32, vk: u32) -> Option<String> {
    if mods == 0 {
        return None;
    }
    let key_name = match vk {
        0x20 => "Space".to_string(),
        0x30..=0x39 | 0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x70..=0x7B => format!("F{}", vk - 0x70 + 1),
        _ => return None,
    };
    let mut parts = Vec::with_capacity(4);
    if mods & HK_MOD_CTRL != 0 {
        parts.push("Ctrl");
    }
    if mods & HK_MOD_ALT != 0 {
        parts.push("Alt");
    }
    if mods & HK_MOD_SHIFT != 0 {
        parts.push("Shift");
    }
    if mods & HK_MOD_WIN != 0 {
        parts.push("Win");
    }
    let mut out = parts.join("+");
    out.push('+');
    out.push_str(&key_name);
    Some(out)
}

/// 加载后的统一归一化：版本迁移 + 数据校验。
///
/// 所有存储后端（JSON / redb / 内存）在反序列化后都必须调用，保证迁移与校验只有一处实现。
pub fn normalize(mut desk: Desk) -> Desk {
    migrate(&mut desk);
    desk.validate();
    desk
}

/// 版本迁移：结构变化时在此按版本推进。
///
/// 规则：永远向前迁移；每次发布新结构时新增一段 `if desk.version < N`。
fn migrate(desk: &mut Desk) {
    // v1 → v2：把旧版 `Icon.added` 迁移为显式来源字段；同时保持旧字段同步，
    // 让配置仍可被旧版本读取。同时初始化撤销队列/抑制路径的默认值。
    desk.version = desk.version.max(4);
    for icon in desk.icons.values_mut() {
        if icon.added {
            icon.origin = crate::model::ItemOrigin::Collected;
        } else if icon.origin == crate::model::ItemOrigin::Collected {
            icon.added = true;
        }
    }
    // 抑制路径按小写保存，保证 Windows 大小写不敏感匹配。
    for fence in &mut desk.fences {
        // v2 → v3：有链接目录的旧栅栏视为文件夹门户；空白栅栏保持 Manual。
        // 桌面收件箱由 app 层根据桌面路径识别（core 不依赖 Shell）。
        if fence.kind == crate::model::FenceKind::Manual && fence.storage_path.is_some() {
            fence.kind = crate::model::FenceKind::FolderPortal;
        }
        for path in &mut fence.suppressed_paths {
            *path = path.to_ascii_lowercase();
        }
        // v3 → v4：裸 icon_size（32/48/64）迁移为单元格档位。一个档位同时决定
        // 格宽/格高/图标/名称行，避免"三档只有图标变、其余靠猜"。
        if let Some(icon) = fence.appearance.legacy_icon_size.take() {
            fence.appearance.cell = crate::model::CellSize::nearest(icon);
        }
    }
    desk.undo.clamp();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Fence, FenceAppearance, FenceKind, FenceState, Rect};

    fn fence(storage: Option<&str>) -> Fence {
        Fence {
            id: 1,
            title: Some("旧栅栏".into()),
            monitor_id: 0,
            bounds: Rect::default(),
            state: FenceState::Expanded,
            icon_ids: Vec::new(),
            appearance: FenceAppearance::default(),
            kind: FenceKind::Manual,
            scroll: 0.0,
            storage_path: storage.map(str::to_string),
            sidebar_collapsed: false,
            suppressed_paths: vec!["C:\\Temp\\X".into()],
        }
    }

    #[test]
    fn legacy_storage_path_becomes_folder_portal() {
        let mut desk = Desk::new(AppSettings::default());
        desk.fences.push(fence(Some(r"D:\Portal")));
        let desk = normalize(desk);
        assert_eq!(desk.version, 4);
        assert_eq!(desk.fences[0].kind, FenceKind::FolderPortal);
        assert_eq!(desk.fences[0].suppressed_paths[0], "c:\\temp\\x");
    }

    #[test]
    fn legacy_icon_size_migrates_to_cell_tier() {
        let mut desk = Desk::new(AppSettings::default());
        let mut f = fence(None);
        f.appearance.legacy_icon_size = Some(64.0);
        desk.fences.push(f);
        let desk = normalize(desk);
        assert_eq!(
            desk.fences[0].appearance.cell,
            crate::model::CellSize::Large
        );
        assert_eq!(desk.fences[0].appearance.legacy_icon_size, None);
    }

    #[test]
    fn blank_fence_stays_manual() {
        let mut desk = Desk::new(AppSettings::default());
        desk.fences.push(fence(None));
        let desk = normalize(desk);
        assert_eq!(desk.fences[0].kind, FenceKind::Manual);
    }

    #[test]
    fn theme_mode_serde_defaults_to_system() {
        let legacy_json = r#"{"autostart":false,"allow_fence_overlap":false}"#;
        let parsed: AppSettings = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.theme_mode, ThemeMode::System);
        let roundtrip = serde_json::to_string(&AppSettings {
            theme_mode: ThemeMode::Light,
            ..AppSettings::default()
        })
        .unwrap();
        let parsed2: AppSettings = serde_json::from_str(&roundtrip).unwrap();
        assert_eq!(parsed2.theme_mode, ThemeMode::Light);
    }

    #[test]
    fn hotkey_parse_and_format_roundtrip() {
        assert_eq!(
            parse_hotkey("Ctrl+Alt+T"),
            Some((HK_MOD_CTRL | HK_MOD_ALT, b'T' as u32))
        );
        assert_eq!(
            parse_hotkey("ctrl + shift + f10"),
            Some((HK_MOD_CTRL | HK_MOD_SHIFT, 0x79))
        );
        assert_eq!(parse_hotkey("T"), None);
        assert_eq!(parse_hotkey("Ctrl+"), None);
        assert_eq!(
            format_hotkey(HK_MOD_CTRL | HK_MOD_ALT, b'F' as u32).as_deref(),
            Some("Ctrl+Alt+F")
        );
        assert_eq!(
            format_hotkey(HK_MOD_CTRL | HK_MOD_SHIFT, 0x79).as_deref(),
            Some("Ctrl+Shift+F10")
        );
    }
}
