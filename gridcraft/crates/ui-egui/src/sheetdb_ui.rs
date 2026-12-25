//! Built-in SheetDB ⇄ SpacetimeDB native live-sync integration for GridCraft desktop.
//!
//! Runs `sheetdb_sync::同步桥` on a background thread over an in-process channel (`ChannelTransport`)
//! so network I/O never blocks the egui UI thread, while grid reads/writes execute directly via
//! `crate::control::handle` on the UI thread without any TCP socket or external CLI process.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use egui::{Color32, RichText, Ui, vec2};
use serde_json::Value as Json;
use sheetdb_compiler::生成SpacetimeDB模块;
use sheetdb_ir::{列定义, 列模式, 列类型, 列角色, 分析架构, 架构变更, 表定义};
use sheetdb_sync::{
    GridCraft客户端, SDB格式版本, Spacetime客户端, Spacetime订阅流, 写入工作台文件, 保存库缓存,
    保存登录会话, 加载库缓存, 加载登录会话, 同步事件, 同步桥, 工作台文件, 权限策略行, 本地库缓存,
    本地登录会话, 清除登录会话, 浏览器OAuth登录ParkWise, 申请匿名身份, 用户成员行, 用户权限快照,
    注册账号到认证服务, 登录ParkWise网关, 登录会话, 登录认证服务, 编码工作簿文件, 表格传输通道,
    解包工作簿到临时路径, 读取工作台文件, 账单索引项, 默认工作台路径,
};

use crate::SheetApp;
use crate::control::Outcome;
use crate::icons::Icon;
use crate::sheetdb_admin::{AdminAction, AdminUiState};
use crate::theme::Tokens;
use crate::widgets::big_button;

const DEFAULT_SERVER_URL: &str = "http://100.78.159.43:32100";
const DEFAULT_AUTH_URL: &str = "http://100.78.159.43:32101";
const DEFAULT_ADMIN_KEY: &str = "sheetdb-admin-2026";
const DEFAULT_DATABASE: &str = "parkwise";
const PARKWISE_CLOUD_URL: &str = "https://kwzg.yizuw.cn";
const PARKWISE_STAGING_URL: &str = "https://yz.furong.org";
const PARKWISE_DEFAULT_DB: &str = "yizu-server-yz18m";
const DEFAULT_COMPANY: &str = "mingde";
const DEFAULT_REMOTE_HOST: &str = "zhoumaosen@100.78.159.43";
const DEFAULT_CONTAINER: &str = "sheetdb-stdb";
const DEFAULT_POLL_MS: u64 = 500;
const MAX_CMDS_PER_FRAME: usize = 64;
const MAX_LOG_LINES: usize = 30;

/// Connection settings edited in the SheetDB dialog.
#[derive(Clone, Debug)]
pub struct SheetDbConfig {
    pub server_url: String,
    pub auth_url: String,
    pub database: String,
    pub company: String,
    pub username: String,
    pub password: String,
    pub show_password: bool,
    pub auto_login: bool,
    pub remote_host: String,
    pub container: String,
    pub poll_ms: u64,
}

impl Default for SheetDbConfig {
    fn default() -> Self {
        Self {
            server_url: PARKWISE_CLOUD_URL.to_string(),
            auth_url: String::new(),
            database: PARKWISE_DEFAULT_DB.to_string(),
            company: DEFAULT_COMPANY.to_string(),
            username: String::new(),
            password: String::new(),
            show_password: false,
            auto_login: true,
            remote_host: DEFAULT_REMOTE_HOST.to_string(),
            container: DEFAULT_CONTAINER.to_string(),
            poll_ms: DEFAULT_POLL_MS,
        }
    }
}

/// Live connection state rendered in the title bar, ribbon, and modal dialog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SheetDbStatus {
    #[default]
    Disconnected,
    Connecting,
    Connected {
        database: String,
        tables: usize,
    },
    Error(String),
}

struct GridCmd {
    method: String,
    params: Json,
    reply: Sender<Json>,
}

type DomainTree = Vec<(String, Vec<(String, Vec<(String, bool)>)>)>;

enum WorkerEvent {
    Connected { database: String, tables: usize, tree: DomainTree, user: 用户权限快照, schema: sheetdb_ir::工作簿架构 },
    BillsUpdated(Vec<账单索引项>),
    AdminData { users: Vec<用户成员行>, policies: Vec<权限策略行> },
    DesignModeChanged(bool),
    Log(String),
    Toast(String),
    Error(String),
    Stopped,
}

struct WorkerHandle {
    stop: Arc<AtomicBool>,
    force_sync: Arc<AtomicBool>,
    publish_schema: Arc<AtomicBool>,
    admin_tx: Sender<AdminAction>,
    cmd_rx: Receiver<GridCmd>,
    event_rx: Receiver<WorkerEvent>,
}

/// Per-app SheetDB native sync controller.
pub struct SheetDbUi {
    pub config: SheetDbConfig,
    pub status: SheetDbStatus,
    pub show_dialog: bool,
    pub show_sidebar: bool,
    pub domain_tree: DomainTree,
    pub bill_index: Vec<账单索引项>,
    pub active_zone: Option<(String, String)>,
    pub current_user: Option<用户权限快照>,
    pub active_schema: Option<sheetdb_ir::工作簿架构>,
    pub design_mode: bool,
    pub sdb_path: Option<PathBuf>,
    pending_open_sdb: Option<PathBuf>,
    pub admin: AdminUiState,
    pub logs: Vec<String>,
    auto_login_checked: bool,
    worker: Option<WorkerHandle>,
}

impl Default for SheetDbUi {
    fn default() -> Self {
        let mut config = SheetDbConfig::default();
        if let Some(saved) = 加载登录会话() {
            config.server_url = saved.server_url;
            config.auth_url = saved.auth_url;
            config.database = saved.database;
            config.company = saved.company;
            config.username = saved.username;
            config.auto_login = saved.auto_login;
            config.password.clear();
        }
        Self {
            config,
            status: SheetDbStatus::default(),
            show_dialog: false,
            show_sidebar: true,
            domain_tree: Vec::new(),
            bill_index: Vec::new(),
            active_zone: None,
            current_user: None,
            active_schema: None,
            design_mode: false,
            sdb_path: None,
            pending_open_sdb: None,
            admin: AdminUiState::default(),
            logs: Vec::new(),
            auto_login_checked: false,
            worker: None,
        }
    }
}

impl SheetDbUi {
    pub fn is_connected(&self) -> bool {
        matches!(self.status, SheetDbStatus::Connected { .. })
    }

    pub fn is_busy(&self) -> bool {
        self.worker.is_some()
    }

    /// Finds `(domain, zone)` for a managed table name.
    pub fn zone_of_table(&self, table: &str) -> Option<(String, String)> {
        for (domain, zones) in &self.domain_tree {
            for (zone, tables) in zones {
                if tables.iter().any(|(t, _)| t == table) {
                    return Some((domain.clone(), zone.clone()));
                }
            }
        }
        None
    }

    pub fn can_publish_schema(&self) -> bool {
        let is_external_readonly = self.active_schema.as_ref().is_some_and(|s| {
            !s.表列表.is_empty()
                && s.表列表
                    .iter()
                    .all(|t| t.列列表.iter().all(|c| c.模式 != 列模式::输入))
        });
        if is_external_readonly {
            return false;
        }
        self.current_user.as_ref().is_none_or(用户权限快照::可发布结构)
    }

    /// Returns the server-side formula formatted for the formula bar (`fx`) when a computed cell
    /// is selected in Run Mode (e.g. `G3` shows `=E3 - F3`), while keeping the authoritative server
    /// value in the grid cell itself.
    pub fn formula_bar_override(&self, sheet: &str, row_0: u32, col_0: u32) -> Option<String> {
        if !self.is_connected() || self.design_mode || row_0 == 0 {
            return None;
        }
        let table = self.active_schema.as_ref()?.查找表(sheet)?;
        let col = table.列列表.get(col_0 as usize)?;
        let raw = col.公式.as_deref()?;
        let row_1 = row_0 + 1;
        let mut display = raw.to_string();
        for (idx, c) in table.列列表.iter().enumerate() {
            let structured = format!("[@{}]", c.列名);
            let a1 = format!("{}{row_1}", sheetdb_sync::列索引转字母(idx));
            display = display.replace(&structured, &a1);
        }
        Some(display)
    }

    /// Returns whether `sheet_name` should be shown in the bottom tab strip for the active zone.
    /// Managed tables in other zones are hidden from the bottom strip (and navigated via the left sidebar),
    /// while tables in the active zone and user freeform (`#` / newly created) sheets stay visible.
    pub fn tab_visible_in_active_zone(&self, sheet_name: &str, active_sheet: &str) -> bool {
        if !self.is_connected() || self.domain_tree.is_empty() {
            return true;
        }
        let Some(sheet_zone) = self.zone_of_table(sheet_name) else {
            return true;
        };
        let current_zone = self
            .zone_of_table(active_sheet)
            .or_else(|| self.active_zone.clone())
            .or_else(|| {
                self.domain_tree
                    .first()
                    .and_then(|(d, zs)| zs.first().map(|(z, _)| (d.clone(), z.clone())))
            });
        current_zone.is_none_or(|z| z == sheet_zone)
    }

