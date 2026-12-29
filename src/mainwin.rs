// 主窗口：应用列表、一键开关、分组、游戏模式、托盘与后台逻辑
#![allow(dead_code)]
use crate::aboutwin;
use crate::config::{self, AppConfig, AppEntry, AppSettings, WorkspaceConfig};
use crate::core;
use crate::diag;
use crate::dialog;
use crate::elevation;
use crate::tasks;
use crate::gamewin;
use crate::gfx::{HAlign, Rect, VAlign};
use crate::l10n::{t, tf};
use crate::shell::{self, CapCmd};
use crate::settingswin;
use crate::theme::{self, Color, Theme};
use crate::tray::Tray;
use crate::ui::{self, BtnIcon, BtnKind, CursorKind, SwitchKind, Ui};
use crate::util;
use crate::w32;
use std::cell::RefCell;
use std::collections::HashMap;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::WindowsAndMessaging::{HICON, MSG};

const CLASS_MAIN: &str = "OneClickAppsRustMain";
const TIMER_STATUS: usize = 2;
const TIMER_TOAST: usize = 3;
const TIMER_TRIM: usize = 4;
const TIMER_AUTO: usize = 6;
const HOTKEY_OPEN_ALL: i32 = 101;
const HOTKEY_CLOSE_ALL: i32 = 102;
const EDIT_SEARCH_ID: u64 = 2001;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunFilter {
    All,
    Running,
    Stopped,
}

const JOB_REFRESH: u32 = 1;
const JOB_START: u32 = 2;
const JOB_CLOSE: u32 = 3;
const JOB_GAME_CLOSE: u32 = 4;
const JOB_GAME_OPEN: u32 = 5;
const JOB_DAILY_UPDATE: u32 = 6;

const TILE_COLORS: [Color; 8] = [
    Color { r: 0.231, g: 0.510, b: 0.965, a: 1.0 }, // #3B82F6
    Color { r: 0.545, g: 0.361, b: 0.965, a: 1.0 }, // #8B5CF6
    Color { r: 0.925, g: 0.282, b: 0.600, a: 1.0 }, // #EC4899
    Color { r: 0.976, g: 0.451, b: 0.086, a: 1.0 }, // #F97316
    Color { r: 0.063, g: 0.725, b: 0.506, a: 1.0 }, // #10B981
    Color { r: 0.024, g: 0.714, b: 0.831, a: 1.0 }, // #06B6D4
    Color { r: 0.388, g: 0.400, b: 0.945, a: 1.0 }, // #6366F1
    Color { r: 0.937, g: 0.267, b: 0.267, a: 1.0 }, // #EF4444
];

#[derive(Clone)]
struct Item {
    entry: AppEntry,
    is_running: bool,
}

#[derive(Clone)]
struct Toast {
    text: String,
    is_error: bool,
}

struct StartCtx {
    single: bool,
    name: String,
    silent: bool,
    tray: bool,
    silent_count: i32,
    auto_source: bool,
}

struct CloseCtx {
    single: bool,
    name: String,
}

pub enum Cmd {
    AddApps,
    ShowAbout,
    ShowSettings,
    ShowGame,
    NewWorkspace,
    RenameWorkspace,
    DeleteWorkspace,
    ToggleWorkspaceMode(bool),
    ToggleGameMode(bool),
    SwitchWorkspace(usize),
    OpenAll,
    CloseAll,
    Exit,
    RestoreWindow,
    MaximizeToggle,
    Minimize,
    CloseWindow,
    RestartForLanguage,
}

pub struct MainState {
    pub hwnd: HWND,
    ui: Ui,
    theme: Theme,
    settings: AppSettings,
    games: Vec<AppEntry>,
    simple_entries: Vec<AppEntry>,
    workspaces: Vec<WorkspaceConfig>,
    active_ws: Option<usize>,
    items: Vec<Item>,
    busy: bool,
    // 定时器
    anim_on: bool,
    status_timer_on: bool,
    status_ms: u32,
    toast_timer_on: bool,
    trim_timer_on: bool,
    // toast
    toast: Option<Toast>,
    toast_in_at: u64,
    toast_out_at: u64,
    /// 待弹出的启动失败对话框（在释放 STATE 借用后由窗口过程显示）
    pending_error_dialog: Option<(String, String)>,
    /// 每日自动检查更新是否已在本进程内检查过（跨进程通过配置目录 update_check.txt 按日期去重）
    daily_update_check_started: bool,
    /// 每日自动检查发现的新版本，在释放 STATE 借用后弹出更新窗口
    pending_auto_update: Option<crate::update::UpdateInfo>,
    // 异步
    refresh_inflight: bool,
    refresh_pending: bool,
    refresh_items_len: usize,
    start_ctx: Option<StartCtx>,
    close_ctx: Option<CloseCtx>,
    // 游戏模式
    game_any_running: bool,
    game_was_running: bool,
    game_session_active: bool,
    game_automation: bool,
    debug_fake_game_running: bool,
    game_closed_ids: Vec<String>,
    game_closed_entries: Vec<AppEntry>,
    restore_format: String,
    pending_game_restore: Option<(Vec<AppEntry>, Vec<String>, String, Option<String>)>,
    // 入场动画
    t0: u64,
    entrance_anchor: (f32, f32),
    // 拖动
    drag_item: Option<usize>,
    drag_active: bool,
    drag_start_y: f32,
    drag_moved: bool,
    drag_ws_target: Option<usize>,
    // 分组标签拖动排序
    ws_drag_idx: Option<usize>,
    ws_drag_origin_x: f32,
    ws_drag_moved: bool,
    // 托盘 / 生命周期
    tray: Option<Tray>,
    tray_hint_shown: bool,
    hotkeys_registered: bool,
    cli_mode: bool,
    exiting: bool,
    restarting: bool,
    auto_start_launch: bool,
    // 自动拉起 / 定时与触发任务
    prev_running: Vec<bool>,
    manual_closed: Vec<String>,
    restarting_ids: Vec<String>,
    auto_restart_pending: bool,
    restart_attempts: HashMap<String, Vec<std::time::Instant>>,
    restart_paused: Vec<String>,
    task_engine: tasks::Engine,
    task_queue: Vec<tasks::TaskFire>,
    task_timer_on: bool,
    // 子窗口
    settings_hwnd: HWND,
    game_hwnd: HWND,
    dialog_open: bool,
    // 图标缓存
    icon_cache: HashMap<String, Option<ID2D1Bitmap>>,
    logo_bmp: Option<ID2D1Bitmap>,
    // 搜索 / 筛选
    search_edit: HWND,
    search_query: String,
    search_rect: Rect,
    run_filter: RunFilter,
}

thread_local! {
    static STATE: RefCell<Option<MainState>> = RefCell::new(None);
}

fn ease_out_cubic(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(3)
}

fn restart_key(e: &AppEntry) -> String {
    if !e.id.is_empty() {
        e.id.clone()
    } else {
        format!("path:{}", e.executable_path.trim_end_matches('\\').to_lowercase())
    }
}

fn first_error(errors: &[String]) -> String {
    match errors.first() {
        Some(e) if !e.is_empty() => e.clone(),
        _ => t("未知错误"),
    }
}

fn first_reason(errors: &[String]) -> String {
    let text = first_error(errors);
    if let Some(idx) = text.find('：') {
        if idx < text.len() - '：'.len_utf8() {
            return text[idx + '：'.len_utf8()..].to_string();
        }
    }
    text
}

pub fn hwnd() -> HWND {
    STATE.with(|s| s.borrow().as_ref().map(|st| st.hwnd).unwrap_or(HWND(std::ptr::null_mut())))
}

/// 当前本地日期，格式 YYYY-MM-DD，用于每日自动检查更新的去重记录
fn local_date_key() -> String {
    let mut st = w32::SYSTEMTIME::default();
    unsafe {
        w32::GetLocalTime(&mut st);
    }
    format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
}

impl MainState {
    fn new(hwnd: HWND) -> Result<MainState, String> {
        let mut cfg: AppConfig = config::load_config();
        theme::normalize_settings(&mut cfg.settings);
        crate::l10n::configure(&cfg.settings.language);
        let theme = Theme::from_settings(&cfg.settings);
        let mut ui = Ui::new(hwnd)?;
        ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
        ui.reduce_motion = cfg.settings.reduce_motion;
        // 左上角应用图标直接使用 exe 内嵌图标（与任务栏/托盘一致）
        let logo_bmp = std::env::current_exe()
            .ok()
            .and_then(|p| core::load_executable_hicon_sized(&p.to_string_lossy(), 256))
            .and_then(|h| ui.gfx.bitmap_from_hicon(h));
        let edit_scale = shell::dpi_scale(hwnd);
        let search_edit = ui::create_edit(hwnd, EDIT_SEARCH_ID, edit_scale, 12.5, 400);
        ui::register_edit(search_edit, hwnd, EDIT_SEARCH_ID);
        let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
        let mut st = MainState {
            hwnd,
            ui,
            theme,
            settings: cfg.settings,
            games: cfg.games,
            simple_entries: cfg.apps,
            workspaces: cfg.workspaces,
            active_ws: None,
            items: Vec::new(),
            busy: false,
            anim_on: false,
            status_timer_on: false,
            status_ms: 0,
            toast_timer_on: false,
            trim_timer_on: false,
            toast: None,
            toast_in_at: 0,
            toast_out_at: 0,
            pending_error_dialog: None,
            refresh_inflight: false,
            refresh_pending: false,
            refresh_items_len: 0,
            start_ctx: None,
            close_ctx: None,
            game_any_running: false,
            game_was_running: false,
            game_session_active: false,
            game_automation: false,
            debug_fake_game_running: false,
            game_closed_ids: Vec::new(),
            game_closed_entries: Vec::new(),
            restore_format: String::new(),
            pending_game_restore: None,
            daily_update_check_started: false,
            pending_auto_update: None,
            t0: ui::now_ms(),
            entrance_anchor,
            drag_item: None,
            drag_active: false,
            drag_start_y: 0.0,
            drag_moved: false,
            drag_ws_target: None,
            ws_drag_idx: None,
            ws_drag_origin_x: 0.0,
            ws_drag_moved: false,
            tray: None,
            tray_hint_shown: false,
            hotkeys_registered: false,
            cli_mode: false,
            exiting: false,
            restarting: false,
            auto_start_launch: false,
            prev_running: Vec::new(),
            manual_closed: Vec::new(),
            restarting_ids: Vec::new(),
            auto_restart_pending: false,
            restart_attempts: HashMap::new(),
            restart_paused: Vec::new(),
            task_engine: tasks::Engine::new(),
            task_queue: Vec::new(),
            task_timer_on: false,
            settings_hwnd: HWND(std::ptr::null_mut()),
            game_hwnd: HWND(std::ptr::null_mut()),
            dialog_open: false,
            icon_cache: HashMap::new(),
            logo_bmp,
            search_edit,
            search_query: String::new(),
            search_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            run_filter: RunFilter::All,
        };
        if st.settings.workspace_mode && st.workspaces.is_empty() {
            st.create_default_workspace();
        }
        st.active_ws = st.find_workspace(&st.settings.active_workspace_id.clone());
        if st.active_ws.is_none() && !st.workspaces.is_empty() {
            st.active_ws = Some(0);
        }
        if let Some(i) = st.active_ws {
            st.settings.active_workspace_id = st.workspaces[i].id.clone();
        }
        st.sync_auto_start_setting();
        st.load_items();
        st.register_hotkeys();
        st.task_engine.load_if_changed(true);
        st.start_task_timer();
        Ok(st)
    }

    // ---------------- 全局快捷键 ----------------

    fn unregister_hotkeys(&mut self) {
        unsafe {
            w32::UnregisterHotKey(self.hwnd, HOTKEY_OPEN_ALL);
            w32::UnregisterHotKey(self.hwnd, HOTKEY_CLOSE_ALL);
        }
        self.hotkeys_registered = false;
    }

    fn register_hotkeys(&mut self) {
        self.unregister_hotkeys();
        if !self.settings.hotkeys_enabled {
            return;
        }
        let mods = w32::MOD_CONTROL | w32::MOD_ALT | w32::MOD_NOREPEAT;
        unsafe {
            let ok1 = w32::RegisterHotKey(self.hwnd, HOTKEY_OPEN_ALL, mods, 'O' as u32) != 0;
            let ok2 = w32::RegisterHotKey(self.hwnd, HOTKEY_CLOSE_ALL, mods, 'C' as u32) != 0;
            self.hotkeys_registered = ok1 || ok2;
        }
    }

    fn switch_workspace_by_name(&mut self, name: &str) -> bool {
        let Some(idx) = self.workspaces.iter().position(|w| w.name.eq_ignore_ascii_case(name)) else {
            return false;
        };
        let need_reload = !self.settings.workspace_mode || self.active_ws != Some(idx);
        if need_reload {
            self.sync_backing();
            self.settings.workspace_mode = true;
            self.active_ws = Some(idx);
            self.settings.active_workspace_id = self.workspaces[idx].id.clone();
            self.load_items();
            self.save_settings();
            self.ui.scroll_to_top(ui::wid("list_scroll"));
            self.update_workspace_visuals();
            self.request_refresh();
        }
        true
    }

    fn apply_cli_args(&mut self, args: &[String]) {
        let mut show = false;
        let mut open_all = false;
        let mut close_all = false;
        let mut group: Option<String> = None;
        for a in args {
            let low = a.to_lowercase();
            if low == "--show" {
                show = true;
            } else if low == "--open-all" {
                open_all = true;
            } else if low == "--close-all" {
                close_all = true;
            } else if let Some(g) = a.strip_prefix("--group=") {
                let g = g.trim().to_string();
                if !g.is_empty() {
                    group = Some(g);
                }
            }
        }
        let mut group_ok = true;
        if let Some(name) = group {
            if !self.switch_workspace_by_name(&name) {
                group_ok = false;
                let msg = tf("找不到分组“{0}”", &[name]);
                self.show_toast(&msg, true);
                show = true;
            }
        }
        if open_all && group_ok {
            if self.busy {
                self.show_toast(&t("正在处理中，请稍候"), false);
            } else if self.items.is_empty() {
                self.show_toast(&t("请先添加要控制的应用"), false);
            } else {
                let items = self.items.clone();
                self.start_items(items, false);
            }
        }
        if close_all && group_ok {
            if self.busy {
                self.show_toast(&t("正在处理中，请稍候"), false);
            } else if self.items.is_empty() {
                self.show_toast(&t("请先添加要控制的应用"), false);
            } else {
                let items = self.items.clone();
                self.close_items(items, false, false);
            }
        }
        if show || (!open_all && !close_all) {
            self.cli_mode = false;
            self.show_main_window();
        }
    }

    // ---------------- 配置 / 分组辅助 ----------------

    fn find_workspace(&self, id: &str) -> Option<usize> {
        if id.is_empty() {
            return None;
        }
        self.workspaces.iter().position(|w| w.id == id)
    }

    fn create_default_workspace(&mut self) {
        let name = t("默认分组");
        let mut apps = Vec::new();
        for e in &self.simple_entries {
            let mut c = config::clone_entry(e);
            c.id = util::guid_new();
            apps.push(c);
        }
        let id = util::guid_new();
        self.workspaces.push(WorkspaceConfig { id: id.clone(), name, apps });
        if self.active_ws.is_none() {
            self.active_ws = Some(self.workspaces.len() - 1);
        }
    }

    fn active_ws_ref(&self) -> Option<&WorkspaceConfig> {
        self.active_ws.and_then(|i| self.workspaces.get(i))
    }

    fn load_items(&mut self) {
        let entries: Vec<AppEntry> = if self.settings.workspace_mode {
            self.active_ws_ref().map(|w| w.apps.clone()).unwrap_or_default()
        } else {
            self.simple_entries.clone()
        };
        self.items = entries.into_iter().map(|entry| Item { entry, is_running: false }).collect();
        self.prev_running.clear();
    }

    fn sync_backing(&mut self) {
        let entries: Vec<AppEntry> = self.items.iter().map(|i| i.entry.clone()).collect();
        if self.settings.workspace_mode {
            if let Some(i) = self.active_ws {
                if let Some(w) = self.workspaces.get_mut(i) {
                    w.apps = entries;
                }
            }
        } else {
            self.simple_entries = entries;
        }
    }

    fn save_config_state(&mut self, prefix_zh: &str) {
        self.sync_backing();
        let cfg = AppConfig {
            apps: self.simple_entries.clone(),
            games: self.games.clone(),
            workspaces: self.workspaces.clone(),
            settings: self.settings.clone(),
        };
        if let Err(e) = config::save_config(&cfg) {
            let msg = format!("{}{}", t(prefix_zh), e);
            self.show_toast(&msg, true);
        }
    }

    fn save_items(&mut self) {
        self.save_config_state("保存配置失败：");
    }

    fn save_settings(&mut self) {
        self.save_config_state("保存设置失败：");
    }

    fn save_games(&mut self) {
        self.save_config_state("保存游戏设置失败：");
        if !self.exiting && !self.is_active_for_polling() {
            self.update_polling_state();
        }
    }

    fn update_workspace_visuals(&mut self) {
        let text = self.tray_tip_text();
        if let Some(tr) = self.tray.as_mut() {
            tr.set_tip(&text);
        }
        shell::invalidate(self.hwnd);
    }

    fn tray_tip_text(&self) -> String {
        let base = self.app_title();
        if self.items.is_empty() {
            return base;
        }
        let total = self.items.len();
        let running = self.items.iter().filter(|i| i.is_running).count();
        format!("{} · {}/{}", base, running, total)
    }

    fn app_title(&self) -> String {
        if self.settings.workspace_mode {
            if let Some(w) = self.active_ws_ref() {
                return format!("{}{}", t("应用一键开关 - "), w.name);
            }
        }
        t("应用一键开关")
    }

    // ---------------- toast / 托盘气泡 ----------------

