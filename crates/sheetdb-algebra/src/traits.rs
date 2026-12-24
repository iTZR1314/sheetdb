//! 核心抽象代数结构定义：半群 / 幺半群 / 交换群 / 半环 / 并半格。

/// 半群 `(S, ⊕)`：满足结合律 `(a ⊕ b) ⊕ c = a ⊕ (b ⊕ c)`。
pub trait 半群: Clone + PartialEq {
    fn 合并(&self, 另一项: &Self) -> Self;
}

/// 幺半群 `(M, ⊕, e)`：带单位元的半群，满足 `e ⊕ a = a ⊕ e = a`。
///
/// 在 SheetDB 中，纯幺半群（如 `MIN`/`MAX`）支持 O(1) 追加（Insert），
/// 但因缺乏逆元，删除极值时需退化到 B-Tree 有序索引回查 O(log N)。
pub trait 幺半群: 半群 {
    fn 单位元() -> Self;
}

/// 交换群 `(G, +, 0, -)`：满足交换律且每个元素存在唯一逆元 `a + (-a) = 0`。
///
/// 在 SheetDB 中，所有交换群聚合（`SUMIFS`、`COUNTIFS`、`AVERAGEIFS` 直积群）
/// 均支持插入、修改、删除的严格 **O(1)** 增量物化：`acc' = acc + (new - old)`。
pub trait 交换群: 幺半群 {
    fn 取逆(&self) -> Self;

    fn 相减(&self, 另一项: &Self) -> Self {
        self.合并(&另一项.取逆())
    }
}

/// 交换半环 `(R, +, 0, *, 1)`：加法构成交换幺半群，乘法构成幺半群且对加法满足分配律。
///
/// 用于建模跨表连接（Join / `XLOOKUP`）与加权聚合的复合运算。
pub trait 半环: Clone + PartialEq {
    fn 零元() -> Self;
    fn 幺元() -> Self;
    fn 相加(&self, 另一项: &Self) -> Self;
    fn 相乘(&self, 另一项: &Self) -> Self;
}

/// 并半格 `(L, ⊔)`：满足交换律、结合律、幂等律 `a ⊔ a = a`。
///
/// 用于双向同步（Milestone 2）中的并发脏状态合并与冲突收敛（CRDT 语义）。
pub trait 并半格: Clone + PartialEq {
    fn 并(&self, 另一项: &Self) -> Self;
}

impl 半群 for i64 {
    fn 合并(&self, 另一项: &Self) -> Self {
        self.wrapping_add(*另一项)
    }
}

impl 幺半群 for i64 {
    fn 单位元() -> Self {
        0
    }
}

impl 交换群 for i64 {
    fn 取逆(&self) -> Self {
        self.wrapping_neg()
    }
}

impl 半环 for i64 {
    fn 零元() -> Self {
        0
    }
    fn 幺元() -> Self {
        1
    }
    fn 相加(&self, 另一项: &Self) -> Self {
        self.wrapping_add(*另一项)
    }
    fn 相乘(&self, 另一项: &Self) -> Self {
        self.wrapping_mul(*另一项)
    }
}
