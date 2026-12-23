//! 从 GridCraft / Excel `.xlsx` 工作簿解析受管 Schema 与公式。

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use calamine::{Data, Reader, Xlsx, open_workbook};
use sheetdb_ir::{
    ColumnMode, ColumnRole, ColumnSpec, ColumnType, RuleKind, RuleSpec, SheetDbSchema, TableSpec,
};

const META_SHEET_NAME: &str = "_SheetDB";

/// 从 `.xlsx` 文件读取 `_SheetDB` 元数据表及各业务表的列公式，构造 `SheetDbSchema`。
pub fn read_schema_from_xlsx(path: &Path, module_name: Option<String>) -> Result<SheetDbSchema> {
    let mut workbook: Xlsx<_> =
        open_workbook(path).with_context(|| format!("无法打开工作簿 {}", path.display()))?;

    let meta_range = workbook
        .worksheet_range(META_SHEET_NAME)
        .with_context(|| format!("工作簿中缺少必需的系统配置表 `{META_SHEET_NAME}`"))?;

    // 读取所有业务表第 2 行（索引 1）的公式作为默认列公式回退来源
    let sheet_names: Vec<String> = workbook.sheet_names().to_vec();
    let mut sheet_row2_formulas: HashMap<(String, String), String> = HashMap::new();
    for sname in &sheet_names {
        if sname == META_SHEET_NAME {
            continue;
        }
        let Ok(val_range) = workbook.worksheet_range(sname) else {
            continue;
        };
        let Ok(formula_range) = workbook.worksheet_formula(sname) else {
            continue;
        };
        let Some(header_row) = val_range.rows().next() else {
            continue;
        };
        for (col_idx, cell) in header_row.iter().enumerate() {
            let col_name = cell_to_string(cell).trim().to_string();
            if col_name.is_empty() {
                continue;
            }
            if let Some(f) = formula_range.get_value((1, col_idx as u32)) {
                let f = f.trim();
                if !f.is_empty() {
                    let normalized = if f.starts_with('=') {
                        f.to_string()
                    } else {
                        format!("={f}")
                    };
                    sheet_row2_formulas.insert((sname.clone(), col_name), normalized);
                }
            }
        }
    }

    let mut tables_order: Vec<String> = Vec::new();
    let mut tables_map: HashMap<String, TableSpec> = HashMap::new();

    for (row_idx, row) in meta_range.rows().enumerate() {
        if row_idx == 0 {
            continue; // 跳过表头
        }
        let table_name = row.first().map(cell_to_string).unwrap_or_default();
        let table_name = table_name.trim().to_string();
        if table_name.is_empty() || table_name.starts_with('#') {
            continue;
        }

        let col_name = row.get(1).map(cell_to_string).unwrap_or_default();
        let col_name = col_name.trim().to_string();
        let col_type_raw = row.get(2).map(cell_to_string).unwrap_or_default();
        let role_raw = row.get(3).map(cell_to_string).unwrap_or_default();
        let mode_raw = row.get(4).map(cell_to_string).unwrap_or_default();
        let formula_cell = row.get(5).map(cell_to_string).unwrap_or_default();
        let note_cell = row.get(6).map(cell_to_string).unwrap_or_default();

        if !tables_map.contains_key(&table_name) {
            tables_order.push(table_name.clone());
            tables_map.insert(
                table_name.clone(),
                TableSpec {
                    name: table_name.clone(),
                    columns: Vec::new(),
                    rules: Vec::new(),
                },
            );
        }
        let table = tables_map.get_mut(&table_name).unwrap();

        let role_lc = role_raw.trim().to_ascii_lowercase();
        if role_lc == "validate" || role_lc == "lock" {
            let formula = formula_cell.trim().to_string();
            if formula.is_empty() {
                bail!(
                    "_SheetDB 第 {} 行：规则 `{}[{}]` 缺少公式",
                    row_idx + 1,
                    table_name,
                    col_name
                );
            }
            let message = if note_cell.trim().is_empty() {
                None
            } else {
                Some(note_cell.trim().to_string())
            };
            table.rules.push(RuleSpec {
                name: col_name,
                kind: if role_lc == "lock" {
                    RuleKind::Lock
                } else {
                    RuleKind::Validate
                },
                formula,
                message,
            });
            continue;
        }

        let col_type = ColumnType::parse(&col_type_raw).ok_or_else(|| {
            anyhow::anyhow!(
                "_SheetDB 第 {} 行：无法识别的列类型 `{}`",
                row_idx + 1,
                col_type_raw
            )
        })?;
        let role = match role_lc.as_str() {
            "pk" => ColumnRole::Pk,
            "pk_auto" => ColumnRole::PkAuto,
            "col" | "" => ColumnRole::Col,
            other => bail!("_SheetDB 第 {} 行：未知列角色 `{other}`", row_idx + 1),
        };
        let mode = ColumnMode::parse(&mode_raw).ok_or_else(|| {
            anyhow::anyhow!(
                "_SheetDB 第 {} 行：无法识别的列模式 `{}`",
                row_idx + 1,
                mode_raw
            )
        })?;

        let formula = if !formula_cell.trim().is_empty() {
            Some(formula_cell.trim().to_string())
        } else {
            sheet_row2_formulas.get(&(table_name.clone(), col_name.clone())).cloned()
        };
        let note = if note_cell.trim().is_empty() {
            None
        } else {
            Some(note_cell.trim().to_string())
        };

        table.columns.push(ColumnSpec {
            name: col_name,
            col_type,
            role,
            mode,
            formula,
            note,
        });
    }

    if tables_order.is_empty() {
        bail!("`_SheetDB` 中未定义任何受管表");
    }

    let inferred_mod = module_name.unwrap_or_else(|| {
        path.file_stem()
            .and_then(|s| s.to_str())
            .map(sheetdb_ir::to_snake_case)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "sheetdb_module".to_string())
    });

    let tables = tables_order
        .into_iter()
        .map(|name| tables_map.remove(&name).unwrap())
        .collect();

    Ok(SheetDbSchema {
        module_name: inferred_mod,
        tables,
    })
}

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(v) => v.to_string(),
        Data::Float(v) => {
            if v.fract() == 0.0 {
                format!("{}", *v as i64)
            } else {
                v.to_string()
            }
        }
        Data::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}