    fn log_launch_failures(ctx_name: &str, res: &core::LaunchResult) {
        if res.errors.is_empty() {
            return;
        }
        let dir = config::config_directory();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("error.log");
        let who = if ctx_name.trim().is_empty() { "批量启动".to_string() } else { ctx_name.to_string() };
        let mut line = format!("[{}] 启动失败：{}\n", util::timestamp_compact(), who);
        for e in &res.errors {
            line.push_str("  - ");
            line.push_str(e);
            line.push('\n');
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn build_start_error_dialog(ctx_name: &str, single: bool, res: &core::LaunchResult) -> (String, String) {
        let title = crate::l10n::t("启动失败");
        let mut body = if single && !ctx_name.is_empty() {
            crate::l10n::tf("无法打开“{0}”：", &[ctx_name.to_string()])
        } else {
            crate::l10n::tf("{0} 个应用全部启动失败：", &[res.failed.to_string()])
        };
        body.push('\n');
        let max_show = 12usize;
        for e in res.errors.iter().take(max_show) {
            body.push_str("• ");
            body.push_str(e);
            body.push('\n');
        }
        if res.errors.len() > max_show {
            body.push_str(&crate::l10n::tf("…以及另外 {0} 条错误", &[res.errors.len().saturating_sub(max_show).to_string()]));
            body.push('\n');
        }
        let log_path = config::config_directory().join("error.log");
        body.push('\n');
        body.push_str(&crate::l10n::tf("错误详情已写入日志：{0}", &[log_path.to_string_lossy().to_string()]));
        (title, body)
    }

    fn show_toast(&mut self, message: &str, is_error: bool) {
        if message.is_empty() {
            return;
        }
        if unsafe { w32::IsWindowVisible(self.hwnd) } == 0 {
            self.tray_balloon(message, is_error);
            return;
        }
        self.toast = Some(Toast { text: message.to_string(), is_error });
        self.toast_in_at = ui::now_ms();
        self.toast_out_at = 0;
        let ms = ((message.chars().count() as u64) * 95).clamp(2600, 8000) as u32;
        if self.toast_timer_on {
            unsafe {
                w32::KillTimer(self.hwnd, TIMER_TOAST);
            }
        }
        unsafe {
            w32::SetTimer(self.hwnd, TIMER_TOAST, ms, None);
        }
        self.toast_timer_on = true;
        shell::invalidate(self.hwnd);
    }

    fn tray_balloon(&self, message: &str, is_error: bool) {
        if !self.settings.tray_balloons {
            return;
        }
        if let Some(tr) = &self.tray {
            let title = if is_error { t("应用一键开关 - 出错了") } else { t("应用一键开关") };
            tr.balloon(&title, message, is_error);
        }
    }

    // ---------------- 轮询 ----------------

    fn is_active_for_polling(&self) -> bool {
        unsafe { w32::IsWindowVisible(self.hwnd) != 0 && w32::IsIconic(self.hwnd) == 0 }
    }

    fn start_status_timer(&mut self, ms: u32) {
        unsafe {
            w32::SetTimer(self.hwnd, TIMER_STATUS, ms, None);
        }
        self.status_timer_on = true;
        self.status_ms = ms;
    }

    fn stop_status_timer(&mut self) {
        if self.status_timer_on {
            unsafe {
                w32::KillTimer(self.hwnd, TIMER_STATUS);
            }
            self.status_timer_on = false;
        }
    }

    fn update_polling_state(&mut self) {
        if self.exiting {
            return;
        }
        let active = self.is_active_for_polling();
        core::set_background_priority(!active);
        if active {
            if !self.status_timer_on || self.status_ms != 1500 {
                self.stop_status_timer();
                self.start_status_timer(1500);
                self.request_refresh();
            }
            return;
        }
        self.stop_status_timer();
        let watch = (self.settings.game_mode && !self.games.is_empty()) || self.items.iter().any(|i| i.entry.auto_restart);
        if watch {
            self.start_status_timer(2200);
        }
    }

    fn start_task_timer(&mut self) {
        if !self.task_timer_on {
            unsafe {
                w32::SetTimer(self.hwnd, TIMER_AUTO, 5000, None);
            }
            self.task_timer_on = true;
        }
    }

    fn resolve_task_items(&self, group: &Option<String>) -> Vec<Item> {
        if let Some(g) = group {
            let key = g.trim();
            if key.is_empty() {
                return self.items.clone();
            }
            let kl = key.to_lowercase();
            if let Some(ws) = self.workspaces.iter().find(|w| w.name.trim().to_lowercase() == kl) {
                return ws.apps.iter().cloned().map(|entry| Item { entry, is_running: false }).collect();
            }
            if kl == "全部" || kl == "all" {
                let mut out: Vec<Item> = Vec::new();
                let mut seen: Vec<String> = Vec::new();
                let mut push = |entry: &AppEntry, out: &mut Vec<Item>, seen: &mut Vec<String>| {
                    if !seen.contains(&entry.id) {
                        seen.push(entry.id.clone());
                        out.push(Item { entry: entry.clone(), is_running: false });
                    }
                };
                if self.settings.workspace_mode {
                    for w in &self.workspaces {
                        for e in &w.apps {
                            push(e, &mut out, &mut seen);
                        }
                    }
                } else {
                    for e in &self.simple_entries {
                        push(e, &mut out, &mut seen);
                    }
                }
                for e in &self.games {
                    push(e, &mut out, &mut seen);
                }
                return out;
            }
            return Vec::new();
        }
        self.items.clone()
    }

    fn on_task_timer(&mut self) {
        if self.exiting {
            return;
        }
        self.task_engine.load_if_changed(false);
        if !self.task_engine.has_any() && self.task_queue.is_empty() {
            return;
        }
        if !self.busy {
            let procs = if self.task_engine.has_when_tasks() { Some(core::process_snapshot()) } else { None };
            let mut now = w32::SYSTEMTIME::default();
            unsafe {
                w32::GetLocalTime(&mut now);
            }
            let fires = self.task_engine.poll(&now, core::tick_ms() as i64, tasks::current_unix_ms(), procs.as_deref());
            self.task_queue.extend(fires);
        }
        if self.busy || self.refresh_inflight {
            return;
        }
        let Some(fire) = self.task_queue.first().cloned() else {
            return;
        };
        let items = self.resolve_task_items(&fire.group);
        if items.is_empty() {
            self.task_queue.remove(0);
            let g = fire.group.clone().unwrap_or_else(|| t("当前列表").to_string());
            let msg = tf("{0}（{1}）", &[fire.desc, tf("找不到分组“{0}”", &[g])]);
            diag::log(&format!("跳过：{}", msg));
            self.show_toast(&msg, true);
            return;
        }
        self.task_queue.remove(0);
        let names: Vec<String> = items.iter().map(|i| i.entry.name.clone()).collect();
        let group_desc = fire.group.clone().unwrap_or_else(|| t("当前列表").to_string());
        match fire.action {
            tasks::TaskAction::Open => {
                diag::log(&format!("执行 {}：启动 [{}] {}", fire.desc, group_desc, names.join("、")));
                self.start_items(items, false);
            }
            tasks::TaskAction::Close => {
                diag::log(&format!("执行 {}：关闭 [{}] {}", fire.desc, group_desc, names.join("、")));
                self.close_items(items, false, false);
            }
        }
    }

    fn request_refresh(&mut self) {
        if self.refresh_inflight {
            self.refresh_pending = true;
            return;
        }
        let mut query: Vec<AppEntry> = self.items.iter().map(|i| i.entry.clone()).collect();
        let n_items = query.len();
        let mut n_games = 0usize;
        if self.settings.game_mode && !self.games.is_empty() {
            for g in &self.games {
                query.push(g.clone());
            }
            n_games = self.games.len();
        }
        if query.is_empty() {
            self.game_any_running = false;
            return;
        }
        self.refresh_items_len = n_items;
        self.refresh_inflight = true;
        let hwnd = self.hwnd;
        let _ = n_games;
        shell::spawn_job(hwnd, JOB_REFRESH, move || Box::new(core::entries_running(&query)));
    }

    fn on_refresh_done(&mut self) {
        self.refresh_inflight = false;
        if let Some(flags) = shell::take_job::<Vec<bool>>(self.hwnd, JOB_REFRESH) {
            let n = self.refresh_items_len.min(self.items.len());
            for i in 0..n {
                if i < flags.len() {
                    self.items[i].is_running = flags[i];
                }
            }
            let mut any_game = false;
            for i in self.refresh_items_len..flags.len() {
                if flags[i] {
                    any_game = true;
                    break;
                }
            }
            if self.settings.game_mode {
                self.game_any_running = any_game || self.debug_fake_game_running;
            } else {
                self.game_any_running = false;
                self.debug_fake_game_running = false;
            }
        }
        if self.refresh_pending {
            self.refresh_pending = false;
            self.request_refresh();
            return;
        }
        // 游戏退出时若正忙，先暂存恢复请求，等空闲后立即补做
        if self.pending_game_restore.is_some() && !self.busy && !self.game_automation && !self.game_session_active && !self.game_any_running {
            if let Some((entries, ids, fmt, empty)) = self.pending_game_restore.take() {
                self.restore_closed_apps(entries, ids, fmt, empty);
            }
        }
        // 进程掉线自动拉起：仅在观察到“运行中 -> 退出”时触发一次；手动关闭的不拉起
        // 防崩溃循环：60 秒内最多自动拉起 3 次，超过后暂停该应用的自动拉起并提示，用户手动启动后恢复
        const AUTO_RESTART_WINDOW_SECS: u64 = 60;
        const AUTO_RESTART_MAX_ATTEMPTS: usize = 3;
        let n = self.items.len().min(self.refresh_items_len);
        let mut to_restart: Vec<Item> = Vec::new();
        let mut restart_names: Vec<String> = Vec::new();
        let mut paused_names: Vec<String> = Vec::new();
        if self.prev_running.len() != n {
            self.prev_running = (0..n).map(|i| self.items[i].is_running).collect();
        } else {
            for i in 0..n {
                let now_run = self.items[i].is_running;
                let was_run = self.prev_running[i];
                let id = self.items[i].entry.id.clone();
                let key = restart_key(&self.items[i].entry);
                let name = self.items[i].entry.name.clone();
                let auto_restart = self.items[i].entry.auto_restart;
                if now_run {
                    self.manual_closed.retain(|x| x != &id);
                    self.restarting_ids.retain(|x| x != &id);
                } else if was_run
                    && auto_restart
                    && !self.manual_closed.iter().any(|x| x == &id)
                    && !self.restarting_ids.iter().any(|x| x == &id)
                    && !self.game_session_active
                    && !self.game_automation
                    && !self.busy
                {
                    let now = std::time::Instant::now();
                    let blocked = {
                        let attempts = self.restart_attempts.entry(key.clone()).or_default();
                        attempts.retain(|t| now.duration_since(*t) < std::time::Duration::from_secs(AUTO_RESTART_WINDOW_SECS));
                        if attempts.len() >= AUTO_RESTART_MAX_ATTEMPTS {
                            true
                        } else {
                            attempts.push(now);
                            false
                        }
                    };
                    if blocked {
                        if !self.restart_paused.iter().any(|x| x == &key) {
                            self.restart_paused.push(key.clone());
                        }
                        paused_names.push(name);
                    } else {
                        if !id.is_empty() {
                            self.restarting_ids.push(id);
                        }
                        restart_names.push(name);
                        to_restart.push(self.items[i].clone());
                    }
                }
                self.prev_running[i] = now_run;
            }
        }
        if !paused_names.is_empty() {
            let joined = paused_names.join(if crate::l10n::is_english() { ", " } else { "、" });
            diag::log(&format!("自动拉起已暂停：{} 在 {} 秒内已自动拉起 {} 次仍反复退出，可能反复崩溃", joined, AUTO_RESTART_WINDOW_SECS, AUTO_RESTART_MAX_ATTEMPTS));
            let msg = tf("“{0}”在 60 秒内已自动拉起 3 次仍反复退出，已暂停自动拉起；请检查该应用是否反复崩溃，手动启动后会恢复自动拉起。", &[joined]);
            self.show_toast(&msg, true);
        }
        if !to_restart.is_empty() {
            diag::log(&format!("检测到进程退出，自动拉起：{}", restart_names.join("、")));
            self.auto_restart_pending = true;
            self.start_items(to_restart, false);
        }
        self.evaluate_game_mode();
        let tip = self.tray_tip_text();
        if let Some(tr) = self.tray.as_mut() {
            tr.set_tip(&tip);
        }
        shell::invalidate(self.hwnd);
    }

    // ---------------- 忙碌 ----------------

    fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
        shell::invalidate(self.hwnd);
    }

    // ---------------- 游戏模式 ----------------

    fn evaluate_game_mode(&mut self) {
        if !self.settings.game_mode || self.busy || self.game_automation {
            return;
        }
        let any = self.game_any_running;
        if any == self.game_was_running {
            return;
        }
        if any {
            self.game_was_running = true;
            if self.game_session_active {
                return;
            }
            let entries: Vec<AppEntry> = self.items.iter().map(|i| i.entry.clone()).collect();
            let running_ids: Vec<String> = self.items.iter().filter(|i| i.is_running).map(|i| i.entry.id.clone()).collect();
            let to_close = core::select_entries_to_close(&entries, &running_ids, &self.games);
            self.game_closed_ids = to_close.iter().map(|e| e.id.clone()).collect();
            self.game_closed_entries = to_close.clone();
            // 记录为“按游戏模式规则关闭”，避免刷新时被“自动拉起”误判为意外掉线
            for e in &to_close {
                if !e.id.is_empty() && !self.manual_closed.iter().any(|x| x == &e.id) {
                    self.manual_closed.push(e.id.clone());
                }
            }
            self.game_session_active = true;
            if to_close.is_empty() {
                self.show_toast(&t("检测到游戏已启动，当前没有需要自动关闭的应用。"), false);
                return;
            }
            self.game_automation = true;
            self.set_busy(true);
            let hwnd = self.hwnd;
            shell::spawn_job(hwnd, JOB_GAME_CLOSE, move || Box::new(elevation::close_entries_smart(&to_close, false, false)));
        } else {
            self.game_was_running = false;
            if !self.game_session_active {
                return;
            }
            let ids = std::mem::take(&mut self.game_closed_ids);
            let entries = std::mem::take(&mut self.game_closed_entries);
            self.game_session_active = false;
            self.restore_closed_apps(entries, ids, t("游戏已退出，已自动重新打开 {0} 个之前正在运行的应用。"), None);
        }
    }

    fn restore_closed_apps(&mut self, entries: Vec<AppEntry>, ids: Vec<String>, fmt: String, empty_toast: Option<String>) {
        let to_open = core::select_entries_to_reopen(&entries, &ids);
        if to_open.is_empty() {
            if let Some(m) = empty_toast {
                self.show_toast(&m, false);
            }
            return;
        }
        if self.busy {
            self.pending_game_restore = Some((entries, ids, fmt, empty_toast));
            return;
        }
        // 游戏会话已结束：清除这些应用的“手动/游戏关闭”标记，后续恢复正常的掉线自动拉起
        for id in &ids {
            self.manual_closed.retain(|x| x != id);
        }
        self.game_automation = true;
        self.set_busy(true);
        self.restore_format = fmt;
        let hwnd = self.hwnd;
        shell::spawn_job(hwnd, JOB_GAME_OPEN, move || Box::new(elevation::launch_entries_for_restore_smart(&to_open)));
    }

    fn on_game_close_done(&mut self) {
        if let Some(res) = shell::take_job::<core::CloseResult>(self.hwnd, JOB_GAME_CLOSE) {
            if res.failed > 0 {
                let msg = tf(
                    "检测到游戏已启动，已自动关闭 {0} 个应用，{1} 个关闭失败：{2}",
                    &[res.closed.to_string(), res.failed.to_string(), first_error(&res.errors)],
                );
                self.show_toast(&msg, true);
            } else {
                let msg = tf("检测到游戏已启动，已自动关闭 {0} 个当时正在运行的应用。", &[res.closed.to_string()]);
                self.show_toast(&msg, false);
            }
        }
        self.set_busy(false);
        self.game_automation = false;
        self.request_refresh();
    }

    fn on_game_open_done(&mut self) {
        if let Some(res) = shell::take_job::<core::LaunchResult>(self.hwnd, JOB_GAME_OPEN) {
            let fmt = self.restore_format.clone();
            let mut msg = tf(&fmt, &[res.started.to_string()]);
            if res.failed > 0 {
                msg.push_str(&tf("（{0} 个打开失败：{1}）", &[res.failed.to_string(), first_error(&res.errors)]));
                self.show_toast(&msg, true);
            } else {
                self.show_toast(&msg, false);
            }
        }
        self.set_busy(false);
        self.game_automation = false;
        self.request_refresh();
    }

    fn toggle_game_mode(&mut self, on: bool) {
        self.settings.game_mode = on;
        self.save_settings();
        self.game_was_running = false;
        self.debug_fake_game_running = false;
        self.update_polling_state();
        if on {
            self.show_toast(
                &t("已开启游戏模式：请在“管理游戏”窗口中添加要检测的游戏；游戏启动时会自动关闭当前列表里正在运行的应用。"),
                false,
            );
            self.request_refresh();
            return;
        }
        if self.game_session_active {
            let ids = std::mem::take(&mut self.game_closed_ids);
            let entries = std::mem::take(&mut self.game_closed_entries);
            self.game_session_active = false;
            self.restore_closed_apps(
                entries,
                ids,
                t("已关闭游戏模式，并重新打开之前由游戏模式关闭的 {0} 个应用。"),
                Some(t("已关闭游戏模式。")),
            );
        } else {
            self.show_toast(&t("已关闭游戏模式。"), false);
        }
    }

    // ---------------- 分组操作 ----------------

    fn toggle_workspace_mode(&mut self, on: bool) {
        if self.busy {
            return;
        }
        self.sync_backing();
        self.settings.workspace_mode = on;
        if on {
            if self.workspaces.is_empty() {
                self.create_default_workspace();
            }
            if self.active_ws.is_none() && !self.workspaces.is_empty() {
                self.active_ws = Some(0);
            }
            if let Some(i) = self.active_ws {
                self.settings.active_workspace_id = self.workspaces[i].id.clone();
            }
            self.load_items();
            self.update_workspace_visuals();
            self.save_settings();
            let name = self.active_ws_ref().map(|w| w.name.clone()).unwrap_or_default();
            let msg = tf("已开启分组模式：当前分组“{0}”，一键打开/关闭只作用于这个分组。", &[name]);
            self.show_toast(&msg, false);
        } else {
            self.load_items();
            self.update_workspace_visuals();
            self.save_settings();
            self.show_toast(&t("已关闭分组模式：恢复使用原来的单一应用列表。"), false);
        }
        self.ui.scroll_to_top(ui::wid("list_scroll"));
        self.request_refresh();
    }

    fn switch_workspace(&mut self, idx: usize) {
        if self.busy || self.active_ws == Some(idx) || idx >= self.workspaces.len() {
            return;
        }
        self.sync_backing();
        self.active_ws = Some(idx);
        self.settings.active_workspace_id = self.workspaces[idx].id.clone();
        self.load_items();
        self.update_workspace_visuals();
        self.save_settings();
        self.ui.scroll_to_top(ui::wid("list_scroll"));
        let name = self.workspaces[idx].name.clone();
        self.show_toast(&tf("已切换到分组“{0}”", &[name]), false);
        self.request_refresh();
    }

    fn validate_workspace_name(&self, raw: &str, ignore: Option<usize>) -> Option<String> {
        let name = raw.trim();
        if name.is_empty() {
            return Some(t("请输入分组名称"));
        }
        if name.chars().count() > 24 {
            return Some(t("分组名称最多 24 个字符"));
        }
        for (i, w) in self.workspaces.iter().enumerate() {
            if Some(i) == ignore {
                continue;
            }
            if w.name.eq_ignore_ascii_case(name) || w.name.to_lowercase() == name.to_lowercase() {
                return Some(t("已存在同名分组，请换一个名称"));
            }
        }
        None
    }

    fn add_workspace(&mut self, raw: &str) {
        if let Some(err) = self.validate_workspace_name(raw, None) {
            self.show_toast(&err, true);
            return;
        }
        if !self.settings.workspace_mode {
            self.settings.workspace_mode = true;
        }
        self.sync_backing();
        let name = raw.trim().to_string();
        let ws = WorkspaceConfig { id: util::guid_new(), name: name.clone(), apps: Vec::new() };
        self.workspaces.push(ws);
        self.active_ws = Some(self.workspaces.len() - 1);
        self.settings.active_workspace_id = self.workspaces[self.workspaces.len() - 1].id.clone();
        self.load_items();
        self.update_workspace_visuals();
        self.save_settings();
        self.ui.scroll_to_top(ui::wid("list_scroll"));
        self.show_toast(&tf("已新建并切换到分组“{0}”，可以把软件拖进来或点击“添加应用”。", &[name]), false);
        self.request_refresh();
    }

    fn rename_active_workspace(&mut self, raw: &str) {
        let Some(idx) = self.active_ws else { return };
        if let Some(err) = self.validate_workspace_name(raw, Some(idx)) {
            self.show_toast(&err, true);
            return;
        }
        let old = self.workspaces[idx].name.clone();
        let new_name = raw.trim().to_string();
        if old == new_name {
            return;
        }
        self.workspaces[idx].name = new_name.clone();
        self.update_workspace_visuals();
        self.save_settings();
        self.show_toast(&tf("已将分组“{0}”重命名为“{1}”", &[old, new_name]), false);
    }

    fn delete_active_workspace(&mut self) {
        let Some(idx) = self.active_ws else { return };
        if self.workspaces.len() <= 1 {
            self.show_toast(&t("至少保留一个分组。"), true);
            return;
        }
        self.sync_backing();
        let removing = self.workspaces.remove(idx);
        if self.workspaces.is_empty() {
            self.active_ws = None;
            self.settings.active_workspace_id.clear();
        } else {
            let next = if idx >= self.workspaces.len() { self.workspaces.len() - 1 } else { idx };
            self.active_ws = Some(next);
            self.settings.active_workspace_id = self.workspaces[next].id.clone();
        }
        self.load_items();
        self.update_workspace_visuals();
        self.save_settings();
        self.ui.scroll_to_top(ui::wid("list_scroll"));
        self.show_toast(&tf("已删除分组“{0}”（不会关闭或删除其中的软件）。", &[removing.name]), false);
        self.request_refresh();
    }

    // ---------------- 条目操作 ----------------

    fn ensure_icon(&mut self, entry: &AppEntry) {
        let key = entry.executable_path.to_lowercase();
        if self.icon_cache.contains_key(&key) {
            return;
        }
        let bmp = if !entry.executable_path.is_empty() && util::file_exists(&entry.executable_path) {
            let hicon: Option<HICON> = core::load_executable_hicon(&entry.executable_path);
            match hicon {
                Some(h) => {
                    let b = self.ui.gfx.bitmap_from_hicon(h);
                    core::destroy_icon(h);
                    b
                }
                None => None,
            }
        } else {
            None
        };
        self.icon_cache.insert(key, bmp);
    }

    fn add_files(&mut self, files: Vec<String>) {
        if self.busy || files.is_empty() {
            return;
        }
        let mut added = 0i32;
        let mut notices: Vec<String> = Vec::new();
        for file in files {
            let existing: Vec<AppEntry> = self.items.iter().map(|i| i.entry.clone()).collect();
            match core::try_create_entry(&file, &existing) {
                Ok(entry) => {
                    self.items.push(Item { entry, is_running: false });
                    added += 1;
                }
                Err(err) => {
                    if !err.is_empty() {
                        notices.push(err);
                    }
                }
            }
        }
        if added > 0 {
            self.save_items();
            self.ui.scroll_to_end(ui::wid("list_scroll"));
            self.request_refresh();
        }
        let mut is_error = false;
        let message: String;
        if added > 0 && notices.is_empty() {
            message = tf("已添加 {0} 个应用", &[added.to_string()]);
        } else if added > 0 {
            message = tf("已添加 {0} 个，另有 {1} 个未添加（{2}）", &[added.to_string(), notices.len().to_string(), notices[0].clone()]);
        } else if notices.len() == 1 {
            message = notices[0].clone();
            is_error = true;
        } else if notices.len() > 1 {
            message = tf("{0}（共 {1} 项未添加）", &[notices[0].clone(), notices.len().to_string()]);
            is_error = true;
        } else {
            message = t("没有可添加的文件");
            is_error = true;
        }
        self.show_toast(&message, is_error);
    }

    fn remove_item(&mut self, idx: usize) {
        if self.busy || idx >= self.items.len() {
            return;
        }
        let removed = self.items.remove(idx);
        self.save_items();
        if let Some(d) = self.drag_item {
            if d == idx {
                self.drag_item = None;
                self.drag_active = false;
            } else if d > idx {
                self.drag_item = Some(d - 1);
            }
        }
        let msg = tf("已从列表移除“{0}”（不会关闭或删除软件）", &[removed.entry.name.clone()]);
        self.show_toast(&msg, false);
    }

    fn start_items(&mut self, items: Vec<Item>, single: bool) {
        if self.busy {
            return;
        }
        let auto_source = std::mem::take(&mut self.auto_restart_pending);
        if !auto_source {
            // 用户手动启动（单个启动 / 全部打开 / 分组打开等）时重置该应用的自动拉起保护计数
            for it in &items {
                let key = restart_key(&it.entry);
                self.restart_attempts.remove(&key);
                self.restart_paused.retain(|x| x != &key);
            }
        }
        let ctx = StartCtx {
            single,
            name: if auto_source {
                items.iter().map(|i| i.entry.name.clone()).collect::<Vec<_>>().join(if crate::l10n::is_english() { ", " } else { "、" })
            } else if single && !items.is_empty() {
                items[0].entry.name.clone()
            } else {
                String::new()
            },
            silent: single && !items.is_empty() && items[0].entry.silent_launch,
            tray: single && !items.is_empty() && items[0].entry.tray_on_silent,
            silent_count: items.iter().filter(|i| i.entry.silent_launch).count() as i32,
            auto_source,
        };
        let entries: Vec<AppEntry> = items.into_iter().map(|i| i.entry).collect();
        self.set_busy(true);
        self.start_ctx = Some(ctx);
        let hwnd = self.hwnd;
        shell::spawn_job(hwnd, JOB_START, move || Box::new(elevation::launch_entries_smart(&entries)));
    }

    fn on_start_done(&mut self) {
        if let Some(res) = shell::take_job::<core::LaunchResult>(self.hwnd, JOB_START) {
            let ctx = self.start_ctx.take();
            let mut msg: String;
            let mut is_error = false;
            if let Some(ctx) = ctx {
                if res.failed > 0 {
                    Self::log_launch_failures(&ctx.name, &res);
                }
                if ctx.auto_source {
                    if res.failed > 0 {
                        diag::log(&format!("自动拉起“{}”失败：{}", ctx.name, first_error(&res.errors)));
                    }
                    if res.started > 0 {
                        msg = tf("检测到进程退出，已自动拉起：{0}", &[ctx.name.clone()]);
                        diag::log(&format!("自动拉起：{} 成功启动 {} 个", ctx.name, res.started));
                    } else if res.skipped > 0 && res.failed == 0 {
                        msg = tf("“{0}”已恢复运行", &[ctx.name.clone()]);
                    } else {
                        msg = tf("自动拉起“{0}”失败：{1}", &[ctx.name.clone(), first_error(&res.errors)]);
                        is_error = true;
                    }
                } else if ctx.single {
                    if res.started > 0 {
                        if ctx.silent {
                            msg = if ctx.tray {
                                tf("已在后台启动“{0}”，并驻留在右下角托盘", &[ctx.name.clone()])
                            } else {
                                tf("已隐藏窗口启动“{0}”", &[ctx.name.clone()])
                            };
                        } else {
                            msg = tf("已打开“{0}”", &[ctx.name.clone()]);
                        }
                    } else if res.skipped > 0 {
                        if res.focused > 0 {
                            msg = tf("“{0}”已经在运行，已切换到前台", &[ctx.name.clone()]);
                        } else {
                            msg = tf("“{0}”已经在运行", &[ctx.name.clone()]);
                        }
                    } else {
                        msg = tf("打开“{0}”失败：{1}", &[ctx.name.clone(), first_reason(&res.errors)]);
                        is_error = true;
                    }
                } else if res.started > 0 {
                    let mut m = tf("已打开 {0} 个应用", &[res.started.to_string()]);
                    if ctx.silent_count > 0 {
                        m.push_str(&tf("（其中 {0} 个不显示窗口）", &[res.started.min(ctx.silent_count).to_string()]));
                    }
                    if res.skipped > 0 {
                        if res.focused > 0 {
                            m.push_str(&tf("，{0} 个已在运行（已切换到前台 {1} 个）", &[res.skipped.to_string(), res.focused.to_string()]));
                        } else {
                            m.push_str(&tf("，{0} 个已在运行", &[res.skipped.to_string()]));
                        }
                    }
                    if res.failed > 0 {
                        m.push_str(&tf("，{0} 个失败（{1}）", &[res.failed.to_string(), first_error(&res.errors)]));
                        is_error = true;
                    }
                    msg = m;
                } else if res.skipped > 0 && res.failed == 0 {
                    msg = t("列表中的应用都已经在运行");
                } else if res.failed == 1 {
                    msg = format!("{}{}", t("打开失败："), first_error(&res.errors));
                    is_error = true;
                } else {
                    msg = tf("{0} 个应用打开失败，例如：{1}", &[res.failed.to_string(), first_error(&res.errors)]);
                    is_error = true;
                }
                // 全部失败且主窗口可见时，弹出明确错误对话框（日志中保留完整原因）；部分失败仍用红色提示
                if is_error && res.failed > 0 && res.started == 0 && res.skipped == 0 && unsafe { w32::IsWindowVisible(self.hwnd) } != 0 {
                    self.pending_error_dialog = Some(Self::build_start_error_dialog(&ctx.name, ctx.single, &res));
                    msg.clear();
                }
            } else {
                msg = String::new();
            }
            if !msg.is_empty() {
                self.show_toast(&msg, is_error);
            }
        }
        self.set_busy(false);
        self.restarting_ids.clear();
        self.request_refresh();
    }

    fn close_items(&mut self, items: Vec<Item>, single: bool, interactive: bool) {
        if self.busy {
            return;
        }
        for it in &items {
            if !it.entry.id.is_empty() {
                self.manual_closed.push(it.entry.id.clone());
            }
        }
        let ctx = CloseCtx {
            single,
            name: if single && !items.is_empty() { items[0].entry.name.clone() } else { String::new() },
        };
        let entries: Vec<AppEntry> = items.into_iter().map(|i| i.entry).collect();
        self.set_busy(true);
        self.close_ctx = Some(ctx);
        let hwnd = self.hwnd;
        let confirm_force_close = interactive && self.settings.confirm_force_close;
        shell::spawn_job(hwnd, JOB_CLOSE, move || Box::new(elevation::close_entries_smart(&entries, interactive, confirm_force_close)));
    }

    fn on_close_done(&mut self) {
        if let Some(res) = shell::take_job::<core::CloseResult>(self.hwnd, JOB_CLOSE) {
            let ctx = self.close_ctx.take();
            let msg: String;
            let mut is_error = false;
            if let Some(ctx) = ctx {
                if ctx.single {
                    if res.cancelled > 0 {
                        msg = tf("已取消关闭“{0}”", &[ctx.name.clone()]);
                    } else if res.closed > 0 {
                        msg = tf("已关闭“{0}”", &[ctx.name.clone()]);
                    } else if res.not_running > 0 {
                        msg = tf("“{0}”没有在运行", &[ctx.name.clone()]);
                    } else {
                        msg = tf("未能关闭“{0}”：{1}", &[ctx.name.clone(), first_reason(&res.errors)]);
                        is_error = true;
                    }
                } else if res.closed > 0 {
                    let mut m = tf("已关闭 {0} 个应用", &[res.closed.to_string()]);
                    if res.cancelled > 0 {
                        m.push_str(&tf("，{0} 个已取消强制关闭", &[res.cancelled.to_string()]));
                    }
                    if res.failed > 0 {
                        m.push_str(&tf("，{0} 个未能关闭（{1}）", &[res.failed.to_string(), first_error(&res.errors)]));
                        is_error = true;
                    }
                    msg = m;
                } else if res.cancelled > 0 && res.failed == 0 {
                    msg = tf("已取消强制关闭 {0} 个应用", &[res.cancelled.to_string()]);
                } else if res.failed > 0 {
                    if res.failed == 1 {
                        msg = format!("{}{}", t("关闭失败："), first_error(&res.errors));
                    } else {
                        msg = tf("{0} 个应用未能关闭，例如：{1}", &[res.failed.to_string(), first_error(&res.errors)]);
                    }
                    is_error = true;
                } else {
                    msg = t("列表中的应用都没有在运行");
                }
            } else {
                msg = String::new();
            }
            if !msg.is_empty() {
                self.show_toast(&msg, is_error);
            }
        }
        self.set_busy(false);
        self.request_refresh();
    }

    // ---------------- 后台 / 托盘 / 生命周期 ----------------

    fn sync_auto_start_setting(&mut self) {
        let registered = core::is_auto_start_registered();
        let enabled = core::is_auto_start_enabled();
        if self.settings.auto_start {
            if !enabled || core::has_legacy_auto_start_value() {
                if core::try_set_auto_start(true).is_err() {
                    self.settings.auto_start = false;
                }
            }
        } else if registered {
            let _ = core::try_set_auto_start(false);
        }
    }

    fn start_application(&mut self) {
        if self.cli_mode {
            // 通过命令行/单实例执行操作时先不弹主窗口，由 apply_cli_args 决定是否显示
            self.update_polling_state();
            self.schedule_trim();
            return;
        }
        if self.auto_start_launch && self.settings.background {
            self.update_polling_state();
            self.schedule_trim();
            if !self.tray_hint_shown {
                self.tray_hint_shown = true;
                self.tray_balloon(&t("应用一键开关已在系统托盘运行，点击托盘图标可以打开窗口。"), false);
            }
            return;
        }
        self.show_main_window();
        self.update_polling_state();
    }

    fn show_main_window(&mut self) {
        if self.exiting {
            return;
        }
        unsafe {
            if w32::IsWindowVisible(self.hwnd) == 0 {
                w32::ShowWindow(self.hwnd, w32::SW_SHOW);
            }
            if w32::IsIconic(self.hwnd) != 0 {
                w32::ShowWindow(self.hwnd, w32::SW_RESTORE);
            }
            w32::SetForegroundWindow(self.hwnd);
        }
        self.ui.gfx.recommit_composition();
        self.ui.on_resize();
        if self.trim_timer_on {
            unsafe {
                w32::KillTimer(self.hwnd, TIMER_TRIM);
            }
            self.trim_timer_on = false;
        }
        self.update_polling_state();
        self.maybe_check_daily_update();
        shell::invalidate(self.hwnd);
    }

    /// 每天第一次打开主界面时检查一次更新：按本地日期记录在配置目录 update_check.txt 中
    fn maybe_check_daily_update(&mut self) {
        if self.daily_update_check_started {
            return;
        }
        self.daily_update_check_started = true;
        let today = local_date_key();
        let dir = crate::config::config_directory();
        let marker = dir.join("update_check.txt");
        if let Ok(saved) = std::fs::read_to_string(&marker) {
            if saved.trim() == today {
                return;
            }
        }
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&marker, &today);
        crate::diag::log("每日自动检查更新：开始检查 GitHub 最新版本");
        shell::spawn_job(self.hwnd, JOB_DAILY_UPDATE, || Box::new(crate::update::check_latest()));
    }

