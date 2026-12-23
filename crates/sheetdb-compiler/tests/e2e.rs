use std::path::PathBuf;

use sheetdb_compiler::{
    emit_spacetimedb_module, read_schema_from_xlsx, write_inventory_sample_xlsx,
};
use sheetdb_ir::analyze_schema;

#[test]
fn 精简进销存端到端解析分析与代码生成() {
    let tmp = std::env::temp_dir().join("sheetdb_e2e_test");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let xlsx_path = tmp.join("inventory.xlsx");
    write_inventory_sample_xlsx(&xlsx_path).unwrap();

    let schema = read_schema_from_xlsx(&xlsx_path, Some("inventory_erp".into())).unwrap();
    assert_eq!(schema.tables.len(), 3);

    let analyzed = analyze_schema(schema).unwrap();
    // 确认 StockMoves 自动推导出了 sku B-Tree 索引
    let sm_indexes = analyzed.derived_indexes.get("StockMoves").unwrap();
    assert!(sm_indexes.contains("sku"));
    // 确认 Inventory[on_hand] 识别为 IVM 增量物化
    assert_eq!(analyzed.ivm_bindings.len(), 1);
    assert_eq!(analyzed.ivm_bindings[0].target_table, "Inventory");
    assert_eq!(analyzed.ivm_bindings[0].target_col, "on_hand");

    let mod_dir: PathBuf = tmp.join("mod_out");
    emit_spacetimedb_module(&analyzed, &mod_dir).unwrap();

    let tables_rs = std::fs::read_to_string(mod_dir.join("src/tables.rs")).unwrap();
    let reducers_rs = std::fs::read_to_string(mod_dir.join("src/reducers.rs")).unwrap();
    assert!(tables_rs.contains("stock_moves_by_sku"));
    assert!(reducers_rs.contains("pub fn upsert_stock_moves"));
    assert!(reducers_rs.contains("ivm_delta_stock_moves_to_inventory_on_hand"));
}
