//! Admin Console (users & RBAC policies) and New Domain / Zone / Table wizard for SheetDB desktop.

use egui::{Color32, RichText, Ui};
use sheetdb_sync::{权限策略行, 用户成员行};

use crate::SheetApp;

const ROLE_PRESETS: &[&str] = &["管理员", "招商经理", "财务专员", "物业管家", "只读高管"];

/// Background actions dispatched from the Admin Console and New Table wizard.
pub enum AdminAction {
    Refresh,
    SaveUser(用户成员行),
    CreateUser {
        account: String,
        password: String,
        name: String,
        dept: String,
        role: String,
    },
    SavePolicy(权限策略行),
    DeletePolicy(u64),
    CreateTable {
        domain: String,
        zone: String,
        table_name: String,
        columns: Vec<String>,
    },
    SaveSdb {
        path: std::path::PathBuf,
        sanitize: bool,
    },
    SetDesignMode(bool),
    OpenBillSheet(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AdminTab {
    #[default]
    Users,
    Policies,
}

/// UI state for the Admin Console and New Domain / Zone / Table modal.
pub struct AdminUiState {
    pub show_admin_dialog: bool,
    pub tab: AdminTab,
    pub users: Vec<用户成员行>,
    pub policies: Vec<权限策略行>,
    pub new_account: String,
    pub new_password: String,
    pub new_name: String,
    pub new_dept: String,
    pub new_role: String,
    pub pol_role: String,
    pub pol_path: String,
    pub pol_view: bool,
    pub pol_insert: bool,
    pub pol_update: bool,
    pub pol_delete: bool,
    pub pol_publish: bool,
    pub show_new_table_dialog: bool,
    pub tbl_domain: String,
    pub tbl_zone: String,
    pub tbl_name: String,
    pub tbl_columns: String,
}

impl Default for AdminUiState {
    fn default() -> Self {
        Self {
            show_admin_dialog: false,
            tab: AdminTab::Users,
            users: Vec::new(),
            policies: Vec::new(),
            new_account: String::new(),
            new_password: "123456".to_string(),
            new_name: String::new(),
            new_dept: "物业部".to_string(),
            new_role: "物业管家".to_string(),
            pol_role: "物业管家".to_string(),
            pol_path: "物业域.*".to_string(),
            pol_view: true,
            pol_insert: true,
            pol_update: true,
            pol_delete: false,
            pol_publish: false,
            show_new_table_dialog: false,
            tbl_domain: "物业域".to_string(),
            tbl_zone: "运维区".to_string(),
            tbl_name: "报修工单".to_string(),
            tbl_columns: "工单号, 房间号, 故障描述, 维修费, 状态".to_string(),
        }
    }
}

/// Renders both the Admin Console window and the New Domain/Zone/Table wizard window when open.
pub fn show_windows(app: &mut SheetApp, ctx: &egui::Context) {
    show_admin_window(app, ctx);
    show_new_table_window(app, ctx);
}

fn show_admin_window(app: &mut SheetApp, ctx: &egui::Context) {
    if !app.sheetdb.admin.show_admin_dialog {
        return;
    }
    let mut open = app.sheetdb.admin.show_admin_dialog;
    egui::Window::new("SheetDB 账号与权限管理")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(680.0)
        .default_height(430.0)
        .show(ctx, |ui| {
            admin_window_body(app, ui);
        });
    app.sheetdb.admin.show_admin_dialog = open;
}

fn admin_window_body(app: &mut SheetApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut app.sheetdb.admin.tab, AdminTab::Users, "账号成员");
        ui.selectable_value(&mut app.sheetdb.admin.tab, AdminTab::Policies, "四级权限策略");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("刷新列表").clicked() {
                app.sheetdb.send_admin(AdminAction::Refresh);
            }
        });
    });
    ui.separator();
    match app.sheetdb.admin.tab {
        AdminTab::Users => users_tab(app, ui),
        AdminTab::Policies => policies_tab(app, ui),
    }
}

