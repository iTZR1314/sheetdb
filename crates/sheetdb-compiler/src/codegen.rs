//! 将 `AnalyzedSchema` 生成为可直接 `spacetime build` 编译的 SpacetimeDB 2.x Rust 模块。

use std::fmt::Write;
use std::path::Path;

use anyhow::{Context, Result};
use sheetdb_ir::{
    AnalyzedSchema, BinOp, ColumnMode, ColumnRole, ColumnType, Expr, IvmBinding, Literal, RuleKind,
    TableSpec, UnaryOp, to_pascal_case, to_snake_case,
};

const SPACETIMEDB_CRATE_VERSION: &str = "=2.16.1";

/// 生成完整的 SpacetimeDB 2.x Rust 模块目录。
pub fn emit_spacetimedb_module(analyzed: &AnalyzedSchema, out_dir: &Path) -> Result<()> {
    let src_dir = out_dir.join("src");
    std::fs::create_dir_all(&src_dir)
        .with_context(|| format!("无法创建输出目录 {}", src_dir.display()))?;

    let cargo_toml = gen_cargo_toml(&analyzed.schema.module_name);
    let lib_rs = gen_lib_rs();
    let tables_rs = gen_tables_rs(analyzed);
    let reducers_rs = gen_reducers_rs(analyzed);

    std::fs::write(out_dir.join("Cargo.toml"), cargo_toml)?;
    std::fs::write(src_dir.join("lib.rs"), lib_rs)?;
    std::fs::write(src_dir.join("tables.rs"), tables_rs)?;
    std::fs::write(src_dir.join("reducers.rs"), reducers_rs)?;

    // 写出 schema.lock.json 以便下次编译做 Schema Diff
    let lock_json = serde_json::to_string_pretty(&analyzed.schema)?;
    std::fs::write(out_dir.join("schema.lock.json"), lock_json)?;

    Ok(())
}

fn gen_cargo_toml(module_name: &str) -> String {
    format!(
        r#"[package]
name = "{module_name}"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
spacetimedb = "{SPACETIMEDB_CRATE_VERSION}"

[workspace]
"#
    )
}

fn gen_lib_rs() -> String {
    r#"//! 由 sheetdb-compiler 自动生成的 SpacetimeDB 2.x 模块。

pub mod reducers;
pub mod tables;
"#
    .to_string()
}

fn gen_tables_rs(analyzed: &AnalyzedSchema) -> String {
    let mut out = String::new();
    writeln!(out, "//! 由 sheetdb-compiler 自动生成的表定义与推导索引。\n").unwrap();
    writeln!(out, "use spacetimedb::table;\n").unwrap();

    for table in &analyzed.schema.tables {
        let accessor = to_snake_case(&table.name);
        let struct_name = to_pascal_case(&table.name);

        if let Some(indexes) = analyzed.derived_indexes.get(&table.name) {
            if indexes.is_empty() {
                writeln!(out, "#[table(accessor = {accessor}, public)]").unwrap();
            } else {
                writeln!(out, "#[table(").unwrap();
                writeln!(out, "    accessor = {accessor},").unwrap();
                writeln!(out, "    public,").unwrap();
                for idx_col in indexes {
                    writeln!(
                        out,
                        "    index(accessor = {accessor}_by_{idx_col}, btree(columns = [{idx_col}])),",
                    )
                    .unwrap();
                }
                writeln!(out, ")]").unwrap();
            }
        } else {
            writeln!(out, "#[table(accessor = {accessor}, public)]").unwrap();
        }

        writeln!(out, "#[derive(Debug, Clone)]").unwrap();
        writeln!(out, "pub struct {struct_name} {{").unwrap();
        for col in &table.columns {
            match col.role {
                ColumnRole::Pk => {
                    writeln!(out, "    #[primary_key]").unwrap();
                }
                ColumnRole::PkAuto => {
                    writeln!(out, "    #[primary_key]").unwrap();
                    writeln!(out, "    #[auto_inc]").unwrap();
                }
                ColumnRole::Col => {}
            }
            writeln!(out, "    pub {}: {},", col.name, col.col_type.rust_type()).unwrap();
        }
        writeln!(out, "}}\n").unwrap();
    }

    out
}

