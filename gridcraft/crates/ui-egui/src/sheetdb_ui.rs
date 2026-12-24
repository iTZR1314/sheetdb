//! Built-in SheetDB ⇄ SpacetimeDB native live-sync integration for GridCraft desktop.
//!
//! Runs `sheetdb_sync::同步桥` on a background thread over an in-process channel (`ChannelTransport`)
//! so network I/O never blocks the egui UI thread, while grid reads/writes execute directly via
//! `crate::control::handle` on the UI thread without any TCP socket or external CLI process.

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use egui::{Color32, RichText, Ui, vec2};
use serde_json::Value as Json;
use sheetdb_compiler::生成SpacetimeDB模块;
use sheetdb_ir::{分析架构, 架构变更};
use sheetdb_sync::{GridCraft客户端, Spacetime客户端, 同步事件, 同步桥, 表格传输通道};

use crate::SheetApp;
use crate::control::Outcome;
use crate::icons::Icon;
use crate::theme::Tokens;
use crate::widgets::big_button;

const DEFAULT_SERVER_URL: &str = "http://100.78.159.43:32100";
const DEFAULT_DATABASE: &str = "parkwise";
const DEFAULT_REMOTE_HOST: &str = "zhoumaosen@100.78.159.43";
const DEFAULT_CONTAINER: &str = "sheetdb-stdb";
const DEFAULT_POLL_MS: u64 = 500;
const MAX_CMDS_PER_FRAME: usize = 64;
const MAX_LOG_LINES: usize = 30;

/// Connection settings edited in the SheetDB dialog.
#[derive(Clone, Debug)]
pub struct SheetDbConfig {
    pub server_url: String,
    pub database: String,
    pub remote_host: String,
    pub container: String,
    pub poll_ms: u64,
}

impl Default for SheetDbConfig {
    fn default() -> Self {
        Self {
            server_url: DEFAULT_SERVER_URL.to_string(),
            database: DEFAULT_DATABASE.to_string(),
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

type DomainTree = Vec<(String, Vec<(String, Vec<String>)>)>;

enum WorkerEvent {
    Connected { database: String, tables: usize, tree: DomainTree },
    Log(String),
    Toast(String),
    Error(String),
    Stopped,
}

struct WorkerHandle {
    stop: Arc<AtomicBool>,
    force_sync: Arc<AtomicBool>,
    publish_schema: Arc<AtomicBool>,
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
    pub active_zone: Option<(String, String)>,
    pub logs: Vec<String>,
    worker: Option<WorkerHandle>,
}

impl Default for SheetDbUi {
    fn default() -> Self {
        Self {
            config: SheetDbConfig::default(),
            status: SheetDbStatus::default(),
            show_dialog: false,
            show_sidebar: true,
            domain_tree: Vec::new(),
            active_zone: None,
            logs: Vec::new(),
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
                if tables.iter().any(|t| t == table) {
                    return Some((domain.clone(), zone.clone()));
                }
            }
        }
        None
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
                if tables.iter().any(|t| t == active_sheet) {
                    return Some(format!("{database} · {domain} / {zone}"));
                }
            }
        }
        Some(database.clone())
    }

