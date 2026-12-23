//! Z-Set（自由交换群 `ℤ[K]`）与 DBSP 离散微积分增量算子。
//!
//! 将数据库表建模为映射 `K -> i64`（行到整数权重：插入 `+1`、删除 `-1`、修改 `-1·old + 1·new`）。
//! 零权重条目自动消去，从而构成严格的交换群 `AbelianGroup`。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::traits::{AbelianGroup, Monoid, Semigroup};

/// 自由交换群 `ℤ[K]`：表示表状态或表变更集 `Δ`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZSet<K: Ord + Clone> {
    entries: BTreeMap<K, i64>,
}

impl<K: Ord + Clone> Default for ZSet<K> {
    fn default() -> Self {
        Self::identity()
    }
}

impl<K: Ord + Clone> ZSet<K> {
    pub fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    pub fn singleton(key: K, weight: i64) -> Self {
        let mut z = Self::empty();
        z.add_weight(key, weight);
        z
    }

    /// 构造一次「行修改」变更：`Δ = -1·old + 1·new`。
    pub fn update(old: K, new: K) -> Self {
        let mut z = Self::empty();
        z.add_weight(old, -1);
        z.add_weight(new, 1);
        z
    }

    pub fn add_weight(&mut self, key: K, delta: i64) {
        if delta == 0 {
            return;
        }
        let next = self.entries.get(&key).copied().unwrap_or(0) + delta;
        if next == 0 {
            self.entries.remove(&key);
        } else {
            self.entries.insert(key, next);
        }
    }

    pub fn weight(&self, key: &K) -> i64 {
        self.entries.get(key).copied().unwrap_or(0)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &i64)> {
        self.entries.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 线性过滤算子：`filter(A + B) = filter(A) + filter(B)`。
    /// 因此其增量版本就是自身：`Δ(filter(S)) = filter(ΔS)`。
    pub fn filter<F: Fn(&K) -> bool>(&self, pred: F) -> Self {
        let mut out = Self::empty();
        for (k, &w) in &self.entries {
            if pred(k) {
                out.add_weight(k.clone(), w);
            }
        }
        out
    }

    /// 线性映射/投影算子：`map(A + B) = map(A) + map(B)`。
    pub fn map_keys<K2: Ord + Clone, F: Fn(&K) -> K2>(&self, f: F) -> ZSet<K2> {
        let mut out = ZSet::empty();
        for (k, &w) in &self.entries {
            out.add_weight(f(k), w);
        }
        out
    }

    /// 群同态聚合：`eval(S + Δ) = eval(S) ⊕ eval(Δ)`。
    /// 只要聚合目标 `G` 是 `AbelianGroup`，任意插入/删除/修改均可直接增量合并。
    pub fn aggregate_group<G: AbelianGroup, F: Fn(&K, i64) -> G>(&self, lift: F) -> G {
        let mut acc = G::identity();
        for (k, &w) in &self.entries {
            let term = lift(k, w);
            acc = acc.combine(&term);
        }
        acc
    }
}

impl<K: Ord + Clone> Semigroup for ZSet<K> {
    fn combine(&self, other: &Self) -> Self {
        let mut out = self.clone();
        for (k, &w) in &other.entries {
            out.add_weight(k.clone(), w);
        }
        out
    }
}

impl<K: Ord + Clone> Monoid for ZSet<K> {
    fn identity() -> Self {
        Self::empty()
    }
}

impl<K: Ord + Clone> AbelianGroup for ZSet<K> {
    fn negate(&self) -> Self {
        let mut out = Self::empty();
        for (k, &w) in &self.entries {
            out.add_weight(k.clone(), -w);
        }
        out
    }
}

/// 离散莱布尼茨法则（双线性乘积增量）：
/// `Δ(a * b) = (Δa * b) + (a * Δb) + (Δa * Δb)`。
///
/// 例如 `stock_value = on_hand * cost_price`，当库存变化 `da` 与成本价变化 `db`
/// 独立或同时发生时，精确给出增量变化量。
pub fn bilinear_mul_delta(a: i64, da: i64, b: i64, db: i64) -> i64 {
    da * b + a * db + da * db
}