    /// Formats the centered window title when connected, e.g. `parkwise · 招商域 / 房源区`.
    pub fn window_title(&self, app: &SheetApp) -> Option<String> {
        let SheetDbStatus::Connected { database, .. } = &self.status else {
            return None;
        };
        let active_sheet = app
            .session
            .active()
            .and_then(|d| d.wb.active())
            .map(|sh| sh.name.as_str())
            .unwrap_or("");
        for (domain, zones) in &self.domain_tree {
            for (zone, tables) in zones {
                if tables.iter().any(|(t, _)| t == active_sheet) {
                    return Some(format!("{database} · {domain} / {zone}"));
                }
            }
        }
        Some(database.clone())
    }

    pub fn connect(&mut self, ctx: &egui::Context) {
        self.connect_internal(ctx, None, false);
    }

    pub fn connect_browser_oauth(&mut self, ctx: &egui::Context) {
        self.connect_internal(ctx, None, true);
    }

    pub fn connect_with_saved(&mut self, ctx: &egui::Context, saved: 本地登录会话) {
        self.config.server_url = saved.server_url.clone();
        self.config.auth_url = saved.auth_url.clone();
        self.config.database = saved.database.clone();
        self.config.company = saved.company.clone();
        self.config.username = saved.username.clone();
        self.config.auto_login = saved.auto_login;
        self.connect_internal(ctx, Some(saved), false);
    }

    pub fn queue_open_sdb(&mut self, path: PathBuf) {
        self.pending_open_sdb = Some(path);
    }

    pub fn open_sdb_file(&mut self, ctx: &egui::Context, path: PathBuf) {
        let sdb = match 读取工作台文件(&path) {
            Ok(w) => w,
            Err(err) => {
                self.status = SheetDbStatus::Error(format!("打开 .sdb 失败：{err:#}"));
                return;
            }
        };
        self.sdb_path = Some(path);
        self.config.server_url = sdb.connection.server_url.clone();
        self.config.auth_url = sdb.connection.auth_url.clone();
        self.config.database = sdb.connection.database.clone();
        self.config.company = sdb.connection.company.clone();
        self.config.username = sdb.connection.username.clone();
        self.config.auto_login = sdb.connection.auto_login;
        if sdb.connection.token.is_empty() {
            // 脱敏分享模板：打开登录窗让同事输入自己的账号密码
            self.show_dialog = true;
            let hint = if sdb.connection.company.is_empty() {
                sdb.connection.database.clone()
            } else {
                sdb.connection.company.clone()
            };
            self.push_log(format!("已载入模板（{hint}），请输入您的账号密码登录"));
        } else {
            self.connect_internal(ctx, Some(sdb.connection), false);
        }
    }

    fn connect_internal(&mut self, ctx: &egui::Context, saved: Option<本地登录会话>, browser_oauth: bool) {
        self.disconnect();
        let server_url = self.config.server_url.trim().to_string();
        let auth_url = self.config.auth_url.trim().to_string();
        let database = self.config.database.trim().to_string();
        let company = self.config.company.trim().to_string();
        let username = self.config.username.trim().to_string();
        let password = self.config.password.clone();
        let auto_login = self.config.auto_login;
        if server_url.is_empty() || (!browser_oauth && database.is_empty() && company.is_empty()) {
            self.status = SheetDbStatus::Error("服务端地址与公司名称不能为空".to_string());
            return;
        }
        let poll_ms = self.config.poll_ms.clamp(200, 10_000);
        let remote_host = self.config.remote_host.trim().to_string();
        let container = self.config.container.trim().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let force_sync = Arc::new(AtomicBool::new(false));
        let publish_schema = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let (admin_tx, admin_rx) = mpsc::channel();

        let worker_stop = Arc::clone(&stop);
        let worker_force = Arc::clone(&force_sync);
        let worker_publish = Arc::clone(&publish_schema);
        let worker_ctx = ctx.clone();

        self.status = SheetDbStatus::Connecting;
        let label = if company.is_empty() { database.clone() } else { company.clone() };
        if browser_oauth {
            self.push_log("已打开系统浏览器，请在浏览器中完成人机验证与登录授权…".to_string());
        } else {
            self.push_log(format!("正在以账号「{username}」登录 {label}…"));
        }

        let sdb_path = self.sdb_path.clone().or_else(|| 默认工作台路径(&label));
        self.sdb_path = sdb_path.clone();

        let spawn_result = std::thread::Builder::new().name("sheetdb-sync".to_string()).spawn(move || {
            let cfg = WorkerConfig {
                server_url,
                auth_url,
                database,
                company,
                username,
                password,
                browser_oauth,
                auto_login,
                saved_session: saved,
                sdb_path,
                remote_host,
                container,
                poll_ms,
            };
            let flags = WorkerFlags { stop: worker_stop, force_sync: worker_force, publish_schema: worker_publish };
            run_worker(cfg, flags, admin_rx, cmd_tx, event_tx, worker_ctx);
        });
        if let Err(err) = spawn_result {
            self.status = SheetDbStatus::Error(format!("启动同步线程失败：{err}"));
            return;
        }

        self.worker = Some(WorkerHandle { stop, force_sync, publish_schema, admin_tx, cmd_rx, event_rx });
    }

    pub fn logout(&mut self) {
        清除登录会话();
        self.disconnect();
        self.config.password.clear();
        self.push_log("已退出登录并清除本地自动登录会话".to_string());
    }

    pub fn disconnect(&mut self) {
        if let Some(handle) = self.worker.take() {
            handle.stop.store(true, Ordering::SeqCst);
        }
        self.status = SheetDbStatus::Disconnected;
        self.current_user = None;
        self.design_mode = false;
    }

    pub fn trigger_sync_now(&self) {
        if let Some(handle) = &self.worker {
            handle.force_sync.store(true, Ordering::SeqCst);
        }
    }

    pub fn trigger_publish_schema(&self) {
        if let Some(handle) = &self.worker {
            handle.publish_schema.store(true, Ordering::SeqCst);
            handle.force_sync.store(true, Ordering::SeqCst);
        }
    }

    pub fn send_admin(&self, action: AdminAction) {
        if let Some(handle) = &self.worker {
            let _ = handle.admin_tx.send(action);
            handle.force_sync.store(true, Ordering::SeqCst);
        }
    }

    fn push_log(&mut self, line: String) {
        self.logs.push(line);
        if self.logs.len() > MAX_LOG_LINES {
            let drain_count = self.logs.len() - MAX_LOG_LINES;
            self.logs.drain(0..drain_count);
        }
    }
}

impl Drop for SheetDbUi {
    fn drop(&mut self) {
        self.disconnect();
    }
}

/// In-process `表格传输通道` forwarding commands to `SheetApp::logic` on the UI thread.
struct ChannelTransport {
    cmd_tx: Sender<GridCmd>,
    ctx: egui::Context,
    stop: Arc<AtomicBool>,
}