fn gen_reducers_rs(analyzed: &AnalyzedSchema) -> String {
    let mut out = String::new();
    writeln!(
        out,
        "//! 由 sheetdb-compiler 自动生成的事务 Reducer、公式计算与 O(1) IVM 维护。\n"
    )
    .unwrap();
    writeln!(out, "#![allow(dead_code, unused_mut, unused_parens, unused_variables)]\n").unwrap();
    writeln!(out, "use spacetimedb::{{reducer, ReducerContext, Table}};").unwrap();
    writeln!(out, "use crate::tables::*;").unwrap();
    writeln!(out).unwrap();

    // 1. 生成每张表的行级刷新函数（用于下游 reactive 列与 key_from 建档）
    for table in &analyzed.schema.tables {
        gen_refresh_helper(analyzed, table, &mut out);
    }

    // 2. 生成每个 IVM 绑定的 delta 计算与 O(1) 应用函数
    for binding in &analyzed.ivm_bindings {
        gen_ivm_helpers(analyzed, binding, &mut out);
    }

    // 3. 为每张包含输入列的表生成 upsert_<table_snake> 与 delete_<table_snake> Reducer
    for table in &analyzed.schema.tables {
        let has_input = table
            .columns
            .iter()
            .any(|c| c.mode == ColumnMode::Input && c.role == ColumnRole::Col);
        if !has_input {
            continue;
        }
        gen_upsert_reducer(analyzed, table, &mut out);
        gen_delete_reducer(analyzed, table, &mut out);
    }

    out
}

fn gen_refresh_helper(analyzed: &AnalyzedSchema, table: &TableSpec, out: &mut String) {
    let pk = table.pk_column().unwrap();
    let accessor = to_snake_case(&table.name);
    let struct_name = to_pascal_case(&table.name);
    let pk_param_ty = rust_ref_type(pk.col_type);
    let pk_owned_expr = rust_clone_from_ref(pk.col_type, "key");

    writeln!(
        out,
        "/// 刷新 `{}` 指定主键行的所有 reactive 公式列并执行表级校验。",
        table.name
    )
    .unwrap();
    writeln!(
        out,
        "fn refresh_{accessor}_row(ctx: &ReducerContext, key: {pk_param_ty}, ivm_deltas: &[(&str, i64)]) -> Result<(), String> {{"
    )
    .unwrap();
    writeln!(
        out,
        "    let existed = ctx.db.{accessor}().{}().find({pk_owned_expr});",
        pk.name
    )
    .unwrap();
    writeln!(out, "    let mut row = existed.clone().unwrap_or({struct_name} {{").unwrap();
    for col in &table.columns {
        if col.name == pk.name {
            writeln!(out, "        {}: {pk_owned_expr},", col.name).unwrap();
        } else {
            writeln!(out, "        {}: {},", col.name, default_value_expr(col.col_type)).unwrap();
        }
    }
    writeln!(out, "    }});").unwrap();

    // 应用传入的 IVM 增量
    for col in &table.columns {
        if col.mode == ColumnMode::IvmSum {
            writeln!(out, "    for (col_name, d) in ivm_deltas {{").unwrap();
            writeln!(out, "        if *col_name == \"{}\" {{", col.name).unwrap();
            writeln!(out, "            row.{} += *d;", col.name).unwrap();
            writeln!(out, "        }}").unwrap();
            writeln!(out, "    }}").unwrap();
        }
    }

    // 重算所有 reactive 列
    for col in &table.columns {
        if col.mode == ColumnMode::Reactive {
            if let Some(ast) = analyzed.col_asts.get(&(table.name.clone(), col.name.clone())) {
                let expr_code = emit_expr(analyzed, table, ast, "row", None);
                writeln!(out, "    row.{} = {expr_code};", col.name).unwrap();
            }
        }
    }

    // 执行表级 validate 规则（例如 Inventory 的 no_negative_stock 防超卖！）
    for rule in &table.rules {
        if rule.kind == RuleKind::Validate {
            if let Some(ast) = analyzed.rule_asts.get(&(table.name.clone(), rule.name.clone())) {
                let cond_code = emit_expr(analyzed, table, ast, "row", None);
                let msg = rule
                    .message
                    .as_deref()
                    .unwrap_or("校验规则未通过");
                writeln!(out, "    if !({cond_code}) {{").unwrap();
                writeln!(
                    out,
                    "        return Err(\"{}[{}]: {}\".to_string());",
                    table.name, rule.name, escape_rust_str(msg)
                )
                .unwrap();
                writeln!(out, "    }}").unwrap();
            }
        }
    }

    writeln!(out, "    if existed.is_some() {{").unwrap();
    writeln!(out, "        ctx.db.{accessor}().{}().update(row);", pk.name).unwrap();
    writeln!(out, "    }} else {{").unwrap();
    writeln!(out, "        ctx.db.{accessor}().insert(row);").unwrap();
    writeln!(out, "    }}").unwrap();
    writeln!(out, "    Ok(())").unwrap();
    writeln!(out, "}}\n").unwrap();
}

