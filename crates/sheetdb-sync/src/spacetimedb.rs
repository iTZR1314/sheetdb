//! SpacetimeDB 2.x 零依赖 HTTP/1.1 客户端：支持中文表名 SQL 查询与中文 Reducer 事务调用。

use std::io::{Read, Write};
use std::net::TcpStream;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;

/// 单次 SQL 查询返回的表快照。
#[derive(Debug, Clone, PartialEq)]
pub struct 表快照 {
    pub 列名列表: Vec<String>,
    pub 行列表: Vec<Vec<Value>>,
}

/// SpacetimeDB 2.x HTTP/1.1 客户端。
#[derive(Debug, Clone)]
pub struct Spacetime客户端 {
    主机端口: String,
    库名: String,
    认证令牌: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Sql结果块 {
    schema: Sql架构,
    rows: Vec<Vec<Value>>,
}

#[derive(Debug, Deserialize)]
struct Sql架构 {
    elements: Vec<Sql列元信息>,
}

#[derive(Debug, Deserialize)]
struct Sql列元信息 {
    name: Sql可选名,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Sql可选名 {
    带选项 { some: String },
    直接文本(String),
    无名 {},
}

impl Sql可选名 {
    fn 转为列名(self, 索引: usize) -> String {
        match self {
            Self::带选项 { some } | Self::直接文本(some) => some,
            Self::无名 {} => format!("col_{索引}"),
        }
    }
}

impl Spacetime客户端 {
    pub fn 新建(服务地址: impl Into<String>, 库名: impl Into<String>, 认证令牌: Option<String>) -> Self {
        let 原始 = 服务地址.into();
        let 去协议 = 原始
            .trim()
            .trim_end_matches('/')
            .strip_prefix("http://")
            .unwrap_or_else(|| 原始.trim().trim_end_matches('/'));
        let 主机端口 = if 去协议.contains(':') {
            去协议.to_string()
        } else {
            format!("{去协议}:80")
        };
        Self {
            主机端口,
            库名: 库名.into(),
            认证令牌,
        }
    }

    /// 检测服务端 `/v1/ping` 是否可达。
    pub fn 探测连通性(&self) -> Result<()> {
        let (状态码, 正文) = self.发送请求("GET", "/v1/ping", None, "")?;
        if 状态码 != 200 {
            bail!("SpacetimeDB /v1/ping 返回异常状态码 {状态码}：{正文}");
        }
        Ok(())
    }

    /// 执行 `SELECT * FROM <表访问器名>` 拉取整张表快照。
    pub fn 查询全表(&self, 表访问器名: &str) -> Result<表快照> {
        let 路径 = format!("/v1/database/{}/sql", 百分号编码(&self.库名));
        let sql = format!("SELECT * FROM {表访问器名}");
        let (状态码, 正文) = self.发送请求("POST", &路径, Some("text/plain; charset=utf-8"), &sql)?;
        if !(200..300).contains(&状态码) {
            bail!("SQL 查询 `{sql}` 失败（HTTP {状态码}）：{}", 正文.trim());
        }

        let 块列表: Vec<Sql结果块> = serde_json::from_str(&正文)
            .with_context(|| format!("解析 SQL `{sql}` 的 JSON 响应失败：{正文}"))?;
        let Some(首块) = 块列表.into_iter().next() else {
            return Ok(表快照 {
                列名列表: Vec::new(),
                行列表: Vec::new(),
            });
        };

        let 列名列表 = 首块
            .schema
            .elements
            .into_iter()
            .enumerate()
            .map(|(索引, 元素)| 元素.name.转为列名(索引))
            .collect();

        Ok(表快照 {
            列名列表,
            行列表: 首块.rows,
        })
    }

