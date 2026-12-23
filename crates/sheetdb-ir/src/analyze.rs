//! 静态类型检查、跨表依赖图环检测与 IVM 增量物化分析。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use sheetdb_algebra::AlgebraicClass;
use thiserror::Error;

use crate::formula::{BinOp, Expr, FormulaError, Literal, UnaryOp, parse_formula};
use crate::schema::{
    ColumnMode, ColumnRole, ColumnType, RuleKind, SheetDbSchema, SourceLoc, TableSpec,
};

#[derive(Debug, Error)]
pub enum AnalyzeError {
    #[error("{loc}: {err}")]
    Formula { loc: SourceLoc, err: FormulaError },
    #[error("{loc}: {msg}")]
    Semantic { loc: SourceLoc, msg: String },
    #[error("检测到循环依赖：{cycle}")]
    Cycle { cycle: String },
}

/// 单个 IVM 求和项（例如 `+SUMIFS(StockMoves[qty], ...)` 或 `-SUMIFS(...)`）。
#[derive(Debug, Clone, PartialEq)]
pub struct IvmTerm {
    /// `+1` 表示加，`-1` 表示减。
    pub sign: i64,
    /// 源明细表名（如 `StockMoves`）。
    pub source_table: String,
    /// 求和列（如 `qty`）；`None` 表示 `COUNTIFS`（每行贡献 1）。
    pub sum_col: Option<String>,
    /// 与目标表当前行匹配的分组键：`(源表列, 目标表当前行列)`。
    pub group_key: (String, String),
    /// 静态常量过滤条件：`(源表列, 期望常量)`。
    pub filters: Vec<(String, Literal)>,
}

/// 一条完整的增量物化聚合计划（挂在目标表的某个 `ivm_sum` 列上）。
#[derive(Debug, Clone, PartialEq)]
pub struct IvmBinding {
    pub target_table: String,
    pub target_col: String,
    pub source_table: String,
    pub source_key_col: String,
    pub target_key_col: String,
    /// 该聚合所属的抽象代数结构（决定 O(1) 逆元增量或索引回查策略）。
    pub algebraic_class: AlgebraicClass,
    pub terms: Vec<IvmTerm>,
}

/// 经过完整语义检查后的编译计划。
#[derive(Debug, Clone)]
pub struct AnalyzedSchema {
    pub schema: SheetDbSchema,
    /// 每张表每个公式列解析后的 AST：`(table, col) -> Expr`。
    pub col_asts: HashMap<(String, String), Expr>,
    /// 每张表每条规则解析后的 AST：`(table, rule_name) -> Expr`。
    pub rule_asts: HashMap<(String, String), Expr>,
    /// 自动推导出的 IVM 增量绑定。
    pub ivm_bindings: Vec<IvmBinding>,
    /// 自动推导出的源表 B-Tree 索引：`table -> BTreeSet<col>`。
    pub derived_indexes: BTreeMap<String, BTreeSet<String>>,
    /// 拓扑排序后的表级更新顺序（上游在前，下游在后）。
    pub topo_tables: Vec<String>,
}