fn gen_ivm_helpers(analyzed: &AnalyzedSchema, binding: &IvmBinding, out: &mut String) {
    let src_struct = to_pascal_case(&binding.source_table);
    let src_snake = to_snake_case(&binding.source_table);
    let dst_snake = to_snake_case(&binding.target_table);
    let fn_delta = format!("ivm_delta_{src_snake}_to_{dst_snake}_{}", binding.target_col);

    writeln!(
        out,
        "/// [{:?} O(1) IVM] 计算单条 `{}` 行对 `{}[{}]` 的群增量贡献。",
        binding.algebraic_class, binding.source_table, binding.target_table, binding.target_col
    )
    .unwrap();
    writeln!(out, "fn {fn_delta}(row: &{src_struct}) -> i64 {{").unwrap();
    writeln!(out, "    let mut acc: i64 = 0;").unwrap();

    for term in &binding.terms {
        let mut conds = Vec::new();
        for (col, lit) in &term.filters {
            let rhs = emit_literal_cmp(lit);
            let lhs = match lit {
                Literal::Str(_) => format!("row.{col}.as_str()"),
                _ => format!("row.{col}"),
            };
            conds.push(format!("{lhs} == {rhs}"));
        }
        let cond_expr = if conds.is_empty() {
            "true".to_string()
        } else {
            conds.join(" && ")
        };
        let val_expr = match &term.sum_col {
            Some(c) => format!("row.{c}"),
            None => "1".to_string(),
        };
        if term.sign >= 0 {
            writeln!(out, "    if {cond_expr} {{ acc += {val_expr}; }}").unwrap();
        } else {
            writeln!(out, "    if {cond_expr} {{ acc -= {val_expr}; }}").unwrap();
        }
    }
    writeln!(out, "    acc").unwrap();
    writeln!(out, "}}\n").unwrap();

    let _ = analyzed;
}