    /// 从服务端内置 `_sheetdb_meta` 表零配置拉取完整的 `工作簿架构`。
    pub fn 拉取服务端架构(&self) -> Result<sheetdb_ir::工作簿架构> {
        let 快照 = self.查询全表("_sheetdb_meta")?;
        let 键位 = 快照
            .列名列表
            .iter()
            .position(|列| 列 == "key")
            .unwrap_or(0);
        let 值位 = 快照
            .列名列表
            .iter()
            .position(|列| 列 == "value")
            .unwrap_or(1);

        let 架构文本 = 快照
            .行列表
            .iter()
            .find(|行| 行.get(键位).and_then(Value::as_str) == Some("schema_json"))
            .and_then(|行| 行.get(值位).and_then(Value::as_str))
            .context("服务端 `_sheetdb_meta` 中未找到 `schema_json`（请使用最新版 sheetdb deploy 发布）")?;

        serde_json::from_str(架构文本).context("解析服务端 `_sheetdb_meta` 中的工作簿架构 JSON 失败")
    }

    /// 调用服务端 Reducer（支持中文 Reducer 名，参数为 JSON 数组）。
    pub fn 调用事务(&self, 事务名: &str, 参数列表: &[Value]) -> Result<()> {
        let 路径 = format!(
            "/v1/database/{}/call/{}",
            百分号编码(&self.库名),
            百分号编码(事务名)
        );
        let 请求体 = serde_json::to_string(&Value::Array(参数列表.to_vec()))?;
        let (状态码, 正文) = self.发送请求("POST", &路径, Some("application/json"), &请求体)?;
        if !(200..300).contains(&状态码) {
            bail!("{}", 正文.trim());
        }
        Ok(())
    }

    fn 发送请求(
        &self,
        方法: &str,
        路径: &str,
        内容类型: Option<&str>,
        正文: &str,
    ) -> Result<(u16, String)> {
        let mut 流 = TcpStream::connect(&self.主机端口)
            .with_context(|| format!("无法连接 SpacetimeDB 服务 {}", self.主机端口))?;

        let mut 报文 = format!(
            "{方法} {路径} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.主机端口,
            正文.len()
        );
        if let Some(类型) = 内容类型 {
            报文.push_str(&format!("Content-Type: {类型}\r\n"));
        }
        if let Some(ref 令牌) = self.认证令牌 {
            报文.push_str(&format!("Authorization: Bearer {令牌}\r\n"));
        }
        报文.push_str("\r\n");

        流.write_all(报文.as_bytes())?;
        if !正文.is_empty() {
            流.write_all(正文.as_bytes())?;
        }
        流.flush()?;

        let mut 响应字节 = Vec::new();
        流.read_to_end(&mut 响应字节)?;
        解析Http响应(&响应字节)
    }
}

fn 解析Http响应(原始字节: &[u8]) -> Result<(u16, String)> {
    let 分隔位置 = 原始字节
        .windows(4)
        .position(|窗口| 窗口 == b"\r\n\r\n")
        .context("SpacetimeDB 返回了不完整的 HTTP 响应头")?;
    let 头部文本 = std::str::from_utf8(&原始字节[..分隔位置]).context("HTTP 响应头非 UTF-8")?;
    let 状态行 = 头部文本.lines().next().context("HTTP 响应缺少状态行")?;
    let 状态码: u16 = 状态行
        .split_whitespace()
        .nth(1)
        .context("HTTP 状态行缺少状态码")?
        .parse()
        .context("HTTP 状态码解析失败")?;

    let 原始体 = &原始字节[分隔位置 + 4..];
    let 是否分块 = 头部文本
        .lines()
        .any(|行| 行.to_ascii_lowercase().starts_with("transfer-encoding:") && 行.to_ascii_lowercase().contains("chunked"));

    let 解码体 = if 是否分块 {
        解码分块正文(原始体)?
    } else {
        原始体.to_vec()
    };
    let 正文 = String::from_utf8(解码体).context("HTTP 响应正文非 UTF-8")?;
    Ok((状态码, 正文))
}

fn 解码分块正文(mut 剩余: &[u8]) -> Result<Vec<u8>> {
    let mut 输出 = Vec::new();
    while let Some(行尾) = 剩余.windows(2).position(|窗口| 窗口 == b"\r\n") {
        let 长度文本 = std::str::from_utf8(&剩余[..行尾])?.split(';').next().unwrap_or("").trim();
        let 块长度 = usize::from_str_radix(长度文本, 16).context("无效 chunked 长度")?;
        剩余 = &剩余[行尾 + 2..];
        if 块长度 == 0 {
            break;
        }
        if 剩余.len() < 块长度 {
            bail!("chunked 响应体截断");
        }
        输出.extend_from_slice(&剩余[..块长度]);
        剩余 = 剩余[块长度..].strip_prefix(b"\r\n").unwrap_or(&剩余[块长度..]);
    }
    Ok(输出)
}

/// 登录 `sheetdb-auth` 后获取的真实 SpacetimeDB ES256 身份会话。
#[derive(Debug, Clone)]
pub struct 登录会话 {
    pub 账号: String,
    pub 姓名: String,
    pub 部门: String,
    pub identity: String,
    pub token: String,
}

/// 单条角色权限策略。
#[derive(Debug, Clone)]
pub struct 权限策略项 {
    pub 目标路径: String,
    pub 允许查看: bool,
    pub 允许新增: bool,
    pub 允许修改: bool,
    pub 允许删除: bool,
    pub 允许发布结构: bool,
}

/// 当前登录用户在目标库中的有效权限快照。
#[derive(Debug, Clone, Default)]
pub struct 用户权限快照 {
    pub 账号: String,
    pub 姓名: String,
    pub 部门: String,
    pub 角色: String,
    pub 启用鉴权: bool,
    pub 策略列表: Vec<权限策略项>,
}

impl 用户权限快照 {
    pub fn 是否管理员(&self) -> bool {
        !self.启用鉴权 || self.角色 == "管理员"
    }