/// 对整个 Schema 执行：主键检查、公式解析、静态类型检查、依赖环检测、IVM 分析。
pub fn analyze_schema(schema: SheetDbSchema) -> Result<AnalyzedSchema, AnalyzeError> {
    let mut col_asts = HashMap::new();
    let mut rule_asts = HashMap::new();
    let mut ivm_bindings = Vec::new();
    let mut derived_indexes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    // 1. 表基础校验（必须有唯一主键）
    for table in &schema.tables {
        let pks: Vec<_> = table
            .columns
            .iter()
            .filter(|c| matches!(c.role, ColumnRole::Pk | ColumnRole::PkAuto))
            .collect();
        if pks.len() != 1 {
            return Err(AnalyzeError::Semantic {
                loc: SourceLoc {
                    sheet: table.name.clone(),
                    target: "_pk".into(),
                },
                msg: format!("表 `{}` 必须且只能有一个主键列，当前有 {} 个", table.name, pks.len()),
            });
        }
        if pks[0].role == ColumnRole::PkAuto && pks[0].col_type != ColumnType::U64 {
            return Err(AnalyzeError::Semantic {
                loc: SourceLoc {
                    sheet: table.name.clone(),
                    target: pks[0].name.clone(),
                },
                msg: "自增主键 `pk_auto` 必须是 `u64` 类型".into(),
            });
        }
        if let ColumnMode::KeyFrom { source_table, source_col } = &pks[0].mode {
            let src = schema.table(source_table).ok_or_else(|| AnalyzeError::Semantic {
                loc: SourceLoc {
                    sheet: table.name.clone(),
                    target: pks[0].name.clone(),
                },
                msg: format!("key_from 引用的源表 `{source_table}` 不存在"),
            })?;
            if src.column(source_col).is_none() {
                return Err(AnalyzeError::Semantic {
                    loc: SourceLoc {
                        sheet: table.name.clone(),
                        target: pks[0].name.clone(),
                    },
                    msg: format!("key_from 引用的列 `{source_table}[{source_col}]` 不存在"),
                });
            }
        }
    }

    // 2. 解析并类型检查每个公式列与规则
    let mut col_deps: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
    let mut table_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for table in &schema.tables {
        table_deps.entry(table.name.clone()).or_default();
        if let Some(pk) = table.pk_column() {
            if let ColumnMode::KeyFrom { source_table, .. } = &pk.mode {
                table_deps
                    .entry(table.name.clone())
                    .or_default()
                    .insert(source_table.clone());
            }
        }
    }

    for table in &schema.tables {
        for col in &table.columns {
            let Some(ref formula_str) = col.formula else {
                if matches!(col.mode, ColumnMode::Snapshot | ColumnMode::Reactive | ColumnMode::IvmSum) {
                    return Err(AnalyzeError::Semantic {
                        loc: SourceLoc {
                            sheet: table.name.clone(),
                            target: col.name.clone(),
                        },
                        msg: format!("列 `{}` 声明为 `{:?}` 模式但缺少公式", col.name, col.mode),
                    });
                }
                continue;
            };

            let loc = SourceLoc {
                sheet: table.name.clone(),
                target: col.name.clone(),
            };
            let ast = parse_formula(formula_str).map_err(|err| AnalyzeError::Formula {
                loc: loc.clone(),
                err,
            })?;

            let inferred = infer_type(&schema, table, &ast, false, &loc)?;
            if !types_compatible(inferred, col.col_type) {
                return Err(AnalyzeError::Semantic {
                    loc,
                    msg: format!(
                        "公式返回类型 `{:?}` 与列声明类型 `{:?}` 不兼容",
                        inferred, col.col_type
                    ),
                });
            }

            // 收集列级与表级依赖
            let mut deps = Vec::new();
            collect_deps(table, &ast, &mut deps);
            for (dep_t, _) in &deps {
                if dep_t != &table.name {
                    table_deps
                        .entry(table.name.clone())
                        .or_default()
                        .insert(dep_t.clone());
                }
            }
            col_deps.insert((table.name.clone(), col.name.clone()), deps);

            // 若是 ivm_sum 列，抽取增量物化计划并自动推导索引
            if col.mode == ColumnMode::IvmSum {
                let binding = extract_ivm_binding(&schema, table, &col.name, &ast, &loc)?;
                // 如果分组键不是源表主键，自动为源表推导 B-Tree 索引
                if let Some(src_table) = schema.table(&binding.source_table) {
                    let is_pk = src_table
                        .pk_column()
                        .is_some_and(|pk| pk.name == binding.source_key_col);
                    if !is_pk {
                        derived_indexes
                            .entry(binding.source_table.clone())
                            .or_default()
                            .insert(binding.source_key_col.clone());
                    }
                }
                ivm_bindings.push(binding);
            }

            col_asts.insert((table.name.clone(), col.name.clone()), ast);
        }

        for rule in &table.rules {
            let loc = SourceLoc {
                sheet: table.name.clone(),
                target: rule.name.clone(),
            };
            let ast = parse_formula(&rule.formula).map_err(|err| AnalyzeError::Formula {
                loc: loc.clone(),
                err,
            })?;
            let allow_old = rule.kind == RuleKind::Lock;
            let inferred = infer_type(&schema, table, &ast, allow_old, &loc)?;
            if inferred != ColumnType::Bool {
                return Err(AnalyzeError::Semantic {
                    loc,
                    msg: format!("校验/锁定规则 `{}` 必须返回 Bool，当前返回 `{:?}`", rule.name, inferred),
                });
            }
            rule_asts.insert((table.name.clone(), rule.name.clone()), ast);
        }
    }

    // 3. 列级依赖图环检测
    detect_col_cycles(&col_deps)?;

    // 4. 表级拓扑排序（上游在前，下游在后）
    let topo_tables = topo_sort_tables(&table_deps)?;

    Ok(AnalyzedSchema {
        schema,
        col_asts,
        rule_asts,
        ivm_bindings,
        derived_indexes,
        topo_tables,
    })
}

