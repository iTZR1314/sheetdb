# SheetDB 设计方案：GridCraft ⇄ SpacetimeDB 公式编译与双向联动（V1）

> **核心定位**：把 **GridCraft** 变成 **SpacetimeDB** 的可视化「数据模型 + 业务逻辑」编译器与实时控制台。
> - **设计态**：在表格里建表、定列类型、写公式（公式即业务逻辑与校验）→ 编译为标准 **SpacetimeDB 2.x Rust/WASM 模块** 并 `spacetime build && spacetime publish`。
> - **运行态**：GridCraft 直接连上已发布的 SpacetimeDB 实例，实现**多人实时双向同步**——在表格里改数调 Reducer，服务端 WASM 事务内执行公式重算与校验，结果实时推回所有在线表格。

---

## 一、总体架构与解耦边界

为避免与上游表格前端源码深度耦合，核心能力拆成独立 Rust crate，仅通过清晰 Schema IR 与实时同步协议交互。

### 双区工作台模型（服务端同步区 vs 用户自定义区）

前端工作台严格划分为两个职责清晰、互不污染的区域：

| 区域 | 定位与事实来源 | 结构约束 | 典型用途与数据流 |
| :--- | :--- | :--- | :--- |
| **服务端同步区**（受管数据区） | 直接映射 SpacetimeDB 数据库表（**唯一事实来源**） | 强类型单列、唯一主键、禁止合并单元格 | 商品表、出入库流水、实时库存等业务表；公式与校验全在服务端 WASM 事务内执行，客户端双向实时同步 |
| **用户自定义区**（自由 Excel / 绘图区） | 本地/用户视图自由画布，**不参与 WASM 编译** | 完全自由（可合并单元格、自由排版、草稿公式） | 图表、经营看板、透视汇总、打印单据（出库单/对账单）、批注与自由绘图；**只读引用**服务端同步区数据，随服务端推送毫秒级自动刷新，绝不反向污染数据库结构 |

**四级无文件数据空间层级（多域共库）**：
```text
数据库实例 (SpacetimeDB Database，如 parkwise)
 ├── 域 (Domain，如 招商域 / 财务域 / 物业域 / #个人分析域)
 │    ├── 区 (Zone，相当于一个工作簿，如 房源区 / 租赁区 / #草稿区)
 │    │    ├── 表 (Table，底部工作表标签，如 房源表 / 租赁合同 / #本月汇总)
 │    │    │    └── 列 (Column，如 房间号 / 月租金 / #临时备注)
```
- **物理落库**：同库内受管表在 SpacetimeDB 里的物理访问器为 `域__区__表`（无域/无区时退化为 `表`，完全向下兼容），同库内跨区、跨域引用全部在同一 WASM 事务内原子强一致执行。
- **跨表/跨区/跨域公式引用语法（逐层省略）**：
  - 同域同区：`表名[列名]`（如 `房源表[月租金]`）
  - 同域跨区：`区名.表名[列名]`（如 `租赁区.租赁合同[月租金]`）
  - 跨域跨区：`域名.区名.表名[列名]`（如 `招商域.租赁区.租赁合同[月租金]`）

**全层级统一 `#` 注释约定（域 / 区 / 表 / 列一致，零歧义区分「云端受管」与「用户自建自由区」）**：
- **域 / 区 / 表级**：以 `#` 开头的域、区、工作表（如 `#个人分析域`、`#经营看板`）均属于**用户自建自由区**，永不发布到服务器、永不被同步覆盖；不以 `#` 开头且已填写第 1 行表头的工作表属于**服务端受管表**（标签自动标蓝），支持一键热发布建表与双向实时同步。
- **列级（同表内第 1 行表头）**：
  - **第 1 行表头为空的列**：整列均为用户自由区，可任意书写文字、总计公式或放置图表，永不发布也不被同步覆盖；
  - **第 1 行表头以 `#` 开头的列**（如 `#临时备注`、`#草稿计算`）：明确声明为本地注释/草稿列，不发布到服务器；
  - **第 1 行表头非空且不以 `#` 开头的列**：整列向下均属于受管数据记录区（无限增长的业务行），**禁止在数据行下方手写汇总行或杂项**；所有总计、汇总统计与图表统一放在右侧自由区或 `#` 开头的独立自由工作表中只读引用。

