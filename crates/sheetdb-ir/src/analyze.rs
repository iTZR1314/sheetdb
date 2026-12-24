//! 静态类型检查、跨表依赖图环检测与 IVM 增量物化分析。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use sheetdb_algebra::代数类别;
use thiserror::Error;

use crate::formula::{一元运算, 二元运算, 公式错误, 字面量, 解析公式, 表达式};
use crate::schema::{列模式, 列类型, 列角色, 工作簿架构, 源码位置, 表定义, 规则类别};

#[derive(Debug, Error)]
pub enum 分析错误 {
    #[error("{位置}: {错误}")]
    公式 { 位置: 源码位置, 错误: 公式错误 },
    #[error("{位置}: {消息}")]
    语义 { 位置: 源码位置, 消息: String },
    #[error("检测到循环依赖：{环路}")]
    循环依赖 { 环路: String },
}

/// 单个 IVM 求和项（例如 `+SUMIFS(StockMoves[qty], ...)` 或 `-SUMIFS(...)`）。
#[derive(Debug, Clone, PartialEq)]
pub struct 增量项 {
    /// `+1` 表示加，`-1` 表示减。
    pub 符号: i64,
    /// 源明细表名（如 `StockMoves`）。
    pub 源表名: String,
    /// 求和列（如 `qty`）；`None` 表示 `COUNTIFS`（每行贡献 1）。
    pub 求和列: Option<String>,
    /// 与目标表当前行匹配的分组键：`(源表列, 目标表当前行列)`。
    pub 分组键: (String, String),
    /// 静态常量过滤条件：`(源表列, 期望常量)`。
    pub 过滤条件: Vec<(String, 字面量)>,
}

/// 一条完整的增量物化聚合计划（挂在目标表的某个 `增量聚合` 列上）。
#[derive(Debug, Clone, PartialEq)]
pub struct 增量绑定 {
    pub 目标表名: String,
    pub 目标列名: String,
    pub 源表名: String,
    pub 源键列: String,
    pub 目标键列: String,
    /// 该聚合所属的抽象代数结构（决定 O(1) 逆元增量或索引回查策略）。
    pub 代数类别: 代数类别,
    pub 项列表: Vec<增量项>,
}

/// 经过完整语义检查后的编译计划。
#[derive(Debug, Clone)]
pub struct 已分析架构 {
    pub 架构: 工作簿架构,
    /// 每张表每个公式列解析后的 AST：`(表名, 列名) -> 表达式`。
    pub 列语法树: HashMap<(String, String), 表达式>,
    /// 每张表每条规则解析后的 AST：`(表名, 规则名) -> 表达式`。
    pub 规则语法树: HashMap<(String, String), 表达式>,
    /// 自动推导出的 IVM 增量绑定。
    pub 增量绑定列表: Vec<增量绑定>,
    /// 自动推导出的源表 B-Tree 索引：`表名 -> BTreeSet<列名>`。
    pub 推导索引: BTreeMap<String, BTreeSet<String>>,
    /// 拓扑排序后的表级更新顺序（上游在前，下游在后）。
    pub 拓扑表序: Vec<String>,
}

