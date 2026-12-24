//! 将 `已分析架构` 生成为可直接 `spacetime build` 编译的 SpacetimeDB 2.x Rust 模块。

use std::fmt::Write;
use std::path::Path;

use anyhow::{Context, Result};
use sheetdb_ir::{
    一元运算, 二元运算, 列模式, 列类型, 列角色, 增量绑定, 字面量, 已分析架构, 表定义, 表达式,
    规则类别, 转大驼峰命名, 转蛇形命名,
};

const SPACETIMEDB_版本: &str = "=2.16.1";

/// 生成完整的 SpacetimeDB 2.x Rust 模块目录。
pub fn 生成SpacetimeDB模块(已分析: &已分析架构, 输出目录: &Path) -> Result<()> {
    let 源码目录 = 输出目录.join("src");
    std::fs::create_dir_all(&源码目录)
        .with_context(|| format!("无法创建输出目录 {}", 源码目录.display()))?;

    let 配置文件 = 生成Cargo配置(&已分析.架构.模块名);
    let 入口文件 = 生成入口源码();
    let 表定义文件 = 生成表定义源码(已分析);
    let 事务文件 = 生成事务源码(已分析);

    std::fs::write(输出目录.join("Cargo.toml"), 配置文件)?;
    std::fs::write(源码目录.join("lib.rs"), 入口文件)?;
    std::fs::write(源码目录.join("tables.rs"), 表定义文件)?;
    std::fs::write(源码目录.join("reducers.rs"), 事务文件)?;

    // 写出 schema.lock.json 以便下次编译做 Schema Diff
    let 锁定文件 = serde_json::to_string_pretty(&已分析.架构)?;
    std::fs::write(输出目录.join("schema.lock.json"), 锁定文件)?;

    Ok(())
}

fn 生成Cargo配置(模块名: &str) -> String {
    format!(
        r#"[package]
name = "{模块名}"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
spacetimedb = "{SPACETIMEDB_版本}"

[workspace]
"#
    )
}

fn 生成入口源码() -> String {
    r#"//! 由 sheetdb-compiler 自动生成的 SpacetimeDB 2.x 模块。

pub mod reducers;
pub mod tables;
"#
    .to_string()
}

fn 生成表定义源码(已分析: &已分析架构) -> String {
    let mut 输出 = String::new();
    writeln!(输出, "//! 由 sheetdb-compiler 自动生成的表定义与推导索引。\n").unwrap();
    writeln!(输出, "#![allow(non_camel_case_types, non_snake_case)]\n").unwrap();
    writeln!(输出, "use spacetimedb::table;\n").unwrap();

    for 表 in &已分析.架构.表列表 {
        let 访问器名 = 转蛇形命名(&表.表名);
        let 结构体名 = 表结构体名(&表.表名);

        if let Some(索引集合) = 已分析.推导索引.get(&表.表名) {
            if 索引集合.is_empty() {
                writeln!(输出, "#[table(accessor = {访问器名}, public)]").unwrap();
            } else {
                writeln!(输出, "#[table(").unwrap();
                writeln!(输出, "    accessor = {访问器名},").unwrap();
                writeln!(输出, "    public,").unwrap();
                for 索引列 in 索引集合 {
                    writeln!(
                        输出,
                        "    index(accessor = {访问器名}_by_{索引列}, btree(columns = [{索引列}])),",
                    )
                    .unwrap();
                }
                writeln!(输出, ")]").unwrap();
            }
        } else {
            writeln!(输出, "#[table(accessor = {访问器名}, public)]").unwrap();
        }

        writeln!(输出, "#[derive(Debug, Clone)]").unwrap();
        writeln!(输出, "pub struct {结构体名} {{").unwrap();
        for 列 in &表.列列表 {
            match 列.角色 {
                列角色::主键 => {
                    writeln!(输出, "    #[primary_key]").unwrap();
                }
                列角色::自增主键 => {
                    writeln!(输出, "    #[primary_key]").unwrap();
                    writeln!(输出, "    #[auto_inc]").unwrap();
                }
                列角色::普通列 => {}
            }
            writeln!(输出, "    pub {}: {},", 列.列名, 列.类型.rust类型名()).unwrap();
        }
        writeln!(输出, "}}\n").unwrap();
    }

    输出
}

