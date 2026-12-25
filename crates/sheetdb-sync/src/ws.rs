//! SpacetimeDB 2.x 原生 WebSocket 实时订阅客户端（`v1.json.spacetimedb` 协议，零外部依赖）。
//!
//! 首次订阅返回 `InitialSubscription` 快照，之后由服务端毫秒级主动推送 `TransactionUpdateLight`
//! 单行增量 Delta（`deletes` / `inserts`），彻底告别全表 HTTP 轮询。

use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::net::{传输流, 提取路径前缀, 连接地址};
use crate::spacetimedb::百分号编码;

/// 单张表在一次 WebSocket 推送中的增量变更。
#[derive(Debug, Clone)]
pub struct 表增量更新 {
    pub 表名: String,
    pub 删除行列表: Vec<Value>,
    pub 插入行列表: Vec<Value>,
}

/// 服务端通过 WebSocket 推回的增量消息。
#[derive(Debug, Clone)]
pub enum 订阅推送消息 {
    初始快照(Vec<表增量更新>),
    事务增量(Vec<表增量更新>),
}

/// SpacetimeDB 原生 WebSocket 长连接订阅流（自动支持 `ws://` 与 `wss://`）。
pub struct Spacetime订阅流 {
    流: 传输流,
    缓冲: Vec<u8>,
}

impl Spacetime订阅流 {
    /// 建立 `v1.json.spacetimedb` WebSocket 连接、校验 IdentityToken 问候并订阅指定 SQL 集合。
    pub fn 连接并订阅(
        服务地址: &str,
        库名: &str,
        认证令牌: Option<&str>,
        查询列表: &[String],
    ) -> Result<Self> {
        let (mut 流, 主机端口) = 连接地址(服务地址)?;
        流.设置读超时(Some(Duration::from_secs(10)))?;

        let 握手键 = 生成随机Ws密钥();
        let 编码库名 = 百分号编码(库名);
        let 路径前缀 = 提取路径前缀(服务地址);
        let mut 握手报文 = format!(
            "GET {路径前缀}/v1/database/{编码库名}/subscribe HTTP/1.1\r\n\
             Host: {主机端口}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {握手键}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: v1.json.spacetimedb\r\n"
        );
        if let Some(令牌) = 认证令牌.filter(|t| !t.trim().is_empty()) {
            握手报文.push_str(&format!("Authorization: Bearer {令牌}\r\n"));
        }
        握手报文.push_str("\r\n");

        流.write_all(握手报文.as_bytes())?;
        流.flush()?;

        // 读取 HTTP 101 升级响应头，保留头部之后已到达的帧字节
        let mut 原始 = Vec::new();
        let mut 临时 = [0_u8; 4096];
        let 分隔位置 = loop {
            let n = 流.read(&mut 临时)?;
            if n == 0 {
                bail!("WebSocket 握手时服务端提前关闭连接");
            }
            原始.extend_from_slice(&临时[..n]);
            if let Some(pos) = 原始.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if 原始.len() > 32 * 1024 {
                bail!("WebSocket 握手响应头异常过长");
            }
        };
        let 头部 = std::str::from_utf8(&原始[..分隔位置]).context("WebSocket 响应头非 UTF-8")?;
        let 状态行 = 头部.lines().next().unwrap_or("");
        if !状态行.contains("101") {
            bail!("SpacetimeDB WebSocket 握手被拒绝：{状态行}");
        }

        let mut 客户端 = Self {
            流,
            缓冲: 原始[分隔位置 + 4..].to_vec(),
        };

        // 读取服务端首包 IdentityToken 问候
        let _ = 客户端.读取文本帧(Duration::from_secs(10))?;

        // 发送 Subscribe 订阅请求
        let 订阅包 = json!({
            "Subscribe": {
                "query_strings": 查询列表,
                "request_id": 1,
            }
        })
        .to_string();
        客户端.发送帧(0x01, 订阅包.as_bytes())?;
        Ok(客户端)
    }

    /// 阻塞等待下一条推送消息（在 `超时` 内无消息返回 `Ok(None)`，自动响应服务端 Ping）。
    pub fn 拉取下一批增量(&mut self, 超时: Duration) -> Result<Option<订阅推送消息>> {
        let Some(文本) = self.读取文本帧(超时)? else {
            return Ok(None);
        };
        解析推送消息(&文本)
    }