/// 对整个 Schema 执行：主键检查、公式解析、静态类型检查、依赖环检测、IVM 分析。
pub fn 分析架构(架构: 工作簿架构) -> Result<已分析架构, 分析错误> {
    let mut 列语法树 = HashMap::new();
    let mut 规则语法树 = HashMap::new();
    let mut 增量绑定列表 = Vec::new();
    let mut 推导索引: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    // 1. 表基础校验（必须有唯一主键）
    for 表 in &架构.表列表 {
        let 主键列表: Vec<_> = 表
            .列列表
            .iter()
            .filter(|列| matches!(列.角色, 列角色::主键 | 列角色::自增主键))
            .collect();
        if 主键列表.len() != 1 {
            return Err(分析错误::语义 {
                位置: 源码位置 {
                    工作表: 表.表名.clone(),
                    目标: "_pk".into(),
                },
                消息: format!("表 `{}` 必须且只能有一个主键列，当前有 {} 个", 表.表名, 主键列表.len()),
            });
        }
        if 主键列表[0].角色 == 列角色::自增主键 && 主键列表[0].类型 != 列类型::无符号64 {
            return Err(分析错误::语义 {
                位置: 源码位置 {
                    工作表: 表.表名.clone(),
                    目标: 主键列表[0].列名.clone(),
                },
                消息: "自增主键 `pk_auto` 必须是 `u64` 类型".into(),
            });
        }
        if let 列模式::跟随主键 { 源表名, 源列名 } = &主键列表[0].模式 {
            let 源表 = 架构.查找表(源表名).ok_or_else(|| 分析错误::语义 {
                位置: 源码位置 {
                    工作表: 表.表名.clone(),
                    目标: 主键列表[0].列名.clone(),
                },
                消息: format!("key_from 引用的源表 `{源表名}` 不存在"),
            })?;
            if 源表.查找列(源列名).is_none() {
                return Err(分析错误::语义 {
                    位置: 源码位置 {
                        工作表: 表.表名.clone(),
                        目标: 主键列表[0].列名.clone(),
                    },
                    消息: format!("key_from 引用的列 `{源表名}[{源列名}]` 不存在"),
                });
            }
        }
    }

    // 2. 解析并类型检查每个公式列与规则
    let mut 列依赖图: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
    let mut 表依赖图: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for 表 in &架构.表列表 {
        表依赖图.entry(表.表名.clone()).or_default();
        if let Some(主键) = 表.主键列() {
            if let 列模式::跟随主键 { 源表名, .. } = &主键.模式 {
                表依赖图
                    .entry(表.表名.clone())
                    .or_default()
                    .insert(源表名.clone());
            }
        }
    }

    for 表 in &架构.表列表 {
        for 列 in &表.列列表 {
            let Some(ref 公式文本) = 列.公式 else {
                if matches!(列.模式, 列模式::快照 | 列模式::响应式 | 列模式::增量聚合) {
                    return Err(分析错误::语义 {
                        位置: 源码位置 {
                            工作表: 表.表名.clone(),
                            目标: 列.列名.clone(),
                        },
                        消息: format!("列 `{}` 声明为 `{:?}` 模式但缺少公式", 列.列名, 列.模式),
                    });
                }
                continue;
            };

            let 位置 = 源码位置 {
                工作表: 表.表名.clone(),
                目标: 列.列名.clone(),
            };
            let 语法树 = 解析公式(公式文本).map_err(|错误| 分析错误::公式 {
                位置: 位置.clone(),
                错误,
            })?;

            let 推导类型 = 推导表达式类型(&架构, 表, &语法树, false, &位置)?;
            if !类型兼容(推导类型, 列.类型) {
                return Err(分析错误::语义 {
                    位置,
                    消息: format!(
                        "公式返回类型 `{:?}` 与列声明类型 `{:?}` 不兼容",
                        推导类型, 列.类型
                    ),
                });
            }

            // 收集列级与表级依赖
            let mut 依赖列表 = Vec::new();
            收集依赖(表, &语法树, &mut 依赖列表);
            for (依赖表, _) in &依赖列表 {
                if 依赖表 != &表.表名 {
                    表依赖图
                        .entry(表.表名.clone())
                        .or_default()
                        .insert(依赖表.clone());
                }
            }
            列依赖图.insert((表.表名.clone(), 列.列名.clone()), 依赖列表);

            // 若是增量聚合列，抽取增量物化计划并自动推导索引
            if 列.模式 == 列模式::增量聚合 {
                let 绑定 = 提取增量绑定(&架构, 表, &列.列名, &语法树, &位置)?;
                if let Some(源表) = 架构.查找表(&绑定.源表名) {
                    let 是否主键 = 源表
                        .主键列()
                        .is_some_and(|主键| 主键.列名 == 绑定.源键列);
                    if !是否主键 {
                        推导索引
                            .entry(绑定.源表名.clone())
                            .or_default()
                            .insert(绑定.源键列.clone());
                    }
                }
                增量绑定列表.push(绑定);
            }

            列语法树.insert((表.表名.clone(), 列.列名.clone()), 语法树);
        }

        for 规则 in &表.规则列表 {
            let 位置 = 源码位置 {
                工作表: 表.表名.clone(),
                目标: 规则.规则名.clone(),
            };
            let 语法树 = 解析公式(&规则.公式).map_err(|错误| 分析错误::公式 {
                位置: 位置.clone(),
                错误,
            })?;
            let 允许旧值 = 规则.类别 == 规则类别::锁定;
            let 推导类型 = 推导表达式类型(&架构, 表, &语法树, 允许旧值, &位置)?;
            if 推导类型 != 列类型::布尔 {
                return Err(分析错误::语义 {
                    位置,
                    消息: format!(
                        "校验/锁定规则 `{}` 必须返回布尔类型，当前返回 `{:?}`",
                        规则.规则名, 推导类型
                    ),
                });
            }
            规则语法树.insert((表.表名.clone(), 规则.规则名.clone()), 语法树);
        }
    }

    // 3. 列级依赖图环检测
    检测列级循环依赖(&列依赖图)?;

    // 4. 表级拓扑排序（上游在前，下游在后）
    let 拓扑表序 = 拓扑排序表(&表依赖图)?;

    Ok(已分析架构 {
        架构,
        列语法树,
        规则语法树,
        增量绑定列表,
        推导索引,
        拓扑表序,
    })
}

