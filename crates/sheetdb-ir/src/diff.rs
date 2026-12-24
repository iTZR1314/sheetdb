//! Schema 演进兼容性检查：对比新旧 Schema，防止 SpacetimeDB 不兼容升级。

use serde::{Deserialize, Serialize};

use crate::schema::{列类型, 工作簿架构};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum 架构变更 {
    新增表 { 表名: String },
    删除表 { 表名: String },
    新增列 { 表名: String, 列名: String },
    删除列 { 表名: String, 列名: String },
    列类型变更 {
        表名: String,
        列名: String,
        旧类型: 列类型,
        新类型: 列类型,
    },
    公式或规则变更 { 表名: String, 说明: String },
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
    let mut 报告 = 架构差异报告::default();

    for 旧表 in &旧架构.表列表 {
        let Some(新表) = 新架构.查找表(&旧表.表名) else {
            报告.变更列表.push(架构变更::删除表 {
                表名: 旧表.表名.clone(),
            });
            报告.破坏性列表.push(format!(
                "删除了已存在的表 `{}`（SpacetimeDB 自动迁移不支持直接删非空表）",
                旧表.表名
            ));
            continue;
        };

        for 旧列 in &旧表.列列表 {
            match 新表.查找列(&旧列.列名) {
                None => {
                    报告.变更列表.push(架构变更::删除列 {
                        表名: 旧表.表名.clone(),
                        列名: 旧列.列名.clone(),
                    });
                    报告.破坏性列表.push(format!(
                        "删除了列 `{}[{}]`（请改用逻辑隐藏，或在 SpacetimeDB 2.19+ 通过 Manual Migration 搬迁）",
                        旧表.表名, 旧列.列名
                    ));
                }
                Some(新列) => {
                    if 旧列.类型 != 新列.类型 {
                        报告.变更列表.push(架构变更::列类型变更 {
                            表名: 旧表.表名.clone(),
                            列名: 旧列.列名.clone(),
                            旧类型: 旧列.类型,
                            新类型: 新列.类型,
                        });
                        报告.破坏性列表.push(format!(
                            "修改了列 `{}[{}]` 的类型：{:?} -> {:?}",
                            旧表.表名, 旧列.列名, 旧列.类型, 新列.类型
                        ));
                    } else if 旧列.公式 != 新列.公式 || 旧列.模式 != 新列.模式 {
                        报告.变更列表.push(架构变更::公式或规则变更 {
                            表名: 旧表.表名.clone(),
                            说明: format!("列 `{}` 公式或模式变更（可无损热发布）", 旧列.列名),
                        });
                    }
                }
            }
        }

        for 新列 in &新表.列列表 {
            if 旧表.查找列(&新列.列名).is_none() {
                报告.变更列表.push(架构变更::新增列 {
                    表名: 新表.表名.clone(),
                    列名: 新列.列名.clone(),
                });
            }
        }

        if 旧表.规则列表 != 新表.规则列表 {
            报告.变更列表.push(架构变更::公式或规则变更 {
                表名: 新表.表名.clone(),
                说明: "校验/锁定规则变更（可无损热发布）".into(),
            });
        }
    }

    for 新表 in &新架构.表列表 {
        if 旧架构.查找表(&新表.表名).is_none() {
            报告.变更列表.push(架构变更::新增表 {
                表名: 新表.表名.clone(),
            });
        }
    }

    报告
}
