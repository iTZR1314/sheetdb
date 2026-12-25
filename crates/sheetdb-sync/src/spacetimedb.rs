//! SpacetimeDB 2.x 零依赖 HTTP/1.1 客户端：支持中文表名 SQL 查询与中文 Reducer 事务调用。

use std::io::{Read, Write};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;
use sheetdb_ir::{列定义, 列模式, 列类型, 列角色, 工作簿架构, 表定义};

use crate::net::{提取路径前缀, 连接地址};

/// 单次 SQL 查询返回的表快照。
#[derive(Debug, Clone, PartialEq)]
pub struct 表快照 {
    pub 列名列表: Vec<String>,
    pub 行列表: Vec<Vec<Value>>,
}

/// SpacetimeDB 2.x HTTP/1.1 客户端（同时支持 `http://` 与 `https://`）。
#[derive(Debug, Clone)]
pub struct Spacetime客户端 {
    服务地址: String,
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
        Self {
            服务地址: 服务地址.into().trim().trim_end_matches('/').to_string(),
            库名: 库名.into(),
            认证令牌,
        }
    }

    /// 调用目标库内置的 `login_with_password(account, password, true)` 事务（适配 ParkWise 生产库直连登录）。
    pub fn 调用库内账密登录(&self, 账号: &str, 密码: &str) -> Result<()> {
        self.调用事务(
            "login_with_password",
            &[
                Value::String(账号.to_string()),
                Value::String(密码.to_string()),
                Value::Bool(true),
            ],
        )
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

    /// 从服务端拉取完整的 `工作簿架构`：
    /// - 优先读取 SheetDB 内置 `_sheetdb_meta` 表；
    /// - 若目标库是外部原生 SpacetimeDB（如真实 ParkWise `yizu-server-yz18m`），自动通过 `/schema?version=9`
    ///   发现并映射其 `my_*` 权限视图或公开表，实现零改动直连联动！
    pub fn 拉取服务端架构(&self) -> Result<工作簿架构> {
        if let Ok(快照) = self.查询全表("_sheetdb_meta") {
            let 键位 = 快照.列名列表.iter().position(|列| 列 == "key").unwrap_or(0);
            let 值位 = 快照.列名列表.iter().position(|列| 列 == "value").unwrap_or(1);
            if let Some(架构文本) = 快照
                .行列表
                .iter()
                .find(|行| 行.get(键位).and_then(Value::as_str) == Some("schema_json"))
                .and_then(|行| 行.get(值位).and_then(Value::as_str))
            {
                return serde_json::from_str(架构文本)
                    .context("解析服务端 `_sheetdb_meta` 中的工作簿架构 JSON 失败");
            }
        }
        self.拉取外部原生架构()
    }

    /// 兼容任意非 SheetDB 编译的原生 SpacetimeDB 2.x 数据库：通过 `/v1/database/<db>/schema?version=9`
    /// 自动发现其视图与公开表（对 ParkWise 自动按 5 大业务域分组为只读实时联动表）。
    fn 拉取外部原生架构(&self) -> Result<工作簿架构> {
        let 路径 = format!("/v1/database/{}/schema?version=9", 百分号编码(&self.库名));
        let (状态码, 正文) = self.发送请求("GET", &路径, None, "")?;
        if 状态码 != 200 {
            bail!("拉取原生 SpacetimeDB 架构失败（HTTP {状态码}）：{}", 正文.trim());
        }
        let 根: Value = serde_json::from_str(&正文).context("解析 SpacetimeDB /schema JSON 失败")?;
        let 类型池 = 根
            .get("typespace")
            .and_then(|t| t.get("types"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        // 收集所有 misc_exports[*].View 视图定义
        let mut 视图映射: std::collections::HashMap<String, Vec<列定义>> = std::collections::HashMap::new();
        if let Some(导出组) = 根.get("misc_exports").and_then(Value::as_array) {
            for 项 in 导出组 {
                let Some(视图) = 项.get("View") else { continue };
                let Some(视图名) = 视图.get("name").and_then(Value::as_str) else { continue };
                let 引用号 = 视图
                    .get("return_type")
                    .and_then(|r| r.get("Array"))
                    .and_then(|a| a.get("Ref"))
                    .and_then(Value::as_u64);
                let Some(idx) = 引用号.map(|n| n as usize) else { continue };
                let 列列表 = 提取原生列定义(&类型池, idx);
                if !列列表.is_empty() {
                    视图映射.insert(视图名.to_string(), 列列表);
                }
            }
        }

        // parkwise-finance 分支精选：仅聚焦 ParkWise 财务流水及相关关联表（2 大域 9 张表，只读安全联动）
        const PARKWISE_核心视图: &[(&str, &str, &str)] = &[
            ("财务流水", "流水与账单", "my_finances"),
            ("财务流水", "流水与账单", "my_amount_bills"),
            ("财务流水", "流水与账单", "my_ele_bills"),
            ("财务流水", "流水与账单", "my_water_bills"),
            ("财务流水", "流水与账单", "my_service_bills"),
            ("财务流水", "流水与账单", "my_deposit_entries"),
            ("关联基础", "合同与园区", "my_rental_tenants"),
            ("关联基础", "合同与园区", "my_tenant_profiles"),
            ("关联基础", "合同与园区", "my_parks"),
        ];

        let mut 表列表: Vec<表定义> = PARKWISE_核心视图
            .iter()
            .filter_map(|(域, 区, 视图名)| {
                let 列列表 = 视图映射.get(*视图名)?.clone();
                Some(表定义 {
                    域: Some((*域).to_string()),
                    区: Some((*区).to_string()),
                    表名: (*视图名).to_string(),
                    列列表,
                    规则列表: Vec::new(),
                })
            })
            .collect();

        // 若不是 ParkWise（未命中上述视图），则通用接管前 20 个 my_* 视图或公开表
        if 表列表.is_empty() {
            let mut 视图名列表: Vec<String> = 视图映射.keys().cloned().collect();
            视图名列表.sort();
            for 视图名 in 视图名列表.into_iter().take(20) {
                if let Some(列列表) = 视图映射.remove(&视图名) {
                    表列表.push(表定义 {
                        域: Some("原生视图".to_string()),
                        区: Some(self.库名.clone()),
                        表名: 视图名,
                        列列表,
                        规则列表: Vec::new(),
                    });
                }
            }
        }

        if 表列表.is_empty() {
            bail!("目标 SpacetimeDB 库 `{}` 中未发现可订阅的视图或受管表", self.库名);
        }
        Ok(工作簿架构 {
            模块名: self.库名.clone(),
            表列表,
        })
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
        let (mut 流, 主机头) = 连接地址(&self.服务地址)?;
        let 路径前缀 = 提取路径前缀(&self.服务地址);
        let 完整路径 = format!("{路径前缀}{路径}");

        let mut 报文 = format!(
            "{方法} {完整路径} HTTP/1.1\r\nHost: {主机头}\r\nConnection: close\r\nContent-Length: {}\r\n",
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
    let (状态码, _头部, 正文) = 解析Http响应含头(原始字节)?;
    Ok((状态码, 正文))
}

fn 解析Http响应含头(原始字节: &[u8]) -> Result<(u16, String, String)> {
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
    Ok((状态码, 头部文本.to_string(), 正文))
}

/// ParkWise 多租户统一网关登录成功后的会话与自动解析出的租户库路由。
#[derive(Debug, Clone)]
pub struct ParkWise网关会话 {
    pub 服务地址: String,
    pub 库名: String,
    pub 公司标识: String,
    pub 公司名称: String,
    pub 账号: String,
    pub token: String,
}

/// 通过 ParkWise 统一登录网关（`POST /gw/login` + `GET /api/tenant-config`）完成三要素登录：
/// 公司名称（如 `mingde`）+ 账号（如手机号）+ 密码，自动签发租户 JWT 并解析目标 SpacetimeDB 库名。
pub fn 登录ParkWise网关(
    网关地址: &str,
    公司标识: &str,
    账号: &str,
    密码: &str,
) -> Result<ParkWise网关会话> {
    let 网关根 = 网关地址.trim().trim_end_matches('/');
    let 公司 = 公司标识.trim().to_ascii_lowercase();
    if 公司.is_empty() {
        bail!("请填写公司名称（英文标识，例如 mingde）");
    }
    if 账号.trim().is_empty() || 密码.is_empty() {
        bail!("请填写账号与密码");
    }

    // 1. POST /gw/login
    let (mut 流, 主机头) = 连接地址(网关根)?;
    let 正文 = serde_json::json!({
        "company": 公司,
        "account": 账号.trim(),
        "password": 密码,
        "remember": true,
    })
    .to_string();
    let 报文 = format!(
        "POST /gw/login HTTP/1.1\r\nHost: {主机头}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{正文}",
        正文.len()
    );
    流.write_all(报文.as_bytes())?;
    流.flush()?;
    let mut 响应字节 = Vec::new();
    流.read_to_end(&mut 响应字节)?;
    let (状态码, 响应头, 响应体) = 解析Http响应含头(&响应字节)?;

    if !(200..300).contains(&状态码) {
        if let Ok(json) = serde_json::from_str::<Value>(&响应体) {
            if let Some(msg) = json
                .get("message")
                .or_else(|| json.get("error_description"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                bail!("{msg}");
            }
        }
        match 状态码 {
            401 | 403 => bail!("公司名称、账号或密码不正确，或账号已停用"),
            404 => bail!("公司名称「{公司}」不存在或登录入口不可用"),
            429 => bail!("登录尝试过于频繁，请稍后再试"),
            _ => bail!("ParkWise 登录网关返回 HTTP {状态码}：{}", 响应体.trim()),
        }
    }

    let 数据: Value = serde_json::from_str(&响应体)
        .with_context(|| format!("登录网关返回格式异常：{响应体}"))?;
    let token = 数据
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .context("登录网关响应缺少有效 token")?
        .to_string();
    let 公司名称 = 数据
        .get("company_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&公司)
        .to_string();

    // 提取 Set-Cookie 中的路由票据（pw_route / pw_slug）以查询租户库名
    let cookie头: String = 响应头
        .lines()
        .filter_map(|行| {
            let (名, 值) = 行.split_once(':')?;
            名.trim()
                .eq_ignore_ascii_case("set-cookie")
                .then(|| 值.split(';').next().unwrap_or("").trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("; ");

    // 2. GET /api/tenant-config?company=<公司> 解析多租户共享引擎库名（如 pw-mingde / yizu-server-yz18m）
    let mut 库名 = "yizu-server-yz18m".to_string();
    if let Ok((mut 配置流, 配置主机)) = 连接地址(网关根) {
        let mut 查询报文 = format!(
            "GET /api/tenant-config?company={} HTTP/1.1\r\nHost: {配置主机}\r\nConnection: close\r\n",
            百分号编码(&公司)
        );
        if !cookie头.is_empty() {
            查询报文.push_str(&format!("Cookie: {cookie头}\r\n"));
        }
        查询报文.push_str("\r\n");
        if 配置流.write_all(查询报文.as_bytes()).is_ok() && 配置流.flush().is_ok() {
            let mut 字节 = Vec::new();
            if 配置流.read_to_end(&mut 字节).is_ok() {
                if let Ok((200, 体)) = 解析Http响应(&字节) {
                    if let Ok(json) = serde_json::from_str::<Value>(&体) {
                        if let Some(db) = json
                            .get("databaseName")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            库名 = db.to_string();
                        }
                    }
                }
            }
        }
    }

    Ok(ParkWise网关会话 {
        服务地址: format!("{网关根}/{公司}"),
        库名,
        公司标识: 公司,
        公司名称,
        账号: 账号.trim().to_string(),
        token,
    })
}

/// 探测多租户共享引擎库名：优先检查 `pw-{slug}`，若不存在则回退默认 `yizu-server-yz18m`。
pub fn 探测租户库名(租户服务地址: &str, 公司标识: &str) -> String {
    let 候选库 = format!("pw-{公司标识}");
    let 客户端 = Spacetime客户端::新建(租户服务地址, &候选库, None);
    let 路径 = format!("/v1/database/{}/schema?version=9", 百分号编码(&候选库));
    if let Ok((200, _)) = 客户端.发送请求("GET", &路径, None, "") {
        return 候选库;
    }
    "yizu-server-yz18m".to_string()
}

/// 通过系统浏览器走 ParkWise 官方 OAuth 2.0 + PKCE (`S256`) 授权流程（RFC 8252 本机回环回调）：
/// 用户在系统浏览器中完成官方 Turnstile 人机验证与登录，成功后自动回跳本机并换取长期令牌。
pub fn 浏览器OAuth登录ParkWise(
    网关地址: &str,
    预填公司: &str,
    停止标记: &std::sync::atomic::AtomicBool,
) -> Result<ParkWise网关会话> {
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let 网关根 = 网关地址.trim().trim_end_matches('/');
    let 监听器 = TcpListener::bind("127.0.0.1:0").context("无法启动本机 OAuth 回调监听端口")?;
    let 端口 = 监听器.local_addr()?.port();
    监听器.set_nonblocking(true)?;

    let 回调地址 = format!("http://127.0.0.1:{端口}/callback");
    let 验证串 = 生成随机串(48);
    let 状态串 = 生成随机串(24);
    let 挑战码 = base64url无填充(&计算sha256(验证串.as_bytes()));

    let mut 授权链接 = format!(
        "{网关根}/gw/oauth/authorize?redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256",
        百分号编码(&回调地址),
        百分号编码(&状态串),
        百分号编码(&挑战码),
    );
    let 公司 = 预填公司.trim().to_ascii_lowercase();
    if !公司.is_empty() {
        授权链接.push_str(&format!("&company={}", 百分号编码(&公司)));
    }

    打开系统浏览器(&授权链接)?;

    // 等待浏览器授权回跳（最多 3 分钟，支持用户随时点「断开」取消）
    let 截止 = Instant::now() + Duration::from_secs(180);
    let 授权码 = loop {
        if 停止标记.load(Ordering::SeqCst) {
            bail!("已取消浏览器登录");
        }
        if Instant::now() > 截止 {
            bail!("等待浏览器登录超时（3 分钟），请重试");
        }
        match 监听器.accept() {
            Ok((mut 套接字, _)) => {
                let _ = 套接字.set_read_timeout(Some(Duration::from_secs(5)));
                let mut 缓冲 = [0_u8; 4096];
                let n = 套接字.read(&mut 缓冲).unwrap_or(0);
                let 请求行 = std::str::from_utf8(&缓冲[..n])
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("");
                let 路径 = 请求行.split_whitespace().nth(1).unwrap_or("");
                if !路径.starts_with("/callback") {
                    let _ = 套接字.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let 参数表 = 解析查询参数(路径);
                let 返回状态 = 参数表.get("state").map(String::as_str).unwrap_or("");
                let 返回码 = 参数表.get("code").cloned().unwrap_or_default();
                let (成功, 提示Html) = if 返回状态 == 状态串 && !返回码.is_empty() {
                    (
                        true,
                        "<!doctype html><meta charset=\"utf-8\"><title>授权成功</title>\
                         <body style=\"font-family:-apple-system,sans-serif;text-align:center;padding:80px 20px;color:#1e293b\">\
                         <h2 style=\"color:#16a34a\">✓ 登录授权成功</h2>\
                         <p>已将登录凭据安全回传至桌面表格客户端，现在可以关闭此标签页。</p></body>",
                    )
                } else {
                    (
                        false,
                        "<!doctype html><meta charset=\"utf-8\"><title>授权失败</title>\
                         <body style=\"font-family:-apple-system,sans-serif;text-align:center;padding:80px 20px;color:#1e293b\">\
                         <h2 style=\"color:#dc2626\">授权校验失败</h2>\
                         <p>请返回桌面端重新发起登录。</p></body>",
                    )
                };
                let 响应 = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{提示Html}",
                    提示Html.len()
                );
                let _ = 套接字.write_all(响应.as_bytes());
                let _ = 套接字.flush();
                if 成功 {
                    break 返回码;
                }
                bail!("浏览器 OAuth 回调校验失败（state 不匹配或缺少 code）");
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => bail!("监听本机 OAuth 回调失败：{e}"),
        }
    };

    // 换取访问令牌：POST /gw/oauth/token
    let (mut 流, 主机头) = 连接地址(网关根)?;
    let 请求体 = serde_json::json!({
        "grant_type": "authorization_code",
        "code": 授权码,
        "redirect_uri": 回调地址,
        "code_verifier": 验证串,
    })
    .to_string();
    let 报文 = format!(
        "POST /gw/oauth/token HTTP/1.1\r\nHost: {主机头}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{请求体}",
        请求体.len()
    );
    流.write_all(报文.as_bytes())?;
    流.flush()?;
    let mut 响应字节 = Vec::new();
    流.read_to_end(&mut 响应字节)?;
    let (状态码, 响应体) = 解析Http响应(&响应字节)?;
    let 数据: Value = serde_json::from_str(&响应体)
        .with_context(|| format!("OAuth 换票返回非法 JSON（HTTP {状态码}）：{响应体}"))?;
    if !(200..300).contains(&状态码) {
        let 原因 = 数据
            .get("error_description")
            .or_else(|| 数据.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("OAuth 换票失败");
        bail!("{原因}");
    }

    let 复合令牌 = 数据
        .get("access_token")
        .and_then(Value::as_str)
        .context("OAuth 响应缺少 access_token")?;
    let (租户标识, 内部令牌) = 复合令牌
        .split_once('.')
        .context("OAuth 复合令牌格式异常（缺少租户前缀）")?;
    let 公司名称 = 数据
        .get("company_name")
        .or_else(|| 数据.get("tenant_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(租户标识)
        .to_string();

    let 租户服务地址 = format!("{网关根}/{租户标识}");
    let 库名 = 探测租户库名(&租户服务地址, 租户标识);

    Ok(ParkWise网关会话 {
        服务地址: 租户服务地址,
        库名,
        公司标识: 租户标识.to_string(),
        公司名称,
        账号: 租户标识.to_string(),
        token: 内部令牌.to_string(),
    })
}

fn 打开系统浏览器(链接: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(链接);
        c
    };
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(链接);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", 链接]);
        c
    };
    cmd.spawn().context("无法唤起系统浏览器完成登录")?;
    Ok(())
}

fn 解析查询参数(路径: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let Some((_, 查询)) = 路径.split_once('?') else {
        return map;
    };
    for 片段 in 查询.split('&') {
        if let Some((k, v)) = 片段.split_once('=') {
            map.insert(百分号解码(k), 百分号解码(v));
        }
    }
    map
}

fn 百分号解码(输入: &str) -> String {
    let 字节 = 输入.as_bytes();
    let mut 输出 = Vec::with_capacity(字节.len());
    let mut i = 0;
    while i < 字节.len() {
        if 字节[i] == b'%' && i + 2 < 字节.len() {
            if let Ok(hex) = std::str::from_utf8(&字节[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    输出.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        输出.push(if 字节[i] == b'+' { b' ' } else { 字节[i] });
        i += 1;
    }
    String::from_utf8_lossy(&输出).into_owned()
}

fn 生成随机串(长度: usize) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    const 字符表: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut 种子 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        ^ ((std::process::id() as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    // 叠加地址熵，确保多次调用高度分散
    种子 ^= (&种子 as *const u64 as usize) as u64;
    (0..长度)
        .map(|_| {
            种子 = 种子.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = 种子;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            字符表[(z as usize) % 字符表.len()] as char
        })
        .collect()
}

fn base64url无填充(数据: &[u8]) -> String {
    crate::sdb::base64编码(数据)
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_string()
}

/// 纯 Rust RFC 6234 SHA-256（供 PKCE S256 质询计算，零额外依赖）。
fn 计算sha256(数据: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut 缓冲 = 数据.to_vec();
    let 位长 = (数据.len() as u64) * 8;
    缓冲.push(0x80);
    while (缓冲.len() % 64) != 56 {
        缓冲.push(0);
    }
    缓冲.extend_from_slice(&位长.to_be_bytes());
    for 块 in 缓冲.chunks_exact(64) {
        let mut w = [0_u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([块[i * 4], 块[i * 4 + 1], 块[i * 4 + 2], 块[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut 摘要 = [0_u8; 32];
    for (i, word) in h.iter().enumerate() {
        摘要[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    摘要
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

/// 向任意 SpacetimeDB 2.x 服务端 `/v1/identity` 申请一对真实 ES256 Identity 与 Token（支持 http/https）。
pub fn 申请匿名身份(服务地址: &str) -> Result<(String, String)> {
    let (mut 流, 主机头) = 连接地址(服务地址)?;
    let 报文 = format!(
        "POST /v1/identity HTTP/1.1\r\nHost: {主机头}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    流.write_all(报文.as_bytes())?;
    流.flush()?;
    let mut 响应字节 = Vec::new();
    流.read_to_end(&mut 响应字节)?;
    let (状态码, 响应正文) = 解析Http响应(&响应字节)?;
    if 状态码 != 200 {
        bail!("申请 SpacetimeDB 身份失败（HTTP {状态码}）：{}", 响应正文.trim());
    }
    let 值: Value = serde_json::from_str(&响应正文)
        .with_context(|| format!("解析 /v1/identity 响应失败：{响应正文}"))?;
    let identity = 值.get("identity").and_then(Value::as_str).context("缺少 identity")?.to_string();
    let token = 值.get("token").and_then(Value::as_str).context("缺少 token")?.to_string();
    Ok((identity, token))
}

fn 提取原生列定义(类型池: &[Value], 类型索引: usize) -> Vec<列定义> {
    let Some(元素列表) = 类型池
        .get(类型索引)
        .and_then(|t| t.get("Product"))
        .and_then(|p| p.get("elements"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    元素列表
        .iter()
        .enumerate()
        .filter_map(|(idx, 元素)| {
            let 列名 = 元素
                .get("name")
                .and_then(|n| n.get("some").or(Some(n)))
                .and_then(Value::as_str)?
                .to_string();
            let 类型 = 解析代数类型(元素.get("algebraic_type"));
            Some(列定义 {
                列名,
                类型,
                角色: if idx == 0 { 列角色::主键 } else { 列角色::普通列 },
                // 外部原生视图全部标记为只读快照列，绝不误发 upsert_* 修改线上生产库
                模式: 列模式::快照,
                公式: None,
                备注: Some("外部原生 SpacetimeDB 实时只读视图".to_string()),
            })
        })
        .collect()
}

fn 解析代数类型(代数类型: Option<&Value>) -> 列类型 {
    let Some(obj) = 代数类型.and_then(Value::as_object) else {
        return 列类型::字符串;
    };
    if obj.contains_key("Bool") {
        列类型::布尔
    } else if obj.contains_key("U8") || obj.contains_key("U16") || obj.contains_key("U32") || obj.contains_key("U64") {
        列类型::无符号64
    } else if obj.contains_key("I8") || obj.contains_key("I16") || obj.contains_key("I32") || obj.contains_key("I64") {
        列类型::整数64
    } else if obj.contains_key("F32") || obj.contains_key("F64") {
        列类型::浮点64
    } else {
        列类型::字符串
    }
}

/// 调用 `sheetdb-auth` `/auth/login` 完成账密校验并拿回真实 SpacetimeDB ES256 JWT。
pub fn 登录认证服务(认证地址: &str, 账号: &str, 密码: &str) -> Result<登录会话> {
    let (mut 流, 主机头) = 连接地址(认证地址)?;
    let 正文 = serde_json::json!({ "账号": 账号, "密码": 密码 }).to_string();
    let 报文 = format!(
        "POST /auth/login HTTP/1.1\r\nHost: {主机头}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{正文}",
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
    let (mut 流, 主机头) = 连接地址(认证地址)?;
    let 正文 = serde_json::json!({
        "账号": 账号,
        "密码": 密码,
        "姓名": 姓名,
        "部门": 部门,
    })
    .to_string();
    let 报文 = format!(
        "POST /auth/register HTTP/1.1\r\nHost: {主机头}\r\nContent-Type: application/json\r\nX-Admin-Key: {管理密钥}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{正文}",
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

/// 将 SpacetimeDB SATS-JSON 单元格值解码为可读文本：
/// - `Option::None` (`[1, []]`) → 空串
/// - `Option::Some(v)` (`[0, v]`) → 递归解包 `v`
/// - `Timestamp` (`[微秒时间戳]`) → 北京时间 `YYYY-MM-DD HH:MM:SS`
pub fn json值转单元格文本(值: &Value) -> String {
    match 值 {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(arr) => {
            // SATS Option<T>: [1, []] = None, [0, inner] = Some(inner)
            if arr.len() == 2 {
                if let Some(tag) = arr[0].as_u64() {
                    if tag == 1 && arr[1].as_array().is_some_and(Vec::is_empty) {
                        return String::new();
                    }
                    if tag == 0 {
                        return json值转单元格文本(&arr[1]);
                    }
                }
            }
            // SATS Timestamp: [micros_since_epoch]（2001 ~ 2100 年区间）
            if arr.len() == 1 {
                if let Some(微秒) = arr[0].as_i64() {
                    if (1_000_000_000_000_000..=4_102_444_800_000_000).contains(&微秒) {
                        return 格式化北京时间(微秒);
                    }
                }
            }
            值.to_string()
        }
        Value::Object(obj) => {
            if let Some(v) = obj.get("some") {
                return json值转单元格文本(v);
            }
            if obj.len() == 1 && obj.contains_key("none") {
                return String::new();
            }
            if let Some(微秒) = obj.get("__timestamp_micros_since_unix_epoch__").and_then(Value::as_i64) {
                return 格式化北京时间(微秒);
            }
            值.to_string()
        }
    }
}

/// 结合列名约定对 ParkWise 定点数进行无损换算（分→元、百分之一度/吨→原值、1e8 单价→原值），
/// 保持纯数值文本，财务可直接在表内写 `SUM` / `SUMIFS` 对账。
pub fn 按列名格式化单元格文本(列名: &str, 值: &Value) -> String {
    // 先剥离 Option 包装
    let 内部 = 解包选项值(值);
    let Some(实际值) = 内部 else {
        return String::new();
    };
    if let Some(整数) = 实际值.as_i64() {
        if 列名.ends_with("_cents") || 列名.ends_with("_centi") {
            return 格式化定点小数(整数, 100, 2);
        }
        if 列名.ends_with("_scaled") {
            return 格式化定点小数(整数, 100_000_000, 8);
        }
        if 列名.ends_with("_basis_points") {
            return 格式化定点小数(整数, 10_000, 4);
        }
    }
    if let Some(文本) = 实际值.as_str() {
        if 列名.ends_with("_bank_account") {
            return crate::parkwise_bill::美化银行账户文本(文本);
        }
    }
    json值转单元格文本(实际值)
}

fn 解包选项值(值: &Value) -> Option<&Value> {
    match 值 {
        Value::Null => None,
        Value::Array(arr) if arr.len() == 2 => match arr[0].as_u64() {
            Some(1) if arr[1].as_array().is_some_and(Vec::is_empty) => None,
            Some(0) => 解包选项值(&arr[1]),
            _ => Some(值),
        },
        Value::Object(obj) => {
            if let Some(v) = obj.get("some") {
                解包选项值(v)
            } else if obj.len() == 1 && obj.contains_key("none") {
                None
            } else {
                Some(值)
            }
        }
        其他 => Some(其他),
    }
}

fn 格式化定点小数(原值: i64, 倍率: i64, 精度位: usize) -> String {
    let 负号 = if 原值 < 0 { "-" } else { "" };
    let 绝对 = 原值.unsigned_abs();
    let 除数 = 倍率 as u64;
    let 整数部 = 绝对 / 除数;
    let 小数部 = 绝对 % 除数;
    if 小数部 == 0 {
        return format!("{负号}{整数部}");
    }
    let 小数串 = format!("{小数部:0精度位$}");
    let 裁剪 = 小数串.trim_end_matches('0');
    format!("{负号}{整数部}.{裁剪}")
}

/// 将 Unix 微秒时间戳转换为北京时间（UTC+8）`YYYY-MM-DD HH:MM:SS`（Howard Hinnant 公历算法，零外部依赖）。
fn 格式化北京时间(微秒: i64) -> String {
    let 总秒 = 微秒.div_euclid(1_000_000) + 8 * 3600;
    let 天数 = 总秒.div_euclid(86_400);
    let 日内秒 = 总秒.rem_euclid(86_400);
    let 时 = 日内秒 / 3600;
    let 分 = (日内秒 % 3600) / 60;
    let 秒 = 日内秒 % 60;

    let z = 天数 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let 年 = if m <= 2 { y + 1 } else { y };
    format!("{年:04}-{m:02}-{d:02} {时:02}:{分:02}:{秒:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sats_json智能解码与财务定点数换算正确() {
        assert_eq!(json值转单元格文本(&serde_json::json!([1, []])), "");
        assert_eq!(json值转单元格文本(&serde_json::json!([0, "factory"])), "factory");
        assert_eq!(json值转单元格文本(&serde_json::json!([1_700_000_000_000_000_i64])), "2023-11-15 06:13:20");
        assert_eq!(按列名格式化单元格文本("amount_cents", &serde_json::json!(4400)), "44");
        assert_eq!(按列名格式化单元格文本("amount_cents", &serde_json::json!(-1235)), "-12.35");
        assert_eq!(按列名格式化单元格文本("unit_price_scaled", &serde_json::json!(500_000_000_i64)), "5");
        assert_eq!(按列名格式化单元格文本("unit_price_scaled", &serde_json::json!(65_000_000_i64)), "0.65");
    }

    #[test]
    fn pkce_sha256与base64url符合标准向量() {
        // RFC 7636 Appendix B 标准测试向量
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = base64url无填充(&计算sha256(verifier.as_bytes()));
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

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

    #[test]
    #[ignore]
    fn 实测拉取_parkwise_生产库原生架构与wss握手() {
        let 客户端 = Spacetime客户端::新建("https://yz.furong.org", "yizu-server-yz18m", None);
        let 架构 = 客户端.拉取服务端架构().expect("拉取 ParkWise 生产库原生架构失败");
        assert_eq!(架构.表列表.len(), 9, "parkwise-finance 分支应聚焦 9 张财务及相关核心视图");
        assert!(架构.表列表.iter().any(|t| t.表名 == "my_finances" && t.域.as_deref() == Some("财务流水")));
        assert!(架构.表列表.iter().any(|t| t.表名 == "my_amount_bills" && t.域.as_deref() == Some("财务流水")));
        let (_id, token) = 申请匿名身份("https://yz.furong.org").expect("申请匿名身份失败");
        let mut ws = crate::ws::Spacetime订阅流::连接并订阅(
            "https://yz.furong.org",
            "yizu-server-yz18m",
            Some(&token),
            &["SELECT * FROM my_parks".to_string()],
        )
        .expect("WSS 握手订阅 ParkWise 生产库失败");
        let 首帧 = ws
            .拉取下一批增量(std::time::Duration::from_secs(5))
            .expect("接收 WSS 初始快照失败");
        assert!(首帧.is_some(), "应收到 InitialSubscription 帧");
    }
}