fn 生成事务源码(已分析: &已分析架构) -> String {
    let mut 输出 = String::new();
    writeln!(
        输出,
        "//! 由 sheetdb-compiler 自动生成的事务 Reducer、公式计算与 O(1) IVM 维护。\n"
    )
    .unwrap();
    writeln!(
        输出,
        "#![allow(dead_code, unused_mut, unused_parens, unused_variables, non_camel_case_types, non_snake_case)]\n"
    )
    .unwrap();
    writeln!(输出, "use spacetimedb::{{reducer, ReducerContext, Table}};").unwrap();
    writeln!(输出, "use crate::tables::*;").unwrap();
    writeln!(输出).unwrap();

    // 1. 生成每张表的行级刷新函数（用于下游响应式列与跟随主键建档）
    for 表 in &已分析.架构.表列表 {
        生成刷新辅助函数(已分析, 表, &mut 输出);
    }

    // 2. 生成每个 IVM 绑定的增量计算函数
    for 绑定 in &已分析.增量绑定列表 {
        生成增量辅助函数(已分析, 绑定, &mut 输出);
    }

    // 3. 为每张包含输入列的表生成 upsert_<表名> 与 delete_<表名> Reducer
    for 表 in &已分析.架构.表列表 {
        let 含输入列 = 表
            .列列表
            .iter()
            .any(|列| 列.模式 == 列模式::输入 && 列.角色 == 列角色::普通列);
        if !含输入列 {
            continue;
        }
        生成写入事务(已分析, 表, &mut 输出);
        生成删除事务(已分析, 表, &mut 输出);
    }

    输出
}

fn 生成刷新辅助函数(已分析: &已分析架构, 表: &表定义, 输出: &mut String) {
    let 主键 = 表.主键列().unwrap();
    let 访问器名 = 转蛇形命名(&表.表名);
    let 结构体名 = 表结构体名(&表.表名);
    let 主键引用类型 = rust引用类型(主键.类型);
    let 主键自有表达式 = rust从引用克隆(主键.类型, "key");

    writeln!(
        输出,
        "/// 刷新 `{}` 指定主键行的所有响应式公式列并执行表级校验。",
        表.表名
    )
    .unwrap();
    writeln!(
        输出,
        "fn refresh_{访问器名}_row(ctx: &ReducerContext, key: {主键引用类型}, ivm_deltas: &[(&str, i64)]) -> Result<(), String> {{"
    )
    .unwrap();
    writeln!(
        输出,
        "    let existed = ctx.db.{访问器名}().{}().find({主键自有表达式});",
        主键.列名
    )
    .unwrap();
    writeln!(输出, "    let mut row = existed.clone().unwrap_or({结构体名} {{").unwrap();
    for 列 in &表.列列表 {
        if 列.列名 == 主键.列名 {
            writeln!(输出, "        {}: {主键自有表达式},", 列.列名).unwrap();
        } else {
            writeln!(输出, "        {}: {},", 列.列名, 默认值表达式(列.类型)).unwrap();
        }
    }
    writeln!(输出, "    }});").unwrap();

    // 应用传入的 IVM 增量
    for 列 in &表.列列表 {
        if 列.模式 == 列模式::增量聚合 {
            writeln!(输出, "    for (col_name, d) in ivm_deltas {{").unwrap();
            writeln!(输出, "        if *col_name == \"{}\" {{", 列.列名).unwrap();
            writeln!(输出, "            row.{} += *d;", 列.列名).unwrap();
            writeln!(输出, "        }}").unwrap();
            writeln!(输出, "    }}").unwrap();
        }
    }

    // 重算所有响应式列
    for 列 in &表.列列表 {
        if 列.模式 == 列模式::响应式 {
            if let Some(语法树) = 已分析.列语法树.get(&(表.表名.clone(), 列.列名.clone())) {
                let 表达式代码 = 输出表达式代码(已分析, 表, 语法树, "row", None);
                writeln!(输出, "    row.{} = {表达式代码};", 列.列名).unwrap();
            }
        }
    }

    // 执行表级校验规则
    for 规则 in &表.规则列表 {
        if 规则.类别 == 规则类别::校验 {
            if let Some(语法树) = 已分析.规则语法树.get(&(表.表名.clone(), 规则.规则名.clone())) {
                let 条件代码 = 输出表达式代码(已分析, 表, 语法树, "row", None);
                let 提示 = 规则.提示消息.as_deref().unwrap_or("校验规则未通过");
                writeln!(输出, "    if !({条件代码}) {{").unwrap();
                writeln!(
                    输出,
                    "        return Err(\"{}[{}]: {}\".to_string());",
                    表.表名,
                    规则.规则名,
                    转义Rust字符串(提示)
                )
                .unwrap();
                writeln!(输出, "    }}").unwrap();
            }
        }
    }

    writeln!(输出, "    if existed.is_some() {{").unwrap();
    writeln!(输出, "        ctx.db.{访问器名}().{}().update(row);", 主键.列名).unwrap();
    writeln!(输出, "    }} else {{").unwrap();
    writeln!(输出, "        ctx.db.{访问器名}().insert(row);").unwrap();
    writeln!(输出, "    }}").unwrap();
    writeln!(输出, "    Ok(())").unwrap();
    writeln!(输出, "}}\n").unwrap();
}

