<div align="center">

<img src="assets/sylva.ico" alt="Sylva Logo" width="84" height="84" />

# Sylva

**原生 Rust 打造的 Windows 10/11 现代桌面栅栏整理器**

**轻量 · 零空闲 CPU · 真 GPU 毛玻璃 · 只引用不移动 · 智能一键整理**

[简体中文](README.md) · [English](README_EN.md)

[![CI](https://github.com/weiyongkang/sylva/actions/workflows/ci.yml/badge.svg)](https://github.com/weiyongkang/sylva/actions/workflows/ci.yml)
[![Release](https://github.com/weiyongkang/sylva/actions/workflows/release.yml/badge.svg)](https://github.com/weiyongkang/sylva/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

</div>

---

## ✨ 为什么选择 Sylva？

市面上许多桌面整理工具要么臃肿耗电、要么带广告弹窗，甚至会悄悄移动你的磁盘文件导致快捷方式失效或同步冲突。**Sylva** 从第一行代码开始就坚持**原生性能、数据绝对安全与 Windows 11 Fluent 视觉美学**：

- 🚀 **极致轻量，空闲 0% CPU**：100% 原生 Rust（无 Electron、无 WebView、无 C#/.NET 运行时），事件驱动渲染，空闲时不触发任何重绘，工作集修剪后常驻内存保持在个位数 MB 量级。
- 🧊 **真·GPU 实时毛玻璃**：基于 `Windows.UI.Composition` + Direct2D / DirectWrite 与 DWM GPU `BackdropBlur` 实时合成（绝不使用截图模拟模糊或 CPU 高斯模糊），原生 Per-Monitor v2 高 DPI 锐利渲染。
- 🛡️ **只引用、不移动、绝不误删**：所有栅栏仅持有路径引用，磁盘文件物理位置丝毫不变；移除操作仅删引用且跨重启可撤销，系统原生右键「删除」动词自动隐藏防误删。
- 🔄 **三重崩溃恢复兜底**：主进程 RAII + 独立恢复守卫进程（`--recovery-guard`）+ `recovery.marker` 启动自愈；即使进程被强制结束，真实桌面图标也能瞬间自动恢复。不注入 DLL，低风险接管 `WorkerW / DefView`，与 Wallpaper Engine 完美共存。
- 🗄️ **ACID 事务持久化**：默认采用纯 Rust 嵌入式存储引擎 `redb` 单事务提交，批量操作前自动生成布局快照并支持一键回滚，配置支持 JSON 一键导入/导出，数据完全便携存放在同级 `data/` 目录。

---

## 🎯 核心功能一览

### 1. 智能一键整理（13 大细粒度分类 + 左右美学分区）
- 内置针对中英文 Windows 桌面深度调优的 **13 类语义 + 扩展名分类规则引擎**（支持驼峰分词与词边界防误判）：
  > 社交与沟通 · 浏览器与网络 · AI 与效率 · 开发工具 · 办公文档 · 图片与设计 · 影音与游戏 · 网盘与下载 · 系统与工具 · 压缩与安装包 · 常用文件夹 · 其他软件 · 其他文件
- 一键整理自动按**左右美学分区**排布：默认列表布局的「桌面」收件箱固定在左上角（`1/4 屏宽 × 1/4 屏高`），其余 `3×2` 小图标九宫格折叠分类栅栏在右侧从右向左齐边填充，留出纯净的中央壁纸视野；整理前自动创建快照，不满意可一键还原。

### 2. 三类栅栏 × 三种现代布局
| 栅栏类型 | 说明 |
| --- | --- |
| **手动分类栅栏** | 自由拖入文件/文件夹/快捷方式，支持跨栅栏移动、`Ctrl` 复制、栅栏内拖拽排序、批量清理失效引用 |
| **桌面收件箱** | 用户桌面 + 公共桌面的实时只读镜像，支持置顶「此电脑 / 回收站」及「隐藏其他栅栏已有项」视图过滤 |
| **文件夹门户** | 将任意磁盘文件夹实时映射为桌面栅栏，目录增删改事件驱动秒级同步 |

- **网格布局**：默认小尺寸 `3×2` + 九宫格溢出折叠 + 隐藏图标名称（悬停自动弹出 Fluent 圆角名称胶囊），支持小/中/大三档与 `8×8` 固定行列自由切换。
- **列表布局**：默认 `1/4 屏宽 × 1/4 屏高`，含名称/类型/修改日期/大小四列、隔行微弱斑马纹与 Win11 左侧 3px 强调色选中条。
- **侧边栏 Dock**：支持顶/左/右停靠与平滑连续放大动效，保留桌面安全区边距。

### 3. 自然流畅的交互体验
- **完整双向拖放**：支持从资源管理器拖入/拖出文件；从普通栅栏将图标拖到桌面空白处松手，自动从该栅栏移出并在桌面收件箱恢复显示。
- **原生系统右键菜单**：桌面空白右键与栅栏图标右键均完整保留 Windows 原生 Shell 菜单（含「新建」「属性」「打开方式」及第三方扩展），仅在分隔线末尾追加常驻 `Sylva` 子菜单。
- **Spotlight 全局搜索 (`Ctrl+Shift+F`)**：顶部浮层实时下拉检索全部桌面与栅栏图标，方向键选择、回车直达。
- **磁吸对齐与快速隐藏**：拖动/缩放时自动显示 1px 主题色对齐参考线与 Fluent 尺寸徽标（按住 `Alt` 临时关闭吸附）；支持双击桌面空白快速隐藏/显示全部栅栏、双击标题折叠与悬停自动展开。
- **多显示器与双主题控制中心 (`Ctrl+Shift+T`)**：支持「跟随系统 / 深色 / 浅色」实时切换，多显示器拓扑记忆与拔插自动归位，支持 4 组全局热键可视化录制与冲突检测、一键将外观应用到全部栅栏、锁定布局防误触。

---

## ⌨️ 默认快捷键

> 所有全局热键均可在控制中心「恢复与快捷键」页点击录制自定义。

| 快捷键 / 手势 | 功能 |
| --- | --- |
| `Ctrl+Shift+T` | 打开 / 关闭控制中心 |
| `Ctrl+Shift+H` | 快速隐藏 / 显示全部栅栏 |
| `Ctrl+Shift+F` | 打开全局图标搜索 |
| `Ctrl+Shift+F10` | 安全退出并恢复原始桌面图标 |
| 双击桌面空白 | 快速隐藏 / 显示全部栅栏（可在控制中心开关） |
| 托盘图标单击 / 右键 | 切换控制中心 / 打开托盘快捷菜单 |
| `Ctrl+A` / `Ctrl+C` / `Ctrl+V` | 栅栏内全选 / 复制 / 粘贴文件引用 |
| `Ctrl+Z` / `Delete` / `F2` | 撤销操作 / 移除引用（不删磁盘文件）/ 就地重命名 |
| 方向键 + `Enter` | 栅栏内键盘导航与打开 |
| `Ctrl`+单击 / `Shift`+单击 / 框选 | 不连续多选 / 范围连选 / 橡皮筋框选 |
| 双击栅栏标题 / 拖到桌面空白 | 折叠/展开栅栏 / 从普通栅栏移出并回显至桌面收件箱 |

---

## 📦 下载与安装

前往项目的 [GitHub Releases](../../releases) 页面下载最新预编译版本（Windows 10 / 11 x64）：

- **`Sylva-Setup-<version>-x86_64.exe`**：图形化安装/卸载向导，可自选安装目录、快捷方式与开机自启。
- **`Sylva-<version>-windows-x86_64-portable.zip`**：绿色便携版，解压后双击 `sylva.exe` 即可使用（配置保存在同级 `data/` 目录）。

> 提示：Release 版已内嵌 `requireAdministrator` 清单，双击启动时会自动请求管理员权限以兼容高权限 Explorer 桌面环境。

---

## 🛠️ 从源码构建

环境要求：**Windows 10/11** + **Rust (MSVC 工具链，edition 2024)**。

```powershell
# 开发构建
cargo build --workspace

# 发布构建（无控制台窗口）
cargo build --release

# 一键发布打包到 dist\sylva.exe
powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1

# 构建图形化安装程序（需先完成 cargo build --release）
cargo build --release --manifest-path scripts\installer\Cargo.toml

# 提交前必过检查
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

---

## 🏗️ 架构与目录结构

依赖方向严格自下而上：`core ← shell ← render ← app`。

```text
.
├── Cargo.toml                 # Workspace 根配置与共享依赖
├── assets/                    # 应用图标（sylva.ico）与视觉素材
├── crates/
│   ├── core/                  # 纯 Rust 领域模型、规则整理引擎、布局、磁吸、存储抽象（零 Win32 依赖）
│   ├── shell/                 # Win32/COM 桌面接管、图标枚举与提取、OLE 拖放、目录实时监听
│   ├── render/                # Overlay 窗口、Direct2D/DirectWrite 与 Windows.UI.Composition GPU 合成
│   └── app/                   # 主循环、事件路由、控制中心、原生 Shell 菜单、redb 持久化、恢复守卫
├── scripts/
│   ├── build-release.ps1      # 本地一键发布构建脚本
│   └── installer/             # 原生 Rust 图形化安装/卸载程序
├── docs/                      # 需求文档、架构设计与实施记录
└── .github/workflows/         # GitHub Actions CI 检查与自动发布打包
```

---

## 📄 开源许可

本项目基于 [MIT License](LICENSE) 开源。
