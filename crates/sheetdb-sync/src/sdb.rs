//! `.sdb` 专属云端工作台容器格式（与普通 `.xlsx` 彻底隔离）。
//!
//! 单文件自包含：
//! - `connection`：云端 SpacetimeDB 地址、认证服务、数据库名、登录账号与 ES256 Token（不存明文密码）
//! - `schema`：受管表域/区/表架构快照
//! - `table_cache`：受管表单元格文本快照（用于 WebSocket 增量差分）
//! - `workbook_xlsx_base64`：原生工作簿二进制（100% 保留用户自定义列宽、样式、图表、右侧自由区与 `#` 自由工作表）

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sheetdb_ir::工作簿架构;

use crate::cache::本地登录会话;

pub const SDB格式版本: u32 = 1;

/// `.sdb` 专属工作台文件完整结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct 工作台文件 {
    pub version: u32,
    pub connection: 本地登录会话,
    pub schema: Option<工作簿架构>,
    #[serde(default)]
    pub table_cache: HashMap<String, Vec<Vec<String>>>,
    /// 内嵌原生工作簿（`.xlsx` 字节的 Base64），保留用户全部样式、列宽、图表与 `#` 自由区。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbook_xlsx_base64: Option<String>,
}

impl 工作台文件 {
    /// 生成脱敏分享模板（清除个人 `token` 与 `identity`，保留服务端连接、样式与 `#` 自由看板）。
    pub fn 脱敏模板(&self) -> Self {
        let mut 拷贝 = self.clone();
        拷贝.connection.token.clear();
        拷贝.connection.identity.clear();
        拷贝.connection.username.clear();
        拷贝.connection.name.clear();
        拷贝.connection.auto_login = false;
        拷贝
    }
}

/// 返回默认工作台 `.sdb` 文件路径（`~/Library/Application Support/SheetDB/<库名>.sdb`）。
pub fn 默认工作台路径(库名: &str) -> Option<PathBuf> {
    let 家 = std::env::var("HOME").ok().map(PathBuf::from)?;
    #[cfg(target_os = "macos")]
    let 目录 = 家.join("Library/Application Support/SheetDB");
    #[cfg(not(target_os = "macos"))]
    let 目录 = 家.join(".config/sheetdb");
    let 安全名: String = 库名
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    Some(目录.join(format!("{安全名}.sdb")))
}