fn 生成增量辅助函数(已分析: &已分析架构, 绑定: &增量绑定, 输出: &mut String) {
    let 源结构体 = 表结构体名(&绑定.源表名);
    let 源蛇形 = 转蛇形命名(&绑定.源表名);
    let 目标蛇形 = 转蛇形命名(&绑定.目标表名);
    let 增量函数名 = format!("ivm_delta_{源蛇形}_to_{目标蛇形}_{}", 绑定.目标列名);

    writeln!(
        输出,
        "/// [{:?} O(1) IVM] 计算单条 `{}` 行对 `{}[{}]` 的群增量贡献。",
        绑定.代数类别, 绑定.源表名, 绑定.目标表名, 绑定.目标列名
    )
    .unwrap();
    writeln!(输出, "fn {增量函数名}(row: &{源结构体}) -> i64 {{").unwrap();
    writeln!(输出, "    let mut acc: i64 = 0;").unwrap();

    for 项 in &绑定.项列表 {
        let mut 条件列表 = Vec::new();
        for (列名, 字面) in &项.过滤条件 {
            let 右值 = 输出字面量比较(字面);
            let 左值 = match 字面 {
                字面量::字符串(_) => format!("row.{列名}.as_str()"),
                _ => format!("row.{列名}"),
            };
            条件列表.push(format!("{左值} == {右值}"));
        }
        let 条件表达式 = if 条件列表.is_empty() {
            "true".to_string()
        } else {
            条件列表.join(" && ")
        };
        let 贡献值表达式 = match &项.求和列 {
            Some(列名) => format!("row.{列名}"),
            None => "1".to_string(),
        };
        if 项.符号 >= 0 {
            writeln!(输出, "    if {条件表达式} {{ acc += {贡献值表达式}; }}").unwrap();
        } else {
            writeln!(输出, "    if {条件表达式} {{ acc -= {贡献值表达式}; }}").unwrap();
        }
    }
    writeln!(输出, "    acc").unwrap();
    writeln!(输出, "}}\n").unwrap();

    let _ = 已分析;
}