impl 表格传输通道 for ChannelTransport {
    fn 发送请求(&mut self, 方法: &str, 参数: Json) -> anyhow::Result<Json> {
        if self.stop.load(Ordering::SeqCst) {
            anyhow::bail!("SheetDB 同步已断开");
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        self.cmd_tx
            .send(GridCmd { method: 方法.to_string(), params: 参数, reply: reply_tx })
            .map_err(|_| anyhow::anyhow!("UI 通道已关闭"))?;
        self.ctx.request_repaint();

        loop {
            if self.stop.load(Ordering::SeqCst) {
                anyhow::bail!("SheetDB 同步已断开");
            }
            match reply_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(resp) => {
                    if resp.get("ok").and_then(Json::as_bool) == Some(true) {
                        return Ok(resp.get("result").cloned().unwrap_or(Json::Null));
                    }
                    let msg = resp.get("error").and_then(Json::as_str).unwrap_or("未知内部命令错误");
                    anyhow::bail!("GridCraft `{方法}` 失败：{msg}");
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => anyhow::bail!("UI 通道已断开"),
            }
        }
    }
}

fn send_event(tx: &Sender<WorkerEvent>, ctx: &egui::Context, ev: WorkerEvent) {
    let _ = tx.send(ev);
    ctx.request_repaint();
}

struct WorkerConfig {
    server_url: String,
    auth_url: String,
    database: String,
    company: String,
    username: String,
    password: String,
    browser_oauth: bool,
    auto_login: bool,
    saved_session: Option<本地登录会话>,
    sdb_path: Option<PathBuf>,
    remote_host: String,
    container: String,
    poll_ms: u64,
}

struct WorkerFlags {
    stop: Arc<AtomicBool>,
    force_sync: Arc<AtomicBool>,
    publish_schema: Arc<AtomicBool>,
}

fn resolve_session(cfg: &mut WorkerConfig, stop: &AtomicBool) -> anyhow::Result<Option<登录会话>> {
    if let Some(ref saved) = cfg.saved_session {
        return Ok(Some(登录会话 {
            账号: saved.username.clone(),
            姓名: saved.name.clone(),
            部门: saved.dept.clone(),
            identity: saved.identity.clone(),
            token: saved.token.clone(),
        }));
    }
    if cfg.browser_oauth {
        let gw = 浏览器OAuth登录ParkWise(&cfg.server_url, &cfg.company, stop)?;
        cfg.server_url = gw.服务地址;
        cfg.database = gw.库名;
        cfg.company = gw.公司标识.clone();
        let sess = 登录会话 {
            账号: gw.账号,
            姓名: gw.公司名称,
            部门: gw.公司标识,
            identity: String::new(),
            token: gw.token,
        };
        if cfg.auto_login {
            let _ = 保存登录会话(&本地登录会话 {
                server_url: cfg.server_url.clone(),
                auth_url: String::new(),
                database: cfg.database.clone(),
                company: cfg.company.clone(),
                username: sess.账号.clone(),
                name: sess.姓名.clone(),
                dept: sess.部门.clone(),
                identity: sess.identity.clone(),
                token: sess.token.clone(),
                auto_login: true,
            });
        }
        return Ok(Some(sess));
    }
    if !cfg.username.is_empty() {
        let sess = if !cfg.auth_url.is_empty() {
            登录认证服务(&cfg.auth_url, &cfg.username, &cfg.password)?
        } else if !cfg.company.is_empty() {
            // 瞰维智管（ParkWise）统一网关三要素登录：公司名称 + 账号 + 密码
            let gw = 登录ParkWise网关(&cfg.server_url, &cfg.company, &cfg.username, &cfg.password)?;
            cfg.server_url = gw.服务地址;
            cfg.database = gw.库名;
            登录会话 {
                账号: gw.账号,
                姓名: gw.公司名称,
                部门: gw.公司标识,
                identity: String::new(),
                token: gw.token,
            }
        } else {
            // 直连原生 SpacetimeDB 库内 `login_with_password`
            let (identity, token) = 申请匿名身份(&cfg.server_url)?;
            let login_client = Spacetime客户端::新建(&cfg.server_url, &cfg.database, Some(token.clone()));
            login_client.调用库内账密登录(&cfg.username, &cfg.password)?;
            登录会话 {
                账号: cfg.username.clone(),
                姓名: cfg.username.clone(),
                部门: String::new(),
                identity,
                token,
            }
        };
        if cfg.auto_login {
            let _ = 保存登录会话(&本地登录会话 {
                server_url: cfg.server_url.clone(),
                auth_url: cfg.auth_url.clone(),
                database: cfg.database.clone(),
                company: cfg.company.clone(),
                username: sess.账号.clone(),
                name: sess.姓名.clone(),
                dept: sess.部门.clone(),
                identity: sess.identity.clone(),
                token: sess.token.clone(),
                auto_login: true,
            });
        }
        return Ok(Some(sess));
    }
    Ok(None)
}

fn run_worker(
    mut cfg: WorkerConfig,
    flags: WorkerFlags,
    admin_rx: Receiver<AdminAction>,
    cmd_tx: Sender<GridCmd>,
    event_tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let session = match resolve_session(&mut cfg, &flags.stop) {
        Ok(s) => s,
        Err(err) => {
            send_event(&event_tx, &ctx, WorkerEvent::Error(format!("登录失败：{err:#}")));
            return;
        }
    };

    let token = session.as_ref().map(|s| s.token.clone());
    let admin_client = Spacetime客户端::新建(&cfg.server_url, &cfg.database, token.clone());
    let client = Spacetime客户端::新建(&cfg.server_url, &cfg.database, token.clone());
    let full_schema = match client.拉取服务端架构() {
        Ok(s) => s,
        Err(err) => {
            send_event(&event_tx, &ctx, WorkerEvent::Error(format!("{err:#}")));
            return;
        }
    };

    let mut perm = if let Some(ref s) = session {
        match client.查询当前用户权限(&s.identity) {
            Ok(p) => p,
            Err(err) => {
                send_event(&event_tx, &ctx, WorkerEvent::Error(format!("权限校验失败：{err:#}")));
                return;
            }
        }
    } else {
        用户权限快照::default()
    };
    if !perm.启用鉴权 {
        if let Some(ref s) = session {
            perm.账号 = s.账号.clone();
            perm.姓名 = s.姓名.clone();
            perm.角色 = "只读联动".to_string();
        }
    }

    let visible_schema = 同步桥::按权限过滤架构(&full_schema, &perm);
    let table_count = visible_schema.表列表.len();
    let tree = build_domain_tree(&visible_schema, &perm);
    send_event(
        &event_tx,
        &ctx,
        WorkerEvent::Connected {
            database: cfg.database.clone(),
            tables: table_count,
            tree,
            user: perm.clone(),
            schema: visible_schema.clone(),
        },
    );

    let transport = ChannelTransport { cmd_tx, ctx: ctx.clone(), stop: Arc::clone(&flags.stop) };
    let grid = GridCraft客户端::从通道新建(Box::new(transport));
    let mut bridge = 同步桥::新建(visible_schema, client, grid);

    // 1. 优先从专属 .sdb 容器秒开恢复完整原生工作簿（保留列宽、样式、图表、# 自由表与快照），否则回退 JSON 缓存
    let mut restored_from_sdb = false;
    if let Some(ref sdb_file) = cfg.sdb_path {
        if sdb_file.exists() {
            if let Ok(ws_file) = 读取工作台文件(sdb_file) {
                if let Ok(Some(tmp_xlsx)) = 解包工作簿到临时路径(&ws_file) {
                    if bridge.从工作簿快照恢复(&tmp_xlsx.display().to_string(), &ws_file.table_cache).is_ok() {
                        let _ = bridge.锁定只读受管表(&perm);
                        restored_from_sdb = true;
                        send_event(&event_tx, &ctx, WorkerEvent::Log(format!("📦 已从 {} 恢复完整工作簿样式与自由区", sdb_file.display())));
                    }
                }
            }
        }
    }
    if !restored_from_sdb {
        if let Some(cached) = 加载库缓存(&cfg.database) {
            if bridge.从本地缓存初始化(&cached.表快照矩阵).is_ok() {
                let _ = bridge.锁定只读受管表(&perm);
                send_event(&event_tx, &ctx, WorkerEvent::Log("⚡ 已从本地缓存秒开渲染，正在建立 WebSocket 实时订阅…".to_string()));
            }
        } else {
            let _ = bridge.预建所有受管工作表();
        }
    }
    let init_bills = bridge.提取账单索引列表();
    if !init_bills.is_empty() {
        send_event(&event_tx, &ctx, WorkerEvent::BillsUpdated(init_bills));
    }

    // 2. 建立 SpacetimeDB 2.19 原生 WebSocket 单行增量推送订阅流（零全表轮询！）
    let queries = bridge.生成订阅查询列表();
    let mut ws = match Spacetime订阅流::连接并订阅(&cfg.server_url, &cfg.database, token.as_deref(), &queries) {
        Ok(stream) => {
            send_event(&event_tx, &ctx, WorkerEvent::Log("● WebSocket 实时推送已建立（单行增量模式，0 轮询）".to_string()));
            Some(stream)
        }
        Err(err) => {
            send_event(&event_tx, &ctx, WorkerEvent::Log(format!("WebSocket 握手失败，回退 HTTP 同步：{err}")));
            if let Ok(events) = bridge.初始化同步() {
                let _ = bridge.锁定只读受管表(&perm);
                emit_sync_events(&event_tx, &ctx, &events);
            }
            None
        }
    };

    sync_loop(&mut bridge, &mut ws, session.as_ref(), &admin_client, &cfg, &perm, &flags, &admin_rx, &event_tx, &ctx);
    // 退出前静默保存当前完整工作簿（含用户刚调的样式与自由表）回 .sdb 容器
    if let Some(ref sdb_file) = cfg.sdb_path {
        let _ = save_sdb_workspace(bridge_ref(&mut bridge), session.as_ref(), &cfg, sdb_file, false);
    }
    send_event(&event_tx, &ctx, WorkerEvent::Stopped);
}

fn bridge_ref(b: &mut 同步桥) -> &mut 同步桥 {
    b
}

fn save_sdb_workspace(
    bridge: &mut 同步桥,
    session: Option<&登录会话>,
    cfg: &WorkerConfig,
    target_path: &std::path::Path,
    sanitize: bool,
) -> anyhow::Result<()> {
    let tmp_xlsx = std::env::temp_dir().join(format!("sheetdb_save_{}.xlsx", cfg.database));
    let workbook_b64 = if bridge.导出当前工作簿到路径(&tmp_xlsx.display().to_string()).is_ok() {
        编码工作簿文件(&tmp_xlsx).ok()
    } else {
        None
    };
    let conn = 本地登录会话 {
        server_url: cfg.server_url.clone(),
        auth_url: cfg.auth_url.clone(),
        database: cfg.database.clone(),
        company: cfg.company.clone(),
        username: session.map(|s| s.账号.clone()).unwrap_or_else(|| cfg.username.clone()),
        name: session.map(|s| s.姓名.clone()).unwrap_or_default(),
        dept: session.map(|s| s.部门.clone()).unwrap_or_default(),
        identity: session.map(|s| s.identity.clone()).unwrap_or_default(),
        token: session.map(|s| s.token.clone()).unwrap_or_default(),
        auto_login: cfg.auto_login,
    };
    let mut ws_file = 工作台文件 {
        version: SDB格式版本,
        connection: conn,
        schema: Some(bridge.当前架构().clone()),
        table_cache: bridge.导出缓存矩阵(),
        workbook_xlsx_base64: workbook_b64,
    };
    if sanitize {
        ws_file = ws_file.脱敏模板();
    }
    写入工作台文件(target_path, &ws_file)
}

fn persist_cache(database: &str, bridge: &同步桥) {
    let _ = 保存库缓存(&本地库缓存 {
        database: database.to_string(),
        schema: bridge.当前架构().clone(),
        表快照矩阵: bridge.导出缓存矩阵(),
    });
}

#[allow(clippy::too_many_arguments)]
fn sync_loop(
    bridge: &mut 同步桥,
    ws: &mut Option<Spacetime订阅流>,
    session: Option<&登录会话>,
    admin_client: &Spacetime客户端,
    cfg: &WorkerConfig,
    perm: &用户权限快照,
    flags: &WorkerFlags,
    admin_rx: &Receiver<AdminAction>,
    event_tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    let token = session.map(|s| s.token.as_str());
    let mut design_mode = false;
    while !flags.stop.load(Ordering::SeqCst) {
        while let Ok(action) = admin_rx.try_recv() {
            match action {
                AdminAction::SaveSdb { path, sanitize } => {
                    match save_sdb_workspace(bridge, session, cfg, &path, sanitize) {
                        Ok(()) => {
                            let kind = if sanitize { "脱敏分享模板" } else { "云端工作台" };
                            send_event(event_tx, ctx, WorkerEvent::Toast(format!("已保存{kind}：{}", path.display())));
                        }
                        Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("保存 .sdb 失败：{err}"))),
                    }
                    continue;
                }
                AdminAction::OpenBillSheet(bill_id) => {
                    match bridge.打开单张账单工作表(&bill_id) {
                        Ok(sheet_name) => {
                            send_event(event_tx, ctx, WorkerEvent::Toast(format!("已打开账单工作表「{sheet_name}」")));
                        }
                        Err(err) => {
                            send_event(event_tx, ctx, WorkerEvent::Toast(format!("生成账单表失败：{err}")));
                        }
                    }
                    continue;
                }
                AdminAction::SetDesignMode(enable) => {
                    if !perm.可发布结构() {
                        send_event(event_tx, ctx, WorkerEvent::Toast("仅管理员可切换设计模式".to_string()));
                        continue;
                    }
                    let res = if enable { bridge.进入设计模式() } else { bridge.退出设计模式() };
                    match res {
                        Ok(()) => {
                            design_mode = enable;
                            send_event(event_tx, ctx, WorkerEvent::DesignModeChanged(enable));
                            let tip = if enable {
                                "已进入设计模式：第 2 行琥珀底公式格可直接编辑，改完请点「发布结构」"
                            } else {
                                "已退出设计模式并恢复运行态只读锁定"
                            };
                            send_event(event_tx, ctx, WorkerEvent::Toast(tip.to_string()));
                        }
                        Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("切换设计模式失败：{err}"))),
                    }
                    continue;
                }
                other => {
                    handle_admin_action(bridge, admin_client, cfg, perm, other, event_tx, ctx);
                    let queries = bridge.生成订阅查询列表();
                    *ws = Spacetime订阅流::连接并订阅(&cfg.server_url, &cfg.database, token, &queries).ok();
                    persist_cache(&cfg.database, bridge);
                }
            }
        }
        if flags.publish_schema.swap(false, Ordering::SeqCst) {
            if !perm.可发布结构() {
                send_event(event_tx, ctx, WorkerEvent::Toast(format!("无权限：角色「{}」不可发布表结构", perm.角色)));
            } else {
                handle_schema_publish(bridge, cfg, perm, event_tx, ctx);
                if design_mode {
                    design_mode = false;
                    send_event(event_tx, ctx, WorkerEvent::DesignModeChanged(false));
                }
                let queries = bridge.生成订阅查询列表();
                *ws = Spacetime订阅流::连接并订阅(&cfg.server_url, &cfg.database, token, &queries).ok();
                persist_cache(&cfg.database, bridge);
            }
        }

        if let Some(stream) = ws.as_mut() {
            // 优先阻塞 120ms 接收服务端毫秒级 WebSocket 单行推送（0 HTTP 轮询）
            match stream.拉取下一批增量(Duration::from_millis(120)) {
                Ok(Some(msg)) if !design_mode => match bridge.应用推送增量(&msg) {
                    Ok(events) => {
                        if perm.启用鉴权 && matches!(msg, sheetdb_sync::订阅推送消息::初始快照(_)) {
                            let _ = bridge.锁定只读受管表(perm);
                        }
                        emit_sync_events(event_tx, ctx, &events);
                        let bills = bridge.提取账单索引列表();
                        if !bills.is_empty() {
                            send_event(event_tx, ctx, WorkerEvent::BillsUpdated(bills));
                        }
                        persist_cache(&cfg.database, bridge);
                    }
                    Err(err) => send_event(event_tx, ctx, WorkerEvent::Log(format!("应用推送增量失败：{err}"))),
                },
                Ok(_) => {}
                Err(err) => {
                    send_event(event_tx, ctx, WorkerEvent::Log(format!("WebSocket 断开，正在自动重连：{err}")));
                    let queries = bridge.生成订阅查询列表();
                    *ws = Spacetime订阅流::连接并订阅(&cfg.server_url, &cfg.database, token, &queries).ok();
                }
            }
            // 设计模式下暂停普通数据上行，防止将第 2 行编辑中的公式当数据提交
            if !design_mode {
                if let Ok(events) = bridge.仅提交本地编辑() {
                    emit_sync_events(event_tx, ctx, &events);
                }
            }
        } else {
            sleep_interruptible(cfg.poll_ms, &flags.stop, &flags.force_sync);
            if flags.stop.load(Ordering::SeqCst) {
                break;
            }
            if !design_mode {
                if let Ok(events) = bridge.同步一轮() {
                    emit_sync_events(event_tx, ctx, &events);
                    persist_cache(&cfg.database, bridge);
                }
            }
        }
    }
}