    pub fn 可查看路径(&self, 目标路径: &str) -> bool {
        if self.是否管理员() {
            return true;
        }
        self.策略列表
            .iter()
            .any(|p| p.允许查看 && 权限路径匹配(&p.目标路径, 目标路径))
    }

    pub fn 可写路径(&self, 目标路径: &str) -> bool {
        if self.是否管理员() {
            return true;
        }
        self.策略列表
            .iter()
            .any(|p| (p.允许新增 || p.允许修改) && 权限路径匹配(&p.目标路径, 目标路径))
    }

    pub fn 可发布结构(&self) -> bool {
        if self.是否管理员() {
            return true;
        }
        self.策略列表.iter().any(|p| p.允许发布结构)
    }
}

pub fn 权限路径匹配(模式: &str, 目标: &str) -> bool {
    let p = 模式.trim();
    if p == "*" || p == 目标 {
        return true;
    }
    if let Some(前缀) = p.strip_suffix(".*") {
        return 目标 == 前缀 || 目标.starts_with(&format!("{前缀}."));
    }
    false
}

/// 调用 `sheetdb-auth` `/auth/login` 完成账密校验并拿回真实 SpacetimeDB ES256 JWT。
pub fn 登录认证服务(认证地址: &str, 账号: &str, 密码: &str) -> Result<登录会话> {
    let 去掉协议 = 认证地址
        .trim()
        .strip_prefix("http://")
        .or_else(|| 认证地址.trim().strip_prefix("https://"))
        .unwrap_or(认证地址.trim());
    let 主机端口 = 去掉协议.split('/').next().unwrap_or(去掉协议);
    let mut 流 = TcpStream::connect(主机端口)
        .with_context(|| format!("无法连接认证服务 {主机端口}"))?;
    let 正文 = serde_json::json!({ "账号": 账号, "密码": 密码 }).to_string();
    let 报文 = format!(
        "POST /auth/login HTTP/1.1\r\nHost: {主机端口}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{正文}",
        正文.len()
    );
    流.write_all(报文.as_bytes())?;
    流.flush()?;
    let mut 响应字节 = Vec::new();
    流.read_to_end(&mut 响应字节)?;
    let (状态码, 响应正文) = 解析Http响应(&响应字节)?;
    let 值: Value = serde_json::from_str(&响应正文)
        .with_context(|| format!("认证服务返回非法 JSON：{响应正文}"))?;
    if 状态码 != 200 || 值.get("ok").and_then(Value::as_bool) != Some(true) {
        let 错误 = 值.get("error").and_then(Value::as_str).unwrap_or("登录失败");
        bail!("{错误}");
    }
    Ok(登录会话 {
        账号: 值.get("账号").and_then(Value::as_str).unwrap_or(账号).to_string(),
        姓名: 值.get("姓名").and_then(Value::as_str).unwrap_or(账号).to_string(),
        部门: 值.get("部门").and_then(Value::as_str).unwrap_or("").to_string(),
        identity: 值.get("identity").and_then(Value::as_str).context("缺少 identity")?.to_string(),
        token: 值.get("token").and_then(Value::as_str).context("缺少 token")?.to_string(),
    })
}

impl Spacetime客户端 {
    /// 查询当前登录 identity 在目标库中的角色与权限策略（若库未启用 `_sheetdb_users` 则视为开放模式）。
    pub fn 查询当前用户权限(&self, identity: &str) -> Result<用户权限快照> {
        let Ok(用户表) = self.查询全表("sheetdb_users") else {
            return Ok(用户权限快照::default());
        };
        if 用户表.行列表.is_empty() {
            return Ok(用户权限快照::default());
        }
        let 找列 = |表: &表快照, 名: &str| 表.列名列表.iter().position(|c| c == 名);
        let id列 = 找列(&用户表, "identity").unwrap_or(0);
        let 账号列 = 找列(&用户表, "账号").unwrap_or(1);
        let 姓名列 = 找列(&用户表, "姓名").unwrap_or(2);
        let 部门列 = 找列(&用户表, "部门").unwrap_or(3);
        let 角色列 = 找列(&用户表, "角色").unwrap_or(4);
        let 状态列 = 找列(&用户表, "状态").unwrap_or(5);

        let 匹配行 = 用户表.行列表.iter().find(|行| {
            行.get(id列).and_then(Value::as_str) == Some(identity)
        });
        let Some(行) = 匹配行 else {
            bail!("当前账号尚未加入该数据库的角色成员表，请联系管理员授权");
        };
        let 状态 = 行.get(状态列).and_then(Value::as_str).unwrap_or("正常");
        if 状态 != "正常" {
            bail!("该账号在本库已被禁用");
        }
        let 角色 = 行.get(角色列).and_then(Value::as_str).unwrap_or("").to_string();
        let mut 策略列表 = Vec::new();
        if let Ok(策略表) = self.查询全表("sheetdb_policies") {
            let p角色 = 找列(&策略表, "角色").unwrap_or(1);
            let p路径 = 找列(&策略表, "目标路径").unwrap_or(2);
            let p看 = 找列(&策略表, "允许查看").unwrap_or(3);
            let p增 = 找列(&策略表, "允许新增").unwrap_or(4);
            let p改 = 找列(&策略表, "允许修改").unwrap_or(5);
            let p删 = 找列(&策略表, "允许删除").unwrap_or(6);
            let p发 = 找列(&策略表, "允许发布结构").unwrap_or(7);
            for p行 in &策略表.行列表 {
                if p行.get(p角色).and_then(Value::as_str) == Some(角色.as_str()) {
                    策略列表.push(权限策略项 {
                        目标路径: p行.get(p路径).and_then(Value::as_str).unwrap_or("").to_string(),
                        允许查看: p行.get(p看).and_then(Value::as_bool).unwrap_or(false),
                        允许新增: p行.get(p增).and_then(Value::as_bool).unwrap_or(false),
                        允许修改: p行.get(p改).and_then(Value::as_bool).unwrap_or(false),
                        允许删除: p行.get(p删).and_then(Value::as_bool).unwrap_or(false),
                        允许发布结构: p行.get(p发).and_then(Value::as_bool).unwrap_or(false),
                    });
                }
            }
        }
        Ok(用户权限快照 {
            账号: 行.get(账号列).and_then(Value::as_str).unwrap_or("").to_string(),
            姓名: 行.get(姓名列).and_then(Value::as_str).unwrap_or("").to_string(),
            部门: 行.get(部门列).and_then(Value::as_str).unwrap_or("").to_string(),
            角色,
            启用鉴权: true,
            策略列表,
        })
    }
}

/// 管理员在桌面端维护的单条账号成员记录（映射 `sheetdb_users`）。
#[derive(Debug, Clone)]
pub struct 用户成员行 {
    pub identity: String,
    pub 账号: String,
    pub 姓名: String,
    pub 部门: String,
    pub 角色: String,
    pub 状态: String,
}

/// 管理员在桌面端维护的单条权限策略记录（映射 `sheetdb_policies`）。
#[derive(Debug, Clone)]
pub struct 权限策略行 {
    pub 策略号: u64,
    pub 角色: String,
    pub 目标路径: String,
    pub 允许查看: bool,
    pub 允许新增: bool,
    pub 允许修改: bool,
    pub 允许删除: bool,
    pub 允许发布结构: bool,
}

/// 管理员向 `sheetdb-auth` `/auth/register` 注册新账号并签发真实 SpacetimeDB Identity。
pub fn 注册账号到认证服务(
    认证地址: &str,
    管理密钥: &str,
    账号: &str,
    密码: &str,
    姓名: &str,
    部门: &str,
) -> Result<String> {
    let 去掉协议 = 认证地址
        .trim()
        .strip_prefix("http://")
        .or_else(|| 认证地址.trim().strip_prefix("https://"))
        .unwrap_or(认证地址.trim());
    let 主机端口 = 去掉协议.split('/').next().unwrap_or(去掉协议);
    let mut 流 = TcpStream::connect(主机端口)
        .with_context(|| format!("无法连接认证服务 {主机端口}"))?;
    let 正文 = serde_json::json!({
        "账号": 账号,
        "密码": 密码,
        "姓名": 姓名,
        "部门": 部门,
    })
    .to_string();
    let 报文 = format!(
        "POST /auth/register HTTP/1.1\r\nHost: {主机端口}\r\nContent-Type: application/json\r\nX-Admin-Key: {管理密钥}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{正文}",
        正文.len()
    );
    流.write_all(报文.as_bytes())?;
    流.flush()?;
    let mut 响应字节 = Vec::new();
    流.read_to_end(&mut 响应字节)?;
    let (状态码, 响应正文) = 解析Http响应(&响应字节)?;
    let 值: Value = serde_json::from_str(&响应正文)
        .with_context(|| format!("认证服务返回非法 JSON：{响应正文}"))?;
    if 状态码 != 200 || 值.get("ok").and_then(Value::as_bool) != Some(true) {
        let 错误 = 值.get("error").and_then(Value::as_str).unwrap_or("注册账号失败");
        bail!("{错误}");
    }
    Ok(值
        .get("identity")
        .and_then(Value::as_str)
        .context("认证服务响应缺少 identity")?
        .to_string())
}

impl Spacetime客户端 {
    /// 查询全库 `sheetdb_users` 与 `sheetdb_policies` 供管理员控制台展示。
    pub fn 查询全部用户与策略(&self) -> Result<(Vec<用户成员行>, Vec<权限策略行>)> {
        let 找列 = |表: &表快照, 名: &str| 表.列名列表.iter().position(|c| c == 名);
        let 用户列表 = self
            .查询全表("sheetdb_users")
            .map(|表| {
                let id列 = 找列(&表, "identity").unwrap_or(0);
                let 账号列 = 找列(&表, "账号").unwrap_or(1);
                let 姓名列 = 找列(&表, "姓名").unwrap_or(2);
                let 部门列 = 找列(&表, "部门").unwrap_or(3);
                let 角色列 = 找列(&表, "角色").unwrap_or(4);
                let 状态列 = 找列(&表, "状态").unwrap_or(5);
                表.行列表
                    .iter()
                    .map(|行| 用户成员行 {
                        identity: 行.get(id列).and_then(Value::as_str).unwrap_or("").to_string(),
                        账号: 行.get(账号列).and_then(Value::as_str).unwrap_or("").to_string(),
                        姓名: 行.get(姓名列).and_then(Value::as_str).unwrap_or("").to_string(),
                        部门: 行.get(部门列).and_then(Value::as_str).unwrap_or("").to_string(),
                        角色: 行.get(角色列).and_then(Value::as_str).unwrap_or("").to_string(),
                        状态: 行.get(状态列).and_then(Value::as_str).unwrap_or("正常").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let 策略列表 = self
            .查询全表("sheetdb_policies")
            .map(|表| {
                let 号列 = 找列(&表, "策略号").unwrap_or(0);
                let 角色列 = 找列(&表, "角色").unwrap_or(1);
                let 路径列 = 找列(&表, "目标路径").unwrap_or(2);
                let 看列 = 找列(&表, "允许查看").unwrap_or(3);
                let 增列 = 找列(&表, "允许新增").unwrap_or(4);
                let 改列 = 找列(&表, "允许修改").unwrap_or(5);
                let 删列 = 找列(&表, "允许删除").unwrap_or(6);
                let 发列 = 找列(&表, "允许发布结构").unwrap_or(7);
                表.行列表
                    .iter()
                    .map(|行| 权限策略行 {
                        策略号: 行.get(号列).and_then(Value::as_u64).unwrap_or(0),
                        角色: 行.get(角色列).and_then(Value::as_str).unwrap_or("").to_string(),
                        目标路径: 行.get(路径列).and_then(Value::as_str).unwrap_or("").to_string(),
                        允许查看: 行.get(看列).and_then(Value::as_bool).unwrap_or(false),
                        允许新增: 行.get(增列).and_then(Value::as_bool).unwrap_or(false),
                        允许修改: 行.get(改列).and_then(Value::as_bool).unwrap_or(false),
                        允许删除: 行.get(删列).and_then(Value::as_bool).unwrap_or(false),
                        允许发布结构: 行.get(发列).and_then(Value::as_bool).unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok((用户列表, 策略列表))
    }

    pub fn 保存用户成员(&self, 行: &用户成员行) -> Result<()> {
        self.调用事务(
            "upsert_sheetdb_user",
            &[
                Value::String(行.identity.clone()),
                Value::String(行.账号.clone()),
                Value::String(行.姓名.clone()),
                Value::String(行.部门.clone()),
                Value::String(行.角色.clone()),
                Value::String(行.状态.clone()),
            ],
        )
    }

    pub fn 保存权限策略(&self, 行: &权限策略行) -> Result<()> {
        self.调用事务(
            "upsert_sheetdb_policy",
            &[
                serde_json::json!(行.策略号),
                Value::String(行.角色.clone()),
                Value::String(行.目标路径.clone()),
                Value::Bool(行.允许查看),
                Value::Bool(行.允许新增),
                Value::Bool(行.允许修改),
                Value::Bool(行.允许删除),
                Value::Bool(行.允许发布结构),
            ],
        )
    }

    pub fn 删除权限策略(&self, 策略号: u64) -> Result<()> {
        self.调用事务("delete_sheetdb_policy", &[serde_json::json!(策略号)])
    }
}

/// UTF-8 安全的 URL 路径段百分号编码（用于中文 Reducer 名与库名）。
pub fn 百分号编码(原文: &str) -> String {
    原文.bytes()
        .map(|字节| match 字节 {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (字节 as char).to_string()
            }
            其他 => format!("%{其他:02X}"),
        })
        .collect()
}

/// 将 JSON 单元格值格式化为表格显示文本。
pub fn json值转单元格文本(值: &Value) -> String {
    match 值 {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        其他 => 其他.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 中文事务名百分号编码正确() {
        assert_eq!(
            百分号编码("upsert_出入库流水"),
            "upsert_%E5%87%BA%E5%85%A5%E5%BA%93%E6%B5%81%E6%B0%B4"
        );
        assert_eq!(百分号编码("zh-inventory"), "zh-inventory");
    }

    #[test]
    fn 解析普通与分块_http_响应() {
        let 普通 = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]";
        assert_eq!(解析Http响应(普通).unwrap(), (200, "[]".into()));

        let 分块 = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[]\r\n0\r\n\r\n";
        assert_eq!(解析Http响应(分块).unwrap(), (200, "[]".into()));
    }
}
