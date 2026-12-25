//! 将 `已分析架构` 生成为可直接 `spacetime build` 编译的 SpacetimeDB 2.x Rust 模块。

use std::fmt::Write;
use std::path::Path;

use anyhow::{Context, Result};
use sheetdb_algebra::代数类别;
use sheetdb_ir::{
    一元运算, 二元运算, 列模式, 列类型, 列角色, 增量绑定, 字面量, 工作簿架构, 已分析架构,
    极值方向, 表定义, 表达式, 规则类别, 转大驼峰命名, 转蛇形命名,
};

const SPACETIMEDB_版本: &str = "=2.19.0";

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
    writeln!(输出, "/// SheetDB 内置自描述元数据表（供桌面端/同步桥零配置拉取完整工作簿架构）。").unwrap();
    writeln!(输出, "#[table(accessor = _sheetdb_meta, public)]").unwrap();
    writeln!(输出, "#[derive(Debug, Clone)]").unwrap();
    writeln!(输出, "pub struct _SheetDbMetaRow {{").unwrap();
    writeln!(输出, "    #[primary_key]").unwrap();
    writeln!(输出, "    pub key: String,").unwrap();
    writeln!(输出, "    #[default(\"\")]").unwrap();
    writeln!(输出, "    pub value: String,").unwrap();
    writeln!(输出, "}}\n").unwrap();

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
                列角色::普通列 => {
                    writeln!(输出, "    #[default({})]", 宏默认值表达式(列.类型)).unwrap();
                }
            }
            writeln!(输出, "    pub {}: {},", 列.列名, 列.类型.rust类型名()).unwrap();
        }
        // 为直积群（AVERAGEIFS）自动生成 O(1) 伴随状态分量 (__ivm_sum_*, __ivm_cnt_*)
        for 绑定 in &已分析.增量绑定列表 {
            if 绑定.目标表名 == 表.表名 && 绑定.代数类别 == 代数类别::直积群 {
                writeln!(输出, "    #[default(0_i64)]").unwrap();
                writeln!(输出, "    pub __ivm_sum_{}: i64,", 绑定.目标列名).unwrap();
                writeln!(输出, "    #[default(0_i64)]").unwrap();
                writeln!(输出, "    pub __ivm_cnt_{}: i64,", 绑定.目标列名).unwrap();
            }
        }
        writeln!(输出, "}}\n").unwrap();
    }

    // 内置账号与权限策略系统表（供服务端强鉴权、USER.* 公式与桌面端角色视图使用）
    writeln!(输出, "/// 内置账号角色映射表：将 SpacetimeDB 不可伪造的 Identity 映射到业务账号与角色。").unwrap();
    writeln!(输出, "#[table(accessor = _sheetdb_users, public)]").unwrap();
    writeln!(输出, "#[derive(Clone, Debug)]").unwrap();
    writeln!(输出, "pub struct _SheetDbUserRow {{").unwrap();
    writeln!(输出, "    #[primary_key]").unwrap();
    writeln!(输出, "    pub identity: String,").unwrap();
    writeln!(输出, "    #[default(\"\")]").unwrap();
    writeln!(输出, "    pub 账号: String,").unwrap();
    writeln!(输出, "    #[default(\"\")]").unwrap();
    writeln!(输出, "    pub 姓名: String,").unwrap();
    writeln!(输出, "    #[default(\"\")]").unwrap();
    writeln!(输出, "    pub 部门: String,").unwrap();
    writeln!(输出, "    #[default(\"\")]").unwrap();
    writeln!(输出, "    pub 角色: String,").unwrap();
    writeln!(输出, "    #[default(\"正常\")]").unwrap();
    writeln!(输出, "    pub 状态: String,").unwrap();
    writeln!(输出, "}}\n").unwrap();

    writeln!(输出, "/// 内置四级权限策略表（域 / 区 / 表路径匹配 + CRUD / 发布结构控制）。").unwrap();
    writeln!(输出, "#[table(accessor = _sheetdb_policies, public)]").unwrap();
    writeln!(输出, "#[derive(Clone, Debug)]").unwrap();
    writeln!(输出, "pub struct _SheetDbPolicyRow {{").unwrap();
    writeln!(输出, "    #[primary_key]").unwrap();
    writeln!(输出, "    #[auto_inc]").unwrap();
    writeln!(输出, "    pub 策略号: u64,").unwrap();
    writeln!(输出, "    #[default(\"\")]").unwrap();
    writeln!(输出, "    pub 角色: String,").unwrap();
    writeln!(输出, "    #[default(\"*\")]").unwrap();
    writeln!(输出, "    pub 目标路径: String,").unwrap();
    writeln!(输出, "    #[default(false)]").unwrap();
    writeln!(输出, "    pub 允许查看: bool,").unwrap();
    writeln!(输出, "    #[default(false)]").unwrap();
    writeln!(输出, "    pub 允许新增: bool,").unwrap();
    writeln!(输出, "    #[default(false)]").unwrap();
    writeln!(输出, "    pub 允许修改: bool,").unwrap();
    writeln!(输出, "    #[default(false)]").unwrap();
    writeln!(输出, "    pub 允许删除: bool,").unwrap();
    writeln!(输出, "    #[default(false)]").unwrap();
    writeln!(输出, "    pub 允许发布结构: bool,").unwrap();
    writeln!(输出, "}}\n").unwrap();

    输出
}

