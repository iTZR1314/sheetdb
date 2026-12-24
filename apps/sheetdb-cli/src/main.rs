//! SheetDB CLI：将 GridCraft / Excel 工作簿编译为 SpacetimeDB 2.x WASM 模块。

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use sheetdb_compiler::{从工作簿读取架构, 写出进销存示例工作簿, 生成SpacetimeDB模块};
use sheetdb_ir::{分析架构, 对比架构, 工作簿架构, 已分析架构};

#[derive(Parser)]
#[command(name = "sheetdb", version, about = "把 GridCraft / Excel 公式编译为 SpacetimeDB 2.x WASM 模块")]
struct 命令行参数 {
    #[command(subcommand)]
    子命令: 子命令集,
}

#[derive(Subcommand)]
enum 子命令集 {
    /// 生成标准精简进销存示例 `.xlsx`（可用 GridCraft / Excel 直接打开）
    #[command(name = "init-sample")]
    生成示例 {
        #[arg(default_value = "examples/inventory.xlsx")]
        输出路径: PathBuf,
    },
    /// 静态检查工作簿 Schema、公式类型、依赖图与 IVM 增量物化计划
    #[command(name = "check")]
    检查 {
        输入路径: PathBuf,
        #[arg(long = "module-name")]
        模块名: Option<String>,
    },
    /// 编译生成 SpacetimeDB 2.x Rust 模块源码
    #[command(name = "compile")]
    编译 {
        输入路径: PathBuf,
        #[arg(short = 'o', long = "out")]
        输出目录: PathBuf,
        #[arg(long = "module-name")]
        模块名: Option<String>,
        /// 允许破坏性 Schema 变更（默认拦截）
        #[arg(long = "allow-breaking")]
        允许破坏性变更: bool,
    },
    /// 编译生成模块并调用 `spacetime build` 构建 WASM
    #[command(name = "build")]
    构建 {
        输入路径: PathBuf,
        #[arg(short = 'o', long = "out")]
        输出目录: PathBuf,
        #[arg(long = "module-name")]
        模块名: Option<String>,
        /// 允许破坏性 Schema 变更（默认拦截）
        #[arg(long = "allow-breaking")]
        允许破坏性变更: bool,
    },
}

fn main() -> Result<()> {
    let 参数 = 命令行参数::parse();
    match 参数.子命令 {
        子命令集::生成示例 { 输出路径 } => {
            写出进销存示例工作簿(&输出路径)?;
            println!("已生成精简进销存示例工作簿：{}", 输出路径.display());
        }
        子命令集::检查 { 输入路径, 模块名 } => {
            let 架构 = 从工作簿读取架构(&输入路径, 模块名)?;
            let 已分析 = 分析架构(架构)?;
            打印分析摘要(&已分析);
        }
        子命令集::编译 {
            输入路径,
            输出目录,
            模块名,
            允许破坏性变更,
        } => {
            执行编译(&输入路径, &输出目录, 模块名, 允许破坏性变更)?;
        }
        子命令集::构建 {
            输入路径,
            输出目录,
            模块名,
            允许破坏性变更,
        } => {
            执行编译(&输入路径, &输出目录, 模块名, 允许破坏性变更)?;
            println!("正在调用 spacetime build 构建 WASM...");
            let 状态 = Command::new("spacetime")
                .args(["build", "--module-path"])
                .arg(&输出目录)
                .status()
                .context("无法执行 `spacetime build`，请确认已安装 SpacetimeDB CLI")?;
            if !状态.success() {
                bail!("spacetime build 执行失败（退出码 {:?}）", 状态.code());
            }
            println!("WASM 构建成功！模块目录：{}", 输出目录.display());
        }
    }
    Ok(())
}

fn 执行编译(
    输入路径: &PathBuf,
    输出目录: &PathBuf,
    模块名: Option<String>,
    允许破坏性变更: bool,
) -> Result<()> {
    let 架构 = 从工作簿读取架构(输入路径, 模块名)?;
    let 已分析 = 分析架构(架构)?;

    // 若输出目录已存在 schema.lock.json，执行 Schema 演进检查
    let 锁文件路径 = 输出目录.join("schema.lock.json");
    if 锁文件路径.exists() {
        let 旧内容 = std::fs::read_to_string(&锁文件路径)?;
        if let Ok(旧架构) = serde_json::from_str::<工作簿架构>(&旧内容) {
            let 报告 = 对比架构(&旧架构, &已分析.架构);
            if !报告.变更列表.is_empty() {
                println!("Schema 变更对比（共 {} 项）：", 报告.变更列表.len());
                for 变更 in &报告.变更列表 {
                    println!("  - {变更:?}");
                }
            }
            if 报告.是否破坏性() && !允许破坏性变更 {
                for 原因 in &报告.破坏性列表 {
                    eprintln!("破坏性 Schema 变更：{原因}");
                }
                bail!("检测到破坏性 Schema 变更，已阻止生成（如确认需要迁移，请加 --allow-breaking）");
            }
        }
    }

    生成SpacetimeDB模块(&已分析, 输出目录)?;
    打印分析摘要(&已分析);
    println!("已生成 SpacetimeDB 2.x 模块源码：{}", 输出目录.display());
    Ok(())
}

fn 打印分析摘要(已分析: &已分析架构) {
    println!("模块名：{}", 已分析.架构.模块名);
    println!("受管表（拓扑序）：{}", 已分析.拓扑表序.join(" -> "));
    println!("自动推导 B-Tree 索引：");
    if 已分析.推导索引.is_empty() {
        println!("  （无）");
    } else {
        for (表名, 列集合) in &已分析.推导索引 {
            let 列表: Vec<_> = 列集合.iter().cloned().collect();
            println!("  - {表名}: [{}]", 列表.join(", "));
        }
    }
    println!("IVM 增量物化绑定：{} 条", 已分析.增量绑定列表.len());
    for 绑定 in &已分析.增量绑定列表 {
        println!(
            "  - {}[{}] <- {} (代数类 {:?}, 分组键 {} = {}, {} 项)",
            绑定.目标表名,
            绑定.目标列名,
            绑定.源表名,
            绑定.代数类别,
            绑定.源键列,
            绑定.目标键列,
            绑定.项列表.len()
        );
    }
}
