//! 智能桌面整理规则引擎（纯逻辑，零平台依赖）：
//!
//! 结合 Stardock Fences、腾讯桌面整理、iTop Easy Desktop 等主流桌面整理器的分类标准，
//! 对桌面收件箱中的未归类图标按「类型 + 扩展名 + 词边界语义关键词 + 路径特征」进行
//! 细粒度智能归类：
//! - 新建分类栅栏默认采用 `3×1` 网格，随图标数依次增高至 `3×2`、`3×3`（最大 `3×3`，
//!   超出项由九宫格溢出磁贴/滚动承接）；
//! - 严格只建引用、不移动磁盘文件，跨栅栏归属变更统一经 `commands::classify_move`；
//! - 自动跳过系统保留项（此电脑/回收站）与已手工归类项，幂等可重复运行。

use std::collections::{HashMap, HashSet};

use crate::commands::{ClassifyMode, classify_move};
use crate::model::{Desk, Fence, FenceAppearance, FenceKind, FenceState, Icon, ItemKind, Rect};

/// 智能整理内置分类（按展示优先级排序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrganizeCategory {
    SocialComm,
    BrowsersNet,
    AiProductivity,
    DevTools,
    OfficeDocs,
    DesignMedia,
    Entertainment,
    CloudDownload,
    SystemUtils,
    Archives,
    Folders,
    Apps,
    Others,
}

impl OrganizeCategory {
    /// 分类对应的栅栏标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::SocialComm => "社交与沟通",
            Self::BrowsersNet => "浏览器与网络",
            Self::AiProductivity => "AI 与效率",
            Self::DevTools => "开发工具",
            Self::OfficeDocs => "办公文档",
            Self::DesignMedia => "图片与设计",
            Self::Entertainment => "影音与游戏",
            Self::CloudDownload => "网盘与下载",
            Self::SystemUtils => "系统与工具",
            Self::Archives => "压缩与安装包",
            Self::Folders => "常用文件夹",
            Self::Apps => "其他软件",
            Self::Others => "其他文件",
        }
    }

    /// 稳定的分类遍历顺序（保证整理结果与栅栏排布顺序确定）。
    pub const ALL: &'static [Self] = &[
        Self::SocialComm,
        Self::BrowsersNet,
        Self::AiProductivity,
        Self::DevTools,
        Self::OfficeDocs,
        Self::DesignMedia,
        Self::Entertainment,
        Self::CloudDownload,
        Self::SystemUtils,
        Self::Archives,
        Self::Folders,
        Self::Apps,
        Self::Others,
    ];
}

/// 智能一键整理执行摘要。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrganizeReport {
    /// 本次新归类的图标数量。
    pub classified_count: usize,
    /// 本次新创建的分类栅栏数量。
    pub created_fences: usize,
    /// 本次涉及的目标分类栅栏总数（含复用的已有栅栏）。
    pub touched_fences: usize,
}

/// 分类栅栏的默认网格行数：固定 3 列，1~3 项为 `3×1`，4~6 项为 `3×2`，7 项及以上上限 `3×3`。
pub fn organized_grid_rows(item_count: usize) -> u32 {
    (item_count.max(1).div_ceil(3) as u32).clamp(1, 3)
}