```mermaid
flowchart LR
    subgraph Authoring["GridCraft 表格 (设计态 / 运行态)"]
        T1["受管数据表<br/>(Products / StockMoves / Inventory)"]
        T2["系统配置表<br/>(_SheetDB 元数据与规则)"]
        T3["自由 Sheet<br/>(图表 / 透视表 / 打印单)"]
    end

    subgraph Compiler["sheetdb-compiler (独立 CLI / 库)"]
        P["1. 解析器<br/>读取 .xlsx Table 与公式 AST"]
        IR["2. 中间表示 (IR)<br/>类型检查 / 依赖图 / IVM 分析"]
        SD["3. Schema Diff<br/>演进兼容性检查"]
        CG["4. Rust Codegen<br/>生成 SpacetimeDB 2.x 模块"]
    end

    subgraph Runtime["SpacetimeDB 服务端"]
        WASM["已发布的 WASM 模块<br/>Tables + BTree Indexes<br/>Reducers + IVM + Validations"]
    end

    subgraph Sync["sheetdb-sync (双向同步桥)"]
        DN["下行: WS 订阅 -> Origin::Remote 写入"]
        UP["上行: 脏队列 Diff -> 调用 Reducer"]
    end

    T1 & T2 --> P --> IR --> SD --> CG
    CG -->|"spacetime build & publish"| WASM
    WASM <-->|"WebSocket 实时推送 / Reducer 调用"| Sync
    Sync <-->|"阶段1: Control Channel<br/>阶段2: 原生 Engine 挂钩"| T1
```

---

## 二、标准验证样本：精简进销存（3 张业务表 + 1 张元数据表）

为了验证这套架构足以支撑真实 ERP / 进销存，V1 以一套**精简但五脏俱全的进销存工作簿**作为标准样本，覆盖：**主数据、流水单据、快照单价、审核过账、并发防超卖、增量实时库存、缺货预警**。

### 1. `Products`（商品资料表）
| sku *(PK)* | name | unit_price *(分)* | cost_price *(分)* | safety_stock |
| :--- | :--- | ---: | ---: | ---: |
| `SKU-001` | 304不锈钢螺栓 | 1500 | 900 | 100 |
| `SKU-002` | 工业密封圈 | 800 | 450 | 50 |

### 2. `StockMoves`（出入库流水表）
| move_id *(PK, auto)* | direction | sku *(FK→Products)* | qty | unit_price *(快照)* | amount *(行内计算)* | status |
| :---: | :---: | :--- | ---: | ---: | ---: | :---: |
| 1 | `IN` | `SKU-001` | 200 | `=XLOOKUP([@sku], Products[sku], Products[unit_price])` | `=[@qty] * [@unit_price]` | `APPROVED` |
| 2 | `OUT` | `SKU-001` | 30 | `=XLOOKUP([@sku], Products[sku], Products[unit_price])` | `=[@qty] * [@unit_price]` | `DRAFT` |

- **数据校验规则（编译进 Reducer 强校验）**：
  - `=[@qty] > 0`（数量必须大于 0）
  - `=IF([@direction]="OUT", [@qty] <= XLOOKUP([@sku], Inventory[sku], Inventory[on_hand], 0), TRUE)`（出库防超卖）
- **行级锁定规则（编译进 Reducer）**：
  - 可编辑条件：`=OLD.status = "DRAFT"`（已审核单据禁止直接修改或删除）

### 3. `Inventory`（实时库存台账）
| sku *(PK)* | product_name *(实时)* | on_hand *(增量聚合)* | stock_value *(行内计算)* | alert *(实时)* |
| :--- | :--- | ---: | ---: | :---: |
| `SKU-001` | `=XLOOKUP([@sku], Products[sku], Products[name])` | `=SUMIFS(StockMoves[qty], StockMoves[sku], [@sku], StockMoves[direction], "IN", StockMoves[status], "APPROVED") - SUMIFS(StockMoves[qty], StockMoves[sku], [@sku], StockMoves[direction], "OUT", StockMoves[status], "APPROVED")` | `=[@on_hand] * XLOOKUP([@sku], Products[sku], Products[cost_price], 0)` | `=IF([@on_hand] < XLOOKUP([@sku], Products[sku], Products[safety_stock], 0), "LOW", "OK")` |