fn gen_upsert_reducer(analyzed: &AnalyzedSchema, table: &TableSpec, out: &mut String) {
    let pk = table.pk_column().unwrap();
    let accessor = to_snake_case(&table.name);
    let struct_name = to_pascal_case(&table.name);

    let input_cols: Vec<_> = table
        .columns
        .iter()
        .filter(|c| c.mode == ColumnMode::Input)
        .collect();

    writeln!(out, "#[reducer]").unwrap();
    write!(out, "pub fn upsert_{accessor}(ctx: &ReducerContext").unwrap();
    for col in &input_cols {
        write!(out, ", {}: {}", col.name, col.col_type.rust_type()).unwrap();
    }
    writeln!(out, ") -> Result<(), String> {{").unwrap();

    // 查找旧行
    if pk.role == ColumnRole::PkAuto {
        writeln!(
            out,
            "    let old = if {} > 0 {{ ctx.db.{accessor}().{}().find({}) }} else {{ None }};",
            pk.name, pk.name, pk.name
        )
        .unwrap();
    } else {
        writeln!(
            out,
            "    let old = ctx.db.{accessor}().{}().find({}.clone());",
            pk.name, pk.name
        )
        .unwrap();
    }

    // 1. 锁定规则（仅修改已有行时生效）
    let lock_rules: Vec<_> = table
        .rules
        .iter()
        .filter(|r| r.kind == RuleKind::Lock)
        .collect();
    if !lock_rules.is_empty() {
        writeln!(out, "    if let Some(ref prev) = old {{").unwrap();
        for rule in lock_rules {
            if let Some(ast) = analyzed.rule_asts.get(&(table.name.clone(), rule.name.clone())) {
                let cond = emit_expr(analyzed, table, ast, "prev", Some("prev"));
                let msg = rule.message.as_deref().unwrap_or("该记录已被锁定，禁止修改");
                writeln!(out, "        if !({cond}) {{").unwrap();
                writeln!(
                    out,
                    "            return Err(\"{}[{}]: {}\".to_string());",
                    table.name, rule.name, escape_rust_str(msg)
                )
                .unwrap();
                writeln!(out, "        }}").unwrap();
            }
        }
        writeln!(out, "    }}").unwrap();
    }

    // 2. 先构造基础行（输入列填好，其余先填默认值）
    writeln!(out, "    let mut row = {struct_name} {{").unwrap();
    for col in &table.columns {
        if col.mode == ColumnMode::Input {
            writeln!(out, "        {},", col.name).unwrap();
        } else {
            writeln!(out, "        {}: {},", col.name, default_value_expr(col.col_type)).unwrap();
        }
    }
    writeln!(out, "    }};").unwrap();

    // 3. 计算 snapshot 列（新建求值固化，更新沿用旧值）
    for col in &table.columns {
        if col.mode == ColumnMode::Snapshot {
            if let Some(ast) = analyzed.col_asts.get(&(table.name.clone(), col.name.clone())) {
                let expr_code = emit_expr(analyzed, table, ast, "row", None);
                writeln!(out, "    row.{} = match old {{", col.name).unwrap();
                writeln!(out, "        Some(ref prev) => prev.{}.clone(),", col.name).unwrap();
                writeln!(out, "        None => {expr_code},").unwrap();
                writeln!(out, "    }};").unwrap();
            }
        }
    }

    // 4. 计算 reactive 行内列
    for col in &table.columns {
        if col.mode == ColumnMode::Reactive {
            if let Some(ast) = analyzed.col_asts.get(&(table.name.clone(), col.name.clone())) {
                let expr_code = emit_expr(analyzed, table, ast, "row", None);
                writeln!(out, "    row.{} = {expr_code};", col.name).unwrap();
            }
        }
    }

    // 5. 执行表级 validate 规则
    for rule in &table.rules {
        if rule.kind == RuleKind::Validate {
            if let Some(ast) = analyzed.rule_asts.get(&(table.name.clone(), rule.name.clone())) {
                let cond = emit_expr(analyzed, table, ast, "row", None);
                let msg = rule.message.as_deref().unwrap_or("校验规则未通过");
                writeln!(out, "    if !({cond}) {{").unwrap();
                writeln!(
                    out,
                    "        return Err(\"{}[{}]: {}\".to_string());",
                    table.name, rule.name, escape_rust_str(msg)
                )
                .unwrap();
                writeln!(out, "    }}").unwrap();
            }
        }
    }

    // 6. 落库
    writeln!(out, "    let saved = if old.is_some() {{").unwrap();
    writeln!(out, "        ctx.db.{accessor}().{}().update(row)", pk.name).unwrap();
    writeln!(out, "    }} else {{").unwrap();
    writeln!(out, "        ctx.db.{accessor}().insert(row)").unwrap();
    writeln!(out, "    }};").unwrap();

    // 7. 级联触发 key_from 下游表的建档与刷新
    for downstream in &analyzed.schema.tables {
        let Some(dpk) = downstream.pk_column() else { continue };
        if let ColumnMode::KeyFrom { source_table, source_col } = &dpk.mode {
            if source_table == &table.name {
                let d_accessor = to_snake_case(&downstream.name);
                let arg = rust_pass_ref(dpk.col_type, &format!("saved.{source_col}"));
                writeln!(out, "    refresh_{d_accessor}_row(ctx, {arg}, &[])?;").unwrap();
            }
        }
    }

    // 8. 级联触发以本表为源表的 IVM 增量更新
    for binding in &analyzed.ivm_bindings {
        if binding.source_table != table.name {
            continue;
        }
        let src_snake = to_snake_case(&binding.source_table);
        let dst_snake = to_snake_case(&binding.target_table);
        let fn_delta = format!("ivm_delta_{src_snake}_to_{dst_snake}_{}", binding.target_col);
        let key_col = &binding.source_key_col;
        let key_ty = table.column(key_col).unwrap().col_type;

        writeln!(out, "    {{").unwrap();
        writeln!(out, "        let new_d = {fn_delta}(&saved);").unwrap();
        writeln!(out, "        let old_d = old.as_ref().map({fn_delta}).unwrap_or(0);").unwrap();
        writeln!(out, "        if let Some(ref prev) = old {{").unwrap();
        writeln!(out, "            if prev.{key_col} != saved.{key_col} {{").unwrap();
        writeln!(out, "                if old_d != 0 {{").unwrap();
        writeln!(
            out,
            "                    refresh_{dst_snake}_row(ctx, {}, &[(\"{}\", -old_d)])?;",
            rust_pass_ref(key_ty, &format!("prev.{key_col}")),
            binding.target_col
        )
        .unwrap();
        writeln!(out, "                }}").unwrap();
        writeln!(out, "                if new_d != 0 {{").unwrap();
        writeln!(
            out,
            "                    refresh_{dst_snake}_row(ctx, {}, &[(\"{}\", new_d)])?;",
            rust_pass_ref(key_ty, &format!("saved.{key_col}")),
            binding.target_col
        )
        .unwrap();
        writeln!(out, "                }}").unwrap();
        writeln!(out, "            }} else if new_d != old_d {{").unwrap();
        writeln!(
            out,
            "                refresh_{dst_snake}_row(ctx, {}, &[(\"{}\", new_d - old_d)])?;",
            rust_pass_ref(key_ty, &format!("saved.{key_col}")),
            binding.target_col
        )
        .unwrap();
        writeln!(out, "            }}").unwrap();
        writeln!(out, "        }} else if new_d != 0 {{").unwrap();
        writeln!(
            out,
            "            refresh_{dst_snake}_row(ctx, {}, &[(\"{}\", new_d)])?;",
            rust_pass_ref(key_ty, &format!("saved.{key_col}")),
            binding.target_col
        )
        .unwrap();
        writeln!(out, "        }}").unwrap();
        writeln!(out, "    }}").unwrap();
    }

    writeln!(out, "    Ok(())").unwrap();
    writeln!(out, "}}\n").unwrap();
}