fn 生成写入事务(已分析: &已分析架构, 表: &表定义, 输出: &mut String) {
    let 主键 = 表.主键列().unwrap();
    let 访问器名 = 转蛇形命名(&表.表名);
    let 结构体名 = 表结构体名(&表.表名);

    let 输入列列表: Vec<_> = 表
        .列列表
        .iter()
        .filter(|列| 列.模式 == 列模式::输入)
        .collect();

    writeln!(输出, "#[reducer]").unwrap();
    write!(输出, "pub fn upsert_{访问器名}(ctx: &ReducerContext").unwrap();
    for 列 in &输入列列表 {
        write!(输出, ", {}: {}", 列.列名, 列.类型.rust类型名()).unwrap();
    }
    writeln!(输出, ") -> Result<(), String> {{").unwrap();

    // 查找旧行
    if 主键.角色 == 列角色::自增主键 {
        writeln!(
            输出,
            "    let old = if {} > 0 {{ ctx.db.{访问器名}().{}().find({}) }} else {{ None }};",
            主键.列名, 主键.列名, 主键.列名
        )
        .unwrap();
    } else {
        writeln!(
            输出,
            "    let old = ctx.db.{访问器名}().{}().find({}.clone());",
            主键.列名, 主键.列名
        )
        .unwrap();
    }

    // 1. 锁定规则（仅修改已有行时生效）
    let 锁定规则列表: Vec<_> = 表
        .规则列表
        .iter()
        .filter(|规则| 规则.类别 == 规则类别::锁定)
        .collect();
    if !锁定规则列表.is_empty() {
        writeln!(输出, "    if let Some(ref prev) = old {{").unwrap();
        for 规则 in 锁定规则列表 {
            if let Some(语法树) = 已分析.规则语法树.get(&(表.表名.clone(), 规则.规则名.clone())) {
                let 条件 = 输出表达式代码(已分析, 表, 语法树, "prev", Some("prev"));
                let 提示 = 规则.提示消息.as_deref().unwrap_or("该记录已被锁定，禁止修改");
                writeln!(输出, "        if !({条件}) {{").unwrap();
                writeln!(
                    输出,
                    "            return Err(\"{}[{}]: {}\".to_string());",
                    表.表名,
                    规则.规则名,
                    转义Rust字符串(提示)
                )
                .unwrap();
                writeln!(输出, "        }}").unwrap();
            }
        }
        writeln!(输出, "    }}").unwrap();
    }

    // 2. 先构造基础行
    writeln!(输出, "    let mut row = {结构体名} {{").unwrap();
    for 列 in &表.列列表 {
        if 列.模式 == 列模式::输入 {
            writeln!(输出, "        {},", 列.列名).unwrap();
        } else {
            writeln!(输出, "        {}: {},", 列.列名, 默认值表达式(列.类型)).unwrap();
        }
    }
    writeln!(输出, "    }};").unwrap();

    // 3. 计算快照列（新建求值固化，更新沿用旧值）
    for 列 in &表.列列表 {
        if 列.模式 == 列模式::快照 {
            if let Some(语法树) = 已分析.列语法树.get(&(表.表名.clone(), 列.列名.clone())) {
                let 表达式代码 = 输出表达式代码(已分析, 表, 语法树, "row", None);
                writeln!(输出, "    row.{} = match old {{", 列.列名).unwrap();
                writeln!(输出, "        Some(ref prev) => prev.{}.clone(),", 列.列名).unwrap();
                writeln!(输出, "        None => {表达式代码},").unwrap();
                writeln!(输出, "    }};").unwrap();
            }
        }
    }

    // 4. 计算响应式行内列
    for 列 in &表.列列表 {
        if 列.模式 == 列模式::响应式 {
            if let Some(语法树) = 已分析.列语法树.get(&(表.表名.clone(), 列.列名.clone())) {
                let 表达式代码 = 输出表达式代码(已分析, 表, 语法树, "row", None);
                writeln!(输出, "    row.{} = {表达式代码};", 列.列名).unwrap();
            }
        }
    }

    // 5. 执行表级校验规则
    for 规则 in &表.规则列表 {
        if 规则.类别 == 规则类别::校验 {
            if let Some(语法树) = 已分析.规则语法树.get(&(表.表名.clone(), 规则.规则名.clone())) {
                let 条件 = 输出表达式代码(已分析, 表, 语法树, "row", None);
                let 提示 = 规则.提示消息.as_deref().unwrap_or("校验规则未通过");
                writeln!(输出, "    if !({条件}) {{").unwrap();
                writeln!(
                    输出,
                    "        return Err(\"{}[{}]: {}\".to_string());",
                    表.表名,
                    规则.规则名,
                    转义Rust字符串(提示)
                )
                .unwrap();
                writeln!(输出, "    }}").unwrap();
            }
        }
    }

    // 6. 落库
    writeln!(输出, "    let saved = if old.is_some() {{").unwrap();
    writeln!(输出, "        ctx.db.{访问器名}().{}().update(row)", 主键.列名).unwrap();
    writeln!(输出, "    }} else {{").unwrap();
    writeln!(输出, "        ctx.db.{访问器名}().insert(row)").unwrap();
    writeln!(输出, "    }};").unwrap();

    // 7. 级联触发跟随主键下游表的建档与刷新
    for 下游表 in &已分析.架构.表列表 {
        let Some(下游主键) = 下游表.主键列() else { continue };
        if let 列模式::跟随主键 { 源表名, 源列名 } = &下游主键.模式 {
            if 源表名 == &表.表名 {
                let 下游访问器 = 转蛇形命名(&下游表.表名);
                let 参数 = rust传引用(下游主键.类型, &format!("saved.{源列名}"));
                writeln!(输出, "    refresh_{下游访问器}_row(ctx, {参数}, &[])?;").unwrap();
            }
        }
    }

    // 8. 级联触发以本表为源表的 IVM 增量更新
    for 绑定 in &已分析.增量绑定列表 {
        if 绑定.源表名 != 表.表名 {
            continue;
        }
        let 源蛇形 = 转蛇形命名(&绑定.源表名);
        let 目标蛇形 = 转蛇形命名(&绑定.目标表名);
        let 增量函数名 = format!("ivm_delta_{源蛇形}_to_{目标蛇形}_{}", 绑定.目标列名);
        let 键列 = &绑定.源键列;
        let 键类型 = 表.查找列(键列).unwrap().类型;

        writeln!(输出, "    {{").unwrap();
        writeln!(输出, "        let new_d = {增量函数名}(&saved);").unwrap();
        writeln!(输出, "        let old_d = old.as_ref().map({增量函数名}).unwrap_or(0);").unwrap();
        writeln!(输出, "        if let Some(ref prev) = old {{").unwrap();
        writeln!(输出, "            if prev.{键列} != saved.{键列} {{").unwrap();
        writeln!(输出, "                if old_d != 0 {{").unwrap();
        writeln!(
            输出,
            "                    refresh_{目标蛇形}_row(ctx, {}, &[(\"{}\", -old_d)])?;",
            rust传引用(键类型, &format!("prev.{键列}")),
            绑定.目标列名
        )
        .unwrap();
        writeln!(输出, "                }}").unwrap();
        writeln!(输出, "                if new_d != 0 {{").unwrap();
        writeln!(
            输出,
            "                    refresh_{目标蛇形}_row(ctx, {}, &[(\"{}\", new_d)])?;",
            rust传引用(键类型, &format!("saved.{键列}")),
            绑定.目标列名
        )
        .unwrap();
        writeln!(输出, "                }}").unwrap();
        writeln!(输出, "            }} else if new_d != old_d {{").unwrap();
        writeln!(
            输出,
            "                refresh_{目标蛇形}_row(ctx, {}, &[(\"{}\", new_d - old_d)])?;",
            rust传引用(键类型, &format!("saved.{键列}")),
            绑定.目标列名
        )
        .unwrap();
        writeln!(输出, "            }}").unwrap();
        writeln!(输出, "        }} else if new_d != 0 {{").unwrap();
        writeln!(
            输出,
            "            refresh_{目标蛇形}_row(ctx, {}, &[(\"{}\", new_d)])?;",
            rust传引用(键类型, &format!("saved.{键列}")),
            绑定.目标列名
        )
        .unwrap();
        writeln!(输出, "        }}").unwrap();
        writeln!(输出, "    }}").unwrap();
    }

    writeln!(输出, "    Ok(())").unwrap();
    writeln!(输出, "}}\n").unwrap();
}

