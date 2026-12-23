//! 业务聚合函数的抽象代数分类与实例（交换群、直积群、有序幺半群）。

use serde::{Deserialize, Serialize};

use crate::traits::{AbelianGroup, JoinSemilattice, Monoid, Semigroup};

/// 聚合公式的抽象代数分类，直接决定 `sheetdb-compiler` 生成的增量维护策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlgebraicClass {
    /// 交换群（有逆元）：`SUMIFS` / `COUNTIFS` → O(1) 加减增量维护。
    AbelianGroup,
    /// 群直积（分量成群 + 同态投影）：`AVERAGEIFS` → O(1) 维护 `(sum, count)` 并投影 `sum / count`。
    ProductGroup,
    /// 有序幺半群（无逆元）：`MINIFS` / `MAXIFS` → 插入 O(1)，删除通过 B-Tree 索引回查 O(log N)。
    OrderMonoid,
}

impl AlgebraicClass {
    /// 根据 Excel 函数名返回对应的抽象代数分类。
    pub fn for_function(name: &str) -> Option<Self> {
        match name.to_ascii_uppercase().as_str() {
            "SUM" | "SUMIFS" | "COUNT" | "COUNTIFS" => Some(Self::AbelianGroup),
            "AVERAGE" | "AVERAGEIFS" => Some(Self::ProductGroup),
            "MIN" | "MINIFS" | "MAX" | "MAXIFS" => Some(Self::OrderMonoid),
            _ => None,
        }
    }

    pub fn supports_o1_delete(self) -> bool {
        matches!(self, Self::AbelianGroup | Self::ProductGroup)
    }
}

/// 求和交换群 `(i64, +, 0, -)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SumGroup(pub i64);

impl Semigroup for SumGroup {
    fn combine(&self, other: &Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl Monoid for SumGroup {
    fn identity() -> Self {
        Self(0)
    }
}

impl AbelianGroup for SumGroup {
    fn negate(&self) -> Self {
        Self(-self.0)
    }
}

/// 计数交换群 `(i64, +, 0, -)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CountGroup(pub i64);

impl Semigroup for CountGroup {
    fn combine(&self, other: &Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl Monoid for CountGroup {
    fn identity() -> Self {
        Self(0)
    }
}

impl AbelianGroup for CountGroup {
    fn negate(&self) -> Self {
        Self(-self.0)
    }
}

/// 均值直积交换群 `(Sum, Count) ∈ (i64, +) × (i64, +)`。
///
/// 均值本身不满足结合律与逆元，但提升到直积群 `(sum, count)` 后即成为严格交换群，
/// 最终结果通过同态投影 `average_i64()` / `average_f64()` 读出。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AvgGroup {
    pub sum: i64,
    pub count: i64,
}

impl AvgGroup {
    pub fn single(value: i64, weight: i64) -> Self {
        Self {
            sum: value * weight,
            count: weight,
        }
    }

    pub fn average_i64(&self) -> i64 {
        if self.count == 0 {
            0
        } else {
            self.sum / self.count
        }
    }

    pub fn average_f64(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.sum as f64 / self.count as f64
        }
    }
}

impl Semigroup for AvgGroup {
    fn combine(&self, other: &Self) -> Self {
        Self {
            sum: self.sum + other.sum,
            count: self.count + other.count,
        }
    }
}

impl Monoid for AvgGroup {
    fn identity() -> Self {
        Self { sum: 0, count: 0 }
    }
}

impl AbelianGroup for AvgGroup {
    fn negate(&self) -> Self {
        Self {
            sum: -self.sum,
            count: -self.count,
        }
    }
}

/// 最小值有序幺半群（无逆元，同时构成并半格）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MinMonoid(pub Option<i64>);

impl Semigroup for MinMonoid {
    fn combine(&self, other: &Self) -> Self {
        match (self.0, other.0) {
            (Some(a), Some(b)) => Self(Some(a.min(b))),
            (Some(a), None) | (None, Some(a)) => Self(Some(a)),
            (None, None) => Self(None),
        }
    }
}

impl Monoid for MinMonoid {
    fn identity() -> Self {
        Self(None)
    }
}

impl JoinSemilattice for MinMonoid {
    fn join(&self, other: &Self) -> Self {
        self.combine(other)
    }
}

/// 最大值有序幺半群（无逆元，同时构成并半格）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MaxMonoid(pub Option<i64>);

impl Semigroup for MaxMonoid {
    fn combine(&self, other: &Self) -> Self {
        match (self.0, other.0) {
            (Some(a), Some(b)) => Self(Some(a.max(b))),
            (Some(a), None) | (None, Some(a)) => Self(Some(a)),
            (None, None) => Self(None),
        }
    }
}

impl Monoid for MaxMonoid {
    fn identity() -> Self {
        Self(None)
    }
}

impl JoinSemilattice for MaxMonoid {
    fn join(&self, other: &Self) -> Self {
        self.combine(other)
    }
}
