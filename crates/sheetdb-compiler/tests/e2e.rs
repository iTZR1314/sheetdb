#![allow(non_camel_case_types, non_snake_case)]

use std::path::PathBuf;

use sheetdb_compiler::{
    从工作簿读取架构, 写出进销存示例工作簿, 生成SpacetimeDB模块, 生成删列迁移函数源码,
};
use sheetdb_ir::{
    分析架构, 列定义, 列模式, 列类型, 列角色, 工作簿架构, 表定义, 规则定义, 规则类别,
};

#[test]
fn 精简进销存端到端解析分析与代码生成() {
    let 临时目录 = std::env::temp_dir().join("sheetdb_e2e_test");
    let _ = std::fs::remove_dir_all(&临时目录);
    std::fs::create_dir_all(&临时目录).unwrap();

    let 工作簿路径 = 临时目录.join("inventory.xlsx");
    写出进销存示例工作簿(&工作簿路径).unwrap();

    let 架构 = 从工作簿读取架构(&工作簿路径, Some("inventory_erp".into())).unwrap();
    assert_eq!(架构.表列表.len(), 3);

    let 已分析 = 分析架构(架构).unwrap();
    // 确认 StockMoves 自动推导出了 sku B-Tree 索引
    let 流水索引 = 已分析.推导索引.get("StockMoves").unwrap();
    assert!(流水索引.contains("sku"));
    // 确认 Inventory[on_hand] 识别为 IVM 增量物化
    assert_eq!(已分析.增量绑定列表.len(), 1);
    assert_eq!(已分析.增量绑定列表[0].目标表名, "Inventory");
    assert_eq!(已分析.增量绑定列表[0].目标列名, "on_hand");

    let 模块目录: PathBuf = 临时目录.join("mod_out");
    生成SpacetimeDB模块(&已分析, &模块目录).unwrap();

    let 表定义源码 = std::fs::read_to_string(模块目录.join("src/tables.rs")).unwrap();
    let 事务源码 = std::fs::read_to_string(模块目录.join("src/reducers.rs")).unwrap();
    assert!(表定义源码.contains("stock_moves_by_sku"));
    assert!(事务源码.contains("pub fn upsert_stock_moves"));
    assert!(事务源码.contains("ivm_delta_stock_moves_to_inventory_on_hand"));
}

