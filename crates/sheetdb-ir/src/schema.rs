//! 核心 IR 定义：受管表、列角色、公式模式、校验/锁定规则与源码定位。

use serde::{Deserialize, Serialize};

/// 错误定位信息（用于把编译期或校验错误精准指回表格位置）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLoc {
    pub sheet: String,
    pub target: String,
}

impl std::fmt::Display for SourceLoc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}[{}]", self.sheet, self.target)
    }
}

/// V1 支持的强类型列类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnType {
    String,
    I64,
    U64,
    F64,
    Bool,
}

impl ColumnType {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "string" | "str" | "text" => Some(Self::String),
            "i64" | "int" | "integer" => Some(Self::I64),
            "u64" | "uint" => Some(Self::U64),
            "f64" | "float" | "number" | "decimal" => Some(Self::F64),
            "bool" | "boolean" => Some(Self::Bool),
            _ => None,
        }
    }

    pub fn rust_type(self) -> &'static str {
        match self {
            Self::String => "String",
            Self::I64 => "i64",
            Self::U64 => "u64",
            Self::F64 => "f64",
            Self::Bool => "bool",
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(self, Self::I64 | Self::U64 | Self::F64)
    }
}

/// 列在表中的角色。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnRole {
    /// 普通主键（由调用方指定，如 SKU）。
    Pk,
    /// 自增主键（仅允许 u64，写入时传 0 表示新建）。
    PkAuto,
    /// 普通业务列。
    Col,
}

/// 列的数据写入与计算模式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnMode {
    /// 人工输入字段。
    Input,
    /// 创建时执行一次公式并固化落库，后续上游变更不回溯。
    Snapshot,
    /// 实时响应式公式（本表或上游表变更时同一事务内重算）。
    Reactive,
    /// 增量物化聚合列（如 SUMIFS / COUNTIFS），编译为 O(1) delta 维护。
    IvmSum,
    /// 主键由另一张主表自动同步建档（如 Inventory[sku] 跟随 Products[sku]）。
    KeyFrom {
        source_table: String,
        source_col: String,
    },
}

impl ColumnMode {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if let Some(rest) = s.strip_prefix("key_from:") {
            let (table, col_part) = rest.split_once('[')?;
            let col = col_part.strip_suffix(']')?;
            return Some(Self::KeyFrom {
                source_table: table.trim().to_string(),
                source_col: col.trim().to_string(),
            });
        }
        match s.to_ascii_lowercase().as_str() {
            "input" => Some(Self::Input),
            "snapshot" => Some(Self::Snapshot),
            "reactive" => Some(Self::Reactive),
            "ivm_sum" | "ivm" => Some(Self::IvmSum),
            _ => None,
        }
    }
}

/// 单个列定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnSpec {
    pub name: String,
    pub col_type: ColumnType,
    pub role: ColumnRole,
    pub mode: ColumnMode,
    /// 原始表格公式（如 `=[@qty] * [@unit_price]`），仅公式列有值。
    pub formula: Option<String>,
    /// 备注说明。
    pub note: Option<String>,
}

/// 表级校验或锁定规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSpec {
    pub name: String,
    pub kind: RuleKind,
    pub formula: String,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    /// 写入前强校验，返回 false 时 Reducer 报错回滚。
    Validate,
    /// 更新前锁定检查，返回 false 时禁止修改或删除已有行。
    Lock,
}

/// 单张受管数据表的完整定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSpec {
    pub name: String,
    pub columns: Vec<ColumnSpec>,
    pub rules: Vec<RuleSpec>,
}

impl TableSpec {
    pub fn pk_column(&self) -> Option<&ColumnSpec> {
        self.columns
            .iter()
            .find(|c| matches!(c.role, ColumnRole::Pk | ColumnRole::PkAuto))
    }

    pub fn column(&self, name: &str) -> Option<&ColumnSpec> {
        self.columns.iter().find(|c| c.name == name)
    }
}

/// 整份工作簿编译出的受管 Schema IR。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetDbSchema {
    pub module_name: String,
    pub tables: Vec<TableSpec>,
}

impl SheetDbSchema {
    pub fn table(&self, name: &str) -> Option<&TableSpec> {
        self.tables.iter().find(|t| t.name == name)
    }
}

/// 把任意表名转成合法的 snake_case 标识符（SpacetimeDB accessor）。
pub fn to_snake_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() {
                if prev_lower_or_digit && !out.ends_with('_') {
                    out.push('_');
                }
                out.push(ch.to_ascii_lowercase());
                prev_lower_or_digit = false;
            } else {
                out.push(ch);
                prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
            }
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
            prev_lower_or_digit = false;
        }
    }
    out.trim_matches('_').to_string()
}

/// 把任意表名转成合法的 PascalCase 结构体名。
pub fn to_pascal_case(input: &str) -> String {
    let snake = to_snake_case(input);
    snake
        .split('_')
        .filter(|s| !s.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect()
}