fn users_tab(app: &mut SheetApp, ui: &mut Ui) {
    let mut pending_save: Option<用户成员行> = None;
    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
        egui::Grid::new("sheetdb_users_grid").striped(true).spacing([12.0, 6.0]).show(ui, |ui| {
            for h in ["账号", "姓名", "部门", "角色", "状态", "操作"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for row in &mut app.sheetdb.admin.users {
                ui.label(&row.账号);
                ui.label(&row.姓名);
                ui.label(&row.部门);
                egui::ComboBox::from_id_salt(("user_role", &row.identity))
                    .selected_text(&row.角色)
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for &r in ROLE_PRESETS {
                            ui.selectable_value(&mut row.角色, r.to_string(), r);
                        }
                    });
                let active = row.状态 == "正常";
                let color = if active { Color32::from_rgb(0x22, 0xC5, 0x5E) } else { Color32::from_rgb(0xEF, 0x44, 0x44) };
                ui.label(RichText::new(&row.状态).color(color));
                ui.horizontal(|ui| {
                    if ui.small_button("保存").clicked() {
                        pending_save = Some(row.clone());
                    }
                    let toggle_lbl = if active { "禁用" } else { "启用" };
                    if ui.small_button(toggle_lbl).clicked() {
                        row.状态 = if active { "禁用".to_string() } else { "正常".to_string() };
                        pending_save = Some(row.clone());
                    }
                });
                ui.end_row();
            }
        });
    });
    if let Some(row) = pending_save {
        app.sheetdb.send_admin(AdminAction::SaveUser(row));
    }

    ui.separator();
    ui.label(RichText::new("新增员工账号（自动签发真实 SpacetimeDB ES256 身份并授权）").strong());
    ui.add_space(4.0);
    new_user_form(app, ui);
}

fn new_user_form(app: &mut SheetApp, ui: &mut Ui) {
    let admin = &mut app.sheetdb.admin;
    ui.horizontal(|ui| {
        ui.label("账号:");
        ui.add(egui::TextEdit::singleline(&mut admin.new_account).desired_width(82.0));
        ui.label("密码:");
        ui.add(egui::TextEdit::singleline(&mut admin.new_password).desired_width(72.0));
        ui.label("姓名:");
        ui.add(egui::TextEdit::singleline(&mut admin.new_name).desired_width(72.0));
        ui.label("部门:");
        ui.add(egui::TextEdit::singleline(&mut admin.new_dept).desired_width(72.0));
        egui::ComboBox::from_id_salt("new_user_role_combo")
            .selected_text(&admin.new_role)
            .width(88.0)
            .show_ui(ui, |ui| {
                for &r in ROLE_PRESETS {
                    ui.selectable_value(&mut admin.new_role, r.to_string(), r);
                }
            });
    });
    ui.add_space(4.0);
    if ui.button("创建账号并加入本库").clicked() {
        let account = app.sheetdb.admin.new_account.trim().to_string();
        let password = app.sheetdb.admin.new_password.clone();
        let name = app.sheetdb.admin.new_name.trim().to_string();
        let dept = app.sheetdb.admin.new_dept.trim().to_string();
        let role = app.sheetdb.admin.new_role.trim().to_string();
        if account.is_empty() || password.len() < 4 {
            app.toast = Some(("账号不能为空且密码至少 4 位".to_string(), crate::now_ms()));
        } else {
            let final_name = if name.is_empty() { account.clone() } else { name };
            app.sheetdb.admin.new_account.clear();
            app.sheetdb.admin.new_name.clear();
            app.sheetdb.send_admin(AdminAction::CreateUser { account, password, name: final_name, dept, role });
        }
    }
}

fn policies_tab(app: &mut SheetApp, ui: &mut Ui) {
    let mut pending_save: Option<权限策略行> = None;
    let mut pending_delete: Option<u64> = None;
    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
        egui::Grid::new("sheetdb_policies_grid").striped(true).spacing([10.0, 6.0]).show(ui, |ui| {
            for h in ["角色", "目标路径 (域.区.表 / *)", "看", "增", "改", "删", "发结构", "操作"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for row in &mut app.sheetdb.admin.policies {
                ui.label(&row.角色);
                ui.label(&row.目标路径);
                ui.checkbox(&mut row.允许查看, "");
                ui.checkbox(&mut row.允许新增, "");
                ui.checkbox(&mut row.允许修改, "");
                ui.checkbox(&mut row.允许删除, "");
                ui.checkbox(&mut row.允许发布结构, "");
                ui.horizontal(|ui| {
                    if ui.small_button("保存").clicked() {
                        pending_save = Some(row.clone());
                    }
                    if ui.small_button("删除").clicked() {
                        pending_delete = Some(row.策略号);
                    }
                });
                ui.end_row();
            }
        });
    });
    if let Some(row) = pending_save {
        app.sheetdb.send_admin(AdminAction::SavePolicy(row));
    }
    if let Some(id) = pending_delete {
        app.sheetdb.send_admin(AdminAction::DeletePolicy(id));
    }

    ui.separator();
    ui.label(RichText::new("新增四级权限策略（支持 *、域名.*、域名.区名.* 或精确 域名.区名.表名）").strong());
    ui.add_space(4.0);
    new_policy_form(app, ui);
}

