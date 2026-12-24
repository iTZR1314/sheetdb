#![allow(non_camel_case_types, non_snake_case)]

use std::path::PathBuf;

use sheetdb_compiler::{从工作簿读取架构, 写出进销存示例工作簿, 生成SpacetimeDB模块};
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