    pub fn connect(&mut self, ctx: &egui::Context) {
        self.disconnect();
        let server_url = self.config.server_url.trim().to_string();
        let database = self.config.database.trim().to_string();
        if server_url.is_empty() || database.is_empty() {
            self.status = SheetDbStatus::Error("服务器地址和数据库名不能为空".to_string());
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

        let worker_stop = Arc::clone(&stop);
        let worker_force = Arc::clone(&force_sync);
        let worker_publish = Arc::clone(&publish_schema);
        let worker_ctx = ctx.clone();

        self.status = SheetDbStatus::Connecting;
        self.push_log(format!("正在连接 {server_url} / {database} …"));

        let spawn_result = std::thread::Builder::new().name("sheetdb-sync".to_string()).spawn(move || {
            let cfg = WorkerConfig { server_url, database, remote_host, container, poll_ms };
            let flags = WorkerFlags { stop: worker_stop, force_sync: worker_force, publish_schema: worker_publish };
            run_worker(cfg, flags, cmd_tx, event_tx, worker_ctx);
        });
        if let Err(err) = spawn_result {
            self.status = SheetDbStatus::Error(format!("启动同步线程失败：{err}"));
            return;
        }

        self.worker = Some(WorkerHandle { stop, force_sync, publish_schema, cmd_rx, event_rx });
    }

    pub fn disconnect(&mut self) {
        if let Some(handle) = self.worker.take() {
            handle.stop.store(true, Ordering::SeqCst);
        }
        self.status = SheetDbStatus::Disconnected;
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
    database: String,
    remote_host: String,
    container: String,
    poll_ms: u64,
}

struct WorkerFlags {
    stop: Arc<AtomicBool>,
    force_sync: Arc<AtomicBool>,
    publish_schema: Arc<AtomicBool>,
}

fn run_worker(
    cfg: WorkerConfig,
    flags: WorkerFlags,
    cmd_tx: Sender<GridCmd>,
    event_tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let client = Spacetime客户端::新建(&cfg.server_url, &cfg.database, None);
    let schema = match client.拉取服务端架构() {
        Ok(s) => s,
        Err(err) => {
            send_event(&event_tx, &ctx, WorkerEvent::Error(format!("{err:#}")));
            return;
        }
    };

    let table_count = schema.表列表.len();
    let tree = build_domain_tree(&schema);
    send_event(&event_tx, &ctx, WorkerEvent::Connected { database: cfg.database.clone(), tables: table_count, tree });

    let transport = ChannelTransport { cmd_tx, ctx: ctx.clone(), stop: Arc::clone(&flags.stop) };
    let grid = GridCraft客户端::从通道新建(Box::new(transport));
    let mut bridge = 同步桥::新建(schema, client, grid);

    match bridge.初始化同步() {
        Ok(events) => emit_sync_events(&event_tx, &ctx, &events),
        Err(err) => {
            if !flags.stop.load(Ordering::SeqCst) {
                send_event(&event_tx, &ctx, WorkerEvent::Error(format!("初始化同步失败：{err:#}")));
            }
            return;
        }
    }

    sync_loop(&mut bridge, &cfg, &flags, &event_tx, &ctx);
    send_event(&event_tx, &ctx, WorkerEvent::Stopped);
}

fn sync_loop(
    bridge: &mut 同步桥,
    cfg: &WorkerConfig,
    flags: &WorkerFlags,
    event_tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    while !flags.stop.load(Ordering::SeqCst) {
        sleep_interruptible(cfg.poll_ms, &flags.stop, &flags.force_sync);
        if flags.stop.load(Ordering::SeqCst) {
            break;
        }
        if flags.publish_schema.swap(false, Ordering::SeqCst) {
            handle_schema_publish(bridge, cfg, event_tx, ctx);
        }
        match bridge.同步一轮() {
            Ok(events) => emit_sync_events(event_tx, ctx, &events),
            Err(err) => {
                if !flags.stop.load(Ordering::SeqCst) {
                    send_event(event_tx, ctx, WorkerEvent::Log(format!("同步重试中：{err}")));
                }
            }
        }
    }
}

fn handle_schema_publish(
    bridge: &mut 同步桥,
    cfg: &WorkerConfig,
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
    let tree = build_domain_tree(&new_schema);
    match bridge.应用新架构并回填(new_schema, &backfill_tables) {
        Ok(events) => {
            emit_sync_events(event_tx, ctx, &events);
            send_event(event_tx, ctx, WorkerEvent::Connected { database: cfg.database.clone(), tables: table_count, tree });
            send_event(event_tx, ctx, WorkerEvent::Toast(format!("表结构热发布成功！当前共 {table_count} 张受管表")));
        }
        Err(err) => send_event(event_tx, ctx, WorkerEvent::Toast(format!("发布成功但刷新失败：{err}"))),
    }
}

fn build_domain_tree(schema: &sheetdb_ir::工作簿架构) -> DomainTree {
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
                        .map(|t| t.表名.clone())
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

/// Per-frame tick called from `SheetApp::logic`: drains worker commands & status updates.
pub fn tick(app: &mut SheetApp, ctx: &egui::Context) {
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
            WorkerEvent::Connected { database, tables, tree } => {
                app.sheetdb.status = SheetDbStatus::Connected { database: database.clone(), tables };
                app.sheetdb.active_zone = tree
                    .first()
                    .and_then(|(d, zs)| zs.first().map(|(z, _)| (d.clone(), z.clone())));
                app.sheetdb.domain_tree = tree;
                app.sheetdb.push_log(format!("✓ 已连接 {database}（{tables} 张受管表）"));
                app.toast = Some((format!("SheetDB 已连接：{database}（{tables} 张表）"), crate::now_ms()));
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
        SheetDbStatus::Connected { database, .. } => (
            Color32::from_rgb(0x22, 0xC5, 0x5E),
            Color32::from_rgba_unmultiplied(0x16, 0xA3, 0x4A, 28),
            format!("● {database}"),
        ),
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
    if big_button(ui, Icon::Script, "连接\n数据库", "配置并连接 SpacetimeDB 云端数据库", app.sheetdb.show_dialog).clicked() {
        app.sheetdb.show_dialog = true;
    }
    let connected = app.sheetdb.is_connected();
    if ui
        .add_enabled_ui(connected, |ui| big_button(ui, Icon::Script, "立即\n同步", "立刻拉取最新远端数据并提交本地修改", false))
        .inner
        .clicked()
        && connected
    {
        app.sheetdb.trigger_sync_now();
    }
    if ui
        .add_enabled_ui(connected, |ui| big_button(ui, Icon::Script, "发布\n结构", "将新建的非 # 工作表与新增列/公式一键热发布到云端", false))
        .inner
        .clicked()
        && connected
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
    let mut activate_target: Option<String> = None;

    egui::Panel::left("sheetdb_domain_sidebar")
        .resizable(true)
        .default_size(216.0)
        .size_range(172.0..=300.0)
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
            });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.label(RichText::new("蓝标 = 云端表  |  # = 本地自由区").size(11.0).color(t.text_dim));
                ui.add_space(4.0);
                let pub_btn = ui.add_sized(
                    vec2(ui.available_width(), 28.0),
                    egui::Button::new(RichText::new("发布表结构变更").size(12.5).color(t.text))
                        .fill(t.hover)
                        .corner_radius(6.0),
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
}

fn sidebar_header(app: &mut SheetApp, ui: &mut Ui, db_name: &str, t: &Tokens) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("●").size(11.0).color(Color32::from_rgb(0x22, 0xC5, 0x5E)));
        ui.label(RichText::new(db_name).size(13.5).strong().color(t.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("收起").on_hover_text("收起左侧域区导航").clicked() {
                app.sheetdb.show_sidebar = false;
            }
            if ui.small_button("设置").on_hover_text("连接设置与同步日志").clicked() {
                app.sheetdb.show_dialog = true;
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
                            for table in tables {
                                sidebar_table_row(ui, table, active_sheet == table, t, activate_target);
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
    paint_ink_centered(ui.painter(), rect, rect.left() + 14.0, table, crate::theme::ui_font(12.5), text_color);
    if resp.clicked() {
        *activate_target = Some(table.to_string());
    }
}

/// Modal dialog for configuring, connecting, and inspecting SheetDB live sync.
pub fn show_dialog(app: &mut SheetApp, ctx: &egui::Context) {
    if !app.sheetdb.show_dialog {
        return;
    }
    let mut open = app.sheetdb.show_dialog;
    egui::Window::new("SheetDB 云端同步")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(440.0)
        .show(ctx, |ui| {
            dialog_body(app, ui, ctx);
        });
    app.sheetdb.show_dialog = open;
}

fn dialog_body(app: &mut SheetApp, ui: &mut Ui, ctx: &egui::Context) {
    ui.label("连接到 SpacetimeDB 2.x 服务端，自动拉取受管表结构并开启双向实时同步。");
    ui.add_space(6.0);

    egui::Grid::new("sheetdb_connect_grid").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
        ui.label("服务端地址：");
        ui.add(egui::TextEdit::singleline(&mut app.sheetdb.config.server_url).desired_width(290.0));
        ui.end_row();

        ui.label("数据库名：");
        ui.add(egui::TextEdit::singleline(&mut app.sheetdb.config.database).desired_width(290.0));
        ui.end_row();
    });

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("快捷选择：").small());
        for preset in ["parkwise", "zh-inventory", "zh-algebra-ivm"] {
            if ui.small_button(preset).clicked() {
                app.sheetdb.config.database = preset.to_string();
            }
        }
    });

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let busy = app.sheetdb.is_busy();
        if ui.add_enabled(!busy, egui::Button::new("连接并同步")).clicked() {
            app.sheetdb.connect(ctx);
        }
        if ui.add_enabled(busy, egui::Button::new("断开连接")).clicked() {
            app.sheetdb.disconnect();
        }
        if ui.add_enabled(app.sheetdb.is_connected(), egui::Button::new("立即同步")).clicked() {
            app.sheetdb.trigger_sync_now();
        }
        if ui.add_enabled(app.sheetdb.is_connected(), egui::Button::new("发布表结构")).clicked() {
            app.sheetdb.trigger_publish_schema();
        }
    });
    ui.label(RichText::new("约定：# 开头的工作表/列 = 用户自建自由区（不发布）；普通表/列 = 云端受管表").small().color(Color32::GRAY));

    ui.separator();
    dialog_status_and_logs(app, ui);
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
