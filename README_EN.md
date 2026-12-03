<div align="center">

<img src="assets/sylva.ico" alt="Sylva Logo" width="84" height="84" />

# Sylva

**A Modern Native-Rust Desktop Fence Organizer for Windows 10/11**

**Lightweight · 0% Idle CPU · Real GPU BackdropBlur · Reference-Only Safety · Smart Auto-Organize**

[简体中文](README.md) · [English](README_EN.md)

[![CI](https://github.com/weiyongkang/sylva/actions/workflows/ci.yml/badge.svg)](https://github.com/weiyongkang/sylva/actions/workflows/ci.yml)
[![Release](https://github.com/weiyongkang/sylva/actions/workflows/release.yml/badge.svg)](https://github.com/weiyongkang/sylva/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

</div>

---

## ✨ Why Sylva?

Many desktop organizers are heavy, ad-ridden, or silently move files on disk—breaking shortcuts and sync folders. **Sylva** is built from the ground up in native Rust for **maximum speed, zero data risk, and crisp Windows 11 Fluent aesthetics**:

- 🚀 **Ultra-Lightweight, 0% Idle CPU**: 100% native Rust with zero Electron, zero WebView, and zero C#/.NET runtime. Fully event-driven rendering with automatic working-set trimming keeps idle memory in single-digit MBs.
- 🧊 **Real GPU BackdropBlur**: Powered by `Windows.UI.Composition`, Direct2D/DirectWrite, and live DWM GPU `BackdropBlur` (never screenshot hacks or CPU Gaussian blur), with native Per-Monitor v2 High-DPI sharpness.
- 🛡️ **Reference-Only, Never Moves or Deletes Disk Files**: Fences only hold path references. Removing items only removes references (with persistent cross-restart undo), and native Shell "Delete" verbs are automatically hidden to prevent accidental file deletion.
- 🔄 **Triple Crash-Recovery Guarantee**: Main-process RAII + standalone recovery guard process (`--recovery-guard`) + startup `recovery.marker` self-healing ensure your original desktop icons are always restored—even after a hard process kill. No DLL injection; low-risk `WorkerW / DefView` integration that coexists seamlessly with Wallpaper Engine.
- 🗄️ **ACID Embedded Persistence**: Backed by pure-Rust `redb` with single-transaction atomic commits, automatic layout snapshots before batch actions, one-click JSON export/import, and portable `data/` storage alongside the executable.

---

## 🎯 Key Features

### 1. Smart One-Click Auto-Organize (13 Fine-Grained Categories + Aesthetic Left/Right Layout)
- Built-in **13-category rule engine** combining `ItemKind`, file extensions, camelCase splitting, and word-boundary-aware keyword matching:
  > Social & Communication · Browsers & Network · AI & Productivity · Dev Tools · Office Docs · Design & Media · Entertainment & Games · Cloud & Downloads · System Utilities · Archives & Installers · Folders · Other Apps · Other Files
- Arranges your desktop cleanly with generous outer margins: the default List-layout **Desktop Inbox** anchors at the **top-left** (`1/4 screen width × 1/4 screen height`), while compact `3×2` small-icon tiled category fences flow neatly **top-to-bottom, right-to-left** along the right side—leaving the centerpiece of your wallpaper wide open. Creates an automatic snapshot before organizing for instant rollback.

### 2. Three Fence Types × Three Modern Layouts
| Fence Type | Description |
| --- | --- |
| **Manual Fence** | Drag and drop files, folders, or shortcuts freely; supports cross-fence move, `Ctrl` copy, in-fence drag reordering, and invalid-reference cleanup |
| **Desktop Inbox** | Real-time read-only mirror of User + Public Desktop, with pinned *This PC / Recycle Bin* and optional *"Hide items already in other fences"* view filter |
| **Folder Portal** | Live mirror of any disk folder on your desktop with event-driven real-time file watching |

- **Grid Layout**: Defaults to compact `Small` `3×2` with 9-thumbnail overflow folding and hidden labels (hovering shows a crisp Fluent name pill); customizable across Small/Medium/Large tiers and up to `8×8` fixed rows/columns.
- **List Layout**: Defaults to `1/4 screen width × 1/4 screen height` with Name/Type/Modified/Size columns, subtle alternating row striping, and Win11 3px accent selection bars.
- **Sidebar Dock**: Dock to Top/Left/Right with smooth continuous hover magnification and desktop safe-area margins.

### 3. Seamless Native Interactions
- **Full Bi-Directional Drag & Drop**: Drag files in from or out to File Explorer; dragging an icon out of a manual fence and dropping it on desktop blank removes it from that fence and automatically reveals it back in the Desktop Inbox.
- **Authentic Windows Shell Context Menus**: Right-clicking desktop blank or icons preserves the complete native Windows Shell menu (including *New*, *Properties*, *Open with*, and third-party extensions) with a resident `Sylva` submenu appended at the bottom.
- **Spotlight-Style Global Search (`Ctrl+Shift+F`)**: Floating top search bar with instant dropdown results across all fences and desktop items, keyboard navigation, and Enter to launch.
- **Magnetic Snapping & Quick Hide**: Live 1px accent alignment guides and Fluent dimension HUD during drag/resize (hold `Alt` to temporarily disable snapping); double-click desktop blank to quick-hide/show all fences; double-click fence title to fold or hover to auto-unfold.
- **Multi-Monitor & Dual-Theme Control Center (`Ctrl+Shift+T`)**: Live System / Dark / Light theme switching, per-monitor topology memory on display plug/unplug, interactive recording & conflict detection for 4 global hotkeys, apply-style-to-all-fences, layout lock, and snapshot recovery.

---

## ⌨️ Default Shortcuts

> All global hotkeys can be customized interactively in Control Center → *Recovery & Hotkeys*.

| Shortcut / Gesture | Action |
| --- | --- |
| `Ctrl+Shift+T` | Toggle Control Center |
| `Ctrl+Shift+H` | Quick Hide / Show all fences |
| `Ctrl+Shift+F` | Open Global Icon Search |
| `Ctrl+Shift+F10` | Safe exit & restore native desktop icons |
| Double-click desktop blank | Quick Hide / Show all fences (configurable) |
| Tray icon left-click / right-click | Toggle Control Center / open tray menu |
| `Ctrl+A` / `Ctrl+C` / `Ctrl+V` | Select all / Copy / Paste file references |
| `Ctrl+Z` / `Delete` / `F2` | Undo / Remove reference (never deletes disk file) / Inline rename |
| Arrow keys + `Enter` | Navigate & open icons via keyboard |
| `Ctrl`+Click / `Shift`+Click / Marquee | Multi-select / Range select / Rubber-band selection |
| Double-click title / Drag to blank | Fold/Unfold fence / Remove from manual fence back to Desktop Inbox |

---

## 📦 Download & Installation

Download the latest prebuilt Windows 10/11 (x64) binaries from [GitHub Releases](../../releases):

- **`Sylva-Setup-<version>-x86_64.exe`**: Native graphical installer/uninstaller with custom install path, shortcuts, and autostart options.
- **`Sylva-<version>-windows-x86_64-portable.zip`**: Portable archive—extract and double-click `sylva.exe` (all data lives in the adjacent `data/` folder).

> Note: Release builds embed a `requireAdministrator` manifest so double-clicking `sylva.exe` automatically elevates to match elevated Explorer environments without UIPI restrictions.

---

## 🛠️ Building from Source

Requirements: **Windows 10/11** + **Rust (MSVC toolchain, edition 2024)**.

```powershell
# Debug build
cargo build --workspace

# Release build (no console window)
cargo build --release

# Build release binary to dist\sylva.exe
powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1

# Build graphical installer (requires cargo build --release first)
cargo build --release --manifest-path scripts\installer\Cargo.toml

# Mandatory pre-commit checks
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

---

## 🏗️ Architecture

Strict bottom-up dependency layering: `core ← shell ← render ← app`.

```text
.
├── Cargo.toml                 # Workspace root & shared dependencies
├── assets/                    # Application icon (sylva.ico) & visual assets
├── crates/
│   ├── core/                  # Pure Rust domain model, smart organize rules, layout, magnet, storage traits (zero Win32)
│   ├── shell/                 # Win32/COM desktop takeover, icon extraction, OLE drag-and-drop, directory watcher
│   ├── render/                # Overlay window, Direct2D/DirectWrite & Windows.UI.Composition GPU compositor
│   └── app/                   # Main loop, event routing, Control Center, native Shell menus, redb store, recovery guard
├── scripts/
│   ├── build-release.ps1      # Local release build script
│   └── installer/             # Native Rust graphical installer/uninstaller
├── docs/                      # Requirements, architecture design & implementation notes
└── .github/workflows/         # GitHub Actions CI & automated release packaging
```

---

## 📄 License

Licensed under the [MIT License](LICENSE).
