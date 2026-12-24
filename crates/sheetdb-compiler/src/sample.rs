//! 生成标准的精简进销存示例 `.xlsx` 工作簿（可用 GridCraft / Excel 直接打开）。

use std::path::Path;

use anyhow::{Context, Result};
use rust_xlsxwriter::{Color, Format, Workbook};

/// 写出精简进销存示例工作簿（Products + StockMoves + Inventory + _SheetDB）。
pub fn 写出进销存示例工作簿(路径: &Path) -> Result<()> {
    if let Some(父目录) = 路径.parent() {
        if !父目录.as_os_str().is_empty() {
            std::fs::create_dir_all(父目录)
                .with_context(|| format!("无法创建目录 {}", 父目录.display()))?;
        }
    }

    let mut 工作簿 = Workbook::new();
    let 表头样式 = Format::new()
        .set_bold()
        .set_background_color(Color::RGB(0xE8EEF5));

    // 1. Products
    {
        let 工作表 = 工作簿.add_worksheet().set_name("Products")?;
        let 表头 = ["sku", "name", "unit_price", "cost_price", "safety_stock"];
        for (列号, 标题) in 表头.iter().enumerate() {
            工作表.write_string_with_format(0, 列号 as u16, *标题, &表头样式)?;
        }
        工作表.write_string(1, 0, "SKU-001")?;
        工作表.write_string(1, 1, "304不锈钢螺栓")?;
        工作表.write_number(1, 2, 1500.0)?;
        工作表.write_number(1, 3, 900.0)?;
        工作表.write_number(1, 4, 100.0)?;

        工作表.write_string(2, 0, "SKU-002")?;
        工作表.write_string(2, 1, "工业密封圈")?;
        工作表.write_number(2, 2, 800.0)?;
        工作表.write_number(2, 3, 450.0)?;
        工作表.write_number(2, 4, 50.0)?;
    }

    // 2. StockMoves
    {
        let 工作表 = 工作簿.add_worksheet().set_name("StockMoves")?;
        let 表头 = [
            "move_id",
            "direction",
            "sku",
            "qty",
            "unit_price",
            "amount",
            "status",
        ];
        for (列号, 标题) in 表头.iter().enumerate() {
            工作表.write_string_with_format(0, 列号 as u16, *标题, &表头样式)?;
        }
        工作表.write_number(1, 0, 1.0)?;
        工作表.write_string(1, 1, "IN")?;
        工作表.write_string(1, 2, "SKU-001")?;
        工作表.write_number(1, 3, 200.0)?;
        工作表.write_number(1, 4, 1500.0)?;
        工作表.write_number(1, 5, 300000.0)?;
        工作表.write_string(1, 6, "APPROVED")?;
    }

    // 3. Inventory
    {
        let 工作表 = 工作簿.add_worksheet().set_name("Inventory")?;
        let 表头 = ["sku", "product_name", "on_hand", "stock_value", "alert"];
        for (列号, 标题) in 表头.iter().enumerate() {
            工作表.write_string_with_format(0, 列号 as u16, *标题, &表头样式)?;
        }
        工作表.write_string(1, 0, "SKU-001")?;
        工作表.write_string(1, 1, "304不锈钢螺栓")?;
        工作表.write_number(1, 2, 200.0)?;
        工作表.write_number(1, 3, 180000.0)?;
        工作表.write_string(1, 4, "OK")?;
    }

    // 4. _SheetDB（系统元数据与公式规则表）
    {
        let 工作表 = 工作簿.add_worksheet().set_name("_SheetDB")?;
        let 表头 = [
            "table_name",
            "column",
            "col_type",
            "role",
            "mode",
            "formula_or_rule",
            "note",
        ];
        for (列号, 标题) in 表头.iter().enumerate() {
            工作表.write_string_with_format(0, 列号 as u16, *标题, &表头样式)?;
        }

        let 元数据行: &[(&str, &str, &str, &str, &str, &str, &str)] = &[
            ("Products", "sku", "string", "pk", "input", "", "商品编码主键"),
            ("Products", "name", "string", "col", "input", "", "商品名称"),
            ("Products", "unit_price", "i64", "col", "input", "", "售价（分）"),
            ("Products", "cost_price", "i64", "col", "input", "", "成本价（分）"),
            ("Products", "safety_stock", "i64", "col", "input", "", "安全库存阈值"),
            ("StockMoves", "move_id", "u64", "pk_auto", "input", "", "单据流水自增主键"),
            ("StockMoves", "direction", "string", "col", "input", "", "IN 或 OUT"),
            ("StockMoves", "sku", "string", "col", "input", "", "关联商品编码"),
            ("StockMoves", "qty", "i64", "col", "input", "", "出入库数量"),
            (
                "StockMoves",
                "unit_price",
                "i64",
                "col",
                "snapshot",
                "=XLOOKUP([@sku], Products[sku], Products[unit_price], 0)",
                "新建时固化单价，不受后续调价影响",
            ),
            (
                "StockMoves",
                "amount",
                "i64",
                "col",
                "reactive",
                "=[@qty] * [@unit_price]",
                "行小计金额（分）",
            ),
            ("StockMoves", "status", "string", "col", "input", "", "DRAFT 或 APPROVED"),
            (
                "StockMoves",
                "qty_positive",
                "bool",
                "validate",
                "input",
                "=[@qty] > 0",
                "出入库数量必须大于 0",
            ),
            (
                "StockMoves",
                "direction_valid",
                "bool",
                "validate",
                "input",
                r#"=OR([@direction] = "IN", [@direction] = "OUT")"#,
                "方向只能为 IN 或 OUT",
            ),
            (
                "StockMoves",
                "draft_only_edit",
                "bool",
                "lock",
                "input",
                r#"=OLD.status = "DRAFT""#,
                "仅草稿状态允许修改或删除，已审核单据已锁定",
            ),
            (
                "Inventory",
                "sku",
                "string",
                "pk",
                "key_from:Products[sku]",
                "",
                "跟随商品表自动建档",
            ),
            (
                "Inventory",
                "product_name",
                "string",
                "col",
                "reactive",
                r#"=XLOOKUP([@sku], Products[sku], Products[name], "")"#,
                "实时同步商品名称",
            ),
            (
                "Inventory",
                "on_hand",
                "i64",
                "col",
                "ivm_sum",
                r#"=SUMIFS(StockMoves[qty], StockMoves[sku], [@sku], StockMoves[direction], "IN", StockMoves[status], "APPROVED") - SUMIFS(StockMoves[qty], StockMoves[sku], [@sku], StockMoves[direction], "OUT", StockMoves[status], "APPROVED")"#,
                "O(1) 增量物化实时库存",
            ),
            (
                "Inventory",
                "stock_value",
                "i64",
                "col",
                "reactive",
                "=[@on_hand] * XLOOKUP([@sku], Products[sku], Products[cost_price], 0)",
                "实时库存总成本（分）",
            ),
            (
                "Inventory",
                "alert",
                "string",
                "col",
                "reactive",
                r#"=IF([@on_hand] < XLOOKUP([@sku], Products[sku], Products[safety_stock], 0), "LOW", "OK")"#,
                "安全库存预警状态",
            ),
            (
                "Inventory",
                "no_negative_stock",
                "bool",
                "validate",
                "input",
                "=[@on_hand] >= 0",
                "库存不足，禁止超卖导致负库存",
            ),
        ];

        for (序号, 行数据) in 元数据行.iter().enumerate() {
            let 行号 = (序号 + 1) as u32;
            工作表.write_string(行号, 0, 行数据.0)?;
            工作表.write_string(行号, 1, 行数据.1)?;
            工作表.write_string(行号, 2, 行数据.2)?;
            工作表.write_string(行号, 3, 行数据.3)?;
            工作表.write_string(行号, 4, 行数据.4)?;
            工作表.write_string(行号, 5, 行数据.5)?;
            工作表.write_string(行号, 6, 行数据.6)?;
        }
    }

    工作簿
        .save(路径)
        .with_context(|| format!("无法保存示例工作簿 {}", 路径.display()))?;
    Ok(())
}
