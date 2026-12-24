//! 核心 IR 定义：受管表、列角色、公式模式、校验/锁定规则与源码定位。

use serde::{Deserialize, Serialize};

/// 错误定位信息（用于把编译期或校验错误精准指回表格位置）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct 源码位置 {
    pub 工作表: String,
    pub 目标: String,
}

impl std::fmt::Display for 源码位置 {
    fn fmt(&self, 格式化器: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(格式化器, "{}[{}]", self.工作表, self.目标)
    }
}

/// V1 支持的强类型列类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum 列类型 {
    字符串,
    整数64,
    无符号64,
    浮点64,
    布尔,
}

impl 列类型 {
    pub fn 解析(原始文本: &str) -> Option<Self> {
        match 原始文本.trim().to_ascii_lowercase().as_str() {
            "string" | "str" | "text" | "字符串" => Some(Self::字符串),
            "i64" | "int" | "integer" | "整数" => Some(Self::整数64),
            "u64" | "uint" | "无符号整数" => Some(Self::无符号64),
            "f64" | "float" | "number" | "decimal" | "浮点" => Some(Self::浮点64),
            "bool" | "boolean" | "布尔" => Some(Self::布尔),
            _ => None,
        }
    }

    pub fn rust类型名(self) -> &'static str {
        match self {
            Self::字符串 => "String",
            Self::整数64 => "i64",
            Self::无符号64 => "u64",
            Self::浮点64 => "f64",
            Self::布尔 => "bool",
        }
    }

    pub fn 是否数值(self) -> bool {
        matches!(self, Self::整数64 | Self::无符号64 | Self::浮点64)
    }
}

/// 列在表中的角色。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum 列角色 {
    /// 普通主键（由调用方指定，如商品编码）。
    主键,
    /// 自增主键（仅允许 u64，写入时传 0 表示新建）。
    自增主键,
    /// 普通业务列。
    普通列,
}

/// 列的数据写入与计算模式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum 列模式 {
    /// 人工输入字段。
    输入,
    /// 创建时执行一次公式并固化落库，后续上游变更不回溯。
    快照,
    /// 实时响应式公式（本表或上游表变更时同一事务内重算）。
    响应式,
    /// 增量物化聚合列（如 SUMIFS / COUNTIFS），编译为 O(1) 增量维护。
    增量聚合,
    /// 主键由另一张主表自动同步建档（如 Inventory[sku] 跟随 Products[sku]）。
    跟随主键 {
        源表名: String,
        源列名: String,
    },
}

impl 列模式 {
    pub fn 解析(原始文本: &str) -> Option<Self> {
        let 文本 = 原始文本.trim();
        if let Some(剩余) = 文本.strip_prefix("key_from:") {
            let (表名, 列部分) = 剩余.split_once('[')?;
            let 列名 = 列部分.strip_suffix(']')?;
            return Some(Self::跟随主键 {
                源表名: 表名.trim().to_string(),
                源列名: 列名.trim().to_string(),
            });
        }
        match 文本.to_ascii_lowercase().as_str() {
            "input" | "输入" => Some(Self::输入),
            "snapshot" | "快照" => Some(Self::快照),
            "reactive" | "响应式" => Some(Self::响应式),
            "ivm_sum" | "ivm_avg" | "ivm_min" | "ivm_max" | "ivm" | "增量聚合" => {
                Some(Self::增量聚合)
            }
            _ => None,
        }
    }
}

/// 单个列定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct 列定义 {
    pub 列名: String,
    pub 类型: 列类型,
    pub 角色: 列角色,
    pub 模式: 列模式,
    /// 原始表格公式（如 `=[@qty] * [@unit_price]`），仅公式列有值。
    pub 公式: Option<String>,
    /// 备注说明。
    pub 备注: Option<String>,
}

/// 表级校验或锁定规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct 规则定义 {
    pub 规则名: String,
    pub 类别: 规则类别,
    pub 公式: String,
    pub 提示消息: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum 规则类别 {
    /// 写入前强校验，返回 false 时 Reducer 报错回滚。
    校验,
    /// 更新前锁定检查，返回 false 时禁止修改或删除已有行。
    锁定,
}

/// 单张受管数据表的完整定义（支持 `域 → 区 → 表` 多级无文件命名空间，无域/区时向下兼容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct 表定义 {
    /// 所属业务域（如 `招商域`、`财务域`）；`None` 表示默认域。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub 域: Option<String>,
    /// 所属业务区/工作簿（如 `房源区`、`租赁区`）；`None` 表示默认区。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub 区: Option<String>,
    pub 表名: String,
    pub 列列表: Vec<列定义>,
    pub 规则列表: Vec<规则定义>,
}

impl 表定义 {
    pub fn 所属域(&self) -> &str {
        self.域.as_deref().unwrap_or("默认域")
    }

    pub fn 所属区(&self) -> &str {
        self.区.as_deref().unwrap_or("默认区")
    }

    /// 完整逻辑路径：`域.区.表` / `区.表` / `表`（用于公式解析与展示）。
    pub fn 完整路径(&self) -> String {
        match (self.域.as_deref(), self.区.as_deref()) {
            (Some(域), Some(区)) => format!("{域}.{区}.{}", self.表名),
            (None, Some(区)) => format!("{区}.{}", self.表名),
            (Some(域), None) => format!("{域}.{}", self.表名),
            (None, None) => self.表名.clone(),
        }
    }

