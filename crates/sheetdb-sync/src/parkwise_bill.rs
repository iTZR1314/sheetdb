//! ParkWise 财务专版：「一账单一 Sheet」动态账单工作表生成器。
//!
//! 将规范化存储的 5 张表（`my_amount_bills` + `my_ele_bills` + `my_water_bills` +
//! `my_service_bills` + `my_finances`）按 `bill_id` 实时拼装为一张排版清晰的财务账单工作表，
//! 内置真实 Excel `SUM` 公式供财务核对、筛选、打印与导出。

use std::collections::HashMap;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use sheetdb_ir::工作簿架构;

use crate::gridcraft::GridCraft客户端;

/// 左侧导航栏展示的单张账单索引条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 账单索引项 {
    pub bill_id: String,
    pub 账期: String,
    pub 租户名: String,
    pub 应收合计: String,
    pub 工作表名: String,
}

/// 从本地同步缓存中提取全部账单索引（按账期倒序、bill_id 倒序排列）。
pub fn 提取账单索引列表(
    架构: &工作簿架构,
    缓存: &HashMap<String, Vec<Vec<String>>>,
) -> Vec<账单索引项> {
    let Some(表) = 架构.查找表("my_amount_bills") else {
        return Vec::new();
    };
    let Some(行列表) = 缓存.get("my_amount_bills") else {
        return Vec::new();
    };
    let 找列 = |名: &str| 表.列列表.iter().position(|c| c.列名 == 名);
    let Some(id列) = 找列("bill_id") else {
        return Vec::new();
    };
    let 项目列 = 找列("project_name");
    let 租户列 = 找列("tenant_name");
    let 合计列 = 找列("total_fee_cents");

    let mut 列表: Vec<账单索引项> = 行列表
        .iter()
        .filter_map(|行| {
            let bill_id = 行.get(id列)?.trim().to_string();
            if bill_id.is_empty() {
                return None;
            }
            let 账期 = 项目列
                .and_then(|i| 行.get(i))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "未分账期".to_string());
            let 租户名 = 租户列
                .and_then(|i| 行.get(i))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "未命名租户".to_string());
            let 应收合计 = 合计列
                .and_then(|i| 行.get(i))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|| "0".to_string());
            let 工作表名 = 构造账单工作表名(&bill_id, &租户名);
            Some(账单索引项 {
                bill_id,
                账期,
                租户名,
                应收合计,
                工作表名,
            })
        })
        .collect();

    列表.sort_by(|a, b| {
        let b_num = b.bill_id.parse::<u64>().unwrap_or(0);
        let a_num = a.bill_id.parse::<u64>().unwrap_or(0);
        b_num.cmp(&a_num)
    });
    列表
}

/// 生成合法且可读的 Excel 工作表名（不超过 31 字符，剔除非法符号）。
pub fn 构造账单工作表名(bill_id: &str, 租户名: &str) -> String {
    let 清洗租户: String = 租户名
        .chars()
        .filter(|c| !matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']' | '\n' | '\r'))
        .take(12)
        .collect();
    let 前缀 = format!("账单-{bill_id}-{清洗租户}");
    前缀.chars().take(31).collect()
}