fn 类型兼容(推导: 列类型, 期望: 列类型) -> bool {
    if 推导 == 期望 {
        return true;
    }
    matches!(
        (推导, 期望),
        (列类型::整数64, 列类型::浮点64)
            | (列类型::无符号64, 列类型::整数64)
            | (列类型::无符号64, 列类型::浮点64)
    )
}

fn 推导表达式类型(
    架构: &工作簿架构,
    当前表: &表定义,
    节点: &表达式,
    允许旧值: bool,
    位置: &源码位置,
) -> Result<列类型, 分析错误> {
    match 节点 {
        表达式::字面量(字面量::整数(_)) => Ok(列类型::整数64),
        表达式::字面量(字面量::浮点(_)) => Ok(列类型::浮点64),
        表达式::字面量(字面量::字符串(_)) => Ok(列类型::字符串),
        表达式::字面量(字面量::布尔(_)) => Ok(列类型::布尔),
        表达式::当前行列(列名) => 当前表
            .查找列(列名)
            .map(|列| 列.类型)
            .ok_or_else(|| 分析错误::语义 {
                位置: 位置.clone(),
                消息: format!("当前表 `{}` 中不存在列 `[@{列名}]`", 当前表.表名),
            }),
        表达式::旧行列(列名) => {
            if !允许旧值 {
                return Err(分析错误::语义 {
                    位置: 位置.clone(),
                    消息: format!("`OLD.{列名}` 仅允许在锁定规则（lock）中使用"),
                });
            }
            当前表
                .查找列(列名)
                .map(|列| 列.类型)
                .ok_or_else(|| 分析错误::语义 {
                    位置: 位置.clone(),
                    消息: format!("当前表 `{}` 中不存在列 `OLD.{列名}`", 当前表.表名),
                })
        }
        表达式::跨表列 { 表名, 列名 } => 架构
            .查找表(表名)
            .and_then(|目标表| 目标表.查找列(列名))
            .map(|列| 列.类型)
            .ok_or_else(|| 分析错误::语义 {
                位置: 位置.clone(),
                消息: format!("引用的跨表列 `{表名}[{列名}]` 不存在"),
            }),
        表达式::一元 { 运算, 内部 } => {
            let 类型 = 推导表达式类型(架构, 当前表, 内部, 允许旧值, 位置)?;
            match 运算 {
                一元运算::取负 => {
                    if !类型.是否数值() {
                        return Err(分析错误::语义 {
                            位置: 位置.clone(),
                            消息: format!("一元负号只能作用于数值，实际为 `{类型:?}`"),
                        });
                    }
                    Ok(类型)
                }
                一元运算::取反 => {
                    if 类型 != 列类型::布尔 {
                        return Err(分析错误::语义 {
                            位置: 位置.clone(),
                            消息: format!("NOT 只能作用于布尔值，实际为 `{类型:?}`"),
                        });
                    }
                    Ok(列类型::布尔)
                }
            }
        }
        表达式::二元 { 运算, 左, 右 } => {
            let 左类型 = 推导表达式类型(架构, 当前表, 左, 允许旧值, 位置)?;
            let 右类型 = 推导表达式类型(架构, 当前表, 右, 允许旧值, 位置)?;
            match 运算 {
                二元运算::加 | 二元运算::减 | 二元运算::乘 | 二元运算::除 => {
                    if !左类型.是否数值() || !右类型.是否数值() {
                        return Err(分析错误::语义 {
                            位置: 位置.clone(),
                            消息: format!("算术运算需要数值类型，实际为 `{左类型:?}` 和 `{右类型:?}`"),
                        });
                    }
                    if 左类型 == 列类型::浮点64 || 右类型 == 列类型::浮点64 {
                        Ok(列类型::浮点64)
                    } else {
                        Ok(列类型::整数64)
                    }
                }
                二元运算::拼接 => Ok(列类型::字符串),
                二元运算::等于
                | 二元运算::不等于
                | 二元运算::小于
                | 二元运算::小于等于
                | 二元运算::大于
                | 二元运算::大于等于 => Ok(列类型::布尔),
            }
        }
        表达式::函数调用 { 函数名, 参数列表 } => match 函数名.as_str() {
            "IF" => {
                if 参数列表.len() != 3 {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: "IF 需要 3 个参数：IF(条件, 真分支, 假分支)".into(),
                    });
                }
                let 条件类型 = 推导表达式类型(架构, 当前表, &参数列表[0], 允许旧值, 位置)?;
                if 条件类型 != 列类型::布尔 {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: format!("IF 的条件必须为布尔类型，实际为 `{条件类型:?}`"),
                    });
                }
                let 真类型 = 推导表达式类型(架构, 当前表, &参数列表[1], 允许旧值, 位置)?;
                let 假类型 = 推导表达式类型(架构, 当前表, &参数列表[2], 允许旧值, 位置)?;
                if 真类型 != 假类型 && !(真类型.是否数值() && 假类型.是否数值()) {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: format!("IF 两分支类型不一致：`{真类型:?}` vs `{假类型:?}`"),
                    });
                }
                Ok(真类型)
            }
            "AND" | "OR" => {
                if 参数列表.is_empty() {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: format!("{函数名} 至少需要 1 个参数"),
                    });
                }
                for 参数 in 参数列表 {
                    let 类型 = 推导表达式类型(架构, 当前表, 参数, 允许旧值, 位置)?;
                    if 类型 != 列类型::布尔 {
                        return Err(分析错误::语义 {
                            位置: 位置.clone(),
                            消息: format!("{函数名} 参数必须为布尔类型，实际为 `{类型:?}`"),
                        });
                    }
                }
                Ok(列类型::布尔)
            }
            "NOT" => {
                if 参数列表.len() != 1 {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: "NOT 需要 1 个参数".into(),
                    });
                }
                let 类型 = 推导表达式类型(架构, 当前表, &参数列表[0], 允许旧值, 位置)?;
                if 类型 != 列类型::布尔 {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: format!("NOT 参数必须为布尔类型，实际为 `{类型:?}`"),
                    });
                }
                Ok(列类型::布尔)
            }
            "XLOOKUP" => {
                if 参数列表.len() < 3 || 参数列表.len() > 4 {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: "XLOOKUP 需要 3 或 4 个参数".into(),
                    });
                }
                let _键类型 = 推导表达式类型(架构, 当前表, &参数列表[0], 允许旧值, 位置)?;
                let _查找列类型 = 推导表达式类型(架构, 当前表, &参数列表[1], 允许旧值, 位置)?;
                let 返回类型 = 推导表达式类型(架构, 当前表, &参数列表[2], 允许旧值, 位置)?;
                if 参数列表.len() == 4 {
                    let _兜底类型 = 推导表达式类型(架构, 当前表, &参数列表[3], 允许旧值, 位置)?;
                }
                Ok(返回类型)
            }
            "SUMIFS" => {
                if 参数列表.len() < 3 || 参数列表.len() % 2 == 0 {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: "SUMIFS 参数个数应为 3, 5, 7...".into(),
                    });
                }
                let 求和类型 = 推导表达式类型(架构, 当前表, &参数列表[0], 允许旧值, 位置)?;
                if !求和类型.是否数值() {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: format!("SUMIFS 求和列必须为数值类型，实际为 `{求和类型:?}`"),
                    });
                }
                for 参数 in &参数列表[1..] {
                    let _ = 推导表达式类型(架构, 当前表, 参数, 允许旧值, 位置)?;
                }
                Ok(求和类型)
            }
            "COUNTIFS" => {
                if 参数列表.len() < 2 || 参数列表.len() % 2 != 0 {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: "COUNTIFS 参数个数应为偶数且 >= 2".into(),
                    });
                }
                for 参数 in 参数列表 {
                    let _ = 推导表达式类型(架构, 当前表, 参数, 允许旧值, 位置)?;
                }
                Ok(列类型::整数64)
            }
            "ABS" | "ROUND" | "MIN" | "MAX" => {
                for 参数 in 参数列表 {
                    let 类型 = 推导表达式类型(架构, 当前表, 参数, 允许旧值, 位置)?;
                    if !类型.是否数值() {
                        return Err(分析错误::语义 {
                            位置: 位置.clone(),
                            消息: format!("{函数名} 参数必须为数值类型，实际为 `{类型:?}`"),
                        });
                    }
                }
                Ok(列类型::整数64)
            }
            其他 => Err(分析错误::语义 {
                位置: 位置.clone(),
                消息: format!("V1 暂不支持函数 `{其他}`"),
            }),
        },
    }
}