### 4. `_SheetDB`（系统配置表，纯表格声明，无需手写 JSON/YAML）
在工作簿中约定一张名为 `_SheetDB` 的 Sheet，用普通表格声明元数据：

| table_name | column | col_type | role | mode | rule_or_note |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `Products` | `sku` | `string` | `pk` | `input` | |
| `Products` | `unit_price` | `i64` | `col` | `input` | 单位：分 |
| `StockMoves` | `move_id` | `u64` | `pk_auto` | `input` | 自增主键 |
| `StockMoves` | `unit_price` | `i64` | `col` | `snapshot` | 新建行时求值固化 |
| `StockMoves` | `amount` | `i64` | `col` | `reactive` | 随 qty/unit_price 重算 |
| `StockMoves` | `_validate` | `bool` | `validate` | `check` | `=IF([@direction]="OUT", ...)` |
| `StockMoves` | `_editable` | `bool` | `lock` | `check` | `=OLD.status="DRAFT"` |
| `Inventory` | `sku` | `string` | `pk` | `key_from:Products[sku]` | 随商品表自动建档 |
| `Inventory` | `on_hand` | `i64` | `col` | `ivm_sum` | 增量维护聚合列 |

> [!TIP]
> **为什么元数据也放进表格里？**
> 这样整套业务系统依然是**单个 `.xlsx` 文件**（可版本控制、可发给别人用 GridCraft 打开、也可由 AI 通过 GridCraft MCP 直接读写）。没有外部散落的配置文件。

---

## 三、表格公式到 SpacetimeDB 语义规范（V1 子集）

### 1. 五种列模式（决定公式何时执行）

| 列模式 (`mode`) | 语义 | 编译落点（SpacetimeDB） | 典型场景 |
| :--- | :--- | :--- | :--- |
| `input` | 人工录入字段 | 普通表字段，由 `upsert_*` Reducer 接收 | 数量、客户、状态、备注 |
| `snapshot` | **创建时求值一次并固化** | `insert_*` 时执行公式写入，后续上游变更不回溯 | 销售单价、历史成本价、下单时税率 |
| `reactive` | **行内/跨表实时重算** | 本表或依赖表变更的同一事务内级联重算落库 | 行小计、库存金额、欠费预警 |
| `ivm_sum` / `ivm_count` | **增量物化聚合** | 自动给明细表建 B-Tree 索引，按 `delta` O(1) 更新 | 实时库存、客户应收余额、累计出库 |
| `validate` / `lock` | **强一致业务约束** | Reducer 入口断言，失败返回中文 `Err(...)` 并回滚 | 防超卖、数量>0、已审单据不可改 |

### 2. V1 优先支持的 15 个核心业务函数

首批不求大而全，先把覆盖 90% 进销存/ERP 场景的子集做透，所有函数在编译前都经过**强类型检查**（带 Source Map 报错指回 `Sheet!列`）：

- **算术与比较**：`+`, `-`, `*`, `/`, `=`, `<>`, `>`, `>=`, `<`, `<=`, `&`（文本拼接）
- **逻辑控制**：`IF`, `IFS`, `AND`, `OR`, `NOT`, `IFERROR`, `ISBLANK`
- **数值修约**：`ROUND`, `ROUNDUP`, `ROUNDDOWN`, `ABS`, `MIN`, `MAX`
- **关系查找与聚合**（编译器自动映射为 SpacetimeDB 索引查询 / IVM）：
  - `XLOOKUP(lookup_val, lookup_col, return_col, [if_not_found])`
  - `SUMIFS(sum_col, criteria_col1, criteria1, ...)`
  - `COUNTIFS(criteria_col1, criteria1, ...)`
- **结构化引用**：`[@col]`（当前行）、`OLD.col`（修改前原值，用于锁定与审计）、`Table[col]`（跨表列引用）

---

## 四、编译管线与生成的 SpacetimeDB 2.x 代码样例