#[test]
fn 中文表名列名与公式端到端分析与代码生成() {
    let 架构 = 工作簿架构 {
        模块名: "zh_inventory".into(),
        表列表: vec![
            表定义 {
                域: None,
                区: None,
                表名: "商品表".into(),
                列列表: vec![
                    列定义 {
                        列名: "商品编码".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::主键,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "单价".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                ],
                规则列表: vec![],
            },
            表定义 {
                域: None,
                区: None,
                表名: "出入库流水".into(),
                列列表: vec![
                    列定义 {
                        列名: "单据号".into(),
                        类型: 列类型::无符号64,
                        角色: 列角色::自增主键,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "商品编码".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "数量".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "单价".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::快照,
                        公式: Some("=XLOOKUP([@商品编码], 商品表[商品编码], 商品表[单价], 0)".into()),
                        备注: None,
                    },
                    列定义 {
                        列名: "金额".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::响应式,
                        公式: Some("=[@数量] * [@单价]".into()),
                        备注: None,
                    },
                    列定义 {
                        列名: "状态".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                ],
                规则列表: vec![规则定义 {
                    规则名: "仅草稿可改".into(),
                    类别: 规则类别::锁定,
                    公式: r#"=OLD.状态 = "草稿""#.into(),
                    提示消息: Some("已审核单据禁止修改".into()),
                }],
            },
            表定义 {
                域: None,
                区: None,
                表名: "实时库存".into(),
                列列表: vec![
                    列定义 {
                        列名: "商品编码".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::主键,
                        模式: 列模式::跟随主键 {
                            源表名: "商品表".into(),
                            源列名: "商品编码".into(),
                        },
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "当前库存".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::增量聚合,
                        公式: Some(
                            r#"=SUMIFS(出入库流水[数量], 出入库流水[商品编码], [@商品编码], 出入库流水[状态], "已审核")"#.into(),
                        ),
                        备注: None,
                    },
                ],
                规则列表: vec![],
            },
        ],
    };

    let 已分析 = 分析架构(架构).unwrap();
    let 流水索引 = 已分析.推导索引.get("出入库流水").unwrap();
    assert!(流水索引.contains("商品编码"));
    assert_eq!(已分析.增量绑定列表.len(), 1);

    let 临时目录 = std::env::temp_dir().join("sheetdb_zh_e2e_test");
    let _ = std::fs::remove_dir_all(&临时目录);
    生成SpacetimeDB模块(&已分析, &临时目录).unwrap();

    let 表定义源码 = std::fs::read_to_string(临时目录.join("src/tables.rs")).unwrap();
    let 事务源码 = std::fs::read_to_string(临时目录.join("src/reducers.rs")).unwrap();
    assert!(表定义源码.contains("pub struct 商品表Row"));
    assert!(表定义源码.contains("accessor = 商品表"));
    assert!(表定义源码.contains("出入库流水_by_商品编码"));
    assert!(事务源码.contains("pub fn upsert_出入库流水"));
    assert!(事务源码.contains("ivm_delta_出入库流水_to_实时库存_当前库存"));
}

#[test]
fn 多表合法双向互引反向级联与新函数代码生成() {
    let 架构 = 工作簿架构 {
        模块名: "zh_cross_ref".into(),
        表列表: vec![
            表定义 {
                域: None,
                区: None,
                表名: "客户表".into(),
                列列表: vec![
                    列定义 {
                        列名: "客户编号".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::主键,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "折扣率".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    // 客户表[累计成交额] 聚合 订单表[折后价]
                    列定义 {
                        列名: "累计成交额".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::增量聚合,
                        公式: Some(
                            r#"=SUMIFS(订单表[折后价], 订单表[客户编号], [@客户编号], 订单表[状态], "已确认")"#.into(),
                        ),
                        备注: None,
                    },
                ],
                规则列表: vec![],
            },
            表定义 {
                域: None,
                区: None,
                表名: "订单表".into(),
                列列表: vec![
                    列定义 {
                        列名: "订单号".into(),
                        类型: 列类型::无符号64,
                        角色: 列角色::自增主键,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "客户编号".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "原价".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    // 故意把 折后价 写在 实际折扣 之前，验证表内列级拓扑序能自动先算 实际折扣
                    列定义 {
                        列名: "折后价".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::响应式,
                        公式: Some("=ROUND([@原价] * [@实际折扣] / 100)".into()),
                        备注: None,
                    },
                    // 订单表[实际折扣] 反向引用 客户表[折扣率]（与客户表形成合法的表级双向引用！）
                    列定义 {
                        列名: "实际折扣".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::响应式,
                        公式: Some(
                            "=MIN(100, MAX(10, XLOOKUP([@客户编号], 客户表[客户编号], 客户表[折扣率], 100)))".into(),
                        ),
                        备注: None,
                    },
                    列定义 {
                        列名: "等级标签".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::普通列,
                        模式: 列模式::响应式,
                        公式: Some(
                            r#"=IFS([@折后价] >= 10000, "大单", [@折后价] >= 1000, "中单", TRUE, "小单")"#.into(),
                        ),
                        备注: None,
                    },
                    列定义 {
                        列名: "状态".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                ],
                规则列表: vec![规则定义 {
                    规则名: "客户编号非空".into(),
                    类别: 规则类别::校验,
                    公式: "=NOT(ISBLANK([@客户编号]))".into(),
                    提示消息: Some("客户编号不能为空".into()),
                }],
            },
        ],
    };

    let 已分析 = 分析架构(架构).unwrap();

    // 1. 确认推导了订单表的客户编号 B-Tree 索引与反向引用绑定
    assert!(已分析.推导索引.get("订单表").unwrap().contains("客户编号"));
    assert_eq!(已分析.反向引用列表.len(), 1);
    assert_eq!(已分析.反向引用列表[0].源表名, "客户表");
    assert_eq!(已分析.反向引用列表[0].目标表名, "订单表");
    assert_eq!(已分析.反向引用列表[0].源依赖列列表, vec!["折扣率"]);

    // 2. 确认表内响应式列按列级拓扑序：实际折扣 在 折后价 之前，折后价 在 等级标签 之前
    let 列序 = 已分析.表内响应式列序.get("订单表").unwrap();
    let 折扣位置 = 列序.iter().position(|c| c == "实际折扣").unwrap();
    let 折后位置 = 列序.iter().position(|c| c == "折后价").unwrap();
    let 标签位置 = 列序.iter().position(|c| c == "等级标签").unwrap();
    assert!(折扣位置 < 折后位置);
    assert!(折后位置 < 标签位置);

    // 3. 写出模块供远程构建机做 wasm32-unknown-unknown 验证
    let 临时目录 = std::env::temp_dir().join("sheetdb_cross_ref_e2e_test");
    let _ = std::fs::remove_dir_all(&临时目录);
    生成SpacetimeDB模块(&已分析, &临时目录).unwrap();

    let 事务源码 = std::fs::read_to_string(临时目录.join("src/reducers.rs")).unwrap();
    assert!(事务源码.contains("订单表_by_客户编号"));
    assert!(事务源码.contains("prev.折扣率 != saved.折扣率"));
    assert!(事务源码.contains("refresh_订单表_row"));
}

#[test]
fn 列级真循环依赖应被编译期拦截() {
    use sheetdb_ir::分析错误;

    let 架构 = 工作簿架构 {
        模块名: "cycle_test".into(),
        表列表: vec![
            表定义 {
                域: None,
                区: None,
                表名: "表甲".into(),
                列列表: vec![
                    列定义 {
                        列名: "编码".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::主键,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "数值甲".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::响应式,
                        公式: Some("=XLOOKUP([@编码], 表乙[编码], 表乙[数值乙], 0) + 1".into()),
                        备注: None,
                    },
                ],
                规则列表: vec![],
            },
            表定义 {
                域: None,
                区: None,
                表名: "表乙".into(),
                列列表: vec![
                    列定义 {
                        列名: "编码".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::主键,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "数值乙".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::响应式,
                        公式: Some("=XLOOKUP([@编码], 表甲[编码], 表甲[数值甲], 0) + 1".into()),
                        备注: None,
                    },
                ],
                规则列表: vec![],
            },
        ],
    };

    let 错误 = 分析架构(架构).unwrap_err();
    assert!(matches!(错误, 分析错误::循环依赖 { .. }), "预期循环依赖错误，实际为：{错误:?}");
}

#[test]
fn 直积群均值与有序幺半群极值聚合端到端生成() {
    use sheetdb_algebra::代数类别;

    let 架构 = 工作簿架构 {
        模块名: "zh_algebra_ivm".into(),
        表列表: vec![
            表定义 {
                域: None,
                区: None,
                表名: "采购明细".into(),
                列列表: vec![
                    列定义 {
                        列名: "采购号".into(),
                        类型: 列类型::无符号64,
                        角色: 列角色::自增主键,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "商品编码".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "进价".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "状态".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::普通列,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                ],
                规则列表: vec![],
            },
            表定义 {
                域: None,
                区: None,
                表名: "价格看板".into(),
                列列表: vec![
                    列定义 {
                        列名: "商品编码".into(),
                        类型: 列类型::字符串,
                        角色: 列角色::主键,
                        模式: 列模式::输入,
                        公式: None,
                        备注: None,
                    },
                    列定义 {
                        列名: "平均进价".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::增量聚合,
                        公式: Some(
                            r#"=AVERAGEIFS(采购明细[进价], 采购明细[商品编码], [@商品编码], 采购明细[状态], "有效")"#.into(),
                        ),
                        备注: None,
                    },
                    列定义 {
                        列名: "最低进价".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::增量聚合,
                        公式: Some(
                            r#"=MINIFS(采购明细[进价], 采购明细[商品编码], [@商品编码], 采购明细[状态], "有效")"#.into(),
                        ),
                        备注: None,
                    },
                    列定义 {
                        列名: "最高进价".into(),
                        类型: 列类型::整数64,
                        角色: 列角色::普通列,
                        模式: 列模式::增量聚合,
                        公式: Some(
                            r#"=MAXIFS(采购明细[进价], 采购明细[商品编码], [@商品编码], 采购明细[状态], "有效")"#.into(),
                        ),
                        备注: None,
                    },
                ],
                规则列表: vec![],
            },
        ],
    };

    let 已分析 = 分析架构(架构).unwrap();
    assert_eq!(已分析.增量绑定列表.len(), 3);
    assert_eq!(已分析.增量绑定列表[0].代数类别, 代数类别::直积群);
    assert_eq!(已分析.增量绑定列表[1].代数类别, 代数类别::有序幺半群);
    assert_eq!(已分析.增量绑定列表[2].代数类别, 代数类别::有序幺半群);
    assert!(已分析.推导索引.get("采购明细").unwrap().contains("商品编码"));

    let 临时目录 = std::env::temp_dir().join("sheetdb_algebra_ivm_e2e_test");
    let _ = std::fs::remove_dir_all(&临时目录);
    生成SpacetimeDB模块(&已分析, &临时目录).unwrap();

    let 表源码 = std::fs::read_to_string(临时目录.join("src/tables.rs")).unwrap();
    let 事务源码 = std::fs::read_to_string(临时目录.join("src/reducers.rs")).unwrap();
    assert!(表源码.contains("__ivm_sum_平均进价"));
    assert!(表源码.contains("__ivm_cnt_平均进价"));
    assert!(事务源码.contains("ivm_avg_采购明细_to_价格看板_平均进价"));
    assert!(事务源码.contains("ivm_ord_recompute_采购明细_to_价格看板_最低进价"));
    assert!(事务源码.contains("ivm_ord_recompute_采购明细_to_价格看板_最高进价"));
}

#[test]
fn 删列自动生成_manual_migration_搬迁源码() {
    let 旧架构 = 工作簿架构 {
        模块名: "mig_demo".into(),
        表列表: vec![表定义 {
            域: None,
            区: None,
            表名: "商品表".into(),
            列列表: vec![
                列定义 {
                    列名: "编码".into(),
                    类型: 列类型::字符串,
                    角色: 列角色::主键,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
                列定义 {
                    列名: "单价".into(),
                    类型: 列类型::整数64,
                    角色: 列角色::普通列,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
                列定义 {
                    列名: "废弃列".into(),
                    类型: 列类型::字符串,
                    角色: 列角色::普通列,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
            ],
            规则列表: vec![],
        }],
    };
    let 新架构 = 工作簿架构 {
        模块名: "mig_demo".into(),
        表列表: vec![表定义 {
            域: None,
            区: None,
            表名: "商品表".into(),
            列列表: vec![
                列定义 {
                    列名: "编码".into(),
                    类型: 列类型::字符串,
                    角色: 列角色::主键,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
                列定义 {
                    列名: "单价".into(),
                    类型: 列类型::浮点64,
                    角色: 列角色::普通列,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
            ],
            规则列表: vec![],
        }],
    };

    let 新已分析 = 分析架构(新架构).unwrap();
    let 迁移源码 = 生成删列迁移函数源码(&旧架构, &新已分析).expect("应生成手动迁移源码");
    assert!(迁移源码.contains("ctx.dropped.商品表().iter()"));
    assert!(迁移源码.contains("ctx.db.商品表().insert(商品表Row"));
    assert!(迁移源码.contains("单价: old.单价 as f64"));
    assert!(!迁移源码.contains("废弃列"));
}
