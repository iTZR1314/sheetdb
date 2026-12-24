//! Schema 演进兼容性检查：对比新旧 Schema，防止 SpacetimeDB 不兼容升级。

use serde::{Deserialize, Serialize};

use crate::schema::{列定义, 列类型, 工作簿架构, 表定义};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum 架构变更 {
    新增表 { 表名: String },
    删除表 { 表名: String },
    新增列 { 表名: String, 列名: String, 位于末尾: bool },
    删除列 { 表名: String, 列名: String },
    列类型变更 {
        表名: String,
        列名: String,
        旧类型: 列类型,
        新类型: 列类型,
    },
    公式或规则变更 { 表名: String, 说明: String },
}

impl 架构变更 {
    /// 若该变更属于破坏性变更，返回对应的中文提示说明。
    pub fn 破坏性说明(&self) -> Option<String> {
        match self {
            Self::删除表 { 表名 } => Some(format!(
                "删除了已存在的表 `{表名}`（SpacetimeDB 自动迁移不支持直接删非空表）"
            )),
            Self::删除列 { 表名, 列名 } => Some(format!(
                "删除了列 `{表名}[{列名}]`（请改用逻辑隐藏，或在 SpacetimeDB 2.19+ 通过 Manual Migration 搬迁）"
            )),
            Self::列类型变更 { 表名, 列名, 旧类型, 新类型 } => Some(format!(
                "修改了列 `{表名}[{列名}]` 的类型：{旧类型:?} -> {新类型:?}"
            )),
            Self::新增列 { 表名, 列名, 位于末尾: false } => Some(format!(
                "新增列 `{表名}[{列名}]` 未放在表末尾（SpacetimeDB 自动迁移要求新增列必须追加在末尾）"
            )),
            Self::新增表 { .. }
            | Self::新增列 { 位于末尾: true, .. }
            | Self::公式或规则变更 { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct 架构差异报告 {
    pub 变更列表: Vec<架构变更>,
    pub 破坏性列表: Vec<String>,
}

impl 架构差异报告 {
    pub fn 是否破坏性(&self) -> bool {
        !self.破坏性列表.is_empty()
    }
}

/// 对比上次发布的 `旧架构` 与本次待发布的 `新架构`。
pub fn 对比架构(旧架构: &工作簿架构, 新架构: &工作簿架构) -> 架构差异报告 {
    let 旧表变更 = 旧架构.表列表.iter().flat_map(|旧表| match 新架构.查找表(&旧表.表名) {
        None => vec![架构变更::删除表 { 表名: 旧表.表名.clone() }],
        Some(新表) => 对比单表(旧表, 新表),
    });

    let 新增表变更 = 新架构
        .表列表
        .iter()
        .filter(|新表| 旧架构.查找表(&新表.表名).is_none())
        .map(|新表| 架构变更::新增表 { 表名: 新表.表名.clone() });

    let 变更列表: Vec<架构变更> = 旧表变更.chain(新增表变更).collect();
    let 破坏性列表 = 变更列表.iter().filter_map(架构变更::破坏性说明).collect();

    架构差异报告 { 变更列表, 破坏性列表 }
}

fn 对比单表(旧表: &表定义, 新表: &表定义) -> Vec<架构变更> {
    let 旧列变更 = 旧表
        .列列表
        .iter()
        .filter_map(|旧列| 对比单列(&旧表.表名, 旧列, 新表.查找列(&旧列.列名)));

    let 末旧列位置 = 新表
        .列列表
        .iter()
        .enumerate()
        .filter(|(_, 列)| 旧表.查找列(&列.列名).is_some())
        .map(|(位置, _)| 位置)
        .max();

    let 新增列变更 = 新表
        .列列表
        .iter()
        .enumerate()
        .filter(|(_, 新列)| 旧表.查找列(&新列.列名).is_none())
        .map(|(位置, 新列)| 架构变更::新增列 {
            表名: 新表.表名.clone(),
            列名: 新列.列名.clone(),
            位于末尾: 末旧列位置.is_none_or(|末位| 位置 > 末位),
        });

    let 规则变更 = (旧表.规则列表 != 新表.规则列表).then(|| 架构变更::公式或规则变更 {
        表名: 新表.表名.clone(),
        说明: "校验/锁定规则变更（可无损热发布）".into(),
    });

    旧列变更.chain(新增列变更).chain(规则变更).collect()
}

fn 对比单列(表名: &str, 旧列: &列定义, 新列: Option<&列定义>) -> Option<架构变更> {
    match 新列 {
        None => Some(架构变更::删除列 {
            表名: 表名.to_string(),
            列名: 旧列.列名.clone(),
        }),
        Some(新列) if 旧列.类型 != 新列.类型 => Some(架构变更::列类型变更 {
            表名: 表名.to_string(),
            列名: 旧列.列名.clone(),
            旧类型: 旧列.类型,
            新类型: 新列.类型,
        }),
        Some(新列) if 旧列.公式 != 新列.公式 || 旧列.模式 != 新列.模式 => {
            Some(架构变更::公式或规则变更 {
                表名: 表名.to_string(),
                说明: format!("列 `{}` 公式或模式变更（可无损热发布）", 旧列.列名),
            })
        }
        Some(_) => None,
    }
}
