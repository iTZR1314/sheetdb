//! GridCraft ⇄ SpacetimeDB 双向同步状态机骨架（Milestone 2 核心底座）。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// 单元格变更来源，用于严格防止 Echo Loop（回环死循环）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeOrigin {
    /// 来自本地用户在 GridCraft 里的编辑，需要进入 Dirty 队列等待提交。
    Local,
    /// 来自 SpacetimeDB WebSocket 推送，直接写入网格且跳过 Dirty 队列与 Undo 栈。
    Remote,
}

/// 待提交的脏单元格记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtyCell {
    pub table: String,
    pub pk: String,
    pub column: String,
    pub new_value_json: String,
}

/// 单张绑定表的运行时同步索引与脏队列。
#[derive(Debug, Default)]
pub struct BoundTableState {
    pub table_name: String,
    /// 主键到当前表格行号的映射（免疫用户在表格里排序/筛选）。
    pub pk_to_row: HashMap<String, u32>,
    /// 待提交的本地脏修改：`(pk, column) -> DirtyCell`。
    pub dirty_cells: HashMap<(String, String), DirtyCell>,
    /// 服务端 Reducer 拒绝后锚定到主键行的报错信息。
    pub row_errors: HashMap<String, String>,
}

impl BoundTableState {
    pub fn new(table_name: impl Into<String>) -> Self {
        Self {
            table_name: table_name.into(),
            ..Default::default()
        }
    }

    pub fn record_edit(
        &mut self,
        origin: ChangeOrigin,
        pk: String,
        column: String,
        new_value_json: String,
    ) {
        if origin == ChangeOrigin::Remote {
            self.dirty_cells.remove(&(pk.clone(), column));
            self.row_errors.remove(&pk);
            return;
        }
        self.dirty_cells.insert(
            (pk.clone(), column.clone()),
            DirtyCell {
                table: self.table_name.clone(),
                pk,
                column,
                new_value_json,
            },
        );
    }

    pub fn pending_count(&self) -> usize {
        self.dirty_cells.len()
    }
}