fn 收集依赖(当前表: &表定义, 节点: &表达式, 输出: &mut Vec<(String, String)>) {
    match 节点 {
        表达式::字面量(_) | 表达式::旧行列(_) => {}
        表达式::当前行列(列名) => 输出.push((当前表.表名.clone(), 列名.clone())),
        表达式::跨表列 { 表名, 列名 } => 输出.push((表名.clone(), 列名.clone())),
        表达式::一元 { 内部, .. } => 收集依赖(当前表, 内部, 输出),
        表达式::二元 { 左, 右, .. } => {
            收集依赖(当前表, 左, 输出);
            收集依赖(当前表, 右, 输出);
        }
        表达式::函数调用 { 参数列表, .. } => {
            for 参数 in 参数列表 {
                收集依赖(当前表, 参数, 输出);
            }
        }
    }
}

/// 解析 `增量聚合` 列的公式（支持单个 SUMIFS/COUNTIFS 或它们的加减线性组合）。
fn 提取增量绑定(
    _架构: &工作簿架构,
    目标表: &表定义,
    目标列名: &str,
    节点: &表达式,
    位置: &源码位置,
) -> Result<增量绑定, 分析错误> {
    let mut 项列表 = Vec::new();
    收集增量项(节点, 1, 位置, &mut 项列表)?;
    if 项列表.is_empty() {
        return Err(分析错误::语义 {
            位置: 位置.clone(),
            消息: "ivm_sum 列未包含任何 SUMIFS/COUNTIFS 表达式".into(),
        });
    }
    let 源表名 = 项列表[0].源表名.clone();
    let (源键列, 目标键列) = 项列表[0].分组键.clone();
    for 项 in &项列表[1..] {
        if 项.源表名 != 源表名 || 项.分组键 != (源键列.clone(), 目标键列.clone()) {
            return Err(分析错误::语义 {
                位置: 位置.clone(),
                消息: "同一 ivm_sum 列中的所有 SUMIFS/COUNTIFS 必须来自同一源表与同一分组键".into(),
            });
        }
    }
    Ok(增量绑定 {
        目标表名: 目标表.表名.clone(),
        目标列名: 目标列名.to_string(),
        源表名,
        源键列,
        目标键列,
        代数类别: 代数类别::交换群,
        项列表,
    })
}

