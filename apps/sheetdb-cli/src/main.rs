//! SheetDB CLI：将 GridCraft / Excel 工作簿编译为 SpacetimeDB 2.x WASM 模块。

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use sheetdb_compiler::{
    从工作簿读取架构, 写出进销存示例工作簿, 生成SpacetimeDB模块, 生成删列迁移函数源码,
};
use sheetdb_ir::{分析架构, 对比架构, 工作簿架构, 已分析架构};
use sheetdb_sync::{
    GridCraft客户端, Spacetime客户端, 从表头与公式演进单表, 同步事件, 同步桥,
};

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
    /// 一键编译工作簿并热发布到 SpacetimeDB（支持远程构建机 + Docker 容器直发）
    #[command(name = "deploy")]
    部署 {
        /// `.xlsx` 工作簿路径
        输入路径: PathBuf,
        /// 目标 SpacetimeDB 数据库名（如 inventory）
        #[arg(long = "db")]
        库名: String,
        /// 本地生成的模块源码输出目录（含 schema.lock.json）
        #[arg(short = 'o', long = "out")]
        输出目录: Option<PathBuf>,
        /// 可选覆盖模块名
        #[arg(long = "module-name")]
        模块名: Option<String>,
        /// 远程构建机 SSH 地址（留空则在本机执行 spacetime build/publish）
        #[arg(long = "remote-host", default_value = "zhoumaosen@100.78.159.43")]
        远程主机: String,
        /// 远程构建机上的 SpacetimeDB 容器名
        #[arg(long = "container", default_value = "sheetdb-stdb")]
        容器名: String,
        /// 允许破坏性 Schema 变更（默认拦截）
        #[arg(long = "allow-breaking")]
        允许破坏性变更: bool,
        /// 检测到删列/改类型时，自动生成 SpacetimeDB 2.19 Manual Migration 事务搬迁并无损发布
        #[arg(long = "auto-migrate")]
        自动手动迁移: bool,
        /// 清空目标库数据重新发布（仅限开发调试，默认保留数据走自动迁移）
        #[arg(long = "delete-data")]
        清空数据: bool,
    },
    /// 读取当前打开的 GridCraft 表头第 1 行（忽略空列与 `#` 注释列），一键热发布 Schema 演进
    #[command(name = "evolve")]
    演进 {
        /// 目标 SpacetimeDB 数据库名（如 zh-inventory）
        #[arg(long = "db")]
        库名: String,
        /// 当前使用的 `schema.lock.json` 路径（发布成功后自动就地更新）
        #[arg(long = "schema")]
        架构文件: PathBuf,
        /// GridCraft Control Channel 端口
        #[arg(long = "gridcraft-port", default_value_t = 7979)]
        控制端口: u16,
        /// 可选 GridCraft 控制令牌
        #[arg(long = "gridcraft-token")]
        控制令牌: Option<String>,
        /// 模块构建输出目录（默认 dist/<库名>）
        #[arg(short = 'o', long = "out")]
        输出目录: Option<PathBuf>,
        /// 远程构建机 SSH 地址（留空则在本机发布）
        #[arg(long = "remote-host", default_value = "zhoumaosen@100.78.159.43")]
        远程主机: String,
        /// 远程构建机上的 SpacetimeDB 容器名
        #[arg(long = "container", default_value = "sheetdb-stdb")]
        容器名: String,
        /// 检测到删列/改类型时自动生成 SpacetimeDB 2.19 Manual Migration 无损搬迁
        #[arg(long = "auto-migrate")]
        自动手动迁移: bool,
    },
    /// 启动 GridCraft ⇄ SpacetimeDB 实时双向同步桥（仅同步受管表，不触碰用户自由区）
    #[command(name = "sync")]
    同步 {
        /// SpacetimeDB 服务地址（如 http://100.78.159.43:32100）
        #[arg(long = "server", default_value = "http://100.78.159.43:32100")]
        服务地址: String,
        /// SpacetimeDB 数据库名（如 zh-inventory）
        #[arg(long = "db")]
        库名: String,
        /// `schema.lock.json` 路径（可选；省略时自动从服务端 `_sheetdb_meta` 表零配置拉取）
        #[arg(long = "schema")]
        架构文件: Option<PathBuf>,
        /// GridCraft Control Channel 端口（启动 GridCraft 时传 `--control <PORT>`）
        #[arg(long = "gridcraft-port", default_value_t = 7979)]
        控制端口: u16,
        /// 可选 GridCraft 控制令牌（默认自动读取环境变量或 agent-control.token）
        #[arg(long = "gridcraft-token")]
        控制令牌: Option<String>,
        /// 可选 SpacetimeDB Bearer 认证令牌
        #[arg(long = "stdb-token")]
        服务端令牌: Option<String>,
        /// 双向同步轮询间隔（毫秒）
        #[arg(long = "interval-ms", default_value_t = 500)]
        轮询间隔毫秒: u64,
        /// 仅执行一次初始拉取后退出（用于快速联调）
        #[arg(long = "once")]
        单次同步: bool,
        /// 关闭表头第 1 行自动热发布（默认开启：新增/删除非 `#` 表头自动热演进服务端 Schema）
        #[arg(long = "no-auto-evolve")]
        关闭自动演进: bool,
        /// 远程构建机 SSH 地址（用于自动热演进编译 WASM）
        #[arg(long = "remote-host", default_value = "zhoumaosen@100.78.159.43")]
        远程主机: String,
        /// 远程构建机上的 SpacetimeDB 容器名
        #[arg(long = "container", default_value = "sheetdb-stdb")]
        容器名: String,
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
            let 架构 = 读取输入架构(&输入路径, 模块名)?;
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
        子命令集::部署 {
            输入路径,
            库名,
            输出目录,
            模块名,
            远程主机,
            容器名,
            允许破坏性变更,
            自动手动迁移,
            清空数据,
        } => {
            let 输出目录 = 输出目录.unwrap_or_else(|| PathBuf::from(format!("dist/{库名}")));
            // 若开启 --auto-migrate，先保留上一版 schema.lock.json 用于生成搬迁函数
            let 旧架构 = std::fs::read_to_string(输出目录.join("schema.lock.json"))
                .ok()
                .and_then(|文本| serde_json::from_str::<工作簿架构>(&文本).ok());

            let 已分析 = 执行编译(
                &输入路径,
                &输出目录,
                模块名,
                允许破坏性变更 || 自动手动迁移 || 清空数据,
            )?;
            let 产物名 = 已分析.架构.模块名.replace('-', "_");

            let 迁移函数源码 = if 自动手动迁移 && !清空数据 {
                旧架构
                    .as_ref()
                    .and_then(|旧| 生成删列迁移函数源码(旧, &已分析))
            } else {
                None
            };
            let 启用手动迁移 = if let Some(ref 源码) = 迁移函数源码 {
                std::fs::write(输出目录.join("sheetdb_migrate_body.rs"), 源码)?;
                println!("检测到删列/改类型变更，已自动生成 SpacetimeDB 2.19 事务搬迁函数！");
                true
            } else {
                false
            };

            发布模块(
                &输出目录,
                &库名,
                &产物名,
                &远程主机,
                &容器名,
                启用手动迁移,
                清空数据,
            )?;
            println!(
                "3/3 部署完成！数据库 `{库名}` 已热更新，锁文件：{}",
                输出目录.join("schema.lock.json").display()
            );
        }
        子命令集::演进 {
            库名,
            架构文件,
            控制端口,
            控制令牌,
            输出目录,
            远程主机,
            容器名,
            自动手动迁移,
        } => {
            let 输出目录 = 输出目录.unwrap_or_else(|| PathBuf::from(format!("dist/{库名}")));
            let 旧文本 = std::fs::read_to_string(&架构文件)
                .with_context(|| format!("无法读取架构文件 {}", 架构文件.display()))?;
            let 旧架构: 工作簿架构 = serde_json::from_str(&旧文本)
                .with_context(|| format!("解析架构文件 {} 失败", 架构文件.display()))?;

            let mut 表格端 = GridCraft客户端::连接并认证(控制端口, 控制令牌)?;
            println!("已连接 GridCraft Control Channel：127.0.0.1:{控制端口}，正在扫描受管表头...");

            let 新表列表 = 旧架构
                .表列表
                .iter()
                .map(|旧表| {
                    let 表头行 = 表格端
                        .读取区域(&旧表.表名, "A1:Z1")?
                        .into_iter()
                        .next()
                        .unwrap_or_default();
                    let 第二行公式 = 表格端
                        .读取公式区域(&旧表.表名, "A2:Z2")?
                        .into_iter()
                        .next()
                        .unwrap_or_default();
                    Ok(从表头与公式演进单表(&旧架构, 旧表, &表头行, &第二行公式))
                })
                .collect::<Result<Vec<_>>>()?;

            let 新架构 = 工作簿架构 {
                模块名: 旧架构.模块名.clone(),
                表列表: 新表列表,
            };

            let 报告 = 对比架构(&旧架构, &新架构);
            if 报告.变更列表.is_empty() {
                println!("未检测到受管表头变更（空表头与 `#` 注释列已自动忽略），无需发布。");
                return Ok(());
            }

            println!("检测到受管 Schema 演进（共 {} 项）：", 报告.变更列表.len());
            for 变更 in &报告.变更列表 {
                println!("  - {变更:?}");
            }
            if 报告.是否破坏性() && !自动手动迁移 {
                for 原因 in &报告.破坏性列表 {
                    eprintln!("破坏性 Schema 变更：{原因}");
                }
                bail!("检测到破坏性表头变更（如删列/中间插列），如需无损搬迁请加 --auto-migrate");
            }

            let 已分析 = 分析架构(新架构)?;
            生成SpacetimeDB模块(&已分析, &输出目录)?;
            let 产物名 = 已分析.架构.模块名.replace('-', "_");

            let 启用手动迁移 = if 自动手动迁移 {
                if let Some(源码) = 生成删列迁移函数源码(&旧架构, &已分析) {
                    std::fs::write(输出目录.join("sheetdb_migrate_body.rs"), 源码)?;
                    println!("已自动生成 SpacetimeDB 2.19 Manual Migration 事务搬迁函数！");
                    true
                } else {
                    false
                }
            } else {
                false
            };

            发布模块(&输出目录, &库名, &产物名, &远程主机, &容器名, 启用手动迁移, false)?;

            // 将最新 schema.lock.json 同步写回指定的架构文件，供 sheetdb sync 立即使用
            let 新锁内容 = std::fs::read_to_string(输出目录.join("schema.lock.json"))?;
            std::fs::write(&架构文件, 新锁内容)?;
            println!(
                "3/3 表头热演进完成！数据库 `{库名}` 已无损更新，架构文件已更新：{}",
                架构文件.display()
            );
        }
        子命令集::同步 {
            服务地址,
            库名,
            架构文件,
            控制端口,
            控制令牌,
            服务端令牌,
            轮询间隔毫秒,
            单次同步,
            关闭自动演进,
            远程主机,
            容器名,
        } => {
            let 服务端 = Spacetime客户端::新建(&服务地址, &库名, 服务端令牌);
            服务端.探测连通性()?;
            println!("已连接 SpacetimeDB：{服务地址}（数据库：{库名}）");

            let 架构: 工作簿架构 = match &架构文件 {
                Some(路径) => {
                    let 架构文本 = std::fs::read_to_string(路径)
                        .with_context(|| format!("无法读取架构文件 {}", 路径.display()))?;
                    serde_json::from_str(&架构文本)
                        .with_context(|| format!("解析架构文件 {} 失败", 路径.display()))?
                }
                None => {
                    let 远端架构 = 服务端.拉取服务端架构()?;
                    println!("已从服务端 `_sheetdb_meta` 零配置拉取架构（{} 张受管表）", 远端架构.表列表.len());
                    远端架构
                }
            };

            let 表格端 = GridCraft客户端::连接并认证(控制端口, 控制令牌)?;
            println!("已连接 GridCraft Control Channel：127.0.0.1:{控制端口}");

            let mut 桥 = 同步桥::新建(架构, 服务端, 表格端);
            打印同步事件(&桥.初始化同步()?);
            if 单次同步 {
                return Ok(());
            }

            let 自动演进 = !关闭自动演进;
            println!(
                "双向实时同步运行中（每 {轮询间隔毫秒}ms 同步一次，表头自动热演进：{}，按 Ctrl+C 退出）...",
                if 自动演进 { "已开启" } else { "已关闭" }
            );
            let 构建输出目录 = PathBuf::from(format!("dist/{库名}"));
            loop {
                std::thread::sleep(Duration::from_millis(轮询间隔毫秒));
                if 自动演进 {
                    match 桥.检测表头演进() {
                        Ok(Some((新架构, 报告))) => {
                            println!(
                                "[表头自动演进] 检测到 {} 项受管结构变更，正在热发布...",
                                报告.变更列表.len()
                            );
                            for 变更 in &报告.变更列表 {
                                println!("  - {变更:?}");
                            }
                            let 旧架构 = 桥.当前架构().clone();
                            let 热发布结果: Result<()> = (|| {
                                let 已分析 = 分析架构(新架构.clone())?;
                                生成SpacetimeDB模块(&已分析, &构建输出目录)?;
                                let 产物名 = 已分析.架构.模块名.replace('-', "_");
                                let 启用手动迁移 = if 报告.是否破坏性() {
                                    if let Some(源码) = 生成删列迁移函数源码(&旧架构, &已分析) {
                                        std::fs::write(
                                            构建输出目录.join("sheetdb_migrate_body.rs"),
                                            源码,
                                        )?;
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                };
                                发布模块(
                                    &构建输出目录,
                                    &库名,
                                    &产物名,
                                    &远程主机,
                                    &容器名,
                                    启用手动迁移,
                                    false,
                                )?;
                                if let Some(ref 路径) = 架构文件 {
                                    let 新锁 = std::fs::read_to_string(
                                        构建输出目录.join("schema.lock.json"),
                                    )?;
                                    std::fs::write(路径, 新锁)?;
                                }
                                Ok(())
                            })();
                            match 热发布结果 {
                                Ok(()) => {
                                    let 需回填表: Vec<String> = 新架构
                                        .表列表
                                        .iter()
                                        .filter(|表| {
                                            表.列列表
                                                .iter()
                                                .any(|列| 列.模式 == sheetdb_ir::列模式::响应式)
                                        })
                                        .map(|表| 表.表名.clone())
                                        .collect();
                                    println!("[表头自动演进] 热发布成功，正在回填全表历史公式并刷新 GridCraft...");
                                    if let Ok(事件) = 桥.应用新架构并回填(新架构, &需回填表) {
                                        打印同步事件(&事件);
                                    }
                                }
                                Err(错误) => eprintln!("[表头自动演进失败] {错误:#}"),
                            }
                            continue;
                        }
                        Ok(None) => {}
                        Err(错误) => eprintln!("[表头扫描异常] {错误:#}"),
                    }
                }
                match 桥.同步一轮() {
                    Ok(事件列表) => 打印同步事件(&事件列表),
                    Err(错误) => eprintln!("[同步异常] {错误:#}"),
                }
            }
        }
    }
    Ok(())
}

