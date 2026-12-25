//! GridCraft ⇄ SpacetimeDB 实时双向同步桥：
//! 仅同步 `工作簿架构` 中注册的受管工作表（服务端同步区），
//! 用户的其他自由工作表/图表/看板（用户自定义区）完全不被触碰。

use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use serde_json::Value;
use sheetdb_ir::{
    二元运算, 列定义, 列模式, 列类型, 列角色, 字面量, 对比架构, 工作簿架构, 架构差异报告,
    推导公式返回类型, 解析公式, 表定义, 表达式, 规则类别, 转蛇形命名,
};

use crate::gridcraft::{GridCraft客户端, 列索引转字母};
use crate::spacetimedb::{Spacetime客户端, 按列名格式化单元格文本, 用户权限快照};
use crate::ws::订阅推送消息;
use crate::绑定表状态;

/// 单轮同步产生的可读事件，供 CLI 日志或 UI 状态栏展示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum 同步事件 {
    下行更新 { 表名: String, 行数: usize },
    上行提交成功 { 表名: String, 行号: usize },
    上行删除成功 { 表名: String, 行号: usize },
    服务端拒绝 { 表名: String, 行号: usize, 原因: String },
}

/// 双向实时同步桥：以 SpacetimeDB 为唯一事实来源，通过快照比对隔离 Echo Loop。
pub struct 同步桥 {
    架构: 工作簿架构,
    服务端: Spacetime客户端,
    表格端: GridCraft客户端,
    表状态集合: HashMap<String, 绑定表状态>,
    已同步矩阵: HashMap<String, Vec<Vec<String>>>,
    /// 当前在 GridCraft 中标红挂批注的 `(表名, 表格行号)`，修复或成功提交后自动清除。
    错误行集合: HashSet<(String, usize)>,
}

impl 同步桥 {
    pub fn 新建(架构: 工作簿架构, 服务端: Spacetime客户端, 表格端: GridCraft客户端) -> Self {
        let 表状态集合 = 架构
            .表列表
            .iter()
            .map(|表| (表.表名.clone(), 绑定表状态::新建(&表.表名)))
            .collect();
        Self {
            架构,
            服务端,
            表格端,
            表状态集合,
            已同步矩阵: HashMap::new(),
            错误行集合: HashSet::new(),
        }
    }

    /// 按用户权限过滤出当前账号可见的受管表子集（无查看权限的域/区/表不下发到桌面端）。
    pub fn 按权限过滤架构(架构: &工作簿架构, 权限: &用户权限快照) -> 工作簿架构 {
        工作簿架构 {
            模块名: 架构.模块名.clone(),
            表列表: 架构
                .表列表
                .iter()
                .filter(|表| 权限.可查看路径(&表.完整路径()))
                .cloned()
                .collect(),
        }
    }

    /// 对「仅可读、不可写」的受管表施加整表只读锁定（浅灰底 + 禁止手工输入），避免误编辑。
    pub fn 锁定只读受管表(&mut self, 权限: &用户权限快照) -> Result<()> {
        for 表 in &self.架构.表列表 {
            if 表.列列表.is_empty() || 权限.可写路径(&表.完整路径()) {
                continue;
            }
            let 末列字母 = 列索引转字母(表.列列表.len() - 1);
            let 数据全区 = format!("A2:{末列字母}200");
            self.表格端.设置区域样式(
                &表.表名,
                &数据全区,
                Some("#F2F4F7"),
                Some("#667085"),
                None,
            )?;
            self.表格端.设置禁止手工输入(&表.表名, &数据全区)?;
        }
        Ok(())
    }

    /// 生成当前所有可见受管表的 SpacetimeDB WebSocket 订阅 SQL 列表。
    pub fn 生成订阅查询列表(&self) -> Vec<String> {
        self.架构
            .表列表
            .iter()
            .map(|表| format!("SELECT * FROM {}", 转蛇形命名(&表.表名)))
            .collect()
    }

    /// 导出当前所有受管表的内存快照，供持久化到本地缓存文件。
    pub fn 导出缓存矩阵(&self) -> HashMap<String, Vec<Vec<String>>> {
        self.已同步矩阵.clone()
    }

    /// 提取当前缓存中全部 ParkWise 账单索引（供左侧栏按账期展示，点哪张开哪张 Sheet）。
    pub fn 提取账单索引列表(&self) -> Vec<crate::parkwise_bill::账单索引项> {
        crate::parkwise_bill::提取账单索引列表(&self.架构, &self.已同步矩阵)
    }

    /// 在 GridCraft 中按 `bill_id` 生成并激活「一账单一 Sheet」的排版账单工作表。
    pub fn 打开单张账单工作表(&mut self, bill_id: &str) -> Result<String> {
        crate::parkwise_bill::渲染单张账单工作表(&mut self.表格端, &self.架构, &self.已同步矩阵, bill_id)
    }

    /// 管理员进入「设计模式」：解锁所有受管表第 2 行公式格，将服务端公式回显为 A1 风格
    ///（如 `=E2 - F2`）并标淡琥珀底色提示可编辑；设计模式下暂停普通数据行上行提交，防止把公式当数据写入。
    pub fn 进入设计模式(&mut self) -> Result<()> {
        let 表克隆列表 = self.架构.表列表.clone();
        for 表 in &表克隆列表 {
            if 表.列列表.is_empty() {
                continue;
            }
            let 末列字母 = 列索引转字母(表.列列表.len() - 1);
            let 第二行区 = format!("A2:{末列字母}2");
            let _ = self.表格端.清除区域数据验证(&表.表名, &第二行区);
            for (列号, 列) in 表.列列表.iter().enumerate() {
                if let Some(ref 公式) = 列.公式 {
                    let 格 = format!("{}2", 列索引转字母(列号));
                    let 展示公式 = 公式转为第二行展示(公式, 表);
                    let _ = self.表格端.写入单元格(&表.表名, &格, &展示公式);
                    let _ = self.表格端.设置区域样式(
                        &表.表名,
                        &格,
                        Some("#FEF3C7"),
                        Some("#92400E"),
                        None,
                    );
                }
            }
        }
        Ok(())
    }

    /// 退出「设计模式」：恢复受管表第 2 行的服务端权威值，并重新套上运行态双区样式与自动列锁定。
    pub fn 退出设计模式(&mut self) -> Result<()> {
        let 表克隆列表 = self.架构.表列表.clone();
        for 表 in &表克隆列表 {
            if let Some(首行) = self.已同步矩阵.get(&表.表名).and_then(|m| m.first()).cloned() {
                for (列号, 文本) in 首行.iter().enumerate() {
                    let 格 = format!("{}2", 列索引转字母(列号));
                    let _ = self.表格端.写入单元格(&表.表名, &格, 文本);
                }
            } else {
                for (列号, 列) in 表.列列表.iter().enumerate() {
                    if 列.公式.is_some() {
                        let 格 = format!("{}2", 列索引转字母(列号));
                        let _ = self.表格端.写入单元格(&表.表名, &格, "");
                    }
                }
            }
        }
        self.自动配置双区视觉样式()?;
        self.自动配置下拉验证()?;
        Ok(())
    }

