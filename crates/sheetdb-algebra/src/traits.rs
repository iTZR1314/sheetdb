//! 核心抽象代数结构定义：Semigroup / Monoid / AbelianGroup / Semiring / JoinSemilattice。

/// 半群 `(S, ⊕)`：满足结合律 `(a ⊕ b) ⊕ c = a ⊕ (b ⊕ c)`。
pub trait Semigroup: Clone + PartialEq {
    fn combine(&self, other: &Self) -> Self;
}

/// 幺半群 `(M, ⊕, e)`：带单位元的半群，满足 `e ⊕ a = a ⊕ e = a`。
///
/// 在 SheetDB 中，纯幺半群（如 `MIN`/`MAX`）支持 O(1) 追加（Insert），
/// 但因缺乏逆元，删除极值时需退化到 B-Tree 有序索引回查 O(log N)。
pub trait Monoid: Semigroup {
    fn identity() -> Self;
}

/// 交换群 `(G, +, 0, -)`：满足交换律且每个元素存在唯一逆元 `a + (-a) = 0`。
///
/// 在 SheetDB 中，所有交换群聚合（`SUMIFS`、`COUNTIFS`、`AVERAGEIFS` 直积群）
/// 均支持插入、修改、删除的严格 **O(1)** 增量物化：`acc' = acc + (new - old)`。
pub trait AbelianGroup: Monoid {
    fn negate(&self) -> Self;

    fn sub(&self, other: &Self) -> Self {
        self.combine(&other.negate())
    }
}

/// 交换半环 `(R, +, 0, *, 1)`：加法构成交换幺半群，乘法构成幺半群且对加法满足分配律。
///
/// 用于建模跨表连接（Join / `XLOOKUP`）与加权聚合的复合运算。
pub trait Semiring: Clone + PartialEq {
    fn zero() -> Self;
    fn one() -> Self;
    fn add(&self, other: &Self) -> Self;
    fn mul(&self, other: &Self) -> Self;
}

/// 并半格 `(L, ⊔)`：满足交换律、结合律、幂等律 `a ⊔ a = a`。
///
/// 用于双向同步（Milestone 2）中的并发脏状态合并与冲突收敛（CRDT 语义）。
pub trait JoinSemilattice: Clone + PartialEq {
    fn join(&self, other: &Self) -> Self;
}

impl Semigroup for i64 {
    fn combine(&self, other: &Self) -> Self {
        self.wrapping_add(*other)
    }
}

impl Monoid for i64 {
    fn identity() -> Self {
        0
    }
}

impl AbelianGroup for i64 {
    fn negate(&self) -> Self {
        self.wrapping_neg()
    }
}

impl Semiring for i64 {
    fn zero() -> Self {
        0
    }
    fn one() -> Self {
        1
    }
    fn add(&self, other: &Self) -> Self {
        self.wrapping_add(*other)
    }
    fn mul(&self, other: &Self) -> Self {
        self.wrapping_mul(*other)
    }
}
