//! SheetDB 轻量账号认证服务：
//! 负责账密校验、密码哈希存储，并与 SpacetimeDB `/v1/identity` 对接签发不可伪造的 ES256 JWT。

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(name = "sheetdb-auth", about = "SheetDB 轻量账号与 SpacetimeDB JWT 认证服务")]
struct 启动参数 {
    /// 监听地址
    #[arg(long = "listen", default_value = "0.0.0.0:32101")]
    监听地址: String,
    /// SpacetimeDB 服务地址（用于向 /v1/identity 签发真实 ES256 JWT）
    #[arg(long = "stdb-url", default_value = "http://127.0.0.1:32100")]
    数据库地址: String,
    /// 账号数据持久化文件路径
    #[arg(long = "data-file", default_value = "users.json")]
    数据文件: PathBuf,
    /// 管理接口密钥（用于新建账号与查询账号列表）
    #[arg(long = "admin-key", default_value = "sheetdb-admin-2026")]
    管理密钥: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct 账号记录 {
    账号: String,
    姓名: String,
    部门: String,
    密码盐: String,
    密码哈希: String,
    identity: String,
    token: String,
    状态: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct 账号仓库数据 {
    账号表: HashMap<String, 账号记录>,
}

struct 共享状态 {
    数据库地址: String,
    数据文件: PathBuf,
    管理密钥: String,
    仓库: Mutex<账号仓库数据>,
}

impl 共享状态 {
    fn 保存到磁盘(&self, 数据: &账号仓库数据) -> Result<()> {
        if let Some(父目录) = self.数据文件.parent() {
            if !父目录.as_os_str().is_empty() {
                std::fs::create_dir_all(父目录)?;
            }
        }
        let 文本 = serde_json::to_string_pretty(数据)?;
        std::fs::write(&self.数据文件, 文本)?;
        Ok(())
    }

    fn 创建账号并签发(&self, 账号: &str, 密码: &str, 姓名: &str, 部门: &str) -> Result<账号记录> {
        let (identity, token) = 申请Spacetime身份(&self.数据库地址)?;
        let 密码盐 = format!("sdb-{账号}-2026");
        let 密码哈希 = 计算加盐哈希(&密码盐, 密码);
        let 记录 = 账号记录 {
            账号: 账号.to_string(),
            姓名: 姓名.to_string(),
            部门: 部门.to_string(),
            密码盐,
            密码哈希,
            identity,
            token,
            状态: "正常".to_string(),
        };
        let mut 守卫 = self.仓库.lock().unwrap();
        守卫.账号表.insert(账号.to_string(), 记录.clone());
        self.保存到磁盘(&守卫)?;
        Ok(记录)
    }
}

fn main() -> Result<()> {
    let 参数 = 启动参数::parse();
    let 初始数据: 账号仓库数据 = if 参数.数据文件.exists() {
        let 内容 = std::fs::read_to_string(&参数.数据文件)?;
        serde_json::from_str(&内容).unwrap_or_default()
    } else {
        账号仓库数据::default()
    };

    let 状态 = Arc::new(共享状态 {
        数据库地址: 参数.数据库地址.trim_end_matches('/').to_string(),
        数据文件: 参数.数据文件.clone(),
        管理密钥: 参数.管理密钥.clone(),
        仓库: Mutex::new(初始数据),
    });

    // 首次启动自动初始化 3 个演示账号（admin / zhaoshang / caiwu，初始密码 123456）
    {
        let 已有数量 = 状态.仓库.lock().unwrap().账号表.len();
        if 已有数量 == 0 {
            for (账号, 姓名, 部门) in [
                ("admin", "系统管理员", "总部"),
                ("zhaoshang", "张招商", "招商部"),
                ("caiwu", "李财务", "财务部"),
            ] {
                match 状态.创建账号并签发(账号, "123456", 姓名, 部门) {
                    Ok(记录) => eprintln!("已初始化账号 {账号} ({姓名}) -> identity={}", 记录.identity),
                    Err(错误) => eprintln!("初始化账号 {账号} 失败：{错误:#}"),
                }
            }
        }
    }

    let 监听器 = TcpListener::bind(&参数.监听地址)
        .with_context(|| format!("无法监听地址 {}", 参数.监听地址))?;
    eprintln!("sheetdb-auth 已启动，监听 {}", 参数.监听地址);

    for 连接 in 监听器.incoming().flatten() {
        let 状态拷贝 = Arc::clone(&状态);
        std::thread::spawn(move || {
            let _ = 处理连接(连接, &状态拷贝);
        });
    }
    Ok(())
}

fn 处理连接(mut 流: TcpStream, 状态: &共享状态) -> Result<()> {
    let 读流 = 流.try_clone()?;
    let mut 读取器 = BufReader::new(读流);
    let mut 首行 = String::new();
    if 读取器.read_line(&mut 首行)? == 0 {
        return Ok(());
    }
    let 段落: Vec<&str> = 首行.split_whitespace().collect();
    if 段落.len() < 2 {
        return 发送Json(&mut 流, 400, &json!({"ok": false, "error": "非法 HTTP 请求"}));
    }
    let 方法 = 段落[0];
    let 路径 = 段落[1].split('?').next().unwrap_or(段落[1]);

    let mut 内容长度 = 0_usize;
    let mut 头集合: HashMap<String, String> = HashMap::new();
    loop {
        let mut 行 = String::new();
        读取器.read_line(&mut 行)?;
        let 裁剪 = 行.trim();
        if 裁剪.is_empty() {
            break;
        }
        if let Some((键, 值)) = 裁剪.split_once(':') {
            let 小写键 = 键.trim().to_ascii_lowercase();
            let 值文本 = 值.trim().to_string();
            if 小写键 == "content-length" {
                内容长度 = 值文本.parse().unwrap_or(0);
            }
            头集合.insert(小写键, 值文本);
        }
    }

    let mut 请求体 = vec![0_u8; 内容长度.min(64 * 1024)];
    if !请求体.is_empty() {
        读取器.read_exact(&mut 请求体)?;
    }

    match (方法, 路径) {
        ("GET", "/health") => 发送Json(&mut 流, 200, &json!({"ok": true})),
        ("POST", "/auth/login") => 处理登录(&mut 流, &请求体, 状态),
        ("POST", "/auth/register") => 处理注册(&mut 流, &请求体, &头集合, 状态),
        ("POST", "/auth/change-password") => 处理改密(&mut 流, &请求体, 状态),
        ("GET", "/auth/users") => 处理列出账号(&mut 流, &头集合, 状态),
        _ => 发送Json(&mut 流, 404, &json!({"ok": false, "error": "未找到接口"})),
    }
}

fn 处理登录(流: &mut TcpStream, 请求体: &[u8], 状态: &共享状态) -> Result<()> {
    let 载荷: Value = match serde_json::from_slice(请求体) {
        Ok(v) => v,
        Err(_) => return 发送Json(流, 400, &json!({"ok": false, "error": "请求 JSON 格式非法"})),
    };
    let 账号 = 载荷.get("账号").or_else(|| 载荷.get("username")).and_then(Value::as_str).unwrap_or("").trim();
    let 密码 = 载荷.get("密码").or_else(|| 载荷.get("password")).and_then(Value::as_str).unwrap_or("");

    let 守卫 = 状态.仓库.lock().unwrap();
    let Some(记录) = 守卫.账号表.get(账号) else {
        return 发送Json(流, 401, &json!({"ok": false, "error": "账号或密码错误"}));
    };
    if 记录.状态 != "正常" {
        return 发送Json(流, 403, &json!({"ok": false, "error": "该账号已被禁用"}));
    }
    if 计算加盐哈希(&记录.密码盐, 密码) != 记录.密码哈希 {
        return 发送Json(流, 401, &json!({"ok": false, "error": "账号或密码错误"}));
    }
    发送Json(
        流,
        200,
        &json!({
            "ok": true,
            "账号": 记录.账号,
            "姓名": 记录.姓名,
            "部门": 记录.部门,
            "identity": 记录.identity,
            "token": 记录.token,
        }),
    )
}

fn 处理注册(
    流: &mut TcpStream,
    请求体: &[u8],
    头集合: &HashMap<String, String>,
    状态: &共享状态,
) -> Result<()> {
    let 密钥 = 头集合.get("x-admin-key").map(String::as_str).unwrap_or("");
    if 密钥 != 状态.管理密钥 {
        return 发送Json(流, 403, &json!({"ok": false, "error": "缺少有效管理密钥"}));
    }
    let 载荷: Value = serde_json::from_slice(请求体).unwrap_or_default();
    let 账号 = 载荷.get("账号").and_then(Value::as_str).unwrap_or("").trim();
    let 密码 = 载荷.get("密码").and_then(Value::as_str).unwrap_or("");
    let 姓名 = 载荷.get("姓名").and_then(Value::as_str).unwrap_or(账号).trim();
    let 部门 = 载荷.get("部门").and_then(Value::as_str).unwrap_or("默认部门").trim();
    if 账号.is_empty() || 密码.len() < 4 {
        return 发送Json(流, 400, &json!({"ok": false, "error": "账号不能为空且密码至少 4 位"}));
    }
    match 状态.创建账号并签发(账号, 密码, 姓名, 部门) {
        Ok(记录) => 发送Json(
            流,
            200,
            &json!({
                "ok": true,
                "账号": 记录.账号,
                "姓名": 记录.姓名,
                "部门": 记录.部门,
                "identity": 记录.identity,
            }),
        ),
        Err(错误) => 发送Json(流, 500, &json!({"ok": false, "error": format!("{错误:#}")})),
    }
}

fn 处理改密(流: &mut TcpStream, 请求体: &[u8], 状态: &共享状态) -> Result<()> {
    let 载荷: Value = serde_json::from_slice(请求体).unwrap_or_default();
    let 账号 = 载荷.get("账号").and_then(Value::as_str).unwrap_or("").trim();
    let 旧密码 = 载荷.get("旧密码").and_then(Value::as_str).unwrap_or("");
    let 新密码 = 载荷.get("新密码").and_then(Value::as_str).unwrap_or("");
    if 新密码.len() < 4 {
        return 发送Json(流, 400, &json!({"ok": false, "error": "新密码至少 4 位"}));
    }
    let mut 守卫 = 状态.仓库.lock().unwrap();
    let Some(记录) = 守卫.账号表.get_mut(账号) else {
        return 发送Json(流, 404, &json!({"ok": false, "error": "账号不存在"}));
    };
    if 计算加盐哈希(&记录.密码盐, 旧密码) != 记录.密码哈希 {
        return 发送Json(流, 401, &json!({"ok": false, "error": "旧密码错误"}));
    }
    记录.密码哈希 = 计算加盐哈希(&记录.密码盐, 新密码);
    状态.保存到磁盘(&守卫)?;
    发送Json(流, 200, &json!({"ok": true}))
}

fn 处理列出账号(
    流: &mut TcpStream,
    头集合: &HashMap<String, String>,
    状态: &共享状态,
) -> Result<()> {
    let 密钥 = 头集合.get("x-admin-key").map(String::as_str).unwrap_or("");
    if 密钥 != 状态.管理密钥 {
        return 发送Json(流, 403, &json!({"ok": false, "error": "缺少有效管理密钥"}));
    }
    let 守卫 = 状态.仓库.lock().unwrap();
    let 列表: Vec<Value> = 守卫
        .账号表
        .values()
        .map(|记录| {
            json!({
                "账号": 记录.账号,
                "姓名": 记录.姓名,
                "部门": 记录.部门,
                "identity": 记录.identity,
                "状态": 记录.状态,
            })
        })
        .collect();
    发送Json(流, 200, &json!({"ok": true, "users": 列表}))
}

fn 发送Json(流: &mut TcpStream, 状态码: u16, 载荷: &Value) -> Result<()> {
    let 文本 = serde_json::to_string(载荷)?;
    let 原因 = match 状态码 {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let 响应 = format!(
        "HTTP/1.1 {状态码} {原因}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{文本}",
        文本.len()
    );
    流.write_all(响应.as_bytes())?;
    流.flush()?;
    Ok(())
}

/// 向 SpacetimeDB `/v1/identity` 申请一对真实 ES256 Identity 与 JWT Token。
fn 申请Spacetime身份(数据库地址: &str) -> Result<(String, String)> {
    let 去掉协议 = 数据库地址
        .strip_prefix("http://")
        .or_else(|| 数据库地址.strip_prefix("https://"))
        .unwrap_or(数据库地址);
    let 主机端口 = 去掉协议.split('/').next().unwrap_or(去掉协议);
    let mut 流 = TcpStream::connect(主机端口)
        .with_context(|| format!("无法连接 SpacetimeDB {主机端口} 签发身份"))?;
    let 请求 = format!(
        "POST /v1/identity HTTP/1.1\r\nHost: {主机端口}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    流.write_all(请求.as_bytes())?;
    流.flush()?;
    let mut 响应 = String::new();
    流.read_to_string(&mut 响应)?;
    let (_, 正文) = 响应.split_once("\r\n\r\n").context("SpacetimeDB 响应格式非法")?;
    let json正文 = 正文.trim();
    let 解析: Value = serde_json::from_str(json正文)
        .with_context(|| format!("解析 /v1/identity 响应失败：{json正文}"))?;
    let identity = 解析.get("identity").and_then(Value::as_str).context("缺少 identity")?.to_string();
    let token = 解析.get("token").and_then(Value::as_str).context("缺少 token")?.to_string();
    Ok((identity, token))
}

/// 纯 Rust 零外部依赖 SHA-256 迭代加盐哈希（10,000 轮防彩虹表与暴力破解）。
fn 计算加盐哈希(盐: &str, 密码: &str) -> String {
    let mut 缓冲 = format!("{盐}:{密码}").into_bytes();
    for _ in 0..10_000 {
        缓冲 = sha256(&缓冲).to_vec();
    }
    缓冲.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(数据: &[u8]) -> [u8; 32] {
    const 常量表: [u32; 64] = [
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
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let 位长 = (数据.len() as u64) * 8;
    let mut 填充 = 数据.to_vec();
    填充.push(0x80);
    while 填充.len() % 64 != 56 {
        填充.push(0);
    }
    填充.extend_from_slice(&位长.to_be_bytes());

    for 块 in 填充.chunks_exact(64) {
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
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(常量表[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (槽, 增量) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *槽 = 槽.wrapping_add(增量);
        }
    }
    let mut 输出 = [0_u8; 32];
    for (i, 值) in h.iter().enumerate() {
        输出[i * 4..i * 4 + 4].copy_from_slice(&值.to_be_bytes());
    }
    输出
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 加盐哈希稳定且区分不同密码() {
        let h1 = 计算加盐哈希("salt", "123456");
        let h2 = 计算加盐哈希("salt", "123456");
        let h3 = 计算加盐哈希("salt", "654321");
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
        assert_eq!(h1.len(), 64);
    }
}