    /// 启动连接后立即建齐所有受管工作表与表头并激活首表，确保左侧导航栏点击立即生效，无需干等大表首帧。
    pub fn 预建所有受管工作表(&mut self) -> Result<()> {
        let 已有工作表: HashSet<String> = self.表格端.列出工作表名()?.into_iter().collect();
        let 表克隆列表 = self.架构.表列表.clone();
        for 表 in &表克隆列表 {
            if !已有工作表.contains(&表.表名) {
                self.表格端.执行命令("home.insertSheet", serde_json::json!({ "name": 表.表名 }))?;
            }
            if !表.列列表.is_empty() {
                let 表头: Vec<String> = 表.列列表.iter().map(|c| c.列名.clone()).collect();
                self.表格端.批量写入区域(&表.表名, 1, &[表头])?;
            }
        }
        let 受管表名列表: Vec<&str> = self.架构.表列表.iter().map(|表| 表.表名.as_str()).collect();
        self.表格端.清理空白默认工作表("Sheet1", &受管表名列表)?;
        self.自动配置双区视觉样式()?;
        if let Some(首表) = self.架构.表列表.first() {
            let _ = self.表格端.激活工作表(&首表.表名);
        }
        Ok(())
    }

    /// 从 `.sdb` 解包出的原生工作簿恢复全部用户样式、列宽、图表与 `#` 自由表，并加载文本快照用于增量差分。
    pub fn 从工作簿快照恢复(
        &mut self,
        工作簿路径: &str,
        缓存矩阵: &HashMap<String, Vec<Vec<String>>>,
    ) -> Result<()> {
        self.表格端.打开本地工作簿(工作簿路径)?;
        self.已同步矩阵 = 缓存矩阵.clone();
        Ok(())
    }

    /// 将当前完整工作簿（含样式、列宽、图表与 `#` 自由表）导出为临时 `.xlsx` 供打包进 `.sdb`。
    pub fn 导出当前工作簿到路径(&mut self, 路径: &str) -> Result<()> {
        self.表格端.保存本地工作簿(路径)
    }

    /// 启动时先从本地磁盘缓存瞬间渲染表格与双区样式（<50ms 秒开），无需干等网络。
    pub fn 从本地缓存初始化(&mut self, 缓存矩阵: &HashMap<String, Vec<Vec<String>>>) -> Result<()> {
        let 表克隆列表 = self.架构.表列表.clone();
        for 表 in &表克隆列表 {
            self.表格端.确保工作表存在(&表.表名)?;
            let 行列表 = 缓存矩阵.get(&表.表名).cloned().unwrap_or_default();
            self.写入单表差异(表, 行列表, true)?;
        }
        let 受管表名列表: Vec<&str> = self.架构.表列表.iter().map(|表| 表.表名.as_str()).collect();
        self.表格端.清理空白默认工作表("Sheet1", &受管表名列表)?;
        self.自动配置双区视觉样式()?;
        self.自动配置下拉验证()?;
        if let Some(首表) = self.架构.表列表.first() {
            let _ = self.表格端.激活工作表(&首表.表名);
        }
        Ok(())
    }

    /// 应用 SpacetimeDB WebSocket 主动推回的 `InitialSubscription` 或 `TransactionUpdateLight` 单行增量，
    /// 仅对发生变化的单元格执行精准写入（零全表 HTTP 轮询）。
    pub fn 应用推送增量(&mut self, 消息: &订阅推送消息) -> Result<Vec<同步事件>> {
        let mut 事件列表 = Vec::new();
        let (是初始, 表更新列表) = match 消息 {
            订阅推送消息::初始快照(列表) => (true, 列表),
            订阅推送消息::事务增量(列表) => (false, 列表),
        };
        let mut 首次需要初始化样式 = false;

        for 更新 in 表更新列表 {
            let Some(表) = self
                .架构
                .表列表
                .iter()
                .find(|t| 转蛇形命名(&t.表名) == 更新.表名 || t.表名 == 更新.表名)
                .cloned()
            else {
                continue;
            };
            let 主键索引 = 表
                .列列表
                .iter()
                .position(|c| matches!(c.角色, 列角色::主键 | 列角色::自增主键))
                .unwrap_or(0);

            if !self.已同步矩阵.contains_key(&表.表名) {
                self.表格端.确保工作表存在(&表.表名)?;
                首次需要初始化样式 = true;
            }

            let mut 矩阵 = if 是初始 {
                Vec::new()
            } else {
                self.已同步矩阵.get(&表.表名).cloned().unwrap_or_default()
            };

            if !是初始 {
                // 先按主键删除 deletes 中的旧行
                let 待删主键: HashSet<String> = 更新
                    .删除行列表
                    .iter()
                    .map(|行| 对齐推送行(&表, 行))
                    .filter_map(|行| 行.get(主键索引).cloned())
                    .filter(|k| !k.is_empty())
                    .collect();
                if !待删主键.is_empty() {
                    矩阵.retain(|行| {
                        行.get(主键索引)
                            .is_none_or(|k| !待删主键.contains(k))
                    });
                }
            }

            // 再按主键原位替换或追加 inserts 中的新行
            for 原始行 in &更新.插入行列表 {
                let 新行 = 对齐推送行(&表, 原始行);
                let 新主键 = 新行.get(主键索引).cloned().unwrap_or_default();
                if let Some(已有位置) = 矩阵
                    .iter()
                    .position(|r| r.get(主键索引).is_some_and(|k| k == &新主键))
                {
                    矩阵[已有位置] = 新行;
                } else {
                    矩阵.push(新行);
                }
            }

            if self.写入单表差异(&表, 矩阵.clone(), 是初始 || 首次需要初始化样式)? {
                事件列表.push(同步事件::下行更新 {
                    表名: 表.表名.clone(),
                    行数: 矩阵.len(),
                });
            }
        }

        if 首次需要初始化样式 {
            let 受管表名列表: Vec<&str> = self.架构.表列表.iter().map(|表| 表.表名.as_str()).collect();
            self.表格端.清理空白默认工作表("Sheet1", &受管表名列表)?;
            self.自动配置双区视觉样式()?;
            self.自动配置下拉验证()?;
            if let Some(首表) = self.架构.表列表.first() {
                let _ = self.表格端.激活工作表(&首表.表名);
            }
        }

        Ok(事件列表)
    }

    /// WebSocket 推送模式下的本地编辑提交：仅检测用户本地改动并调用 Reducer；
    /// 提交成功后由服务端 WebSocket 毫秒级推送回新值，被拒绝时原地恢复本地缓存并标红挂批注。
    pub fn 仅提交本地编辑(&mut self) -> Result<Vec<同步事件>> {
        let 事件列表 = self.检测并提交本地编辑()?;
        for 事件 in &事件列表 {
            match 事件 {
                同步事件::上行提交成功 { 表名, 行号 } | 同步事件::上行删除成功 { 表名, 行号 } => {
                    if self.错误行集合.remove(&(表名.clone(), *行号)) {
                        if let Some(表) = self.架构.查找表(表名) {
                            let 自动列标记: Vec<bool> = 表
                                .列列表
                                .iter()
                                .map(|列| 列.模式 != 列模式::输入 || 列.角色 == 列角色::自增主键)
                                .collect();
                            let _ = self.表格端.清除行错误标记(表名, *行号, &自动列标记);
                        }
                    }
                }
                同步事件::服务端拒绝 { 表名, 行号, 原因 } => {
                    if let Some(表) = self.架构.查找表(表名).cloned() {
                        // 从本地已同步快照恢复该行，再标红挂批注
                        let 偏移 = row_offset(*行号);
                        if let Some(快照行) = self.已同步矩阵.get(表名).and_then(|m| m.get(偏移)) {
                            for (列号, 文本) in 快照行.iter().enumerate() {
                                let 地址 = format!("{}{}", 列索引转字母(列号), 行号);
                                let _ = self.表格端.写入单元格(表名, &地址, 文本);
                            }
                        } else {
                            for 列号 in 0..表.列列表.len() {
                                let 地址 = format!("{}{}", 列索引转字母(列号), 行号);
                                let _ = self.表格端.写入单元格(表名, &地址, "");
                            }
                        }
                        self.错误行集合.insert((表名.clone(), *行号));
                        let _ = self.表格端.标记行错误(表名, *行号, 表.列列表.len(), 原因);
                    }
                }
                同步事件::下行更新 { .. } => {}
            }
        }
        Ok(事件列表)
    }

