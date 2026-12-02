//! 周期同步的结构化差异：后台线程只读文件系统，主线程原子应用。
//!
//! 目录枚举、路径存在性检查在网络盘/离线盘上可能长时间阻塞，因此不能在 UI 线程做；
//! 这里只承载“算好的差异”，不包含任何 Win32/IO 调用。

use serde::{Deserialize, Serialize};

/// 一次周期同步的差异。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncDiff {
    /// 收集项的失效状态变化：(icon id, 是否失效)。
    pub invalid: Vec<(String, bool)>,
    /// 各镜像栅栏新增的路径（已通过隐藏/系统/抑制过滤）。
    pub fences: Vec<FenceSyncDiff>,
}

/// 单个镜像栅栏的增量。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FenceSyncDiff {
    pub fence_id: u64,
    /// 快照时绑定的镜像根目录（应用前校验，防止用户期间解绑/改目录导致旧数据注入）。
    #[serde(default)]
    pub expected_storage: Option<String>,
    /// 需要新增到栅栏的绝对路径。
    pub added_paths: Vec<String>,
    /// 镜像目录中已消失（被删/改名）的成员 id，需从只读镜像移除避免永久僵尸项。
    #[serde(default)]
    pub removed_ids: Vec<String>,
    /// 镜像目录是否可用（false 时 UI 可显示“目录不可用”降级提示）。
    #[serde(default = "default_true")]
    pub root_available: bool,
}

fn default_true() -> bool {
    true
}

impl SyncDiff {
    pub fn is_empty(&self) -> bool {
        self.invalid.is_empty()
            && self
                .fences
                .iter()
                .all(|f| f.added_paths.is_empty() && f.removed_ids.is_empty())
    }
}