/// 原子写入 `.sdb` 工作台文件（先写临时文件再替换，防崩溃损坏）。
pub fn 写入工作台文件(路径: &Path, 工作台: &工作台文件) -> Result<()> {
    if let Some(父) = 路径.parent() {
        if !父.as_os_str().is_empty() {
            std::fs::create_dir_all(父)?;
        }
    }
    let 文本 = serde_json::to_string_pretty(工作台)?;
    let 临时路径 = 路径.with_extension("sdb.tmp");
    std::fs::write(&临时路径, 文本)
        .with_context(|| format!("写入临时工作台文件失败：{}", 临时路径.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&临时路径, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&临时路径, 路径)
        .with_context(|| format!("保存工作台文件失败：{}", 路径.display()))?;
    Ok(())
}

/// 读取并解析 `.sdb` 工作台文件。
pub fn 读取工作台文件(路径: &Path) -> Result<工作台文件> {
    let 内容 = std::fs::read_to_string(路径)
        .with_context(|| format!("无法读取工作台文件：{}", 路径.display()))?;
    let 工作台: 工作台文件 = serde_json::from_str(&内容)
        .with_context(|| format!("工作台文件格式无效：{}", 路径.display()))?;
    if 工作台.version == 0 || 工作台.version > SDB格式版本 {
        bail!("不支持的 .sdb 版本号：{}", 工作台.version);
    }
    Ok(工作台)
}

/// 将 `.sdb` 内嵌的工作簿解包为临时 `.xlsx` 供 GridCraft 原生引擎加载（保留全部样式与图表）。
pub fn 解包工作簿到临时路径(工作台: &工作台文件) -> Result<Option<PathBuf>> {
    let Some(ref b64) = 工作台.workbook_xlsx_base64 else {
        return Ok(None);
    };
    let 字节 = base64解码(b64)?;
    if 字节.is_empty() {
        return Ok(None);
    }
    let 安全名: String = 工作台
        .connection
        .database
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let 临时路径 = std::env::temp_dir().join(format!("sheetdb_ws_{安全名}.xlsx"));
    std::fs::write(&临时路径, 字节)?;
    Ok(Some(临时路径))
}

/// 读取临时 `.xlsx` 文件并编码为 Base64 以内嵌到 `.sdb`。
pub fn 编码工作簿文件(xlsx路径: &Path) -> Result<String> {
    let 字节 = std::fs::read(xlsx路径)
        .with_context(|| format!("读取临时工作簿失败：{}", xlsx路径.display()))?;
    Ok(base64编码(&字节))
}

pub fn base64编码(数据: &[u8]) -> String {
    const 字母表: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut 输出 = String::with_capacity(数据.len().div_ceil(3) * 4);
    for 块 in 数据.chunks(3) {
        let b0 = 块[0] as usize;
        let b1 = 块.get(1).copied().unwrap_or(0) as usize;
        let b2 = 块.get(2).copied().unwrap_or(0) as usize;
        输出.push(字母表[(b0 >> 2) & 0x3F] as char);
        输出.push(字母表[((b0 & 0x03) << 4) | ((b1 >> 4) & 0x0F)] as char);
        输出.push(if 块.len() > 1 { 字母表[((b1 & 0x0F) << 2) | ((b2 >> 6) & 0x03)] as char } else { '=' });
        输出.push(if 块.len() > 2 { 字母表[b2 & 0x3F] as char } else { '=' });
    }
    输出
}

pub fn base64解码(文本: &str) -> Result<Vec<u8>> {
    let 有效: Vec<u8> = 文本.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !有效.len().is_multiple_of(4) {
        bail!("Base64 长度非法");
    }
    let 解码单字符 = |b: u8| -> Result<u8> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => bail!("Base64 包含非法字符"),
        }
    };
    let mut 输出 = Vec::with_capacity(有效.len() / 4 * 3);
    for 块 in 有效.chunks_exact(4) {
        let v0 = 解码单字符(块[0])?;
        let v1 = 解码单字符(块[1])?;
        输出.push((v0 << 2) | (v1 >> 4));
        if 块[2] != b'=' {
            let v2 = 解码单字符(块[2])?;
            输出.push((v1 << 4) | (v2 >> 2));
            if 块[3] != b'=' {
                let v3 = 解码单字符(块[3])?;
                输出.push((v2 << 6) | v3);
            }
        }
    }
    Ok(输出)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64与sdb脱敏往返无损() {
        let 原文 = b"PK\x03\x04sheetdb-xlsx-payload-2026!";
        let 编 = base64编码(原文);
        assert_eq!(base64解码(&编).unwrap(), 原文);

        let 原文件 = 工作台文件 {
            version: SDB格式版本,
            connection: 本地登录会话 {
                server_url: "http://100.78.159.43:32100".into(),
                auth_url: "http://100.78.159.43:32101".into(),
                database: "parkwise".into(),
                company: String::new(),
                username: "admin".into(),
                name: "系统管理员".into(),
                dept: "总部".into(),
                identity: "c200".into(),
                token: "secret-jwt".into(),
                auto_login: true,
            },
            schema: None,
            table_cache: HashMap::new(),
            workbook_xlsx_base64: Some(编),
        };
        let 模板 = 原文件.脱敏模板();
        assert!(模板.connection.token.is_empty());
        assert_eq!(模板.connection.database, "parkwise");
        assert!(模板.workbook_xlsx_base64.is_some());
    }
}