fn 打印同步事件(事件列表: &[同步事件]) {
    事件列表.iter().for_each(|事件| match 事件 {
        同步事件::下行更新 { 表名, 行数 } => println!("[远端 -> GridCraft] {表名} 已同步 {行数} 行"),
        同步事件::上行提交成功 { 表名, 行号 } => println!("[GridCraft -> 服务端] {表名} 第 {行号} 行提交成功"),
        同步事件::上行删除成功 { 表名, 行号 } => println!("[GridCraft -> 服务端] {表名} 第 {行号} 行已删除"),
        同步事件::服务端拒绝 { 表名, 行号, 原因 } => {
            eprintln!("[服务端拦截] {表名} 第 {行号} 行：{原因}")
        }
    });
}

fn 发布模块(
    输出目录: &PathBuf,
    库名: &str,
    产物名: &str,
    远程主机: &str,
    容器名: &str,
    启用手动迁移: bool,
    清空数据: bool,
) -> Result<()> {
    if 远程主机.trim().is_empty() {
        let mut 命令 = Command::new("spacetime");
        命令.args(["publish", "-y", "--module-path"]).arg(输出目录);
        if 清空数据 {
            命令.arg("--delete-data");
        }
        命令.arg(库名);
        let 状态 = 命令.status().context("执行本地 `spacetime publish` 失败")?;
        if !状态.success() {
            bail!("spacetime publish 失败（退出码 {:?}）", 状态.code());
        }
        return Ok(());
    }

    let 远端目录 = format!("/tmp/sheetdb-deploy/{库名}");
    println!("1/3 正在同步模块源码到构建机 {远程主机}:{远端目录}...");
    let 同步状态 = Command::new("rsync")
        .args([
            "-az",
            "--delete",
            "--exclude",
            "target",
            "--rsync-path",
            &format!("mkdir -p {远端目录} && rsync"),
        ])
        .arg(format!("{}/", 输出目录.display()))
        .arg(format!("{远程主机}:{远端目录}/"))
        .status()
        .context("执行 rsync 到构建机失败")?;
    if !同步状态.success() {
        bail!("rsync 同步失败（退出码 {:?}）", 同步状态.code());
    }

    println!("2/3 正在构建机编译 WASM（复用 2.19.0 缓存）并发布到容器 `{容器名}`...");
    let 清空参数 = if 清空数据 { "--delete-data" } else { "" };
    let 远端脚本 = if 启用手动迁移 {
        format!(
            "set -e; export PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\"; \
             cd {远端目录}; \
             cargo build --release --target wasm32-unknown-unknown --target-dir /tmp/sheetdb_219_wasm_target; \
             WASM=/tmp/sheetdb_219_wasm_target/wasm32-unknown-unknown/release/{产物名}.wasm; \
             docker cp \"$WASM\" {容器名}:/tmp/{产物名}.wasm; \
             docker exec {容器名} sh -c 'rm -rf /tmp/sheetdb_mig_mod /tmp/sheetdb_mig /tmp/sheetdb_mig.rs && mkdir -p /tmp/sheetdb_mig_mod'; \
             docker cp Cargo.toml {容器名}:/tmp/sheetdb_mig_mod/Cargo.toml; \
             docker exec {容器名} spacetime migrate generate --server http://127.0.0.1:3000 -y --module-path /tmp/sheetdb_mig_mod --bin-path /tmp/{产物名}.wasm -o /tmp/sheetdb_mig.rs {库名}; \
             docker cp {容器名}:/tmp/sheetdb_mig.rs src/sheetdb_mig.rs; \
             mkdir -p src/sheetdb_mig; \
             cp sheetdb_migrate_body.rs src/sheetdb_mig/migrate.rs; \
             grep -q 'mod sheetdb_mig;' src/lib.rs || echo 'mod sheetdb_mig;' >> src/lib.rs; \
             cargo build --release --target wasm32-unknown-unknown --target-dir /tmp/sheetdb_219_wasm_target; \
             docker cp \"$WASM\" {容器名}:/tmp/{产物名}.wasm; \
             docker exec {容器名} spacetime publish --server http://127.0.0.1:3000 -y --bin-path /tmp/{产物名}.wasm {库名}; \
             docker exec {容器名} spacetime call --server http://127.0.0.1:3000 {库名} sheetdb_sync_meta"
        )
    } else {
        format!(
            "set -e; export PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\"; \
             cd {远端目录}; \
             cargo build --release --target wasm32-unknown-unknown --target-dir /tmp/sheetdb_219_wasm_target; \
             WASM=/tmp/sheetdb_219_wasm_target/wasm32-unknown-unknown/release/{产物名}.wasm; \
             docker cp \"$WASM\" {容器名}:/tmp/{产物名}.wasm; \
             docker exec {容器名} spacetime publish --server http://127.0.0.1:3000 -y {清空参数} --bin-path /tmp/{产物名}.wasm {库名}; \
             docker exec {容器名} spacetime call --server http://127.0.0.1:3000 {库名} sheetdb_sync_meta"
        )
    };
    let 远端状态 = Command::new("ssh")
        .args(["-o", "ConnectTimeout=5", "-o", "BatchMode=yes", 远程主机, &远端脚本])
        .status()
        .context("远程执行编译发布失败")?;
    if !远端状态.success() {
        bail!("远程构建或发布失败（退出码 {:?}）", 远端状态.code());
    }
    Ok(())
}