    fn on_daily_update_done(&mut self) {
        if let Some(res) = shell::take_job::<Result<crate::update::UpdateInfo, String>>(self.hwnd, JOB_DAILY_UPDATE) {
            match *res {
                Ok(info) => {
                    let cur = crate::update::current_version().to_string();
                    if crate::update::is_newer(&info.version, &cur) {
                        crate::diag::log(&format!("每日自动检查更新：发现新版本 v{}（当前 v{}）", info.version, cur));
                        self.pending_auto_update = Some(info);
                    } else if crate::update::is_newer(&cur, &info.version) {
                        crate::diag::log(&format!(
                            "每日自动检查更新：GitHub 最新为 v{}，当前本地 v{}（本地版本更新，尚未发布）",
                            info.version, cur
                        ));
                    } else {
                        crate::diag::log(&format!("每日自动检查更新：已是最新版本（当前 v{}）", cur));
                    }
                }
                Err(e) => {
                    crate::diag::log(&format!("每日自动检查更新失败：{}", e));
                }
            }
        }
    }

    fn hide_to_tray(&mut self) {
        self.close_settings_window();
        unsafe {
            w32::ShowWindow(self.hwnd, w32::SW_HIDE);
        }
        self.update_polling_state();
        self.schedule_trim();
        if !self.tray_hint_shown {
            self.tray_hint_shown = true;
            self.tray_balloon(&t("程序已最小化到系统托盘，点击托盘图标可以重新打开窗口。"), false);
        }
    }

    fn schedule_trim(&mut self) {
        if !self.trim_timer_on {
            unsafe {
                w32::SetTimer(self.hwnd, TIMER_TRIM, 4000, None);
            }
            self.trim_timer_on = true;
        }
    }