fn types_compatible(inferred: ColumnType, expected: ColumnType) -> bool {
    if inferred == expected {
        return true;
    }
    // 允许整型与浮点之间在声明明确时兼容（例如 I64 赋给 F64）
    matches!(
        (inferred, expected),
        (ColumnType::I64, ColumnType::F64)
            | (ColumnType::U64, ColumnType::I64)
            | (ColumnType::U64, ColumnType::F64)
    )
}

fn infer_type(
    schema: &SheetDbSchema,
    table: &TableSpec,
    expr: &Expr,
    allow_old: bool,
    loc: &SourceLoc,
) -> Result<ColumnType, AnalyzeError> {
    match expr {
        Expr::Literal(Literal::Int(_)) => Ok(ColumnType::I64),
        Expr::Literal(Literal::Float(_)) => Ok(ColumnType::F64),
        Expr::Literal(Literal::Str(_)) => Ok(ColumnType::String),
        Expr::Literal(Literal::Bool(_)) => Ok(ColumnType::Bool),
        Expr::RowCol(col) => table
            .column(col)
            .map(|c| c.col_type)
            .ok_or_else(|| AnalyzeError::Semantic {
                loc: loc.clone(),
                msg: format!("当前表 `{}` 中不存在列 `[@{col}]`", table.name),
            }),
        Expr::OldCol(col) => {
            if !allow_old {
                return Err(AnalyzeError::Semantic {
                    loc: loc.clone(),
                    msg: format!("`OLD.{col}` 仅允许在锁定规则（lock）中使用"),
                });
            }
            table
                .column(col)
                .map(|c| c.col_type)
                .ok_or_else(|| AnalyzeError::Semantic {
                    loc: loc.clone(),
                    msg: format!("当前表 `{}` 中不存在列 `OLD.{col}`", table.name),
                })
        }
        Expr::TableCol { table: t, col } => schema
            .table(t)
            .and_then(|ts| ts.column(col))
            .map(|c| c.col_type)
            .ok_or_else(|| AnalyzeError::Semantic {
                loc: loc.clone(),
                msg: format!("引用的跨表列 `{t}[{col}]` 不存在"),
            }),
        Expr::Unary { op, expr } => {
            let t = infer_type(schema, table, expr, allow_old, loc)?;
            match op {
                UnaryOp::Neg => {
                    if !t.is_numeric() {
                        return Err(AnalyzeError::Semantic {
                            loc: loc.clone(),
                            msg: format!("一元负号只能作用于数值，实际为 `{t:?}`"),
                        });
                    }
                    Ok(t)
                }
                UnaryOp::Not => {
                    if t != ColumnType::Bool {
                        return Err(AnalyzeError::Semantic {
                            loc: loc.clone(),
                            msg: format!("NOT 只能作用于布尔值，实际为 `{t:?}`"),
                        });
                    }
                    Ok(ColumnType::Bool)
                }
            }
        }
        Expr::Binary { op, left, right } => {
            let lt = infer_type(schema, table, left, allow_old, loc)?;
            let rt = infer_type(schema, table, right, allow_old, loc)?;
            match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                    if !lt.is_numeric() || !rt.is_numeric() {
                        return Err(AnalyzeError::Semantic {
                            loc: loc.clone(),
                            msg: format!("算术运算需要数值类型，实际为 `{lt:?}` 和 `{rt:?}`"),
                        });
                    }
                    if lt == ColumnType::F64 || rt == ColumnType::F64 {
                        Ok(ColumnType::F64)
                    } else {
                        Ok(ColumnType::I64)
                    }
                }
                BinOp::Concat => Ok(ColumnType::String),
                BinOp::Eq | BinOp::Neq | BinOp::Lt | BinOp::Lte | BinOp::Gt | BinOp::Gte => {
                    Ok(ColumnType::Bool)
                }
            }
        }
        Expr::Call { name, args } => match name.as_str() {
            "IF" => {
                if args.len() != 3 {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: "IF 需要 3 个参数：IF(cond, then_val, else_val)".into(),
                    });
                }
                let ct = infer_type(schema, table, &args[0], allow_old, loc)?;
                if ct != ColumnType::Bool {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: format!("IF 的条件必须为 Bool，实际为 `{ct:?}`"),
                    });
                }
                let t1 = infer_type(schema, table, &args[1], allow_old, loc)?;
                let t2 = infer_type(schema, table, &args[2], allow_old, loc)?;
                if t1 != t2 && !(t1.is_numeric() && t2.is_numeric()) {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: format!("IF 两分支类型不一致：`{t1:?}` vs `{t2:?}`"),
                    });
                }
                Ok(t1)
            }
            "AND" | "OR" => {
                if args.is_empty() {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: format!("{name} 至少需要 1 个参数"),
                    });
                }
                for a in args {
                    let t = infer_type(schema, table, a, allow_old, loc)?;
                    if t != ColumnType::Bool {
                        return Err(AnalyzeError::Semantic {
                            loc: loc.clone(),
                            msg: format!("{name} 参数必须为 Bool，实际为 `{t:?}`"),
                        });
                    }
                }
                Ok(ColumnType::Bool)
            }
            "NOT" => {
                if args.len() != 1 {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: "NOT 需要 1 个参数".into(),
                    });
                }
                let t = infer_type(schema, table, &args[0], allow_old, loc)?;
                if t != ColumnType::Bool {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: format!("NOT 参数必须为 Bool，实际为 `{t:?}`"),
                    });
                }
                Ok(ColumnType::Bool)
            }
            "XLOOKUP" => {
                if args.len() < 3 || args.len() > 4 {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: "XLOOKUP 需要 3 或 4 个参数".into(),
                    });
                }
                let _key_t = infer_type(schema, table, &args[0], allow_old, loc)?;
                let _lookup_t = infer_type(schema, table, &args[1], allow_old, loc)?;
                let ret_t = infer_type(schema, table, &args[2], allow_old, loc)?;
                if args.len() == 4 {
                    let _fallback_t = infer_type(schema, table, &args[3], allow_old, loc)?;
                }
                Ok(ret_t)
            }
            "SUMIFS" => {
                if args.len() < 3 || args.len() % 2 == 0 {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: "SUMIFS 参数个数应为 3, 5, 7...".into(),
                    });
                }
                let sum_t = infer_type(schema, table, &args[0], allow_old, loc)?;
                if !sum_t.is_numeric() {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: format!("SUMIFS 求和列必须为数值类型，实际为 `{sum_t:?}`"),
                    });
                }
                for a in &args[1..] {
                    let _ = infer_type(schema, table, a, allow_old, loc)?;
                }
                Ok(sum_t)
            }
            "COUNTIFS" => {
                if args.len() < 2 || args.len() % 2 != 0 {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: "COUNTIFS 参数个数应为偶数且 >= 2".into(),
                    });
                }
                for a in args {
                    let _ = infer_type(schema, table, a, allow_old, loc)?;
                }
                Ok(ColumnType::I64)
            }
            "ABS" | "ROUND" | "MIN" | "MAX" => {
                for a in args {
                    let t = infer_type(schema, table, a, allow_old, loc)?;
                    if !t.is_numeric() {
                        return Err(AnalyzeError::Semantic {
                            loc: loc.clone(),
                            msg: format!("{name} 参数必须为数值类型，实际为 `{t:?}`"),
                        });
                    }
                }
                Ok(ColumnType::I64)
            }
            other => Err(AnalyzeError::Semantic {
                loc: loc.clone(),
                msg: format!("V1 暂不支持函数 `{other}`"),
            }),
        },
    }
}