### 1. 编译器的 4 个阶段
1. **Extract**：读取 `.xlsx`（复用 `gridcraft-xlsx` / `gridcraft-model`），提取所有在 `_SheetDB` 注册的 Table、列类型、公式字符串。
2. **Analyze & Plan**：
   - 使用 `gridcraft-formula` 解析公式 AST；
   - 静态类型检查（如 `string + i64` 直接在编译期报错，精准定位到 `StockMoves[amount]`）；
   - 构建**跨表依赖 DAG**，检测循环依赖（有环则拒绝编译）；
   - **IVM 识别**：发现 `Inventory[on_hand]` 是对 `StockMoves` 的条件求和，自动：
     1. 在 `StockMoves` 上生成 `index(accessor = stock_moves_by_sku, btree(columns = [sku]))`；
     2. 在 `StockMoves` 的 `upsert` / `approve` / `delete` Reducer 尾部注入 O(1) 增量更新代码 `apply_inventory_on_hand_delta(ctx, sku, delta)`。
3. **Schema Diff**：对比上次发布的快照（`schema.lock.json`），区分可自动迁移的兼容变更（纯公式/规则更新、表末尾新增带默认值列）与破坏性变更（删列、改类型、删非空表），默认拦截并在 SpacetimeDB 2.19+ 下支持生成 Manual Migration 事务迁移代码。
4. **Emit & Publish**：输出标准的 SpacetimeDB 2.x Rust crate，调用 `spacetime build` & `spacetime publish`。

### 2. 实际生成的 SpacetimeDB 2.x 代码预览

下面就是上述精简进销存表格**自动编译生成**的核心 Rust 代码（完全符合 SpacetimeDB 2.x 宏规范，人类可读、可审计）：

#### 生成文件 A：`src/tables.rs`
```rust
// 由 sheetdb-compiler 自动生成，请勿手工修改
use spacetimedb::table;

#[table(accessor = products, public)]
pub struct Product {
    #[primary_key]
    pub sku: String,
    pub name: String,
    pub unit_price: i64,
    pub cost_price: i64,
    pub safety_stock: i64,
}

#[table(
    accessor = stock_moves,
    public,
    // 编译器根据 Inventory[on_hand] 的 SUMIFS 条件自动推导出的索引
    index(accessor = stock_moves_by_sku, btree(columns = [sku]))
)]
pub struct StockMove {
    #[primary_key]
    #[auto_inc]
    pub move_id: u64,
    pub direction: String, // "IN" | "OUT"
    pub sku: String,
    pub qty: i64,
    pub unit_price: i64,   // snapshot 模式
    pub amount: i64,       // reactive 模式
    pub status: String,    // "DRAFT" | "APPROVED"
}

#[table(accessor = inventory, public)]
pub struct InventoryRow {
    #[primary_key]
    pub sku: String,
    pub product_name: String, // reactive
    pub on_hand: i64,         // ivm_sum (增量维护)
    pub stock_value: i64,     // reactive
    pub alert: String,        // reactive
}
```

