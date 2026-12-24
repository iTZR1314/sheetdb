//! GridCraft ⇄ SpacetimeDB 实时双向同步桥：
//! 仅同步 `工作簿架构` 中注册的受管工作表（服务端同步区），
//! 用户的其他自由工作表/图表/看板（用户自定义区）完全不被触碰。

use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use serde_json::Value;
use sheetdb_ir::{
    二元运算, 列定义, 列模式, 列类型, 列角色, 字面量, 对比架构, 工作簿架构, 架构差异报告,
    解析公式, 表定义, 表达式, 规则类别, 转蛇形命名,
};

use crate::gridcraft::{GridCraft客户端, 列索引转字母};
use crate::spacetimedb::{Spacetime客户端, json值转单元格文本};
use crate::绑定表状态;

/// 单轮同步产生的可读事件，供 CLI 日志或 UI 状态栏展示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum 同步事件 {
    下行更新 { 表名: String, 行数: usize },
    上行提交成功 { 表名: String, 行号: usize },
    上行删除成功 { 表名: String, 行号: usize },
    服务端拒绝 { 表名: String, 行号: usize, 原因: String },
}

/// 双向实时同步桥：以 SpacetimeDB 为唯一事实来源，通过快照比对隔离 Echo Loop。
pub struct 同步桥 {
    架构: 工作簿架构,
    服务端: Spacetime客户端,
    表格端: GridCraft客户端,
    表状态集合: HashMap<String, 绑定表状态>,
    已同步矩阵: HashMap<String, Vec<Vec<String>>>,
    /// 当前在 GridCraft 中标红挂批注的 `(表名, 表格行号)`，修复或成功提交后自动清除。
    错误行集合: HashSet<(String, usize)>,
}

impl 同步桥 {
    pub fn 新建(架构: 工作簿架构, 服务端: Spacetime客户端, 表格端: GridCraft客户端) -> Self {
        let 表状态集合 = 架构
            .表列表
            .iter()
            .map(|表| (表.表名.clone(), 绑定表状态::新建(&表.表名)))
            .collect();
        Self {
            架构,
            服务端,
            表格端,
            表状态集合,
            已同步矩阵: HashMap::new(),
            错误行集合: HashSet::new(),
        }
    }

    /// 首次连接时初始化所有受管工作表、拉取全量服务端数据、配置视觉分区样式与外键/枚举下拉框。
    pub fn 初始化同步(&mut self) -> Result<Vec<同步事件>> {
        let 事件列表 = self.全量下行同步(true)?;
        self.自动配置双区视觉样式()?;
        self.自动配置下拉验证()?;
        Ok(事件列表)
    }

    /// 为服务端同步区受管表应用统一视觉标识：
    /// - 工作表标签标蓝（区分用户自由区）；
    /// - 表头第 1 行加粗 + 浅蓝灰底；
    /// - 服务端自动计算列（自增主键/快照/响应式/增量聚合/跟随主键）标浅灰底色与灰字。
    fn 自动配置双区视觉样式(&mut self) -> Result<()> {
        for 表 in &self.架构.表列表 {
            if 表.列列表.is_empty() {
                continue;
            }
            self.表格端.设置标签颜色(&表.表名, "#2563EB")?;
            let 末列字母 = 列索引转字母(表.列列表.len() - 1);
            let 表头区域 = format!("A1:{末列字母}1");
            self.表格端
                .设置区域样式(&表.表名, &表头区域, Some("#E8EEF5"), None, Some(true))?;
            let 数据全区 = format!("A2:{末列字母}200");
            let _ = self
                .表格端
                .执行命令("edit.clearComments", serde_json::json!({ "range": 数据全区 }));

            for (列索引, 列) in 表.列列表.iter().enumerate() {
                let 是服务端自动列 = 列.模式 != 列模式::输入 || 列.角色 == 列角色::自增主键;
                let 列字母 = 列索引转字母(列索引);
                let 数据区域 = format!("{列字母}2:{列字母}200");
                if 是服务端自动列 {
                    self.表格端.设置区域样式(
                        &表.表名,
                        &数据区域,
                        Some("#F2F4F7"),
                        Some("#667085"),
                        None,
                    )?;
                } else {
                    self.表格端
                        .设置区域样式(&表.表名, &数据区域, Some("none"), None, None)?;
                }
            }
        }
        Ok(())
    }

