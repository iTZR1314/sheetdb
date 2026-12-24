#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

pub mod codegen;
pub mod sample;
pub mod xlsx_reader;

pub use codegen::{生成SpacetimeDB模块, 生成删列迁移函数源码};
pub use sample::写出进销存示例工作簿;
pub use xlsx_reader::从工作簿读取架构;