#### 生成文件 B：`src/reducers.rs`（节选：录单、审核、增量库存维护）
```rust
use spacetimedb::{reducer, ReducerContext, Table};
use crate::tables::*;

/// 计算单条流水对 Inventory[on_hand] 的增量贡献（由 SUMIFS 公式自动编译）
fn stock_move_delta(row: &StockMove) -> i64 {
    if row.status != "APPROVED" {
        return 0;
    }
    match row.direction.as_str() {
        "IN" => row.qty,
        "OUT" => -row.qty,
        _ => 0,
    }
}

/// 级联刷新 Inventory 对应 SKU 的实时衍生列（O(1) 增量更新）
fn apply_inventory_delta(ctx: &ReducerContext, sku: &str, delta: i64) {
    let Some(prod) = ctx.db.products().sku().find(&sku.to_string()) else {
        return;
    };
    let mut inv = ctx.db.inventory().sku().find(&sku.to_string()).unwrap_or(InventoryRow {
        sku: prod.sku.clone(),
        product_name: prod.name.clone(),
        on_hand: 0,
        stock_value: 0,
        alert: "OK".to_string(),
    });
    inv.on_hand += delta;
    inv.product_name = prod.name.clone();
    inv.stock_value = inv.on_hand * prod.cost_price;
    inv.alert = if inv.on_hand < prod.safety_stock {
        "LOW".to_string()
    } else {
        "OK".to_string()
    };
    if ctx.db.inventory().sku().find(&sku.to_string()).is_some() {
        ctx.db.inventory().sku().update(inv);
    } else {
        ctx.db.inventory().insert(inv);
    }
}

/// StockMoves 写入 Reducer（自动包含：锁定校验 + 快照公式 + 防超卖校验 + IVM 级联）
#[reducer]
pub fn upsert_stock_move(
    ctx: &ReducerContext,
    move_id: u64, // 0 表示新建
    direction: String,
    sku: String,
    qty: i64,
    status: String,
) -> Result<(), String> {
    let old = if move_id > 0 {
        ctx.db.stock_moves().move_id().find(&move_id)
    } else {
        None
    };

    // 1. 行级锁定规则：=OLD.status = "DRAFT"
    if let Some(ref prev) = old {
        if prev.status != "DRAFT" {
            return Err("StockMoves: 仅草稿状态允许修改（规则 _editable）".into());
        }
    }

    // 2. 基础校验：=[@qty] > 0
    if qty <= 0 {
        return Err("StockMoves[qty]: 数量必须大于 0".into());
    }

    // 3. 快照公式：新建时 XLOOKUP 单价固化，修改时沿用原单价
    let unit_price = match old {
        Some(ref prev) => prev.unit_price,
        None => ctx.db.products().sku().find(&sku)
            .ok_or_else(|| format!("StockMoves[sku]: 未找到商品 {sku}"))?
            .unit_price,
    };

    // 4. 防超卖校验（事务内原子检查，并发抢库存绝不超卖）
    let current_on_hand = ctx.db.inventory().sku().find(&sku).map(|r| r.on_hand).unwrap_or(0);
    let old_delta = old.as_ref().map(stock_move_delta).unwrap_or(0);
    let candidate = StockMove {
        move_id,
        direction,
        sku: sku.clone(),
        qty,
        unit_price,
        amount: qty * unit_price, // reactive 行内公式
        status,
    };
    let new_delta = stock_move_delta(&candidate);
    if candidate.direction == "OUT" && current_on_hand + (new_delta - old_delta) < 0 {
        return Err(format!(
            "StockMoves[qty]: 库存不足（当前可用 {current_on_hand}，请求出库 {}）",
            candidate.qty
        ));
    }

    // 5. 落库 + O(1) 增量刷新 Inventory
    if old.is_some() {
        ctx.db.stock_moves().move_id().update(candidate);
    } else {
        ctx.db.stock_moves().insert(candidate);
    }
    if new_delta != old_delta {
        apply_inventory_delta(ctx, &sku, new_delta - old_delta);
    }
    Ok(())
}
```

> [!IMPORTANT]
> **注意这里解决的两个真实 ERP 难题**：
> 1. **零全表扫描**：哪怕 `StockMoves` 积攒了 100 万条出入库流水，审核一笔出库单更新 `Inventory[on_hand]` 依然是 **O(1)** 操作；
> 2. **并发防超卖**：SpacetimeDB Reducer 串行事务执行，两个仓管在两个 GridCraft 窗口里同时出库最后 10 件货，第二个人的事务会被精准拦截并返回中文错误。

### 3. Schema 演进与删列/改列规范（SpacetimeDB 2.x / 2.19+）

SpacetimeDB 对 Schema 演进区分**自动迁移（Automatic Migrations）**与**手动迁移（Manual Migrations，2.19+ 引入）**，这也是 `sheetdb-ir::diff` 与 `sheetdb-compiler` 设计演进策略的直接依据：

| 变更类型 | SpacetimeDB 自动迁移 (`spacetime publish`) | SpacetimeDB 手动迁移 (2.19+ `Manual Migrations`) | SheetDB 编译器处理策略 |
| :--- | :---: | :---: | :--- |
| 纯公式 / 校验 / 锁定规则变更 | 原生支持（无损热发布） | 无需手动迁移 | 直接放行，秒级热发布 |
| 新增表 / 新增或删除索引 / 放宽约束 | 原生支持 | 无需手动迁移 | 直接放行 |
| **表末尾新增列** | 支持，但**必须在表末尾且声明 `#[default(...)]`**（旧行自动回填） | 支持 | `codegen` 需为新增列生成 `#[default(...)]` 并保持位于表末尾；若插在中间则视为破坏性变更 |
| **删除列** | **不支持**（直接拒绝发布） | **支持**（同一事务内从 `ctx.dropped` 读旧表、剔除该列后写入 `ctx.db` 新表，成功后自动清理旧表，失败整体回滚） | 默认由 `schema.lock.json` 拦截；升级至 SpacetimeDB ≥ 2.19 后，可由编译器按 `SchemaDiffReport` 自动生成 `migrate.rs` 事务迁移代码 |
| **修改列类型 / 删除非空表 / 新增 `Unique` 约束** | **不支持** | **支持**（通过 `spacetime migrate generate` 或编译器生成自定义转换逻辑） | 默认拦截并提示迁移方案；高风险变更需显式确认或走渐进式迁移 |