fn handle_admin_action(
    bridge: &mut 同步桥,
    client: &Spacetime客户端,
    cfg: &WorkerConfig,
    perm: &用户权限快照,
    action: AdminAction,
    event_tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    if !perm.可发布结构() {
        send_event(event_tx, ctx, WorkerEvent::Toast("仅管理员可执行此操作".to_string()));
        return;
    }
    match action {
        AdminAction::Refresh => refresh_admin_data(client, event_tx, ctx),
        AdminAction::SaveUser(row) => match client.保存用户成员(&row) {
            Ok(()) => {
                send_event(event_tx, ctx, WorkerEvent::Toast(format!("已更新账号「{}」为 {} ({})", row.账号, row.角色, row.状态)));
                refresh_admin_data(client, event_tx, ctx);
            }
            Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("保存账号失败：{err}"))),
        },
        AdminAction::CreateUser { account, password, name, dept, role } => {
            match 注册账号到认证服务(&cfg.auth_url, DEFAULT_ADMIN_KEY, &account, &password, &name, &dept) {
                Ok(identity) => {
                    let row = 用户成员行 { identity, 账号: account.clone(), 姓名: name, 部门: dept, 角色: role.clone(), 状态: "正常".to_string() };
                    match client.保存用户成员(&row) {
                        Ok(()) => {
                            send_event(event_tx, ctx, WorkerEvent::Toast(format!("已创建账号「{account}」({role})")));
                            refresh_admin_data(client, event_tx, ctx);
                        }
                        Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("写入角色表失败：{err}"))),
                    }
                }
                Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("注册账号失败：{err}"))),
            }
        }
        AdminAction::SavePolicy(row) => match client.保存权限策略(&row) {
            Ok(()) => {
                send_event(event_tx, ctx, WorkerEvent::Toast(format!("已保存策略：{} -> {}", row.角色, row.目标路径)));
                refresh_admin_data(client, event_tx, ctx);
            }
            Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("保存策略失败：{err}"))),
        },
        AdminAction::DeletePolicy(id) => match client.删除权限策略(id) {
            Ok(()) => {
                send_event(event_tx, ctx, WorkerEvent::Toast(format!("已删除策略 #{id}")));
                refresh_admin_data(client, event_tx, ctx);
            }
            Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("删除策略失败：{err}"))),
        },
        AdminAction::CreateTable { domain, zone, table_name, columns } => {
            handle_create_table(bridge, cfg, perm, domain, zone, table_name, columns, event_tx, ctx);
        }
        AdminAction::SaveSdb { .. } | AdminAction::SetDesignMode(_) | AdminAction::OpenBillSheet(_) => {}
    }
}

fn refresh_admin_data(client: &Spacetime客户端, event_tx: &Sender<WorkerEvent>, ctx: &egui::Context) {
    match client.查询全部用户与策略() {
        Ok((users, policies)) => send_event(event_tx, ctx, WorkerEvent::AdminData { users, policies }),
        Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("拉取权限数据失败：{err}"))),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_create_table(
    bridge: &mut 同步桥,
    cfg: &WorkerConfig,
    perm: &用户权限快照,
    domain: String,
    zone: String,
    table_name: String,
    columns: Vec<String>,
    event_tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    let mut new_schema = bridge.当前架构().clone();
    if new_schema.查找表(&table_name).is_some() {
        send_event(event_tx, ctx, WorkerEvent::Toast(format!("表「{table_name}」已存在")));
        return;
    }
    let col_defs: Vec<列定义> = columns
        .into_iter()
        .enumerate()
        .map(|(idx, col_name)| {
            let is_auto_pk = idx == 0 && (col_name.ends_with('号') || col_name.eq_ignore_ascii_case("id"));
            let role = if idx == 0 {
                if is_auto_pk { 列角色::自增主键 } else { 列角色::主键 }
            } else {
                列角色::普通列
            };
            let ty = if is_auto_pk {
                列类型::无符号64
            } else if col_name.ends_with('费') || col_name.ends_with("金额") || col_name.ends_with("数量") {
                列类型::整数64
            } else {
                列类型::字符串
            };
            列定义 { 列名: col_name, 类型: ty, 角色: role, 模式: 列模式::输入, 公式: None, 备注: None }
        })
        .collect();
    new_schema.表列表.push(表定义 {
        域: Some(domain.clone()),
        区: Some(zone.clone()),
        表名: table_name.clone(),
        列列表: col_defs,
        规则列表: Vec::new(),
    });
    send_event(event_tx, ctx, WorkerEvent::Log(format!("正在创建并热发布 {domain}.{zone}.{table_name} …")));
    if let Err(err) = compile_and_publish_remote(&new_schema, cfg) {
        send_event(event_tx, ctx, WorkerEvent::Toast(format!("新建表热发布失败：{err}")));
        return;
    }
    let table_count = new_schema.表列表.len();
    let tree = build_domain_tree(&new_schema, perm);
    let schema_snap = new_schema.clone();
    match bridge.应用新架构并回填(new_schema, &[]) {
        Ok(events) => {
            let _ = bridge.锁定只读受管表(perm);
            emit_sync_events(event_tx, ctx, &events);
            send_event(
                event_tx,
                ctx,
                WorkerEvent::Connected { database: cfg.database.clone(), tables: table_count, tree, user: perm.clone(), schema: schema_snap },
            );
            send_event(event_tx, ctx, WorkerEvent::Toast(format!("已创建并热发布「{domain} / {zone} / {table_name}」！")));
        }
        Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("建表成功但刷新失败：{err}"))),
    }
}

