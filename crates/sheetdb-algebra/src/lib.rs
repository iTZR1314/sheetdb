//! SheetDB 抽象代数核心库：为增量物化（IVM）、跨表联动与双向同步提供严格的数学公理保障。

pub mod aggregates;
pub mod traits;
pub mod zset;

pub use aggregates::{AlgebraicClass, AvgGroup, CountGroup, MaxMonoid, MinMonoid, SumGroup};
pub use traits::{AbelianGroup, JoinSemilattice, Monoid, Semigroup, Semiring};
pub use zset::{ZSet, bilinear_mul_delta};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zset_满足交换群公理与增量同态定理() {
        // 模拟入库/出库流水表 S
        let mut s = ZSet::empty();
        s.add_weight(("SKU-001", "IN", 200_i64), 1);
        s.add_weight(("SKU-001", "OUT", 30_i64), 1);

        // 变更 Δ：把出库 30 改为 50，再新增一笔入库 100
        let delta = ZSet::update(("SKU-001", "OUT", 30_i64), ("SKU-001", "OUT", 50_i64))
            .combine(&ZSet::singleton(("SKU-001", "IN", 100_i64), 1));

        let lift = |row: &(&str, &str, i64), w: i64| -> SumGroup {
            let signed = if row.1 == "IN" { row.2 } else { -row.2 };
            SumGroup(signed * w)
        };

        // 验证核心增量同态定理：eval(S + Δ) == eval(S) ⊕ eval(Δ)
        let full_after = s.combine(&delta).aggregate_group(lift);
        let inc_after = s.aggregate_group(lift).combine(&delta.aggregate_group(lift));
        assert_eq!(full_after, inc_after);
        assert_eq!(full_after, SumGroup(250));

        // 验证逆元消去律（撤销/红冲）：(S + Δ) + (-Δ) == S
        assert_eq!(s.combine(&delta).combine(&delta.negate()), s);
    }

    #[test]
    fn 均值直积群支持_o1_插入修改删除() {
        let mut s = ZSet::empty();
        s.add_weight(100_i64, 1);
        s.add_weight(200_i64, 1);
        s.add_weight(300_i64, 1);

        let lift = |v: &i64, w: i64| AvgGroup::single(*v, w);
        let base = s.aggregate_group(lift);
        assert_eq!(base.average_i64(), 200);

        // 删除 300，新增 500：直接 O(1) 增量合并
        let delta = ZSet::update(300_i64, 500_i64);
        let inc = base.combine(&delta.aggregate_group(lift));
        let full = s.combine(&delta).aggregate_group(lift);
        assert_eq!(inc, full);
        assert_eq!(inc.average_i64(), 266);
    }

    #[test]
    fn 离散莱布尼茨法则精确等于全量重算() {
        let (on_hand, d_on_hand) = (200_i64, -30_i64);
        let (cost_price, d_cost) = (900_i64, 50_i64);

        let old_val = on_hand * cost_price;
        let new_val = (on_hand + d_on_hand) * (cost_price + d_cost);
        let delta_val = bilinear_mul_delta(on_hand, d_on_hand, cost_price, d_cost);
        assert_eq!(old_val + delta_val, new_val);
    }

    #[test]
    fn 有序幺半群满足并半格幂等律与结合律() {
        let a = MinMonoid(Some(10));
        let b = MinMonoid(Some(5));
        let c = MinMonoid(Some(20));
        assert_eq!(a.join(&a), a); // 幂等
        assert_eq!(a.join(&b), b.join(&a)); // 交换
        assert_eq!(a.join(&b).join(&c), a.join(&b.join(&c))); // 结合
        assert_eq!(a.combine(&MinMonoid::identity()), a); // 单位元
    }
}
