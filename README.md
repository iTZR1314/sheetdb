# SheetDB

> **把 GridCraft / Excel 电子表格公式直接编译为 SpacetimeDB 2.x WASM 模块，并与表格实时双向联动。**

- **设计态（表格 → WASM）**：在电子表格中定义受管数据表、列类型、公式（快照 / 实时 / 增量聚合 IVM）与校验/锁定规则 → `sheetdb compile` 自动生成可读的 SpacetimeDB 2.x Rust 模块并构建 `.wasm` 发布。
- **运行态（WASM ⇄ 表格）**：GridCraft 表格作为实时客户端直连 SpacetimeDB，服务端事务内原子校验与 O(1) 增量重算，结果实时推回所有在线窗口。

## 目录结构

```text
sheetdb/
├── crates/
│   ├── sheetdb-algebra/   # 抽象代数底座：幺半群、交换群、半环、Z-Set 自由交换群与离散莱布尼茨法则
│   ├── sheetdb-ir/        # 核心 IR、公式词法/语法 AST、类型检查、依赖图与 Schema Diff
│   ├── sheetdb-compiler/  # .xlsx 解析、代数驱动 IVM 增量物化、SpacetimeDB 2.x Rust 代码生成
│   └── sheetdb-sync/      # 双向同步状态机与 GridCraft Control Channel 协议骨架（Milestone 2）
├── apps/
│   └── sheetdb-cli/       # CLI：init-sample / check / compile / build
├── examples/              # 示例工作簿（inventory.xlsx 精简进销存）
└── docs/
    └── ARCHITECTURE.md    # 详细架构设计文档
```

## 快速体验（Milestone 1）

```bash
# 1. 生成标准精简进销存示例表格（可用 GridCraft / Excel 直接打开）
cargo run -p sheetdb-cli -- init-sample examples/inventory.xlsx

# 2. 静态检查表格 Schema、公式类型、依赖图与 IVM 计划
cargo run -p sheetdb-cli -- check examples/inventory.xlsx

# 3. 编译生成 SpacetimeDB 2.x Rust 模块源码
cargo run -p sheetdb-cli -- compile examples/inventory.xlsx --out dist/inventory-module

# 4. 一键编译并调用 spacetime build 生成 .wasm
cargo run -p sheetdb-cli -- build examples/inventory.xlsx --out dist/inventory-module
```