fn 执行编译(
    输入路径: &PathBuf,
    输出目录: &PathBuf,
    模块名: Option<String>,
    允许破坏性变更: bool,
) -> Result<已分析架构> {
    let 架构 = 读取输入架构(输入路径, 模块名)?;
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
    Ok(已分析)
}

fn 读取输入架构(输入路径: &PathBuf, 模块名: Option<String>) -> Result<工作簿架构> {
    let 是json = 输入路径
        .extension()
        .and_then(|扩展名| 扩展名.to_str())
        .is_some_and(|扩展名| 扩展名.eq_ignore_ascii_case("json"));
    if 是json {
        let 内容 = std::fs::read_to_string(输入路径)
            .with_context(|| format!("无法读取架构 JSON：{}", 输入路径.display()))?;
        let mut 架构: 工作簿架构 = serde_json::from_str(&内容)
            .with_context(|| format!("架构 JSON 格式非法：{}", 输入路径.display()))?;
        if let Some(新名) = 模块名 {
            架构.模块名 = 新名;
        }
        return Ok(架构);
    }
    从工作簿读取架构(输入路径, 模块名)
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
    println!("跨表响应式反向级联：{} 条", 已分析.反向引用列表.len());
    for 反向 in &已分析.反向引用列表 {
        println!(
            "  - {}[{}] -> {} (外键 {}, 主键={})",
            反向.源表名,
            反向.源依赖列列表.join(", "),
            反向.目标表名,
            反向.目标外键列,
            反向.目标外键为主键
        );
    }
}