    fn close_settings_window(&mut self) {
        let h = self.settings_hwnd;
        self.settings_hwnd = HWND(std::ptr::null_mut());
        if !h.0.is_null() && unsafe { w32::IsWindow(h) } != 0 {
            // 异步关闭：当前可能正持有 STATE 借用，不能同步 DestroyWindow（其 WM_DESTROY 会回调 mainwin）
            unsafe {
                w32::PostMessageW(h, w32::WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn close_game_window(&mut self) {
        let h = self.game_hwnd;
        self.game_hwnd = HWND(std::ptr::null_mut());
        if !h.0.is_null() && unsafe { w32::IsWindow(h) } != 0 {
            unsafe {
                w32::PostMessageW(h, w32::WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn dispose_tray(&mut self) {
        if let Some(mut tr) = self.tray.take() {
            tr.remove();
        }
    }

    fn exit_application(&mut self) {
        self.exiting = true;
        crate::quit_flag::set();
        self.unregister_hotkeys();
        self.stop_status_timer();
        if self.trim_timer_on {
            unsafe {
                w32::KillTimer(self.hwnd, TIMER_TRIM);
            }
            self.trim_timer_on = false;
        }
        if self.toast_timer_on {
            unsafe {
                w32::KillTimer(self.hwnd, TIMER_TOAST);
            }
            self.toast_timer_on = false;
        }
        self.dispose_tray();
        self.close_settings_window();
        self.close_game_window();
        elevation::notify_shutdown();
        // 不能在持有 STATE 借用时同步 DestroyWindow：投递 WM_CLOSE，由消息循环异步销毁
        unsafe {
            w32::PostMessageW(self.hwnd, w32::WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    // ---------------- 窗体事件 ----------------

    // 供外部（设置/游戏窗口等）调用的状态修改
    fn refresh_theme(&mut self) {
        self.theme = Theme::from_settings(&self.settings);
        self.ui.theme_is_acrylic = shell::apply_backdrop(self.hwnd, &self.theme);
        self.ui.reduce_motion = self.settings.reduce_motion;
    }
}

impl MainState {
    /// 绘制一帧，返回需要延迟执行（避免重入 RefCell 借用）的命令
    fn frame(&mut self) -> Vec<Cmd> {
        let mut cmds: Vec<Cmd> = Vec::new();
        let now = ui::now_ms();
        let live_search = ui::get_edit_text(self.search_edit);
        if live_search != self.search_query {
            self.search_query = live_search;
            self.drag_item = None;
            self.drag_active = false;
        }
        self.ui.begin_frame(None);
        self.ui.blocked = self.dialog_open;
        self.drag_ws_target = None;
        if !self.settings.workspace_mode {
            self.ws_drag_idx = None;
            self.ws_drag_moved = false;
        }
        let theme = self.theme.clone();
        let hwnd = self.hwnd;
        let w = self.ui.width;
        let h = self.ui.height;
        let maximized = unsafe { w32::IsZoomed(hwnd) != 0 };

        // 背景 + 主题光晕
        shell::draw_window_background(&mut self.ui, &theme);
        shell::draw_glow(&mut self.ui, &theme, w - 70.0, 30.0, 250.0, theme.glow1);
        shell::draw_glow(&mut self.ui, &theme, 20.0, h, 210.0, theme.glow2);

        let reduce = self.ui.reduce_motion;
        let (es, eo) = ui::entrance_scale_alpha(now, self.t0, reduce, &mut self.ui.animating);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);

        // 标题栏
        let title = self.app_title();
        let cap = shell::caption(&mut self.ui, hwnd, &title, true, maximized, theme::TEXT_SECONDARY);
        match cap {
            CapCmd::Close => cmds.push(Cmd::CloseWindow),
            CapCmd::Minimize => cmds.push(Cmd::Minimize),
            CapCmd::Maximize => cmds.push(Cmd::MaximizeToggle),
            CapCmd::None => {}
        }

        let root_x = 26.0;
        let root_w = (w - 52.0).max(100.0);
        let mut y = shell::CAPTION_H + 22.0;
        let bottom_limit = h - 16.0;

        // ===== 主窗口不使用入场位移动画 =====
        let mut slide = |delay: u64, offset: f32, ui: &mut Ui| -> f32 {
            let _ = (delay, offset, ui);
            0.0
        };

        // ===== 顶部标题栏 =====
        let header_h = 54.0;
        let logo = Rect::new(root_x, y, 48.0, 48.0);
        if let Some(bmp) = &self.logo_bmp {
            // 图标 PNG 仅保留少量透明留白，略微外扩让主体视觉尺寸与其他元素对齐
            let dst = Rect::new(logo.x - 1.5, logo.y - 1.5, 51.0, 51.0);
            self.ui.gfx.draw_bitmap(bmp, dst, 1.0);
        } else {
            self.ui.gfx.fill_linear_gradient(logo, 15.0, (logo.x, logo.y), (logo.right(), logo.bottom()), &[(0.0, theme.accent), (1.0, theme.logo_grad_end)]);
            self.ui.gfx.draw_glyph(logo, '\u{E7E8}', 22.0, theme::WHITE);
        }
        let tx = root_x + 48.0 + 14.0;
        // 右侧按钮：设置齿轮 38×38，再左边“＋ 添加应用”，再左边“软件介绍”
        let set_r = Rect::new(root_x + root_w - 38.0, y + (header_h - 38.0) / 2.0, 38.0, 38.0);
        let add_label = t("＋ 添加应用");
        let add_w = self.ui.text_w(&add_label, 13.0, 600) + 32.0;
        let add_r = Rect::new(set_r.x - 8.0 - add_w, y + (header_h - 38.0) / 2.0, add_w, 38.0);
        let about_label = t("软件介绍");
        let about_w = self.ui.text_w(&about_label, 13.0, 600) + 32.0;
        let about_r = Rect::new(add_r.x - 8.0 - about_w, y + (header_h - 38.0) / 2.0, about_w, 38.0);
        let tx_max = about_r.x - 12.0;
        let title_str = t("应用一键开关");
        self.ui.gfx.draw_text_in(Rect::new(tx, y + 1.0, (tx_max - tx).max(10.0), 32.0), &title_str, 24.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
        let subtitle = t("把常用软件放在一起，一键全部打开或关闭");
        self.ui.gfx.draw_text_in(Rect::new(tx, y + 33.0, (tx_max - tx).max(10.0), 19.0), &subtitle, 12.5, 400, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, true);
        {
            let tip_add = t("添加 .exe 程序或 .lnk 快捷方式（Ctrl+O）");
            let tip_about = t("了解应用一键开关的主要功能和使用方法");
            let tip_set = t("设置");
            let about_clicked = self.ui.button(&theme, ui::wid("btn_about_header"), about_r, &about_label, BtnKind::Info, BtnIcon::None, true, Some(&tip_about));
            let add_clicked = self.ui.button(&theme, ui::wid("btn_add_header"), add_r, &add_label, BtnKind::Secondary, BtnIcon::None, !self.busy, Some(&tip_add));
            let set_clicked = self.ui.button(&theme, ui::wid("btn_settings"), set_r, "", BtnKind::Secondary, BtnIcon::Glyph('\u{E713}'), !self.busy, Some(&tip_set));
            if about_clicked {
                cmds.push(Cmd::ShowAbout);
            }
            if add_clicked {
                cmds.push(Cmd::AddApps);
            }
            if set_clicked {
                cmds.push(Cmd::ShowSettings);
            }
        }
        y += header_h;

        // ===== 批量操作卡片 =====
        let dy = slide(30, 10.0, &mut self.ui);
        y += 18.0 + dy;
        let action_h = 84.0;
        let action_rect = Rect::new(root_x, y, root_w, action_h);
        self.ui.card(&theme, action_rect, 22.0);
        {
            let ix = action_rect.x + 16.0;
            let iy = action_rect.y + 15.0;
            let inner_w = action_rect.w - 32.0;
            let open_r = Rect::new(ix, iy, 182.0, 52.0);
            let close_r = Rect::new(ix + 182.0 + 10.0, iy, 182.0, 52.0);
            let tip_open = t("启动列表里所有尚未运行的应用");
            let tip_close = t("关闭列表里所有正在运行的应用");
            let lbl_open = t("一键打开全部");
            let lbl_close = t("一键关闭全部");
            let btn_open = self.ui.button(&theme, ui::wid("btn_open_all"), open_r, &lbl_open, BtnKind::Primary, BtnIcon::Play, !self.busy, Some(&tip_open));
            let btn_close = self.ui.button(&theme, ui::wid("btn_close_all"), close_r, &lbl_close, BtnKind::Danger, BtnIcon::Stop, !self.busy, Some(&tip_close));
            if btn_open {
                cmds.push(Cmd::OpenAll);
            }
            if btn_close {
                cmds.push(Cmd::CloseAll);
            }
            let total = self.items.len();
            let running = self.items.iter().filter(|i| i.is_running).count();
            let sum = if total == 0 {
                t("还没有添加应用")
            } else {
                tf("共 {0} 个应用  ·  运行中 {1} 个", &[total.to_string(), running.to_string()])
            };
            let tw = self.ui.text_w(&sum, 12.5, 400);
            let lh = self.ui.line_h(12.5, 400);
            let pw = tw + 24.0;
            let ph = lh + 16.0;
            let pill = Rect::new(ix + inner_w - pw, action_rect.cy() - ph / 2.0, pw, ph);
            self.ui.gfx.fill_round_rect(pill, 12.0, theme.subtle);
            self.ui.gfx.stroke_round_rect(pill, 12.0, theme.subtle_border, 1.0);
            self.ui.gfx.draw_text_in(pill, &sum, 12.5, 400, theme::TEXT_SECONDARY, HAlign::Center, VAlign::Center, false, true);
        }
        y += action_h + 14.0 - dy;

        // ===== 分组栏 =====
        if self.settings.workspace_mode {
            let bar = Rect::new(root_x, y, root_w, 50.0);
            self.ui.card(&theme, bar, 16.0);
            let iy = bar.y + 9.0;
            let label = t("分组");
            let lw = self.ui.text_w(&label, 12.5, 600);
            let lx = bar.x + 12.0 + 2.0;
            self.ui.gfx.draw_text_in(Rect::new(lx, iy, lw + 2.0, 30.0), &label, 12.5, 600, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, false);
            // 右侧操作按钮
            let lbl_new = t("＋ 新建");
            let lbl_ren = t("重命名");
            let lbl_del = t("删除");
            let nw = self.ui.text_w(&lbl_new, 11.5, 600) + 20.0;
            let rw = self.ui.text_w(&lbl_ren, 11.5, 600) + 20.0;
            let dw = self.ui.text_w(&lbl_del, 11.5, 600) + 20.0;
            let right_pad = bar.right() - 10.0;
            let del_r = Rect::new(right_pad - dw, iy, dw, 30.0);
            let ren_r = Rect::new(del_r.x - 6.0 - rw, iy, rw, 30.0);
            let new_r = Rect::new(ren_r.x - 6.0 - nw, iy, nw, 30.0);
            let tip_new = t("新建一个分组并切换过去");
            let tip_ren = t("给当前分组改名");
            let tip_del = t("删除当前分组（只删除列表，不会关闭或删除其中的软件）");
            // 用自绘按钮保持 11.5 号字体高度 30
            let draw_small_btn = |ui: &mut Ui, id: u64, r: Rect, label: &str, danger: bool, enabled: bool, tip: &str| -> bool {
                let hovered = enabled && ui.hover(r);
                if hovered {
                    ui.hover_id = Some(id);
                    ui.cursor = CursorKind::Hand;
                }
                if hovered && ui.press_fresh && ui.lbutton_down && ui.press_target.is_none() {
                    ui.press_target = Some(id);
                }
                let pressed = ui.press_target == Some(id) && ui.lbutton_down && hovered;
                let clicked = hovered && ui.release_pending && ui.press_target == Some(id);
                let s = ui.anim_to(id, if pressed && hovered { 0.96 } else if hovered { 1.03 } else { 1.0 }, 0.045);
                ui.gfx.push_scale_about(r.cx(), r.cy(), s);
                let op = if !enabled { 0.5 } else if pressed { 0.78 } else if hovered { 0.9 } else { 1.0 };
                let (bg, fg, bd) = if danger {
                    (theme::rgb(255, 241, 243), theme::rgb(220, 38, 38), theme::rgb(250, 205, 211))
                } else {
                    (theme::WHITE, theme::TEXT_PRIMARY, theme::rgb(217, 225, 236))
                };
                let bg = if op < 1.0 { theme::blend(bg, theme::WHITE, op) } else { bg };
                let fg = if op < 1.0 { theme::blend(fg, theme::WHITE, op) } else { fg };
                let bd = if op < 1.0 { theme::blend(bd, theme::WHITE, op) } else { bd };
                ui.gfx.fill_round_rect(r, 12.0, bg);
                ui.gfx.stroke_round_rect(r, 12.0, bd, 1.0);
                ui.gfx.draw_text_in(r, label, 11.5, 600, fg, HAlign::Center, VAlign::Center, false, false);
                ui.gfx.pop_transform();
                if hovered {
                    ui.tip(id, true, tip);
                }
                clicked
            };
            let mut ws_click: Option<usize> = None;
            {
                let tabs_x = lx + lw + 10.0;
                let tabs_w = (new_r.x - 8.0 - tabs_x).max(10.0);
                let tabs_area = Rect::new(tabs_x, iy - 1.0, tabs_w, 32.0);
                // 标签栏内部拖动排序：移动超过阈值后进入拖动状态
                if self.ws_drag_idx.is_some() && self.ui.lbutton_down && !self.ws_drag_moved {
                    if (self.ui.mouse.0 - self.ws_drag_origin_x).abs() >= 8.0 {
                        self.ws_drag_moved = true;
                    }
                }
                let tab_drag_active = self.ws_drag_moved && self.ws_drag_idx.is_some();
                let mut total_w = 0.0f32;
                let mut widths: Vec<f32> = Vec::new();
                for ws in &self.workspaces {
                    let tw = self.ui.text_w(&ws.name, 12.0, 600) + 26.0;
                    widths.push(tw);
                    total_w += tw + 6.0;
                }
                let sid = ui::wid("ws_scroll");
                let off = self.ui.begin_scroll(sid, tabs_area, total_w, tabs_tabw(tabs_w), true);
                let mut x = tabs_x - off;
                let mut tab_rects: Vec<Rect> = Vec::with_capacity(self.workspaces.len());
                let mut start_ws_drag: Option<(usize, f32)> = None;
                let mut drop_target: Option<usize> = None;
                let mut drop_hint: Option<String> = None;
                let dragging_app = self.drag_item.is_some() && self.drag_active;
                for (i, ws) in self.workspaces.iter().enumerate() {
                    let tw = widths[i];
                    let r = Rect::new(x, tabs_area.y, tw, 32.0);
                    tab_rects.push(r);
                    if r.right() > tabs_x - 2.0 && r.x < tabs_x + tabs_w + 2.0 {
                        let selected = self.active_ws == Some(i);
                        let hovered_tab = self.ui.hover(r);
                        if hovered_tab && start_ws_drag.is_none() && self.ws_drag_idx.is_none() && self.drag_item.is_none() && !self.busy && self.ui.press_fresh && self.ui.lbutton_down && self.ui.press_target.is_none() {
                            start_ws_drag = Some((i, self.ui.mouse.0));
                        }
                        let tip = tf("切换到分组“{0}”（{1} 个应用）", &[ws.name.clone(), ws.apps.len().to_string()]);
                        let tip_opt = if dragging_app || tab_drag_active { None } else { Some(tip.as_str()) };
                        if self.ui.tab_button(&theme, ui::wid(&format!("ws_tab_{}", i)), r, &ws.name, selected, !self.busy, tip_opt) {
                            if !tab_drag_active {
                                ws_click = Some(i);
                            }
                        }
                        if dragging_app && hovered_tab {
                            self.ui.cursor = CursorKind::SizeAll;
                            if self.active_ws != Some(i) {
                                self.ui.gfx.stroke_round_rect(r, 10.0, theme.accent, 1.8);
                                drop_target = Some(i);
                                drop_hint = Some(ws.name.clone());
                            }
                        }
                        if tab_drag_active && self.ws_drag_idx == Some(i) {
                            self.ui.cursor = CursorKind::SizeAll;
                            self.ui.gfx.stroke_round_rect(r, 10.0, theme.accent, 1.8);
                        }
                    }
                    x += tw + 6.0;
                }
                // 开始拖动分组标签
                if let Some((idx, ox)) = start_ws_drag {
                    if self.ws_drag_idx.is_none() {
                        self.ws_drag_idx = Some(idx);
                        self.ws_drag_origin_x = ox;
                        self.ws_drag_moved = false;
                    }
                }
                // 按鼠标位置重排分组顺序
                if self.ui.lbutton_down && self.ws_drag_idx.is_some() && self.ws_drag_moved && self.workspaces.len() > 1 && !tab_rects.is_empty() {
                    let di = self.ws_drag_idx.unwrap_or(0);
                    let mx = self.ui.mouse.0;
                    let mut target = 0usize;
                    let mut best = f32::INFINITY;
                    for (k, tr) in tab_rects.iter().enumerate() {
                        let d = (tr.cx() - mx).abs();
                        if d < best {
                            best = d;
                            target = k;
                        }
                    }
                    target = target.min(self.workspaces.len() - 1);
                    if target != di && di < self.workspaces.len() {
                        let active_id = self.settings.active_workspace_id.clone();
                        let moved = self.workspaces.remove(di);
                        self.workspaces.insert(target, moved);
                        if let Some(ai) = self.workspaces.iter().position(|w| w.id == active_id) {
                            self.active_ws = Some(ai);
                        }
                        self.ws_drag_idx = Some(target);
                    }
                }
                self.drag_ws_target = drop_target;
                self.ui.end_scroll(&theme, sid);
                // 应用拖动到分组标签上方时的提示气泡
                if let Some(name) = drop_hint {
                    let hint = tf("松开放入分组“{0}”", &[name]);
                    let hw_ = self.ui.text_w(&hint, 11.5, 600) + 22.0;
                    let hx = (self.ui.mouse.0 + 14.0).min((self.ui.width - hw_ - 4.0).max(4.0)).max(4.0);
                    let hy = (self.ui.mouse.1 + 18.0).min((self.ui.height - 30.0).max(4.0)).max(4.0);
                    let hr = Rect::new(hx, hy, hw_, 26.0);
                    self.ui.gfx.fill_round_rect(hr, 13.0, theme.accent);
                    self.ui.gfx.draw_text_in(hr, &hint, 11.5, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
                }
                // 松开后结束分组标签拖动
                if !self.ui.lbutton_down && self.ws_drag_idx.is_some() {
                    let moved = self.ws_drag_moved;
                    self.ws_drag_idx = None;
                    self.ws_drag_moved = false;
                    if moved {
                        ws_click = None;
                        self.save_settings();
                        self.show_toast(&t("已调整分组顺序"), false);
                    }
                }
            }
            if draw_small_btn(&mut self.ui, ui::wid("ws_new"), new_r, &lbl_new, false, !self.busy, &tip_new) {
                cmds.push(Cmd::NewWorkspace);
            }
            if draw_small_btn(&mut self.ui, ui::wid("ws_ren"), ren_r, &lbl_ren, false, !self.busy && self.active_ws.is_some(), &tip_ren) {
                cmds.push(Cmd::RenameWorkspace);
            }
            if draw_small_btn(&mut self.ui, ui::wid("ws_del"), del_r, &lbl_del, true, !self.busy && self.workspaces.len() > 1, &tip_del) {
                cmds.push(Cmd::DeleteWorkspace);
            }
            if let Some(i) = ws_click {
                cmds.push(Cmd::SwitchWorkspace(i));
            }
            y += 50.0 + 12.0;
        }

        // ===== 列表标题 =====
        let dy2 = slide(65, 9.0, &mut self.ui);
        y += 3.0 + dy2;
        let section = Rect::new(root_x + 2.0, y, root_w - 4.0, 30.0);
        {
            let h_lbl = t("我的应用");
            let hw = self.ui.text_w(&h_lbl, 17.0, 700);
            self.ui.gfx.draw_text_in(Rect::new(section.x, section.y, hw + 2.0, 30.0), &h_lbl, 17.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let count_s = self.items.len().to_string();
            let cw = self.ui.text_w(&count_s, 11.5, 600) + 16.0;
            let ch = self.ui.line_h(11.5, 600) + 4.0;
            let badge = Rect::new(section.x + hw + 8.0, section.cy() - ch / 2.0, cw, ch);
            self.ui.gfx.fill_round_rect(badge, 9.0, theme.accent_soft);
            self.ui.gfx.draw_text_in(badge, &count_s, 11.5, 600, theme.accent, HAlign::Center, VAlign::Center, false, false);
            // 右侧开关组
            let mut rx = section.right() + 8.0;
            let g_lbl = t("管理游戏");
            let gw = self.ui.text_w(&g_lbl, 12.0, 600) + 20.0;
            rx -= gw;
            let game_btn = Rect::new(rx, section.cy() - 15.0, gw, 30.0);
            let gm_lbl = t("游戏模式");
            let gmw = self.ui.text_w(&gm_lbl, 12.5, 600) + 68.0;
            rx -= 10.0 + gmw;
            let gm_rect = Rect::new(rx, section.cy() - 17.0, gmw, 34.0);
            let wm_lbl = t("分组模式");
            let wmw = self.ui.text_w(&wm_lbl, 12.5, 600) + 68.0;
            rx -= 2.0 + wmw;
            let wm_rect = Rect::new(rx, section.cy() - 17.0, wmw, 34.0);
            let tip_wm = t("开启后可以把软件分成多个“分组”（例如办公、游戏、影音），点上方分组标签即可切换；一键打开、一键关闭和每个应用里的“启动/关闭”只作用于当前分组。关闭后恢复成只有一份应用列表");
            let tip_gm = t("开启后，先点右边“管理游戏”添加要检测的游戏；约每 1.5 秒检测一次，任一已添加游戏启动时自动关闭当前列表里正在运行的应用（不弹强制关闭确认），所有已添加游戏全部退出后再重新打开这批应用。原本没运行的应用不会被打开，恢复时遵循各应用的“隐藏启动”设置；关闭本开关会立即重新打开之前被它关闭的应用");
            let tip_play = t("打开“管理游戏”窗口：选择游戏文件夹、扫描并勾选要检测的游戏");
            if let Some(v) = self.ui.switch(&theme, ui::wid("sw_ws_mode"), wm_rect, &wm_lbl, self.settings.workspace_mode, SwitchKind::Main, !self.busy, Some(&tip_wm)) {
                cmds.push(Cmd::ToggleWorkspaceMode(v));
            }
            if let Some(v) = self.ui.switch(&theme, ui::wid("sw_game_mode"), gm_rect, &gm_lbl, self.settings.game_mode, SwitchKind::Main, !self.busy, Some(&tip_gm)) {
                cmds.push(Cmd::ToggleGameMode(v));
            }
            // “管理游戏”按钮（12 号字）
            let hovered = !self.busy && self.ui.hover(game_btn);
            if hovered {
                self.ui.hover_id = Some(ui::wid("btn_game_list"));
                self.ui.cursor = CursorKind::Hand;
            }
            let gid = ui::wid("btn_game_list");
            if hovered && self.ui.press_fresh && self.ui.lbutton_down && self.ui.press_target.is_none() {
                self.ui.press_target = Some(gid);
            }
            let gclick = hovered && self.ui.release_pending && self.ui.press_target == Some(gid);
            self.ui.gfx.fill_round_rect(game_btn, 12.0, theme::WHITE);
            self.ui.gfx.stroke_round_rect(game_btn, 12.0, theme::rgb(217, 225, 236), 1.0);
            self.ui.gfx.draw_text_in(game_btn, &g_lbl, 12.0, 600, theme::TEXT_PRIMARY, HAlign::Center, VAlign::Center, false, false);
            if hovered {
                self.ui.tip(gid, true, &tip_play);
            }
            if gclick {
                cmds.push(Cmd::ShowGame);
            }
        }
        y += 30.0 + 11.0 - dy2;

        // ===== 搜索与筛选栏 =====
        if !self.items.is_empty() {
            let bar_r = Rect::new(section.x, y, section.w, 36.0);
            let filter_defs: [(RunFilter, String); 3] = [
                (RunFilter::All, t("全部")),
                (RunFilter::Running, t("运行中")),
                (RunFilter::Stopped, t("未运行")),
            ];
            let fw: Vec<f32> = filter_defs.iter().map(|(_, s)| self.ui.text_w(s, 12.0, 600) + 26.0).collect();
            let total_fw: f32 = fw.iter().sum::<f32>() + 6.0 * (filter_defs.len() as f32 - 1.0);
            let filter_x = bar_r.right() - total_fw;
            let avail = (filter_x - 10.0 - bar_r.x).max(120.0);
            let search_w = avail.min(320.0);
            let sbox = Rect::new(bar_r.x, bar_r.y, search_w, 36.0);
            self.search_rect = sbox;
            // 与游戏窗口一致：不透明底色由 D2D 自绘，原生 EDIT 缩成 1×1 仅负责接收键盘与输入法
            self.ui.gfx.fill_round_rect(sbox, 11.0, theme::rgb(248, 250, 252));
            let focused = ui::edit_has_focus(self.search_edit);
            let border_col = if focused { theme.accent } else { theme.card_border };
            self.ui.gfx.stroke_round_rect(sbox, 11.0, border_col, if focused { 1.5 } else { 1.0 });
            let tr = Rect::new(sbox.x + 12.0, sbox.y, sbox.w - 24.0, sbox.h);
            if self.search_query.is_empty() {
                let ph = t("搜索应用（名称或路径）...");
                self.ui.gfx.draw_text_in(tr, &ph, 12.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
            } else {
                self.ui.gfx.draw_text_in(tr, &self.search_query, 12.5, 400, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
            }
            if focused {
                self.ui.animating = true;
                if (now / 530) % 2 == 0 {
                    let idx = ui::edit_caret_index(self.search_edit);
                    let prefix: String = String::from_utf16_lossy(&self.search_query.encode_utf16().take(idx).collect::<Vec<u16>>());
                    let pw = self.ui.text_w(&prefix, 12.5, 400);
                    let cx = (sbox.x + 12.0 + pw).min(sbox.right() - 12.0);
                    let lh = self.ui.line_h(12.5, 400);
                    let cy = sbox.cy() - lh / 2.0;
                    self.ui.gfx.fill_rect(Rect::new(cx, cy, 1.4, lh), theme::TEXT_PRIMARY);
                }
            }
            ui::position_edit(self.search_edit, Rect::new(sbox.x + 10.0, sbox.y + 8.0, 1.0, 1.0), self.ui.scale);
            if self.ui.hover(sbox) {
                let sid = ui::wid("main_search_tip");
                let tip = t("输入关键字搜索应用名称或路径，按 Esc 清空；按 Ctrl+F 可快速聚焦搜索框");
                self.ui.tip(sid, true, &tip);
            }
            let mut fx = filter_x;
            let filter_tip = t("按运行状态筛选列表");
            for (idx, (rf, label)) in filter_defs.iter().enumerate() {
                let r = Rect::new(fx, bar_r.y, fw[idx], 36.0);
                let sid = ui::wid(&format!("main_filter_{}", idx));
                let selected = self.run_filter == *rf;
                let tip_opt = if selected { None } else { Some(filter_tip.as_str()) };
                if self.ui.tab_button(&theme, sid, r, label, selected, true, tip_opt) {
                    if self.run_filter != *rf {
                        self.run_filter = *rf;
                        self.drag_item = None;
                        self.drag_active = false;
                        self.ui.scroll_to_top(ui::wid("list_scroll"));
                    }
                }
                fx += fw[idx] + 6.0;
            }
            y += 36.0 + 10.0;
        } else {
            self.search_rect = Rect::new(0.0, 0.0, 0.0, 0.0);
        }

        // ===== 内容区 =====
        let query_lower = self.search_query.trim().to_lowercase();
        let filtering = !query_lower.is_empty() || self.run_filter != RunFilter::All;
        let visible_idxs: Vec<usize> = if self.items.is_empty() {
            Vec::new()
        } else {
            self.items
                .iter()
                .enumerate()
                .filter(|(_, it)| {
                    let status_ok = match self.run_filter {
                        RunFilter::All => true,
                        RunFilter::Running => it.is_running,
                        RunFilter::Stopped => !it.is_running,
                    };
                    if !status_ok {
                        return false;
                    }
                    if query_lower.is_empty() {
                        true
                    } else {
                        it.entry.name.to_lowercase().contains(&query_lower)
                            || it.entry.executable_path.to_lowercase().contains(&query_lower)
                    }
                })
                .map(|(i, _)| i)
                .collect()
        };
        let footer_h = 18.0;
        let footer_y = bottom_limit - footer_h;
        let content = Rect::new(root_x, y, root_w, (footer_y - 11.0 - y).max(20.0));
        let dy3 = slide(95, 10.0, &mut self.ui);

        if self.items.is_empty() {
            let panel = Rect::new(content.x, content.y, content.w - 4.0, content.h);
            self.ui.card(&theme, panel, 22.0);
            let (et, es) = self.empty_labels();
            let tw = self.ui.text_w(&et, 17.0, 600);
            let th = self.ui.line_h(17.0, 600);
            let sub_max = (panel.w - 80.0).max(60.0);
            let (sw, sh) = self.ui.wrapped_size(&es, 12.5, 400, sub_max);
            let total = 66.0 + 16.0 + th + 7.0 + sh + 20.0 + 40.0;
            let cx = panel.cx();
            let top = panel.cy() - total / 2.0;
            self.ui.gfx.fill_circle(cx, top + 33.0, 33.0, theme.accent_soft);
            self.ui.gfx.draw_glyph(Rect::new(cx - 33.0, top, 66.0, 66.0), '\u{E710}', 24.0, theme.accent);
            let mut ty = top + 66.0 + 16.0;
            self.ui.gfx.draw_text_in(Rect::new(cx - 200.0, ty, 400.0, th + 2.0), &et, 17.0, 600, theme::TEXT_PRIMARY, HAlign::Center, VAlign::Center, false, false);
            ty += th + 7.0;
            let sw2 = sw.min(panel.w - 60.0).max(60.0);
            self.ui.gfx.draw_text_in(Rect::new(cx - sw2 / 2.0, ty, sw2, sh + 2.0), &es, 12.5, 400, theme::TEXT_SLATE, HAlign::Center, VAlign::Top, true, false);
            ty += sh + 20.0;
            let lx = cx - 69.0;
            let lbl = t("＋ 添加应用");
            let btn = self.ui.button(&theme, ui::wid("btn_add_empty"), Rect::new(lx, ty, 138.0, 40.0), &lbl, BtnKind::PrimarySmall, BtnIcon::None, !self.busy, None);
            if btn {
                cmds.push(Cmd::AddApps);
            }
        } else if visible_idxs.is_empty() {
            let panel = Rect::new(content.x, content.y, content.w - 4.0, content.h);
            self.ui.card(&theme, panel, 22.0);
            let et = t("没有找到匹配的应用");
            let es = t("试试更换关键词，或把状态筛选切换为“全部”");
            let tw = self.ui.text_w(&et, 17.0, 600);
            let _ = tw;
            let th = self.ui.line_h(17.0, 600);
            let sub_max = (panel.w - 80.0).max(60.0);
            let (sw, sh) = self.ui.wrapped_size(&es, 12.5, 400, sub_max);
            let total_h = 58.0 + 14.0 + th + 7.0 + sh + 20.0 + 40.0;
            let cx = panel.cx();
            let top = panel.cy() - total_h / 2.0;
            self.ui.gfx.fill_circle(cx, top + 29.0, 29.0, theme.accent_soft);
            self.ui.gfx.draw_glyph(Rect::new(cx - 29.0, top, 58.0, 58.0), '\u{E721}', 21.0, theme.accent);
            let mut ty = top + 58.0 + 14.0;
            self.ui.gfx.draw_text_in(Rect::new(cx - 200.0, ty, 400.0, th + 2.0), &et, 17.0, 600, theme::TEXT_PRIMARY, HAlign::Center, VAlign::Center, false, false);
            ty += th + 7.0;
            let sw2 = sw.min(panel.w - 60.0).max(60.0);
            self.ui.gfx.draw_text_in(Rect::new(cx - sw2 / 2.0, ty, sw2, sh + 2.0), &es, 12.5, 400, theme::TEXT_SLATE, HAlign::Center, VAlign::Top, true, false);
            ty += sh + 20.0;
            let clear_lbl = t("清空搜索和筛选");
            let bw = self.ui.text_w(&clear_lbl, 13.0, 600) + 36.0;
            let btn = self.ui.button(&theme, ui::wid("btn_clear_filter"), Rect::new(cx - bw / 2.0, ty, bw, 40.0), &clear_lbl, BtnKind::PrimarySmall, BtnIcon::None, true, None);
            if btn {
                self.search_query.clear();
                ui::set_edit_text(self.search_edit, "");
                self.run_filter = RunFilter::All;
                self.ui.scroll_to_top(ui::wid("list_scroll"));
                shell::invalidate(hwnd);
            }
        } else {
            let list_id = ui::wid("list_scroll");
            let n = visible_idxs.len();
            let row_h = 78.0;
            let content_h = n as f32 * row_h;
            // 滚动区域比卡片列向右多出 14px：滚动条停靠在窗口右侧留白里，不再压在卡片与“关闭/删除”按钮上
            let scroll_area = Rect::new(content.x, content.y, content.w + 14.0, content.h);
            let off = self.ui.begin_scroll(list_id, scroll_area, content_h, content.h, false);
            let mouse_in_list = content.contains(self.ui.mouse.0, self.ui.mouse.1);
            let prev_blocked = self.ui.blocked;
            if !mouse_in_list {
                self.ui.blocked = true;
            }
            // 拖动状态更新：搜索/筛选时顺序被打乱，暂不支持拖动排序
            if !filtering {
                self.update_drag(content, off, row_h, mouse_in_list);
            } else {
                self.drag_item = None;
                self.drag_active = false;
            }
            let mut acts: Vec<(usize, ItemAct)> = Vec::new();
            for (vis_pos, &i) in visible_idxs.iter().enumerate() {
                let row_y = content.y + vis_pos as f32 * row_h - off;
                let card = Rect::new(content.x, row_y, (content.w - 4.0).max(50.0), 68.0);
                if card.bottom() < content.y - 1.0 || card.y > content.bottom() + 1.0 {
                    continue;
                }
                let entry = self.items[i].entry.clone();
                let is_running = self.items[i].is_running;
                let dragging = self.drag_item == Some(i) && self.drag_active;
                let card_hover = self.ui.hover(card);
                // 卡片底
                if dragging {
                    self.ui.card(&theme, card, 16.0);
                    self.ui.gfx.stroke_round_rect(card, 16.0, theme.accent, 1.0);
                } else {
                    self.ui.gfx.fill_round_rect(card, 16.0, theme.card);
                    self.ui.gfx.stroke_round_rect(card, 16.0, if card_hover { theme.accent_soft_border } else { theme.card_border }, 1.0);
                }

                // 拖动把手
                let handle = Rect::new(card.x + 8.0, card.cy() - 21.0, 18.0, 42.0);
                let h_hover = self.ui.hover(handle);
                let hid = ui::wid(&format!("item_handle_{}", i));
                if h_hover && !filtering {
                    self.ui.gfx.fill_round_rect(handle, 9.0, theme.accent_soft);
                    self.ui.hover_id = Some(hid);
                    self.ui.cursor = CursorKind::SizeAll;
                }
                let dot = theme::with_a(theme.accent, 128);
                for col in 0..2 {
                    let dx = handle.cx() + if col == 0 { -2.75 } else { 2.75 };
                    for rowk in 0..3 {
                        let dy = handle.cy() + (rowk as f32 - 1.0) * 5.5;
                        self.ui.gfx.fill_circle(dx, dy, 1.5, dot);
                    }
                }
                if h_hover && !filtering && self.ui.press_fresh && self.ui.lbutton_down && self.drag_item.is_none() && self.ui.press_target.is_none() && !self.busy {
                    self.ui.press_target = Some(hid);
                    self.drag_item = Some(i);
                    self.drag_active = false;
                    self.drag_moved = false;
                    self.drag_start_y = self.ui.mouse.1 - content.y + off;
                }
                if h_hover {
                    let tip = if filtering {
                        t("清空搜索或筛选后可按住拖动调整顺序")
                    } else if self.settings.workspace_mode {
                        t("按住拖动调整顺序；拖到上方的分组标签即可移动过去")
                    } else {
                        t("按住拖动调整顺序")
                    };
                    self.ui.tip(hid, true, &tip);
                }

                // 图标
                let icon_r = Rect::new(card.x + 8.0 + 20.0, card.cy() - 21.0, 42.0, 42.0);
                self.ensure_icon(&entry);
                let key = entry.executable_path.to_lowercase();
                let mut drew_icon = false;
                if let Some(Some(bmp)) = self.icon_cache.get(&key) {
                    let dst = Rect::new(icon_r.x + 2.0, icon_r.y + 2.0, 38.0, 38.0);
                    self.ui.gfx.draw_bitmap(bmp, dst, if dragging { 0.72 } else { 1.0 });
                    drew_icon = true;
                }
                if !drew_icon {
                    let n = if entry.name.trim().is_empty() { "A".to_string() } else { entry.name.trim().to_string() };
                    let initial: String = n.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "A".to_string());
                    let mut hash: i32 = 0;
                    for ch in n.encode_utf16() {
                        hash = (hash.wrapping_mul(31).wrapping_add(ch as i32)) & 0x7FFF_FFFF;
                    }
                    let col = TILE_COLORS[(hash as usize) % TILE_COLORS.len()];
                    self.ui.gfx.fill_round_rect(icon_r, 12.0, col);
                    self.ui.gfx.draw_text_in(icon_r, &initial, 17.0, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
                }

                // 名称 + 状态（先量出右侧控件宽度，避免名称与控件重叠）
                let close_lbl = t("关闭");
                let start_lbl = t("启动");
                let tray_lbl = t("启动到托盘");
                let silent_lbl = t("隐藏启动");
                let auto_lbl = t("自动拉起");
                let close_w = (self.ui.text_w(&close_lbl, 12.0, 600) + 20.0).max(58.0);
                let start_w = (self.ui.text_w(&start_lbl, 12.0, 600) + 20.0).max(58.0);
                let tray_w = 12.0 + self.ui.text_w(&tray_lbl, 11.5, 600) + 6.0 + 32.0;
                let silent_w = 12.0 + self.ui.text_w(&silent_lbl, 11.5, 600) + 6.0 + 32.0;
                let auto_w = 12.0 + self.ui.text_w(&auto_lbl, 11.5, 600) + 6.0 + 32.0;
                let controls_w = auto_w + 4.0 + silent_w + 4.0 + tray_w + 8.0 + start_w + 8.0 + close_w + 4.0 + 32.0 + 12.0;
                let name_x = card.x + 8.0 + 20.0 + 42.0 + 12.0;
                let name_w = (card.right() - controls_w - 12.0 - name_x).max(60.0);
                let missing = entry.executable_path.is_empty() || !util::file_exists(&entry.executable_path);
                let name_rect = Rect::new(name_x, card.cy() - 22.0, name_w, 22.0);
                self.ui.gfx.draw_text_in(name_rect, &entry.name, 15.0, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
                // 状态徽标
                let (st_text, st_bg, st_dot, st_fg) = if is_running {
                    (t("运行中"), theme::rgb(220, 252, 231), theme::rgb(34, 197, 94), theme::rgb(21, 128, 61))
                } else if missing {
                    (t("文件缺失"), theme::rgb(254, 243, 199), theme::rgb(245, 158, 11), theme::rgb(180, 83, 9))
                } else {
                    (t("未运行"), theme::rgb(241, 245, 249), theme::rgb(148, 163, 184), theme::rgb(100, 116, 139))
                };
                let stw = self.ui.text_w(&st_text, 11.0, 400);
                let lh11 = self.ui.line_h(11.0, 400);
                let bw = 8.0 + 6.0 + 5.0 + stw + 8.0;
                let bh = lh11 + 4.0;
                let badge = Rect::new(name_x, card.cy() + 3.0, bw, bh);
                self.ui.gfx.fill_round_rect(badge, 10.0, st_bg);
                self.ui.gfx.fill_circle(badge.x + 8.0 + 3.0, badge.cy(), 3.0, st_dot);
                self.ui.gfx.draw_text_in(Rect::new(badge.x + 8.0 + 6.0 + 5.0, badge.y, stw + 2.0, bh), &st_text, 11.0, 400, st_fg, HAlign::Left, VAlign::Center, false, false);
                // 副标题
                let path_text = if entry.executable_path.is_empty() { t("未知路径") } else { entry.executable_path.clone() };
                let sub = if missing && !entry.executable_path.is_empty() {
                    format!("{}{}", t("找不到程序文件 · "), path_text)
                } else {
                    path_text.clone()
                };
                let sub_x = badge.right() + 8.0;
                let sub_r = Rect::new(sub_x, badge.y, (name_x + name_w - sub_x).max(10.0), bh);
                self.ui.gfx.draw_text_in(sub_r, &sub, 11.5, 400, theme::rgb(124, 136, 155), HAlign::Left, VAlign::Center, false, true);
                if self.ui.hover(sub_r) && !dragging {
                    let mut tip = format!("{}{}", t("程序："), path_text);
                    if !entry.arguments.is_empty() {
                        tip.push('\n');
                        tip.push_str(&format!("{}{}", t("参数："), entry.arguments));
                    }
                    if !entry.shortcut_path.is_empty() {
                        tip.push('\n');
                        tip.push_str(&format!("{}{}", t("快捷方式："), entry.shortcut_path));
                    }
                    let sid = ui::wid(&format!("item_tip_{}", i));
                    self.ui.tip(sid, true, &tip);
                }

                // 右侧控件（从右往左排，宽度已在前面量好）
                let cy = card.cy();
                let mut rx = card.right() - 12.0;
                let rm_r = Rect::new(rx - 32.0, cy - 16.0, 32.0, 32.0);
                rx = rm_r.x - 4.0;
                let item_close_r = Rect::new(rx - close_w, cy - 16.0, close_w, 32.0);
                rx = item_close_r.x - 8.0;
                let item_start_r = Rect::new(rx - start_w, cy - 16.0, start_w, 32.0);
                rx = item_start_r.x - 8.0;
                let tray_r = Rect::new(rx - tray_w, cy - 14.0, tray_w, 28.0);
                rx = tray_r.x - 4.0;
                let silent_r = Rect::new(rx - silent_w, cy - 14.0, silent_w, 28.0);
                rx = silent_r.x - 4.0;
                let auto_r = Rect::new(rx - auto_w, cy - 14.0, auto_w, 28.0);
                let tip_auto = t("开启后，这个应用在运行中意外退出时会被自动重新拉起；通过本软件点“关闭”不会触发重启。");

                let tip_silent = t("开启后，启动这个应用时不显示它的主窗口，直接在后台运行");
                let tip_tray = t("仅在开启“隐藏启动”时生效：启动时让程序自己退到右下角系统托盘并显示托盘图标。适用于关闭按钮会最小化到托盘的程序（例如 BandiCamera）；普通程序不要开启，否则可能被直接关闭。");
                let tip_start = t("启动这个应用");
                let tip_close = t("关闭这个应用");
                let tip_remove = t("从列表移除（不会删除软件）");
                if let Some(v) = self.ui.switch(&theme, ui::wid(&format!("sw_auto_{}", entry.id)), auto_r, &auto_lbl, entry.auto_restart, SwitchKind::Item, !self.busy, Some(&tip_auto)) {
                    acts.push((i, ItemAct::Auto(v)));
                }
                if let Some(v) = self.ui.switch(&theme, ui::wid(&format!("sw_silent_{}", entry.id)), silent_r, &silent_lbl, entry.silent_launch, SwitchKind::Item, !self.busy, Some(&tip_silent)) {
                    acts.push((i, ItemAct::Silent(v)));
                }
                if let Some(v) = self.ui.switch(&theme, ui::wid(&format!("sw_tray_{}", entry.id)), tray_r, &tray_lbl, entry.tray_on_silent, SwitchKind::Item, !self.busy && entry.silent_launch, Some(&tip_tray)) {
                    acts.push((i, ItemAct::Tray(v)));
                }
                if self.ui.button(&theme, ui::wid(&format!("btn_start_{}", entry.id)), item_start_r, &start_lbl, BtnKind::SmallStart, BtnIcon::None, !self.busy, Some(&tip_start)) {
                    acts.push((i, ItemAct::Start));
                }
                if self.ui.button(&theme, ui::wid(&format!("btn_close_{}", entry.id)), item_close_r, &close_lbl, BtnKind::SmallClose, BtnIcon::None, !self.busy, Some(&tip_close)) {
                    acts.push((i, ItemAct::Close));
                }
                if self.ui.button(&theme, ui::wid(&format!("btn_remove_{}", entry.id)), rm_r, "×", BtnKind::Icon, BtnIcon::None, !self.busy, Some(&tip_remove)) {
                    acts.push((i, ItemAct::Remove));
                }
                // 卡片空白区域也可以按住拖动排序（控件会先占用 press_target，不会误触）
                if card_hover && !filtering && self.drag_item.is_none() && !self.busy && self.ui.press_fresh && self.ui.lbutton_down && self.ui.press_target.is_none() {
                    let hid = ui::wid(&format!("item_handle_{}", i));
                    self.ui.press_target = Some(hid);
                    self.drag_item = Some(i);
                    self.drag_active = false;
                    self.drag_moved = false;
                    self.drag_start_y = self.ui.mouse.1 - content.y + off;
                    self.ui.cursor = CursorKind::SizeAll;
                }
            }
            self.ui.blocked = prev_blocked;
            // 松手结束拖动
            if self.drag_item.is_some() && !self.ui.lbutton_down {
                self.end_drag(true);
            }
            self.ui.end_scroll(&theme, list_id);
            for (idx, act) in acts {
                if let Some(d) = self.drag_item {
                    if d == idx {
                        self.drag_item = None;
                        self.drag_active = false;
                    }
                }
                match act {
                    ItemAct::Silent(v) => {
                        if idx < self.items.len() && !self.busy {
                            self.items[idx].entry.silent_launch = v;
                            if !v {
                                self.items[idx].entry.tray_on_silent = false;
                            }
                            let name = self.items[idx].entry.name.clone();
                            self.save_items();
                            let msg = if v {
                                tf("已开启“{0}”的隐藏启动：启动时不显示它的主窗口，直接在后台运行。需要右下角托盘图标时可再开启“启动到托盘”。", &[name])
                            } else {
                                tf("已关闭“{0}”的隐藏启动：启动时会正常显示窗口。", &[name])
                            };
                            self.show_toast(&msg, false);
                        }
                    }
                    ItemAct::Tray(v) => {
                        if idx < self.items.len() && !self.busy {
                            self.items[idx].entry.tray_on_silent = v;
                            let name = self.items[idx].entry.name.clone();
                            self.save_items();
                            let msg = if v {
                                tf("已开启“{0}”的启动到托盘：隐藏启动时会让它退到系统托盘并显示右下角图标。", &[name])
                            } else {
                                tf("已关闭“{0}”的启动到托盘：隐藏启动时只把它的窗口藏起来。", &[name])
                            };
                            self.show_toast(&msg, false);
                        }
                    }
                    ItemAct::Auto(v) => {
                        if idx < self.items.len() && !self.busy {
                            self.items[idx].entry.auto_restart = v;
                            let name = self.items[idx].entry.name.clone();
                            self.save_items();
                            self.manual_closed.clear();
                            self.restarting_ids.clear();
                            let key = restart_key(&self.items[idx].entry);
                            self.restart_attempts.remove(&key);
                            self.restart_paused.retain(|x| x != &key);
                            self.update_polling_state();
                            let msg = if v {
                                tf("已开启“{0}”的自动拉起：运行中意外退出会自动重新启动", &[name])
                            } else {
                                tf("已关闭“{0}”的自动拉起", &[name])
                            };
                            self.show_toast(&msg, false);
                        }
                    }
                    ItemAct::Start => {
                        if idx < self.items.len() {
                            let it = self.items[idx].clone();
                            self.start_items(vec![it], true);
                        }
                    }
                    ItemAct::Close => {
                        if idx < self.items.len() {
                            let it = self.items[idx].clone();
                            self.close_items(vec![it], true, true);
                        }
                    }
                    ItemAct::Remove => {
                        if idx < self.items.len() {
                            self.remove_item(idx);
                        }
                    }
                }
            }
        }
        let _ = dy3;

        // ===== 底部说明 =====
        let dy4 = slide(125, 8.0, &mut self.ui);
        let fy = footer_y + dy4;
        {
            let left = t("支持拖入 .exe / .lnk · 配置保存在本机，不会卸载或删除任何软件");
            let right = t("关闭时先尝试正常退出，2.5 秒未退出将强制结束");
            let rw = self.ui.text_w(&right, 11.5, 400);
            self.ui.gfx.draw_text_in(Rect::new(section.right() - rw - 2.0, fy, rw + 2.0, 18.0), &right, 11.5, 400, theme::TEXT_TERTIARY, HAlign::Right, VAlign::Center, false, true);
            let lmax = (section.w - rw - 18.0).max(40.0);
            self.ui.gfx.draw_text_in(Rect::new(section.x, fy, lmax, 18.0), &left, 11.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
        }

        // ===== Toast =====
        self.draw_toast(now);

        // ===== 提示条 & 帧结束 =====
        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(hwnd, animating, &mut self.anim_on);
        cmds
    }

    fn empty_labels(&self) -> (String, String) {
        if self.settings.workspace_mode {
            if let Some(w) = self.active_ws_ref() {
                return (t("这个分组还没有应用"), tf("当前分组：“{0}”，添加你常用的软件，之后就能一键全部打开或关闭", &[w.name.clone()]));
            }
        }
        (t("还没有添加应用"), t("添加你常用的软件，之后就能一键全部打开或关闭"))
    }

    fn update_drag(&mut self, content: Rect, off: f32, row_h: f32, mouse_in_list: bool) {
        let Some(cur) = self.drag_item else { return };
        if !self.ui.lbutton_down {
            return;
        }
        if cur >= self.items.len() {
            self.drag_item = None;
            return;
        }
        let y_content = self.ui.mouse.1 - content.y + off;
        if !self.drag_active {
            if (y_content - self.drag_start_y).abs() < 4.0 {
                return;
            }
            self.drag_active = true;
            self.ui.cursor = CursorKind::SizeAll;
        } else {
            self.ui.cursor = CursorKind::SizeAll;
        }
        let _ = mouse_in_list;
        // 拖到上方分组标签/标题区域时不参与列表内重排，也不触发列表边缘自动滚动
        let in_band = self.ui.mouse.1 >= content.y - 4.0 && self.ui.mouse.1 <= content.bottom() + 4.0;
        if !in_band {
            return;
        }
        // 靠近上下边缘自动滚动
        let viewport_y = self.ui.mouse.1 - content.y;
        if viewport_y < 26.0 {
            self.ui.scroll_by(ui::wid("list_scroll"), -18.0);
        } else if viewport_y > content.h - 26.0 {
            self.ui.scroll_by(ui::wid("list_scroll"), 18.0);
        }
        let count = self.items.len();
        if count < 2 {
            return;
        }
        let off2 = self.ui.scroll_offset(ui::wid("list_scroll"));
        let yc = self.ui.mouse.1 - content.y + off2;
        let mut target = 0usize;
        for i in 0..count {
            let center = i as f32 * row_h + 34.0;
            if yc > center {
                target = i + 1;
            }
        }
        let target = target.min(count - 1);
        if target != cur {
            let it = self.items.remove(cur);
            self.items.insert(target, it);
            self.drag_item = Some(target);
            self.drag_moved = true;
        }
    }

    fn end_drag(&mut self, commit: bool) {
        let was_active = self.drag_active;
        let drag_idx = self.drag_item;
        let drop_ws = if was_active { self.drag_ws_target } else { None };
        self.drag_item = None;
        self.drag_active = false;
        self.drag_moved = false;
        self.drag_ws_target = None;
        if !was_active || !commit {
            return;
        }
        // 拖到另一个分组标签上：把应用移动到目标分组
        if let Some(t) = drop_ws {
            if t < self.workspaces.len() && Some(t) != self.active_ws {
                if let Some(idx) = drag_idx {
                    if idx < self.items.len() {
                        let moved_item = self.items.remove(idx);
                        let app_name = moved_item.entry.name.clone();
                        let ws_name = self.workspaces[t].name.clone();
                        let key = moved_item.entry.executable_path.trim_end_matches('\\').to_lowercase();
                        let duplicate = self.workspaces[t].apps.iter().any(|a| {
                            a.executable_path.trim_end_matches('\\').to_lowercase() == key
                        });
                        if !duplicate {
                            self.workspaces[t].apps.push(moved_item.entry);
                        }
                        self.save_config_state("保存配置失败：");
                        self.prev_running.clear();
                        self.request_refresh();
                        if duplicate {
                            let msg = tf("分组“{1}”里已有“{0}”，已从当前分组移除", &[app_name, ws_name]);
                            self.show_toast(&msg, false);
                        } else {
                            let msg = tf("已将“{0}”移动到分组“{1}”", &[app_name, ws_name]);
                            self.show_toast(&msg, false);
                        }
                        return;
                    }
                }
            }
        }
        // 列表顺序变化后清空上一次运行快照，避免按旧位置比较触发误判自动拉起
        self.prev_running.clear();
        self.save_settings();
        self.show_toast(&t("已调整应用顺序"), false);
    }

    fn draw_toast(&mut self, now: u64) {
        let Some(toast) = self.toast.clone() else { return };
        let w = self.ui.width;
        let h = self.ui.height;
        let max_text_w = (w - 48.0 - 36.0).min(700.0 - 36.0).max(80.0);
        let (tw, th) = self.ui.wrapped_size(&toast.text, 13.0, 400, max_text_w);
        let bw = (tw + 36.0).min(w - 48.0);
        let bh = th + 20.0;
        let reduce = self.ui.reduce_motion;
        let a_in = if reduce || !self.toast_timer_on {
            1.0
        } else {
            ((now.saturating_sub(self.toast_in_at)) as f32 / 160.0).clamp(0.0, 1.0)
        };
        let sp = if reduce { 1.0 } else { ((now.saturating_sub(self.toast_in_at)) as f32 / 220.0).clamp(0.0, 1.0) };
        let slide = if reduce { 0.0 } else { 9.0 * (1.0 - ease_out_cubic(sp)) };
        let mut alpha = a_in;
        let fading = !self.toast_timer_on;
        if fading {
            if reduce {
                self.toast = None;
                return;
            }
            let k = 1.0 - ((now.saturating_sub(self.toast_out_at)) as f32 / 240.0).clamp(0.0, 1.0);
            alpha = k;
            if k <= 0.0 {
                self.toast = None;
                return;
            }
        }
        if a_in < 1.0 || sp < 1.0 || fading {
            self.ui.animating = true;
        }
        let x = ((w - bw) / 2.0).max(24.0);
        let y = h - 22.0 - bh + slide;
        let r = Rect::new(x, y, bw, bh);
        let prev = self.ui.blocked;
        self.ui.blocked = true;
        self.ui.shadow(r, 13.0, 0.20 * alpha);
        let base = if toast.is_error { theme::rgb(153, 27, 27) } else { theme::rgb(17, 24, 39) };
        self.ui.gfx.fill_round_rect(r, 13.0, theme::with_a(base, (255.0 * alpha) as u8));
        self.ui.gfx.draw_text_in(Rect::new(x + 18.0, y + 10.0, bw - 36.0, th + 2.0), &toast.text, 13.0, 400, theme::with_a(theme::WHITE, (255.0 * alpha) as u8), HAlign::Center, VAlign::Center, true, false);
        self.ui.blocked = prev;
    }
}

fn tabs_tabw(w: f32) -> f32 {
    w
}

enum ItemAct {
    Silent(bool),
    Tray(bool),
    Auto(bool),
    Start,
    Close,
    Remove,
}

// ================= 对外接口（供设置窗/游戏窗/对话框调用） =================

pub fn open(auto_start: bool, cli_mode: bool) -> Result<HWND, String> {
    shell::register_class(CLASS_MAIN, wnd_proc, HICON(std::ptr::null_mut()), false);
    let style = w32::WS_POPUP | w32::WS_THICKFRAME | w32::WS_MINIMIZEBOX | w32::WS_MAXIMIZEBOX | w32::WS_SYSMENU | w32::WS_CLIPCHILDREN;
    let ex = w32::WS_EX_APPWINDOW;
    let title = t("应用一键开关");
    let hwnd = shell::create_window(CLASS_MAIN, &title, style, ex, 0, 0, 200, 200, HWND(std::ptr::null_mut()));
    if hwnd.0.is_null() {
        return Err(t("创建主窗口失败"));
    }
    // 按窗口所在显示器的 DPI 换算逻辑尺寸（880×680 DIP），并限制在工作区（不含任务栏）内居中
    let scale = shell::dpi_scale(hwnd);
    let work = shell::work_area_for_window(hwnd);
    let (w, h) = shell::clamp_size_to_work((880.0 * scale).round() as i32, (680.0 * scale).round() as i32, &work, 12);
    let (x, y) = shell::center_rect_in(&work, w, h);
    unsafe {
        w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), x, y, w, h, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
    }
    shell::set_min_size(hwnd, 790, 590);
    let mut st = MainState::new(hwnd)?;
    st.auto_start_launch = auto_start;
    st.cli_mode = cli_mode;
    let mut tray = Tray::create(hwnd);
    let ttitle = st.app_title();
    tray.set_tip(&ttitle);
    st.tray = Some(tray);
    st.update_workspace_visuals();
    STATE.with(|s| *s.borrow_mut() = Some(st));
    unsafe {
        w32::DragAcceptFiles(hwnd, 1);
    }
    with_state(|s| s.start_application());
    Ok(hwnd)
}

fn with_state<R>(f: impl FnOnce(&mut MainState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        b.as_mut().map(f)
    })
}

pub fn settings_clone() -> AppSettings {
    STATE.with(|s| s.borrow().as_ref().map(|st| st.settings.clone()).unwrap_or_else(|| AppSettings::default()))
}

/// 当前所有分组名称，供任务管理页面选择作用范围
pub fn workspace_names() -> Vec<String> {
    STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| st.workspaces.iter().map(|w| w.name.clone()).filter(|n| !n.trim().is_empty()).collect())
            .unwrap_or_default()
    })
}

/// 立即执行一条任务（不等待定时触发）；返回给界面的状态文本
pub fn run_task_now(action: tasks::TaskAction, group: &Option<String>) -> Result<String, String> {
    let res = with_state(|st| {
        let items = st.resolve_task_items(group);
        if items.is_empty() {
            let g = group.clone().unwrap_or_else(|| t("当前列表").to_string());
            return Err(tf("找不到分组“{0}”，或该分组里没有应用", &[g]));
        }
        if st.busy {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        let names: Vec<String> = items.iter().map(|i| i.entry.name.clone()).collect();
        let joined = names.join(if crate::l10n::is_english() { ", " } else { "、" });
        let g = group.clone().unwrap_or_else(|| t("当前列表").to_string());
        match action {
            tasks::TaskAction::Open => {
                diag::log(&format!("手动立即执行：启动 [{}] {}", g, joined));
                st.start_items(items, false);
                Ok(tf("正在启动 [{0}]：{1}", &[g, joined]))
            }
            tasks::TaskAction::Close => {
                diag::log(&format!("手动立即执行：关闭 [{}] {}", g, joined));
                st.close_items(items, false, true);
                Ok(tf("正在关闭 [{0}]：{1}", &[g, joined]))
            }
        }
    });
    res.unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

pub fn is_running() -> bool {
    STATE.with(|s| s.borrow().as_ref().map(|st| !st.exiting).unwrap_or(false))
}

/// 安装更新时请求主程序立即退出（不走“关闭到托盘”逻辑，便于更新助手替换 exe）
pub fn exit_for_update() {
    with_state(|st| st.exit_application());
}

/// 开启 / 关闭调试模式（仅在设置中控制调试面板入口；模拟默认都是安全的干跑）
pub fn apply_debug_mode_from_settings(on: bool) {
    with_state(|st| {
        st.settings.debug_mode = on;
        st.save_settings();
        shell::invalidate(st.hwnd);
    });
    if !on {
        crate::debugwin::close_if_open();
    }
}

// ---------------- 调试模式：一键模拟条件与自检 ----------------

#[derive(Clone)]
pub struct DebugCheck {
    pub name: String,
    pub detail: String,
    pub ok: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DebugTaskKind {
    Timed,
    Process,
}

fn debug_join(names: &[String]) -> String {
    names.join(if crate::l10n::is_english() { ", " } else { "、" })
}

/// 在应用内显示一条普通 / 错误 toast（若主窗口在后台，会按真实逻辑转为托盘气泡）
pub fn debug_show_toast(is_error: bool) -> Result<String, String> {
    with_state(|st| {
        let msg = if is_error {
            t("调试模式：这是一条错误通知示例（启动失败、关闭失败或任务异常时会出现）").to_string()
        } else {
            t("调试模式：这是一条普通通知示例（启动成功、关闭成功或自动拉起时会出现）").to_string()
        };
        diag::log(&format!("[调试] 模拟应用内{}通知：{}", if is_error { t("错误") } else { t("普通") }, msg));
        st.show_toast(&msg, is_error);
        Ok(msg)
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 直接走托盘气泡通道（用于验证系统原生通知是否正常显示）
pub fn debug_tray_balloon(is_error: bool) -> Result<String, String> {
    with_state(|st| {
        if !st.settings.tray_balloons {
            return Err(t("托盘气泡通知当前已关闭，本次模拟未显示；请先在设置中开启后再试").to_string());
        }
        let msg = if is_error {
            t("调试模式：这是一条托盘错误气泡示例").to_string()
        } else {
            t("调试模式：这是一条托盘普通气泡示例").to_string()
        };
        let title = if is_error { t("应用一键开关 - 出错了") } else { t("应用一键开关") };
        if let Some(tr) = &st.tray {
            tr.balloon(&title, &msg, is_error);
        } else {
            return Err(t("托盘图标尚未创建，无法显示托盘气泡").to_string());
        }
        diag::log(&format!("[调试] 模拟托盘气泡：{}", msg));
        Ok(msg)
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 设置待弹出错误对话框并投递消息，走真实的“启动失败弹窗”链路
pub fn debug_show_error_dialog() -> Result<String, String> {
    let hwnd = with_state(|st| {
        let title = t("启动失败").to_string();
        let body = tf(
            "调试模式：这是一条模拟的启动失败弹窗，用于检查错误提示、置顶与关闭行为是否正常。\n\n应用：调试示例\n原因：{0}",
            &[t("模拟错误：找不到程序文件")],
        );
        st.pending_error_dialog = Some((title, body));
        diag::log("[调试] 模拟启动失败对话框");
        st.hwnd
    });
    match hwnd {
        Some(h) if unsafe { w32::IsWindow(h) } != 0 => {
            unsafe {
                w32::PostMessageW(h, w32::WM_APP_JOB_DONE, WPARAM(0), LPARAM(0));
            }
            Ok(t("已触发错误对话框（模拟启动失败）").to_string())
        }
        _ => Err(t("主窗口尚未准备好").to_string()),
    }
}

/// 模拟定时 / 进程触发任务：默认干跑（只记录并提示将执行什么），真实执行时才实际启动或关闭应用
pub fn debug_simulate_task(kind: DebugTaskKind, close: bool, real: bool) -> Result<String, String> {
    with_state(|st| {
        let want_action = if close { tasks::TaskAction::Close } else { tasks::TaskAction::Open };
        let mut fire: Option<tasks::TaskFire> = None;
        for task in &st.task_engine.tasks {
            let prefix_of = |tk: &tasks::TaskKind| -> String {
                match (&kind, tk) {
                    (DebugTaskKind::Timed, tasks::TaskKind::Every { .. }) => t("间隔任务"),
                    (DebugTaskKind::Timed, _) => t("定时"),
                    (DebugTaskKind::Process, _) => t("触发任务"),
                }
            };
            match kind {
                DebugTaskKind::Timed => {
                    // “启动 / 关闭”按钮必须只匹配同动作的任务，避免点关闭却命中启动任务
                    if task.action == want_action && matches!(task.kind, tasks::TaskKind::Daily { .. } | tasks::TaskKind::Every { .. }) {
                        let prefix = prefix_of(&task.kind);
                        fire = Some(tasks::TaskFire { action: task.action.clone(), group: task.group.clone(), desc: format!("{} {}", prefix, task.raw) });
                        break;
                    }
                }
                DebugTaskKind::Process => {
                    if let tasks::TaskKind::When { running, .. } = &task.kind {
                        let prefix = prefix_of(&task.kind);
                        let cand = tasks::TaskFire { action: task.action.clone(), group: task.group.clone(), desc: format!("{} {}", prefix, task.raw) };
                        let is_best = *running && task.action == tasks::TaskAction::Open;
                        if is_best {
                            fire = Some(cand);
                            break;
                        } else if fire.is_none() {
                            fire = Some(cand);
                        }
                    }
                }
            }
        }
        let fire = fire.unwrap_or_else(|| {
            let label = match kind {
                DebugTaskKind::Timed => t("定时任务（模拟）"),
                DebugTaskKind::Process => t("进程触发任务（模拟）"),
            };
            tasks::TaskFire { action: want_action, group: None, desc: label.to_string() }
        });
        let items = st.resolve_task_items(&fire.group);
        if items.is_empty() {
            return Err(t("当前列表为空，请先添加应用后再模拟").to_string());
        }
        let names: Vec<String> = items.iter().map(|i| i.entry.name.clone()).collect();
        let joined = debug_join(&names);
        let g = fire.group.clone().unwrap_or_else(|| t("当前列表").to_string());
        let act_lbl = match fire.action {
            tasks::TaskAction::Open => t("启动"),
            tasks::TaskAction::Close => t("关闭"),
        };
        if !real {
            let msg = tf(
                "调试（安全模拟）：{0} 将{1} {2} 个应用（{3}）：{4}",
                &[fire.desc.clone(), act_lbl.to_string(), items.len().to_string(), g, joined],
            );
            diag::log(&format!("[调试·干跑] {}", msg));
            st.show_toast(&msg, false);
            return Ok(msg);
        }
        if st.busy {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        match fire.action {
            tasks::TaskAction::Open => {
                diag::log(&format!("[调试·真实执行] {}：启动 [{}] {}", fire.desc, g, joined));
                st.start_items(items, false);
            }
            tasks::TaskAction::Close => {
                diag::log(&format!("[调试·真实执行] {}：关闭 [{}] {}", fire.desc, g, joined));
                st.close_items(items, false, false);
            }
        }
        Ok(tf("已真实执行调试任务：{0}（{1}）", &[fire.desc.clone(), g]))
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟进程掉线自动拉起：干跑只走提示与日志；真实执行会按自动拉起流程尝试重新启动该应用
pub fn debug_simulate_auto_restart(real: bool) -> Result<String, String> {
    with_state(|st| {
        if st.items.is_empty() {
            return Err(t("当前列表为空，无法模拟自动拉起").to_string());
        }
        let found = st.items.iter().position(|i| i.entry.auto_restart);
        let idx = found.unwrap_or(0);
        let item = st.items[idx].clone();
        let name = item.entry.name.clone();
        if !real {
            let msg = if found.is_some() {
                tf("调试（安全模拟）：检测到“{0}”意外退出，将触发自动拉起（未真实启动）", &[name.clone()])
            } else {
                tf("调试（安全模拟）：检测到“{0}”意外退出；该应用未开启自动拉起，仅演示提示", &[name.clone()])
            };
            diag::log(&format!("[调试·干跑] {}", msg));
            st.show_toast(&msg, false);
            return Ok(msg);
        }
        if found.is_none() {
            return Err(t("当前列表没有开启“自动拉起”的应用，无法真实模拟；请先开启，或使用安全模拟").to_string());
        }
        if st.busy {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        let id = item.entry.id.clone();
        if !id.is_empty() && !st.restarting_ids.iter().any(|x| x == &id) {
            st.restarting_ids.push(id);
        }
        st.auto_restart_pending = true;
        diag::log(&format!("[调试] 检测到进程退出，自动拉起：{}", name));
        st.start_items(vec![item], false);
        Ok(tf("已真实触发自动拉起：{0}（将按隐藏启动等设置启动）", &[name]))
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟游戏启动：干跑只计算会关闭哪些应用；真实执行会走 evaluate_game_mode 的游戏自动关闭链路
pub fn debug_simulate_game_start(real: bool) -> Result<String, String> {
    with_state(|st| {
        if !st.settings.game_mode {
            return Err(t("请先开启游戏模式后再模拟游戏启动").to_string());
        }
        if st.games.is_empty() {
            return Err(t("请先在“管理游戏”中添加至少一个游戏后再模拟").to_string());
        }
        let entries: Vec<AppEntry> = st.items.iter().map(|i| i.entry.clone()).collect();
        let running_ids: Vec<String> = st.items.iter().filter(|i| i.is_running).map(|i| i.entry.id.clone()).collect();
        let to_close = core::select_entries_to_close(&entries, &running_ids, &st.games);
        let names: Vec<String> = to_close.iter().map(|e| e.name.clone()).collect();
        if !real {
            let msg = if to_close.is_empty() {
                t("调试（安全模拟）：游戏已启动，当前没有需要自动关闭的应用（真实运行时会显示提示通知）").to_string()
            } else {
                tf(
                    "调试（安全模拟）：游戏已启动，将自动关闭 {0} 个应用：{1}",
                    &[to_close.len().to_string(), debug_join(&names)],
                )
            };
            diag::log(&format!("[调试·干跑] {}", msg));
            st.show_toast(&msg, false);
            return Ok(msg);
        }
        if st.busy || st.game_automation {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        if st.game_session_active {
            return Err(t("已有游戏会话进行中，请先模拟游戏退出").to_string());
        }
        st.debug_fake_game_running = true;
        st.game_any_running = true;
        st.game_was_running = false;
        diag::log("[调试] 模拟游戏启动，交给游戏模式自动处理");
        st.evaluate_game_mode();
        Ok(t("已真实模拟游戏启动，游戏模式正在按规则处理").to_string())
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟游戏退出：干跑只计算会恢复哪些应用；真实执行会走恢复之前被关闭应用的链路
pub fn debug_simulate_game_exit(real: bool) -> Result<String, String> {
    with_state(|st| {
        if !st.game_session_active {
            let msg = t("调试（安全模拟）：当前没有进行中的游戏会话，模拟游戏退出不会触发恢复").to_string();
            if !real {
                diag::log(&format!("[调试·干跑] {}", msg));
                st.show_toast(&msg, false);
            }
            return Ok(msg);
        }
        let to_open = core::select_entries_to_reopen(&st.game_closed_entries, &st.game_closed_ids);
        let names: Vec<String> = to_open.iter().map(|e| e.name.clone()).collect();
        if !real {
            let msg = if to_open.is_empty() {
                t("调试（安全模拟）：游戏已退出，没有需要恢复的应用").to_string()
            } else {
                tf(
                    "调试（安全模拟）：游戏已退出，将重新打开 {0} 个之前关闭的应用：{1}",
                    &[to_open.len().to_string(), debug_join(&names)],
                )
            };
            diag::log(&format!("[调试·干跑] {}", msg));
            st.show_toast(&msg, false);
            return Ok(msg);
        }
        if st.busy || st.game_automation {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        st.debug_fake_game_running = false;
        st.game_any_running = false;
        st.game_was_running = true;
        diag::log("[调试] 模拟游戏退出，交给游戏模式恢复之前关闭的应用");
        st.evaluate_game_mode();
        Ok(t("已真实模拟游戏退出，正在恢复之前关闭的应用").to_string())
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟进入后台 / 回到前台：不会隐藏主窗口，只执行后台优先级、轮询和内存回收相关逻辑
pub fn debug_simulate_background(enter: bool) -> Result<String, String> {
    with_state(|st| {
        if enter {
            core::set_background_priority(true);
            core::trim_working_set();
            let msg = t("调试：已模拟进入后台（切换后台优先级并立即回收一次内存，主窗口保持显示）").to_string();
            diag::log(&format!("[调试] {}", msg));
            st.show_toast(&msg, false);
            Ok(msg)
        } else {
            core::set_background_priority(false);
            st.update_polling_state();
            let msg = t("调试：已模拟回到前台（恢复前台优先级与列表轮询）").to_string();
            diag::log(&format!("[调试] {}", msg));
            st.show_toast(&msg, false);
            Ok(msg)
        }
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 调试窗口关闭或关闭调试模式时调用：按主窗口当前真实前后台状态恢复进程优先级与轮询
pub fn debug_cleanup() {
    with_state(|st| {
        if st.debug_fake_game_running {
            st.debug_fake_game_running = false;
            st.game_any_running = false;
            st.game_was_running = true;
            st.evaluate_game_mode();
        }
        st.update_polling_state();
    });
}

/// 立即触发一次与后台相同的内存回收，便于观察是否正常执行
pub fn debug_trim_memory() -> Result<String, String> {
    with_state(|st| {
        core::trim_working_set();
        let msg = t("调试：已立即执行一次内存回收").to_string();
        diag::log(&format!("[调试] {}", msg));
        st.show_toast(&msg, false);
        Ok(msg)
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 一键自检：检查配置、语言、任务、进程、托盘、快捷键与窗口状态，并返回逐项结果
pub fn debug_self_test() -> Vec<DebugCheck> {
    let sep = if crate::l10n::is_english() { "; " } else { "；" };
    let raw = with_state(|st| {
        let mut out: Vec<(String, bool, String)> = Vec::new();

        // 1. 主窗口与 STATE
        let hwnd_ok = unsafe { w32::IsWindow(st.hwnd) } != 0;
        let ok = hwnd_ok && !st.exiting && st.ui.width > 0.0;
        out.push((
            t("主窗口与状态机").to_string(),
            ok,
            if ok {
                tf("主窗口句柄有效，界面宽度 {0} 逻辑像素", &[format!("{:.0}", st.ui.width)])
            } else {
                t("主窗口句柄异常、界面宽度为 0，或程序正在退出").to_string()
            },
        ));

        // 2. 托盘图标
        let tray_ok = st.tray.is_some();
        out.push((
            t("托盘图标").to_string(),
            tray_ok,
            if tray_ok { t("托盘图标对象已创建").to_string() } else { t("托盘图标未创建，最小化后可能无法从托盘恢复窗口").to_string() },
        ));

        // 3. 全局快捷键
        let (hk_ok, hk_detail) = if !st.settings.hotkeys_enabled {
            (true, t("全局快捷键已在设置中关闭").to_string())
        } else if st.hotkeys_registered {
            (true, t("Ctrl+Alt+O / Ctrl+Alt+C 注册正常").to_string())
        } else {
            (false, t("设置已开启快捷键但注册失败，可能被其他程序占用").to_string())
        };
        out.push((t("全局快捷键").to_string(), hk_ok, hk_detail));

        // 4. 应用列表完整性
        let mut errs: Vec<String> = Vec::new();
        let mut seen_ids: Vec<String> = Vec::new();
        for it in &st.items {
            let e = &it.entry;
            if e.name.trim().is_empty() {
                errs.push(t("存在名称为空的应用").to_string());
            }
            if e.executable_path.trim().is_empty() {
                errs.push(tf("“{0}”没有程序路径", &[e.name.clone()]));
            }
            if !e.id.is_empty() {
                if seen_ids.iter().any(|x| x == &e.id) {
                    errs.push(tf("应用 ID 重复：{0}", &[e.name.clone()]));
                } else {
                    seen_ids.push(e.id.clone());
                }
            }
        }
        let ok = errs.is_empty();
        out.push((
            t("应用列表与 ID 唯一性").to_string(),
            ok,
            if ok {
                tf("当前列表 {0} 个应用，名称 / 路径 / ID 检查通过", &[st.items.len().to_string()])
            } else {
                tf("{0} 个问题：{1}", &[errs.len().to_string(), errs.join(sep)])
            },
        ));

        // 5. 分组状态
        let ws_ok = if st.settings.workspace_mode && !st.workspaces.is_empty() {
            st.active_ws.map_or(false, |i| i < st.workspaces.len())
        } else {
            true
        };
        out.push((
            t("分组与当前分组").to_string(),
            ws_ok,
            if ws_ok {
                tf("共 {0} 个分组，当前分组索引有效", &[st.workspaces.len().to_string()])
            } else {
                t("分组模式已开启，但当前分组索引超出范围").to_string()
            },
        ));

        // 6. 配置序列化
        let cfg = AppConfig {
            apps: st.simple_entries.clone(),
            games: st.games.clone(),
            workspaces: st.workspaces.clone(),
            settings: st.settings.clone(),
        };
        let xml = config::serialize_config(&cfg);
        let ok = xml.contains("<Settings>") && xml.contains("<DebugMode>") && xml.contains("<Language>") && xml.len() > 200;
        out.push((
            t("配置序列化").to_string(),
            ok,
            if ok {
                tf("配置可正常序列化（{0} 字节）", &[xml.len().to_string()])
            } else {
                t("配置序列化结果缺少必要节点").to_string()
            },
        ));

        // 7. 配置目录可写
        let dir = config::config_directory();
        let tmp = dir.join(".debug_write_test");
        let dir_ok = std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&tmp, b"ok").is_ok() && std::fs::read(&tmp).map(|v| v == b"ok").unwrap_or(false);
        let _ = std::fs::remove_file(&tmp);
        out.push((
            t("配置目录可写").to_string(),
            dir_ok,
            if dir_ok {
                tf("可正常读写：{0}", &[dir.display().to_string()])
            } else {
                tf("无法写入配置目录：{0}", &[dir.display().to_string()])
            },
        ));

        // 8. 备份目录
        let bdir = config::backups_directory();
        let b_ok = std::fs::create_dir_all(&bdir).is_ok() && bdir.is_dir();
        out.push((
            t("配置备份目录").to_string(),
            b_ok,
            if b_ok {
                tf("备份目录可用：{0}", &[bdir.display().to_string()])
            } else {
                tf("无法创建备份目录：{0}", &[bdir.display().to_string()])
            },
        ));

        // 9. 英文词典完整性
        let total_dict = crate::l10n_data::DICT.len();
        let mut bad_key: Option<String> = None;
        for (k, v) in crate::l10n_data::DICT {
            let bad = v.trim().is_empty() || v.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
            if bad {
                bad_key = Some((*k).to_string());
                break;
            }
        }
        let ok = bad_key.is_none();
        out.push((
            t("英文翻译词典完整性").to_string(),
            ok,
            if ok {
                tf("共 {0} 条英文翻译，无空译文或残留中文", &[total_dict.to_string()])
            } else {
                tf("发现疑似未翻译条目：{0}", &[bad_key.unwrap_or_default()])
            },
        ));

        // 10. 任务文件与解析往返
        let roundtrip = |def: tasks::TaskDef| -> bool {
            let line = def.to_line();
            match tasks::parse_one(&line) {
                Some(back) => back.kind == def.kind && back.action == def.action && back.group == def.group,
                None => false,
            }
        };
        let samples = [
            tasks::TaskDef { kind: tasks::TaskKind::Daily { hour: 7, minute: 30 }, action: tasks::TaskAction::Open, group: Some("全部".to_string()) },
            tasks::TaskDef { kind: tasks::TaskKind::Every { minutes: 5 }, action: tasks::TaskAction::Close, group: Some("工作".to_string()) },
            tasks::TaskDef { kind: tasks::TaskKind::When { running: true, proc_key: "game.exe".to_string() }, action: tasks::TaskAction::Open, group: None },
        ];
        let rt_ok = samples.iter().all(|d| roundtrip(d.clone()));
        let (defs, invalid) = tasks::load_defs();
        let ok = rt_ok && invalid == 0;
        out.push((
            t("任务解析与任务文件").to_string(),
            ok,
            if ok {
                tf("3 种任务格式往返解析正常；当前任务文件载入 {0} 条，无格式错误", &[defs.len().to_string()])
            } else if !rt_ok {
                t("任务文本的生成 / 解析往返不一致").to_string()
            } else {
                tf("任务文件有 {0} 行无法识别", &[invalid.to_string()])
            },
        ));

        // 11. 进程枚举
        let procs = core::process_snapshot();
        let pid = std::process::id();
        let ok = !procs.is_empty() && procs.iter().any(|p| p.pid == pid);
        out.push((
            t("进程枚举").to_string(),
            ok,
            if ok {
                tf("枚举到 {0} 个进程，包含当前进程 PID {1}", &[procs.len().to_string(), pid.to_string()])
            } else {
                tf("进程枚举异常（共 {0} 个，未找到当前 PID {1}）", &[procs.len().to_string(), pid.to_string()])
            },
        ));

        // 12. 任务引擎运行状态
        let ok = st.task_engine.seen_invalid.is_empty()
            && st.refresh_items_len <= st.items.len()
            && (st.prev_running.is_empty() || st.prev_running.len() == st.items.len());
        out.push((
            t("任务引擎与轮询状态").to_string(),
            ok,
            if ok {
                tf("已载入任务 {0} 条，自动拉起记录 {1} 条，轮询快照一致", &[st.task_engine.tasks.len().to_string(), st.prev_running.len().to_string()])
            } else {
                tf(
                    "任务引擎状态异常：任务格式错误 {0} 条，刷新长度 {1}/{2}，上次运行快照 {3}",
                    &[st.task_engine.seen_invalid.len().to_string(), st.refresh_items_len.to_string(), st.items.len().to_string(), st.prev_running.len().to_string()],
                )
            },
        ));

        // 13. 子窗口句柄
        let sh_ok = st.settings_hwnd.0.is_null() || unsafe { w32::IsWindow(st.settings_hwnd) } != 0;
        let gh_ok = st.game_hwnd.0.is_null() || unsafe { w32::IsWindow(st.game_hwnd) } != 0;
        let ok = sh_ok && gh_ok;
        out.push((
            t("子窗口句柄").to_string(),
            ok,
            if ok { t("设置 / 游戏管理窗口句柄状态正常").to_string() } else { t("检测到已失效的子窗口句柄").to_string() },
        ));

        // 14. 外观参数合法性
        let hex_ok = |s: &str| s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit());
        let palette_ok = theme::PALETTE.iter().all(|(_, hex)| hex_ok(hex));
        let skin_ok = st.settings.skin == config::SKIN_DEFAULT || st.settings.skin == config::SKIN_ACRYLIC;
        let ok = palette_ok && hex_ok(&st.settings.theme_color) && (0..=100).contains(&st.settings.acrylic_transparency) && skin_ok;
        out.push((
            t("主题色与透明度参数").to_string(),
            ok,
            if ok {
                tf("调色板 {0} 色有效，当前主题色 {1}，透明度 {2}%", &[theme::PALETTE.len().to_string(), st.settings.theme_color.clone(), st.settings.acrylic_transparency.to_string()])
            } else {
                t("主题色、皮肤或亚克力透明度参数超出合法范围").to_string()
            },
        ));

        out
    })
    .unwrap_or_default();

    let passed = raw.iter().filter(|(_, ok, _)| *ok).count();
    let total = raw.len();
    diag::log(&format!("[调试] 自检完成：{}/{} 项通过", passed, total));
    for (name, ok, detail) in &raw {
        diag::log(&format!("[调试] 自检 {}：{} — {}", if *ok { "通过" } else { "失败" }, name, detail));
    }
    raw.into_iter()
        .map(|(name, ok, detail)| DebugCheck { name, detail, ok })
        .collect()
}

/// 外观设置变化（主题色 / 皮肤 / 透明度）：立即应用到主窗口并保存
pub fn apply_appearance_from_settings(s: &AppSettings) {
    with_state(|st| {
        st.settings.theme_color = s.theme_color.clone();
        st.settings.skin = s.skin.clone();
        st.settings.acrylic_transparency = s.acrylic_transparency;
        st.settings.reduce_motion = s.reduce_motion;
        st.settings.high_contrast = s.high_contrast;
        theme::normalize_settings(&mut st.settings);
        st.save_settings();
        st.refresh_theme();
        shell::invalidate(st.hwnd);
        let gh = st.game_hwnd;
        if !gh.0.is_null() {
            unsafe {
                w32::PostMessageW(gh, shell::WM_APP_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
        let shw = st.settings_hwnd;
        if !shw.0.is_null() {
            unsafe {
                w32::PostMessageW(shw, shell::WM_APP_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
    });
    crate::taskswin::notify_refresh();
    crate::debugwin::notify_refresh();
    crate::aboutwin::notify_refresh();
}

pub fn apply_background_from_settings(on: bool) {
    with_state(|st| {
        st.settings.background = on;
        st.settings.close_behavior_chosen = true;
        st.save_settings();
        let shw = st.settings_hwnd;
        if !shw.0.is_null() {
            unsafe {
                w32::PostMessageW(shw, shell::WM_APP_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
    });
    crate::aboutwin::notify_refresh();
}

pub fn apply_tray_balloons_from_settings(on: bool) {
    with_state(|st| {
        st.settings.tray_balloons = on;
        st.save_settings();
        let tip = st.tray_tip_text();
        if let Some(tr) = st.tray.as_mut() {
            tr.set_tip(&tip);
        }
    });
}

pub fn apply_trim_periodic_from_settings(on: bool) {
    with_state(|st| {
        st.settings.trim_periodic = on;
        st.save_settings();
        // 如果当前已经在后台而回收定时器还没启动，开启后立即补上 60 秒周期定时
        if on && !st.is_active_for_polling() && !st.trim_timer_on {
            unsafe {
                w32::SetTimer(st.hwnd, TIMER_TRIM, 60000, None);
            }
            st.trim_timer_on = true;
        }
    });
}

pub fn apply_confirm_force_close_from_settings(on: bool) {
    with_state(|st| {
        st.settings.confirm_force_close = on;
        st.save_settings();
    });
}

/// 打开运行日志 run.log
pub fn open_run_log() {
    diag::log("用户从设置页打开运行日志");
    diag::open_log_in_shell();
}

/// 生成诊断报告，返回报告文件路径与概要（供设置页弹窗显示）
pub fn make_diagnostics() -> (String, String) {
    let mut cfg = AppConfig::default();
    let mut extra: Vec<String> = Vec::new();
    let mut hwnd = HWND(std::ptr::null_mut());
    let mut version = env!("CARGO_PKG_VERSION").to_string();
    with_state(|st| {
        st.sync_backing();
        cfg.apps = st.simple_entries.clone();
        cfg.games = st.games.clone();
        cfg.workspaces = st.workspaces.clone();
        cfg.settings = st.settings.clone();
        hwnd = st.hwnd;
        extra.push(tf("主窗口可见: {0}，忙碌: {1}，刷新中: {2}", &[format!("{}", unsafe { w32::IsWindowVisible(st.hwnd) != 0 }), st.busy.to_string(), st.refresh_inflight.to_string()]));
        extra.push(tf("当前列表应用数: {0}", &[st.items.len().to_string()]));
        for it in &st.items {
            extra.push(tf(
                "  - {0} | 运行中={1} | 隐藏启动={2} | 启动到托盘={3} | 自动拉起={4}",
                &[
                    it.entry.name.clone(),
                    it.is_running.to_string(),
                    it.entry.silent_launch.to_string(),
                    it.entry.tray_on_silent.to_string(),
                    it.entry.auto_restart.to_string(),
                ],
            ));
        }
        extra.push(tf("已载入自动化任务: {0} 条", &[st.task_engine.tasks.len().to_string()]));
        for e in &st.task_engine.seen_invalid {
            extra.push(tf("任务格式提示: {0}", &[e.clone()]));
        }
    });
    let (path, content) = diag::write_diagnostics(hwnd, &version, &cfg, &extra);
    // 取前 28 行作为弹窗概要；完整内容在 diagnostics.txt
    let preview: Vec<String> = content.lines().take(28).map(|s| s.to_string()).collect();
    version.clear();
    (path, preview.join("\n"))
}

/// 打开 tasks.txt（首次自动生成模板）
pub fn open_tasks_file() -> Result<String, String> {
    let p = diag::ensure_tasks_file();
    let ps = p.to_string_lossy().to_string();
    match diag::open_with_default(&ps) {
        Ok(()) => Ok(ps),
        Err(_) => Err(ps),
    }
}

/// 立即重新载入任务文件，返回 (有效任务数, 格式错误列表)
pub fn reload_tasks_now() -> (usize, Vec<String>) {
    with_state(|st| {
        st.task_engine.load_if_changed(true);
        st.task_queue.clear();
        (st.task_engine.tasks.len(), st.task_engine.seen_invalid.clone())
    })
    .unwrap_or((0, Vec::new()))
}

pub fn apply_autostart_from_settings(want: bool) -> Result<(), String> {
    core::try_set_auto_start(want)?;
    with_state(|st| {
        st.settings.auto_start = want;
        st.save_settings();
    });
    Ok(())
}

/// 开关全局快捷键，返回是否成功注册（开启时）
pub fn apply_hotkeys_from_settings(enabled: bool) -> bool {
    with_state(|st| {
        st.settings.hotkeys_enabled = enabled;
        st.save_settings();
        st.register_hotkeys();
        st.hotkeys_registered
    })
    .unwrap_or(false)
}

pub fn apply_cli_args(args: &[String]) {
    with_state(|st| st.apply_cli_args(args));
}

pub fn take_pending_command() -> Vec<String> {
    let f = config::command_file();
    if let Ok(s) = std::fs::read_to_string(&f) {
        let _ = std::fs::remove_file(&f);
        s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
    } else {
        Vec::new()
    }
}

/// 把当前配置导出到指定文件夹，返回导出文件完整路径
pub fn export_config_to_folder(folder: &str) -> Result<String, String> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return Err(t("正在处理中，请稍候")),
        };
        let Some(st) = b.as_mut() else {
            return Err(t("程序尚未就绪"));
        };
        st.sync_backing();
        let cfg = AppConfig {
            apps: st.simple_entries.clone(),
            games: st.games.clone(),
            workspaces: st.workspaces.clone(),
            settings: st.settings.clone(),
        };
        let data = config::serialize_config(&cfg);
        let name = format!("应用一键开关-配置-{}.xml", util::now_unix_ms());
        let path = std::path::PathBuf::from(folder).join(name);
        std::fs::write(&path, data.as_bytes()).map_err(|e| e.to_string())?;
        Ok(path.to_string_lossy().to_string())
    })
}

/// 导入指定 XML 配置，保存后重启程序以完整生效
pub fn import_config_and_restart(path: &str) -> Result<(), String> {
    let cfg = config::load_config_from_path(std::path::Path::new(path))?;
    config::save_config(&cfg)?;
    with_state(|st| {
        if st.restarting {
            return;
        }
        st.restarting = true;
        if std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() == Some("1") {
            return;
        }
        unsafe {
            w32::SetTimer(st.hwnd, 9, 420, None);
        }
    });
    Ok(())
}

pub fn apply_language_from_settings(lang: &str) {
    let norm = crate::l10n::normalize_setting(lang).to_string();
    with_state(|st| {
        st.settings.language = norm;
        st.save_settings();
        if st.restarting {
            return;
        }
        st.restarting = true;
        if std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() == Some("1") {
            return;
        }
        // 延迟重启：稍后由定时消息触发
        unsafe {
            w32::SetTimer(st.hwnd, 9, 380, None);
        }
    });
}

pub fn restart_for_language_change() {
    let exe = core::current_exe_path();
    // 延迟约 1 秒后重新启动自身（等旧实例完全退出、释放单实例互斥体与托盘图标）
    let cmd = format!("ping -n 2 127.0.0.1 >nul & start \"\" \"{}\"", exe);
    // 用系统目录下 cmd.exe 的完整路径，经 raw_arg 原样传递命令行（/c 的参数不能被额外加引号转义）
    let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let cmd_exe = format!("{}\\System32\\cmd.exe", sysroot);
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new(&cmd_exe)
        .raw_arg(format!("/c {}", cmd))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(w32::CREATE_NO_WINDOW)
        .spawn();
    with_state(|st| st.exit_application());
}

use windows::core::PCWSTR;

pub fn save_games_from_game_window() {
    with_state(|st| st.save_games());
}

pub fn save_game_directory(dir: &str) {
    with_state(|st| {
        if st.settings.game_scan_directory.eq_ignore_ascii_case(dir) {
            return;
        }
        st.settings.game_scan_directory = dir.to_string();
        st.save_settings();
    });
}

pub fn games_list() -> Vec<AppEntry> {
    STATE.with(|s| s.borrow().as_ref().map(|st| st.games.clone()).unwrap_or_default())
}

pub fn game_scan_directory() -> String {
    STATE.with(|s| s.borrow().as_ref().map(|st| st.settings.game_scan_directory.clone()).unwrap_or_default())
}

/// 游戏窗口修改已添加游戏后写回
pub fn set_games(games: Vec<AppEntry>) {
    with_state(|st| {
        st.games = games;
        st.save_games();
    });
}

pub fn set_settings_hwnd(h: HWND) {
    with_state(|st| st.settings_hwnd = h);
}

pub fn set_game_hwnd(h: HWND) {
    with_state(|st| st.game_hwnd = h);
}

pub fn set_dialog_open(open: bool) {
    with_state(|st| {
        st.dialog_open = open;
        shell::invalidate(st.hwnd);
    });
}

/// 分组命名对话框返回：kind 0 新建 / 1 重命名
pub fn on_workspace_dialog_result(kind: u32, result: Option<String>) {
    with_state(|st| {
        let Some(name) = result else { return };
        if kind == 0 {
            st.add_workspace(&name);
        } else {
            st.rename_active_workspace(&name);
        }
    });
}

// ================= 消息分发 =================

fn dispatch(hwnd: HWND, cmd: Cmd) {
    match cmd {
        Cmd::AddApps => {
            let title = t("选择要添加的应用");
            let filter = t("应用程序或快捷方式 (*.exe;*.lnk)|*.exe;*.lnk|应用程序 (*.exe)|*.exe|快捷方式 (*.lnk)|*.lnk");
            let files = shell::pick_files(hwnd, &title, &filter);
            if !files.is_empty() {
                with_state(|st| st.add_files(files));
            }
        }
        Cmd::ShowAbout => {
            if let Err(e) = aboutwin::open(hwnd) {
                with_state(|st| st.show_toast(&e, true));
            }
        }
        Cmd::ShowSettings => {
            let existing = STATE.with(|s| s.borrow().as_ref().map(|st| st.settings_hwnd).unwrap_or(HWND(std::ptr::null_mut())));
            if !existing.0.is_null() && unsafe { w32::IsWindow(existing) } != 0 {
                unsafe {
                    if w32::IsIconic(existing) != 0 {
                        w32::ShowWindow(existing, w32::SW_RESTORE);
                    }
                    w32::SetForegroundWindow(existing);
                }
            } else if let Ok(h) = settingswin::open(hwnd) {
                set_settings_hwnd(h);
            }
        }
        Cmd::ShowGame => {
            let existing = STATE.with(|s| s.borrow().as_ref().map(|st| st.game_hwnd).unwrap_or(HWND(std::ptr::null_mut())));
            if !existing.0.is_null() && unsafe { w32::IsWindow(existing) } != 0 {
                unsafe {
                    if w32::IsIconic(existing) != 0 {
                        w32::ShowWindow(existing, w32::SW_RESTORE);
                    }
                    w32::SetForegroundWindow(existing);
                }
            } else if let Ok(h) = gamewin::open(hwnd) {
                set_game_hwnd(h);
            }
        }
        Cmd::NewWorkspace => {
            let (names, count) = STATE.with(|s| {
                s.borrow().as_ref().map(|st| (st.workspaces.iter().map(|w| w.name.clone()).collect::<Vec<_>>(), st.workspaces.len())).unwrap_or_default()
            });
            let initial = format!("{}{}", t("分组 "), count + 1);
            let _ = dialog::open(hwnd, 0, &t("新建分组"), &t("给新的分组起个名字："), &initial, &t("创建"), names);
        }
        Cmd::RenameWorkspace => {
            let info = STATE.with(|s| s.borrow().as_ref().and_then(|st| {
                st.active_ws_ref().map(|w| {
                    let others: Vec<String> = st.workspaces.iter().enumerate().filter(|(i, _)| Some(*i) != st.active_ws).map(|(_, w)| w.name.clone()).collect();
                    (w.name.clone(), others)
                })
            }));
            if let Some((cur, others)) = info {
                if unsafe { w32::IsWindowVisible(hwnd) } != 0 {
                    let _ = dialog::open(hwnd, 1, &t("重命名分组"), &t("修改当前分组的名称："), &cur, &t("保存"), others);
                }
            }
        }
        Cmd::DeleteWorkspace => {
            let info = STATE.with(|s| s.borrow().as_ref().and_then(|st| st.active_ws_ref().map(|w| (w.name.clone(), st.workspaces.len()))));
            if let Some((name, count)) = info {
                if count <= 1 {
                    with_state(|st| st.show_toast(&t("至少保留一个分组。"), false));
                    return;
                }
                let text = tf("确定删除分组“{0}”吗？\n\n只会删除这个分组及其软件列表，不会关闭或删除其中的软件。", &[name]);
                let r = shell::message_box(hwnd, &text, &t("删除分组"), w32::MB_YESNO | w32::MB_ICONQUESTION);
                if r == w32::IDYES {
                    with_state(|st| st.delete_active_workspace());
                }
            }
        }
        Cmd::OpenAll => {
            with_state(|st| {
                if st.busy {
                    return;
                }
                if st.items.is_empty() {
                    st.show_toast(&t("请先添加要控制的应用"), false);
                    return;
                }
                let items = st.items.clone();
                st.start_items(items, false);
            });
        }
        Cmd::CloseAll => {
            with_state(|st| {
                if st.busy {
                    return;
                }
                if st.items.is_empty() {
                    st.show_toast(&t("请先添加要控制的应用"), false);
                    return;
                }
                let items = st.items.clone();
                st.close_items(items, false, true);
            });
        }
        Cmd::ToggleWorkspaceMode(v) => {
            with_state(|st| st.toggle_workspace_mode(v));
        }
        Cmd::ToggleGameMode(v) => {
            with_state(|st| st.toggle_game_mode(v));
        }
        Cmd::SwitchWorkspace(i) => {
            with_state(|st| st.switch_workspace(i));
        }
        Cmd::Exit => {
            with_state(|st| st.exit_application());
        }
        Cmd::RestoreWindow => {
            with_state(|st| st.show_main_window());
        }
        Cmd::MaximizeToggle => {
            unsafe {
                if w32::IsZoomed(hwnd) != 0 {
                    w32::ShowWindow(hwnd, w32::SW_RESTORE);
                } else {
                    w32::ShowWindow(hwnd, 3 /* SW_MAXIMIZE */);
                }
            }
        }
        Cmd::Minimize => {
            unsafe {
                w32::ShowWindow(hwnd, w32::SW_SHOWMINIMIZED);
            }
        }
        Cmd::CloseWindow => {
            let (exiting, chosen, background) = STATE
                .with(|s| s.borrow().as_ref().map(|st| (st.exiting, st.settings.close_behavior_chosen, st.settings.background)).unwrap_or((true, true, false)));
            if exiting {
                return;
            }
            if !chosen {
                // 首次点击关闭按钮：询问是“最小化到托盘”还是“直接退出”，并把选择记住
                let body = t("这是你第一次点击关闭按钮。请选择以后点击关闭按钮时的默认行为：\n\n点击“是”：最小化到系统托盘，程序继续在后台运行\n点击“否”：直接退出程序\n\n之后可在“设置”中随时修改。");
                let title = t("关闭应用一键开关");
                let wt = util::to_wide(&body);
                let wc = util::to_wide(&title);
                let choice = unsafe {
                    w32::MessageBoxW(hwnd, windows::core::PCWSTR(wt.as_ptr()), windows::core::PCWSTR(wc.as_ptr()), w32::MB_YESNO | w32::MB_ICONQUESTION | w32::MB_TOPMOST)
                };
                if choice == w32::IDYES {
                    apply_background_from_settings(true);
                    with_state(|st| st.hide_to_tray());
                } else if choice == w32::IDNO {
                    apply_background_from_settings(false);
                    with_state(|st| {
                        st.exiting = true;
                        crate::quit_flag::set();
                        st.exit_application();
                    });
                }
                // 直接关闭询问框则取消本次关闭，不改变任何设置
            } else if background {
                with_state(|st| st.hide_to_tray());
            } else {
                with_state(|st| {
                    st.exiting = true;
                    crate::quit_flag::set();
                    st.exit_application();
                });
            }
        }
        Cmd::RestartForLanguage => {
            restart_for_language_change();
        }
    }
}

fn render(hwnd: HWND) {
    let cmds = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return Vec::new(),
        };
        match b.as_mut() {
            Some(st) => st.frame(),
            None => Vec::new(),
        }
    });
    for c in cmds {
        dispatch(hwnd, c);
    }
}

fn taskbar_created_message() -> u32 {
    static MSG_ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG_ID.get_or_init(|| {
        let name: Vec<u16> = "TaskbarCreated".encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { w32::RegisterWindowMessageW(windows::core::PCWSTR(name.as_ptr())) }
    })
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == taskbar_created_message() {
        with_state(|st| {
            if let Some(tray) = st.tray.as_mut() {
                tray.re_add();
            }
        });
        return LRESULT(0);
    }
    match msg {
        w32::WM_NCCALCSIZE => shell::nc_calc_size(hwnd, wp, lp),
        w32::WM_NCACTIVATE => LRESULT(1),
        w32::WM_GETMINMAXINFO => shell::min_max_info(hwnd, lp),
        w32::WM_NCHITTEST => {
            let (w, resizable) = STATE
                .with(|s| s.borrow().as_ref().map(|st| (st.ui.width, !st.dialog_open)))
                .unwrap_or((880.0, true));
            let excludes = shell::caption_excludes(w, resizable);
            if resizable {
                shell::hit_test(hwnd, lp, true, &excludes)
            } else {
                let r = shell::hit_test(hwnd, lp, false, &excludes);
                r
            }
        }
        w32::WM_ERASEBKGND => LRESULT(1),
        w32::WM_PAINT => {
            unsafe {
                let mut ps = std::mem::zeroed();
                w32::BeginPaint(hwnd, &mut ps);
                render(hwnd);
                w32::EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        w32::WM_SIZE => {
            shell::apply_rounded_corners(hwnd);
            with_state(|st| {
                st.ui.on_resize();
                if st.ui.width > 0.0 {
                    shell::invalidate(st.hwnd);
                }
            });
            LRESULT(0)
        }
        w32::WM_DPICHANGED => {
            let rc = lp.0 as *const RECT;
            if !rc.is_null() {
                unsafe {
                    let r = *rc;
                    w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), r.left, r.top, r.right - r.left, r.bottom - r.top, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
                }
            }
            with_state(|st| st.ui.on_resize());
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_SHOWWINDOW => {
            if wp.0 != 0 {
                with_state(|st| {
                    st.ui.gfx.recommit_composition();
                    st.ui.on_resize();
                    shell::invalidate(hwnd);
                });
            }
            LRESULT(0)
        }
        w32::WM_DISPLAYCHANGE => {
            // 显示器分辨率或数量变化：把窗口拉回可见工作区并重新应用圆角
            shell::ensure_window_visible(hwnd);
            shell::apply_rounded_corners(hwnd);
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_MOUSEMOVE => {
            with_state(|st| {
                shell::mouse_move(hwnd, &mut st.ui, lp);
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_MOUSELEAVE => {
            with_state(|st| {
                st.ui.mouse_inside = false;
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_LBUTTONDOWN => {
            with_state(|st| {
                shell::mouse_down(&mut st.ui, lp);
                // 捕获鼠标：拖动列表/滚动条时即使滑出窗口外松开，也能收到 WM_LBUTTONUP
                unsafe {
                    if st.search_rect.contains(st.ui.mouse.0, st.ui.mouse.1) {
                        w32::SetFocus(st.search_edit);
                        w32::SendMessageW(st.search_edit, w32::EM_SETSEL, WPARAM(usize::MAX), LPARAM(-1));
                    } else if w32::GetFocus() == st.search_edit {
                        w32::SetFocus(hwnd);
                    }
                    w32::SetCapture(hwnd);
                }
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_LBUTTONUP => {
            with_state(|st| {
                shell::mouse_up(&mut st.ui, lp);
                unsafe {
                    w32::ReleaseCapture();
                }
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_CAPTURECHANGED => {
            with_state(|st| {
                if st.ui.lbutton_down {
                    st.ui.lbutton_down = false;
                    st.ui.press_target = None;
                    st.ui.release_pending = false;
                    shell::invalidate(hwnd);
                }
            });
            LRESULT(0)
        }
        w32::WM_MOUSEWHEEL => {
            with_state(|st| {
                shell::mouse_wheel(hwnd, &mut st.ui, wp, lp);
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_TIMER => {
            let id = wp.0;
            if id == TIMER_STATUS {
                with_state(|st| {
                    if st.busy || st.refresh_inflight {
                        return;
                    }
                    st.request_refresh();
                });
            } else if id == TIMER_AUTO {
                with_state(|st| st.on_task_timer());
            } else if id == TIMER_TOAST {
                with_state(|st| {
                    unsafe {
                        w32::KillTimer(hwnd, TIMER_TOAST);
                    }
                    st.toast_timer_on = false;
                    st.toast_out_at = ui::now_ms();
                    shell::invalidate(hwnd);
                });
            } else if id == TIMER_TRIM {
                // 进入后台 4 秒后尝试回收一次内存；若开启“强力后台内存回收”，此后后台期间每 60 秒再回收一次
                unsafe {
                    w32::KillTimer(hwnd, TIMER_TRIM);
                }
                let (in_bg, idle, periodic) = with_state(|st| {
                    st.trim_timer_on = false;
                    let in_bg = !st.is_active_for_polling();
                    let idle = !(st.busy || st.game_automation);
                    (in_bg, idle, st.settings.trim_periodic)
                })
                .unwrap_or((false, false, false));
                if in_bg && idle {
                    core::trim_working_set();
                }
                if in_bg && periodic {
                    with_state(|st| {
                        if !st.trim_timer_on && !st.is_active_for_polling() && st.settings.trim_periodic {
                            unsafe {
                                w32::SetTimer(hwnd, TIMER_TRIM, 60000, None);
                            }
                            st.trim_timer_on = true;
                        }
                    });
                }
            } else if id == 9 {
                unsafe {
                    w32::KillTimer(hwnd, 9);
                }
                let do_restart = STATE.with(|s| s.borrow().as_ref().map(|st| st.restarting).unwrap_or(false));
                if do_restart && std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() != Some("1") {
                    restart_for_language_change();
                }
            } else if id == shell::TIMER_ANIM {
                shell::anim_invalidate(hwnd);
            }
            LRESULT(0)
        }
        w32::WM_APP_JOB_DONE => {
            let job = wp.0 as u32;
            with_state(|st| {
                match job {
                    JOB_REFRESH => st.on_refresh_done(),
                    JOB_START => st.on_start_done(),
                    JOB_CLOSE => st.on_close_done(),
                    JOB_GAME_CLOSE => st.on_game_close_done(),
                    JOB_GAME_OPEN => st.on_game_open_done(),
                    JOB_DAILY_UPDATE => st.on_daily_update_done(),
                    _ => {}
                }
                shell::invalidate(hwnd);
            });
            // 启动失败的模态对话框必须在释放 STATE 借用后弹出，避免消息循环重入导致借用冲突
            if let Some((title, body)) = with_state(|st| st.pending_error_dialog.take()).flatten() {
                let wt = util::to_wide(&body);
                let wc = util::to_wide(&title);
                unsafe {
                    w32::MessageBoxW(hwnd, windows::core::PCWSTR(wt.as_ptr()), windows::core::PCWSTR(wc.as_ptr()), w32::MB_OK | w32::MB_ICONERROR | w32::MB_TOPMOST);
                }
            }
            // 每日自动检查发现新版本：在释放 STATE 借用后再打开更新窗口（窗口内部会读取设置）
            if let Some(info) = with_state(|st| st.pending_auto_update.take()).flatten() {
                if let Err(e) = crate::updatewin::open(hwnd, info) {
                    crate::diag::log(&format!("打开更新窗口失败：{}", e));
                }
            }
            LRESULT(0)
        }
        x if x == shell::WM_APP_SHOW_MAIN => {
            // 兼容旧消息：直接显示主窗口
            with_state(|st| st.show_main_window());
            LRESULT(0)
        }
        x if x == shell::WM_APP_COMMAND => {
            // 第二实例请求：可能带命令行操作（--open-all / --close-all / --group=...），无命令则显示主窗口
            let args = take_pending_command();
            if args.is_empty() {
                with_state(|st| st.show_main_window());
            } else {
                apply_cli_args(&args);
            }
            LRESULT(0)
        }
        w32::WM_HOTKEY => {
            let id = wp.0 as i32;
            match id {
                HOTKEY_OPEN_ALL => dispatch(hwnd, Cmd::OpenAll),
                HOTKEY_CLOSE_ALL => dispatch(hwnd, Cmd::CloseAll),
                _ => {}
            }
            LRESULT(0)
        }
        w32::WM_APP_TRAY => {
            let ev = (lp.0 as usize & 0xFFFF) as u32;
            if ev == w32::WM_LBUTTONUP || ev == w32::WM_LBUTTONDBLCLK || ev == w32::NIN_SELECT || ev == w32::NIN_KEYSELECT {
                with_state(|st| st.show_main_window());
            } else if ev == w32::WM_RBUTTONUP || ev == w32::WM_CONTEXTMENU {
                // 先取出托盘对象并释放 STATE 借用，否则 TrackPopupMenu 的模态循环里 WM_PAINT 无法重绘
                let tray = STATE.with(|s| s.borrow_mut().as_mut().and_then(|st| st.tray.take()));
                let cmd = tray.as_ref().map(|t| t.popup_menu()).unwrap_or(0);
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.tray = tray;
                    }
                });
                match cmd {
                    1 => {
                        with_state(|st| st.show_main_window());
                    }
                    2 => dispatch(hwnd, Cmd::OpenAll),
                    3 => dispatch(hwnd, Cmd::CloseAll),
                    5 => dispatch(hwnd, Cmd::ShowSettings),
                    6 => open_run_log(),
                    7 => {
                        let (path, preview) = make_diagnostics();
                        diag::log(&format!("已生成诊断报告：{}", path));
                        let body = tf("诊断报告已生成：{0}\n\n{1}", &[path, preview]);
                        with_state(|st| st.pending_error_dialog = Some((t("诊断报告"), body)));
                        // 主动触发一次消息循环，让待弹出的对话框立即显示（托盘后台时尤其重要）
                        unsafe {
                            w32::PostMessageW(hwnd, w32::WM_APP_JOB_DONE, WPARAM(0), LPARAM(0));
                        }
                    }
                    4 => dispatch(hwnd, Cmd::Exit),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        w32::WM_DROPFILES => {
            let files = shell::drop_files(windows::Win32::UI::Shell::HDROP(wp.0 as *mut std::ffi::c_void));
            if !files.is_empty() {
                let busy = STATE.with(|s| s.borrow().as_ref().map(|st| st.busy).unwrap_or(false));
                if busy {
                    with_state(|st| st.show_toast(&t("正在处理中，请稍候"), false));
                } else {
                    with_state(|st| st.add_files(files));
                }
            }
            LRESULT(0)
        }
        w32::WM_COMMAND => {
            let notif = ((wp.0 >> 16) & 0xFFFF) as u32;
            let id = (wp.0 & 0xFFFF) as usize;
            if notif == 0x0300 && id == EDIT_SEARCH_ID as usize {
                with_state(|st| {
                    let live = ui::get_edit_text(st.search_edit);
                    if live != st.search_query {
                        st.search_query = live;
                        st.drag_item = None;
                        st.drag_active = false;
                        st.ui.scroll_to_top(ui::wid("list_scroll"));
                        shell::invalidate(hwnd);
                    }
                });
            }
            LRESULT(0)
        }
        w32::WM_CTLCOLOREDIT => LRESULT(ui::handle_ctlcolor(wp, lp, (248, 250, 252), (15, 23, 42))),
        x if x == ui::WM_APP_EDIT_KEY => {
            let vk = wp.0 as u32;
            with_state(|st| {
                if vk == w32::VK_ESCAPE {
                    st.search_query.clear();
                    ui::set_edit_text(st.search_edit, "");
                    st.run_filter = RunFilter::All;
                    st.ui.scroll_to_top(ui::wid("list_scroll"));
                    unsafe {
                        w32::SetFocus(hwnd);
                    }
                    shell::invalidate(hwnd);
                } else if vk == w32::VK_RETURN {
                    unsafe {
                        w32::SetFocus(hwnd);
                    }
                    shell::invalidate(hwnd);
                }
            });
            LRESULT(0)
        }
        w32::WM_CTLCOLORSTATIC => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
        w32::WM_KEYDOWN => {
            let vk = wp.0 as u32;
            let ctrl = unsafe { (w32::GetKeyState(w32::VK_CONTROL) as u16 & 0x8000) != 0 };
            if ctrl && vk == 'O' as u32 {
                dispatch(hwnd, Cmd::AddApps);
            } else if ctrl && vk == 'F' as u32 {
                with_state(|st| {
                    ui::focus_edit(st.search_edit);
                    unsafe {
                        w32::SendMessageW(st.search_edit, w32::EM_SETSEL, WPARAM(0), LPARAM(-1));
                    }
                });
            }
            LRESULT(0)
        }
        w32::WM_QUERYENDSESSION => {
            with_state(|st| {
                st.exiting = true;
                crate::quit_flag::set();
                st.stop_status_timer();
                st.dispose_tray();
            });
            LRESULT(1)
        }
        w32::WM_CLOSE => {
            let exiting = STATE.with(|s| s.borrow().as_ref().map(|st| st.exiting).unwrap_or(true));
            if exiting {
                // 退出流程自己投递的 WM_CLOSE：交回默认处理真正销毁窗口
                unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) }
            } else {
                // Alt+F4、任务栏关闭等系统关闭路径也走统一的关闭行为（首次询问/托盘/退出）
                dispatch(hwnd, Cmd::CloseWindow);
                LRESULT(0)
            }
        }
        w32::WM_DESTROY => {
            with_state(|st| {
                st.stop_status_timer();
                st.unregister_hotkeys();
                st.dispose_tray();
            });
            STATE.with(|s| {
                *s.borrow_mut() = None;
            });
            unsafe {
                w32::PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

// ================= 主消息循环辅助 =================

pub fn handle_edit_key(msg: &MSG) -> bool {
    ui::intercept_edit_key(msg)
}

pub fn handle_tick() {
    let mut go = false;
    with_state(|st| {
        if st.restarting && std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() != Some("1") {
            st.restarting = false;
            go = true;
        }
    });
    if go {
        restart_for_language_change();
    }
}

#[allow(dead_code)]
fn _unused(_: RECT) {}