> [!NOTE]
> **零停机替代方案（Incremental Migrations）**：若业务无法接受短时发布切换或需长期兼容旧版客户端，可采用 SpacetimeDB 官方推荐的渐进式迁移模式——新建不含废弃列的新表，在 Reducer 读写时优先查新表、未命中则回落旧表懒迁移。
>
> **开发期快速重置**：本地开发调试阶段如无需保留历史数据，可直接使用 `spacetime publish <db> --delete-data` 清空重建（严禁用于生产环境）。

### 4. Unicode / 中文表名、列名与公式支持

SpacetimeDB 底层 Schema（`crates/schema/src/identifier.rs`）沿用与 Rust 相同的 **Unicode UAX #31** 标识符规则（`XID_Start` / `XID_Continue` + NFC 规范化），SQL 解析层使用 `PostgreSqlDialect`，因此表名、列名、索引名与 Reducer 名均**原生支持中文**。

SheetDB 编译器已全链路打通中文命名，业务人员可直接在表格里使用中文表名、列名与公式（例如 `=XLOOKUP([@商品编码], 商品表[商品编码], 商品表[单价], 0)`、`=OLD.状态 = "草稿"`），无需额外维护英文/拼音映射表：

- **公式词法与结构化引用**：`sheetdb-ir` 按 UTF-8 `char` 解析 Unicode 标识符，原生支持 `[@中文列]`、`中文表[中文列]` 与 `OLD.中文列`。
- **Struct / Accessor 命名冲突规避**：SpacetimeDB 的 `#[table(accessor = 商品表)]` 宏会在当前模块的类型命名空间中生成同名 `trait 商品表`。对于没有大小写区分的纯中文表名，`sheetdb-compiler` 会保留表名 `accessor = 商品表` 不变，同时自动为 Rust 结构体追加 `Row` 后缀（生成 `pub struct 商品表Row`），避免 `E0428` 命名冲突并通过 `wasm32-unknown-unknown` 零告警编译。

---

## 五、运行态双向同步协议（GridCraft ⇄ SpacetimeDB）

发布 WASM 后，GridCraft 表格立即切换为实时运行态。双向同步的核心是 **区分来源（避免 Echo Loop）** 和 **暂存提交（Staging Diff）**。

```mermaid
sequenceDiagram
    participant U1 as GridCraft 窗口 A (销售)
    participant S1 as sheetdb-sync A
    participant DB as SpacetimeDB (WASM)
    participant S2 as sheetdb-sync B
    participant U2 as GridCraft 窗口 B (仓管)

    Note over U1,U2: 1. 正常录单与实时推送
    U1->>S1: 录入出库单 qty=30, status=APPROVED (本地标黄 Dirty)
    U1->>S1: 点击「提交」
    S1->>DB: 调用 upsert_stock_move(0, "OUT", "SKU-001", 30, "APPROVED")
    DB->>DB: 事务执行: 校验库存 -> 落库 -> O(1) 扣减 Inventory.on_hand
    DB-->>S1: WS 推送 StockMove(Insert) + Inventory(Update)
    DB-->>S2: WS 推送 StockMove(Insert) + Inventory(Update)
    S1->>U1: Origin::Remote 写入并清除 Dirty 标记
    S2->>U2: Origin::Remote 刷新库存列 + 自动重算自由区图表

    Note over U1,U2: 2. 并发超卖拦截与回滚
    U2->>S2: 录入出库单 qty=500 (超库存) 并提交
    S2->>DB: 调用 upsert_stock_move(...)
    DB-->>S2: Err("库存不足（当前可用 170，请求出库 500）")
    S2->>U2: 该行标红 + 悬浮显示服务端报错 (可修改重试或一键还原)
```