    /// SpacetimeDB 物理访问器原名：`域__区__表` / `区__表` / `表`（无域无区时完全兼容旧库）。
    pub fn 物理表名(&self) -> String {
        match (self.域.as_deref(), self.区.as_deref()) {
            (Some(域), Some(区)) => format!("{域}__{区}__{}", self.表名),
            (None, Some(区)) => format!("{区}__{}", self.表名),
            (Some(域), None) => format!("{域}__{}", self.表名),
            (None, None) => self.表名.clone(),
        }
    }

    pub fn 主键列(&self) -> Option<&列定义> {
        self.列列表
            .iter()
            .find(|列| matches!(列.角色, 列角色::主键 | 列角色::自增主键))
    }

    pub fn 查找列(&self, 列名: &str) -> Option<&列定义> {
        self.列列表.iter().find(|列| 列.列名 == 列名)
    }
}

/// 整份工作簿/数据库实例编译出的受管 Schema IR。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct 工作簿架构 {
    pub 模块名: String,
    pub 表列表: Vec<表定义>,
}

impl 工作簿架构 {
    /// 按完整路径、物理表名或短表名查找表定义。
    pub fn 查找表(&self, 标识: &str) -> Option<&表定义> {
        self.表列表
            .iter()
            .find(|表| 表.完整路径() == 标识 || 表.物理表名() == 标识)
            .or_else(|| self.表列表.iter().find(|表| 表.表名 == 标识))
    }

    /// 在 `当前表` 的上下文中解析逐层省略的表引用：
    /// - `表名`：优先匹配同域同区，再退化到全库匹配；
    /// - `区名.表名`：优先匹配同域指定区，再退化到全库匹配；
    /// - `域名.区名.表名`：精确匹配域、区、表。
    pub fn 按上下文解析表(&self, 当前表: &表定义, 原始引用: &str) -> Option<&表定义> {
        let 段落: Vec<&str> = 原始引用.split('.').map(str::trim).collect();
        match 段落.as_slice() {
            [表名] => self
                .表列表
                .iter()
                .find(|表| 表.域 == 当前表.域 && 表.区 == 当前表.区 && 表.表名 == *表名)
                .or_else(|| self.表列表.iter().find(|表| 表.表名 == *表名)),
            [区名, 表名] => self
                .表列表
                .iter()
                .find(|表| {
                    表.域 == 当前表.域 && 表.区.as_deref() == Some(*区名) && 表.表名 == *表名
                })
                .or_else(|| {
                    self.表列表
                        .iter()
                        .find(|表| 表.区.as_deref() == Some(*区名) && 表.表名 == *表名)
                }),
            [域名, 区名, 表名] => self.表列表.iter().find(|表| {
                表.域.as_deref() == Some(*域名)
                    && 表.区.as_deref() == Some(*区名)
                    && 表.表名 == *表名
            }),
            _ => self.查找表(原始引用),
        }
    }

    /// 返回按出现顺序去重的「域 → 区列表」树，供桌面端左侧导航栏展示。
    pub fn 域区树(&self) -> Vec<(String, Vec<String>)> {
        let mut 结果: Vec<(String, Vec<String>)> = Vec::new();
        for 表 in &self.表列表 {
            let 域名 = 表.所属域().to_string();
            let 区名 = 表.所属区().to_string();
            if let Some((_, 区列表)) = 结果.iter_mut().find(|(d, _)| d == &域名) {
                if !区列表.contains(&区名) {
                    区列表.push(区名);
                }
            } else {
                结果.push((域名, vec![区名]));
            }
        }
        结果
    }
}

/// 把任意表名转成合法的 snake_case 标识符（SpacetimeDB accessor，支持 Unicode/中文）。
pub fn 转蛇形命名(输入: &str) -> String {
    let mut 结果 = String::with_capacity(输入.len() + 4);
    let mut 前一字符为小写或数字 = false;
    for 字符 in 输入.chars() {
        if 字符.is_ascii_uppercase() {
            if 前一字符为小写或数字 && !结果.ends_with('_') {
                结果.push('_');
            }
            结果.push(字符.to_ascii_lowercase());
            前一字符为小写或数字 = false;
        } else if 字符.is_alphanumeric() {
            结果.push(字符);
            前一字符为小写或数字 = 字符.is_ascii_lowercase() || 字符.is_ascii_digit() || !字符.is_ascii();
        } else if !结果.is_empty() && !结果.ends_with('_') {
            结果.push('_');
            前一字符为小写或数字 = false;
        }
    }
    结果.trim_matches('_').to_string()
}

/// 把任意表名转成合法的 PascalCase 结构体名（支持 Unicode/中文）。
pub fn 转大驼峰命名(输入: &str) -> String {
    let 蛇形 = 转蛇形命名(输入);
    蛇形.split('_')
        .filter(|片段| !片段.is_empty())
        .map(|片段| {
            let mut 字符集 = 片段.chars();
            match 字符集.next() {
                Some(首字符) => format!("{}{}", 首字符.to_ascii_uppercase(), 字符集.as_str()),
                None => String::new(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 标识符转换支持中英文与混合命名() {
        assert_eq!(转蛇形命名("StockMoves"), "stock_moves");
        assert_eq!(转大驼峰命名("StockMoves"), "StockMoves");
        assert_eq!(转蛇形命名("商品表"), "商品表");
        assert_eq!(转大驼峰命名("商品表"), "商品表");
        assert_eq!(转蛇形命名("出入库流水"), "出入库流水");
        assert_eq!(转蛇形命名("商品Price"), "商品_price");
        assert_eq!(转大驼峰命名("商品Price"), "商品Price");
    }
}
