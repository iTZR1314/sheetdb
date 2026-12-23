# SheetDB

> **把电子表格（GridCraft / Excel）变成 SpacetimeDB 2.x 的可视化「业务逻辑编译器」与实时控制台。**  
> **公式即业务逻辑，表格即数据库，抽象代数保证增量计算零漂移。**

---

## 一、这是什么？（What）

**SheetDB** 是一个纯 Rust 构建的**电子表格 → SpacetimeDB 2.x WASM 编译器与双向实时同步引擎**：

1. **设计态（表格 → 服务端 WASM）**：直接在 [GridCraft](https://github.com/storytold/gridcraft)（或任意 Excel）中建表、定义列类型、编写标准公式（`XLOOKUP`、`SUMIFS`、`IF`、数据校验与行级锁定）→ `sheetdb build` 将其静态类型检查、依赖分析、增量物化优化后，编译生成标准 **SpacetimeDB 2.x Rust/WASM 模块** 并发布运行。
2. **运行态（WASM ⇄ 表格实时双向联动）**：发布后，GridCraft 表格直接连上该 SpacetimeDB 实例——所有人在表格里实时录单、改数，写入通过强类型 Reducer 在服务端原子执行，公式与校验在 WASM 事务内瞬间重算，结果毫秒级推回所有在线窗口与图表。
3. **数学底座（抽象代数）**：以 `sheetdb-algebra`（交换群、直积群、幺半群、半环、Z-Set 自由交换群与离散微积分）作为编译器的增量物化（IVM）理论引擎，将全表扫公式自动降维为 **O(1)** 增量维护。

---

## 二、为什么要做？（Why）

现实中，大量中小企业的进销存、仓库台账、成本核算、财务对账，最初都是业务/财务人员在 Excel 里跑通的。但一旦要进入真实生产，就会撞上两堵墙：

1. **纯 Excel 扛不住生产环境**：
   - **不能多人并发**：文件传来传去，版本冲突、覆盖丢数；
   - **性能断崖**：几千行 `SUMIFS`/`VLOOKUP` 一改就卡死；
   - **无防呆与权限**：手滑删掉公式、强行录出负库存、所有人都能看见进货成本价。
2. **传统“Excel → 代码重写”成本极高**：
   - 工程师把 Excel 里的业务公式翻译成「前端 SPA + 网关 + 应用服务器 + ORM + Postgres + Redis + WebSocket 推送」6 层架构，耗时数月；
   - 业务改一个提成或预警公式，又要提需求、排期、发版。

**GridCraft + SpacetimeDB + 抽象代数** 刚好消除了这道鸿沟：
- **GridCraft** 提供了纯 Rust、MIT/Apache-2.0、完整现代 Excel 体验（500+ 函数、透视表、图表、打印、MCP/Control Channel、桌面+Web 同构）；
- **SpacetimeDB** 把“数据库 + 应用服务器 + 实时推送”压缩进单个内存级 WASM 事务引擎；
- **抽象代数（Z-Set / AbelianGroup / 离散莱布尼茨法则）** 让编译器在数学上严格区分哪些公式能 O(1) 增量维护、如何防止跨表联动漏算，以及撤回/红冲的逆元一致性。

更深入的理念与行业对比见 [docs/VISION.md](docs/VISION.md)。

---

## 三、做了之后会怎样？（After）

| 维度 | 之前（纯 Excel 或 传统手写 ERP） | 有了 SheetDB 之后 |
| :--- | :--- | :--- |
| **业务逻辑维护** | 业务写 Excel → 开发重写代码，两份口径永远漂移 | **表格公式本身就是单一事实来源**，改完公式一键重编热发布 WASM |
| **系统架构复杂度** | 前端 + 后端 + ORM + DB + 缓存 + 推送（6 层） | **1 个 GridCraft 客户端 + 1 个 SpacetimeDB WASM 模块**（2 块纯 Rust） |
| **并发与防超卖** | Excel 无法防并发超卖；传统后端需手写分布式锁 | SpacetimeDB 事务内原子校验，双窗口同时抢最后 10 件货自动拦截 |
| **十万行流水性能** | Excel `SUMIFS` 全表扫描卡顿十几秒 | 编译器按**交换群（AbelianGroup）**自动生成 O(1) 增量维护 + B-Tree 索引 |
| **历史单据准确性** | 商品涨价导致纯 Excel 回溯改掉去年订单单价 | 原生区分 **Snapshot（创建时固化）** 与 **Reactive（实时联动）** 列模式 |
| **AI 协同构建** | 让 AI 写几万行前后端代码难以审查和维护 | AI 通过 GridCraft MCP 建表写公式，业务人员一眼看懂即审即发布 |

---

## 四、仓库结构

```text
sheetdb/
├── crates/
│   ├── sheetdb-algebra/   # 抽象代数底座：幺半群、交换群、直积群、半环、Z-Set 与离散莱布尼茨法则
│   ├── sheetdb-ir/        # 核心 IR、公式词法/语法 AST、类型检查、依赖图与 Schema Diff
│   ├── sheetdb-compiler/  # .xlsx 解析、代数驱动 IVM 增量物化、SpacetimeDB 2.x Rust 代码生成
│   └── sheetdb-sync/      # 双向同步状态机与 GridCraft Control Channel 协议骨架（Milestone 2）
├── apps/
│   └── sheetdb-cli/       # CLI：init-sample / check / compile / build
├── examples/
│   └── inventory.xlsx     # 标准精简进销存样表（可直接用 GridCraft / Excel 打开）
└── docs/
    ├── VISION.md          # 这是什么、为何做、做了之后带来什么变化
    └── ARCHITECTURE.md    # 详细技术架构、代码生成样例与双向同步协议
```

---

## 五、快速体验（Milestone 1 已打通）

```bash
# 1. 生成标准精简进销存示例工作簿（Products + StockMoves + Inventory + _SheetDB）
cargo run -p sheetdb-cli -- init-sample examples/inventory.xlsx

# 2. 静态检查表格 Schema、公式类型、依赖拓扑序、B-Tree 索引与代数 IVM 计划
cargo run -p sheetdb-cli -- check examples/inventory.xlsx

# 3. 编译生成人类可读的 SpacetimeDB 2.x Rust 模块源码
cargo run -p sheetdb-cli -- compile examples/inventory.xlsx --out dist/inventory-module

# 4. 一键编译并调用 spacetime build 生成 .wasm（可直接 spacetime publish 发布）
cargo run -p sheetdb-cli -- build examples/inventory.xlsx --out dist/inventory-module
```

---

## 六、路线图（Roadmap）

- [x] **Milestone 1 — 编译器最小闭环**：`.xlsx` 解析 → 公式 AST 与静态类型检查 → 抽象代数底座（`sheetdb-algebra`）→ 自动推导索引与 O(1) IVM → 一键生成并编译 SpacetimeDB 2.x `.wasm`。
- [ ] **Milestone 2 — GridCraft ⇄ SpacetimeDB 实时双向同步**：对接 GridCraft Control Channel 与 SpacetimeDB WebSocket 协议，实现双窗口实时联动、Staging Diff 提交、并发超卖拦截与错误回显。
- [ ] **Milestone 3 — 生产级 ERP 能力与 Web 化**：`AVERAGEIFS`（直积群）/ `MINIFS`&`MAXIFS`（有序幺半群）、跨表双线性联动、声明式权限表 `_Permissions`（View 行列裁剪）、Schema 演进迁移与 `gridcraft-web` 原生嵌入。