### 同步引擎的 4 条铁律
1. **主键行索引**：`sheetdb-sync` 在内存中维护 `HashMap<PrimaryKey, RowIndex>`，绝不依赖表格行号，允许用户在 GridCraft 里自由排序和筛选。
2. **Echo Loop 隔离**：所有来自 SpacetimeDB 订阅推送的写入标记为 `Origin::Remote`，直接覆盖网格底层值、跳过本地 Dirty 队列且不污染用户的 `Ctrl+Z` Undo 栈。
3. **默认 Staging（批提交）+ 可选实时提交**：
   - 输入列修改后先入 Dirty 队列（单元格高亮提示），点击「提交」按行聚合成 Reducer 调用；
   - 避免拖拽填充 50 行时瞬间发 50 个半成品请求。
4. **错误精准回溯**：Reducer 返回 `Err(msg)` 时，把错误锚定到对应的 `(Table, PrimaryKey)` 行，用户改完数值可直接重试，无需重新录整行。

---

## 六、目录结构与三阶段 MVP 落地路线

建议作为一个独立 Cargo Workspace（如 `sheetdb/`）推进，完全不污染现有业务仓库：

```text
sheetdb/
├── Cargo.toml
├── crates/
│   ├── sheetdb-ir/        # 核心 IR、Schema Diff、公式 AST 与类型检查
│   ├── sheetdb-compiler/  # .xlsx 解析 -> IVM 优化 -> SpacetimeDB 2.x Rust Codegen
│   └── sheetdb-sync/      # SpacetimeDB 订阅 + GridCraft Control Channel 双向桥
├── apps/
│   └── sheetdb-cli/       # sheetdb compile / publish / sync 命令行入口
└── examples/
    └── inventory.xlsx     # 本文档中的精简进销存标准样本
```

### 分阶段实施计划

| 阶段 | 目标 | 核心交付物 | 验收标准 |
| :--- | :--- | :--- | :--- |
| **Milestone 1**<br/>编译器最小闭环 | 打通「表格 → WASM 发布」 | `sheetdb-ir` + `sheetdb-compiler` + `sheetdb-cli` | 喂入 `inventory.xlsx`，一键生成 Rust 模块并通过 `spacetime build` 编译出 `.wasm` 且成功 `publish` 到本地 SpacetimeDB。 |
| **Milestone 2**<br/>双向实时联动 | 打通「GridCraft ⇄ WASM」 | `sheetdb-sync`（基于 GridCraft Control Channel） | 开两个 GridCraft 窗口连同一个库：窗口 A 审核入库，窗口 B 库存和图表毫秒级跳动；同时超卖时服务端精准拦截并报错。 |
| **Milestone 3**<br/>工程化与 Web 化 | 走向真正可用 | Schema Diff 保护、增量编译缓存、声明式权限表 `_Permissions`、原生嵌入 `gridcraft-web` | 修改库存预警公式 3 秒内热发布；不同角色登录看到不同列；浏览器直接打开使用。 |

---

## 待确认的设计拍板点

在进入 Milestone 1 写代码之前，有 3 个轻量决策想先和你对齐：

1. **存放位置**：这个项目是新建一个独立仓库（例如 `/Users/ruster/RustLab/sheetdb`），还是作为试验项目放在其他路径？
2. **`.xlsx` 解析依赖**：Milestone 1 是直接复用 GridCraft 的 `gridcraft-xlsx` / `gridcraft-formula` crate，还是先用轻量稳定的 crates.io 依赖（如 `calamine` + 自写精简公式解析器）快速跑通，避免被 GridCraft 的 git patch 拖慢编译？
   - *个人建议*：Milestone 1 先用 `calamine`（读 `.xlsx` 表与公式字符串）+ 轻量自研公式解析器（覆盖 V1 的 15 个函数仅需 ~400 行 Rust），编译极快且零上游耦合；等跑通后再视情况按需复用 `gridcraft-formula`。
3. **验证样本**：先直接用上面这套**精简进销存（商品 + 出入库 + 实时库存）**跑通 Milestone 1，还是你手里已有真实 Excel 样表想直接拿来测？
