//! Z-Set（自由交换群 `ℤ[K]`）与 DBSP 离散微积分增量算子。
//!
//! 将数据库表建模为映射 `键 -> i64`（行到整数权重：插入 `+1`、删除 `-1`、修改 `-1·旧行 + 1·新行`）。
//! 零权重条目自动消去，从而构成严格的交换群。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::traits::{交换群, 半群, 幺半群};

/// 自由交换群 `ℤ[K]`：表示表状态或表变更集 `Δ`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct 整数权重集<键: Ord + Clone> {
    条目: BTreeMap<键, i64>,
}

impl<键: Ord + Clone> Default for 整数权重集<键> {
    fn default() -> Self {
        Self::单位元()
    }
}

impl<键: Ord + Clone> FromIterator<(键, i64)> for 整数权重集<键> {
    fn from_iter<迭代器: IntoIterator<Item = (键, i64)>>(源: 迭代器) -> Self {
        源.into_iter().fold(Self::空集(), |mut 集合, (键名, 权重)| {
            集合.增减权重(键名, 权重);
            集合
        })
    }
}

impl<键: Ord + Clone> 整数权重集<键> {
    pub fn 空集() -> Self {
        Self {
            条目: BTreeMap::new(),
        }
    }

    pub fn 单元素(键名: 键, 权重: i64) -> Self {
        [(键名, 权重)].into_iter().collect()
    }

    /// 构造一次「行修改」变更：`Δ = -1·旧行 + 1·新行`。
    pub fn 行修改(旧行: 键, 新行: 键) -> Self {
        [(旧行, -1), (新行, 1)].into_iter().collect()
    }

    pub fn 增减权重(&mut self, 键名: 键, 变化量: i64) {
        if 变化量 == 0 {
            return;
        }
        let 新权重 = self.条目.get(&键名).copied().unwrap_or(0) + 变化量;
        if 新权重 == 0 {
            self.条目.remove(&键名);
        } else {
            self.条目.insert(键名, 新权重);
        }
    }

    pub fn 权重(&self, 键名: &键) -> i64 {
        self.条目.get(键名).copied().unwrap_or(0)
    }

    pub fn 迭代(&self) -> impl Iterator<Item = (&键, &i64)> {
        self.条目.iter()
    }

    pub fn 是否为空(&self) -> bool {
        self.条目.is_empty()
    }

    /// 线性过滤算子：`过滤(A + B) = 过滤(A) + 过滤(B)`。
    /// 因此其增量版本就是自身：`Δ(过滤(S)) = 过滤(ΔS)`。
    pub fn 过滤<条件函数: Fn(&键) -> bool>(&self, 条件: 条件函数) -> Self {
        self.条目
            .iter()
            .filter(|(键名, _)| 条件(键名))
            .map(|(键名, &权重)| (键名.clone(), 权重))
            .collect()
    }

    /// 线性映射/投影算子：`映射(A + B) = 映射(A) + 映射(B)`。
    pub fn 映射键<新键: Ord + Clone, 映射函数: Fn(&键) -> 新键>(&self, 映射: 映射函数) -> 整数权重集<新键> {
        self.条目
            .iter()
            .map(|(键名, &权重)| (映射(键名), 权重))
            .collect()
    }

    /// 群同态聚合：`求值(S + Δ) = 求值(S) ⊕ 求值(Δ)`。
    /// 只要聚合目标 `群类型` 是 `交换群`，任意插入/删除/修改均可直接增量合并。
    pub fn 群聚合<群类型: 交换群, 提升函数: Fn(&键, i64) -> 群类型>(&self, 提升: 提升函数) -> 群类型 {
        self.条目
            .iter()
            .map(|(键名, &权重)| 提升(键名, 权重))
            .fold(群类型::单位元(), |累计, 单项| 累计.合并(&单项))
    }
}

impl<键: Ord + Clone> 半群 for 整数权重集<键> {
    fn 合并(&self, 另一项: &Self) -> Self {
        self.条目
            .iter()
            .chain(另一项.条目.iter())
            .map(|(键名, &权重)| (键名.clone(), 权重))
            .collect()
    }
}

impl<键: Ord + Clone> 幺半群 for 整数权重集<键> {
    fn 单位元() -> Self {
        Self::空集()
    }
}

impl<键: Ord + Clone> 交换群 for 整数权重集<键> {
    fn 取逆(&self) -> Self {
        self.条目
            .iter()
            .map(|(键名, &权重)| (键名.clone(), -权重))
            .collect()
    }
}

/// 离散莱布尼茨法则（双线性乘积增量）：
/// `Δ(甲 * 乙) = (Δ甲 * 乙) + (甲 * Δ乙) + (Δ甲 * Δ乙)`。
///
/// 例如 `库存金额 = 当前库存 * 成本价`，当库存变化 `甲增量` 与成本价变化 `乙增量`
/// 独立或同时发生时，精确给出增量变化量。
pub fn 双线性乘积增量(甲: i64, 甲增量: i64, 乙: i64, 乙增量: i64) -> i64 {
    甲增量 * 乙 + 甲 * 乙增量 + 甲增量 * 乙增量
}
