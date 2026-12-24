//! 精简电子表格公式词法与语法解析器（支持结构化引用、中文标识符与核心业务函数）。

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum 公式错误 {
    #[error("公式词法错误（位置 {位置}）：{消息}")]
    词法 { 位置: usize, 消息: String },
    #[error("公式语法错误（位置 {位置}）：{消息}")]
    语法 { 位置: usize, 消息: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum 字面量 {
    整数(i64),
    浮点(f64),
    字符串(String),
    布尔(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum 一元运算 {
    取负,
    取反,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum 二元运算 {
    加,
    减,
    乘,
    除,
    拼接,
    等于,
    不等于,
    小于,
    小于等于,
    大于,
    大于等于,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum 表达式 {
    字面量(字面量),
    /// 当前行字段引用：`[@col]`
    当前行列(String),
    /// 更新前原行字段引用：`OLD.col`
    旧行列(String),
    /// 跨表列引用：`Table[col]`
    跨表列 { 表名: String, 列名: String },
    一元 { 运算: 一元运算, 内部: Box<表达式> },
    二元 {
        运算: 二元运算,
        左: Box<表达式>,
        右: Box<表达式>,
    },
    /// 函数调用（函数名统一转大写，如 `XLOOKUP`、`SUMIFS`、`IF`）。
    函数调用 { 函数名: String, 参数列表: Vec<表达式> },
}

#[derive(Debug, Clone, PartialEq)]
enum 词元类型 {
    整数(i64),
    浮点(f64),
    字符串(String),
    布尔(bool),
    标识符(String),
    当前行列(String),
    旧行列(String),
    跨表列 { 表名: String, 列名: String },
    左括号,
    右括号,
    逗号,
    加号,
    减号,
    乘号,
    除号,
    连接号,
    等号,
    不等号,
    小于号,
    小于等于号,
    大于号,
    大于等于号,
    结束,
}

#[derive(Debug, Clone)]
struct 词元 {
    类型: 词元类型,
    位置: usize,
}

fn 是否标识符首字符(字符: char) -> bool {
    字符 == '_' || 字符.is_alphabetic()
}

fn 是否标识符续字符(字符: char) -> bool {
    字符 == '_' || 字符.is_alphanumeric()
}

fn 词法分析(输入: &str) -> Result<Vec<词元>, 公式错误> {
    let 去空白 = 输入.trim();
    let 文本 = 去空白.strip_prefix('=').unwrap_or(去空白);
    let 字节序列 = 文本.as_bytes();
    let mut 索引 = 0;
    let mut 词元列表 = Vec::new();

    while 索引 < 字节序列.len() {
        let 字符 = 文本[索引..].chars().next().unwrap();
        if 字符.is_whitespace() {
            索引 += 字符.len_utf8();
            continue;
        }
        let 起始 = 索引;
        match 字符 {
            '(' => {
                词元列表.push(词元 { 类型: 词元类型::左括号, 位置: 起始 });
                索引 += 1;
            }
            ')' => {
                词元列表.push(词元 { 类型: 词元类型::右括号, 位置: 起始 });
                索引 += 1;
            }
            ',' => {
                词元列表.push(词元 { 类型: 词元类型::逗号, 位置: 起始 });
                索引 += 1;
            }
            '+' => {
                词元列表.push(词元 { 类型: 词元类型::加号, 位置: 起始 });
                索引 += 1;
            }
            '-' => {
                词元列表.push(词元 { 类型: 词元类型::减号, 位置: 起始 });
                索引 += 1;
            }
            '*' => {
                词元列表.push(词元 { 类型: 词元类型::乘号, 位置: 起始 });
                索引 += 1;
            }
            '/' => {
                词元列表.push(词元 { 类型: 词元类型::除号, 位置: 起始 });
                索引 += 1;
            }
            '&' => {
                词元列表.push(词元 { 类型: 词元类型::连接号, 位置: 起始 });
                索引 += 1;
            }
            '=' => {
                词元列表.push(词元 { 类型: 词元类型::等号, 位置: 起始 });
                索引 += 1;
            }
            '<' => {
                if 索引 + 1 < 字节序列.len() && 字节序列[索引 + 1] == b'>' {
                    词元列表.push(词元 { 类型: 词元类型::不等号, 位置: 起始 });
                    索引 += 2;
                } else if 索引 + 1 < 字节序列.len() && 字节序列[索引 + 1] == b'=' {
                    词元列表.push(词元 { 类型: 词元类型::小于等于号, 位置: 起始 });
                    索引 += 2;
                } else {
                    词元列表.push(词元 { 类型: 词元类型::小于号, 位置: 起始 });
                    索引 += 1;
                }
            }
            '>' => {
                if 索引 + 1 < 字节序列.len() && 字节序列[索引 + 1] == b'=' {
                    词元列表.push(词元 { 类型: 词元类型::大于等于号, 位置: 起始 });
                    索引 += 2;
                } else {
                    词元列表.push(词元 { 类型: 词元类型::大于号, 位置: 起始 });
                    索引 += 1;
                }
            }
            '"' => {
                索引 += 1;
                let mut 字符串值 = String::new();
                let mut 已闭合 = false;
                while 索引 < 字节序列.len() {
                    if 字节序列[索引] == b'"' {
                        if 索引 + 1 < 字节序列.len() && 字节序列[索引 + 1] == b'"' {
                            字符串值.push('"');
                            索引 += 2;
                        } else {
                            索引 += 1;
                            已闭合 = true;
                            break;
                        }
                    } else {
                        let 剩余 = &文本[索引..];
                        let 当前字符 = 剩余.chars().next().unwrap();
                        字符串值.push(当前字符);
                        索引 += 当前字符.len_utf8();
                    }
                }
                if !已闭合 {
                    return Err(公式错误::词法 {
                        位置: 起始,
                        消息: "字符串字面量缺少闭合双引号".into(),
                    });
                }
                词元列表.push(词元 { 类型: 词元类型::字符串(字符串值), 位置: 起始 });
            }
            '[' => {
                // [@col]
                let 结束偏移 = 文本[索引..].find(']').ok_or_else(|| 公式错误::词法 {
                    位置: 起始,
                    消息: "缺少闭合的 `]`".into(),
                })?;
                let 内部 = &文本[索引 + 1..索引 + 结束偏移];
                let 列名 = 内部.strip_prefix('@').ok_or_else(|| 公式错误::词法 {
                    位置: 起始,
                    消息: format!("当前行引用必须以 `@` 开头，实际为 `[{内部}]`"),
                })?;
                词元列表.push(词元 {
                    类型: 词元类型::当前行列(列名.trim().to_string()),
                    位置: 起始,
                });
                索引 += 结束偏移 + 1;
            }
            数字字符 if 数字字符.is_ascii_digit() => {
                let mut 含小数点 = false;
                while 索引 < 字节序列.len() {
                    let 字节 = 字节序列[索引];
                    if 字节.is_ascii_digit() {
                        索引 += 1;
                    } else if 字节 == b'.' && !含小数点 {
                        含小数点 = true;
                        索引 += 1;
                    } else {
                        break;
                    }
                }
                let 数字文本 = &文本[起始..索引];
                if 含小数点 {
                    let 值: f64 = 数字文本.parse().map_err(|_| 公式错误::词法 {
                        位置: 起始,
                        消息: format!("无效浮点数 `{数字文本}`"),
                    })?;
                    词元列表.push(词元 { 类型: 词元类型::浮点(值), 位置: 起始 });
                } else {
                    let 值: i64 = 数字文本.parse().map_err(|_| 公式错误::词法 {
                        位置: 起始,
                        消息: format!("无效整数 `{数字文本}`"),
                    })?;
                    词元列表.push(词元 { 类型: 词元类型::整数(值), 位置: 起始 });
                }
            }
            首字符 if 是否标识符首字符(首字符) => {
                while 索引 < 字节序列.len() {
                    let 下一字符 = 文本[索引..].chars().next().unwrap();
                    if 是否标识符续字符(下一字符) {
                        索引 += 下一字符.len_utf8();
                    } else {
                        break;
                    }
                }
                let 标识符文本 = &文本[起始..索引];

                // OLD.col（支持中文列名，如 OLD.状态）
                if 标识符文本.eq_ignore_ascii_case("OLD") && 索引 < 字节序列.len() && 字节序列[索引] == b'.' {
                    索引 += 1;
                    let 列起始 = 索引;
                    while 索引 < 字节序列.len() {
                        let 下一字符 = 文本[索引..].chars().next().unwrap();
                        if 是否标识符续字符(下一字符) {
                            索引 += 下一字符.len_utf8();
                        } else {
                            break;
                        }
                    }
                    let 列名 = &文本[列起始..索引];
                    if 列名.is_empty() {
                        return Err(公式错误::词法 {
                            位置: 列起始,
                            消息: "`OLD.` 后缺少列名".into(),
                        });
                    }
                    词元列表.push(词元 {
                        类型: 词元类型::旧行列(列名.to_string()),
                        位置: 起始,
                    });
                    continue;
                }

                // Table[col]
                if 索引 < 字节序列.len() && 字节序列[索引] == b'[' {
                    let 结束偏移 = 文本[索引..].find(']').ok_or_else(|| 公式错误::词法 {
                        位置: 索引,
                        消息: format!("跨表引用 `{标识符文本}[...]` 缺少闭合 `]`"),
                    })?;
                    let 列名 = 文本[索引 + 1..索引 + 结束偏移].trim();
                    词元列表.push(词元 {
                        类型: 词元类型::跨表列 {
                            表名: 标识符文本.to_string(),
                            列名: 列名.to_string(),
                        },
                        位置: 起始,
                    });
                    索引 += 结束偏移 + 1;
                    continue;
                }

                if 标识符文本.eq_ignore_ascii_case("TRUE") {
                    词元列表.push(词元 { 类型: 词元类型::布尔(true), 位置: 起始 });
                } else if 标识符文本.eq_ignore_ascii_case("FALSE") {
                    词元列表.push(词元 { 类型: 词元类型::布尔(false), 位置: 起始 });
                } else {
                    词元列表.push(词元 {
                        类型: 词元类型::标识符(标识符文本.to_string()),
                        位置: 起始,
                    });
                }
            }
            其他 => {
                return Err(公式错误::词法 {
                    位置: 起始,
                    消息: format!("无法识别的字符 `{其他}`"),
                });
            }
        }
    }

    词元列表.push(词元 { 类型: 词元类型::结束, 位置: 文本.len() });
    Ok(词元列表)
}

struct 语法解析器 {
    词元列表: Vec<词元>,
    当前位置: usize,
}

impl 语法解析器 {
    fn 偷看(&self) -> &词元 {
        &self.词元列表[self.当前位置]
    }

    fn 消耗(&mut self) -> 词元 {
        let 当前词元 = self.词元列表[self.当前位置].clone();
        if self.当前位置 + 1 < self.词元列表.len() {
            self.当前位置 += 1;
        }
        当前词元
    }

    fn 解析表达式(&mut self) -> Result<表达式, 公式错误> {
        self.解析比较()
    }

    fn 解析比较(&mut self) -> Result<表达式, 公式错误> {
        let mut 左表达式 = self.解析拼接()?;
        loop {
            let 运算 = match self.偷看().类型 {
                词元类型::等号 => 二元运算::等于,
                词元类型::不等号 => 二元运算::不等于,
                词元类型::小于号 => 二元运算::小于,
                词元类型::小于等于号 => 二元运算::小于等于,
                词元类型::大于号 => 二元运算::大于,
                词元类型::大于等于号 => 二元运算::大于等于,
                _ => break,
            };
            self.消耗();
            let 右表达式 = self.解析拼接()?;
            左表达式 = 表达式::二元 {
                运算,
                左: Box::new(左表达式),
                右: Box::new(右表达式),
            };
        }
        Ok(左表达式)
    }

    fn 解析拼接(&mut self) -> Result<表达式, 公式错误> {
        let mut 左表达式 = self.解析加减()?;
        while matches!(self.偷看().类型, 词元类型::连接号) {
            self.消耗();
            let 右表达式 = self.解析加减()?;
            左表达式 = 表达式::二元 {
                运算: 二元运算::拼接,
                左: Box::new(左表达式),
                右: Box::new(右表达式),
            };
        }
        Ok(左表达式)
    }

    fn 解析加减(&mut self) -> Result<表达式, 公式错误> {
        let mut 左表达式 = self.解析乘除()?;
        loop {
            let 运算 = match self.偷看().类型 {
                词元类型::加号 => 二元运算::加,
                词元类型::减号 => 二元运算::减,
                _ => break,
            };
            self.消耗();
            let 右表达式 = self.解析乘除()?;
            左表达式 = 表达式::二元 {
                运算,
                左: Box::new(左表达式),
                右: Box::new(右表达式),
            };
        }
        Ok(左表达式)
    }

    fn 解析乘除(&mut self) -> Result<表达式, 公式错误> {
        let mut 左表达式 = self.解析一元()?;
        loop {
            let 运算 = match self.偷看().类型 {
                词元类型::乘号 => 二元运算::乘,
                词元类型::除号 => 二元运算::除,
                _ => break,
            };
            self.消耗();
            let 右表达式 = self.解析一元()?;
            左表达式 = 表达式::二元 {
                运算,
                左: Box::new(左表达式),
                右: Box::new(右表达式),
            };
        }
        Ok(左表达式)
    }

    fn 解析一元(&mut self) -> Result<表达式, 公式错误> {
        if matches!(self.偷看().类型, 词元类型::减号) {
            self.消耗();
            let 内部 = self.解析一元()?;
            return Ok(表达式::一元 {
                运算: 一元运算::取负,
                内部: Box::new(内部),
            });
        }
        self.解析基本项()
    }

    fn 解析基本项(&mut self) -> Result<表达式, 公式错误> {
        let 当前词元 = self.消耗();
        match 当前词元.类型 {
            词元类型::整数(值) => Ok(表达式::字面量(字面量::整数(值))),
            词元类型::浮点(值) => Ok(表达式::字面量(字面量::浮点(值))),
            词元类型::字符串(值) => Ok(表达式::字面量(字面量::字符串(值))),
            词元类型::布尔(值) => Ok(表达式::字面量(字面量::布尔(值))),
            词元类型::当前行列(列名) => Ok(表达式::当前行列(列名)),
            词元类型::旧行列(列名) => Ok(表达式::旧行列(列名)),
            词元类型::跨表列 { 表名, 列名 } => Ok(表达式::跨表列 { 表名, 列名 }),
            词元类型::左括号 => {
                let 内部表达式 = self.解析表达式()?;
                if !matches!(self.偷看().类型, 词元类型::右括号) {
                    return Err(公式错误::语法 {
                        位置: self.偷看().位置,
                        消息: "期望闭合括号 `)`".into(),
                    });
                }
                self.消耗();
                Ok(内部表达式)
            }
            词元类型::标识符(函数名) => {
                if !matches!(self.偷看().类型, 词元类型::左括号) {
                    return Err(公式错误::语法 {
                        位置: 当前词元.位置,
                        消息: format!("未预期的标识符 `{函数名}`，列名请使用 `[@{函数名}]`"),
                    });
                }
                self.消耗(); // '('
                let mut 参数列表 = Vec::new();
                if !matches!(self.偷看().类型, 词元类型::右括号) {
                    loop {
                        参数列表.push(self.解析表达式()?);
                        if matches!(self.偷看().类型, 词元类型::逗号) {
                            self.消耗();
                        } else {
                            break;
                        }
                    }
                }
                if !matches!(self.偷看().类型, 词元类型::右括号) {
                    return Err(公式错误::语法 {
                        位置: self.偷看().位置,
                        消息: format!("函数 `{函数名}` 缺少闭合括号 `)`"),
                    });
                }
                self.消耗(); // ')'
                Ok(表达式::函数调用 {
                    函数名: 函数名.to_ascii_uppercase(),
                    参数列表,
                })
            }
            _ => Err(公式错误::语法 {
                位置: 当前词元.位置,
                消息: "期望表达式或字面量".into(),
            }),
        }
    }
}

/// 解析电子表格公式字符串为 AST。
pub fn 解析公式(输入: &str) -> Result<表达式, 公式错误> {
    let 词元列表 = 词法分析(输入)?;
    let mut 解析器 = 语法解析器 { 词元列表, 当前位置: 0 };
    let 语法树 = 解析器.解析表达式()?;
    if !matches!(解析器.偷看().类型, 词元类型::结束) {
        return Err(公式错误::语法 {
            位置: 解析器.偷看().位置,
            消息: "公式末尾存在多余的词元".into(),
        });
    }
    Ok(语法树)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析基础公式与结构化引用() {
        let 语法树 = 解析公式("=[@qty] * [@unit_price]").unwrap();
        assert_eq!(
            语法树,
            表达式::二元 {
                运算: 二元运算::乘,
                左: Box::new(表达式::当前行列("qty".into())),
                右: Box::new(表达式::当前行列("unit_price".into())),
            }
        );
    }

    #[test]
    fn 解析跨表_sumifs_差值公式() {
        let 公式文本 = r#"=SUMIFS(StockMoves[qty], StockMoves[sku], [@sku], StockMoves[direction], "IN", StockMoves[status], "APPROVED") - SUMIFS(StockMoves[qty], StockMoves[sku], [@sku], StockMoves[direction], "OUT", StockMoves[status], "APPROVED")"#;
        let 语法树 = 解析公式(公式文本).unwrap();
        assert!(matches!(语法树, 表达式::二元 { 运算: 二元运算::减, .. }));
    }

    #[test]
    fn 解析_old_锁定规则() {
        let 语法树 = 解析公式(r#"=OLD.status = "DRAFT""#).unwrap();
        assert_eq!(
            语法树,
            表达式::二元 {
                运算: 二元运算::等于,
                左: Box::new(表达式::旧行列("status".into())),
                右: Box::new(表达式::字面量(字面量::字符串("DRAFT".into()))),
            }
        );
    }

    #[test]
    fn 解析中文表名列名与_old_引用() {
        let 语法树 = 解析公式(
            r#"=XLOOKUP([@商品编码], 商品表[商品编码], 商品表[单价], 0) * [@数量]"#,
        )
        .unwrap();
        assert!(matches!(语法树, 表达式::二元 { 运算: 二元运算::乘, .. }));

        let 锁定 = 解析公式(r#"=OLD.状态 = "草稿""#).unwrap();
        assert_eq!(
            锁定,
            表达式::二元 {
                运算: 二元运算::等于,
                左: Box::new(表达式::旧行列("状态".into())),
                右: Box::new(表达式::字面量(字面量::字符串("草稿".into()))),
            }
        );
    }
}