fn 生成删除事务(已分析: &已分析架构, 表: &表定义, 输出: &mut String) {
    let 主键 = 表.主键列().unwrap();
    let 访问器名 = 转蛇形命名(&表.表名);

    writeln!(输出, "#[reducer]").unwrap();
    writeln!(
        输出,
        "pub fn delete_{访问器名}(ctx: &ReducerContext, {}: {}) -> Result<(), String> {{",
        主键.列名,
        主键.类型.rust类型名()
    )
    .unwrap();
    writeln!(
        输出,
        "    let Some(prev) = ctx.db.{访问器名}().{}().find({}.clone()) else {{",
        主键.列名, 主键.列名
    )
    .unwrap();
    writeln!(输出, "        return Err(\"{}: 未找到待删除记录\".to_string());", 表.表名).unwrap();
    writeln!(输出, "    }};").unwrap();

    for 规则 in &表.规则列表 {
        if 规则.类别 == 规则类别::锁定 {
            if let Some(语法树) = 已分析.规则语法树.get(&(表.表名.clone(), 规则.规则名.clone())) {
                let 条件 = 输出表达式代码(已分析, 表, 语法树, "prev", Some("prev"));
                let 提示 = 规则.提示消息.as_deref().unwrap_or("该记录已被锁定，禁止删除");
                writeln!(输出, "    if !({条件}) {{").unwrap();
                writeln!(
                    输出,
                    "        return Err(\"{}[{}]: {}\".to_string());",
                    表.表名,
                    规则.规则名,
                    转义Rust字符串(提示)
                )
                .unwrap();
                writeln!(输出, "    }}").unwrap();
            }
        }
    }

    writeln!(输出, "    ctx.db.{访问器名}().{}().delete({});", 主键.列名, 主键.列名).unwrap();

    for 绑定 in &已分析.增量绑定列表 {
        if 绑定.源表名 != 表.表名 {
            continue;
        }
        let 源蛇形 = 转蛇形命名(&绑定.源表名);
        let 目标蛇形 = 转蛇形命名(&绑定.目标表名);
        let 增量函数名 = format!("ivm_delta_{源蛇形}_to_{目标蛇形}_{}", 绑定.目标列名);
        let 键列 = &绑定.源键列;
        let 键类型 = 表.查找列(键列).unwrap().类型;
        writeln!(输出, "    let old_d = {增量函数名}(&prev);").unwrap();
        writeln!(输出, "    if old_d != 0 {{").unwrap();
        writeln!(
            输出,
            "        refresh_{目标蛇形}_row(ctx, {}, &[(\"{}\", -old_d)])?;",
            rust传引用(键类型, &format!("prev.{键列}")),
            绑定.目标列名
        )
        .unwrap();
        writeln!(输出, "    }}").unwrap();
    }

    writeln!(输出, "    Ok(())").unwrap();
    writeln!(输出, "}}\n").unwrap();
}