fn handle_schema_publish(
    bridge: &mut 同步桥,
    cfg: &WorkerConfig,
    perm: &用户权限快照,
    event_tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    send_event(event_tx, ctx, WorkerEvent::Log("正在扫描工作簿表结构变更（自动忽略 # 开头自由表与列）…".to_string()));
    let diff = match bridge.检测表头演进() {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            send_event(event_tx, ctx, WorkerEvent::Toast("表结构无变更（# 开头表/列属于用户自建自由区，不发布）".to_string()));
            return;
        }
        Err(err) => {
            send_event(event_tx, ctx, WorkerEvent::Toast(format!("扫描表结构失败：{err}")));
            return;
        }
    };
    let (new_schema, report) = diff;
    if report.是否破坏性() {
        send_event(
            event_tx,
            ctx,
            WorkerEvent::Toast(format!("检测到破坏性变更（{} 项），请使用 CLI --auto-migrate 无损迁移", report.破坏性列表.len())),
        );
        return;
    }
    let change_count = report.变更列表.len();
    send_event(event_tx, ctx, WorkerEvent::Log(format!("检测到 {change_count} 项结构演进，开始编译并热发布到 {} …", cfg.database)));
    if let Err(err) = compile_and_publish_remote(&new_schema, cfg) {
        send_event(event_tx, ctx, WorkerEvent::Log(format!("✗ 热发布失败：{err}")));
        send_event(event_tx, ctx, WorkerEvent::Toast(format!("表结构热发布失败：{err}")));
        return;
    }
    let backfill_tables: Vec<String> = report
        .变更列表
        .iter()
        .filter_map(|c| match c {
            架构变更::新增列 { 表名, .. } | 架构变更::公式或规则变更 { 表名, .. } => Some(表名.clone()),
            _ => None,
        })
        .collect();
    let table_count = new_schema.表列表.len();
    let tree = build_domain_tree(&new_schema, perm);
    let schema_snap = new_schema.clone();
    match bridge.应用新架构并回填(new_schema, &backfill_tables) {
        Ok(events) => {
            let _ = bridge.锁定只读受管表(perm);
            emit_sync_events(event_tx, ctx, &events);
            send_event(
                event_tx,
                ctx,
                WorkerEvent::Connected { database: cfg.database.clone(), tables: table_count, tree, user: perm.clone(), schema: schema_snap },
            );
            send_event(event_tx, ctx, WorkerEvent::Toast(format!("表结构热发布成功！当前共 {table_count} 张受管表")));
        }
        Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("发布成功但刷新失败：{err}"))),
    }
}

fn build_domain_tree(schema: &sheetdb_ir::工作簿架构, perm: &用户权限快照) -> DomainTree {
    schema
        .域区树()
        .into_iter()
        .map(|(domain, zones)| {
            let zone_nodes = zones
                .into_iter()
                .map(|zone| {
                    let tables = schema
                        .表列表
                        .iter()
                        .filter(|t| t.所属域() == domain && t.所属区() == zone)
                        .map(|t| (t.表名.clone(), !perm.可写路径(&t.完整路径())))
                        .collect();
                    (zone, tables)
                })
                .collect();
            (domain, zone_nodes)
        })
        .collect()
}

fn compile_and_publish_remote(schema: &sheetdb_ir::工作簿架构, cfg: &WorkerConfig) -> anyhow::Result<()> {
    let analyzed = 分析架构(schema.clone())?;
    let local_dir = std::env::temp_dir().join(format!("sheetdb_desktop_{}", cfg.database));
    生成SpacetimeDB模块(&analyzed, &local_dir)?;
    let remote_dir = format!("/tmp/sheetdb_desktop_{}", cfg.database);
    let crate_name = sheetdb_ir::转蛇形命名(&schema.模块名);

    let mkdir_status = Command::new("ssh")
        .args(["-o", "ConnectTimeout=5", "-o", "BatchMode=yes", &cfg.remote_host, &format!("mkdir -p {remote_dir}")])
        .status()?;
    if !mkdir_status.success() {
        anyhow::bail!("无法连接远程构建机 {}", cfg.remote_host);
    }

    let src = format!("{}/", local_dir.display());
    let dst = format!("{}:{remote_dir}/", cfg.remote_host);
    let sync_status = Command::new("rsync").args(["-az", "--delete", &src, &dst]).status()?;
    if !sync_status.success() {
        anyhow::bail!("同步生成源码到构建机失败");
    }

    let script = format!(
        "set -e; export PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\"; \
         cd {remote_dir}; \
         cargo build --release --target wasm32-unknown-unknown --target-dir /tmp/sheetdb_219_wasm_target; \
         WASM=/tmp/sheetdb_219_wasm_target/wasm32-unknown-unknown/release/{crate_name}.wasm; \
         docker cp \"$WASM\" {}:/tmp/{crate_name}.wasm; \
         docker exec {} spacetime publish --server http://127.0.0.1:3000 -y --bin-path /tmp/{crate_name}.wasm {}; \
         docker exec {} spacetime call --server http://127.0.0.1:3000 {} sheetdb_sync_meta",
        cfg.container, cfg.container, cfg.database, cfg.container, cfg.database
    );
    let pub_status = Command::new("ssh")
        .args(["-o", "ConnectTimeout=5", "-o", "BatchMode=yes", &cfg.remote_host, &script])
        .status()?;
    if !pub_status.success() {
        anyhow::bail!("远程编译或热发布失败");
    }
    Ok(())
}