fn new_policy_form(app: &mut SheetApp, ui: &mut Ui) {
    let admin = &mut app.sheetdb.admin;
    ui.horizontal(|ui| {
        ui.label("角色:");
        egui::ComboBox::from_id_salt("new_pol_role_combo")
            .selected_text(&admin.pol_role)
            .width(92.0)
            .show_ui(ui, |ui| {
                for &r in ROLE_PRESETS {
                    ui.selectable_value(&mut admin.pol_role, r.to_string(), r);
                }
            });
        ui.label("路径:");
        ui.add(egui::TextEdit::singleline(&mut admin.pol_path).desired_width(180.0));
        ui.checkbox(&mut admin.pol_view, "看");
        ui.checkbox(&mut admin.pol_insert, "增");
        ui.checkbox(&mut admin.pol_update, "改");
        ui.checkbox(&mut admin.pol_delete, "删");
        ui.checkbox(&mut admin.pol_publish, "发结构");
    });
    ui.add_space(4.0);
    if ui.button("添加策略").clicked() {
        let a = &app.sheetdb.admin;
        let path = a.pol_path.trim().to_string();
        if path.is_empty() {
            app.toast = Some(("目标路径不能为空".to_string(), crate::now_ms()));
        } else {
            let row = 权限策略行 {
                策略号: 0,
                角色: a.pol_role.clone(),
                目标路径: path,
                允许查看: a.pol_view,
                允许新增: a.pol_insert,
                允许修改: a.pol_update,
                允许删除: a.pol_delete,
                允许发布结构: a.pol_publish,
            };
            app.sheetdb.send_admin(AdminAction::SavePolicy(row));
        }
    }
}

fn show_new_table_window(app: &mut SheetApp, ctx: &egui::Context) {
    if !app.sheetdb.admin.show_new_table_dialog {
        return;
    }
    let mut open = app.sheetdb.admin.show_new_table_dialog;
    egui::Window::new("新建云端 域 / 区 / 表")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(430.0)
        .show(ctx, |ui| {
            new_table_body(app, ui);
        });
    app.sheetdb.admin.show_new_table_dialog = open;
}

fn new_table_body(app: &mut SheetApp, ui: &mut Ui) {
    ui.label("直接创建新业务表（支持新域/新区），一键无损热发布到 SpacetimeDB 并立即可用。");
    ui.add_space(6.0);
    egui::Grid::new("sheetdb_new_table_grid").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
        ui.label("所属域：");
        ui.add(egui::TextEdit::singleline(&mut app.sheetdb.admin.tbl_domain).desired_width(280.0));
        ui.end_row();

        ui.label("所属区：");
        ui.add(egui::TextEdit::singleline(&mut app.sheetdb.admin.tbl_zone).desired_width(280.0));
        ui.end_row();

        ui.label("表名：");
        ui.add(egui::TextEdit::singleline(&mut app.sheetdb.admin.tbl_name).desired_width(280.0));
        ui.end_row();

        ui.label("列名（逗号隔开）：");
        ui.add(egui::TextEdit::singleline(&mut app.sheetdb.admin.tbl_columns).desired_width(280.0));
        ui.end_row();
    });
    ui.add_space(4.0);
    ui.label(RichText::new("提示：首列自动为主键（以“号”或 id 结尾自动设为自增主键）；后续随时可在表格内继续加列。").small().color(Color32::GRAY));
    ui.add_space(8.0);
    if ui.button("立即创建并热发布到云端").clicked() {
        let domain = app.sheetdb.admin.tbl_domain.trim().to_string();
        let zone = app.sheetdb.admin.tbl_zone.trim().to_string();
        let table_name = app.sheetdb.admin.tbl_name.trim().to_string();
        let columns: Vec<String> = app
            .sheetdb
            .admin
            .tbl_columns
            .split([',', '，'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
            .collect();
        if domain.is_empty() || zone.is_empty() || table_name.is_empty() || columns.is_empty() {
            app.toast = Some(("域、区、表名及至少一个列名均不能为空".to_string(), crate::now_ms()));
            return;
        }
        app.sheetdb.admin.show_new_table_dialog = false;
        app.sheetdb.send_admin(AdminAction::CreateTable { domain, zone, table_name, columns });
    }
}