/// 将公式 AST 编译为原生 Rust 表达式。
fn 输出表达式代码(
    已分析: &已分析架构,
    当前表: &表定义,
    节点: &表达式,
    行变量名: &str,
    旧行变量名: Option<&str>,
) -> String {
    match 节点 {
        表达式::字面量(字面量::整数(值)) => format!("{值}_i64"),
        表达式::字面量(字面量::浮点(值)) => format!("{值:?}_f64"),
        表达式::字面量(字面量::字符串(文本)) => format!("\"{}\".to_string()", 转义Rust字符串(文本)),
        表达式::字面量(字面量::布尔(值)) => 值.to_string(),
        表达式::当前行列(列名) => {
            let 类型 = 当前表.查找列(列名).map(|列| 列.类型);
            if 类型 == Some(列类型::字符串) {
                format!("{行变量名}.{列名}.clone()")
            } else {
                format!("{行变量名}.{列名}")
            }
        }
        表达式::旧行列(列名) => {
            let 变量 = 旧行变量名.unwrap_or(行变量名);
            let 类型 = 当前表.查找列(列名).map(|列| 列.类型);
            if 类型 == Some(列类型::字符串) {
                format!("{变量}.{列名}.clone()")
            } else {
                format!("{变量}.{列名}")
            }
        }
        表达式::跨表列 { 表名, 列名 } => format!("/* TableCol {表名}[{列名}] */ Default::default()"),
        表达式::一元 { 运算, 内部 } => {
            let 内表达式 = 输出表达式代码(已分析, 当前表, 内部, 行变量名, 旧行变量名);
            match 运算 {
                一元运算::取负 => format!("(-({内表达式}))"),
                一元运算::取反 => format!("(!({内表达式}))"),
            }
        }
        表达式::二元 { 运算, 左, 右 } => {
            let 左代码 = 输出表达式代码(已分析, 当前表, 左, 行变量名, 旧行变量名);
            let 右代码 = 输出表达式代码(已分析, 当前表, 右, 行变量名, 旧行变量名);
            match 运算 {
                二元运算::加 => format!("(({左代码}) + ({右代码}))"),
                二元运算::减 => format!("(({左代码}) - ({右代码}))"),
                二元运算::乘 => format!("(({左代码}) * ({右代码}))"),
                二元运算::除 => format!("(({左代码}) / ({右代码}))"),
                二元运算::拼接 => format!("format!(\"{{}}{{}}\", {左代码}, {右代码})"),
                二元运算::等于 => format!("(({左代码}) == ({右代码}))"),
                二元运算::不等于 => format!("(({左代码}) != ({右代码}))"),
                二元运算::小于 => format!("(({左代码}) < ({右代码}))"),
                二元运算::小于等于 => format!("(({左代码}) <= ({右代码}))"),
                二元运算::大于 => format!("(({左代码}) > ({右代码}))"),
                二元运算::大于等于 => format!("(({左代码}) >= ({右代码}))"),
            }
        }
        表达式::函数调用 { 函数名, 参数列表 } => match 函数名.as_str() {
            "IF" => {
                let 条件 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                let 真分支 = 输出表达式代码(已分析, 当前表, &参数列表[1], 行变量名, 旧行变量名);
                let 假分支 = 输出表达式代码(已分析, 当前表, &参数列表[2], 行变量名, 旧行变量名);
                format!("(if {条件} {{ {真分支} }} else {{ {假分支} }})")
            }
            "AND" => {
                let 各项: Vec<_> = 参数列表
                    .iter()
                    .map(|参数| format!("({})", 输出表达式代码(已分析, 当前表, 参数, 行变量名, 旧行变量名)))
                    .collect();
                format!("({})", 各项.join(" && "))
            }
            "OR" => {
                let 各项: Vec<_> = 参数列表
                    .iter()
                    .map(|参数| format!("({})", 输出表达式代码(已分析, 当前表, 参数, 行变量名, 旧行变量名)))
                    .collect();
                format!("({})", 各项.join(" || "))
            }
            "NOT" => {
                let 参数 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                format!("(!({参数}))")
            }
            "ABS" => {
                let 参数 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                format!("(({参数}).abs())")
            }
            "MIN" if 参数列表.len() == 2 => {
                let 甲 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                let 乙 = 输出表达式代码(已分析, 当前表, &参数列表[1], 行变量名, 旧行变量名);
                format!("std::cmp::min({甲}, {乙})")
            }
            "MAX" if 参数列表.len() == 2 => {
                let 甲 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                let 乙 = 输出表达式代码(已分析, 当前表, &参数列表[1], 行变量名, 旧行变量名);
                format!("std::cmp::max({甲}, {乙})")
            }
            "XLOOKUP" => {
                let 键表达式 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                let (查找表, 查找列) = match &参数列表[1] {
                    表达式::跨表列 { 表名, 列名 } => (表名.as_str(), 列名.as_str()),
                    _ => unreachable!("已由类型检查确保为跨表列"),
                };
                let 返回列 = match &参数列表[2] {
                    表达式::跨表列 { 列名, .. } => 列名.as_str(),
                    _ => unreachable!("已由类型检查确保为跨表列"),
                };
                let 返回类型 = 已分析
                    .架构
                    .查找表(查找表)
                    .and_then(|目标表| 目标表.查找列(返回列))
                    .map(|列| 列.类型)
                    .unwrap_or(列类型::整数64);
                let 兜底值 = if 参数列表.len() == 4 {
                    输出表达式代码(已分析, 当前表, &参数列表[3], 行变量名, 旧行变量名)
                } else {
                    默认值表达式(返回类型).to_string()
                };
                let 访问器 = 转蛇形命名(查找表);
                let 取值代码 = if 返回类型 == 列类型::字符串 {
                    format!("r.{返回列}.clone()")
                } else {
                    format!("r.{返回列}")
                };
                format!(
                    "ctx.db.{访问器}().{查找列}().find({键表达式}).map(|r| {取值代码}).unwrap_or_else(|| {兜底值})"
                )
            }
            _ => "Default::default()".to_string(),
        },
    }
}