fn sleep_interruptible(poll_ms: u64, stop: &AtomicBool, force_sync: &AtomicBool) {
    let mut elapsed = 0_u64;
    while elapsed < poll_ms {
        if stop.load(Ordering::SeqCst) || force_sync.swap(false, Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
        elapsed = elapsed.saturating_add(50);
    }
}

fn emit_sync_events(tx: &Sender<WorkerEvent>, ctx: &egui::Context, events: &[同步事件]) {
    for ev in events {
        match ev {
            同步事件::下行更新 { 表名, 行数 } => {
                send_event(tx, ctx, WorkerEvent::Log(format!("↓ 同步表「{表名}」({行数} 行)")));
            }
            同步事件::上行提交成功 { 表名, 行号 } => {
                send_event(tx, ctx, WorkerEvent::Log(format!("↑ 已提交「{表名}」第 {行号} 行")));
            }
            同步事件::上行删除成功 { 表名, 行号 } => {
                send_event(tx, ctx, WorkerEvent::Log(format!("↑ 已删除「{表名}」第 {行号} 行")));
            }
            同步事件::服务端拒绝 { 表名, 行号, 原因 } => {
                let msg = format!("服务端拦截「{表名}」第 {行号} 行：{原因}");
                send_event(tx, ctx, WorkerEvent::Log(format!("✗ {msg}")));
                send_event(tx, ctx, WorkerEvent::Toast(msg));
            }
        }
    }
}

/// Per-frame tick called from `SheetApp::logic`: handles Finder-opened `.sdb` files, triggers auto-login once, and drains worker commands.
pub fn tick(app: &mut SheetApp, ctx: &egui::Context) {
    if let Some(path) = app.sheetdb.pending_open_sdb.take() {
        app.sheetdb.auto_login_checked = true;
        app.sheetdb.open_sdb_file(ctx, path);
    }
    if !app.sheetdb.auto_login_checked {
        app.sheetdb.auto_login_checked = true;
        if let Some(saved) = 加载登录会话().filter(|s| s.auto_login && !s.token.is_empty()) {
            app.sheetdb.connect_with_saved(ctx, saved);
        }
    }
    drain_events(app, ctx);
    if app.editor.is_some() {
        // Never steal focus or mutate cells while the user is actively typing in a cell.
        if app.sheetdb.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        return;
    }
    drain_commands(app, ctx);
}

fn drain_events(app: &mut SheetApp, ctx: &egui::Context) {
    let mut pending = Vec::new();
    if let Some(handle) = &app.sheetdb.worker {
        while let Ok(ev) = handle.event_rx.try_recv() {
            pending.push(ev);
        }
    }
    for ev in pending {
        match ev {
            WorkerEvent::Connected { database, tables, tree, user, schema } => {
                app.sheetdb.status = SheetDbStatus::Connected { database: database.clone(), tables };
                app.sheetdb.show_dialog = false;
                app.sheetdb.active_zone = tree
                    .first()
                    .and_then(|(d, zs)| zs.first().map(|(z, _)| (d.clone(), z.clone())));
                app.sheetdb.domain_tree = tree;
                app.sheetdb.active_schema = Some(schema);
                let role_hint = if user.启用鉴权 { format!(" · {}({})", user.姓名, user.角色) } else { String::new() };
                app.sheetdb.current_user = Some(user);
                app.sheetdb.push_log(format!("✓ 已连接 {database}{role_hint}（可见 {tables} 张表）"));
                app.toast = Some((format!("SheetDB 已连接：{database}{role_hint}"), crate::now_ms()));
            }
            WorkerEvent::BillsUpdated(bills) => {
                app.sheetdb.bill_index = bills;
            }
            WorkerEvent::AdminData { users, policies } => {
                app.sheetdb.admin.users = users;
                app.sheetdb.admin.policies = policies;
            }
            WorkerEvent::DesignModeChanged(on) => {
                app.sheetdb.design_mode = on;
            }
            WorkerEvent::Log(line) => app.sheetdb.push_log(line),
            WorkerEvent::Toast(msg) => app.toast = Some((msg, crate::now_ms())),
            WorkerEvent::Error(err) => {
                app.sheetdb.status = SheetDbStatus::Error(err.clone());
                app.sheetdb.push_log(format!("✗ {err}"));
                app.sheetdb.worker = None;
                app.toast = Some((format!("SheetDB 连接失败：{err}"), crate::now_ms()));
            }
            WorkerEvent::Stopped => {
                if !matches!(app.sheetdb.status, SheetDbStatus::Error(_)) {
                    app.sheetdb.status = SheetDbStatus::Disconnected;
                }
                app.sheetdb.worker = None;
            }
        }
        ctx.request_repaint();
    }
}

fn drain_commands(app: &mut SheetApp, ctx: &egui::Context) {
    let mut cmds = Vec::new();
    if let Some(handle) = &app.sheetdb.worker {
        for _ in 0..MAX_CMDS_PER_FRAME {
            match handle.cmd_rx.try_recv() {
                Ok(cmd) => cmds.push(cmd),
                Err(_) => break,
            }
        }
    }
    let has_cmds = !cmds.is_empty();
    for cmd in cmds {
        let resp = match crate::control::handle(app, ctx, &cmd.method, &cmd.params) {
            Outcome::Done(v) => v,
            Outcome::Screenshot { .. } => serde_json::json!({"ok": false, "error": "screenshot unsupported"}),
        };
        let _ = cmd.reply.send(resp);
    }
    if has_cmds {
        ctx.request_repaint();
    }
}

/// Compact status pill rendered in the window title bar.
pub fn title_bar_pill(app: &mut SheetApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let (accent, fill, label) = match &app.sheetdb.status {
        SheetDbStatus::Connected { database, .. } => {
            let user_tag = app
                .sheetdb
                .current_user
                .as_ref()
                .filter(|u| u.启用鉴权 && !u.姓名.is_empty())
                .map(|u| format!(" · {}({})", u.姓名, u.角色))
                .unwrap_or_default();
            (
                Color32::from_rgb(0x22, 0xC5, 0x5E),
                Color32::from_rgba_unmultiplied(0x16, 0xA3, 0x4A, 28),
                format!("● {database}{user_tag}"),
            )
        }
        SheetDbStatus::Connecting => (
            Color32::from_rgb(0xF5, 0x9E, 0x0B),
            Color32::from_rgba_unmultiplied(0xD9, 0x77, 0x06, 26),
            "● 连接中…".to_string(),
        ),
        SheetDbStatus::Error(_) => (
            Color32::from_rgb(0xEF, 0x44, 0x44),
            Color32::from_rgba_unmultiplied(0xDC, 0x26, 0x26, 26),
            "● 连接异常".to_string(),
        ),
        SheetDbStatus::Disconnected => (t.text_dim, t.hover, "○ 云端数据".to_string()),
    };
    let btn = ui.add(
        egui::Button::new(RichText::new(label).size(12.0).color(accent))
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, accent.gamma_multiply(0.45)))
            .corner_radius(11.0)
            .min_size(vec2(0.0, 21.0)),
    );
    if btn.on_hover_text("连接或管理 SheetDB 云端数据库同步").clicked() {
        app.sheetdb.show_dialog = true;
    }
    ui.add_space(4.0);
}

/// Ribbon tab contents for the `"SheetDB"` tab.
pub fn ribbon_tab(app: &mut SheetApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    if big_button(ui, Icon::Script, "打开\n.sdb", "打开专属 .sdb 云端工作台文件（含连接元数据、样式与 # 自由区）", false).clicked() {
        if let Some(path) = rfd::FileDialog::new().add_filter("SheetDB 工作台 (.sdb)", &["sdb"]).pick_file() {
            app.sheetdb.open_sdb_file(ui.ctx(), path);
        }
    }
    let connected = app.sheetdb.is_connected();
    if ui
        .add_enabled_ui(connected, |ui| big_button(ui, Icon::Script, "保存\n.sdb", "将连接配置、自定义样式、图表与 # 自由表打包保存为 .sdb", false))
        .inner
        .clicked()
        && connected
    {
        let default_name = format!("{}.sdb", app.sheetdb.config.database);
        if let Some(path) = rfd::FileDialog::new().set_file_name(&default_name).add_filter("SheetDB 工作台 (.sdb)", &["sdb"]).save_file() {
            app.sheetdb.sdb_path = Some(path.clone());
            app.sheetdb.send_admin(AdminAction::SaveSdb { path, sanitize: false });
        }
    }
    if ui
        .add_enabled_ui(connected, |ui| big_button(ui, Icon::Script, "分享\n模板", "导出不含个人 Token 的脱敏 .sdb 模板发给同事使用", false))
        .inner
        .clicked()
        && connected
    {
        let default_name = format!("{}-模板.sdb", app.sheetdb.config.database);
        if let Some(path) = rfd::FileDialog::new().set_file_name(&default_name).add_filter("SheetDB 工作台模板 (.sdb)", &["sdb"]).save_file() {
            app.sheetdb.send_admin(AdminAction::SaveSdb { path, sanitize: true });
        }
    }
    if big_button(ui, Icon::Script, "连接\n数据库", "配置并连接 SpacetimeDB 云端数据库", app.sheetdb.show_dialog).clicked() {
        app.sheetdb.show_dialog = true;
    }
    if ui
        .add_enabled_ui(connected, |ui| big_button(ui, Icon::Script, "立即\n同步", "立刻拉取最新远端数据并提交本地修改", false))
        .inner
        .clicked()
        && connected
    {
        app.sheetdb.trigger_sync_now();
    }
    let can_publish = connected && app.sheetdb.can_publish_schema();
    if ui
        .add_enabled_ui(can_publish, |ui| big_button(ui, Icon::Script, "新建\n域/表", "创建新的云端业务域、区与受管表并一键热发布", app.sheetdb.admin.show_new_table_dialog))
        .inner
        .clicked()
        && can_publish
    {
        app.sheetdb.admin.show_new_table_dialog = true;
    }
    if ui
        .add_enabled_ui(can_publish, |ui| big_button(ui, Icon::Script, "账号\n权限", "管理员工账号、角色分配与四级权限策略", app.sheetdb.admin.show_admin_dialog))
        .inner
        .clicked()
        && can_publish
    {
        app.sheetdb.admin.show_admin_dialog = true;
        app.sheetdb.send_admin(AdminAction::Refresh);
    }
    if ui
        .add_enabled_ui(can_publish, |ui| {
            big_button(
                ui,
                Icon::Script,
                if app.sheetdb.design_mode { "退出\n设计" } else { "设计\n模式" },
                "管理员专用：解锁第 2 行并回显服务端公式以便直接编辑，改完点「发布结构」生效",
                app.sheetdb.design_mode,
            )
        })
        .inner
        .clicked()
        && can_publish
    {
        let next = !app.sheetdb.design_mode;
        app.sheetdb.send_admin(AdminAction::SetDesignMode(next));
    }
    if ui
        .add_enabled_ui(can_publish, |ui| big_button(ui, Icon::Script, "发布\n结构", "将新建的非 # 工作表与新增列/公式一键热发布到云端（仅管理员）", false))
        .inner
        .clicked()
        && can_publish
    {
        app.sheetdb.trigger_publish_schema();
    }
    if ui
        .add_enabled_ui(connected, |ui| big_button(ui, Icon::Script, "域区\n导航", "显示或隐藏左侧域/区/表导航栏", app.sheetdb.show_sidebar))
        .inner
        .clicked()
        && connected
    {
        app.sheetdb.show_sidebar = !app.sheetdb.show_sidebar;
    }
    if ui
        .add_enabled_ui(app.sheetdb.is_busy(), |ui| big_button(ui, Icon::Script, "断开\n连接", "停止与云端数据库的实时同步", false))
        .inner
        .clicked()
        && app.sheetdb.is_busy()
    {
        app.sheetdb.disconnect();
        app.toast = Some(("已断开 SheetDB 实时同步".to_string(), crate::now_ms()));
    }
    ui.separator();
    ui.vertical(|ui| {
        ui.add_space(6.0);
        let status_text = match &app.sheetdb.status {
            SheetDbStatus::Connected { database, tables } => format!("状态：已连接「{database}」（{tables} 张受管表）"),
            SheetDbStatus::Connecting => "状态：正在连接服务端并拉取架构…".to_string(),
            SheetDbStatus::Error(err) => format!("状态：连接失败（{err}）"),
            SheetDbStatus::Disconnected => "状态：未连接（点击左侧“连接数据库”开始同步）".to_string(),
        };
        ui.label(RichText::new(status_text).strong().color(t.text));
        ui.label(RichText::new(format!("服务端：{}", app.sheetdb.config.server_url)).small().color(t.text_dim));
        if let Some(last) = app.sheetdb.logs.last() {
            ui.label(RichText::new(format!("最近事件：{last}")).small().color(t.text_dim));
        }
    });
}

