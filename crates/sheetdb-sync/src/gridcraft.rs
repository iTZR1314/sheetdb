//! GridCraft Control Channel TCP NDJSON 客户端（对接 GridCraft `--control <PORT>`）。

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::TcpStream;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

/// 底层表格传输通道抽象：支持外部 TCP Control Channel 与进程内 egui 通道两种接入方式。
pub trait 表格传输通道: Send {
    fn 发送请求(&mut self, 方法: &str, 参数: Value) -> Result<Value>;
}

/// 基于本地 TCP NDJSON 协议的默认传输实现（对接 GridCraft `--control <PORT>`）。
struct Tcp传输通道 {
    读取器: BufReader<TcpStream>,
    写入器: BufWriter<TcpStream>,
    下一请求号: u64,
}

impl 表格传输通道 for Tcp传输通道 {
    fn 发送请求(&mut self, 方法: &str, 参数: Value) -> Result<Value> {
        let 序号 = self.下一请求号;
        self.下一请求号 += 1;

        let 请求体 = json!({
            "id": 序号,
            "method": 方法,
            "params": 参数,
        });
        serde_json::to_writer(&mut self.写入器, &请求体)?;
        self.写入器.write_all(b"\n")?;
        self.写入器.flush()?;

        let mut 回复行 = String::new();
        let 字节数 = self.读取器.read_line(&mut 回复行)?;
        if 字节数 == 0 {
            bail!("GridCraft Control Channel 连接已关闭");
        }

        let 回复: Value = serde_json::from_str(回复行.trim())
            .with_context(|| format!("GridCraft 返回了非法 JSON：{回复行}"))?;
        if 回复.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(回复.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let 错误文本 = 回复
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("未知控制协议错误");
            bail!("GridCraft `{方法}` 执行失败：{错误文本}");
        }
    }
}

/// GridCraft 桌面端控制客户端（可走 TCP Control Channel 或桌面端进程内直连通道）。
pub struct GridCraft客户端 {
    传输: Box<dyn 表格传输通道>,
}

impl GridCraft客户端 {
    /// 通过自定义底层通道构造客户端（用于桌面客户端进程内直连，免 TCP 与令牌文件）。
    pub fn 从通道新建(传输: Box<dyn 表格传输通道>) -> Self {
        Self { 传输 }
    }

    /// 连接本地 GridCraft 控制端口并完成令牌认证。
    /// 若未显式传入令牌，则依次读取 `GRIDCRAFT_CONTROL_TOKEN` 环境变量与默认 `agent-control.token` 文件。
    pub fn 连接并认证(端口: u16, 显式令牌: Option<String>) -> Result<Self> {
        let 令牌 = 解析控制令牌(端口, 显式令牌)?;
        let 地址 = format!("127.0.0.1:{端口}");
        let 流 = TcpStream::connect(&地址).with_context(|| {
            format!(
                "无法连接 GridCraft 控制端口 {地址}，请确认已用 `--control {端口}` 启动 GridCraft"
            )
        })?;
        let 读流 = 流.try_clone().context("克隆 TCP 读取句柄失败")?;
        let mut 客户端 = Self::从通道新建(Box::new(Tcp传输通道 {
            读取器: BufReader::new(读流),
            写入器: BufWriter::new(流),
            下一请求号: 1,
        }));

        客户端
            .发送请求("auth", json!({ "token": 令牌 }))
            .context("GridCraft Control Channel 令牌认证失败")?;
        Ok(客户端)
    }

    /// 发送一条控制协议请求并读取对应结果。
    pub fn 发送请求(&mut self, 方法: &str, 参数: Value) -> Result<Value> {
        self.传输.发送请求(方法, 参数)
    }

    /// 执行引擎命令（`engine.execute`）。
    pub fn 执行命令(&mut self, 命令: &str, 参数: Value) -> Result<Value> {
        self.发送请求(
            "engine.execute",
            json!({
                "command": 命令,
                "params": 参数,
            }),
        )
    }

    /// 获取当前工作簿摘要（含所有工作表名称、已用区域、图表等）。
    pub fn 检查工作簿(&mut self) -> Result<Value> {
        self.发送请求("document.inspect", json!({}))
    }