    /// 根据公式中的跨表 `XLOOKUP` 外键引用与 `OR([@列]="...")` 枚举规则，
    /// 自动向 GridCraft 下发 `data.validation` 下拉选择列表。
    fn 自动配置下拉验证(&mut self) -> Result<()> {
        let 下拉配置列表 = 推导下拉列表规则(&self.架构);
        for (表名, 列索引, 公式来源, 标题, 提示) in 下拉配置列表 {
            let 列字母 = 列索引转字母(列索引);
            let 区域 = format!("{列字母}2:{列字母}500");
            self.表格端
                .设置下拉列表验证(&表名, &区域, &公式来源, &标题, &提示)?;
        }
        Ok(())
    }

    /// 扫描所有受管工作表的第 1 行表头，若检测到受管列新增或删除（忽略空列与 `#` 注释列），
    /// 返回演进后的新架构与差异报告，供 `sheetdb sync` 自动热发布。
    pub fn 检测表头演进(&mut self) -> Result<Option<(工作簿架构, 架构差异报告)>> {
        let 新表列表 = self
            .架构
            .表列表
            .iter()
            .map(|旧表| {
                let 行组 = self.表格端.读取区域(&旧表.表名, "A1:Z1")?;
                let 表头行 = 行组.into_iter().next().unwrap_or_default();
                Ok(从表头演进单表(旧表, &表头行))
            })
            .collect::<Result<Vec<_>>>()?;

        let 新架构 = 工作簿架构 {
            模块名: self.架构.模块名.clone(),
            表列表: 新表列表,
        };
        let 报告 = 对比架构(&self.架构, &新架构);
        if 报告.变更列表.is_empty() {
            Ok(None)
        } else {
            Ok(Some((新架构, 报告)))
        }
    }

    /// 热发布成功后就地切换同步桥内部架构，刷新 GridCraft 表头样式、下拉框与最新数据。
    pub fn 应用新架构(&mut self, 新架构: 工作簿架构) -> Result<Vec<同步事件>> {
        self.表状态集合 = 新架构
            .表列表
            .iter()
            .map(|表| (表.表名.clone(), 绑定表状态::新建(&表.表名)))
            .collect();
        self.架构 = 新架构;
        self.已同步矩阵.clear();
        self.错误行集合.clear();
        self.初始化同步()
    }

    /// 返回当前架构的只读引用。
    pub fn 当前架构(&self) -> &工作簿架构 {
        &self.架构
    }

    /// 执行一轮双向同步：先检测 GridCraft 本地编辑/删除提交到服务端，再拉取远端变更写回 GridCraft，
    /// 并将本轮被服务端拒绝的行在表格内标红挂批注。
    pub fn 同步一轮(&mut self) -> Result<Vec<同步事件>> {
        let mut 事件列表 = self.检测并提交本地编辑()?;
        let 强制刷新 = !事件列表.is_empty();
        let 拒绝列表: Vec<(String, usize, String)> = 事件列表
            .iter()
            .filter_map(|事件| match 事件 {
                同步事件::服务端拒绝 { 表名, 行号, 原因 } => {
                    Some((表名.clone(), *行号, 原因.clone()))
                }
                _ => None,
            })
            .collect();
        let 成功列表: Vec<(String, usize)> = 事件列表
            .iter()
            .filter_map(|事件| match 事件 {
                同步事件::上行提交成功 { 表名, 行号 } | 同步事件::上行删除成功 { 表名, 行号 } => {
                    Some((表名.clone(), *行号))
                }
                _ => None,
            })
            .collect();

        事件列表.extend(self.全量下行同步(强制刷新)?);

        // 清理已提交成功行的错误标红与批注
        for (表名, 行号) in 成功列表 {
            if self.错误行集合.remove(&(表名.clone(), 行号)) {
                if let Some(表) = self.架构.查找表(&表名) {
                    let 自动列标记: Vec<bool> = 表
                        .列列表
                        .iter()
                        .map(|列| 列.模式 != 列模式::输入 || 列.角色 == 列角色::自增主键)
                        .collect();
                    let _ = self.表格端.清除行错误标记(&表名, 行号, &自动列标记);
                }
            }
        }

        // 在服务端值恢复回表格后，把被拒绝的行标红并挂上中文原因批注
        for (表名, 行号, 原因) in 拒绝列表 {
            if let Some(表) = self.架构.查找表(&表名) {
                self.错误行集合.insert((表名.clone(), 行号));
                let _ = self.表格端.标记行错误(&表名, 行号, 表.列列表.len(), &原因);
            }
        }

        Ok(事件列表)
    }