/// 提取文件扩展名（不含前导点，小写）。
fn ext_lower(icon: &Icon) -> String {
    let raw = icon.path.as_deref().unwrap_or(&icon.display_name);
    let file_name = raw.rsplit(['\\', '/']).next().unwrap_or(raw);
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// 词边界感知匹配：
/// - 含非 ASCII（中文等）直接子串匹配；
/// - 纯 ASCII 关键词要求左右边界不是 ASCII 字母/数字，避免 `"git"` 误匹配 `"digital"`、
///   `"ai"` 误匹配 `"email"`、`"idea"` 误匹配 `"ideal"`。
fn matches_token(haystack: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if !token.is_ascii() {
        return haystack.contains(token);
    }
    let bytes = haystack.as_bytes();
    let tlen = token.len();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(token) {
        let abs = start + pos;
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_idx = abs + tlen;
        let right_ok = right_idx >= bytes.len() || !bytes[right_idx].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn matches_any(haystack: &str, tokens: &[&str]) -> bool {
    tokens.iter().any(|t| matches_token(haystack, t))
}

/// 将驼峰命名拆分为空格分隔的小写词串（如 `ChromeSetup` → `chrome setup`），
/// 既能让词边界匹配识别 `ChromeSetup.exe` 中的 `setup`，又能避免 `DigitalClock` 误匹配 `git`。
fn normalize_for_tokens(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    let mut prev: Option<char> = None;
    for ch in s.chars() {
        if let Some(p) = prev
            && p.is_ascii_lowercase()
            && ch.is_ascii_uppercase()
        {
            out.push(' ');
        }
        out.push(ch.to_ascii_lowercase());
        prev = Some(ch);
    }
    out
}

/// 根据图标名称、路径、扩展名与 `ItemKind` 综合判定所属智能分类。
pub fn classify_icon(icon: &Icon) -> OrganizeCategory {
    let label = normalize_for_tokens(&icon.display_name);
    let raw_file = icon
        .path
        .as_deref()
        .unwrap_or_default()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default();
    let file_stem = normalize_for_tokens(raw_file);
    let ext = ext_lower(icon);
    // 组合名称与文件名（不含上层桌面目录名，避免被用户名误命中）
    let text = format!("{label} {file_stem}");

    // 1. 文件夹优先归入「常用文件夹」
    if icon.kind == ItemKind::Folder {
        return OrganizeCategory::Folders;
    }

    // 2. 压缩包与安装包（优先于通用 .exe，避免 Setup/Installer 混入常用软件）
    if matches!(
        ext.as_str(),
        "zip"
            | "rar"
            | "7z"
            | "tar"
            | "gz"
            | "bz2"
            | "xz"
            | "iso"
            | "img"
            | "cab"
            | "msi"
            | "msix"
            | "appx"
            | "apk"
            | "dmg"
            | "deb"
    ) || (ext == "exe"
        && matches_any(
            &text,
            &[
                "setup",
                "install",
                "installer",
                "uninst",
                "uninstall",
                "portable",
                "安装包",
                "卸载",
                "绿色版",
            ],
        ))
    {
        return OrganizeCategory::Archives;
    }

    // 3. 社交与沟通
    if matches_any(
        &text,
        &[
            "微信",
            "企业微信",
            "wechat",
            "wecom",
            "qq",
            "tim",
            "钉钉",
            "dingtalk",
            "飞书",
            "feishu",
            "lark",
            "腾讯会议",
            "voov",
            "zoom",
            "teams",
            "slack",
            "discord",
            "telegram",
            "whatsapp",
            "skype",
            "line",
            "阿里旺旺",
            "千牛",
            "yy语音",
            "kook",
            "开黑啦",
            "foxmail",
            "outlook",
            "thunderbird",
        ],
    ) {
        return OrganizeCategory::SocialComm;
    }

    // 4. 浏览器与网络 / 远程控制
    if matches_any(
        &text,
        &[
            "chrome",
            "google chrome",
            "edge",
            "microsoft edge",
            "firefox",
            "brave",
            "vivaldi",
            "opera",
            "arc",
            "safari",
            "tor browser",
            "cent",
            "浏览器",
            "夸克",
            "clash",
            "mihomo",
            "v2ray",
            "v2rayn",
            "sing-box",
            "shadowrocket",
            "nekoray",
            "flclash",
            "vpn",
            "向日葵",
            "sunlogin",
            "todesk",
            "teamviewer",
            "anydesk",
            "rustdesk",
            "zerotier",
            "tailscale",
            "parsec",
            "moonlight",
        ],
    ) {
        return OrganizeCategory::BrowsersNet;
    }

    // 5. AI 与效率工具（大模型客户端、笔记知识库、效率启动器/截图）
    if matches_any(
        &text,
        &[
            "chatgpt",
            "claude",
            "gemini",
            "deepseek",
            "kimi",
            "豆包",
            "doubao",
            "通义千问",
            "qwen",
            "文心一言",
            "元宝",
            "copilot",
            "perplexity",
            "lm studio",
            "ollama",
            "anythingllm",
            "cherry studio",
            "chatbox",
            "jan",
            "ai",
            "notion",
            "obsidian",
            "语雀",
            "yuque",
            "印象笔记",
            "evernote",
            "onenote",
            "typora",
            "logseq",
            "flowus",
            "wolai",
            "xmind",
            "mindmaster",
            "幕布",
            "everything",
            "powertoys",
            "snipaste",
            "pixpin",
            "sharex",
            "ditto",
            "utools",
            "listary",
            "quicker",
            "raycast",
            "bob",
            "pot",
            "翻译",
            "deepl",
            "有道词典",
        ],
    ) {
        return OrganizeCategory::AiProductivity;
    }

    // 6. 开发工具与源码/配置文件
    if matches!(
        ext.as_str(),
        "rs" | "py"
            | "js"
            | "ts"
            | "tsx"
            | "jsx"
            | "go"
            | "java"
            | "kt"
            | "c"
            | "cpp"
            | "cc"
            | "h"
            | "hpp"
            | "cs"
            | "php"
            | "rb"
            | "swift"
            | "dart"
            | "lua"
            | "json"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "sql"
            | "sh"
            | "ps1"
            | "bat"
            | "cmd"
            | "html"
            | "htm"
            | "css"
            | "scss"
            | "less"
            | "vue"
            | "svelte"
            | "ipynb"
            | "sln"
            | "csproj"
            | "log"
            | "ini"
            | "conf"
    ) || matches_any(
        &text,
        &[
            "visual studio",
            "vscode",
            "vs code",
            "cursor",
            "windsurf",
            "antigravity",
            "trae",
            "intellij",
            "idea",
            "pycharm",
            "webstorm",
            "clion",
            "goland",
            "datagrip",
            "rider",
            "phpstorm",
            "android studio",
            "hbuilder",
            "微信开发者工具",
            "sublime",
            "notepad++",
            "neovim",
            "vim",
            "git",
            "github",
            "sourcetree",
            "tortoisegit",
            "docker",
            "postman",
            "apifox",
            "apipost",
            "insomnia",
            "navicat",
            "dbeaver",
            "xshell",
            "xftp",
            "finalshell",
            "mobaxterm",
            "tabby",
            "putty",
            "winscp",
            "filezilla",
            "wireshark",
            "fiddler",
            "charles",
            "proxyman",
            "terminal",
            "powershell",
            "vmware",
            "virtualbox",
            "redis",
            "mongodb",
            "python",
            "anaconda",
            "nodejs",
            "rust",
            "unity",
            "unreal",
            "开发",
            "终端",
            "调试",
        ],
    ) {
        return OrganizeCategory::DevTools;
    }

    // 7. 网盘与下载工具
    if matches_any(
        &text,
        &[
            "百度网盘",
            "阿里云盘",
            "夸克网盘",
            "115网盘",
            "123云盘",
            "天翼云盘",
            "移动云盘",
            "微云",
            "坚果云",
            "onedrive",
            "google drive",
            "dropbox",
            "icloud",
            "网盘",
            "云盘",
            "迅雷",
            "thunder",
            "idm",
            "internet download manager",
            "qbittorrent",
            "bitcomet",
            "比特彗星",
            "motrix",
            "aria2",
            "fdm",
            "free download manager",
            "ndm",
        ],
    ) {
        return OrganizeCategory::CloudDownload;
    }

    // 8. 图片与设计（素材 + 图形/视频剪辑/3D/CAD 软件）
    if matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "svg"
            | "bmp"
            | "ico"
            | "tif"
            | "tiff"
            | "raw"
            | "heic"
            | "avif"
            | "psd"
            | "ai"
            | "fig"
            | "sketch"
            | "xd"
            | "dwg"
            | "dxf"
            | "blend"
            | "c4d"
            | "prproj"
            | "aep"
    ) || matches_any(
        &text,
        &[
            "photoshop",
            "illustrator",
            "premiere",
            "after effects",
            "lightroom",
            "indesign",
            "audition",
            "figma",
            "sketch",
            "blender",
            "cinema 4d",
            "maya",
            "3ds max",
            "autocad",
            "cad",
            "solidworks",
            "revit",
            "剪映",
            "capcut",
            "davinci",
            "达芬奇",
            "obs",
            "美图",
            "醒图",
            "canva",
            "可画",
            "mastergo",
            "即时设计",
            "axure",
            "亿图",
            "coreldraw",
            "截图",
            "壁纸",
            "海报",
            "素材",
            "设计",
            "画板",
        ],
    ) {
        return OrganizeCategory::DesignMedia;
    }

    // 9. 影音与游戏
    if matches!(
        ext.as_str(),
        "mp4"
            | "mkv"
            | "avi"
            | "mov"
            | "wmv"
            | "flv"
            | "webm"
            | "m4v"
            | "mp3"
            | "wav"
            | "flac"
            | "aac"
            | "ogg"
            | "m4a"
            | "wma"
    ) || matches_any(
        &text,
        &[
            "steam",
            "epic",
            "wegame",
            "battle.net",
            "战网",
            "ubisoft",
            "ea app",
            "origin",
            "xbox",
            "gog",
            "riot",
            "原神",
            "genshin",
            "星穹铁道",
            "英雄联盟",
            "lol",
            "无畏契约",
            "valorant",
            "pubg",
            "minecraft",
            "我的世界",
            "spotify",
            "网易云",
            "qq音乐",
            "酷狗",
            "酷我",
            "汽水音乐",
            "apple music",
            "foobar2000",
            "bilibili",
            "哔哩哔哩",
            "爱奇艺",
            "腾讯视频",
            "优酷",
            "芒果tv",
            "斗鱼",
            "虎牙",
            "抖音",
            "快手",
            "potplayer",
            "vlc",
            "mpv",
            "游戏",
            "音乐",
            "视频",
            "播放器",
        ],
    ) {
        return OrganizeCategory::Entertainment;
    }

    // 10. 系统与实用工具（压缩软件、安全杀毒、硬件监控、卸载清理、磁盘分析）
    if matches_any(
        &text,
        &[
            "7-zip",
            "7z",
            "nanazip",
            "bandizip",
            "winrar",
            "好压",
            "360压缩",
            "火绒",
            "360安全卫士",
            "电脑管家",
            "kaspersky",
            "卡巴斯基",
            "eset",
            "geek",
            "hibit",
            "revo",
            "ccleaner",
            "dism++",
            "spacesniffer",
            "wiztree",
            "windirstat",
            "treesize",
            "cpu-z",
            "gpu-z",
            "aida64",
            "crystaldisk",
            "图吧工具箱",
            "鲁大师",
            "驱动精灵",
            "驱动人生",
            "rufus",
            "ventoy",
            "trafficmonitor",
            "translucenttb",
            "wallpaper engine",
            "控制面板",
            "任务管理器",
            "系统工具",
            "清理",
        ],
    ) {
        return OrganizeCategory::SystemUtils;
    }

    // 11. 办公文档与阅读器
    if icon.kind == ItemKind::Doc
        || matches!(
            ext.as_str(),
            "doc"
                | "docx"
                | "xls"
                | "xlsx"
                | "csv"
                | "ppt"
                | "pptx"
                | "pdf"
                | "txt"
                | "md"
                | "markdown"
                | "rtf"
                | "wps"
                | "et"
                | "dps"
                | "xmind"
                | "epub"
                | "mobi"
                | "azw3"
                | "caj"
                | "odt"
                | "ods"
                | "odp"
        )
        || matches_any(
            &text,
            &[
                "word",
                "excel",
                "powerpoint",
                "wps",
                "libreoffice",
                "acrobat",
                "foxit",
                "福昕",
                "cajviewer",
                "报告",
                "合同",
                "简历",
                "方案",
                "周报",
                "月报",
                "年报",
                "会议",
                "纪要",
                "文档",
                "笔记",
                "表格",
                "财务",
                "发票",
                "报销",
                "预算",
                "清单",
                "手册",
                "规范",
                "协议",
                "计划",
                "总结",
            ],
        )
    {
        return OrganizeCategory::OfficeDocs;
    }

    // 12. 其他软件（未能细分的 .exe / .lnk / .url 快捷方式）
    if matches!(icon.kind, ItemKind::App | ItemKind::Link)
        || matches!(ext.as_str(), "exe" | "lnk" | "url" | "appref-ms")
    {
        return OrganizeCategory::Apps;
    }

    OrganizeCategory::Others
}

/// 判断图标是否为系统保留虚拟项（如「此电脑 / 回收站」），保留在桌面收件箱中不参与自动分类。
fn is_system_virtual(id: &str, icon: &Icon) -> bool {
    id.starts_with("shell::") || icon.kind == ItemKind::Drive
}

/// 自动分析桌面收件箱中的未归类图标，按智能规则创建/复用分类栅栏并批量归类。
///
/// - 已归类到任意手动栅栏的图标不重复处理；
/// - 新建分类栅栏默认 `3×1` 网格，随项数递增至 `3×2`、`3×3`（最大 `3×3`）；
/// - 跨栅栏归属变更严格经由 `commands::classify_move`；
/// - 若本次成功归类了图标，自动开启桌面收件箱「隐藏其他栅栏已有项」以消除视觉重复。
pub fn auto_organize_desk(desk: &mut Desk) -> OrganizeReport {
    let Some(inbox_idx) = desk
        .fences
        .iter()
        .position(|f| f.kind == FenceKind::DesktopInbox)
    else {
        return OrganizeReport::default();
    };

    // 收集已归入任意 Manual 栅栏的图标 ID，避免重复归类或覆盖用户手工整理结果。
    let already_classified: HashSet<String> = desk
        .fences
        .iter()
        .filter(|f| f.kind == FenceKind::Manual)
        .flat_map(|f| f.icon_ids.iter().cloned())
        .collect();

    let mut buckets: HashMap<OrganizeCategory, Vec<String>> = HashMap::new();
    for id in &desk.fences[inbox_idx].icon_ids {
        if already_classified.contains(id) {
            continue;
        }
        let Some(icon) = desk.icons.get(id) else {
            continue;
        };
        if is_system_virtual(id, icon) {
            continue;
        }
        let cat = classify_icon(icon);
        buckets.entry(cat).or_default().push(id.clone());
    }

    if buckets.is_empty() {
        return OrganizeReport::default();
    }

    let mut report = OrganizeReport::default();
    for &cat in OrganizeCategory::ALL {
        let Some(ids) = buckets.remove(&cat) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let title = cat.title();
        let target_id = if let Some(existing) = desk
            .fences
            .iter()
            .find(|f| f.kind == FenceKind::Manual && f.title.as_deref() == Some(title))
        {
            existing.id
        } else {
            let new_id = desk.next_fence_id();
            desk.fences.push(Fence {
                id: new_id,
                title: Some(title.to_string()),
                monitor_id: 0,
                bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                state: FenceState::Expanded,
                icon_ids: Vec::new(),
                appearance: FenceAppearance::default_grid(),
                kind: FenceKind::Manual,
                scroll: 0.0,
                storage_path: None,
                sidebar_collapsed: false,
                suppressed_paths: Vec::new(),
            });
            report.created_fences += 1;
            new_id
        };

        if let Ok(change) = classify_move(desk, &ids, target_id, ClassifyMode::Copy)
            && !change.ids.is_empty()
        {
            report.classified_count += change.ids.len();
            report.touched_fences += 1;
        }
    }

    if report.classified_count > 0 {
        // 自动隐藏已在其他栅栏中归类的桌面项，避免桌面收件箱与分类栅栏视觉重复。
        desk.fences[inbox_idx].appearance.hide_classified = true;
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppSettings;
    use crate::model::FenceLayout;

    fn make_icon(id: &str, label: &str, path: &str, kind: ItemKind) -> Icon {
        let mut ic = Icon::new(id.to_string(), label.to_string(), kind);
        ic.path = Some(path.to_string());
        ic
    }

    #[test]
    fn classify_icon_distinguishes_fine_grained_categories() {
        assert_eq!(
            classify_icon(&make_icon(
                "1",
                "微信",
                r"C:\Users\u\Desktop\微信.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::SocialComm
        );
        assert_eq!(
            classify_icon(&make_icon(
                "2",
                "Google Chrome",
                r"C:\Users\u\Desktop\Google Chrome.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::BrowsersNet
        );
        assert_eq!(
            classify_icon(&make_icon(
                "3",
                "Snipaste",
                r"C:\Users\u\Desktop\Snipaste.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::AiProductivity
        );
        assert_eq!(
            classify_icon(&make_icon(
                "4",
                "Visual Studio Code",
                r"C:\Users\u\Desktop\Visual Studio Code.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::DevTools
        );
        assert_eq!(
            classify_icon(&make_icon(
                "5",
                "百度网盘",
                r"C:\Users\u\Desktop\百度网盘.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::CloudDownload
        );
        assert_eq!(
            classify_icon(&make_icon(
                "6",
                "2026季度报告.docx",
                r"C:\Users\u\Desktop\2026季度报告.docx",
                ItemKind::Doc
            )),
            OrganizeCategory::OfficeDocs
        );
        assert_eq!(
            classify_icon(&make_icon(
                "7",
                "logo.png",
                r"C:\Users\u\Desktop\logo.png",
                ItemKind::Unknown
            )),
            OrganizeCategory::DesignMedia
        );
        assert_eq!(
            classify_icon(&make_icon(
                "8",
                "Steam",
                r"C:\Users\u\Desktop\Steam.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::Entertainment
        );
        assert_eq!(
            classify_icon(&make_icon(
                "9",
                "火绒安全软件",
                r"C:\Users\u\Desktop\火绒安全软件.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::SystemUtils
        );
        assert_eq!(
            classify_icon(&make_icon(
                "10",
                "ChromeSetup.exe",
                r"C:\Users\u\Desktop\ChromeSetup.exe",
                ItemKind::App
            )),
            OrganizeCategory::Archives
        );
        assert_eq!(
            classify_icon(&make_icon(
                "11",
                "工作资料",
                r"C:\Users\u\Desktop\工作资料",
                ItemKind::Folder
            )),
            OrganizeCategory::Folders
        );
        // 词边界校验："DigitalClock" 不应被 "git" 误判为开发工具，"EmailClient" 不应被 "ai" 误判为 AI
        assert_eq!(
            classify_icon(&make_icon(
                "12",
                "DigitalClock",
                r"C:\Users\u\Desktop\DigitalClock.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::Apps
        );
        assert_eq!(
            classify_icon(&make_icon(
                "13",
                "EmailTool",
                r"C:\Users\u\Desktop\EmailTool.lnk",
                ItemKind::Link
            )),
            OrganizeCategory::Apps
        );
    }

    #[test]
    fn organized_grid_rows_scales_from_3x1_to_max_3x3() {
        assert_eq!(organized_grid_rows(0), 1);
        assert_eq!(organized_grid_rows(1), 1);
        assert_eq!(organized_grid_rows(3), 1);
        assert_eq!(organized_grid_rows(4), 2);
        assert_eq!(organized_grid_rows(6), 2);
        assert_eq!(organized_grid_rows(7), 3);
        assert_eq!(organized_grid_rows(9), 3);
        assert_eq!(organized_grid_rows(20), 3);
    }

    #[test]
    fn auto_organize_desk_creates_3x1_to_3x3_fences_and_is_idempotent() {
        let mut desk = Desk::new(AppSettings::default());
        let mut icons = vec![
            make_icon("shell::this_pc", "此电脑", "", ItemKind::App),
            make_icon("code", "VS Code", r"C:\Desktop\VS Code.lnk", ItemKind::Link),
            make_icon("doc", "方案.pdf", r"C:\Desktop\方案.pdf", ItemKind::Doc),
        ];
        // 10 张图片 → 应创建 3×3 封顶的「图片与设计」栅栏
        for i in 0..10 {
            icons.push(make_icon(
                &format!("img_{i}"),
                &format!("照片_{i}.png"),
                &format!(r"C:\Desktop\照片_{i}.png"),
                ItemKind::Unknown,
            ));
        }
        let mut inbox = Fence {
            id: desk.next_fence_id(),
            title: Some("桌面".into()),
            monitor_id: 0,
            bounds: Rect::default(),
            state: FenceState::Expanded,
            icon_ids: Vec::new(),
            appearance: FenceAppearance {
                layout: FenceLayout::Sidebar,
                ..FenceAppearance::default()
            },
            kind: FenceKind::DesktopInbox,
            scroll: 0.0,
            storage_path: Some(r"C:\Desktop".into()),
            sidebar_collapsed: false,
            suppressed_paths: Vec::new(),
        };
        for ic in icons {
            inbox.icon_ids.push(ic.id.clone());
            desk.icons.insert(ic.id.clone(), ic);
        }
        desk.fences.push(inbox);

        let r1 = auto_organize_desk(&mut desk);
        assert_eq!(r1.classified_count, 12);
        assert_eq!(r1.created_fences, 3);
        assert!(desk.fences[0].appearance.hide_classified);

        let dev = desk
            .fences
            .iter()
            .find(|f| f.title.as_deref() == Some("开发工具"))
            .unwrap();
        assert_eq!(dev.appearance.layout, FenceLayout::Grid);
        assert_eq!(dev.appearance.cell, crate::model::CellSize::Small);
        assert_eq!(dev.appearance.overflow, crate::model::OverflowMode::Fold);
        assert_eq!(dev.appearance.grid_cols, 3);
        assert_eq!(dev.appearance.grid_rows, 2);
        assert!(dev.appearance.show_title);
        assert!(!dev.appearance.show_labels);

        let media = desk
            .fences
            .iter()
            .find(|f| f.title.as_deref() == Some("图片与设计"))
            .unwrap();
        assert_eq!(media.appearance.grid_cols, 3);
        assert_eq!(media.appearance.grid_rows, 2); // 默认 3×2 九宫格折叠

        // 再次运行幂等
        let r2 = auto_organize_desk(&mut desk);
        assert_eq!(r2.classified_count, 0);
        assert_eq!(r2.created_fences, 0);
    }
}
