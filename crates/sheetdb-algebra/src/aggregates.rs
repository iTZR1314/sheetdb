//! 业务聚合函数的抽象代数分类与实例（交换群、直积群、有序幺半群）。

use serde::{Deserialize, Serialize};

use crate::traits::{交换群, 半群, 并半格, 幺半群};

/// 聚合公式的抽象代数分类，直接决定 `sheetdb-compiler` 生成的增量维护策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum 代数类别 {
    /// 交换群（有逆元）：`SUMIFS` / `COUNTIFS` → O(1) 加减增量维护。
    交换群,
    /// 群直积（分量成群 + 同态投影）：`AVERAGEIFS` → O(1) 维护 `(总和, 计数)` 并投影 `总和 / 计数`。
    直积群,
    /// 有序幺半群（无逆元）：`MINIFS` / `MAXIFS` → 插入 O(1)，删除通过 B-Tree 索引回查 O(log N)。
    有序幺半群,
}

impl 代数类别 {
    /// 根据 Excel 函数名返回对应的抽象代数分类。
    pub fn 按函数名识别(函数名: &str) -> Option<Self> {
        match 函数名.to_ascii_uppercase().as_str() {
            "SUM" | "SUMIFS" | "COUNT" | "COUNTIFS" => Some(Self::交换群),
            "AVERAGE" | "AVERAGEIFS" => Some(Self::直积群),
            "MIN" | "MINIFS" | "MAX" | "MAXIFS" => Some(Self::有序幺半群),
            _ => None,
        }
    }

    pub fn 支持常数阶删除(self) -> bool {
        matches!(self, Self::交换群 | Self::直积群)
    }
}

/// 求和交换群 `(i64, +, 0, -)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct 求和群(pub i64);

impl 半群 for 求和群 {
    fn 合并(&self, 另一项: &Self) -> Self {
        Self(self.0 + 另一项.0)
    }
}

impl 幺半群 for 求和群 {
    fn 单位元() -> Self {
        Self(0)
    }
}

impl 交换群 for 求和群 {
    fn 取逆(&self) -> Self {
        Self(-self.0)
    }
}

/// 计数交换群 `(i64, +, 0, -)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct 计数群(pub i64);

impl 半群 for 计数群 {
    fn 合并(&self, 另一项: &Self) -> Self {
        Self(self.0 + 另一项.0)
    }
}

impl 幺半群 for 计数群 {
    fn 单位元() -> Self {
        Self(0)
    }
}

impl 交换群 for 计数群 {
    fn 取逆(&self) -> Self {
        Self(-self.0)
    }
}

/// 均值直积交换群 `(总和, 计数) ∈ (i64, +) × (i64, +)`。
///
/// 均值本身不满足结合律与逆元，但提升到直积群 `(总和, 计数)` 后即成为严格交换群，
/// 最终结果通过同态投影 `整数均值()` / `浮点均值()` 读出。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct 均值群 {
    pub 总和: i64,
    pub 计数: i64,
}

impl 均值群 {
    pub fn 单条(数值: i64, 权重: i64) -> Self {
        Self {
            总和: 数值 * 权重,
            计数: 权重,
        }
    }

    pub fn 整数均值(&self) -> i64 {
        if self.计数 == 0 {
            0
        } else {
            self.总和 / self.计数
        }
    }

    pub fn 浮点均值(&self) -> f64 {
        if self.计数 == 0 {
            0.0
        } else {
            self.总和 as f64 / self.计数 as f64
        }
    }
}

impl 半群 for 均值群 {
    fn 合并(&self, 另一项: &Self) -> Self {
        Self {
            总和: self.总和 + 另一项.总和,
            计数: self.计数 + 另一项.计数,
        }
    }
}

impl 幺半群 for 均值群 {
    fn 单位元() -> Self {
        Self { 总和: 0, 计数: 0 }
    }
}

impl 交换群 for 均值群 {
    fn 取逆(&self) -> Self {
        Self {
            总和: -self.总和,
            计数: -self.计数,
        }
    }
}

/// 最小值有序幺半群（无逆元，同时构成并半格）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct 最小值幺半群(pub Option<i64>);

impl 半群 for 最小值幺半群 {
    fn 合并(&self, 另一项: &Self) -> Self {
        match (self.0, 另一项.0) {
            (Some(甲), Some(乙)) => Self(Some(甲.min(乙))),
            (Some(甲), None) | (None, Some(甲)) => Self(Some(甲)),
            (None, None) => Self(None),
        }
    }
}

impl 幺半群 for 最小值幺半群 {
    fn 单位元() -> Self {
        Self(None)
    }
}

impl 并半格 for 最小值幺半群 {
    fn 并(&self, 另一项: &Self) -> Self {
        self.合并(另一项)
    }
}

/// 最大值有序幺半群（无逆元，同时构成并半格）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct 最大值幺半群(pub Option<i64>);

impl 半群 for 最大值幺半群 {
    fn 合并(&self, 另一项: &Self) -> Self {
        match (self.0, 另一项.0) {
            (Some(甲), Some(乙)) => Self(Some(甲.max(乙))),
            (Some(甲), None) | (None, Some(甲)) => Self(Some(甲)),
            (None, None) => Self(None),
        }
    }
}

impl 幺半群 for 最大值幺半群 {
    fn 单位元() -> Self {
        Self(None)
    }
}

impl 并半格 for 最大值幺半群 {
    fn 并(&self, 另一项: &Self) -> Self {
        self.合并(另一项)
    }
}
