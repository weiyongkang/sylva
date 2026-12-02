//! 拖放语义类型（跨 shell / render / app 共享）。

use serde::{Deserialize, Serialize};

/// OLE 拖放效果的业务映射。虚拟栅栏只持有引用，默认返回 `Link`；
/// `None` = 不可放置（不支持的数据类型 / 光标不在栅栏内）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropEffect {
    #[default]
    None,
    Copy,
    Move,
    Link,
}

/// 拖入路径被拒绝的原因（结构化结果用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropRejectReason {
    /// 空字符串。
    EmptyPath,
    /// Windows/Program Files/驱动器根等系统保护路径。
    ProtectedPath,
    /// 超过 Windows 路径长度上限（UTF-16 32767）。
    TooLong,
    /// 路径不存在或不可访问。
    NotFound,
    /// 目标为只读镜像（收件箱 / 文件夹门户）。
    ReadOnlyTarget,
    /// 无法生成图标项（权限/损坏/未知 Shell 项）。
    InvalidItem,
}

/// 单条被拒绝的路径。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropRejection {
    pub path: String,
    pub reason: DropRejectReason,
}

/// 拖放结构化结果：成功路径 / 失败路径+原因 / 对外效果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropOutcome {
    pub accepted: Vec<String>,
    pub rejected: Vec<DropRejection>,
    pub effect: DropEffect,
}

impl DropOutcome {
    /// 合并两段结果（shell 预校验 + app 落库）。
    pub fn merge(&mut self, other: DropOutcome) {
        self.accepted.extend(other.accepted);
        self.rejected.extend(other.rejected);
    }

    /// 是否部分成功（有成功也有失败）。
    pub fn is_partial(&self) -> bool {
        !self.accepted.is_empty() && !self.rejected.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_merge_and_partial() {
        let mut a = DropOutcome {
            accepted: vec!["a".into()],
            ..Default::default()
        };
        let b = DropOutcome {
            rejected: vec![DropRejection {
                path: "b".into(),
                reason: DropRejectReason::NotFound,
            }],
            effect: DropEffect::Link,
            ..Default::default()
        };
        a.merge(b);
        assert_eq!(a.accepted, vec!["a"]);
        assert_eq!(a.rejected.len(), 1);
        assert!(a.is_partial());
        let json = serde_json::to_string(&a).unwrap();
        assert!(json.contains("not_found"));
    }
}
