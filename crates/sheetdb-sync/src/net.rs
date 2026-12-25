//! 统一 TCP / TLS 传输流（支持 `http://`、`https://`、`ws://`、`wss://`，基于 `rustls` + 系统根证书）。

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use rustls_platform_verifier::ConfigVerifierExt;

/// 统一明文 TCP 与 TLS 加密流，供 HTTP 与 WebSocket 客户端共享。
pub enum 传输流 {
    明文(TcpStream),
    加密(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl 传输流 {
    pub fn 设置读超时(&self, 超时: Option<Duration>) -> io::Result<()> {
        match self {
            Self::明文(s) => s.set_read_timeout(超时),
            Self::加密(s) => s.get_ref().set_read_timeout(超时),
        }
    }
}

impl Read for 传输流 {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::明文(s) => s.read(buf),
            Self::加密(s) => s.read(buf),
        }
    }
}

impl Write for 传输流 {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::明文(s) => s.write(buf),
            Self::加密(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::明文(s) => s.flush(),
            Self::加密(s) => s.flush(),
        }
    }
}

fn 全局tls配置() -> Result<Arc<ClientConfig>> {
    static 配置: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    let 结果 = 配置.get_or_init(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        ClientConfig::with_platform_verifier()
            .map(Arc::new)
            .map_err(|e| format!("初始化系统 TLS 证书校验器失败：{e}"))
    });
    match 结果 {
        Ok(cfg) => Ok(Arc::clone(cfg)),
        Err(msg) => anyhow::bail!("{msg}"),
    }
}

/// 解析 `http(s)://` 或 `ws(s)://` 地址并建立对应的明文或 TLS 连接，返回 `(流, Host头)`。
pub fn 连接地址(原始地址: &str) -> Result<(传输流, String)> {
    let 裁剪 = 原始地址.trim().trim_end_matches('/');
    let (使用tls, 剩余) = if let Some(rest) = 裁剪.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = 裁剪.strip_prefix("wss://") {
        (true, rest)
    } else if let Some(rest) = 裁剪.strip_prefix("http://") {
        (false, rest)
    } else if let Some(rest) = 裁剪.strip_prefix("ws://") {
        (false, rest)
    } else {
        (false, 裁剪)
    };
    let 主机端口段 = 剩余.split('/').next().unwrap_or(剩余);
    let (主机名, 连接目标) = if 主机端口段.contains(':') {
        let host = 主机端口段.split(':').next().unwrap_or(主机端口段);
        (host.to_string(), 主机端口段.to_string())
    } else if 使用tls {
        (主机端口段.to_string(), format!("{主机端口段}:443"))
    } else {
        (主机端口段.to_string(), format!("{主机端口段}:80"))
    };

    let tcp = TcpStream::connect(&连接目标)
        .with_context(|| format!("无法连接到服务端 {连接目标}"))?;

    if !使用tls {
        return Ok((传输流::明文(tcp), 主机端口段.to_string()));
    }

    let cfg = 全局tls配置()?;
    let server_name = ServerName::try_from(主机名.clone())
        .map_err(|_| anyhow::anyhow!("非法 TLS 主机名：{主机名}"))?;
    let conn = ClientConnection::new(cfg, server_name)
        .with_context(|| format!("创建 TLS 握手连接失败：{主机名}"))?;
    Ok((传输流::加密(Box::new(StreamOwned::new(conn, tcp))), 主机端口段.to_string()))
}

/// 提取 URL 中的路径前缀（如 `https://kwzg.yizuw.cn/mingde` → `"/mingde"`，`https://yz.furong.org` → `""`）。
pub fn 提取路径前缀(原始地址: &str) -> String {
    let 裁剪 = 原始地址.trim().trim_end_matches('/');
    let 剩余 = 裁剪
        .strip_prefix("https://")
        .or_else(|| 裁剪.strip_prefix("wss://"))
        .or_else(|| 裁剪.strip_prefix("http://"))
        .or_else(|| 裁剪.strip_prefix("ws://"))
        .unwrap_or(裁剪);
    match 剩余.find('/') {
        Some(pos) => 剩余[pos..].trim_end_matches('/').to_string(),
        None => String::new(),
    }
}