    /// 列出当前工作簿中所有工作表名称。
    pub fn 列出工作表名(&mut self) -> Result<Vec<String>> {
        let 摘要 = self.检查工作簿()?;
        Ok(摘要
            .get("sheets")
            .and_then(Value::as_array)
            .map(|表列表| {
                表列表
                    .iter()
                    .filter_map(|项| {
                        项.as_str()
                            .or_else(|| 项.get("name").and_then(Value::as_str))
                            .map(ToOwned::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// 若存在空的默认工作表（如新建空白工作簿自带的 `Sheet1`），将其清理掉；
    /// 若里面已有用户数据或它本身属于受管表，则绝不删除。
    pub fn 清理空白默认工作表(&mut self, 默认表名: &str, 受管表名列表: &[&str]) -> Result<()> {
        if 受管表名列表.contains(&默认表名) {
            return Ok(());
        }
        let 摘要 = self.检查工作簿()?;
        let 存在 = 摘要
            .get("sheets")
            .and_then(Value::as_array)
            .is_some_and(|表列表| {
                表列表.iter().any(|项| {
                    项.as_str() == Some(默认表名)
                        || 项.get("name").and_then(Value::as_str) == Some(默认表名)
                })
            });
        if !存在 {
            return Ok(());
        }
        let 内容 = self.读取区域(默认表名, "A1:Z50")?;
        let 全为空 = 内容
            .iter()
            .all(|行| 行.iter().all(|格| 格.trim().is_empty()));
        if 全为空 {
            let _ = self.执行命令("home.deleteSheet", json!({ "sheet": 默认表名 }));
        }
        Ok(())
    }

    /// 激活指定工作表标签页。
    pub fn 激活工作表(&mut self, 工作表名: &str) -> Result<()> {
        self.执行命令("sheet.activate", json!({ "sheet": 工作表名 }))?;
        Ok(())
    }

    /// 打开本地原生工作簿（用于 `.sdb` 解包后的样式/图表/自由区秒开恢复）。
    pub fn 打开本地工作簿(&mut self, 路径: &str) -> Result<()> {
        self.发送请求("app.open", json!({ "path": 路径 }))?;
        Ok(())
    }

    /// 将当前工作簿保存为本地 `.xlsx`（用于打包回写进 `.sdb` 专属工作台文件）。
    pub fn 保存本地工作簿(&mut self, 路径: &str) -> Result<()> {
        self.发送请求("app.save", json!({ "path": 路径 }))?;
        Ok(())
    }

    /// 确保名为 `工作表名` 的受管工作表存在；若不存在则自动创建。
    pub fn 确保工作表存在(&mut self, 工作表名: &str) -> Result<()> {
        let 摘要 = self.检查工作簿()?;
        let 已存在 = 摘要
            .get("sheets")
            .and_then(Value::as_array)
            .is_some_and(|表列表| {
                表列表.iter().any(|项| {
                    项.as_str() == Some(工作表名)
                        || 项.get("name").and_then(Value::as_str) == Some(工作表名)
                })
            });
        if !已存在 {
            self.执行命令("home.insertSheet", json!({ "name": 工作表名 }))?;
        }
        Ok(())
    }

    /// 读取指定工作表某区域的二维单元格文本（自动兼容 GridCraft 返回格式）。
    pub fn 读取区域(&mut self, 工作表名: &str, 范围: &str) -> Result<Vec<Vec<String>>> {
        self.读取区域内部(工作表名, 范围, false)
    }

    /// 读取指定工作表某区域的原始公式文本（带 `formulas: true`，非公式格返回普通文本）。
    pub fn 读取公式区域(&mut self, 工作表名: &str, 范围: &str) -> Result<Vec<Vec<String>>> {
        self.读取区域内部(工作表名, 范围, true)
    }

    fn 读取区域内部(&mut self, 工作表名: &str, 范围: &str, 读取公式: bool) -> Result<Vec<Vec<String>>> {
        let 结果 = self.发送请求(
            "sheet.read",
            json!({
                "sheet": 工作表名,
                "range": 范围,
                "formulas": 读取公式,
            }),
        )?;
        let 原始行数组 = 结果
            .get("values")
            .or_else(|| 结果.get("formulas"))
            .or_else(|| 结果.get("rows"))
            .or_else(|| 结果.get("cells"))
            .and_then(Value::as_array)
            .or_else(|| 结果.as_array());

        let Some(行列表) = 原始行数组 else {
            return Ok(Vec::new());
        };

        Ok(行列表
            .iter()
            .map(|行| {
                行.as_array()
                    .map(|列组| 列组.iter().map(提取单元格文本).collect())
                    .unwrap_or_default()
            })
            .collect())
    }

    /// 写入单个单元格值（以 `engine.execute -> cell.set` 写入）。
    pub fn 写入单元格(&mut self, 工作表名: &str, 单元格地址: &str, 输入文本: &str) -> Result<()> {
        self.执行命令(
            "cell.set",
            json!({
                "sheet": 工作表名,
                "cell": 单元格地址,
                "input": 输入文本,
            }),
        )?;
        Ok(())
    }

    /// 整块批量写入二维矩阵（`range.setValues`，每批 200 行），较逐格 `cell.set` 提速千倍且不阻塞桌面 UI。
    pub fn 批量写入区域(
        &mut self,
        工作表名: &str,
        起始行号: usize,
        矩阵: &[Vec<String>],
    ) -> Result<()> {
        if 矩阵.is_empty() {
            return Ok(());
        }
        self.执行命令("sheet.activate", json!({ "sheet": 工作表名 }))?;
        for (批索引, 块) in 矩阵.chunks(200).enumerate() {
            let 行 = 起始行号 + 批索引 * 200;
            let 值矩阵: Vec<Vec<Value>> = 块
                .iter()
                .map(|r| r.iter().map(|s| Value::String(s.clone())).collect())
                .collect();
            self.执行命令(
                "range.setValues",
                json!({
                    "range": format!("A{行}"),
                    "values": 值矩阵,
                }),
            )?;
        }
        Ok(())
    }

    /// 为指定工作表的某个区域设置下拉列表数据验证（外键引用或枚举选项）。
    pub fn 设置下拉列表验证(
        &mut self,
        工作表名: &str,
        区域: &str,
        公式来源: &str,
        错误标题: &str,
        错误提示: &str,
    ) -> Result<()> {
        self.执行命令("sheet.activate", json!({ "sheet": 工作表名 }))?;
        self.执行命令(
            "data.validation",
            json!({
                "range": 区域,
                "type": "list",
                "formula1": 公式来源,
                "dropdown": true,
                "ignoreBlank": true,
                "errorStyle": "stop",
                "errorTitle": 错误标题,
                "errorMessage": 错误提示,
            }),
        )?;
        Ok(())
    }

    /// 清除指定区域的数据验证（用于管理员进入设计模式解锁第 2 行公式格）。
    pub fn 清除区域数据验证(&mut self, 工作表名: &str, 区域: &str) -> Result<()> {
        self.执行命令("sheet.activate", json!({ "sheet": 工作表名 }))?;
        self.执行命令("data.validation", json!({ "range": 区域, "clear": true }))?;
        Ok(())
    }

    /// 为服务端自动计算列设置禁止手工输入验证（`=FALSE` Stop 拦截，不影响服务端 `cell.set` 写入）。
    pub fn 设置禁止手工输入(&mut self, 工作表名: &str, 区域: &str) -> Result<()> {
        self.执行命令("sheet.activate", json!({ "sheet": 工作表名 }))?;
        self.执行命令(
            "data.validation",
            json!({
                "range": 区域,
                "type": "custom",
                "formula1": "=FALSE",
                "ignoreBlank": false,
                "errorStyle": "stop",
                "errorTitle": "禁止手工填写",
                "errorMessage": "该列由服务端自动计算，禁止手写内容或汇总！汇总与图表请放到右侧自由区或独立工作表。",
            }),
        )?;
        Ok(())
    }

    /// 设置工作表标签页颜色（用于区分服务端同步区与用户自定义区）。
    pub fn 设置标签颜色(&mut self, 工作表名: &str, 颜色: &str) -> Result<()> {
        self.执行命令(
            "sheet.tabColor",
            json!({ "sheet": 工作表名, "color": 颜色 }),
        )?;
        Ok(())
    }

    /// 批量设置指定工作表区域的背景色、字体色与加粗状态。
    pub fn 设置区域样式(
        &mut self,
        工作表名: &str,
        区域: &str,
        背景色: Option<&str>,
        字体色: Option<&str>,
        加粗: Option<bool>,
    ) -> Result<()> {
        self.执行命令("sheet.activate", json!({ "sheet": 工作表名 }))?;
        if let Some(颜色) = 背景色 {
            self.执行命令("home.fillColor", json!({ "range": 区域, "color": 颜色 }))?;
        }
        if let Some(颜色) = 字体色 {
            self.执行命令("home.fontColor", json!({ "range": 区域, "color": 颜色 }))?;
        }
        if let Some(开启) = 加粗 {
            self.执行命令("home.bold", json!({ "range": 区域, "on": 开启 }))?;
        }
        Ok(())
    }

    /// 在指定行标浅红底色，并在首列挂上 SheetDB 批注显示服务端拦截原因。
    pub fn 标记行错误(
        &mut self,
        工作表名: &str,
        行号: usize,
        列数: usize,
        错误原因: &str,
    ) -> Result<()> {
        if 列数 == 0 {
            return Ok(());
        }
        let 末列字母 = 列索引转字母(列数 - 1);
        let 行区域 = format!("A{行号}:{末列字母}{行号}");
        let 首格 = format!("A{行号}");
        self.执行命令("sheet.activate", json!({ "sheet": 工作表名 }))?;
        self.执行命令("home.fillColor", json!({ "range": 行区域, "color": "#FEE4E2" }))?;
        let _ = self.执行命令("edit.clearComments", json!({ "range": 首格 }));
        self.执行命令(
            "review.newComment",
            json!({
                "cell": 首格,
                "text": format!("服务端拦截：{错误原因}"),
                "author": "SheetDB",
            }),
        )?;
        Ok(())
    }

    /// 清除指定行的错误批注，并按各列是否自动计算恢复正常底色。
    pub fn 清除行错误标记(
        &mut self,
        工作表名: &str,
        行号: usize,
        自动列标记: &[bool],
    ) -> Result<()> {
        if 自动列标记.is_empty() {
            return Ok(());
        }
        let 末列字母 = 列索引转字母(自动列标记.len() - 1);
        let 行区域 = format!("A{行号}:{末列字母}{行号}");
        self.执行命令("sheet.activate", json!({ "sheet": 工作表名 }))?;
        let _ = self.执行命令("edit.clearComments", json!({ "range": 行区域 }));
        for (列索引, &是自动列) in 自动列标记.iter().enumerate() {
            let 格 = format!("{}{行号}", 列索引转字母(列索引));
            let 底色 = if 是自动列 { "#F2F4F7" } else { "none" };
            self.执行命令("home.fillColor", json!({ "range": 格, "color": 底色 }))?;
        }
        Ok(())
    }
}

/// 将 0 起始的列索引转换为 Excel / GridCraft 列字母（0 -> A, 25 -> Z, 26 -> AA）。
pub fn 列索引转字母(mut 列索引: usize) -> String {
    let mut 字符集 = Vec::new();
    loop {
        字符集.push((b'A' + (列索引 % 26) as u8) as char);
        if 列索引 < 26 {
            break;
        }
        列索引 = 列索引 / 26 - 1;
    }
    字符集.into_iter().rev().collect()
}

fn 提取单元格文本(值: &Value) -> String {
    match 值 {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.is_finite() => format!("{}", f as i64),
            _ => n.to_string(),
        },
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Object(映射) => 映射
            .get("value")
            .or_else(|| 映射.get("formatted"))
            .or_else(|| 映射.get("text"))
            .map(提取单元格文本)
            .unwrap_or_default(),
        其他 => 其他.to_string(),
    }
}

/// 按优先级查找 GridCraft Control Channel 令牌：
/// 显式参数 > 环境变量 > `~/.cache/gridcraft/control-<端口>.token` > 默认 `agent-control.token`。
pub fn 解析控制令牌(端口: u16, 显式令牌: Option<String>) -> Result<String> {
    if let Some(令牌) = 显式令牌.filter(|s| !s.trim().is_empty()) {
        return Ok(令牌.trim().to_string());
    }
    if let Ok(令牌) = std::env::var("GRIDCRAFT_CONTROL_TOKEN") {
        if !令牌.trim().is_empty() {
            return Ok(令牌.trim().to_string());
        }
    }
    let 候选路径 = 候选令牌路径(端口)?;
    if let Some(令牌) = 候选路径.iter().find_map(|路径| {
        std::fs::read_to_string(路径)
            .ok()
            .map(|内容| 内容.trim().to_string())
            .filter(|内容| !内容.is_empty())
    }) {
        return Ok(令牌);
    }
    let 路径列表: Vec<_> = 候选路径.iter().map(|p| p.display().to_string()).collect();
    bail!(
        "无法读取 GridCraft 控制令牌（已尝试：{}；也可通过 --gridcraft-token 或 GRIDCRAFT_CONTROL_TOKEN 指定）",
        路径列表.join(", ")
    );
}

fn 候选令牌路径(端口: u16) -> Result<Vec<PathBuf>> {
    let 家目录 = std::env::var("HOME")
        .map(PathBuf::from)
        .context("无法读取环境变量 HOME 以定位 GridCraft 令牌文件")?;
    let mut 路径列表 = vec![家目录.join(format!(".cache/gridcraft/control-{端口}.token"))];
    #[cfg(target_os = "macos")]
    路径列表.push(家目录.join("Library/Application Support/GridCraft/agent-control.token"));
    #[cfg(not(target_os = "macos"))]
    路径列表.push(家目录.join(".config/gridcraft/agent-control.token"));
    Ok(路径列表)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 列索引转字母边界正确() {
        assert_eq!(列索引转字母(0), "A");
        assert_eq!(列索引转字母(1), "B");
        assert_eq!(列索引转字母(25), "Z");
        assert_eq!(列索引转字母(26), "AA");
        assert_eq!(列索引转字母(27), "AB");
    }
}