fn 收集增量项(
    节点: &表达式,
    符号: i64,
    位置: &源码位置,
    输出: &mut Vec<增量项>,
) -> Result<(), 分析错误> {
    match 节点 {
        表达式::二元 { 运算: 二元运算::加, 左, 右 } => {
            收集增量项(左, 符号, 位置, 输出)?;
            收集增量项(右, 符号, 位置, 输出)?;
            Ok(())
        }
        表达式::二元 { 运算: 二元运算::减, 左, 右 } => {
            收集增量项(左, 符号, 位置, 输出)?;
            收集增量项(右, -符号, 位置, 输出)?;
            Ok(())
        }
        表达式::函数调用 { 函数名, 参数列表 } if 函数名 == "SUMIFS" || 函数名 == "COUNTIFS" => {
            let (源表名, 求和列, 条件切片) = if 函数名 == "SUMIFS" {
                let 表达式::跨表列 { 表名, 列名 } = &参数列表[0] else {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: "SUMIFS 第一个参数必须是 `Table[col]`".into(),
                    });
                };
                (表名.clone(), Some(列名.clone()), &参数列表[1..])
            } else {
                let 表达式::跨表列 { 表名, .. } = &参数列表[0] else {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: "COUNTIFS 条件列必须是 `Table[col]`".into(),
                    });
                };
                (表名.clone(), None, &参数列表[..])
            };

            let mut 分组键 = None;
            let mut 过滤条件 = Vec::new();
            for 条件对 in 条件切片.chunks_exact(2) {
                let 表达式::跨表列 { 表名, 列名 } = &条件对[0] else {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: format!("{函数名} 条件范围必须是 `Table[col]`"),
                    });
                };
                if 表名 != &源表名 {
                    return Err(分析错误::语义 {
                        位置: 位置.clone(),
                        消息: format!("{函数名} 所有条件列必须属于同一张表 `{源表名}`"),
                    });
                }
                match &条件对[1] {
                    表达式::当前行列(目标键) => {
                        if 分组键.is_some() {
                            return Err(分析错误::语义 {
                                位置: 位置.clone(),
                                消息: "V1 每条 IVM 聚合仅支持单个主键分组条件 `[@col]`".into(),
                            });
                        }
                        分组键 = Some((列名.clone(), 目标键.clone()));
                    }
                    表达式::字面量(字面) => {
                        过滤条件.push((列名.clone(), 字面.clone()));
                    }
                    _ => {
                        return Err(分析错误::语义 {
                            位置: 位置.clone(),
                            消息: format!("{函数名} 条件值仅支持 `[@col]` 或字面量常量"),
                        });
                    }
                }
            }

            let 分组键 = 分组键.ok_or_else(|| 分析错误::语义 {
                位置: 位置.clone(),
                消息: format!("{函数名} 缺少与当前行关联的分组键条件（例如 `[@sku]`）"),
            })?;

            输出.push(增量项 {
                符号,
                源表名,
                求和列,
                分组键,
                过滤条件,
            });
            Ok(())
        }
        _ => Err(分析错误::语义 {
            位置: 位置.clone(),
            消息: "ivm_sum 列仅支持 SUMIFS / COUNTIFS 及其加减组合".into(),
        }),
    }
}