fn 输出字面量比较(字面: &字面量) -> String {
    match 字面 {
        字面量::整数(值) => format!("{值}_i64"),
        字面量::浮点(值) => format!("{值:?}_f64"),
        字面量::字符串(文本) => format!("\"{}\"", 转义Rust字符串(文本)),
        字面量::布尔(值) => 值.to_string(),
    }
}

fn 默认值表达式(类型: 列类型) -> &'static str {
    match 类型 {
        列类型::字符串 => "String::new()",
        列类型::整数64 => "0_i64",
        列类型::无符号64 => "0_u64",
        列类型::浮点64 => "0.0_f64",
        列类型::布尔 => "false",
    }
}

fn rust引用类型(类型: 列类型) -> &'static str {
    match 类型 {
        列类型::字符串 => "&str",
        列类型::整数64 => "i64",
        列类型::无符号64 => "u64",
        列类型::浮点64 => "f64",
        列类型::布尔 => "bool",
    }
}

fn rust从引用克隆(类型: 列类型, 变量名: &str) -> String {
    match 类型 {
        列类型::字符串 => format!("{变量名}.to_string()"),
        _ => 变量名.to_string(),
    }
}

fn rust传引用(类型: 列类型, 表达式文本: &str) -> String {
    match 类型 {
        列类型::字符串 => format!("&{表达式文本}"),
        _ => 表达式文本.to_string(),
    }
}

/// 当表名无大小写区分（如纯中文 `商品表`）时，避免生成的 Struct 与 SpacetimeDB
/// `#[table(accessor = ...)]` 同名 Trait 在类型命名空间冲突，自动追加 `Row` 后缀。
fn 表结构体名(表名: &str) -> String {
    let 访问器名 = 转蛇形命名(表名);
    let 大驼峰名 = 转大驼峰命名(表名);
    if 大驼峰名 == 访问器名 {
        format!("{大驼峰名}Row")
    } else {
        大驼峰名
    }
}

fn 转义Rust字符串(文本: &str) -> String {
    文本.replace('\\', "\\\\").replace('"', "\\\"")
}