fn collect_deps(table: &TableSpec, expr: &Expr, out: &mut Vec<(String, String)>) {
    match expr {
        Expr::Literal(_) | Expr::OldCol(_) => {}
        Expr::RowCol(c) => out.push((table.name.clone(), c.clone())),
        Expr::TableCol { table: t, col } => out.push((t.clone(), col.clone())),
        Expr::Unary { expr, .. } => collect_deps(table, expr, out),
        Expr::Binary { left, right, .. } => {
            collect_deps(table, left, out);
            collect_deps(table, right, out);
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_deps(table, a, out);
            }
        }
    }
}

/// 解析 `ivm_sum` 列的公式（支持单个 SUMIFS/COUNTIFS 或它们的加减线性组合）。
fn extract_ivm_binding(
    _schema: &SheetDbSchema,
    target_table: &TableSpec,
    target_col: &str,
    expr: &Expr,
    loc: &SourceLoc,
) -> Result<IvmBinding, AnalyzeError> {
    let mut terms = Vec::new();
    collect_ivm_terms(expr, 1, loc, &mut terms)?;
    if terms.is_empty() {
        return Err(AnalyzeError::Semantic {
            loc: loc.clone(),
            msg: "ivm_sum 列未包含任何 SUMIFS/COUNTIFS 表达式".into(),
        });
    }
    let source_table = terms[0].source_table.clone();
    let (source_key_col, target_key_col) = terms[0].group_key.clone();
    for term in &terms[1..] {
        if term.source_table != source_table || term.group_key != (source_key_col.clone(), target_key_col.clone()) {
            return Err(AnalyzeError::Semantic {
                loc: loc.clone(),
                msg: "同一 ivm_sum 列中的所有 SUMIFS/COUNTIFS 必须来自同一源表与同一分组键".into(),
            });
        }
    }
    Ok(IvmBinding {
        target_table: target_table.name.clone(),
        target_col: target_col.to_string(),
        source_table,
        source_key_col,
        target_key_col,
        algebraic_class: AlgebraicClass::AbelianGroup,
        terms,
    })
}

