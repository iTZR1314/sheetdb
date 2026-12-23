//! SheetDB CLI：将 GridCraft / Excel 工作簿编译为 SpacetimeDB 2.x WASM 模块。

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use sheetdb_compiler::{
    emit_spacetimedb_module, read_schema_from_xlsx, write_inventory_sample_xlsx,
};
use sheetdb_ir::{SheetDbSchema, analyze_schema, diff_schemas};

#[derive(Parser)]
#[command(name = "sheetdb", version, about = "把 GridCraft / Excel 公式编译为 SpacetimeDB 2.x WASM 模块")]
struct Cli {
    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 生成标准精简进销存示例 `.xlsx`（可用 GridCraft / Excel 直接打开）
    InitSample {
        #[arg(default_value = "examples/inventory.xlsx")]
        output: PathBuf,
    },
    /// 静态检查工作簿 Schema、公式类型、依赖图与 IVM 增量物化计划
    Check {
        input: PathBuf,
        #[arg(long)]
        module_name: Option<String>,
    },
    /// 编译生成 SpacetimeDB 2.x Rust 模块源码
    Compile {
        input: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
        #[arg(long)]
        module_name: Option<String>,
        /// 允许破坏性 Schema 变更（默认拦截）
        #[arg(long)]
        allow_breaking: bool,
    },
    /// 编译生成模块并调用 `spacetime build` 构建 WASM
    Build {
        input: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
        #[arg(long)]
        module_name: Option<String>,
        #[arg(long)]
        allow_breaking: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Commands::InitSample { output } => {
            write_inventory_sample_xlsx(&output)?;
            println!("已生成精简进销存示例工作簿：{}", output.display());
        }
        Commands::Check { input, module_name } => {
            let schema = read_schema_from_xlsx(&input, module_name)?;
            let analyzed = analyze_schema(schema)?;
            print_analysis_summary(&analyzed);
        }
        Commands::Compile {
            input,
            out,
            module_name,
            allow_breaking,
        } => {
            compile_inner(&input, &out, module_name, allow_breaking)?;
        }
        Commands::Build {
            input,
            out,
            module_name,
            allow_breaking,
        } => {
            compile_inner(&input, &out, module_name, allow_breaking)?;
            println!("正在调用 spacetime build 构建 WASM...");
            let status = Command::new("spacetime")
                .args(["build", "--module-path"])
                .arg(&out)
                .status()
                .context("无法执行 `spacetime build`，请确认已安装 SpacetimeDB CLI")?;
            if !status.success() {
                bail!("spacetime build 执行失败（退出码 {:?}）", status.code());
            }
            println!("WASM 构建成功！模块目录：{}", out.display());
        }
    }
    Ok(())
}

fn compile_inner(
    input: &PathBuf,
    out: &PathBuf,
    module_name: Option<String>,
    allow_breaking: bool,
) -> Result<()> {
    let schema = read_schema_from_xlsx(input, module_name)?;
    let analyzed = analyze_schema(schema)?;

    // 若输出目录已存在 schema.lock.json，执行 Schema 演进检查
    let lock_path = out.join("schema.lock.json");
    if lock_path.exists() {
        let old_text = std::fs::read_to_string(&lock_path)?;
        if let Ok(old_schema) = serde_json::from_str::<SheetDbSchema>(&old_text) {
            let report = diff_schemas(&old_schema, &analyzed.schema);
            if !report.changes.is_empty() {
                println!("Schema 变更对比（共 {} 项）：", report.changes.len());
                for c in &report.changes {
                    println!("  - {c:?}");
                }
            }
            if report.is_breaking() && !allow_breaking {
                for b in &report.breaking {
                    eprintln!("破坏性 Schema 变更：{b}");
                }
                bail!("检测到破坏性 Schema 变更，已阻止生成（如确认需要迁移，请加 --allow-breaking）");
            }
        }
    }

    emit_spacetimedb_module(&analyzed, out)?;
    print_analysis_summary(&analyzed);
    println!("已生成 SpacetimeDB 2.x 模块源码：{}", out.display());
    Ok(())
}

fn print_analysis_summary(analyzed: &sheetdb_ir::AnalyzedSchema) {
    println!("模块名：{}", analyzed.schema.module_name);
    println!(
        "受管表（拓扑序）：{}",
        analyzed.topo_tables.join(" -> ")
    );
    println!("自动推导 B-Tree 索引：");
    if analyzed.derived_indexes.is_empty() {
        println!("  （无）");
    } else {
        for (t, cols) in &analyzed.derived_indexes {
            let list: Vec<_> = cols.iter().cloned().collect();
            println!("  - {t}: [{}]", list.join(", "));
        }
    }
    println!("IVM 增量物化绑定：{} 条", analyzed.ivm_bindings.len());
    for b in &analyzed.ivm_bindings {
        println!(
            "  - {}[{}] <- {} (代数类 {:?}, 分组键 {} = {}, {} 项)",
            b.target_table,
            b.target_col,
            b.source_table,
            b.algebraic_class,
            b.source_key_col,
            b.target_key_col,
            b.terms.len()
        );
    }
}