fn gen_delete_reducer(analyzed: &AnalyzedSchema, table: &TableSpec, out: &mut String) {
    let pk = table.pk_column().unwrap();
    let accessor = to_snake_case(&table.name);

    writeln!(out, "#[reducer]").unwrap();
    writeln!(
        out,
        "pub fn delete_{accessor}(ctx: &ReducerContext, {}: {}) -> Result<(), String> {{",
        pk.name,
        pk.col_type.rust_type()
    )
    .unwrap();
    writeln!(
        out,
        "    let Some(prev) = ctx.db.{accessor}().{}().find({}.clone()) else {{",
        pk.name, pk.name
    )
    .unwrap();
    writeln!(out, "        return Err(\"{}: 未找到待删除记录\".to_string());", table.name).unwrap();
    writeln!(out, "    }};").unwrap();

    for rule in &table.rules {
        if rule.kind == RuleKind::Lock {
            if let Some(ast) = analyzed.rule_asts.get(&(table.name.clone(), rule.name.clone())) {
                let cond = emit_expr(analyzed, table, ast, "prev", Some("prev"));
                let msg = rule.message.as_deref().unwrap_or("该记录已被锁定，禁止删除");
                writeln!(out, "    if !({cond}) {{").unwrap();
                writeln!(
                    out,
                    "        return Err(\"{}[{}]: {}\".to_string());",
                    table.name, rule.name, escape_rust_str(msg)
                )
                .unwrap();
                writeln!(out, "    }}").unwrap();
            }
        }
    }

    writeln!(out, "    ctx.db.{accessor}().{}().delete({});", pk.name, pk.name).unwrap();

    for binding in &analyzed.ivm_bindings {
        if binding.source_table != table.name {
            continue;
        }
        let src_snake = to_snake_case(&binding.source_table);
        let dst_snake = to_snake_case(&binding.target_table);
        let fn_delta = format!("ivm_delta_{src_snake}_to_{dst_snake}_{}", binding.target_col);
        let key_col = &binding.source_key_col;
        let key_ty = table.column(key_col).unwrap().col_type;
        writeln!(out, "    let old_d = {fn_delta}(&prev);").unwrap();
        writeln!(out, "    if old_d != 0 {{").unwrap();
        writeln!(
            out,
            "        refresh_{dst_snake}_row(ctx, {}, &[(\"{}\", -old_d)])?;",
            rust_pass_ref(key_ty, &format!("prev.{key_col}")),
            binding.target_col
        )
        .unwrap();
        writeln!(out, "    }}").unwrap();
    }

    writeln!(out, "    Ok(())").unwrap();
    writeln!(out, "}}\n").unwrap();
}

