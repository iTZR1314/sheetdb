//! GridCraft ⇄ SpacetimeDB 实时双向同步引擎（Milestone 2 核心底座）。

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

pub mod bridge;
pub mod gridcraft;
pub mod spacetimedb;

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

pub use bridge::{
    从表头与公式构建新表, 从表头与公式演进单表, 从表头演进单表, 同步事件, 同步桥, 构造写入参数,
    是用户自建自由表, 规范化第二行公式,
};
pub use gridcraft::{GridCraft客户端, 列索引转字母, 表格传输通道, 解析控制令牌};
pub use spacetimedb::{Spacetime客户端, json值转单元格文本, 百分号编码, 表快照};

/// 单元格变更来源，用于严格防止 Echo Loop（回环死循环）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum 变更来源 {
    /// 来自本地用户在 GridCraft 里的编辑，需要进入脏队列等待提交。
    本地,
    /// 来自 SpacetimeDB WebSocket/HTTP 推送，直接写入网格且跳过脏队列与撤销栈。
    远端,
}

/// 待提交的脏单元格记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct 脏单元格 {
    pub 表名: String,
    pub 主键值: String,
    pub 列名: String,
    pub 新值JSON: String,
}

/// 单张绑定表的运行时同步索引与脏队列。
#[derive(Debug, Default)]
pub struct 绑定表状态 {
    pub 表名: String,
    /// 主键到当前表格行号的映射（免疫用户在表格里排序/筛选）。
    pub 主键到行号: HashMap<String, u32>,
    /// 待提交的本地脏修改：`(主键值, 列名) -> 脏单元格`。
    pub 脏单元格表: HashMap<(String, String), 脏单元格>,
    /// 服务端 Reducer 拒绝后锚定到主键行的报错信息。
    pub 行级错误: HashMap<String, String>,
}

impl 绑定表状态 {
    pub fn 新建(表名: impl Into<String>) -> Self {
        Self {
            表名: 表名.into(),
            ..Default::default()
        }
    }

    pub fn 记录编辑(
        &mut self,
        来源: 变更来源,
        主键值: String,
        列名: String,
        新值JSON: String,
    ) {
        if 来源 == 变更来源::远端 {
            self.脏单元格表.remove(&(主键值.clone(), 列名));
            self.行级错误.remove(&主键值);
            return;
        }
        self.脏单元格表.insert(
            (主键值.clone(), 列名.clone()),
            脏单元格 {
                表名: self.表名.clone(),
                主键值,
                列名,
                新值JSON,
            },
        );
    }

    pub fn 待提交数量(&self) -> usize {
        self.脏单元格表.len()
    }
}
