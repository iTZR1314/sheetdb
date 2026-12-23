//! Schema 演进兼容性检查：对比新旧 Schema，防止 SpacetimeDB 不兼容升级。

use serde::{Deserialize, Serialize};

use crate::schema::{ColumnType, SheetDbSchema};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchemaChange {
    TableAdded { table: String },
    TableRemoved { table: String },
    ColumnAdded { table: String, column: String },
    ColumnRemoved { table: String, column: String },
    ColumnTypeChanged {
        table: String,
        column: String,
        old: ColumnType,
        new: ColumnType,
    },
    FormulaOrRuleChanged { table: String, detail: String },
}

#[derive(Debug, Clone, Default)]
pub struct SchemaDiffReport {
    pub changes: Vec<SchemaChange>,
    pub breaking: Vec<String>,
}

impl SchemaDiffReport {
    pub fn is_breaking(&self) -> bool {
        !self.breaking.is_empty()
    }
}

/// 对比上次发布的 `old` 与本次待发布的 `new`。
pub fn diff_schemas(old: &SheetDbSchema, new: &SheetDbSchema) -> SchemaDiffReport {
    let mut report = SchemaDiffReport::default();

    for old_t in &old.tables {
        let Some(new_t) = new.table(&old_t.name) else {
            report.changes.push(SchemaChange::TableRemoved {
                table: old_t.name.clone(),
            });
            report.breaking.push(format!(
                "删除了已存在的表 `{}`（SpacetimeDB 原地升级不支持直接删表）",
                old_t.name
            ));
            continue;
        };

        for old_c in &old_t.columns {
            match new_t.column(&old_c.name) {
                None => {
                    report.changes.push(SchemaChange::ColumnRemoved {
                        table: old_t.name.clone(),
                        column: old_c.name.clone(),
                    });
                    report.breaking.push(format!(
                        "删除了列 `{}[{}]`（请改用逻辑隐藏而非物理删列，或规划迁移）",
                        old_t.name, old_c.name
                    ));
                }
                Some(new_c) => {
                    if old_c.col_type != new_c.col_type {
                        report.changes.push(SchemaChange::ColumnTypeChanged {
                            table: old_t.name.clone(),
                            column: old_c.name.clone(),
                            old: old_c.col_type,
                            new: new_c.col_type,
                        });
                        report.breaking.push(format!(
                            "修改了列 `{}[{}]` 的类型：{:?} -> {:?}",
                            old_t.name, old_c.name, old_c.col_type, new_c.col_type
                        ));
                    } else if old_c.formula != new_c.formula || old_c.mode != new_c.mode {
                        report.changes.push(SchemaChange::FormulaOrRuleChanged {
                            table: old_t.name.clone(),
                            detail: format!("列 `{}` 公式或模式变更（可无损热发布）", old_c.name),
                        });
                    }
                }
            }
        }

        for new_c in &new_t.columns {
            if old_t.column(&new_c.name).is_none() {
                report.changes.push(SchemaChange::ColumnAdded {
                    table: new_t.name.clone(),
                    column: new_c.name.clone(),
                });
            }
        }

        if old_t.rules != new_t.rules {
            report.changes.push(SchemaChange::FormulaOrRuleChanged {
                table: new_t.name.clone(),
                detail: "校验/锁定规则变更（可无损热发布）".into(),
            });
        }
    }

    for new_t in &new.tables {
        if old.table(&new_t.name).is_none() {
            report.changes.push(SchemaChange::TableAdded {
                table: new_t.name.clone(),
            });
        }
    }

    report
}
