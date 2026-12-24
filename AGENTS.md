# SheetDB 仓库开发规范

## 命名规范（中英分层）

- **文件名、目录名、`mod` 模块名、`Cargo.toml` 包名与 CLI 子命令/参数名**：保持英文 ASCII（如 `sheetdb-ir`、`analyze.rs`、`--allow-breaking`），保证跨平台文件系统与 Cargo/CLI 工具链兼容。
- **Rust 源码内部标识符**：结构体、枚举、Trait、字段、函数、局部变量与测试函数统一使用清晰简洁的**中文命名**，每个 crate 根文件顶部保留 `#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]` 以保持零告警编译。
- **生成的 SpacetimeDB 模块代码**：原生保留用户在工作簿中定义的表名、列名与公式引用（支持中英文与混合命名）；当表名无大小写区分（如纯中文 `商品表`）时，表 `accessor` 保持原名，Struct 自动追加 `Row` 后缀（`商品表Row`）以避免与 `#[table]` 宏生成的同名 Trait 冲突。

## 编码风格

- **优先函数式与迭代器风格**：能用 `iter()`、`map`、`filter`、`filter_map`、`flat_map`、`chain`、`fold`、`collect` 或小而纯的辅助函数表达的数据转换与聚合逻辑，优先使用迭代器组合子，减少命令式 `for` 循环 + 手动 `push` / 手动字节下标维护。