/// 将公式 AST 编译为原生 Rust 表达式。
fn emit_expr(
    analyzed: &AnalyzedSchema,
    table: &TableSpec,
    expr: &Expr,
    row_var: &str,
    old_var: Option<&str>,
) -> String {
    match expr {
        Expr::Literal(Literal::Int(v)) => format!("{v}_i64"),
        Expr::Literal(Literal::Float(v)) => format!("{v:?}_f64"),
        Expr::Literal(Literal::Str(s)) => format!("\"{}\".to_string()", escape_rust_str(s)),
        Expr::Literal(Literal::Bool(b)) => b.to_string(),
        Expr::RowCol(c) => {
            let ty = table.column(c).map(|col| col.col_type);
            if ty == Some(ColumnType::String) {
                format!("{row_var}.{c}.clone()")
            } else {
                format!("{row_var}.{c}")
            }
        }
        Expr::OldCol(c) => {
            let v = old_var.unwrap_or(row_var);
            let ty = table.column(c).map(|col| col.col_type);
            if ty == Some(ColumnType::String) {
                format!("{v}.{c}.clone()")
            } else {
                format!("{v}.{c}")
            }
        }
        Expr::TableCol { table: t, col } => format!("/* TableCol {t}[{col}] */ Default::default()"),
        Expr::Unary { op, expr } => {
            let inner = emit_expr(analyzed, table, expr, row_var, old_var);
            match op {
                UnaryOp::Neg => format!("(-({inner}))"),
                UnaryOp::Not => format!("(!({inner}))"),
            }
        }
        Expr::Binary { op, left, right } => {
            let l = emit_expr(analyzed, table, left, row_var, old_var);
            let r = emit_expr(analyzed, table, right, row_var, old_var);
            match op {
                BinOp::Add => format!("(({l}) + ({r}))"),
                BinOp::Sub => format!("(({l}) - ({r}))"),
                BinOp::Mul => format!("(({l}) * ({r}))"),
                BinOp::Div => format!("(({l}) / ({r}))"),
                BinOp::Concat => format!("format!(\"{{}}{{}}\", {l}, {r})"),
                BinOp::Eq => format!("(({l}) == ({r}))"),
                BinOp::Neq => format!("(({l}) != ({r}))"),
                BinOp::Lt => format!("(({l}) < ({r}))"),
                BinOp::Lte => format!("(({l}) <= ({r}))"),
                BinOp::Gt => format!("(({l}) > ({r}))"),
                BinOp::Gte => format!("(({l}) >= ({r}))"),
            }
        }
        Expr::Call { name, args } => match name.as_str() {
            "IF" => {
                let c = emit_expr(analyzed, table, &args[0], row_var, old_var);
                let t = emit_expr(analyzed, table, &args[1], row_var, old_var);
                let e = emit_expr(analyzed, table, &args[2], row_var, old_var);
                format!("(if {c} {{ {t} }} else {{ {e} }})")
            }
            "AND" => {
                let parts: Vec<_> = args
                    .iter()
                    .map(|a| format!("({})", emit_expr(analyzed, table, a, row_var, old_var)))
                    .collect();
                format!("({})", parts.join(" && "))
            }
            "OR" => {
                let parts: Vec<_> = args
                    .iter()
                    .map(|a| format!("({})", emit_expr(analyzed, table, a, row_var, old_var)))
                    .collect();
                format!("({})", parts.join(" || "))
            }
            "NOT" => {
                let a = emit_expr(analyzed, table, &args[0], row_var, old_var);
                format!("(!({a}))")
            }
            "ABS" => {
                let a = emit_expr(analyzed, table, &args[0], row_var, old_var);
                format!("(({a}).abs())")
            }
            "MIN" if args.len() == 2 => {
                let a = emit_expr(analyzed, table, &args[0], row_var, old_var);
                let b = emit_expr(analyzed, table, &args[1], row_var, old_var);
                format!("std::cmp::min({a}, {b})")
            }
            "MAX" if args.len() == 2 => {
                let a = emit_expr(analyzed, table, &args[0], row_var, old_var);
                let b = emit_expr(analyzed, table, &args[1], row_var, old_var);
                format!("std::cmp::max({a}, {b})")
            }
            "XLOOKUP" => {
                let key_expr = emit_expr(analyzed, table, &args[0], row_var, old_var);
                let (lookup_table, lookup_col) = match &args[1] {
                    Expr::TableCol { table, col } => (table.as_str(), col.as_str()),
                    _ => unreachable!("已由类型检查确保为 TableCol"),
                };
                let ret_col = match &args[2] {
                    Expr::TableCol { col, .. } => col.as_str(),
                    _ => unreachable!("已由类型检查确保为 TableCol"),
                };
                let ret_ty = analyzed
                    .schema
                    .table(lookup_table)
                    .and_then(|t| t.column(ret_col))
                    .map(|c| c.col_type)
                    .unwrap_or(ColumnType::I64);
                let fallback = if args.len() == 4 {
                    emit_expr(analyzed, table, &args[3], row_var, old_var)
                } else {
                    default_value_expr(ret_ty).to_string()
                };
                let acc = to_snake_case(lookup_table);
                let map_ret = if ret_ty == ColumnType::String {
                    format!("r.{ret_col}.clone()")
                } else {
                    format!("r.{ret_col}")
                };
                format!(
                    "ctx.db.{acc}().{lookup_col}().find({key_expr}).map(|r| {map_ret}).unwrap_or_else(|| {fallback})"
                )
            }
            _ => "Default::default()".to_string(),
        },
    }
}

fn emit_literal_cmp(lit: &Literal) -> String {
    match lit {
        Literal::Int(v) => format!("{v}_i64"),
        Literal::Float(v) => format!("{v:?}_f64"),
        Literal::Str(s) => format!("\"{}\"", escape_rust_str(s)),
        Literal::Bool(b) => b.to_string(),
    }
}

fn default_value_expr(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::String => "String::new()",
        ColumnType::I64 => "0_i64",
        ColumnType::U64 => "0_u64",
        ColumnType::F64 => "0.0_f64",
        ColumnType::Bool => "false",
    }
}

fn rust_ref_type(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::String => "&str",
        ColumnType::I64 => "i64",
        ColumnType::U64 => "u64",
        ColumnType::F64 => "f64",
        ColumnType::Bool => "bool",
    }
}

fn rust_clone_from_ref(ty: ColumnType, var: &str) -> String {
    match ty {
        ColumnType::String => format!("{var}.to_string()"),
        _ => var.to_string(),
    }
}

fn rust_pass_ref(ty: ColumnType, expr: &str) -> String {
    match ty {
        ColumnType::String => format!("&{expr}"),
        _ => expr.to_string(),
    }
}

fn escape_rust_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
