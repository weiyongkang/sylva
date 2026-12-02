//! 领域命令：多栅栏分类移动/复制、栅栏内重排、排序、重命名与移除引用。
//!
//! 跨栅栏拖放、排序、改名、删项必须通过这里，而不是让 app/render 直接改 `Desk`：
//! - 只读镜像（`DesktopInbox` / `FolderPortal`）禁止作为写入/拖入/重排/删除/改名目标；
//! - 从只读镜像拖出一律保留源（不删成员、不写 `suppressed_paths`）；
//! - 普通栅栏之间默认 Move，显式 Copy 保留源；
//! - 同一路径在目标已有引用时幂等，不产生重复。

use std::collections::HashSet;

use crate::error::CoreError;
use crate::model::{Desk, ItemId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassifyMode {
    Move,
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Kind,
    ModifiedDesc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifyChange {
    pub ids: Vec<ItemId>,
    pub to: u64,
}

/// 把图标从各自当前栅栏移动到/复制到目标栅栏。返回值只包含实际发生变更的 id。
pub fn classify_move(
    desk: &mut Desk,
    ids: &[ItemId],
    to: u64,
    mode: ClassifyMode,
) -> Result<ClassifyChange, CoreError> {
    let target_idx = desk
        .fences
        .iter()
        .position(|f| f.id == to)
        .ok_or_else(|| CoreError::Storage(format!("目标栅栏 {to} 不存在")))?;
    let target = &desk.fences[target_idx];
    if target.kind.is_read_only() {
        return Err(CoreError::Storage(
            "只读镜像栅栏（桌面收件箱/文件夹门户）不能作为拖入目标".into(),
        ));
    }

    // 目标现有路径集合（用于同路径去重；不同 id 也可能指向同一路径）。
    let mut target_paths: HashSet<String> = target
        .icon_ids
        .iter()
        .filter_map(|id| desk.icons.get(id))
        .filter_map(|ic| ic.path.as_ref())
        .map(|p| p.to_ascii_lowercase())
        .collect();

    let mut changed = Vec::new();
    for id in ids {
        let Some(icon) = desk.icons.get(id) else {
            continue;
        };
        let path_key = icon.path.as_ref().map(|p| p.to_ascii_lowercase());

        // 只收集可写源栅栏：只读镜像（收件箱/门户）永远保留原成员且不写 suppressed_paths。
        let writable_sources: Vec<usize> = desk
            .fences
            .iter()
            .enumerate()
            .filter(|(i, f)| {
                *i != target_idx && !f.kind.is_read_only() && f.icon_ids.iter().any(|x| x == id)
            })
            .map(|(i, _)| i)
            .collect();

        let already_in_target = desk
            .fences
            .get(target_idx)
            .map(|f| f.icon_ids.iter().any(|x| x == id))
            .unwrap_or(false);
        let duplicate_path = path_key.as_ref().is_some_and(|p| target_paths.contains(p));

        let mut mutated = false;

        if mode == ClassifyMode::Move {
            for src_idx in &writable_sources {
                if let Some(src) = desk.fences.get_mut(*src_idx) {
                    let before = src.icon_ids.len();
                    src.icon_ids.retain(|x| x != id);
                    if src.icon_ids.len() != before {
                        mutated = true;
                    }
                }
            }
        }

        let before_free = desk.free_icons.len();
        desk.free_icons.retain(|x| x != id);
        if desk.free_icons.len() != before_free {
            mutated = true;
        }

        if !already_in_target && !duplicate_path {
            if let Some(target) = desk.fence_mut(to) {
                target.icon_ids.push(id.clone());
                mutated = true;
            }
            if let Some(path) = &path_key {
                target_paths.insert(path.clone());
            }
        }
        // 目标若曾抑制该路径，解除抑制。
        if let Some(path) = &path_key
            && let Some(target) = desk.fence_mut(to)
        {
            let before_sup = target.suppressed_paths.len();
            target.suppressed_paths.retain(|p| p != path);
            if target.suppressed_paths.len() != before_sup {
                mutated = true;
            }
        }

        if mutated {
            changed.push(id.clone());
        }
    }

    Ok(ClassifyChange { ids: changed, to })
}

/// 栅栏内拖拽排序：将 `from` 下标移动到 `to` 下标（只读镜像拒绝）。
pub fn reorder_icon(
    desk: &mut Desk,
    fence_id: u64,
    from: usize,
    to: usize,
) -> Result<bool, CoreError> {
    let fence = desk
        .fence_mut(fence_id)
        .ok_or_else(|| CoreError::Storage(format!("栅栏 {fence_id} 不存在")))?;
    if fence.kind.is_read_only() {
        return Err(CoreError::Storage("只读镜像栅栏不允许调整排序".into()));
    }
    let n = fence.icon_ids.len();
    if from >= n || n <= 1 {
        return Ok(false);
    }
    let dst = to.min(n - 1);
    if from == dst {
        return Ok(false);
    }
    let id = fence.icon_ids.remove(from);
    fence.icon_ids.insert(dst, id);
    Ok(true)
}

/// 重命名栅栏标题（纯领域命令，不直接操作 UI/磁盘）。
pub fn rename_fence(
    desk: &mut Desk,
    fence_id: u64,
    title: Option<String>,
) -> Result<bool, CoreError> {
    let fence = desk
        .fence_mut(fence_id)
        .ok_or_else(|| CoreError::Storage(format!("栅栏 {fence_id} 不存在")))?;
    let cleaned = title.and_then(|t| {
        let s = t.trim().to_string();
        (!s.is_empty()).then_some(s)
    });
    if fence.title == cleaned {
        return Ok(false);
    }
    fence.title = cleaned;
    Ok(true)
}

/// 仅从指定普通栅栏移除引用（不触碰只读镜像与其他栅栏的副本）。
/// 返回「已不再被任何栅栏引用」的孤立图标 id 列表，供 app 层清理 `desk.icons` 与运行池。
pub fn remove_from_fence(
    desk: &mut Desk,
    fence_id: u64,
    ids: &[ItemId],
) -> Result<(Vec<ItemId>, Vec<ItemId>), CoreError> {
    let fence = desk
        .fence_mut(fence_id)
        .ok_or_else(|| CoreError::Storage(format!("栅栏 {fence_id} 不存在")))?;
    if fence.kind.is_read_only() {
        return Err(CoreError::Storage(
            "只读镜像栅栏（桌面收件箱/文件夹门户）拒绝移出或删除引用".into(),
        ));
    }
    let target_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut removed = Vec::new();
    fence.icon_ids.retain(|id| {
        if target_set.contains(id.as_str()) {
            removed.push(id.clone());
            false
        } else {
            true
        }
    });
    if removed.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let orphaned: Vec<ItemId> = removed
        .iter()
        .filter(|id| {
            !desk
                .fences
                .iter()
                .any(|f| f.icon_ids.iter().any(|x| x == *id))
        })
        .cloned()
        .collect();
    for id in &orphaned {
        desk.icons.remove(id);
        desk.free_icons.retain(|x| x != id);
    }
    Ok((removed, orphaned))
}

/// 对普通栅栏内的图标按指定策略排序（只读镜像同样支持视图排序？按红线仅允许可写栅栏修改成员顺序）。
pub fn sort_fence_icons(desk: &mut Desk, fence_id: u64, by: SortBy) -> Result<bool, CoreError> {
    let idx = desk
        .fences
        .iter()
        .position(|f| f.id == fence_id)
        .ok_or_else(|| CoreError::Storage(format!("栅栏 {fence_id} 不存在")))?;
    if desk.fences[idx].kind.is_read_only() {
        return Err(CoreError::Storage("只读镜像栅栏不允许修改成员顺序".into()));
    }
    let before = desk.fences[idx].icon_ids.clone();
    let mut ids = before.clone();
    ids.sort_by(|a, b| {
        let ia = desk.icons.get(a);
        let ib = desk.icons.get(b);
        match by {
            SortBy::Name => {
                let na = ia
                    .map(|i| i.display_name.to_lowercase())
                    .unwrap_or_default();
                let nb = ib
                    .map(|i| i.display_name.to_lowercase())
                    .unwrap_or_default();
                na.cmp(&nb)
            }
            SortBy::Kind => {
                let ka = ia.map(|i| format!("{:?}", i.kind)).unwrap_or_default();
                let kb = ib.map(|i| format!("{:?}", i.kind)).unwrap_or_default();
                ka.cmp(&kb).then_with(|| {
                    let na = ia
                        .map(|i| i.display_name.to_lowercase())
                        .unwrap_or_default();
                    let nb = ib
                        .map(|i| i.display_name.to_lowercase())
                        .unwrap_or_default();
                    na.cmp(&nb)
                })
            }
            SortBy::ModifiedDesc => {
                let ma = ia.and_then(|i| i.modified_secs).unwrap_or(0);
                let mb = ib.and_then(|i| i.modified_secs).unwrap_or(0);
                mb.cmp(&ma).then_with(|| {
                    let na = ia
                        .map(|i| i.display_name.to_lowercase())
                        .unwrap_or_default();
                    let nb = ib
                        .map(|i| i.display_name.to_lowercase())
                        .unwrap_or_default();
                    na.cmp(&nb)
                })
            }
        }
    });
    if ids == before {
        return Ok(false);
    }
    desk.fences[idx].icon_ids = ids;
    Ok(true)
}

/// 将指定栅栏的视觉外观（背景材质、色调、透明度、单元格档位、标题/名称显示、溢出策略、图标形状、悬停效果）
/// 同步应用到所有其他栅栏；保留各栅栏的布局模式、行列数、侧边栏停靠、隐藏与过滤状态。
pub fn apply_appearance_to_all(desk: &mut Desk, source_fence_id: u64) -> Result<usize, CoreError> {
    let src = desk
        .fences
        .iter()
        .find(|f| f.id == source_fence_id)
        .ok_or_else(|| CoreError::Storage(format!("栅栏 {source_fence_id} 不存在")))?
        .appearance
        .clone();
    let mut updated = 0usize;
    for f in &mut desk.fences {
        if f.id == source_fence_id {
            continue;
        }
        let a = &mut f.appearance;
        let changed = a.bg_style != src.bg_style
            || a.tint != src.tint
            || (a.fill_opacity - src.fill_opacity).abs() > 1e-4
            || a.cell != src.cell
            || a.show_title != src.show_title
            || a.show_labels != src.show_labels
            || a.overflow != src.overflow
            || a.icon_shape != src.icon_shape
            || a.hover_effect != src.hover_effect;
        if changed {
            a.bg_style = src.bg_style;
            a.tint = src.tint;
            a.fill_opacity = src.fill_opacity;
            a.cell = src.cell;
            a.show_title = src.show_title;
            a.show_labels = src.show_labels;
            a.overflow = src.overflow;
            a.icon_shape = src.icon_shape;
            a.hover_effect = src.hover_effect;
            updated += 1;
        }
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppSettings;
    use crate::model::{Fence, FenceAppearance, FenceKind, FenceState, Icon, ItemKind, Rect};

    fn fence(id: u64, kind: FenceKind, storage: Option<&str>) -> Fence {
        Fence {
            id,
            title: Some(format!("f{id}")),
            monitor_id: 0,
            bounds: Rect::default(),
            state: FenceState::Expanded,
            icon_ids: Vec::new(),
            appearance: FenceAppearance::default(),
            kind,
            scroll: 0.0,
            storage_path: storage.map(str::to_string),
            sidebar_collapsed: false,
            suppressed_paths: Vec::new(),
        }
    }

    fn icon(id: &str, path: &str) -> Icon {
        let mut ic = Icon::new(id.into(), id.into(), ItemKind::Doc);
        ic.path = Some(path.into());
        ic
    }

    fn desk_three() -> Desk {
        let mut d = Desk::new(AppSettings::default());
        d.fences
            .push(fence(1, FenceKind::DesktopInbox, Some(r"D:\Desktop")));
        d.fences.push(fence(2, FenceKind::Manual, None));
        d.fences
            .push(fence(3, FenceKind::FolderPortal, Some(r"D:\Portal")));
        d.fences.push(fence(4, FenceKind::Manual, None));
        d.icons.insert("a".into(), icon("a", r"D:\Desktop\a.txt"));
        d.fences[0].icon_ids.push("a".into());
        d
    }

    #[test]
    fn move_from_inbox_preserves_inbox_without_suppression() {
        // AGENTS §4 / 需求 §2.7：收件箱是只读桌面镜像，允许与分类栅栏并存，不写 suppressed_paths。
        let mut d = desk_three();
        let ch = classify_move(&mut d, &["a".into()], 2, ClassifyMode::Move).unwrap();
        assert_eq!(ch.ids, vec!["a".to_string()]);
        assert!(d.fences[0].icon_ids.contains(&"a".to_string()));
        assert!(d.fences[0].suppressed_paths.is_empty());
        assert!(d.fences[1].icon_ids.contains(&"a".to_string()));
    }

    #[test]
    fn move_between_manual_fences_removes_from_source() {
        let mut d = desk_three();
        classify_move(&mut d, &["a".into()], 2, ClassifyMode::Copy).unwrap();
        classify_move(&mut d, &["a".into()], 4, ClassifyMode::Move).unwrap();
        // 收件箱保持不变；普通栅栏 2 移出；普通栅栏 4 新增
        assert!(d.fences[0].icon_ids.contains(&"a".to_string()));
        assert!(!d.fences[1].icon_ids.contains(&"a".to_string()));
        assert!(d.fences[3].icon_ids.contains(&"a".to_string()));
    }

    #[test]
    fn copy_keeps_source_and_noop_reports_empty() {
        let mut d = desk_three();
        let ch1 = classify_move(&mut d, &["a".into()], 2, ClassifyMode::Copy).unwrap();
        assert_eq!(ch1.ids, vec!["a".to_string()]);
        let ch2 = classify_move(&mut d, &["a".into()], 2, ClassifyMode::Copy).unwrap();
        assert!(ch2.ids.is_empty());
        assert!(d.fences[0].icon_ids.contains(&"a".to_string()));
        assert!(d.fences[1].icon_ids.contains(&"a".to_string()));
    }

    #[test]
    fn read_only_targets_are_rejected() {
        let mut d = desk_three();
        assert!(classify_move(&mut d, &["a".into()], 3, ClassifyMode::Move).is_err());
        assert!(classify_move(&mut d, &["a".into()], 1, ClassifyMode::Move).is_err());
        assert!(d.fences[0].icon_ids.contains(&"a".to_string()));
    }

    #[test]
    fn remove_from_manual_fence_preserves_inbox_copy() {
        let mut d = desk_three();
        classify_move(&mut d, &["a".into()], 2, ClassifyMode::Copy).unwrap();
        let (removed, orphaned) = remove_from_fence(&mut d, 2, &["a".into()]).unwrap();
        assert_eq!(removed, vec!["a".to_string()]);
        assert!(orphaned.is_empty());
        assert!(!d.fences[1].icon_ids.contains(&"a".to_string()));
        assert!(d.fences[0].icon_ids.contains(&"a".to_string()));
        assert!(d.icons.contains_key("a"));
    }

    #[test]
    fn reorder_rejects_read_only_and_moves_in_manual() {
        let mut d = desk_three();
        d.icons.insert("b".into(), icon("b", r"D:\Desktop\b.txt"));
        d.fences[1].icon_ids = vec!["a".into(), "b".into()];
        assert!(reorder_icon(&mut d, 1, 0, 1).is_err());
        assert!(reorder_icon(&mut d, 2, 0, 1).unwrap());
        assert_eq!(d.fences[1].icon_ids, vec!["b".to_string(), "a".to_string()]);
    }

    #[test]
    fn apply_appearance_to_all_copies_visuals_preserves_layouts() {
        let mut d = desk_three();
        d.fences[0].appearance.layout = crate::model::FenceLayout::Sidebar;
        d.fences[0].appearance.hide_classified = true;
        d.fences[1].appearance.bg_style = crate::model::FenceStyle::Filled;
        d.fences[1].appearance.tint = Some([0.2, 0.4, 0.8]);
        d.fences[1].appearance.fill_opacity = 0.85;
        d.fences[1].appearance.icon_shape = crate::model::IconShape::Circle;
        d.fences[1].appearance.show_labels = false;
        d.fences[2].appearance.hidden = true;

        let n = apply_appearance_to_all(&mut d, 2).unwrap();
        assert_eq!(n, 3);
        assert_eq!(
            d.fences[0].appearance.bg_style,
            crate::model::FenceStyle::Filled
        );
        assert_eq!(
            d.fences[0].appearance.icon_shape,
            crate::model::IconShape::Circle
        );
        assert_eq!(
            d.fences[0].appearance.layout,
            crate::model::FenceLayout::Sidebar
        );
        assert!(d.fences[0].appearance.hide_classified);
        assert!(d.fences[2].appearance.hidden);
        assert!(!d.fences[3].appearance.show_labels);
    }
}