fn 检测列级循环依赖(依赖图: &HashMap<(String, String), Vec<(String, String)>>) -> Result<(), 分析错误> {
    let mut 状态表: HashMap<(String, String), u8> = HashMap::new(); // 0=未访问, 1=访问中, 2=已完成
    let mut 路径栈 = Vec::new();

    fn 深搜(
        节点: &(String, String),
        依赖图: &HashMap<(String, String), Vec<(String, String)>>,
        状态表: &mut HashMap<(String, String), u8>,
        路径栈: &mut Vec<(String, String)>,
    ) -> Result<(), 分析错误> {
        状态表.insert(节点.clone(), 1);
        路径栈.push(节点.clone());
        if let Some(后继列表) = 依赖图.get(节点) {
            for 后继 in 后继列表 {
                match 状态表.get(后继).copied().unwrap_or(0) {
                    1 => {
                        let 环起点 = 路径栈.iter().position(|项| 项 == 后继).unwrap_or(0);
                        let 路径: Vec<String> = 路径栈[环起点..]
                            .iter()
                            .chain(std::iter::once(后继))
                            .map(|(表, 列)| format!("{表}[{列}]"))
                            .collect();
                        return Err(分析错误::循环依赖 {
                            环路: 路径.join(" -> "),
                        });
                    }
                    0 => 深搜(后继, 依赖图, 状态表, 路径栈)?,
                    _ => {}
                }
            }
        }
        路径栈.pop();
        状态表.insert(节点.clone(), 2);
        Ok(())
    }

    for 节点 in 依赖图.keys() {
        if 状态表.get(节点).copied().unwrap_or(0) == 0 {
            深搜(节点, 依赖图, &mut 状态表, &mut 路径栈)?;
        }
    }
    Ok(())
}

fn 拓扑排序表(依赖图: &BTreeMap<String, BTreeSet<String>>) -> Result<Vec<String>, 分析错误> {
    let mut 已访问 = HashSet::new();
    let mut 访问中 = HashSet::new();
    let mut 排序结果 = Vec::new();

    fn 访问(
        表名: &str,
        依赖图: &BTreeMap<String, BTreeSet<String>>,
        已访问: &mut HashSet<String>,
        访问中: &mut HashSet<String>,
        排序结果: &mut Vec<String>,
    ) -> Result<(), 分析错误> {
        if 已访问.contains(表名) {
            return Ok(());
        }
        if !访问中.insert(表名.to_string()) {
            return Err(分析错误::循环依赖 {
                环路: format!("表级循环依赖涉及 `{表名}`"),
            });
        }
        if let Some(上游表集) = 依赖图.get(表名) {
            for 上游 in 上游表集 {
                访问(上游, 依赖图, 已访问, 访问中, 排序结果)?;
            }
        }
        访问中.remove(表名);
        已访问.insert(表名.to_string());
        排序结果.push(表名.to_string());
        Ok(())
    }

    for 表名 in 依赖图.keys() {
        访问(表名, 依赖图, &mut 已访问, &mut 访问中, &mut 排序结果)?;
    }
    Ok(排序结果)
}