fn collect_ivm_terms(
    expr: &Expr,
    sign: i64,
    loc: &SourceLoc,
    out: &mut Vec<IvmTerm>,
) -> Result<(), AnalyzeError> {
    match expr {
        Expr::Binary { op: BinOp::Add, left, right } => {
            collect_ivm_terms(left, sign, loc, out)?;
            collect_ivm_terms(right, sign, loc, out)?;
            Ok(())
        }
        Expr::Binary { op: BinOp::Sub, left, right } => {
            collect_ivm_terms(left, sign, loc, out)?;
            collect_ivm_terms(right, -sign, loc, out)?;
            Ok(())
        }
        Expr::Call { name, args } if name == "SUMIFS" || name == "COUNTIFS" => {
            let (source_table, sum_col, criteria_slice) = if name == "SUMIFS" {
                let Expr::TableCol { table, col } = &args[0] else {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: "SUMIFS 第一个参数必须是 `Table[col]`".into(),
                    });
                };
                (table.clone(), Some(col.clone()), &args[1..])
            } else {
                let Expr::TableCol { table, .. } = &args[0] else {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: "COUNTIFS 条件列必须是 `Table[col]`".into(),
                    });
                };
                (table.clone(), None, &args[..])
            };

            let mut group_key = None;
            let mut filters = Vec::new();
            for pair in criteria_slice.chunks_exact(2) {
                let Expr::TableCol { table, col } = &pair[0] else {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: format!("{name} 条件范围必须是 `Table[col]`"),
                    });
                };
                if table != &source_table {
                    return Err(AnalyzeError::Semantic {
                        loc: loc.clone(),
                        msg: format!("{name} 所有条件列必须属于同一张表 `{source_table}`"),
                    });
                }
                match &pair[1] {
                    Expr::RowCol(target_key) => {
                        if group_key.is_some() {
                            return Err(AnalyzeError::Semantic {
                                loc: loc.clone(),
                                msg: "V1 每条 IVM 聚合仅支持单个主键分组条件 `[@col]`".into(),
                            });
                        }
                        group_key = Some((col.clone(), target_key.clone()));
                    }
                    Expr::Literal(lit) => {
                        filters.push((col.clone(), lit.clone()));
                    }
                    _ => {
                        return Err(AnalyzeError::Semantic {
                            loc: loc.clone(),
                            msg: format!("{name} 条件值仅支持 `[@col]` 或字面量常量"),
                        });
                    }
                }
            }

            let group_key = group_key.ok_or_else(|| AnalyzeError::Semantic {
                loc: loc.clone(),
                msg: format!("{name} 缺少与当前行关联的分组键条件（例如 `[@sku]`）"),
            })?;

            out.push(IvmTerm {
                sign,
                source_table,
                sum_col,
                group_key,
                filters,
            });
            Ok(())
        }
        _ => Err(AnalyzeError::Semantic {
            loc: loc.clone(),
            msg: "ivm_sum 列仅支持 SUMIFS / COUNTIFS 及其加减组合".into(),
        }),
    }
}