/// Collapsible left sidebar showing the connected database's `域 → 区 → 表` hierarchy.
pub fn show_sidebar(app: &mut SheetApp, ui: &mut Ui) {
    if !app.sheetdb.is_connected() || !app.sheetdb.show_sidebar || app.sheetdb.domain_tree.is_empty() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    let active_sheet = app
        .session
        .active()
        .and_then(|d| d.wb.active())
        .map(|sh| sh.name.clone())
        .unwrap_or_default();
    let db_name = match &app.sheetdb.status {
        SheetDbStatus::Connected { database, .. } => database.clone(),
        _ => String::new(),
    };
    let tree = app.sheetdb.domain_tree.clone();
    let bills = app.sheetdb.bill_index.clone();
    let mut activate_target: Option<String> = None;
    let mut open_bill_id: Option<String> = None;

    egui::Panel::left("sheetdb_domain_sidebar")
        .resizable(true)
        .default_size(236.0)
        .size_range(180.0..=320.0)
        .frame(
            egui::Frame::NONE
                .fill(t.ribbon)
                .stroke(egui::Stroke::new(1.0, t.ribbon_border))
                .inner_margin(egui::Margin { left: 10, right: 10, top: 10, bottom: 10 }),
        )
        .show(ui, |ui| {
            sidebar_header(app, ui, &db_name, &t);
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);
            let list_h = (ui.available_height() - 62.0).max(80.0);
            egui::ScrollArea::vertical().max_height(list_h).show(ui, |ui| {
                sidebar_tree(ui, &tree, &active_sheet, &t, &mut activate_target);
                if !bills.is_empty() {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);
                    sidebar_bills_tree(ui, &bills, &active_sheet, &t, &mut open_bill_id);
                }
            });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.label(RichText::new("蓝标 = 云端表  |  青标 = 账单表").size(11.0).color(t.text_dim));
                ui.add_space(4.0);
                let can_pub = app.sheetdb.can_publish_schema();
                let pub_btn = ui.add_enabled(
                    can_pub,
                    egui::Button::new(RichText::new(if can_pub { "发布表结构变更" } else { "只读财务联动模式" }).size(12.5).color(t.text))
                        .fill(t.hover)
                        .corner_radius(6.0)
                        .min_size(vec2(ui.available_width(), 28.0)),
                );
                if pub_btn.on_hover_text("将新建的非 # 表及新增列/公式一键热发布到云端").clicked() {
                    app.sheetdb.trigger_publish_schema();
                }
            });
        });

    if let Some(sheet) = activate_target {
        if let Some(zone) = app.sheetdb.zone_of_table(&sheet) {
            app.sheetdb.active_zone = Some(zone);
        }
        let _ = app.run("sheet.activate", serde_json::json!({ "sheet": sheet }));
    }
    if let Some(bill_id) = open_bill_id {
        app.sheetdb.send_admin(AdminAction::OpenBillSheet(bill_id));
    }
}

fn sidebar_bills_tree(
    ui: &mut Ui,
    bills: &[账单索引项],
    active_sheet: &str,
    t: &Tokens,
    open_bill_id: &mut Option<String>,
) {
    let mut groups: Vec<(String, Vec<&账单索引项>)> = Vec::new();
    for item in bills {
        if let Some((_, list)) = groups.iter_mut().find(|(p, _)| p == &item.账期) {
            list.push(item);
        } else {
            groups.push((item.账期.clone(), vec![item]));
        }
    }
    egui::CollapsingHeader::new(RichText::new(format!("月度账单（{} 张）", bills.len())).size(12.5).strong().color(t.text))
        .default_open(true)
        .show(ui, |ui| {
            for (period, items) in groups {
                egui::CollapsingHeader::new(RichText::new(format!("{period} ({})", items.len())).size(12.0).color(t.text_dim))
                    .default_open(true)
                    .show(ui, |ui| {
                        for bill in items {
                            let label = format!("{} · {} (¥{})", bill.bill_id, bill.租户名, bill.应收合计);
                            let mut clicked: Option<String> = None;
                            sidebar_table_row(ui, &bill.bill_id, &label, active_sheet == bill.工作表名, t, &mut clicked);
                            if clicked.is_some() {
                                *open_bill_id = Some(bill.bill_id.clone());
                            }
                        }
                    });
            }
        });
}

fn sidebar_header(app: &mut SheetApp, ui: &mut Ui, db_name: &str, t: &Tokens) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("●").size(11.0).color(Color32::from_rgb(0x22, 0xC5, 0x5E)));
        ui.label(RichText::new(db_name).size(13.5).strong().color(t.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("收起").on_hover_text("收起左侧域区导航").clicked() {
                app.sheetdb.show_sidebar = false;
            }
            if app.sheetdb.can_publish_schema() && ui.small_button("+新建").on_hover_text("新建云端域 / 区 / 表").clicked() {
                app.sheetdb.admin.show_new_table_dialog = true;
            }
        });
    });
}

fn sidebar_tree(
    ui: &mut Ui,
    tree: &DomainTree,
    active_sheet: &str,
    t: &Tokens,
    activate_target: &mut Option<String>,
) {
    for (domain, zones) in tree {
        ui.add_space(2.0);
        egui::CollapsingHeader::new(RichText::new(domain).size(12.5).strong().color(t.text))
            .default_open(true)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                for (zone, tables) in zones {
                    egui::CollapsingHeader::new(RichText::new(format!("{zone} ({})", tables.len())).size(12.0).color(t.text_dim))
                        .default_open(true)
                        .show(ui, |ui| {
                            for (table, read_only) in tables {
                                let display = if *read_only { format!("{table} (只读)") } else { table.clone() };
                                sidebar_table_row(ui, table, &display, active_sheet == table, t, activate_target);
                            }
                        });
                }
            });
        ui.add_space(4.0);
    }
}

/// Paints a single-line label vertically centered by its actual glyph ink bounds (`mesh_bounds`),
/// eliminating the CJK-vs-Latin line-box vertical offset in egui.
pub fn paint_ink_centered(
    painter: &egui::Painter,
    rect: egui::Rect,
    x: f32,
    text: &str,
    font: egui::FontId,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    let dy = if galley.mesh_bounds.is_finite() {
        galley.mesh_bounds.center().y
    } else {
        galley.size().y * 0.5
    };
    painter.galley(egui::pos2(x, rect.center().y - dy), galley, color);
}

fn sidebar_table_row(
    ui: &mut Ui,
    table: &str,
    display: &str,
    selected: bool,
    t: &Tokens,
    activate_target: &mut Option<String>,
) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), egui::Sense::click());
    let fill = if selected {
        Color32::from_rgba_unmultiplied(0x25, 0x63, 0xEB, 42)
    } else if resp.hovered() {
        t.hover
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    if selected {
        ui.painter().rect_stroke(
            rect,
            6.0,
            egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(0x3B, 0x82, 0xF6, 90)),
            egui::StrokeKind::Inside,
        );
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 3.0, rect.top() + 5.0),
            vec2(3.0, rect.height() - 10.0),
        );
        ui.painter().rect_filled(bar, 1.5, Color32::from_rgb(0x25, 0x63, 0xEB));
    }
    let text_color = if selected { Color32::from_rgb(0x60, 0xA5, 0xFA) } else { t.text };
    paint_ink_centered(ui.painter(), rect, rect.left() + 14.0, display, crate::theme::ui_font(12.5), text_color);
    if resp.clicked() {
        *activate_target = Some(table.to_string());
    }
}

/// Silently saves the active cloud workbook (styles, charts, `#` freeform sheets) into its `.sdb`
/// file right before window close / quit so the app never prompts "Save Changes to Book1?".
pub fn save_sdb_before_close(app: &mut SheetApp) {
    let Some(sdb_path) = app.sheetdb.sdb_path.clone() else {
        return;
    };
    let db = app.sheetdb.config.database.clone();
    let tmp_xlsx = std::env::temp_dir().join(format!("sheetdb_close_{db}.xlsx"));
    let workbook_b64 = if app.run("file.save", serde_json::json!({ "path": tmp_xlsx.display().to_string() })).is_ok() {
        编码工作簿文件(&tmp_xlsx).ok()
    } else {
        None
    };
    let prev = 读取工作台文件(&sdb_path).ok();
    let saved_sess = 加载登录会话();
    let conn = prev
        .as_ref()
        .map(|w| w.connection.clone())
        .or(saved_sess)
        .unwrap_or_else(|| 本地登录会话 {
            server_url: app.sheetdb.config.server_url.clone(),
            auth_url: app.sheetdb.config.auth_url.clone(),
            database: db.clone(),
            company: app.sheetdb.config.company.clone(),
            username: app.sheetdb.config.username.clone(),
            name: app.sheetdb.current_user.as_ref().map(|u| u.姓名.clone()).unwrap_or_default(),
            dept: app.sheetdb.current_user.as_ref().map(|u| u.部门.clone()).unwrap_or_default(),
            identity: String::new(),
            token: String::new(),
            auto_login: app.sheetdb.config.auto_login,
        });
    let cached = 加载库缓存(&db);
    let ws_file = 工作台文件 {
        version: SDB格式版本,
        connection: conn,
        schema: cached.as_ref().map(|c| c.schema.clone()).or_else(|| prev.as_ref().and_then(|w| w.schema.clone())),
        table_cache: cached
            .map(|c| c.表快照矩阵)
            .or_else(|| prev.map(|w| w.table_cache))
            .unwrap_or_default(),
        workbook_xlsx_base64: workbook_b64,
    };
    let _ = 写入工作台文件(&sdb_path, &ws_file);
}