    fn 读取文本帧(&mut self, 超时: Duration) -> Result<Option<String>> {
        self.流.设置读超时(Some(超时))?;
        let mut 分片缓冲: Vec<u8> = Vec::new();
        let mut 正在收文本 = false;
        loop {
            let Some(前两字节) = self.读取定长(2, !正在收文本)? else {
                return Ok(None);
            };
            let 结束位 = (前两字节[0] & 0x80) != 0;
            let 操作码 = 前两字节[0] & 0x0F;
            let 掩码位 = (前两字节[1] & 0x80) != 0;
            let mut 长度 = (前两字节[1] & 0x7F) as u64;
            if 长度 == 126 {
                let 扩展 = self.读取定长(2, false)?.context("帧长度读取中断")?;
                长度 = u16::from_be_bytes([扩展[0], 扩展[1]]) as u64;
            } else if 长度 == 127 {
                let 扩展 = self.读取定长(8, false)?.context("64位帧长度读取中断")?;
                长度 = u64::from_be_bytes([
                    扩展[0], 扩展[1], 扩展[2], 扩展[3], 扩展[4], 扩展[5], 扩展[6], 扩展[7],
                ]);
            }
            let 掩码 = if 掩码位 {
                let m = self.读取定长(4, false)?.context("帧掩码读取中断")?;
                Some([m[0], m[1], m[2], m[3]])
            } else {
                None
            };
            let mut 载荷 = self.读取定长(长度 as usize, false)?.context("帧载荷读取中断")?;
            if let Some(m) = 掩码 {
                for (i, b) in 载荷.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
            match 操作码 {
                0x01 => {
                    分片缓冲.clear();
                    分片缓冲.extend_from_slice(&载荷);
                    if 结束位 {
                        return Ok(Some(String::from_utf8(分片缓冲).context("WebSocket 文本帧非 UTF-8")?));
                    }
                    正在收文本 = true;
                }
                0x00 if 正在收文本 => {
                    分片缓冲.extend_from_slice(&载荷);
                    if 结束位 {
                        return Ok(Some(String::from_utf8(分片缓冲).context("WebSocket 分片文本帧非 UTF-8")?));
                    }
                }
                0x09 => {
                    // Ping -> 立即回 Pong 保活
                    let _ = self.发送帧(0x0A, &载荷);
                }
                0x0A => continue, // Pong
                0x08 => bail!("SpacetimeDB WebSocket 连接被服务端关闭"),
                _ => continue,
            }
        }
    }

    fn 读取定长(&mut self, 字节数: usize, 允许首包超时: bool) -> Result<Option<Vec<u8>>> {
        let mut 临时 = [0_u8; 8192];
        while self.缓冲.len() < 字节数 {
            match self.流.read(&mut 临时) {
                Ok(0) => bail!("SpacetimeDB WebSocket 连接已断开"),
                Ok(n) => self.缓冲.extend_from_slice(&临时[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if 允许首包超时 && self.缓冲.is_empty() {
                        return Ok(None);
                    }
                    // 帧已读到一半时继续读完，避免半帧错位
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let 取出: Vec<u8> = self.缓冲.drain(0..字节数).collect();
        Ok(Some(取出))
    }

    fn 发送帧(&mut self, 操作码: u8, 数据: &[u8]) -> Result<()> {
        let mut 帧 = Vec::with_capacity(数据.len() + 14);
        帧.push(0x80 | 操作码);
        if 数据.len() < 126 {
            帧.push(0x80 | (数据.len() as u8));
        } else if 数据.len() < 65536 {
            帧.push(0x80 | 126);
            帧.extend_from_slice(&(数据.len() as u16).to_be_bytes());
        } else {
            帧.push(0x80 | 127);
            帧.extend_from_slice(&(数据.len() as u64).to_be_bytes());
        }
        let 掩码 = 生成4字节掩码();
        帧.extend_from_slice(&掩码);
        for (i, &b) in 数据.iter().enumerate() {
            帧.push(b ^ 掩码[i % 4]);
        }
        self.流.write_all(&帧)?;
        self.流.flush()?;
        Ok(())
    }
}

/// 解析 SpacetimeDB `v1.json.spacetimedb` 服务端推送 JSON（兼容 InitialSubscription / TransactionUpdateLight / TransactionUpdate）。
pub fn 解析推送消息(文本: &str) -> Result<Option<订阅推送消息>> {
    let 值: Value = serde_json::from_str(文本)
        .with_context(|| format!("WebSocket 推送 JSON 非法：{}", &文本[..文本.len().min(160)]))?;

    if let Some(初始) = 值.get("InitialSubscription") {
        let 表组 = 提取表更新列表(初始.get("database_update").and_then(|u| u.get("tables")));
        return Ok(Some(订阅推送消息::初始快照(表组)));
    }
    if let Some(已订阅) = 值.get("SubscribeApplied") {
        let 表组 = 提取表更新列表(已订阅.get("rows").and_then(|r| r.get("table_rows")));
        if !表组.is_empty() {
            return Ok(Some(订阅推送消息::初始快照(表组)));
        }
    }
    if let Some(错误) = 值.get("SubscriptionError") {
        let 详情 = 错误
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("订阅查询被服务端拒绝");
        bail!("SpacetimeDB 订阅错误：{详情}");
    }
    if let Some(轻量) = 值.get("TransactionUpdateLight") {
        let 表组 = 提取表更新列表(轻量.get("update").and_then(|u| u.get("tables")));
        return Ok(Some(订阅推送消息::事务增量(表组)));
    }
    if let Some(完整) = 值.get("TransactionUpdate") {
        let 表组 = 提取表更新列表(
            完整.get("status")
                .and_then(|s| s.get("Committed"))
                .and_then(|c| c.get("tables")),
        );
        if !表组.is_empty() {
            return Ok(Some(订阅推送消息::事务增量(表组)));
        }
    }
    Ok(None)
}

fn 提取表更新列表(tables: Option<&Value>) -> Vec<表增量更新> {
    let Some(数组) = tables.and_then(Value::as_array) else {
        return Vec::new();
    };
    数组.iter()
        .filter_map(|表项| {
            let 表名 = 表项.get("table_name").and_then(Value::as_str)?.to_string();
            let mut 删除行列表 = Vec::new();
            let mut 插入行列表 = Vec::new();
            if let Some(更新组) = 表项.get("updates").and_then(Value::as_array) {
                for 更新 in 更新组 {
                    if let Some(删) = 更新.get("deletes").and_then(Value::as_array) {
                        删除行列表.extend(删.iter().filter_map(解析行载荷));
                    }
                    if let Some(增) = 更新.get("inserts").and_then(Value::as_array) {
                        插入行列表.extend(增.iter().filter_map(解析行载荷));
                    }
                }
            }
            Some(表增量更新 { 表名, 删除行列表, 插入行列表 })
        })
        .collect()
}

fn 解析行载荷(项: &Value) -> Option<Value> {
    match 项 {
        Value::String(s) => serde_json::from_str::<Value>(s).ok(),
        其他 => Some(其他.clone()),
    }
}

fn 生成4字节掩码() -> [u8; 4] {
    let 纳秒 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0x5A3C_9E1F);
    (纳秒 ^ 0xA55A_3C91).to_be_bytes()
}

fn 生成随机Ws密钥() -> String {
    const 字母表: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let 纳秒 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(123456789);
    let 字节 = 纳秒.to_be_bytes();
    let mut 结果 = String::with_capacity(24);
    for 块 in 字节.chunks(3) {
        let b0 = 块[0] as usize;
        let b1 = 块.get(1).copied().unwrap_or(0) as usize;
        let b2 = 块.get(2).copied().unwrap_or(0) as usize;
        结果.push(字母表[(b0 >> 2) & 0x3F] as char);
        结果.push(字母表[((b0 & 0x03) << 4) | ((b1 >> 4) & 0x0F)] as char);
        结果.push(if 块.len() > 1 { 字母表[((b1 & 0x0F) << 2) | ((b2 >> 6) & 0x03)] as char } else { '=' });
        结果.push(if 块.len() > 2 { 字母表[b2 & 0x3F] as char } else { '=' });
    }
    结果
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析初始快照与轻量单行事务增量() {
        let 初始包 = r#"{"InitialSubscription":{"database_update":{"tables":[{"table_name":"房源表","updates":[{"deletes":[],"inserts":["{\"房间号\":\"A座-301\",\"面积\":120}"]}]}]}}}"#;
        let Some(订阅推送消息::初始快照(表组)) = 解析推送消息(初始包).unwrap() else {
            panic!("预期解析为初始快照");
        };
        assert_eq!(表组.len(), 1);
        assert_eq!(表组[0].表名, "房源表");
        assert_eq!(表组[0].插入行列表.len(), 1);
        assert_eq!(表组[0].插入行列表[0]["房间号"], "A座-301");

        let 增量包 = r#"{"TransactionUpdateLight":{"request_id":0,"update":{"tables":[{"table_name":"房源表","updates":[{"deletes":["[\"B座-501\",\"B座\",150,3,13500,\"空闲\"]"],"inserts":["[\"B座-501\",\"B座\",151,3,13590,\"空闲\"]"]}]}]}}}"#;
        let Some(订阅推送消息::事务增量(增量组)) = 解析推送消息(增量包).unwrap() else {
            panic!("预期解析为事务增量");
        };
        assert_eq!(增量组[0].删除行列表.len(), 1);
        assert_eq!(增量组[0].插入行列表.len(), 1);
        assert_eq!(增量组[0].插入行列表[0][2], 151);
    }
}