/// 将 `public_bank_account` / `private_bank_account` 中的 JSON 文本美化为单行可读账户信息。
pub fn 美化银行账户文本(原始: &str) -> String {
    let 裁剪 = 原始.trim();
    if !裁剪.starts_with('{') {
        return 裁剪.to_string();
    }
    let Ok(json) = serde_json::from_str::<Value>(裁剪) else {
        return 裁剪.to_string();
    };
    let 取 = |键组: &[&str]| -> Option<String> {
        键组.iter()
            .find_map(|k| json.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let 户名 = 取(&["name", "account_name", "accountName"]);
    let 开户行 = 取(&["bank", "bank_name", "bankName"]);
    let 账号 = 取(&["account", "account_no", "accountNo", "card_no", "number"]);
    let 片段: Vec<String> = [户名, 开户行, 账号].into_iter().flatten().collect();
    if 片段.is_empty() {
        裁剪.to_string()
    } else {
        片段.join(" · ")
    }
}

/// 在 GridCraft 中生成（或刷新）指定 `bill_id` 的独立排版账单 Sheet，并立即激活展示。
pub fn 渲染单张账单工作表(
    表格端: &mut GridCraft客户端,
    架构: &工作簿架构,
    缓存: &HashMap<String, Vec<Vec<String>>>,
    bill_id: &str,
) -> Result<String> {
    let 主表 = 架构.查找表("my_amount_bills").context("未找到 my_amount_bills 表结构")?;
    let 主行列表 = 缓存.get("my_amount_bills").context("尚未加载账单数据")?;
    let 主列位 = 构建列位置映射(主表);
    let 主行 = 主行列表
        .iter()
        .find(|r| 取单元格(r, &主列位, "bill_id") == bill_id)
        .with_context(|| format!("未找到账单号 {bill_id}"))?;

    let 账期 = 取单元格(主行, &主列位, "project_name");
    let 租户名 = 取单元格(主行, &主列位, "tenant_name");
    let 应收合计 = 取单元格(主行, &主列位, "total_fee_cents");
    let 公户 = 美化银行账户文本(&取单元格(主行, &主列位, "public_bank_account"));
    let 私户 = 美化银行账户文本(&取单元格(主行, &主列位, "private_bank_account"));
    let 工作表名 = 构造账单工作表名(bill_id, if 租户名.is_empty() { "租户" } else { &租户名 });

    表格端.确保工作表存在(&工作表名)?;
    表格端.激活工作表(&工作表名)?;

    let mut 行矩阵: Vec<Vec<String>> = Vec::new();
    let mut 分区标题行号: Vec<usize> = Vec::new();
    let mut 小计行号: Vec<usize> = Vec::new();

    // 第 1 行：账单主标题
    行矩阵.push(vec![
        format!("{} 园区费用账单 — {}（账单号：{}）", 账期, 租户名, bill_id),
        String::new(),
    ]);
    // 第 2-3 行：抬头与收款账户
    行矩阵.push(vec![
        "账单号".into(),
        bill_id.to_string(),
        "账期/项目".into(),
        账期.clone(),
        "租户名称".into(),
        租户名.clone(),
        "应收合计(元)".into(),
        应收合计.clone(),
    ]);
    let 账户展示 = if !公户.is_empty() { 公户 } else { 私户 };
    行矩阵.push(vec!["收款账户".into(), 账户展示]);
    行矩阵.push(Vec::new());

    // 1. 固定费用区（仅列非 0 项）
    分区标题行号.push(行矩阵.len() + 1);
    行矩阵.push(vec!["一、固定费用明细".into(), "金额(元)".into(), "说明".into()]);
    let 固定起始 = 行矩阵.len() + 1;
    let 固定项 = [
        ("厂房租金", "factory_rent_cents"),
        ("物业管理费", "management_fee_cents"),
        ("垃圾清理费", "garbage_fee_cents"),
        ("基本电费", "basic_ele_fee_cents"),
        ("电损费", "extra_ele_fee_cents"),
        ("发票税费", "invoice_tax_cents"),
    ];
    let mut 固定计数 = 0;
    for (中文名, 列名) in 固定项 {
        let 金额 = 取单元格(主行, &主列位, 列名);
        if !金额.is_empty() && 金额 != "0" {
            行矩阵.push(vec![中文名.into(), 金额, String::new()]);
            固定计数 += 1;
        }
    }
    if 固定计数 == 0 {
        行矩阵.push(vec!["（无固定费用）".into(), "0".into(), String::new()]);
    }
    let 固定结束 = 行矩阵.len();
    小计行号.push(行矩阵.len() + 1);
    行矩阵.push(vec![
        "固定费用小计".into(),
        format!("=SUM(B{固定起始}:B{固定结束})"),
        String::new(),
    ]);
    行矩阵.push(Vec::new());

    // 2. 电费明细区
    let 电费行组 = 过滤关联行(架构, 缓存, "my_ele_bills", bill_id);
    if !电费行组.is_empty() {
        let 列位 = 构建列位置映射(架构.查找表("my_ele_bills").context("缺少 my_ele_bills")?);
        分区标题行号.push(行矩阵.len() + 1);
        行矩阵.push(vec![
            "二、电费明细".into(),
            "时段".into(),
            "上月读数".into(),
            "本月读数".into(),
            "实用度数".into(),
            "倍率".into(),
            "总用量".into(),
            "单价(元)".into(),
            "金额(元)".into(),
            "备注".into(),
        ]);
        let 起始 = 行矩阵.len() + 1;
        for r in 电费行组 {
            行矩阵.push(vec![
                取单元格(r, &列位, "meter_name"),
                翻译时段(&取单元格(r, &列位, "tou_tier")),
                取单元格(r, &列位, "previous_reading_centi"),
                取单元格(r, &列位, "current_reading_centi"),
                取单元格(r, &列位, "monthly_usage_centi"),
                取单元格(r, &列位, "multiplier_centi"),
                取单元格(r, &列位, "total_usage_centi"),
                取单元格(r, &列位, "unit_price_scaled"),
                取单元格(r, &列位, "amount_cents"),
                取单元格(r, &列位, "remark"),
            ]);
        }
        let 结束 = 行矩阵.len();
        小计行号.push(行矩阵.len() + 1);
        行矩阵.push(vec![
            "电费小计".into(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            format!("=SUM(G{起始}:G{结束})"),
            String::new(),
            format!("=SUM(I{起始}:I{结束})"),
            String::new(),
        ]);
        行矩阵.push(Vec::new());
    }

    // 3. 水费明细区
    let 水费行组 = 过滤关联行(架构, 缓存, "my_water_bills", bill_id);
    if !水费行组.is_empty() {
        let 列位 = 构建列位置映射(架构.查找表("my_water_bills").context("缺少 my_water_bills")?);
        分区标题行号.push(行矩阵.len() + 1);
        行矩阵.push(vec![
            "三、水费明细".into(),
            "类型".into(),
            "上月读数".into(),
            "本月读数".into(),
            "实用吨数".into(),
            "倍率".into(),
            "总用量".into(),
            "单价(元)".into(),
            "金额(元)".into(),
            "备注".into(),
        ]);
        let 起始 = 行矩阵.len() + 1;
        for r in 水费行组 {
            行矩阵.push(vec![
                取单元格(r, &列位, "meter_name"),
                翻译场景(&取单元格(r, &列位, "scene_override")),
                取单元格(r, &列位, "previous_reading_centi"),
                取单元格(r, &列位, "current_reading_centi"),
                取单元格(r, &列位, "monthly_usage_centi"),
                取单元格(r, &列位, "multiplier_centi"),
                取单元格(r, &列位, "total_usage_centi"),
                取单元格(r, &列位, "unit_price_scaled"),
                取单元格(r, &列位, "amount_cents"),
                取单元格(r, &列位, "remark"),
            ]);
        }
        let 结束 = 行矩阵.len();
        小计行号.push(行矩阵.len() + 1);
        行矩阵.push(vec![
            "水费小计".into(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            format!("=SUM(G{起始}:G{结束})"),
            String::new(),
            format!("=SUM(I{起始}:I{结束})"),
            String::new(),
        ]);
        行矩阵.push(Vec::new());
    }

    // 4. 服务费明细区
    let 服务行组 = 过滤关联行(架构, 缓存, "my_service_bills", bill_id);
    if !服务行组.is_empty() {
        let 列位 = 构建列位置映射(架构.查找表("my_service_bills").context("缺少 my_service_bills")?);
        分区标题行号.push(行矩阵.len() + 1);
        行矩阵.push(vec!["四、服务费明细".into(), "项目名称".into(), "金额(元)".into(), "备注".into()]);
        let 起始 = 行矩阵.len() + 1;
        for r in 服务行组 {
            行矩阵.push(vec![
                翻译服务费种类(&取单元格(r, &列位, "item_kind")),
                取单元格(r, &列位, "item_name"),
                取单元格(r, &列位, "amount_cents"),
                取单元格(r, &列位, "remark"),
            ]);
        }
        let 结束 = 行矩阵.len();
        小计行号.push(行矩阵.len() + 1);
        行矩阵.push(vec![
            "服务费小计".into(),
            String::new(),
            format!("=SUM(C{起始}:C{结束})"),
            String::new(),
        ]);
        行矩阵.push(Vec::new());
    }

    // 5. 实收流水区（关联 my_finances）
    let 流水行组 = 过滤关联行(架构, 缓存, "my_finances", bill_id);
    分区标题行号.push(行矩阵.len() + 1);
    行矩阵.push(vec![
        "五、实收财务流水".into(),
        "交易时间".into(),
        "费用类别".into(),
        "账户性质".into(),
        "实收金额(元)".into(),
        "备注".into(),
    ]);
    let 流水起始 = 行矩阵.len() + 1;
    let mut 有效流水 = 0;
    if let Some(流水表) = 架构.查找表("my_finances") {
        let 列位 = 构建列位置映射(流水表);
        for r in 流水行组 {
            if 取单元格(r, &列位, "is_deleted").eq_ignore_ascii_case("TRUE") {
                continue;
            }
            行矩阵.push(vec![
                取单元格(r, &列位, "finance_id"),
                取单元格(r, &列位, "transaction_time"),
                取单元格(r, &列位, "bill_category"),
                取单元格(r, &列位, "account_type"),
                取单元格(r, &列位, "amount_cents"),
                取单元格(r, &列位, "remark"),
            ]);
            有效流水 += 1;
        }
    }
    if 有效流水 == 0 {
        行矩阵.push(vec!["（暂无关联实收流水）".into(), String::new(), String::new(), String::new(), "0".into(), String::new()]);
    }
    let 流水结束 = 行矩阵.len();
    let 已收小计行 = 行矩阵.len() + 1;
    小计行号.push(已收小计行);
    行矩阵.push(vec![
        "已收合计".into(),
        String::new(),
        String::new(),
        String::new(),
        format!("=SUM(E{流水起始}:E{流水结束})"),
        String::new(),
    ]);
    行矩阵.push(Vec::new());

    // 6. 账单总汇总区
    let 总汇行 = 行矩阵.len() + 1;
    行矩阵.push(vec![
        "账单应收总额(元)".into(),
        应收合计.clone(),
        "已收总额(元)".into(),
        format!("=E{已收小计行}"),
        "尚欠金额(元)".into(),
        format!("=B{总汇行}-D{总汇行}"),
    ]);

    // 统一补齐每行到 10 列并清空旧残余
    for 行 in &mut 行矩阵 {
        while 行.len() < 10 {
            行.push(String::new());
        }
    }
    let _ = 表格端.执行命令("edit.clear", json!({ "range": "A1:J120" }));
    表格端.批量写入区域(&工作表名, 1, &行矩阵)?;

    // 应用清晰财务视觉样式
    let _ = 表格端.设置标签颜色(&工作表名, "#0D9488");
    let _ = 表格端.设置区域样式(&工作表名, "A1:J1", Some("#1E3A5F"), Some("#FFFFFF"), Some(true));
    let _ = 表格端.设置区域样式(&工作表名, "A2:J3", Some("#F8FAFC"), None, None);
    for r in 分区标题行号 {
        let _ = 表格端.设置区域样式(&工作表名, &format!("A{r}:J{r}"), Some("#E2E8F0"), Some("#0F172A"), Some(true));
    }
    for r in 小计行号 {
        let _ = 表格端.设置区域样式(&工作表名, &format!("A{r}:J{r}"), Some("#F1F5F9"), Some("#1E293B"), Some(true));
    }
    let _ = 表格端.设置区域样式(&工作表名, &format!("A{总汇行}:J{总汇行}"), Some("#FEF3C7"), Some("#92400E"), Some(true));

    Ok(工作表名)
}

fn 构建列位置映射(表: &sheetdb_ir::表定义) -> HashMap<String, usize> {
    表.列列表
        .iter()
        .enumerate()
        .map(|(i, c)| (c.列名.clone(), i))
        .collect()
}

fn 取单元格(行: &[String], 列位: &HashMap<String, usize>, 列名: &str) -> String {
    列位.get(列名)
        .and_then(|&i| 行.get(i))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn 过滤关联行<'a>(
    架构: &工作簿架构,
    缓存: &'a HashMap<String, Vec<Vec<String>>>,
    表名: &str,
    bill_id: &str,
) -> Vec<&'a Vec<String>> {
    let Some(表) = 架构.查找表(表名) else {
        return Vec::new();
    };
    let Some(id列) = 表.列列表.iter().position(|c| c.列名 == "bill_id") else {
        return Vec::new();
    };
    缓存.get(表名)
        .map(|行组| {
            行组.iter()
                .filter(|r| r.get(id列).map(|s| s.trim()) == Some(bill_id))
                .collect()
        })
        .unwrap_or_default()
}

fn 翻译时段(s: &str) -> String {
    match s {
        "tip" => "尖峰".into(),
        "peak" => "高峰".into(),
        "flat" => "平段".into(),
        "valley" => "低谷".into(),
        其他 => 其他.to_string(),
    }
}

fn 翻译场景(s: &str) -> String {
    match s {
        "factory" => "车间".into(),
        "dormitory" => "宿舍".into(),
        其他 => 其他.to_string(),
    }
}

fn 翻译服务费种类(s: &str) -> String {
    match s {
        "loss" => "电损费".into(),
        "ele_mgmt" => "用电管理费".into(),
        "water_mgmt" => "用水管理费".into(),
        "comprehensive" => "综合服务费".into(),
        "security" => "保安费".into(),
        "elevator" => "电梯使用费".into(),
        "hygiene" => "卫生费".into(),
        "other" => "其他服务费".into(),
        其他 => 其他.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 银行账户json美化与工作表名合法化() {
        let 原始 = r#"{"name":"佛山市十一智创物业管理有限公司","bank":"中国银行顺德乐从支行","account":"62220001"}"#;
        assert_eq!(
            美化银行账户文本(原始),
            "佛山市十一智创物业管理有限公司 · 中国银行顺德乐从支行 · 62220001"
        );
        assert_eq!(构造账单工作表名("8222", "李会/6楼:A"), "账单-8222-李会6楼A");
    }
}