/// Modal dialog for configuring, connecting, and inspecting SheetDB live sync.
pub fn show_dialog(app: &mut SheetApp, ctx: &egui::Context) {
    crate::sheetdb_admin::show_windows(app, ctx);
    if !app.sheetdb.show_dialog {
        return;
    }
    let mut open = app.sheetdb.show_dialog;
    egui::Window::new("瞰维智管 · 云端登录")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(380.0)
        .show(ctx, |ui| {
            dialog_body(app, ui, ctx);
        });
    app.sheetdb.show_dialog = open;
}

fn dialog_brand_header(ui: &mut Ui) {
    ui.horizontal(|ui| {
        let (seal_rect, _) = ui.allocate_exact_size(vec2(42.0, 42.0), egui::Sense::hover());
        ui.painter().rect_filled(seal_rect, 8.0, Color32::from_rgb(0x8B, 0x26, 0x20));
        ui.painter().rect_stroke(
            seal_rect.shrink(3.0),
            5.0,
            egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(0xF5, 0xEB, 0xE0, 150)),
            egui::StrokeKind::Inside,
        );
        paint_ink_centered(
            ui.painter(),
            seal_rect,
            seal_rect.left() + 12.0,
            "云",
            crate::theme::ui_font(19.0),
            Color32::from_rgb(0xFA, 0xF4, 0xEC),
        );
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.label(RichText::new("瞰维智管").size(19.0).strong());
            ui.label(RichText::new("P A R K W I S E").size(11.0).color(Color32::from_rgb(0x64, 0x74, 0x8B)));
        });
    });
}

fn dialog_body(app: &mut SheetApp, ui: &mut Ui, ctx: &egui::Context) {
    let field_w = ui.available_width().max(320.0);
    dialog_brand_header(ui);
    ui.add_space(12.0);

    ui.label(RichText::new("公司名称").size(13.0));
    ui.add_space(2.0);
    ui.add(
        egui::TextEdit::singleline(&mut app.sheetdb.config.company)
            .hint_text("例如 mingde")
            .desired_width(field_w)
            .margin(vec2(10.0, 8.0)),
    );
    ui.label(RichText::new("开通时发给您的英文名称，与网址里的那一段相同").size(11.0).color(Color32::GRAY));
    ui.add_space(8.0);

    ui.label(RichText::new("账号").size(13.0));
    ui.add_space(2.0);
    ui.add(
        egui::TextEdit::singleline(&mut app.sheetdb.config.username)
            .hint_text("手机号或员工账号")
            .desired_width(field_w)
            .margin(vec2(10.0, 8.0)),
    );
    ui.add_space(8.0);

    ui.label(RichText::new("密码").size(13.0));
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        let pw_w = (field_w - 54.0).max(200.0);
        ui.add(
            egui::TextEdit::singleline(&mut app.sheetdb.config.password)
                .password(!app.sheetdb.config.show_password)
                .hint_text("请输入登录密码")
                .desired_width(pw_w)
                .margin(vec2(10.0, 8.0)),
        );
        let eye = if app.sheetdb.config.show_password { "隐藏" } else { "显示" };
        if ui.add(egui::Button::new(eye).min_size(vec2(46.0, 32.0))).clicked() {
            app.sheetdb.config.show_password = !app.sheetdb.config.show_password;
        }
    });

    ui.add_space(8.0);
    ui.checkbox(&mut app.sheetdb.config.auto_login, "记住登录状态（下次自动免登，本地缓存秒开）");
    ui.add_space(8.0);

    let busy = app.sheetdb.is_busy();
    let is_parkwise = app.sheetdb.config.auth_url.trim().is_empty();
    if is_parkwise {
        let browser_btn = egui::Button::new(
            RichText::new(if busy { "等待浏览器授权…" } else { "在浏览器中登录（正式服推荐）" })
                .size(14.0)
                .strong()
                .color(Color32::WHITE),
        )
        .fill(Color32::from_rgb(0x25, 0x63, 0xEB))
        .corner_radius(6.0);
        if ui.add_enabled_ui(!busy, |ui| ui.add_sized(vec2(field_w, 34.0), browser_btn)).inner.clicked() {
            app.sheetdb.connect_browser_oauth(ctx);
        }
        ui.add_space(6.0);
        let direct_btn = egui::Button::new(RichText::new("账密直连（测试服 / 免验证环境）").size(12.5))
            .corner_radius(6.0);
        if ui.add_enabled_ui(!busy, |ui| ui.add_sized(vec2(field_w, 30.0), direct_btn)).inner.clicked() {
            app.sheetdb.connect(ctx);
        }
    } else {
        let login_btn = egui::Button::new(
            RichText::new(if busy { "连接中…" } else { "登录并连接" })
                .size(14.0)
                .strong()
                .color(Color32::WHITE),
        )
        .fill(Color32::from_rgb(0x25, 0x63, 0xEB))
        .corner_radius(6.0);
        if ui.add_enabled_ui(!busy, |ui| ui.add_sized(vec2(field_w, 34.0), login_btn)).inner.clicked() {
            app.sheetdb.connect(ctx);
        }
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui.add_enabled(busy, egui::Button::new("断开连接")).clicked() {
            app.sheetdb.disconnect();
        }
        if ui.button("退出登录").on_hover_text("断开并清除本机保存的自动登录 Token").clicked() {
            app.sheetdb.logout();
        }
    });

    ui.add_space(6.0);
    dialog_advanced_section(app, ui);

    ui.separator();
    dialog_status_and_logs(app, ui);
}

fn dialog_advanced_section(app: &mut SheetApp, ui: &mut Ui) {
    let env_label = if app.sheetdb.config.server_url.starts_with(PARKWISE_CLOUD_URL) {
        "云托管正式服"
    } else if app.sheetdb.config.server_url.starts_with(PARKWISE_STAGING_URL) {
        "测试服 (yz.furong.org)"
    } else {
        "自定义 SheetDB"
    };
    egui::CollapsingHeader::new(RichText::new(format!("服务器环境：{env_label}（点击切换）")).size(12.0).color(Color32::GRAY))
        .default_open(false)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.small_button("云托管正式服").clicked() {
                    app.sheetdb.config.server_url = PARKWISE_CLOUD_URL.to_string();
                    app.sheetdb.config.auth_url.clear();
                    app.sheetdb.config.database = PARKWISE_DEFAULT_DB.to_string();
                    if app.sheetdb.config.company.is_empty() {
                        app.sheetdb.config.company = DEFAULT_COMPANY.to_string();
                    }
                }
                if ui.small_button("测试服 (yz.furong.org)").clicked() {
                    app.sheetdb.config.server_url = PARKWISE_STAGING_URL.to_string();
                    app.sheetdb.config.auth_url.clear();
                    app.sheetdb.config.database = PARKWISE_DEFAULT_DB.to_string();
                    if app.sheetdb.config.company.is_empty() {
                        app.sheetdb.config.company = DEFAULT_COMPANY.to_string();
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("本地 SheetDB：").small());
                for (user, label) in [("admin", "admin"), ("zhaoshang", "招商"), ("caiwu", "财务")] {
                    if ui.small_button(label).clicked() {
                        app.sheetdb.config.server_url = DEFAULT_SERVER_URL.to_string();
                        app.sheetdb.config.auth_url = DEFAULT_AUTH_URL.to_string();
                        app.sheetdb.config.database = DEFAULT_DATABASE.to_string();
                        app.sheetdb.config.company.clear();
                        app.sheetdb.config.username = user.to_string();
                        app.sheetdb.config.password = "123456".to_string();
                    }
                }
            });
            ui.add_space(4.0);
            egui::Grid::new("sheetdb_adv_grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                ui.label(RichText::new("网关/服务：").small());
                ui.add(egui::TextEdit::singleline(&mut app.sheetdb.config.server_url).desired_width(250.0));
                ui.end_row();
                ui.label(RichText::new("认证服务：").small());
                ui.add(egui::TextEdit::singleline(&mut app.sheetdb.config.auth_url).hint_text("ParkWise 请留空").desired_width(250.0));
                ui.end_row();
                ui.label(RichText::new("数据库名：").small());
                ui.add(egui::TextEdit::singleline(&mut app.sheetdb.config.database).desired_width(250.0));
                ui.end_row();
            });
        });
}

fn dialog_status_and_logs(app: &SheetApp, ui: &mut Ui) {
    let (color, text) = match &app.sheetdb.status {
        SheetDbStatus::Connected { database, tables } => {
            (Color32::from_rgb(0x16, 0xA3, 0x4A), format!("● 已连接 {database}（{tables} 张受管表）"))
        }
        SheetDbStatus::Connecting => (Color32::from_rgb(0xD9, 0x77, 0x06), "● 正在连接并拉取服务端架构…".to_string()),
        SheetDbStatus::Error(err) => (Color32::from_rgb(0xDC, 0x26, 0x26), format!("✗ {err}")),
        SheetDbStatus::Disconnected => (Color32::GRAY, "○ 未连接".to_string()),
    };
    ui.label(RichText::new(text).color(color).strong());

    if !app.sheetdb.logs.is_empty() {
        ui.add_space(4.0);
        egui::ScrollArea::vertical().max_height(140.0).stick_to_bottom(true).show(ui, |ui| {
            for line in &app.sheetdb.logs {
                ui.label(RichText::new(line).small().monospace());
            }
        });
    }
}