    /// 从 SpacetimeDB 拉取所有受管表快照，仅将发生变化的表/单元格写入 GridCraft（Origin::Remote）。
    fn 全量下行同步(&mut self, 强制写入: bool) -> Result<Vec<同步事件>> {
        let mut 事件列表 = Vec::new();
        for 表 in &self.架构.表列表 {
            self.表格端.确保工作表存在(&表.表名)?;
            let 访问器 = 转蛇形命名(&表.表名);
            let 快照 = self.服务端.查询全表(&访问器)?;

            // 按架构列顺序对齐每一行数据
            let 列位置映射: HashMap<&str, usize> = 快照
                .列名列表
                .iter()
                .enumerate()
                .map(|(位置, 名)| (名.as_str(), 位置))
                .collect();

            let 新矩阵: Vec<Vec<String>> = 快照
                .行列表
                .iter()
                .map(|行| {
                    表.列列表
                        .iter()
                        .map(|列| {
                            列位置映射
                                .get(列.列名.as_str())
                                .and_then(|&位置| 行.get(位置))
                                .map(json值转单元格文本)
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .collect();

            let 旧矩阵 = self.已同步矩阵.get(&表.表名);
            if !强制写入 && 旧矩阵 == Some(&新矩阵) {
                continue;
            }

            // 写入表头（第 1 行）
            for (列号, 列) in 表.列列表.iter().enumerate() {
                let 地址 = format!("{}1", 列索引转字母(列号));
                self.表格端.写入单元格(&表.表名, &地址, &列.列名)?;
            }

            // 写入数据行（第 2 行起）
            for (行偏移, 行数据) in 新矩阵.iter().enumerate() {
                let 表格行号 = 行偏移 + 2;
                for (列号, 文本) in 行数据.iter().enumerate() {
                    let 地址 = format!("{}{}", 列索引转字母(列号), 表格行号);
                    self.表格端.写入单元格(&表.表名, &地址, 文本)?;
                }
            }

            // 若行数减少，清空多余尾行
            let 旧行数 = 旧矩阵.map_or(0, Vec::len);
            if 旧行数 > 新矩阵.len() {
                for 清理偏移 in 新矩阵.len()..旧行数 {
                    let 表格行号 = 清理偏移 + 2;
                    for 列号 in 0..表.列列表.len() {
                        let 地址 = format!("{}{}", 列索引转字母(列号), 表格行号);
                        self.表格端.写入单元格(&表.表名, &地址, "")?;
                    }
                }
            }

            // 更新主键行索引（供错误锚定）
            if let (Some(主键索引), Some(表状态)) = (
                表.列列表
                    .iter()
                    .position(|列| matches!(列.角色, 列角色::主键 | 列角色::自增主键)),
                self.表状态集合.get_mut(&表.表名),
            ) {
                表状态.主键到行号 = 新矩阵
                    .iter()
                    .enumerate()
                    .map(|(偏移, 行)| (行[主键索引].clone(), (偏移 + 2) as u32))
                    .collect();
            }

            let 行数 = 新矩阵.len();
            self.已同步矩阵.insert(表.表名.clone(), 新矩阵);
            事件列表.push(同步事件::下行更新 {
                表名: 表.表名.clone(),
                行数,
            });
        }
        Ok(事件列表)
    }

    /// 扫描可编辑受管表的本地改动，构造强类型 Reducer 参数提交到 SpacetimeDB。
    fn 检测并提交本地编辑(&mut self) -> Result<Vec<同步事件>> {
        let mut 事件列表 = Vec::new();
        for 表 in &self.架构.表列表 {
            let 可编辑 = 表
                .列列表
                .iter()
                .any(|列| 列.模式 == 列模式::输入 && 列.角色 == 列角色::普通列);
            if !可编辑 || 表.列列表.is_empty() {
                continue;
            }

            let 已有行数 = self.已同步矩阵.get(&表.表名).map_or(0, Vec::len);
            let 扫描末行 = (已有行数 + 6).max(10);
            let 末列字母 = 列索引转字母(表.列列表.len() - 1);
            let 范围 = format!("A2:{末列字母}{扫描末行}");

            let 当前矩阵 = self.表格端.读取区域(&表.表名, &范围)?;
            let 旧矩阵 = self.已同步矩阵.get(&表.表名);
            let Some((主键索引, 主键列)) = 表
                .列列表
                .iter()
                .enumerate()
                .find(|(_, 列)| matches!(列.角色, 列角色::主键 | 列角色::自增主键))
            else {
                continue;
            };

            // 按主键建立旧快照索引（彻底免疫用户在 GridCraft 中整行删除上移或排序）
            let 旧行按主键: HashMap<&str, &Vec<String>> = 旧矩阵
                .into_iter()
                .flat_map(|m| m.iter())
                .filter_map(|行| {
                    let 主键文本 = 行.get(主键索引).map(String::as_str).unwrap_or("");
                    (!主键文本.is_empty()).then_some((主键文本, 行))
                })
                .collect();

            let mut 现存主键集: HashSet<String> = HashSet::new();

            // 1. 扫描当前非空行：按主键识别「新增行」与「修改行」
            for (偏移, 行文本) in 当前矩阵.iter().enumerate() {
                let 表格行号 = 偏移 + 2;
                let 规范行: Vec<String> = (0..表.列列表.len())
                    .map(|i| 行文本.get(i).cloned().unwrap_or_default().trim().to_string())
                    .collect();

                if 规范行.iter().all(String::is_empty) {
                    continue;
                }

                let 当前主键 = 规范行.get(主键索引).map(String::as_str).unwrap_or("");
                if !当前主键.is_empty() {
                    现存主键集.insert(当前主键.to_string());
                }

                let 旧行 = (!当前主键.is_empty())
                    .then(|| 旧行按主键.get(当前主键).copied())
                    .flatten();

                if !输入列已变化(表, &规范行, 旧行) {
                    continue;
                }

                match 构造写入参数(表, &规范行) {
                    Err(原因) => {
                        事件列表.push(同步事件::服务端拒绝 {
                            表名: 表.表名.clone(),
                            行号: 表格行号,
                            原因: 原因.to_string(),
                        });
                    }
                    Ok(参数列表) => {
                        let 事务名 = format!("upsert_{}", 转蛇形命名(&表.表名));
                        match self.服务端.调用事务(&事务名, &参数列表) {
                            Ok(()) => {
                                事件列表.push(同步事件::上行提交成功 {
                                    表名: 表.表名.clone(),
                                    行号: 表格行号,
                                });
                            }
                            Err(错误) => {
                                let 原因 = 错误.to_string();
                                if let Some(表状态) = self.表状态集合.get_mut(&表.表名) {
                                    表状态.行级错误.insert(format!("row_{表格行号}"), 原因.clone());
                                }
                                事件列表.push(同步事件::服务端拒绝 {
                                    表名: 表.表名.clone(),
                                    行号: 表格行号,
                                    原因,
                                });
                            }
                        }
                    }
                }
            }

            // 2. 对比「旧主键集合 - 现存主键集合」，精准定位真正被删除的记录
            if let Some(旧行列表) = 旧矩阵 {
                for (旧偏移, 旧行数据) in 旧行列表.iter().enumerate() {
                    let 旧主键文本 = 旧行数据.get(主键索引).map(String::as_str).unwrap_or("");
                    if 旧主键文本.is_empty() || 现存主键集.contains(旧主键文本) {
                        continue;
                    }
                    let 原表格行号 = 旧偏移 + 2;
                    match 解析单元格类型(主键列.类型, &主键列.列名, 旧主键文本) {
                        Ok(主键值) => {
                            let 事务名 = format!("delete_{}", 转蛇形命名(&表.表名));
                            match self.服务端.调用事务(&事务名, &[主键值]) {
                                Ok(()) => {
                                    事件列表.push(同步事件::上行删除成功 {
                                        表名: 表.表名.clone(),
                                        行号: 原表格行号,
                                    });
                                }
                                Err(错误) => {
                                    let 原因 = 错误.to_string();
                                    if let Some(表状态) = self.表状态集合.get_mut(&表.表名) {
                                        表状态.行级错误.insert(format!("row_{原表格行号}"), 原因.clone());
                                    }
                                    事件列表.push(同步事件::服务端拒绝 {
                                        表名: 表.表名.clone(),
                                        行号: 原表格行号,
                                        原因,
                                    });
                                }
                            }
                        }
                        Err(原因) => {
                            事件列表.push(同步事件::服务端拒绝 {
                                表名: 表.表名.clone(),
                                行号: 原表格行号,
                                原因: 原因.to_string(),
                            });
                        }
                    }
                }
            }
        }
        Ok(事件列表)
    }
}

/// 仅对比 `列模式::输入` 的列，判断该行是否被用户在 GridCraft 中修改或新增。
fn 输入列已变化(表: &表定义, 新行: &[String], 旧行: Option<&Vec<String>>) -> bool {
    let Some(旧行) = 旧行 else {
        // 新增行：所有核心必填输入列填齐时触发提交（由表头热新增的扩展字符串列如“备注/签字”允许留空）
        return 表.列列表.iter().enumerate().all(|(i, 列)| {
            let 允许留空 = 列.角色 == 列角色::自增主键
                || (列.类型 == 列类型::字符串
                    && 列.角色 == 列角色::普通列
                    && 列.备注.as_deref() == Some("由 GridCraft 表头热新增"));
            if 列.模式 != 列模式::输入 || 允许留空 {
                true
            } else {
                !新行[i].is_empty()
            }
        });
    };
    表.列列表
        .iter()
        .enumerate()
        .filter(|(_, 列)| 列.模式 == 列模式::输入)
        .any(|(i, _)| 新行.get(i) != 旧行.get(i))
}

/// 按表定义中的输入列顺序，将单元格文本解析为强类型 JSON 参数数组。
pub fn 构造写入参数(表: &表定义, 行文本: &[String]) -> Result<Vec<Value>> {
    表.列列表
        .iter()
        .enumerate()
        .filter(|(_, 列)| 列.模式 == 列模式::输入)
        .map(|(i, 列)| {
            let 原始 = 行文本.get(i).map(String::as_str).unwrap_or("").trim();
            if 列.角色 == 列角色::自增主键 && 原始.is_empty() {
                return Ok(Value::from(0_u64));
            }
            解析单元格类型(列.类型, &列.列名, 原始)
        })
        .collect()
}

fn 解析单元格类型(类型: 列类型, 列名: &str, 文本: &str) -> Result<Value> {
    match 类型 {
        列类型::字符串 => Ok(Value::String(文本.to_string())),
        列类型::整数64 => {
            let 值 = 文本
                .parse::<i64>()
                .or_else(|_| 文本.parse::<f64>().map(|f| f as i64))
                .map_err(|_| anyhow::anyhow!("列 `{列名}` 需要整数，实际为 `{文本}`"))?;
            Ok(Value::from(值))
        }
        列类型::无符号64 => {
            let 值 = 文本
                .parse::<u64>()
                .or_else(|_| 文本.parse::<f64>().map(|f| f as u64))
                .map_err(|_| anyhow::anyhow!("列 `{列名}` 需要非负整数，实际为 `{文本}`"))?;
            Ok(Value::from(值))
        }
        列类型::浮点64 => {
            let 值 = 文本
                .parse::<f64>()
                .map_err(|_| anyhow::anyhow!("列 `{列名}` 需要浮点数，实际为 `{文本}`"))?;
            Ok(Value::from(值))
        }
        列类型::布尔 => match 文本.to_ascii_lowercase().as_str() {
            "true" | "1" | "是" => Ok(Value::Bool(true)),
            "false" | "0" | "否" => Ok(Value::Bool(false)),
            _ => bail!("列 `{列名}` 需要布尔值，实际为 `{文本}`"),
        },
    }
}

/// 从工作簿架构中自动推导 GridCraft 下拉列表规则：
/// 1. 跨表 `XLOOKUP([@外键], 源表[源列], ...)` → 动态引用 `=源表!$列$2:$列$500`；
/// 2. 校验规则 `=OR([@列]="A", [@列]="B", ...)` → 静态枚举 `"A,B,..."`。
fn 推导下拉列表规则(架构: &工作簿架构) -> Vec<(String, usize, String, String, String)> {
    let mut 结果 = Vec::new();
    let mut 已配置 = std::collections::HashSet::new();

    for 表 in &架构.表列表 {
        // 1. 扫描所有列公式里的 XLOOKUP 外键关系
        for 列 in &表.列列表 {
            let Some(ref 公式) = 列.公式 else { continue };
            let Ok(语法树) = 解析公式(公式) else { continue };
            let mut 外键列表 = Vec::new();
            收集外键查找(&语法树, &mut 外键列表);
            for (本表外键列, 源表名, 源列名) in 外键列表 {
                let Some(目标列索引) = 表.列列表.iter().position(|c| c.列名 == 本表外键列) else {
                    continue;
                };
                if !已配置.insert((表.表名.clone(), 目标列索引)) {
                    continue;
                }
                let Some(源表) = 架构.查找表(&源表名) else { continue };
                let Some(源列索引) = 源表.列列表.iter().position(|c| c.列名 == 源列名) else {
                    continue;
                };
                let 源列字母 = 列索引转字母(源列索引);
                let 公式来源 = format!("={源表名}!${源列字母}$2:${源列字母}$500");
                结果.push((
                    表.表名.clone(),
                    目标列索引,
                    公式来源,
                    format!("无效{本表外键列}"),
                    format!("请从 {源表名}[{源列名}] 已有记录中选择"),
                ));
            }
        }

        // 2. 扫描校验规则里的 OR([@列] = "选项1", [@列] = "选项2", ...)
        for 规则 in &表.规则列表 {
            if 规则.类别 != 规则类别::校验 {
                continue;
            }
            let Ok(语法树) = 解析公式(&规则.公式) else { continue };
            if let Some((列名, 选项列表)) = 提取等值枚举(&语法树) {
                if let Some(目标列索引) = 表.列列表.iter().position(|c| c.列名 == 列名) {
                    if 已配置.insert((表.表名.clone(), 目标列索引)) {
                        let 枚举文本 = 选项列表.join(",");
                        结果.push((
                            表.表名.clone(),
                            目标列索引,
                            format!("\"{枚举文本}\""),
                            format!("无效{列名}"),
                            format!("请从以下选项中选择：{枚举文本}"),
                        ));
                    }
                }
            }
        }
    }

    结果
}

fn 收集外键查找(节点: &表达式, 输出: &mut Vec<(String, String, String)>) {
    match 节点 {
        表达式::一元 { 内部, .. } => 收集外键查找(内部, 输出),
        表达式::二元 { 左, 右, .. } => {
            收集外键查找(左, 输出);
            收集外键查找(右, 输出);
        }
        表达式::函数调用 { 函数名, 参数列表 } => {
            if 函数名 == "XLOOKUP" && 参数列表.len() >= 3 {
                if let (
                    表达式::当前行列(外键列),
                    表达式::跨表列 { 表名, 列名 },
                ) = (&参数列表[0], &参数列表[1])
                {
                    输出.push((外键列.clone(), 表名.clone(), 列名.clone()));
                }
            }
            参数列表.iter().for_each(|参数| 收集外键查找(参数, 输出));
        }
        _ => {}
    }
}

fn 提取等值枚举(节点: &表达式) -> Option<(String, Vec<String>)> {
    let 表达式::函数调用 { 函数名, 参数列表 } = 节点 else {
        return None;
    };
    if 函数名 != "OR" || 参数列表.is_empty() {
        return None;
    }
    let mut 目标列名: Option<String> = None;
    let mut 选项列表 = Vec::new();
    for 参数 in 参数列表 {
        let 表达式::二元 {
            运算: 二元运算::等于,
            左,
            右,
        } = 参数
        else {
            return None;
        };
        let (列名, 值) = match (左.as_ref(), 右.as_ref()) {
            (表达式::当前行列(列), 表达式::字面量(字面量::字符串(文本)))
            | (表达式::字面量(字面量::字符串(文本)), 表达式::当前行列(列)) => (列, 文本),
            _ => return None,
        };
        if let Some(ref 已有) = 目标列名 {
            if 已有 != 列名 {
                return None;
            }
        } else {
            目标列名 = Some(列名.clone());
        }
        选项列表.push(值.clone());
    }
    目标列名.map(|列| (列, 选项列表))
}

/// 根据 GridCraft 受管工作表第 1 行表头按边界约定演进单表定义：
/// - 表头为空：自由区，忽略；
/// - 表头以 `#` 开头：本地注释/草稿列，不发布到服务器；
/// - 表头非空且不以 `#` 开头：受管列（已有列保留原定义，新增列默认为 `字符串` + `输入`）。
pub fn 从表头演进单表(旧表: &表定义, 表头行: &[String]) -> 表定义 {
    let 新列列表: Vec<列定义> = 表头行
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .map(|列名| match 旧表.查找列(列名) {
            Some(旧列) => 旧列.clone(),
            None => 列定义 {
                列名: 列名.to_string(),
                类型: 列类型::字符串,
                角色: 列角色::普通列,
                模式: 列模式::输入,
                公式: None,
                备注: Some("由 GridCraft 表头热新增".into()),
            },
        })
        .collect();

    表定义 {
        表名: 旧表.表名.clone(),
        列列表: 新列列表,
        规则列表: 旧表.规则列表.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 表头演进忽略空列与井号注释列() {
        let 旧表 = 表定义 {
            表名: "商品表".into(),
            列列表: vec![
                列定义 {
                    列名: "商品编码".into(),
                    类型: 列类型::字符串,
                    角色: 列角色::主键,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
                列定义 {
                    列名: "单价".into(),
                    类型: 列类型::整数64,
                    角色: 列角色::普通列,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
            ],
            规则列表: vec![],
        };

        let 表头 = vec![
            "商品编码".into(),
            "单价".into(),
            "备注".into(),
            "#本地草稿".into(),
            "".into(),
            "   ".into(),
            "#个人计算".into(),
        ];

        let 新表 = 从表头演进单表(&旧表, &表头);
        let 列名们: Vec<&str> = 新表.列列表.iter().map(|c| c.列名.as_str()).collect();
        assert_eq!(列名们, vec!["商品编码", "单价", "备注"]);
        assert_eq!(新表.列列表[2].类型, 列类型::字符串);
        assert_eq!(新表.列列表[2].模式, 列模式::输入);
    }
}