    fn 写入单表差异(
        &mut self,
        表: &表定义,
        新矩阵: Vec<Vec<String>>,
        写表头: bool,
    ) -> Result<bool> {
        let 旧矩阵 = self.已同步矩阵.get(&表.表名);
        let 无变化 = !写表头 && 旧矩阵 == Some(&新矩阵);
        if 无变化 {
            return Ok(false);
        }
        if 写表头 {
            let mut 完整块 = Vec::with_capacity(新矩阵.len() + 1);
            完整块.push(表.列列表.iter().map(|c| c.列名.clone()).collect());
            完整块.extend(新矩阵.iter().cloned());
            self.表格端.批量写入区域(&表.表名, 1, &完整块)?;
        } else {
            // 统计差异单元格数量：少量改动逐格精准写，大批量改动直接整块 range.setValues
            let mut 差异列表: Vec<(usize, usize, &str)> = Vec::new();
            for (行偏移, 行数据) in 新矩阵.iter().enumerate() {
                let 旧行 = 旧矩阵.and_then(|m| m.get(行偏移));
                for (列号, 文本) in 行数据.iter().enumerate() {
                    let 旧文本 = 旧行.and_then(|r| r.get(列号)).map(String::as_str);
                    if 旧文本 != Some(文本.as_str()) {
                        差异列表.push((行偏移 + 2, 列号, 文本.as_str()));
                    }
                }
            }
            if 差异列表.len() <= 24 {
                for (表格行号, 列号, 文本) in 差异列表 {
                    let 地址 = format!("{}{}", 列索引转字母(列号), 表格行号);
                    self.表格端.写入单元格(&表.表名, &地址, 文本)?;
                }
            } else {
                self.表格端.批量写入区域(&表.表名, 2, &新矩阵)?;
            }
        }
        let 旧行数 = 旧矩阵.map_or(0, Vec::len);
        if 旧行数 > 新矩阵.len() {
            let 空行 = vec![String::new(); 表.列列表.len()];
            let 清理块 = vec![空行; 旧行数 - 新矩阵.len()];
            self.表格端.批量写入区域(&表.表名, 新矩阵.len() + 2, &清理块)?;
        }
        self.已同步矩阵.insert(表.表名.clone(), 新矩阵);
        Ok(true)
    }

    /// 首次连接时初始化所有受管工作表、拉取全量服务端数据、配置视觉分区样式与外键/枚举下拉框。
    pub fn 初始化同步(&mut self) -> Result<Vec<同步事件>> {
        let 事件列表 = self.全量下行同步(true)?;
        let 受管表名列表: Vec<&str> = self.架构.表列表.iter().map(|表| 表.表名.as_str()).collect();
        self.表格端.清理空白默认工作表("Sheet1", &受管表名列表)?;
        self.自动配置双区视觉样式()?;
        self.自动配置下拉验证()?;
        if let Some(首表) = self.架构.表列表.first() {
            let _ = self.表格端.激活工作表(&首表.表名);
        }
        Ok(事件列表)
    }

