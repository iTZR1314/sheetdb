//! 本地登录会话持久化（自动免登，仅存 ES256 Token 不存明文密码）与本地表快照缓存（启动秒开）。

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sheetdb_ir::工作簿架构;

/// 持久化到本地配置目录的登录会话（不含明文密码）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct 本地登录会话 {
    pub server_url: String,
    pub auth_url: String,
    pub database: String,
    #[serde(default)]
    pub company: String,
    pub username: String,
    pub name: String,
    pub dept: String,
    pub identity: String,
    pub token: String,
    pub auto_login: bool,
}

/// 持久化到本地缓存目录的库级表快照，用于启动 50ms 内秒开渲染。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct 本地库缓存 {
    pub database: String,
    pub schema: 工作簿架构,
    pub 表快照矩阵: HashMap<String, Vec<Vec<String>>>,
}

fn 会话文件路径() -> Option<PathBuf> {
    let 家 = std::env::var("HOME").ok().map(PathBuf::from)?;
    #[cfg(target_os = "macos")]
    let 目录 = 家.join("Library/Application Support/SheetDB");
    #[cfg(not(target_os = "macos"))]
    let 目录 = 家.join(".config/sheetdb");
    Some(目录.join("session.json"))
}

fn 缓存文件路径(库名: &str) -> Option<PathBuf> {
    let 家 = std::env::var("HOME").ok().map(PathBuf::from)?;
    let 安全名: String = 库名
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    Some(家.join(".cache/sheetdb").join(format!("{安全名}.cache.json")))
}

pub fn 加载登录会话() -> Option<本地登录会话> {
    let 路径 = 会话文件路径()?;
    let 内容 = std::fs::read_to_string(路径).ok()?;
    serde_json::from_str(&内容).ok()
}

pub fn 保存登录会话(会话: &本地登录会话) -> Result<()> {
    let 路径 = 会话文件路径().context("无法定位用户配置目录")?;
    if let Some(父) = 路径.parent() {
        std::fs::create_dir_all(父)?;
    }
    let 文本 = serde_json::to_string_pretty(会话)?;
    std::fs::write(&路径, 文本)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&路径, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn 清除登录会话() {
    if let Some(路径) = 会话文件路径() {
        let _ = std::fs::remove_file(路径);
    }
}

pub fn 加载库缓存(库名: &str) -> Option<本地库缓存> {
    let 路径 = 缓存文件路径(库名)?;
    let 内容 = std::fs::read_to_string(路径).ok()?;
    serde_json::from_str(&内容).ok()
}

pub fn 保存库缓存(缓存: &本地库缓存) -> Result<()> {
    let 路径 = 缓存文件路径(&缓存.database).context("无法定位本地缓存目录")?;
    if let Some(父) = 路径.parent() {
        std::fs::create_dir_all(父)?;
    }
    let 文本 = serde_json::to_string(缓存)?;
    std::fs::write(路径, 文本)?;
    Ok(())
}