fn 生成事务源码(已分析: &已分析架构) -> String {
    let mut 输出 = String::new();
    writeln!(
        输出,
        "//! 由 sheetdb-compiler 自动生成的事务 Reducer、公式计算、O(1) IVM 与跨表反向级联。\n"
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
    writeln!(输出, "enum __IvmOp<'a> {{").unwrap();
    writeln!(输出, "    Sum(&'a str, i64),").unwrap();
    writeln!(输出, "    Avg(&'a str, i64, i64),").unwrap();
    writeln!(输出, "    Set(&'a str, i64),").unwrap();
    writeln!(输出, "}}\n").unwrap();

    // 0. 生成内置自描述元数据表初始化与热刷新事务
    let 架构Json = serde_json::to_string(&已分析.架构).unwrap_or_else(|_| "{}".to_string());
    let 转义Json = 转义Rust字符串(&架构Json);
    writeln!(输出, "const __SHEETDB_SCHEMA_JSON: &str = \"{转义Json}\";\n").unwrap();
    writeln!(输出, "#[reducer(init)]").unwrap();
    writeln!(输出, "pub fn _sheetdb_init(ctx: &ReducerContext) {{").unwrap();
    writeln!(输出, "    _sheetdb_sync_meta(ctx);").unwrap();
    writeln!(输出, "}}\n").unwrap();
    writeln!(输出, "/// 刷新内置 `_sheetdb_meta` 表的最新架构 JSON（热发布后自动调用）。").unwrap();
    writeln!(输出, "#[reducer]").unwrap();
    writeln!(输出, "pub fn _sheetdb_sync_meta(ctx: &ReducerContext) {{").unwrap();
    writeln!(输出, "    let row = _SheetDbMetaRow {{ key: \"schema_json\".to_string(), value: __SHEETDB_SCHEMA_JSON.to_string() }};").unwrap();
    writeln!(输出, "    if ctx.db._sheetdb_meta().key().find(\"schema_json\".to_string()).is_some() {{").unwrap();
    writeln!(输出, "        ctx.db._sheetdb_meta().key().update(row);").unwrap();
    writeln!(输出, "    }} else {{").unwrap();
    writeln!(输出, "        ctx.db._sheetdb_meta().insert(row);").unwrap();
    writeln!(输出, "    }}").unwrap();
    writeln!(输出, "}}\n").unwrap();

    生成权限底座源码(&mut 输出);

    // 1. 生成每张表的行级刷新函数与全表回填事务（用于热新增公式列后一键回填历史行）
    for 表 in &已分析.架构.表列表 {
        生成刷新辅助函数(已分析, 表, &mut 输出);
        生成全表回填事务(表, &mut 输出);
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

/// 生成内置账号角色鉴权、路径通配符匹配与管理员维护 Reducer。
fn 生成权限底座源码(输出: &mut String) {
    输出.push_str(
        r#"#[derive(Clone, Debug, Default)]
struct __SheetDbCurrentUser {
    账号: String,
    姓名: String,
    部门: String,
    角色: String,
}

fn __sheetdb_current_user(ctx: &ReducerContext) -> __SheetDbCurrentUser {
    let hex = ctx.sender().to_hex().to_string();
    ctx.db
        ._sheetdb_users()
        .identity()
        .find(hex)
        .map(|u| __SheetDbCurrentUser {
            账号: u.账号,
            姓名: u.姓名,
            部门: u.部门,
            角色: u.角色,
        })
        .unwrap_or_default()
}

fn __sheetdb_path_matches(pattern: &str, target: &str) -> bool {
    let p = pattern.trim();
    if p == "*" || p == target {
        return true;
    }
    if let Some(prefix) = p.strip_suffix(".*") {
        return target == prefix || target.starts_with(&format!("{prefix}."));
    }
    false
}

fn __sheetdb_check_perm(
    ctx: &ReducerContext,
    target_path: &str,
    action: &str,
) -> Result<__SheetDbCurrentUser, String> {
    // 若尚未配置任何账号成员（初始化/开发模式），放行以便灌数与冷启动
    if ctx.db._sheetdb_users().iter().next().is_none() {
        return Ok(__SheetDbCurrentUser {
            账号: "bootstrap".to_string(),
            姓名: "系统初始化".to_string(),
            部门: "系统".to_string(),
            角色: "管理员".to_string(),
        });
    }
    let hex = ctx.sender().to_hex().to_string();
    let Some(u) = ctx.db._sheetdb_users().identity().find(hex) else {
        return Err("未授权：请先在桌面端使用有效账号登录".to_string());
    };
    if u.状态 != "正常" {
        return Err(format!("账号「{}」已被禁用，请联系管理员", u.账号));
    }
    let current = __SheetDbCurrentUser {
        账号: u.账号.clone(),
        姓名: u.姓名.clone(),
        部门: u.部门.clone(),
        角色: u.角色.clone(),
    };
    if u.角色 == "管理员" {
        return Ok(current);
    }
    let allowed = ctx.db._sheetdb_policies().iter().any(|pol| {
        if pol.角色 != u.角色 || !__sheetdb_path_matches(&pol.目标路径, target_path) {
            return false;
        }
        match action {
            "查看" => pol.允许查看,
            "新增" => pol.允许新增,
            "修改" => pol.允许修改,
            "删除" => pol.允许删除,
            "发布结构" => pol.允许发布结构,
            _ => false,
        }
    });
    if !allowed {
        return Err(format!(
            "无权限：角色「{}」不可对「{target_path}」执行{action}操作",
            u.角色
        ));
    }
    Ok(current)
}

#[reducer]
pub fn upsert_sheetdb_user(
    ctx: &ReducerContext,
    identity: String,
    账号: String,
    姓名: String,
    部门: String,
    角色: String,
    状态: String,
) -> Result<(), String> {
    let caller = __sheetdb_check_perm(ctx, "_sheetdb_users", "修改")?;
    if caller.角色 != "管理员" {
        return Err("仅管理员可维护账号角色表".to_string());
    }
    let row = _SheetDbUserRow { identity: identity.clone(), 账号, 姓名, 部门, 角色, 状态 };
    if ctx.db._sheetdb_users().identity().find(identity).is_some() {
        ctx.db._sheetdb_users().identity().update(row);
    } else {
        ctx.db._sheetdb_users().insert(row);
    }
    Ok(())
}

#[reducer]
pub fn upsert_sheetdb_policy(
    ctx: &ReducerContext,
    策略号: u64,
    角色: String,
    目标路径: String,
    允许查看: bool,
    允许新增: bool,
    允许修改: bool,
    允许删除: bool,
    允许发布结构: bool,
) -> Result<(), String> {
    let caller = __sheetdb_check_perm(ctx, "_sheetdb_policies", "修改")?;
    if caller.角色 != "管理员" {
        return Err("仅管理员可维护权限策略表".to_string());
    }
    let row = _SheetDbPolicyRow {
        策略号,
        角色,
        目标路径,
        允许查看,
        允许新增,
        允许修改,
        允许删除,
        允许发布结构,
    };
    if 策略号 > 0 && ctx.db._sheetdb_policies().策略号().find(策略号).is_some() {
        ctx.db._sheetdb_policies().策略号().update(row);
    } else {
        ctx.db._sheetdb_policies().insert(row);
    }
    Ok(())
}

#[reducer]
pub fn delete_sheetdb_policy(ctx: &ReducerContext, 策略号: u64) -> Result<(), String> {
    let caller = __sheetdb_check_perm(ctx, "_sheetdb_policies", "删除")?;
    if caller.角色 != "管理员" {
        return Err("仅管理员可删除权限策略".to_string());
    }
    ctx.db._sheetdb_policies().策略号().delete(策略号);
    Ok(())
}

"#,
    );
}

fn 生成刷新辅助函数(已分析: &已分析架构, 表: &表定义, 输出: &mut String) {
    let 主键 = 表.主键列().unwrap();
    let 访问器名 = 转蛇形命名(&表.表名);
    let 结构体名 = 表结构体名(&表.表名);
    let 主键引用类型 = rust引用类型(主键.类型);
    let 主键自有表达式 = rust从引用克隆(主键.类型, "key");

    writeln!(
        输出,
        "/// 刷新 `{}` 指定主键行的所有响应式公式列，执行表级校验，并向受影响的下游表剪枝级联。",
        表.表名
    )
    .unwrap();
    writeln!(
        输出,
        "fn refresh_{访问器名}_row(ctx: &ReducerContext, key: {主键引用类型}, ivm_ops: &[__IvmOp<'_>]) -> Result<(), String> {{"
    )
    .unwrap();
    writeln!(输出, "    let __user = __sheetdb_current_user(ctx);").unwrap();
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
    for 绑定 in &已分析.增量绑定列表 {
        if 绑定.目标表名 == 表.表名 && 绑定.代数类别 == 代数类别::直积群 {
            writeln!(输出, "        __ivm_sum_{}: 0_i64,", 绑定.目标列名).unwrap();
            writeln!(输出, "        __ivm_cnt_{}: 0_i64,", 绑定.目标列名).unwrap();
        }
    }
    writeln!(输出, "    }});").unwrap();

    // 应用传入的 IVM 增量（按代数类别分发：交换群 / 直积群 / 有序幺半群）
    for 绑定 in &已分析.增量绑定列表 {
        if 绑定.目标表名 != 表.表名 {
            continue;
        }
        let 列名 = &绑定.目标列名;
        let 目标列类型 = 表.查找列(列名).map(|c| c.类型).unwrap_or(列类型::整数64);
        match 绑定.代数类别 {
            代数类别::交换群 => {
                writeln!(输出, "    for op in ivm_ops {{").unwrap();
                writeln!(输出, "        if let __IvmOp::Sum(\"{列名}\", d) = *op {{").unwrap();
                writeln!(输出, "            row.{列名} += d;").unwrap();
                writeln!(输出, "        }}").unwrap();
                writeln!(输出, "    }}").unwrap();
            }
            代数类别::直积群 => {
                writeln!(输出, "    for op in ivm_ops {{").unwrap();
                writeln!(输出, "        if let __IvmOp::Avg(\"{列名}\", ds, dc) = *op {{").unwrap();
                writeln!(输出, "            row.__ivm_sum_{列名} += ds;").unwrap();
                writeln!(输出, "            row.__ivm_cnt_{列名} += dc;").unwrap();
                if 目标列类型 == 列类型::浮点64 {
                    writeln!(
                        输出,
                        "            row.{列名} = if row.__ivm_cnt_{列名} == 0 {{ 0.0_f64 }} else {{ row.__ivm_sum_{列名} as f64 / row.__ivm_cnt_{列名} as f64 }};"
                    )
                    .unwrap();
                } else {
                    writeln!(
                        输出,
                        "            row.{列名} = if row.__ivm_cnt_{列名} == 0 {{ 0_i64 }} else {{ row.__ivm_sum_{列名} / row.__ivm_cnt_{列名} }};"
                    )
                    .unwrap();
                }
                writeln!(输出, "        }}").unwrap();
                writeln!(输出, "    }}").unwrap();
            }
            代数类别::有序幺半群 => {
                writeln!(输出, "    for op in ivm_ops {{").unwrap();
                writeln!(输出, "        if let __IvmOp::Set(\"{列名}\", val) = *op {{").unwrap();
                writeln!(输出, "            row.{列名} = val;").unwrap();
                writeln!(输出, "        }}").unwrap();
                writeln!(输出, "    }}").unwrap();
            }
        }
    }

    // 按表内列级拓扑序重算所有响应式列
    if let Some(响应式列序) = 已分析.表内响应式列序.get(&表.表名) {
        for 列名 in 响应式列序 {
            if let Some(语法树) = 已分析.列语法树.get(&(表.表名.clone(), 列名.clone())) {
                let 表达式代码 = 输出表达式代码(已分析, 表, 语法树, "row", None);
                writeln!(输出, "    row.{列名} = {表达式代码};").unwrap();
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

    writeln!(输出, "    let saved = if existed.is_some() {{").unwrap();
    writeln!(输出, "        ctx.db.{访问器名}().{}().update(row)", 主键.列名).unwrap();
    writeln!(输出, "    }} else {{").unwrap();
    writeln!(输出, "        ctx.db.{访问器名}().insert(row)").unwrap();
    writeln!(输出, "    }};").unwrap();

    // 仅当被下游依赖的列值真正变化时，向下游反向引用表级联刷新（值未变则剪枝终止）
    生成反向引用级联(已分析, 表, "existed", "saved", false, 输出);

    writeln!(输出, "    Ok(())").unwrap();
    writeln!(输出, "}}\n").unwrap();
}

/// 生成全表历史行回填 Reducer（热新增或修改响应式公式列后自动调用）。
fn 生成全表回填事务(表: &表定义, 输出: &mut String) {
    let 主键 = 表.主键列().unwrap();
    let 访问器名 = 转蛇形命名(&表.表名);
    let 主键克隆 = if 主键.类型 == 列类型::字符串 {
        format!("r.{}.clone()", 主键.列名)
    } else {
        format!("r.{}", 主键.列名)
    };
    let 主键传参 = rust传引用(主键.类型, "pk");

    writeln!(
        输出,
        "/// 重算 `{}` 全表所有行的响应式公式列（用于热新增/修改公式列后回填历史数据）。",
        表.表名
    )
    .unwrap();
    writeln!(输出, "#[reducer]").unwrap();
    writeln!(
        输出,
        "pub fn refresh_all_{访问器名}(ctx: &ReducerContext) -> Result<(), String> {{"
    )
    .unwrap();
    writeln!(
        输出,
        "    let pks: Vec<_> = ctx.db.{访问器名}().iter().map(|r| {主键克隆}).collect();"
    )
    .unwrap();
    writeln!(输出, "    for pk in pks {{").unwrap();
    writeln!(输出, "        refresh_{访问器名}_row(ctx, {主键传参}, &[])?;").unwrap();
    writeln!(输出, "    }}").unwrap();
    writeln!(输出, "    Ok(())").unwrap();
    writeln!(输出, "}}\n").unwrap();
}

fn 生成增量辅助函数(已分析: &已分析架构, 绑定: &增量绑定, 输出: &mut String) {
    let 源结构体 = 表结构体名(&绑定.源表名);
    let 源蛇形 = 转蛇形命名(&绑定.源表名);
    let 目标蛇形 = 转蛇形命名(&绑定.目标表名);

    match 绑定.代数类别 {
        代数类别::交换群 => {
            let 增量函数名 = format!("ivm_delta_{源蛇形}_to_{目标蛇形}_{}", 绑定.目标列名);
            writeln!(
                输出,
                "/// [交换群 O(1) IVM] 计算单条 `{}` 行对 `{}[{}]` 的群增量贡献。",
                绑定.源表名, 绑定.目标表名, 绑定.目标列名
            )
            .unwrap();
            writeln!(输出, "fn {增量函数名}(row: &{源结构体}) -> i64 {{").unwrap();
            writeln!(输出, "    let mut acc: i64 = 0;").unwrap();

            for 项 in &绑定.项列表 {
                let 条件表达式 = 构造项过滤条件(项);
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
        }
        代数类别::直积群 => {
            let 项 = &绑定.项列表[0];
            let 增量函数名 = format!("ivm_avg_{源蛇形}_to_{目标蛇形}_{}", 绑定.目标列名);
            let 条件表达式 = 构造项过滤条件(项);
            let 求和列 = 项.求和列.as_deref().unwrap_or("0");
            writeln!(
                输出,
                "/// [直积群 O(1) IVM] 计算单条 `{}` 行对 `{}[{}]` 的 `(总和, 计数)` 分量贡献。",
                绑定.源表名, 绑定.目标表名, 绑定.目标列名
            )
            .unwrap();
            writeln!(输出, "fn {增量函数名}(row: &{源结构体}) -> (i64, i64) {{").unwrap();
            writeln!(
                输出,
                "    if {条件表达式} {{ (row.{求和列}, 1_i64) }} else {{ (0_i64, 0_i64) }}"
            )
            .unwrap();
            writeln!(输出, "}}\n").unwrap();
        }
        代数类别::有序幺半群 => {
            let 项 = &绑定.项列表[0];
            let 取值函数名 = format!("ivm_ord_val_{源蛇形}_to_{目标蛇形}_{}", 绑定.目标列名);
            let 回查函数名 = format!("ivm_ord_recompute_{源蛇形}_to_{目标蛇形}_{}", 绑定.目标列名);
            let 条件表达式 = 构造项过滤条件(项);
            let 值列 = 项.求和列.as_deref().unwrap_or("0");
            let 极值方法 = match 绑定.极值方向 {
                Some(极值方向::最大) => "max",
                _ => "min",
            };
            let 源表 = 已分析.架构.查找表(&绑定.源表名).unwrap();
            let 源键类型 = 源表.查找列(&绑定.源键列).unwrap().类型;
            let 键引用类型 = rust引用类型(源键类型);
            let 源键为主键 = 源表.主键列().is_some_and(|pk| pk.列名 == 绑定.源键列);

            writeln!(
                输出,
                "/// [有序幺半群] 计算单条 `{}` 行对 `{}[{}]` 的候选极值。",
                绑定.源表名, 绑定.目标表名, 绑定.目标列名
            )
            .unwrap();
            writeln!(输出, "fn {取值函数名}(row: &{源结构体}) -> Option<i64> {{").unwrap();
            writeln!(
                输出,
                "    if {条件表达式} {{ Some(row.{值列}) }} else {{ None }}"
            )
            .unwrap();
            writeln!(输出, "}}\n").unwrap();

            writeln!(
                输出,
                "/// [有序幺半群 B-Tree 局部回查] 仅扫描 `{}` 分组键 `{}` 的局部索引计算精确极值。",
                绑定.源表名, 绑定.源键列
            )
            .unwrap();
            writeln!(
                输出,
                "fn {回查函数名}(ctx: &ReducerContext, key: {键引用类型}) -> i64 {{"
            )
            .unwrap();
            if 源键为主键 {
                let 键自有 = rust从引用克隆(源键类型, "key");
                writeln!(
                    输出,
                    "    ctx.db.{源蛇形}().{}().find({键自有}).and_then(|r| {取值函数名}(&r)).unwrap_or(0_i64)",
                    绑定.源键列
                )
                .unwrap();
            } else {
                writeln!(
                    输出,
                    "    ctx.db.{源蛇形}().{源蛇形}_by_{}().filter(key).filter_map(|r| {取值函数名}(&r)).{极值方法}().unwrap_or(0_i64)",
                    绑定.源键列
                )
                .unwrap();
            }
            writeln!(输出, "}}\n").unwrap();
        }
    }
}

fn 构造项过滤条件(项: &sheetdb_ir::增量项) -> String {
    let 条件列表: Vec<String> = 项
        .过滤条件
        .iter()
        .map(|(列名, 字面)| {
            let 右值 = 输出字面量比较(字面);
            let 左值 = match 字面 {
                字面量::字符串(_) => format!("row.{列名}.as_str()"),
                _ => format!("row.{列名}"),
            };
            format!("{左值} == {右值}")
        })
        .collect();
    if 条件列表.is_empty() {
        "true".to_string()
    } else {
        条件列表.join(" && ")
    }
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

    // 0. 查找旧行以区分新增/修改，并在服务端事务入口强校验账号与角色权限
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
    let 完整路径 = 转义Rust字符串(&表.完整路径());
    writeln!(
        输出,
        "    let __user = __sheetdb_check_perm(ctx, \"{完整路径}\", if old.is_some() {{ \"修改\" }} else {{ \"新增\" }})?;"
    )
    .unwrap();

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
    for 绑定 in &已分析.增量绑定列表 {
        if 绑定.目标表名 == 表.表名 && 绑定.代数类别 == 代数类别::直积群 {
            writeln!(输出, "        __ivm_sum_{}: 0_i64,", 绑定.目标列名).unwrap();
            writeln!(输出, "        __ivm_cnt_{}: 0_i64,", 绑定.目标列名).unwrap();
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

    // 4. 按表内列级拓扑序计算响应式行内列
    if let Some(响应式列序) = 已分析.表内响应式列序.get(&表.表名) {
        for 列名 in 响应式列序 {
            if let Some(语法树) = 已分析.列语法树.get(&(表.表名.clone(), 列名.clone())) {
                let 表达式代码 = 输出表达式代码(已分析, 表, 语法树, "row", None);
                writeln!(输出, "    row.{列名} = {表达式代码};").unwrap();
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

    // 8. 级联触发以本表为源表的 IVM 增量更新（支持交换群 / 直积群 / 有序幺半群）
    for 绑定 in &已分析.增量绑定列表 {
        if 绑定.源表名 != 表.表名 {
            continue;
        }
        let 源蛇形 = 转蛇形命名(&绑定.源表名);
        let 目标蛇形 = 转蛇形命名(&绑定.目标表名);
        let 键列 = &绑定.源键列;
        let 键类型 = 表.查找列(键列).unwrap().类型;
        let 旧键参 = rust传引用(键类型, &format!("prev.{键列}"));
        let 新键参 = rust传引用(键类型, &format!("saved.{键列}"));
        let 目标列 = &绑定.目标列名;

        writeln!(输出, "    {{").unwrap();
        match 绑定.代数类别 {
            代数类别::交换群 => {
                let 增量函数名 = format!("ivm_delta_{源蛇形}_to_{目标蛇形}_{目标列}");
                writeln!(输出, "        let new_d = {增量函数名}(&saved);").unwrap();
                writeln!(输出, "        let old_d = old.as_ref().map({增量函数名}).unwrap_or(0);").unwrap();
                writeln!(输出, "        if let Some(ref prev) = old {{").unwrap();
                writeln!(输出, "            if prev.{键列} != saved.{键列} {{").unwrap();
                writeln!(输出, "                if old_d != 0 {{").unwrap();
                writeln!(输出, "                    refresh_{目标蛇形}_row(ctx, {旧键参}, &[__IvmOp::Sum(\"{目标列}\", -old_d)])?;").unwrap();
                writeln!(输出, "                }}").unwrap();
                writeln!(输出, "                if new_d != 0 {{").unwrap();
                writeln!(输出, "                    refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Sum(\"{目标列}\", new_d)])?;").unwrap();
                writeln!(输出, "                }}").unwrap();
                writeln!(输出, "            }} else if new_d != old_d {{").unwrap();
                writeln!(输出, "                refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Sum(\"{目标列}\", new_d - old_d)])?;").unwrap();
                writeln!(输出, "            }}").unwrap();
                writeln!(输出, "        }} else if new_d != 0 {{").unwrap();
                writeln!(输出, "            refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Sum(\"{目标列}\", new_d)])?;").unwrap();
                writeln!(输出, "        }}").unwrap();
            }
            代数类别::直积群 => {
                let 增量函数名 = format!("ivm_avg_{源蛇形}_to_{目标蛇形}_{目标列}");
                writeln!(输出, "        let (new_s, new_c) = {增量函数名}(&saved);").unwrap();
                writeln!(输出, "        let (old_s, old_c) = old.as_ref().map({增量函数名}).unwrap_or((0, 0));").unwrap();
                writeln!(输出, "        if let Some(ref prev) = old {{").unwrap();
                writeln!(输出, "            if prev.{键列} != saved.{键列} {{").unwrap();
                writeln!(输出, "                if old_c != 0 {{").unwrap();
                writeln!(输出, "                    refresh_{目标蛇形}_row(ctx, {旧键参}, &[__IvmOp::Avg(\"{目标列}\", -old_s, -old_c)])?;").unwrap();
                writeln!(输出, "                }}").unwrap();
                writeln!(输出, "                if new_c != 0 {{").unwrap();
                writeln!(输出, "                    refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Avg(\"{目标列}\", new_s, new_c)])?;").unwrap();
                writeln!(输出, "                }}").unwrap();
                writeln!(输出, "            }} else if new_s != old_s || new_c != old_c {{").unwrap();
                writeln!(输出, "                refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Avg(\"{目标列}\", new_s - old_s, new_c - old_c)])?;").unwrap();
                writeln!(输出, "            }}").unwrap();
                writeln!(输出, "        }} else if new_c != 0 {{").unwrap();
                writeln!(输出, "            refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Avg(\"{目标列}\", new_s, new_c)])?;").unwrap();
                writeln!(输出, "        }}").unwrap();
            }
            代数类别::有序幺半群 => {
                let 取值函数名 = format!("ivm_ord_val_{源蛇形}_to_{目标蛇形}_{目标列}");
                let 回查函数名 = format!("ivm_ord_recompute_{源蛇形}_to_{目标蛇形}_{目标列}");
                writeln!(输出, "        let new_v = {取值函数名}(&saved);").unwrap();
                writeln!(输出, "        let old_v = old.as_ref().and_then({取值函数名});").unwrap();
                writeln!(输出, "        if let Some(ref prev) = old {{").unwrap();
                writeln!(输出, "            if prev.{键列} != saved.{键列} {{").unwrap();
                writeln!(输出, "                if old_v.is_some() {{").unwrap();
                writeln!(输出, "                    let val = {回查函数名}(ctx, {旧键参});").unwrap();
                writeln!(输出, "                    refresh_{目标蛇形}_row(ctx, {旧键参}, &[__IvmOp::Set(\"{目标列}\", val)])?;").unwrap();
                writeln!(输出, "                }}").unwrap();
                writeln!(输出, "                if new_v.is_some() {{").unwrap();
                writeln!(输出, "                    let val = {回查函数名}(ctx, {新键参});").unwrap();
                writeln!(输出, "                    refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Set(\"{目标列}\", val)])?;").unwrap();
                writeln!(输出, "                }}").unwrap();
                writeln!(输出, "            }} else if new_v != old_v {{").unwrap();
                writeln!(输出, "                let val = {回查函数名}(ctx, {新键参});").unwrap();
                writeln!(输出, "                refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Set(\"{目标列}\", val)])?;").unwrap();
                writeln!(输出, "            }}").unwrap();
                writeln!(输出, "        }} else if new_v.is_some() {{").unwrap();
                writeln!(输出, "            let val = {回查函数名}(ctx, {新键参});").unwrap();
                writeln!(输出, "            refresh_{目标蛇形}_row(ctx, {新键参}, &[__IvmOp::Set(\"{目标列}\", val)])?;").unwrap();
                writeln!(输出, "        }}").unwrap();
            }
        }
        writeln!(输出, "    }}").unwrap();
    }

    // 9. 级联触发通过 XLOOKUP 响应式引用本表的下游表（值变化时才触发，按 B-Tree 索引刷新）
    生成反向引用级联(已分析, 表, "old", "saved", true, 输出);

    writeln!(输出, "    Ok(())").unwrap();
    writeln!(输出, "}}\n").unwrap();
}

/// 生成跨表 `XLOOKUP` 反向引用级联代码：仅当被下游依赖的列值变化时才触发刷新。
fn 生成反向引用级联(
    已分析: &已分析架构,
    源表: &表定义,
    旧行变量: &str,
    新行变量: &str,
    跳过已跟随主键表: bool,
    输出: &mut String,
) {
    for 绑定 in &已分析.反向引用列表 {
        if 绑定.源表名 != 源表.表名 {
            continue;
        }
        let Some(目标表) = 已分析.架构.查找表(&绑定.目标表名) else { continue };
        let Some(目标主键) = 目标表.主键列() else { continue };

        if 跳过已跟随主键表 && 绑定.目标外键为主键 {
            if let 列模式::跟随主键 { 源表名, .. } = &目标主键.模式 {
                if 源表名 == &源表.表名 {
                    continue;
                }
            }
        }

        let Some(源匹配列定义) = 源表.查找列(&绑定.源匹配列) else { continue };
        let 目标访问器 = 转蛇形命名(&绑定.目标表名);
        let 差异条件 = 绑定
            .源依赖列列表
            .iter()
            .map(|列名| format!("prev.{列名} != {新行变量}.{列名}"))
            .collect::<Vec<_>>()
            .join(" || ");

        writeln!(输出, "    {{").unwrap();
        writeln!(
            输出,
            "        let __changed = match {旧行变量} {{ Some(ref prev) => {差异条件}, None => true }};"
        )
        .unwrap();
        writeln!(输出, "        if __changed {{").unwrap();
        if 绑定.目标外键为主键 {
            let 键自有 = if 源匹配列定义.类型 == 列类型::字符串 {
                format!("{新行变量}.{}.clone()", 绑定.源匹配列)
            } else {
                format!("{新行变量}.{}", 绑定.源匹配列)
            };
            let 键引用 = rust传引用(源匹配列定义.类型, &format!("{新行变量}.{}", 绑定.源匹配列));
            writeln!(
                输出,
                "            if ctx.db.{目标访问器}().{}().find({键自有}).is_some() {{",
                目标主键.列名
            )
            .unwrap();
            writeln!(输出, "                refresh_{目标访问器}_row(ctx, {键引用}, &[])?;").unwrap();
            writeln!(输出, "            }}").unwrap();
        } else {
            let 过滤参数 = rust传引用(源匹配列定义.类型, &format!("{新行变量}.{}", 绑定.源匹配列));
            let 主键克隆 = if 目标主键.类型 == 列类型::字符串 {
                format!("r.{}.clone()", 目标主键.列名)
            } else {
                format!("r.{}", 目标主键.列名)
            };
            let 主键传参 = rust传引用(目标主键.类型, "pk");
            writeln!(
                输出,
                "            let __affected_pks: Vec<_> = ctx.db.{目标访问器}().{目标访问器}_by_{}().filter({过滤参数}).map(|r| {主键克隆}).collect();",
                绑定.目标外键列
            )
            .unwrap();
            writeln!(输出, "            for pk in __affected_pks {{").unwrap();
            writeln!(输出, "                refresh_{目标访问器}_row(ctx, {主键传参}, &[])?;").unwrap();
            writeln!(输出, "            }}").unwrap();
        }
        writeln!(输出, "        }}").unwrap();
        writeln!(输出, "    }}").unwrap();
    }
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
    let 完整路径 = 转义Rust字符串(&表.完整路径());
    writeln!(
        输出,
        "    let __user = __sheetdb_check_perm(ctx, \"{完整路径}\", \"删除\")?;"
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
        let 键列 = &绑定.源键列;
        let 键类型 = 表.查找列(键列).unwrap().类型;
        let 旧键参 = rust传引用(键类型, &format!("prev.{键列}"));
        let 目标列 = &绑定.目标列名;

        writeln!(输出, "    {{").unwrap();
        match 绑定.代数类别 {
            代数类别::交换群 => {
                let 增量函数名 = format!("ivm_delta_{源蛇形}_to_{目标蛇形}_{目标列}");
                writeln!(输出, "        let old_d = {增量函数名}(&prev);").unwrap();
                writeln!(输出, "        if old_d != 0 {{").unwrap();
                writeln!(输出, "            refresh_{目标蛇形}_row(ctx, {旧键参}, &[__IvmOp::Sum(\"{目标列}\", -old_d)])?;").unwrap();
                writeln!(输出, "        }}").unwrap();
            }
            代数类别::直积群 => {
                let 增量函数名 = format!("ivm_avg_{源蛇形}_to_{目标蛇形}_{目标列}");
                writeln!(输出, "        let (old_s, old_c) = {增量函数名}(&prev);").unwrap();
                writeln!(输出, "        if old_c != 0 {{").unwrap();
                writeln!(输出, "            refresh_{目标蛇形}_row(ctx, {旧键参}, &[__IvmOp::Avg(\"{目标列}\", -old_s, -old_c)])?;").unwrap();
                writeln!(输出, "        }}").unwrap();
            }
            代数类别::有序幺半群 => {
                let 取值函数名 = format!("ivm_ord_val_{源蛇形}_to_{目标蛇形}_{目标列}");
                let 回查函数名 = format!("ivm_ord_recompute_{源蛇形}_to_{目标蛇形}_{目标列}");
                writeln!(输出, "        if {取值函数名}(&prev).is_some() {{").unwrap();
                writeln!(输出, "            let val = {回查函数名}(ctx, {旧键参});").unwrap();
                writeln!(输出, "            refresh_{目标蛇形}_row(ctx, {旧键参}, &[__IvmOp::Set(\"{目标列}\", val)])?;").unwrap();
                writeln!(输出, "        }}").unwrap();
            }
        }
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
        表达式::用户属性(属性名) => format!("__user.{属性名}.clone()"),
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
            "IFS" => {
                let 分支代码 = 参数列表
                    .chunks_exact(2)
                    .map(|条件值对| {
                        let 条件 = 输出表达式代码(已分析, 当前表, &条件值对[0], 行变量名, 旧行变量名);
                        let 返回值 = 输出表达式代码(已分析, 当前表, &条件值对[1], 行变量名, 旧行变量名);
                        format!("if {条件} {{ {返回值} }}")
                    })
                    .collect::<Vec<_>>()
                    .join(" else ");
                format!("({分支代码} else {{ Default::default() }})")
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
            "ISBLANK" => {
                let 参数 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                format!("(({参数}).is_empty())")
            }
            "ABS" => {
                let 参数 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                format!("(({参数}).abs())")
            }
            "ROUND" => {
                let 数值 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                if 参数列表.len() == 2 {
                    let 位数 = 输出表达式代码(已分析, 当前表, &参数列表[1], 行变量名, 旧行变量名);
                    format!(
                        "({{ let __scale = 10_f64.powi(({位数}) as i32); ((({数值}) as f64) * __scale).round() / __scale }})"
                    )
                } else {
                    format!("((({数值}) as f64).round() as i64)")
                }
            }
            "MIN" | "MAX" => {
                let 含浮点 = 参数列表.iter().any(|参数| 表达式可能为浮点(当前表, 参数));
                let 初始值 = 输出表达式代码(已分析, 当前表, &参数列表[0], 行变量名, 旧行变量名);
                参数列表[1..].iter().fold(初始值, |累计, 参数| {
                    let 右值 = 输出表达式代码(已分析, 当前表, 参数, 行变量名, 旧行变量名);
                    match (含浮点, 函数名.as_str()) {
                        (true, "MIN") => format!("(({累计}) as f64).min(({右值}) as f64)"),
                        (true, _) => format!("(({累计}) as f64).max(({右值}) as f64)"),
                        (false, "MIN") => format!("std::cmp::min({累计}, {右值})"),
                        (false, _) => format!("std::cmp::max({累计}, {右值})"),
                    }
                })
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

fn 表达式可能为浮点(当前表: &表定义, 节点: &表达式) -> bool {
    match 节点 {
        表达式::字面量(字面量::浮点(_)) => true,
        表达式::当前行列(列名) => 当前表.查找列(列名).is_some_and(|列| 列.类型 == 列类型::浮点64),
        表达式::一元 { 内部, .. } => 表达式可能为浮点(当前表, 内部),
        表达式::二元 { 左, 右, .. } => 表达式可能为浮点(当前表, 左) || 表达式可能为浮点(当前表, 右),
        _ => false,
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

/// SpacetimeDB 2.19+ `#[default(...)]` 宏对 `String` 列要求 `&str` 字面量（如 `""`）。
fn 宏默认值表达式(类型: 列类型) -> &'static str {
    match 类型 {
        列类型::字符串 => "\"\"",
        其他 => 默认值表达式(其他),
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

/// 当新旧架构存在需要手动迁移的表变更（删列、中间插列或兼容数值类型转换）时，
/// 生成 SpacetimeDB 2.19+ `migrate.rs` 的事务搬迁函数源码（`ctx.dropped` → `ctx.db`）。
pub fn 生成删列迁移函数源码(旧架构: &工作簿架构, 新已分析: &已分析架构) -> Option<String> {
    let 需迁移表列表: Vec<(&表定义, &表定义)> = 新已分析
        .架构
        .表列表
        .iter()
        .filter_map(|新表| {
            let 旧表 = 旧架构.查找表(&新表.表名)?;
            let 有删列 = 旧表.列列表.iter().any(|旧列| 新表.查找列(&旧列.列名).is_none());
            let 有类型变更 = 旧表
                .列列表
                .iter()
                .any(|旧列| 新表.查找列(&旧列.列名).is_some_and(|新列| 新列.类型 != 旧列.类型));
            let 末旧列位置 = 新表
                .列列表
                .iter()
                .enumerate()
                .filter(|(_, 列)| 旧表.查找列(&列.列名).is_some())
                .map(|(位置, _)| 位置)
                .max();
            let 有中间插列 = 新表
                .列列表
                .iter()
                .enumerate()
                .filter(|(_, 新列)| 旧表.查找列(&新列.列名).is_none())
                .any(|(位置, _)| 末旧列位置.is_some_and(|末位| 位置 < 末位));
            (有删列 || 有类型变更 || 有中间插列).then_some((旧表, 新表))
        })
        .collect();

    if 需迁移表列表.is_empty() {
        return None;
    }

    let mut 输出 = String::new();
    writeln!(
        输出,
        "//! 由 sheetdb-compiler 自动生成的 SpacetimeDB 2.19+ 事务迁移函数（删列/改类型无损搬迁）。\n"
    )
    .unwrap();
    writeln!(
        输出,
        "#![allow(dead_code, unused_variables, non_camel_case_types, non_snake_case)]\n"
    )
    .unwrap();
    writeln!(输出, "use super::Dropped;").unwrap();
    writeln!(输出, "use crate::tables::*;").unwrap();
    writeln!(输出, "use spacetimedb::{{MigrationContext, Table}};\n").unwrap();
    writeln!(
        输出,
        "pub(super) fn migrate(ctx: &MigrationContext<Dropped>) -> Result<(), String> {{"
    )
    .unwrap();

    for (旧表, 新表) in 需迁移表列表 {
        let 访问器 = 转蛇形命名(&新表.表名);
        let 新结构体 = 表结构体名(&新表.表名);
        writeln!(输出, "    for old in ctx.dropped.{访问器}().iter() {{").unwrap();
        writeln!(输出, "        ctx.db.{访问器}().insert({新结构体} {{").unwrap();
        for 新列 in &新表.列列表 {
            let 赋值表达式 = match 旧表.查找列(&新列.列名) {
                Some(旧列) if 旧列.类型 == 新列.类型 => format!("old.{}", 新列.列名),
                Some(旧列) if 旧列.类型.是否数值() && 新列.类型.是否数值() => {
                    format!("old.{} as {}", 新列.列名, 新列.类型.rust类型名())
                }
                _ => 默认值表达式(新列.类型).to_string(),
            };
            writeln!(输出, "            {}: {赋值表达式},", 新列.列名).unwrap();
        }
        for 绑定 in &新已分析.增量绑定列表 {
            if 绑定.目标表名 == 新表.表名 && 绑定.代数类别 == 代数类别::直积群 {
                writeln!(输出, "            __ivm_sum_{}: 0_i64,", 绑定.目标列名).unwrap();
                writeln!(输出, "            __ivm_cnt_{}: 0_i64,", 绑定.目标列名).unwrap();
            }
        }
        writeln!(输出, "        }});").unwrap();
        writeln!(输出, "    }}").unwrap();
    }

    writeln!(输出, "    Ok(())").unwrap();
    writeln!(输出, "}}").unwrap();
    Some(输出)
}

fn 转义Rust字符串(文本: &str) -> String {
    文本.replace('\\', "\\\\").replace('"', "\\\"")
}