    /// 为服务端同步区受管表应用统一视觉标识：
    /// - 工作表标签标蓝（区分用户自由区）；
    /// - 表头第 1 行加粗 + 浅蓝灰底；
    /// - 服务端自动计算列（自增主键/快照/响应式/增量聚合/跟随主键）标浅灰底色与灰字。
    fn 自动配置双区视觉样式(&mut self) -> Result<()> {
        for 表 in &self.架构.表列表 {
            if 表.列列表.is_empty() {
                continue;
            }
            self.表格端.设置标签颜色(&表.表名, "#2563EB")?;
            let 末列字母 = 列索引转字母(表.列列表.len() - 1);
            let 表头区域 = format!("A1:{末列字母}1");
            self.表格端
                .设置区域样式(&表.表名, &表头区域, Some("#E8EEF5"), None, Some(true))?;
            let 数据全区 = format!("A2:{末列字母}200");
            let _ = self
                .表格端
                .执行命令("edit.clearComments", serde_json::json!({ "range": 数据全区 }));

            let 全部自动只读 = 表
                .列列表
                .iter()
                .all(|列| 列.模式 != 列模式::输入 || 列.角色 == 列角色::自增主键);
            if 全部自动只读 {
                self.表格端.设置区域样式(
                    &表.表名,
                    &数据全区,
                    Some("#F8FAFC"),
                    Some("#334155"),
                    None,
                )?;
                self.表格端.设置禁止手工输入(&表.表名, &数据全区)?;
            } else {
                for (列索引, 列) in 表.列列表.iter().enumerate() {
                    let 是服务端自动列 = 列.模式 != 列模式::输入 || 列.角色 == 列角色::自增主键;
                    let 列字母 = 列索引转字母(列索引);
                    let 数据区域 = format!("{列字母}2:{列字母}200");
                    if 是服务端自动列 {
                        self.表格端.设置区域样式(
                            &表.表名,
                            &数据区域,
                            Some("#F2F4F7"),
                            Some("#667085"),
                            None,
                        )?;
                        self.表格端.设置禁止手工输入(&表.表名, &数据区域)?;
                    } else {
                        self.表格端
                            .设置区域样式(&表.表名, &数据区域, Some("none"), None, None)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// 根据公式中的跨表 `XLOOKUP` 外键引用与 `OR([@列]="...")` 枚举规则，
    /// 自动向 GridCraft 下发 `data.validation` 下拉选择列表。
    fn 自动配置下拉验证(&mut self) -> Result<()> {
        let 下拉配置列表 = 推导下拉列表规则(&self.架构);
        for (表名, 列索引, 公式来源, 标题, 提示) in 下拉配置列表 {
            let 列字母 = 列索引转字母(列索引);
            let 区域 = format!("{列字母}2:{列字母}500");
            self.表格端
                .设置下拉列表验证(&表名, &区域, &公式来源, &标题, &提示)?;
        }
        Ok(())
    }

    /// 扫描工作簿中所有受管表（列增删与公式变更）以及新增的非 `#` 工作表（需已填写第 1 行表头），
    /// 忽略 `#` 开头的用户自建表、`#` 注释列与空表头列，返回演进后的新架构与差异报告。
    pub fn 检测表头演进(&mut self) -> Result<Option<(工作簿架构, 架构差异报告)>> {
        let mut 新表列表 = self
            .架构
            .表列表
            .iter()
            .map(|旧表| {
                let 表头行 = self
                    .表格端
                    .读取区域(&旧表.表名, "A1:Z1")?
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let 第二行公式 = self
                    .表格端
                    .读取公式区域(&旧表.表名, "A2:Z2")?
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                Ok(从表头与公式演进单表(&self.架构, 旧表, &表头行, &第二行公式))
            })
            .collect::<Result<Vec<_>>>()?;

        let 已有表名: HashSet<String> = self
            .架构
            .表列表
            .iter()
            .map(|表| 表.表名.clone())
            .collect();
        for 工作表名 in self.表格端.列出工作表名()? {
            if 已有表名.contains(&工作表名) || 是用户自建自由表(&工作表名) {
                continue;
            }
            let 表头行 = self
                .表格端
                .读取区域(&工作表名, "A1:Z1")?
                .into_iter()
                .next()
                .unwrap_or_default();
            let 第二行公式 = self
                .表格端
                .读取公式区域(&工作表名, "A2:Z2")?
                .into_iter()
                .next()
                .unwrap_or_default();
            if let Some(新表) = 从表头与公式构建新表(&self.架构, &工作表名, &表头行, &第二行公式) {
                新表列表.push(新表);
            }
        }

        let 新架构 = 工作簿架构 {
            模块名: self.架构.模块名.clone(),
            表列表: 新表列表,
        };
        let 报告 = 对比架构(&self.架构, &新架构);
        if 报告.变更列表.is_empty() {
            Ok(None)
        } else {
            Ok(Some((新架构, 报告)))
        }
    }

    /// 热发布成功后：调用服务端 `refresh_all_<表>` 回填受影响表的历史公式列，
    /// 并切换同步桥内部架构刷新 GridCraft 表头样式、下拉框与最新数据。
    pub fn 应用新架构并回填(
        &mut self,
        新架构: 工作簿架构,
        需回填表列表: &[String],
    ) -> Result<Vec<同步事件>> {
        for 表名 in 需回填表列表 {
            let 事务名 = format!("refresh_all_{}", 转蛇形命名(表名));
            self.服务端.调用事务(&事务名, &[])?;
        }
        self.表状态集合 = 新架构
            .表列表
            .iter()
            .map(|表| (表.表名.clone(), 绑定表状态::新建(&表.表名)))
            .collect();
        self.架构 = 新架构;
        self.已同步矩阵.clear();
        self.错误行集合.clear();
        self.初始化同步()
    }

    /// 返回当前架构的只读引用。
    pub fn 当前架构(&self) -> &工作簿架构 {
        &self.架构
    }

    /// 执行一轮双向同步：先检测 GridCraft 本地编辑/删除提交到服务端，再拉取远端变更写回 GridCraft，
    /// 并将本轮被服务端拒绝的行在表格内标红挂批注。
    pub fn 同步一轮(&mut self) -> Result<Vec<同步事件>> {
        let mut 事件列表 = self.检测并提交本地编辑()?;
        let 强制刷新 = !事件列表.is_empty();
        let 拒绝列表: Vec<(String, usize, String)> = 事件列表
            .iter()
            .filter_map(|事件| match 事件 {
                同步事件::服务端拒绝 { 表名, 行号, 原因 } => {
                    Some((表名.clone(), *行号, 原因.clone()))
                }
                _ => None,
            })
            .collect();
        let 成功列表: Vec<(String, usize)> = 事件列表
            .iter()
            .filter_map(|事件| match 事件 {
                同步事件::上行提交成功 { 表名, 行号 } | 同步事件::上行删除成功 { 表名, 行号 } => {
                    Some((表名.clone(), *行号))
                }
                _ => None,
            })
            .collect();

        事件列表.extend(self.全量下行同步(强制刷新)?);

        // 清理已提交成功行的错误标红与批注
        for (表名, 行号) in 成功列表 {
            if self.错误行集合.remove(&(表名.clone(), 行号)) {
                if let Some(表) = self.架构.查找表(&表名) {
                    let 自动列标记: Vec<bool> = 表
                        .列列表
                        .iter()
                        .map(|列| 列.模式 != 列模式::输入 || 列.角色 == 列角色::自增主键)
                        .collect();
                    let _ = self.表格端.清除行错误标记(&表名, 行号, &自动列标记);
                }
            }
        }

        // 在服务端值恢复回表格后，把被拒绝的行标红并挂上中文原因批注
        for (表名, 行号, 原因) in 拒绝列表 {
            if let Some(表) = self.架构.查找表(&表名) {
                self.错误行集合.insert((表名.clone(), 行号));
                let _ = self.表格端.标记行错误(&表名, 行号, 表.列列表.len(), &原因);
            }
        }

        Ok(事件列表)
    }

    /// 从 SpacetimeDB 拉取所有受管表快照，仅将发生变化的表/单元格写入 GridCraft（Origin::Remote）。
    fn 全量下行同步(&mut self, 强制写入: bool) -> Result<Vec<同步事件>> {
        let mut 事件列表 = Vec::new();
        for 表 in &self.架构.表列表 {
            self.表格端.确保工作表存在(&表.表名)?;
            let 访问器 = 转蛇形命名(&表.表名);
            let 快照 = self.服务端.查询全表(&访问器)?;

            // 按架构列顺序对齐每一行数据
            let 列位置映射: HashMap<&str, usize> = 快照
                .列名列表
                .iter()
                .enumerate()
                .map(|(位置, 名)| (名.as_str(), 位置))
                .collect();

            let 新矩阵: Vec<Vec<String>> = 快照
                .行列表
                .iter()
                .map(|行| {
                    表.列列表
                        .iter()
                        .map(|列| {
                            列位置映射
                                .get(列.列名.as_str())
                                .and_then(|&位置| 行.get(位置))
                                .map(|值| 按列名格式化单元格文本(&列.列名, 值))
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .collect();

            let 旧矩阵 = self.已同步矩阵.get(&表.表名);
            if !强制写入 && 旧矩阵 == Some(&新矩阵) {
                continue;
            }

            // 整表批量写入（表头 + 数据行），避免大表逐格 RPC 阻塞 UI
            let mut 完整块 = Vec::with_capacity(新矩阵.len() + 1);
            完整块.push(表.列列表.iter().map(|c| c.列名.clone()).collect());
            完整块.extend(新矩阵.iter().cloned());
            self.表格端.批量写入区域(&表.表名, 1, &完整块)?;

            // 若行数减少，清空多余尾行
            let 旧行数 = 旧矩阵.map_or(0, Vec::len);
            if 旧行数 > 新矩阵.len() {
                let 空行 = vec![String::new(); 表.列列表.len()];
                let 清理块 = vec![空行; 旧行数 - 新矩阵.len()];
                self.表格端.批量写入区域(&表.表名, 新矩阵.len() + 2, &清理块)?;
            }

            // 更新主键行索引（供错误锚定）
            if let (Some(主键索引), Some(表状态)) = (
                表.列列表
                    .iter()
                    .position(|列| matches!(列.角色, 列角色::主键 | 列角色::自增主键)),
                self.表状态集合.get_mut(&表.表名),
            ) {
                表状态.主键到行号 = 新矩阵
                    .iter()
                    .enumerate()
                    .map(|(偏移, 行)| (行[主键索引].clone(), (偏移 + 2) as u32))
                    .collect();
            }

            let 行数 = 新矩阵.len();
            self.已同步矩阵.insert(表.表名.clone(), 新矩阵);
            事件列表.push(同步事件::下行更新 {
                表名: 表.表名.clone(),
                行数,
            });
        }
        Ok(事件列表)
    }

    /// 扫描可编辑受管表的本地改动，构造强类型 Reducer 参数提交到 SpacetimeDB。
    fn 检测并提交本地编辑(&mut self) -> Result<Vec<同步事件>> {
        let mut 事件列表 = Vec::new();
        for 表 in &self.架构.表列表 {
            let 可编辑 = 表
                .列列表
                .iter()
                .any(|列| 列.模式 == 列模式::输入 && 列.角色 == 列角色::普通列);
            if !可编辑 || 表.列列表.is_empty() {
                continue;
            }

            let 已有行数 = self.已同步矩阵.get(&表.表名).map_or(0, Vec::len);
            let 扫描末行 = (已有行数 + 6).max(10);
            let 末列字母 = 列索引转字母(表.列列表.len() - 1);
            let 范围 = format!("A2:{末列字母}{扫描末行}");

            let 当前矩阵 = self.表格端.读取区域(&表.表名, &范围)?;
            let 旧矩阵 = self.已同步矩阵.get(&表.表名);
            let Some((主键索引, 主键列)) = 表
                .列列表
                .iter()
                .enumerate()
                .find(|(_, 列)| matches!(列.角色, 列角色::主键 | 列角色::自增主键))
            else {
                continue;
            };

            // 按主键建立旧快照索引（彻底免疫用户在 GridCraft 中整行删除上移或排序）
            let 旧行按主键: HashMap<&str, &Vec<String>> = 旧矩阵
                .into_iter()
                .flat_map(|m| m.iter())
                .filter_map(|行| {
                    let 主键文本 = 行.get(主键索引).map(String::as_str).unwrap_or("");
                    (!主键文本.is_empty()).then_some((主键文本, 行))
                })
                .collect();

            let mut 现存主键集: HashSet<String> = HashSet::new();
            let mut 末尾已遇空行 = false;

            // 1. 扫描当前非空行：按主键识别「新增行」与「修改行」；表尾隔空行后的杂项一律禁止并清理
            for (偏移, 行文本) in 当前矩阵.iter().enumerate() {
                let 表格行号 = 偏移 + 2;
                let 规范行: Vec<String> = (0..表.列列表.len())
                    .map(|i| 行文本.get(i).cloned().unwrap_or_default().trim().to_string())
                    .collect();

                if 规范行.iter().all(String::is_empty) {
                    if 偏移 >= 已有行数 {
                        末尾已遇空行 = true;
                    }
                    continue;
                }

                // 禁止在受管数据表下方隔空行填写总计/杂项：自动清空并提示
                if 偏移 >= 已有行数 && 末尾已遇空行 {
                    for 列号 in 0..表.列列表.len() {
                        if !规范行[列号].is_empty() {
                            let 地址 = format!("{}{}", 列索引转字母(列号), 表格行号);
                            let _ = self.表格端.写入单元格(&表.表名, &地址, "");
                        }
                    }
                    事件列表.push(同步事件::服务端拒绝 {
                        表名: 表.表名.clone(),
                        行号: 表格行号,
                        原因: "禁止在受管表下方隔空行填写汇总或杂项，请移至右侧自由区或独立工作表"
                            .into(),
                    });
                    continue;
                }

                let 当前主键 = 规范行.get(主键索引).map(String::as_str).unwrap_or("");
                if !当前主键.is_empty() {
                    现存主键集.insert(当前主键.to_string());
                }

                let 旧行 = (!当前主键.is_empty())
                    .then(|| 旧行按主键.get(当前主键).copied())
                    .flatten();

                if !输入列已变化(表, &规范行, 旧行) {
                    continue;
                }

                match 构造写入参数(表, &规范行) {
                    Err(原因) => {
                        事件列表.push(同步事件::服务端拒绝 {
                            表名: 表.表名.clone(),
                            行号: 表格行号,
                            原因: 原因.to_string(),
                        });
                    }
                    Ok(参数列表) => {
                        let 事务名 = format!("upsert_{}", 转蛇形命名(&表.表名));
                        match self.服务端.调用事务(&事务名, &参数列表) {
                            Ok(()) => {
                                事件列表.push(同步事件::上行提交成功 {
                                    表名: 表.表名.clone(),
                                    行号: 表格行号,
                                });
                            }
                            Err(错误) => {
                                let 原因 = 错误.to_string();
                                if let Some(表状态) = self.表状态集合.get_mut(&表.表名) {
                                    表状态.行级错误.insert(format!("row_{表格行号}"), 原因.clone());
                                }
                                事件列表.push(同步事件::服务端拒绝 {
                                    表名: 表.表名.clone(),
                                    行号: 表格行号,
                                    原因,
                                });
                            }
                        }
                    }
                }
            }

            // 2. 对比「旧主键集合 - 现存主键集合」，精准定位真正被删除的记录
            if let Some(旧行列表) = 旧矩阵 {
                for (旧偏移, 旧行数据) in 旧行列表.iter().enumerate() {
                    let 旧主键文本 = 旧行数据.get(主键索引).map(String::as_str).unwrap_or("");
                    if 旧主键文本.is_empty() || 现存主键集.contains(旧主键文本) {
                        continue;
                    }
                    let 原表格行号 = 旧偏移 + 2;
                    match 解析单元格类型(主键列.类型, &主键列.列名, 旧主键文本) {
                        Ok(主键值) => {
                            let 事务名 = format!("delete_{}", 转蛇形命名(&表.表名));
                            match self.服务端.调用事务(&事务名, &[主键值]) {
                                Ok(()) => {
                                    事件列表.push(同步事件::上行删除成功 {
                                        表名: 表.表名.clone(),
                                        行号: 原表格行号,
                                    });
                                }
                                Err(错误) => {
                                    let 原因 = 错误.to_string();
                                    if let Some(表状态) = self.表状态集合.get_mut(&表.表名) {
                                        表状态.行级错误.insert(format!("row_{原表格行号}"), 原因.clone());
                                    }
                                    事件列表.push(同步事件::服务端拒绝 {
                                        表名: 表.表名.clone(),
                                        行号: 原表格行号,
                                        原因,
                                    });
                                }
                            }
                        }
                        Err(原因) => {
                            事件列表.push(同步事件::服务端拒绝 {
                                表名: 表.表名.clone(),
                                行号: 原表格行号,
                                原因: 原因.to_string(),
                            });
                        }
                    }
                }
            }
        }
        Ok(事件列表)
    }
}

/// 仅对比 `列模式::输入` 的列，判断该行是否被用户在 GridCraft 中修改或新增。
fn 输入列已变化(表: &表定义, 新行: &[String], 旧行: Option<&Vec<String>>) -> bool {
    let Some(旧行) = 旧行 else {
        // 新增行：所有核心必填输入列填齐时触发提交（由表头热新增的扩展字符串列如“备注/签字”允许留空）
        return 表.列列表.iter().enumerate().all(|(i, 列)| {
            let 允许留空 = 列.角色 == 列角色::自增主键
                || (列.类型 == 列类型::字符串
                    && 列.角色 == 列角色::普通列
                    && 列.备注.as_deref() == Some("由 GridCraft 表头热新增"));
            if 列.模式 != 列模式::输入 || 允许留空 {
                true
            } else {
                !新行[i].is_empty()
            }
        });
    };
    表.列列表
        .iter()
        .enumerate()
        .filter(|(_, 列)| 列.模式 == 列模式::输入)
        .any(|(i, _)| 新行.get(i) != 旧行.get(i))
}

/// 按表定义中的输入列顺序，将单元格文本解析为强类型 JSON 参数数组。
pub fn 构造写入参数(表: &表定义, 行文本: &[String]) -> Result<Vec<Value>> {
    表.列列表
        .iter()
        .enumerate()
        .filter(|(_, 列)| 列.模式 == 列模式::输入)
        .map(|(i, 列)| {
            let 原始 = 行文本.get(i).map(String::as_str).unwrap_or("").trim();
            if 列.角色 == 列角色::自增主键 && 原始.is_empty() {
                return Ok(Value::from(0_u64));
            }
            解析单元格类型(列.类型, &列.列名, 原始)
        })
        .collect()
}

fn 解析单元格类型(类型: 列类型, 列名: &str, 文本: &str) -> Result<Value> {
    match 类型 {
        列类型::字符串 => Ok(Value::String(文本.to_string())),
        列类型::整数64 => {
            let 值 = 文本
                .parse::<i64>()
                .or_else(|_| 文本.parse::<f64>().map(|f| f as i64))
                .map_err(|_| anyhow::anyhow!("列 `{列名}` 需要整数，实际为 `{文本}`"))?;
            Ok(Value::from(值))
        }
        列类型::无符号64 => {
            let 值 = 文本
                .parse::<u64>()
                .or_else(|_| 文本.parse::<f64>().map(|f| f as u64))
                .map_err(|_| anyhow::anyhow!("列 `{列名}` 需要非负整数，实际为 `{文本}`"))?;
            Ok(Value::from(值))
        }
        列类型::浮点64 => {
            let 值 = 文本
                .parse::<f64>()
                .map_err(|_| anyhow::anyhow!("列 `{列名}` 需要浮点数，实际为 `{文本}`"))?;
            Ok(Value::from(值))
        }
        列类型::布尔 => match 文本.to_ascii_lowercase().as_str() {
            "true" | "1" | "是" => Ok(Value::Bool(true)),
            "false" | "0" | "否" => Ok(Value::Bool(false)),
            _ => bail!("列 `{列名}` 需要布尔值，实际为 `{文本}`"),
        },
    }
}

/// 从工作簿架构中自动推导 GridCraft 下拉列表规则：
/// 1. 跨表 `XLOOKUP([@外键], 源表[源列], ...)` → 动态引用 `=源表!$列$2:$列$500`；
/// 2. 校验规则 `=OR([@列]="A", [@列]="B", ...)` → 静态枚举 `"A,B,..."`。
fn 推导下拉列表规则(架构: &工作簿架构) -> Vec<(String, usize, String, String, String)> {
    let mut 结果 = Vec::new();
    let mut 已配置 = std::collections::HashSet::new();

    for 表 in &架构.表列表 {
        // 1. 扫描所有列公式里的 XLOOKUP 外键关系
        for 列 in &表.列列表 {
            let Some(ref 公式) = 列.公式 else { continue };
            let Ok(语法树) = 解析公式(公式) else { continue };
            let mut 外键列表 = Vec::new();
            收集外键查找(&语法树, &mut 外键列表);
            for (本表外键列, 源表名, 源列名) in 外键列表 {
                let Some(目标列索引) = 表.列列表.iter().position(|c| c.列名 == 本表外键列) else {
                    continue;
                };
                if !已配置.insert((表.表名.clone(), 目标列索引)) {
                    continue;
                }
                let Some(源表) = 架构.按上下文解析表(表, &源表名) else { continue };
                let Some(源列索引) = 源表.列列表.iter().position(|c| c.列名 == 源列名) else {
                    continue;
                };
                let 源列字母 = 列索引转字母(源列索引);
                let 公式来源 = format!("={}!${源列字母}$2:${源列字母}$500", 源表.表名);
                结果.push((
                    表.表名.clone(),
                    目标列索引,
                    公式来源,
                    format!("无效{本表外键列}"),
                    format!("请从 {源表名}[{源列名}] 已有记录中选择"),
                ));
            }
        }

        // 2. 扫描校验规则里的 OR([@列] = "选项1", [@列] = "选项2", ...)
        for 规则 in &表.规则列表 {
            if 规则.类别 != 规则类别::校验 {
                continue;
            }
            let Ok(语法树) = 解析公式(&规则.公式) else { continue };
            if let Some((列名, 选项列表)) = 提取等值枚举(&语法树) {
                if let Some(目标列索引) = 表.列列表.iter().position(|c| c.列名 == 列名) {
                    if 已配置.insert((表.表名.clone(), 目标列索引)) {
                        let 枚举文本 = 选项列表.join(",");
                        结果.push((
                            表.表名.clone(),
                            目标列索引,
                            format!("\"{枚举文本}\""),
                            format!("无效{列名}"),
                            format!("请从以下选项中选择：{枚举文本}"),
                        ));
                    }
                }
            }
        }
    }

    结果
}

fn 收集外键查找(节点: &表达式, 输出: &mut Vec<(String, String, String)>) {
    match 节点 {
        表达式::一元 { 内部, .. } => 收集外键查找(内部, 输出),
        表达式::二元 { 左, 右, .. } => {
            收集外键查找(左, 输出);
            收集外键查找(右, 输出);
        }
        表达式::函数调用 { 函数名, 参数列表 } => {
            if 函数名 == "XLOOKUP" && 参数列表.len() >= 3 {
                if let (
                    表达式::当前行列(外键列),
                    表达式::跨表列 { 表名, 列名 },
                ) = (&参数列表[0], &参数列表[1])
                {
                    输出.push((外键列.clone(), 表名.clone(), 列名.clone()));
                }
            }
            参数列表.iter().for_each(|参数| 收集外键查找(参数, 输出));
        }
        _ => {}
    }
}

fn 提取等值枚举(节点: &表达式) -> Option<(String, Vec<String>)> {
    let 表达式::函数调用 { 函数名, 参数列表 } = 节点 else {
        return None;
    };
    if 函数名 != "OR" || 参数列表.is_empty() {
        return None;
    }
    let mut 目标列名: Option<String> = None;
    let mut 选项列表 = Vec::new();
    for 参数 in 参数列表 {
        let 表达式::二元 {
            运算: 二元运算::等于,
            左,
            右,
        } = 参数
        else {
            return None;
        };
        let (列名, 值) = match (左.as_ref(), 右.as_ref()) {
            (表达式::当前行列(列), 表达式::字面量(字面量::字符串(文本)))
            | (表达式::字面量(字面量::字符串(文本)), 表达式::当前行列(列)) => (列, 文本),
            _ => return None,
        };
        if let Some(ref 已有) = 目标列名 {
            if 已有 != 列名 {
                return None;
            }
        } else {
            目标列名 = Some(列名.clone());
        }
        选项列表.push(值.clone());
    }
    目标列名.map(|列| (列, 选项列表))
}

/// 根据 GridCraft 受管工作表第 1 行表头与第 2 行公式按边界约定演进单表定义：
/// - 表头为空：自由区，忽略；
/// - 表头以 `#` 开头：本地注释/草稿列，不发布到服务器；
/// - 第 2 行以 `=` 开头：自动识别为公式列（支持 `=[@金额]*113/100` 与 `=E2*113/100`），自动推导类型与模式；
/// - 其余非空表头：已有列保留原定义，新增列默认为 `字符串` + `输入`。
pub fn 从表头与公式演进单表(
    完整架构: &工作簿架构,
    旧表: &表定义,
    表头行: &[String],
    第二行公式: &[String],
) -> 表定义 {
    let mut 新列列表: Vec<列定义> = Vec::new();
    for (列索引, 原始表头) in 表头行.iter().enumerate() {
        let 列名 = 原始表头.trim();
        if 列名.is_empty() || 列名.starts_with('#') {
            continue;
        }
        let 原始公式 = 第二行公式.get(列索引).map(String::as_str).unwrap_or("").trim();
        if 原始公式.starts_with('=') {
            let 规范公式 = 规范化第二行公式(原始公式, 表头行);
            let 临时表 = 表定义 {
                域: 旧表.域.clone(),
                区: 旧表.区.clone(),
                表名: 旧表.表名.clone(),
                列列表: 旧表.列列表.iter().chain(新列列表.iter()).cloned().collect(),
                规则列表: 旧表.规则列表.clone(),
            };
            let 推导类型 = 推导公式返回类型(完整架构, &临时表, &规范公式).unwrap_or(列类型::整数64);
            let 模式 = if 公式为增量聚合(&规范公式) {
                列模式::增量聚合
            } else {
                列模式::响应式
            };
            新列列表.push(列定义 {
                列名: 列名.to_string(),
                类型: 推导类型,
                角色: 列角色::普通列,
                模式,
                公式: Some(规范公式),
                备注: Some("由 GridCraft 公式热演进".into()),
            });
        } else if let Some(旧列) = 旧表.查找列(列名) {
            新列列表.push(旧列.clone());
        } else {
            新列列表.push(列定义 {
                列名: 列名.to_string(),
                类型: 列类型::字符串,
                角色: 列角色::普通列,
                模式: 列模式::输入,
                公式: None,
                备注: Some("由 GridCraft 表头热新增".into()),
            });
        }
    }

    表定义 {
        域: 旧表.域.clone(),
        区: 旧表.区.clone(),
        表名: 旧表.表名.clone(),
        列列表: 新列列表,
        规则列表: 旧表.规则列表.clone(),
    }
}

/// 判断工作表名是否为「用户自建自由表」：
/// - 以 `#` 开头（如 `#经营看板`、`#草稿`）：明确为用户自建表，永不发布到服务器；
/// - 以 `_` 开头（如 `_SheetDB`、`_sheetdb_meta`）：内部系统表，不作为业务表自动建表。
pub fn 是用户自建自由表(工作表名: &str) -> bool {
    let 裁剪 = 工作表名.trim();
    裁剪.is_empty() || 裁剪.starts_with('#') || 裁剪.starts_with('_')
}

/// 从新建的非 `#` 工作表的第 1 行表头与第 2 行样例/公式推断新表定义（忽略空表头与 `#` 注释列）。
/// 若该表尚无任何有效受管表头（如刚点 `+` 建出的空白表），返回 `None`。
pub fn 从表头与公式构建新表(
    架构: &工作簿架构,
    表名: &str,
    表头行: &[String],
    第二行公式: &[String],
) -> Option<表定义> {
    if 是用户自建自由表(表名) {
        return None;
    }

    let 有效列对: Vec<(usize, String)> = 表头行
        .iter()
        .enumerate()
        .filter_map(|(列索引, 原始名)| {
            let 裁剪 = 原始名.trim();
            if 裁剪.is_empty() || 裁剪.starts_with('#') {
                None
            } else {
                Some((列索引, 裁剪.to_string()))
            }
        })
        .collect();
    if 有效列对.is_empty() {
        return None;
    }

    // 先构建输入列骨架，供同表第 2 行公式做类型推导
    let mut 临时列列表: Vec<列定义> = 有效列对
        .iter()
        .enumerate()
        .map(|(顺序, (列索引, 列名))| {
            let 样例 = 第二行公式.get(*列索引).map(|s| s.trim()).unwrap_or("");
            let 是公式 = 样例.starts_with('=');
            let 角色 = if 顺序 == 0 {
                if !是公式 && 样例.is_empty() && (列名.ends_with("号") || 列名.eq_ignore_ascii_case("id")) {
                    列角色::自增主键
                } else {
                    列角色::主键
                }
            } else {
                列角色::普通列
            };
            let 类型 = if 角色 == 列角色::自增主键 {
                列类型::无符号64
            } else if 是公式 {
                列类型::整数64
            } else {
                推断样例列类型(样例)
            };
            列定义 {
                列名: 列名.clone(),
                类型,
                角色,
                模式: 列模式::输入,
                公式: None,
                备注: Some("由桌面端新建表热发布".to_string()),
            }
        })
        .collect();

    // 再解析第 2 行公式并精确推导返回类型
    let 临时表 = 表定义 {
        域: None,
        区: None,
        表名: 表名.to_string(),
        列列表: 临时列列表.clone(),
        规则列表: Vec::new(),
    };
    let mut 临时架构 = 架构.clone();
    临时架构.表列表.push(临时表.clone());
    for (顺序, (列索引, _)) in 有效列对.iter().enumerate() {
        let 样例 = 第二行公式.get(*列索引).map(|s| s.trim()).unwrap_or("");
        if 样例.starts_with('=') && 顺序 > 0 {
            let 规范公式 = 规范化第二行公式(样例, 表头行);
            let 类型 = 推导公式返回类型(&临时架构, &临时表, &规范公式).unwrap_or(列类型::整数64);
            let 模式 = if 公式为增量聚合(&规范公式) {
                列模式::增量聚合
            } else {
                列模式::响应式
            };
            临时列列表[顺序].类型 = 类型;
            临时列列表[顺序].模式 = 模式;
            临时列列表[顺序].公式 = Some(规范公式);
        }
    }

    Some(表定义 {
        域: None,
        区: None,
        表名: 表名.to_string(),
        列列表: 临时列列表,
        规则列表: Vec::new(),
    })
}

fn 推断样例列类型(样例: &str) -> 列类型 {
    if 样例.is_empty() {
        return 列类型::字符串;
    }
    if 样例.eq_ignore_ascii_case("true") || 样例.eq_ignore_ascii_case("false") {
        return 列类型::布尔;
    }
    if 样例.parse::<i64>().is_ok() {
        return 列类型::整数64;
    }
    if 样例.parse::<f64>().is_ok() {
        return 列类型::浮点64;
    }
    列类型::字符串
}

/// 兼容旧调用的简化入口（不带第 2 行公式）。
pub fn 从表头演进单表(旧表: &表定义, 表头行: &[String]) -> 表定义 {
    let 空架构 = 工作簿架构 {
        模块名: String::new(),
        表列表: vec![旧表.clone()],
    };
    从表头与公式演进单表(&空架构, 旧表, 表头行, &[])
}

/// 把第 2 行的 Excel A1 风格同表引用（如 `=E2 * 113 / 100` 或 `=$E$2*1.13`）
/// 自动规范化为 SheetDB 结构化引用（如 `=[@金额] * 113 / 100`），保留字符串字面量与已有结构化引用不变。
pub fn 规范化第二行公式(公式: &str, 表头行: &[String]) -> String {
    let 字符集: Vec<char> = 公式.chars().collect();
    let mut 结果 = String::with_capacity(公式.len() + 16);
    let mut i = 0;
    let mut 在引号内 = false;

    while i < 字符集.len() {
        let ch = 字符集[i];
        if ch == '"' {
            在引号内 = !在引号内;
            结果.push(ch);
            i += 1;
            continue;
        }
        if !在引号内 && (ch == '$' || ch.is_ascii_alphabetic()) {
            let 前一字符合法 = i == 0
                || !matches!(
                    字符集[i - 1],
                    'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '@' | '[' | '.' | '!'
                ) && 字符集[i - 1].is_ascii();
            if 前一字符合法 {
                let mut j = i;
                if 字符集.get(j) == Some(&'$') {
                    j += 1;
                }
                let 字母起 = j;
                while j < 字符集.len() && 字符集[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let 字母止 = j;
                if 字母止 > 字母起 && 字母止 - 字母起 <= 2 {
                    if 字符集.get(j) == Some(&'$') {
                        j += 1;
                    }
                    if 字符集.get(j) == Some(&'2') {
                        let 后一字符 = 字符集.get(j + 1).copied();
                        let 后一字符合法 = 后一字符.is_none_or(|c| {
                            !c.is_alphanumeric() && c != '_' && c != '(' && c != '[' && c != '!'
                        });
                        if 后一字符合法 {
                            let 列字母: String = 字符集[字母起..字母止].iter().collect();
                            if let Some(列索引) = 字母转列索引(&列字母) {
                                if let Some(列名) = 表头行
                                    .get(列索引)
                                    .map(|s| s.trim())
                                    .filter(|s| !s.is_empty() && !s.starts_with('#'))
                                {
                                    结果.push_str(&format!("[@{列名}]"));
                                    i = j + 1;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
        }
        结果.push(ch);
        i += 1;
    }
    结果
}

fn 公式转为第二行展示(公式: &str, 表: &表定义) -> String {
    let mut 结果 = 公式.to_string();
    for (列号, 列) in 表.列列表.iter().enumerate() {
        let 结构引用 = format!("[@{}]", 列.列名);
        let 格引用 = format!("{}2", 列索引转字母(列号));
        结果 = 结果.replace(&结构引用, &格引用);
    }
    结果
}

fn row_offset(表格行号: usize) -> usize {
    表格行号.saturating_sub(2)
}

fn 对齐推送行(表: &表定义, 原始行: &Value) -> Vec<String> {
    match 原始行 {
        Value::Object(映射) => 表
            .列列表
            .iter()
            .map(|列| 映射.get(&列.列名).map(|值| 按列名格式化单元格文本(&列.列名, 值)).unwrap_or_default())
            .collect(),
        Value::Array(数组) => 表
            .列列表
            .iter()
            .enumerate()
            .map(|(i, 列)| 数组.get(i).map(|值| 按列名格式化单元格文本(&列.列名, 值)).unwrap_or_default())
            .collect(),
        _ => vec![String::new(); 表.列列表.len()],
    }
}

fn 字母转列索引(字母: &str) -> Option<usize> {
    let mut 值 = 0_usize;
    for ch in 字母.chars() {
        if !ch.is_ascii_alphabetic() {
            return None;
        }
        值 = 值 * 26 + (ch.to_ascii_uppercase() as usize - 'A' as usize + 1);
    }
    值.checked_sub(1)
}

fn 公式为增量聚合(公式: &str) -> bool {
    let 大写 = 公式.to_ascii_uppercase();
    ["SUMIFS(", "COUNTIFS(", "AVERAGEIFS(", "MINIFS(", "MAXIFS("]
        .iter()
        .any(|关键字| 大写.contains(关键字))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 表头演进忽略空列与井号注释列() {
        let 旧表 = 表定义 {
            域: None,
            区: None,
            表名: "商品表".into(),
            列列表: vec![
                列定义 {
                    列名: "商品编码".into(),
                    类型: 列类型::字符串,
                    角色: 列角色::主键,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
                列定义 {
                    列名: "单价".into(),
                    类型: 列类型::整数64,
                    角色: 列角色::普通列,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
            ],
            规则列表: vec![],
        };

        let 表头 = vec![
            "商品编码".into(),
            "单价".into(),
            "备注".into(),
            "#本地草稿".into(),
            "".into(),
            "   ".into(),
            "#个人计算".into(),
        ];

        let 新表 = 从表头演进单表(&旧表, &表头);
        let 列名们: Vec<&str> = 新表.列列表.iter().map(|c| c.列名.as_str()).collect();
        assert_eq!(列名们, vec!["商品编码", "单价", "备注"]);
        assert_eq!(新表.列列表[2].类型, 列类型::字符串);
        assert_eq!(新表.列列表[2].模式, 列模式::输入);
    }

    #[test]
    fn 第二行公式自动规范化并推导响应式公式列类型() {
        let 旧表 = 表定义 {
            域: None,
            区: None,
            表名: "出入库流水".into(),
            列列表: vec![
                列定义 {
                    列名: "单据号".into(),
                    类型: 列类型::无符号64,
                    角色: 列角色::自增主键,
                    模式: 列模式::输入,
                    公式: None,
                    备注: None,
                },
                列定义 {
                    列名: "金额".into(),
                    类型: 列类型::整数64,
                    角色: 列角色::普通列,
                    模式: 列模式::响应式,
                    公式: Some("=100".into()),
                    备注: None,
                },
            ],
            规则列表: vec![],
        };
        let 架构 = 工作簿架构 {
            模块名: "t".into(),
            表列表: vec![旧表.clone()],
        };
        let 表头 = vec!["单据号".into(), "金额".into(), "含税金额".into()];
        let 第二行公式 = vec!["1".into(), "100".into(), "=B2 * 113 / 100".into()];

        let 新表 = 从表头与公式演进单表(&架构, &旧表, &表头, &第二行公式);
        assert_eq!(新表.列列表.len(), 3);
        let 含税列 = &新表.列列表[2];
        assert_eq!(含税列.列名, "含税金额");
        assert_eq!(含税列.类型, 列类型::整数64);
        assert_eq!(含税列.模式, 列模式::响应式);
        assert_eq!(含税列.公式.as_deref(), Some("=[@金额] * 113 / 100"));
    }

    #[test]
    fn 井号开头工作表视为用户自建表而普通表自动识别建表() {
        let 空架构 = 工作簿架构 {
            模块名: "parkwise".into(),
            表列表: vec![],
        };
        let 表头 = vec!["工单号".into(), "房间号".into(), "维修费".into(), "#内部备注".into()];
        let 第二行 = vec!["".into(), "A座-301".into(), "350".into(), "仅本地可见".into()];

        assert!(是用户自建自由表("#经营看板"));
        assert!(从表头与公式构建新表(&空架构, "#经营看板", &表头, &第二行).is_none());
        assert!(从表头与公式构建新表(&空架构, "Sheet2", &[], &[]).is_none());

        let 新表 = 从表头与公式构建新表(&空架构, "报修工单", &表头, &第二行)
            .expect("普通工作表应被识别为新受管表");
        let 列名们: Vec<&str> = 新表.列列表.iter().map(|c| c.列名.as_str()).collect();
        assert_eq!(列名们, vec!["工单号", "房间号", "维修费"]);
        assert_eq!(新表.列列表[0].角色, 列角色::自增主键);
        assert_eq!(新表.列列表[0].类型, 列类型::无符号64);
        assert_eq!(新表.列列表[1].类型, 列类型::字符串);
        assert_eq!(新表.列列表[2].类型, 列类型::整数64);
    }
}
