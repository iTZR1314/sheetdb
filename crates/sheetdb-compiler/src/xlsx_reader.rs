//! 从 GridCraft / Excel `.xlsx` 工作簿解析受管 Schema 与公式。

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use calamine::{Data, Reader, Xlsx, open_workbook};
use sheetdb_ir::{
    列定义, 列模式, 列类型, 列角色, 工作簿架构, 表定义, 规则定义, 规则类别,
};

const 元数据工作表名: &str = "_SheetDB";

/// 从 `.xlsx` 文件读取 `_SheetDB` 元数据表及各业务表的列公式，构造 `工作簿架构`。
pub fn 从工作簿读取架构(路径: &Path, 模块名: Option<String>) -> Result<工作簿架构> {
    let mut 工作簿: Xlsx<_> =
        open_workbook(路径).with_context(|| format!("无法打开工作簿 {}", 路径.display()))?;

    let 元数据区域 = 工作簿
        .worksheet_range(元数据工作表名)
        .with_context(|| format!("工作簿中缺少必需的系统配置表 `{元数据工作表名}`"))?;

    // 读取所有业务表第 2 行（索引 1）的公式作为默认列公式回退来源
    let 工作表名列表: Vec<String> = 工作簿.sheet_names().to_vec();
    let 第二行公式映射: HashMap<(String, String), String> = 工作表名列表
        .iter()
        .filter(|表名| 表名.as_str() != 元数据工作表名)
        .flat_map(|表名| {
            let (Ok(数值区域), Ok(公式区域)) =
                (工作簿.worksheet_range(表名), 工作簿.worksheet_formula(表名))
            else {
                return Vec::new();
            };
            let Some(表头行) = 数值区域.rows().next() else {
                return Vec::new();
            };
            表头行
                .iter()
                .enumerate()
                .filter_map(|(列索引, 单元格)| {
                    let 列名 = 单元格转文本(单元格).trim().to_string();
                    let 公式 = 公式区域.get_value((1, 列索引 as u32))?.trim();
                    if 列名.is_empty() || 公式.is_empty() {
                        return None;
                    }
                    let 规范公式 = if 公式.starts_with('=') {
                        公式.to_string()
                    } else {
                        format!("={公式}")
                    };
                    Some(((表名.clone(), 列名), 规范公式))
                })
                .collect()
        })
        .collect();

    let mut 表顺序: Vec<String> = Vec::new();
    let mut 表映射: HashMap<String, 表定义> = HashMap::new();

    for (行索引, 行) in 元数据区域.rows().enumerate() {
        if 行索引 == 0 {
            continue; // 跳过表头
        }
        let 表名 = 行.first().map(单元格转文本).unwrap_or_default();
        let 表名 = 表名.trim().to_string();
        if 表名.is_empty() || 表名.starts_with('#') {
            continue;
        }

        let 列名 = 行.get(1).map(单元格转文本).unwrap_or_default();
        let 列名 = 列名.trim().to_string();
        let 列类型原文 = 行.get(2).map(单元格转文本).unwrap_or_default();
        let 角色原文 = 行.get(3).map(单元格转文本).unwrap_or_default();
        let 模式原文 = 行.get(4).map(单元格转文本).unwrap_or_default();
        let 公式格 = 行.get(5).map(单元格转文本).unwrap_or_default();
        let 备注格 = 行.get(6).map(单元格转文本).unwrap_or_default();

        if !表映射.contains_key(&表名) {
            表顺序.push(表名.clone());
            表映射.insert(
                表名.clone(),
                表定义 {
                    域: None,
                    区: None,
                    表名: 表名.clone(),
                    列列表: Vec::new(),
                    规则列表: Vec::new(),
                },
            );
        }
        let 当前表 = 表映射.get_mut(&表名).unwrap();

        let 角色小写 = 角色原文.trim().to_ascii_lowercase();
        if 角色小写 == "validate" || 角色小写 == "lock" || 角色小写 == "校验" || 角色小写 == "锁定" {
            let 公式 = 公式格.trim().to_string();
            if 公式.is_empty() {
                bail!(
                    "_SheetDB 第 {} 行：规则 `{}[{}]` 缺少公式",
                    行索引 + 1,
                    表名,
                    列名
                );
            }
            let 提示消息 = if 备注格.trim().is_empty() {
                None
            } else {
                Some(备注格.trim().to_string())
            };
            当前表.规则列表.push(规则定义 {
                规则名: 列名,
                类别: if 角色小写 == "lock" || 角色小写 == "锁定" {
                    规则类别::锁定
                } else {
                    规则类别::校验
                },
                公式,
                提示消息,
            });
            continue;
        }

        let 类型 = 列类型::解析(&列类型原文).ok_or_else(|| {
            anyhow::anyhow!(
                "_SheetDB 第 {} 行：无法识别的列类型 `{}`",
                行索引 + 1,
                列类型原文
            )
        })?;
        let 角色 = match 角色小写.as_str() {
            "pk" | "主键" => 列角色::主键,
            "pk_auto" | "自增主键" => 列角色::自增主键,
            "col" | "" | "普通列" => 列角色::普通列,
            其他 => bail!("_SheetDB 第 {} 行：未知列角色 `{其他}`", 行索引 + 1),
        };
        let 模式 = 列模式::解析(&模式原文).ok_or_else(|| {
            anyhow::anyhow!(
                "_SheetDB 第 {} 行：无法识别的列模式 `{}`",
                行索引 + 1,
                模式原文
            )
        })?;

        let 公式 = if !公式格.trim().is_empty() {
            Some(公式格.trim().to_string())
        } else {
            第二行公式映射.get(&(表名.clone(), 列名.clone())).cloned()
        };
        let 备注 = if 备注格.trim().is_empty() {
            None
        } else {
            Some(备注格.trim().to_string())
        };

        当前表.列列表.push(列定义 {
            列名,
            类型,
            角色,
            模式,
            公式,
            备注,
        });
    }

    if 表顺序.is_empty() {
        bail!("`_SheetDB` 中未定义任何受管表");
    }

    let 推导模块名 = 模块名.unwrap_or_else(|| {
        路径.file_stem()
            .and_then(|名| 名.to_str())
            .map(sheetdb_ir::转蛇形命名)
            .filter(|名| !名.is_empty())
            .unwrap_or_else(|| "sheetdb_module".to_string())
    });

    let 表列表 = 表顺序
        .into_iter()
        .map(|表名| 表映射.remove(&表名).unwrap())
        .collect();

    Ok(工作簿架构 {
        模块名: 推导模块名,
        表列表,
    })
}

fn 单元格转文本(单元格: &Data) -> String {
    match 单元格 {
        Data::Empty => String::new(),
        Data::String(文本) => 文本.clone(),
        Data::Int(整数) => 整数.to_string(),
        Data::Float(浮点) => {
            if 浮点.fract() == 0.0 {
                format!("{}", *浮点 as i64)
            } else {
                浮点.to_string()
            }
        }
        Data::Bool(布尔) => 布尔.to_string(),
        其他 => 其他.to_string(),
    }
}