fn detect_col_cycles(deps: &HashMap<(String, String), Vec<(String, String)>>) -> Result<(), AnalyzeError> {
    let mut state: HashMap<(String, String), u8> = HashMap::new(); // 0=unvisited, 1=visiting, 2=done
    let mut stack = Vec::new();

    fn dfs(
        node: &(String, String),
        deps: &HashMap<(String, String), Vec<(String, String)>>,
        state: &mut HashMap<(String, String), u8>,
        stack: &mut Vec<(String, String)>,
    ) -> Result<(), AnalyzeError> {
        state.insert(node.clone(), 1);
        stack.push(node.clone());
        if let Some(nexts) = deps.get(node) {
            for next in nexts {
                match state.get(next).copied().unwrap_or(0) {
                    1 => {
                        let start = stack.iter().position(|x| x == next).unwrap_or(0);
                        let path: Vec<String> = stack[start..]
                            .iter()
                            .chain(std::iter::once(next))
                            .map(|(t, c)| format!("{t}[{c}]"))
                            .collect();
                        return Err(AnalyzeError::Cycle {
                            cycle: path.join(" -> "),
                        });
                    }
                    0 => dfs(next, deps, state, stack)?,
                    _ => {}
                }
            }
        }
        stack.pop();
        state.insert(node.clone(), 2);
        Ok(())
    }

    for node in deps.keys() {
        if state.get(node).copied().unwrap_or(0) == 0 {
            dfs(node, deps, &mut state, &mut stack)?;
        }
    }
    Ok(())
}

fn topo_sort_tables(deps: &BTreeMap<String, BTreeSet<String>>) -> Result<Vec<String>, AnalyzeError> {
    let mut visited = HashSet::new();
    let mut visiting = HashSet::new();
    let mut order = Vec::new();

    fn visit(
        t: &str,
        deps: &BTreeMap<String, BTreeSet<String>>,
        visited: &mut HashSet<String>,
        visiting: &mut HashSet<String>,
        order: &mut Vec<String>,
    ) -> Result<(), AnalyzeError> {
        if visited.contains(t) {
            return Ok(());
        }
        if !visiting.insert(t.to_string()) {
            return Err(AnalyzeError::Cycle {
                cycle: format!("表级循环依赖涉及 `{t}`"),
            });
        }
        if let Some(upstreams) = deps.get(t) {
            for up in upstreams {
                visit(up, deps, visited, visiting, order)?;
            }
        }
        visiting.remove(t);
        visited.insert(t.to_string());
        order.push(t.to_string());
        Ok(())
    }

    for t in deps.keys() {
        visit(t, deps, &mut visited, &mut visiting, &mut order)?;
    }
    Ok(order)
}
