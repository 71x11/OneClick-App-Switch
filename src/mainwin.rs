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

mod render_impl;
mod commands;
pub use commands::*;
use commands::with_state;


const CLASS_MAIN: &str = "OneClickAppsRustMain";
const TIMER_STATUS: usize = 2;
const TIMER_TOAST: usize = 3;
const TIMER_TRIM: usize = 4;
const TIMER_AUTO: usize = 6;
const TIMER_BG_UPDATE: usize = 10;
const HOTKEY_OPEN_ALL: i32 = 101;
const HOTKEY_CLOSE_ALL: i32 = 102;
const EDIT_SEARCH_ID: u64 = 2001;
/// 心电图小图层是否需要持续播放（主窗口可见、未最小化、有应用运行或正在过渡）
static ECG_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 主消息循环里按约 60fps 驱动心电图小图层，不依赖主窗口整窗重绘
pub fn ecg_tick_if_due(last: &mut std::time::Instant) {
    if !ECG_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if last.elapsed() >= std::time::Duration::from_millis(16) {
        *last = std::time::Instant::now();
        with_state(|st| st.ui.gfx.ecg_render(ui::now_ms()));
    }
}

/// 供主消息循环计算下一次等待时长；不需要播放心电图时返回 INFINITE
pub fn ecg_wait_timeout_ms(last: &std::time::Instant) -> u32 {
    if !ECG_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
        return w32::INFINITE;
    }
    let elapsed = last.elapsed();
    let interval = std::time::Duration::from_millis(16);
    if elapsed >= interval {
        1
    } else {
        (interval - elapsed).as_millis().clamp(1, 16) as u32
    }
}

/// 拖动/缩放等模态循环里的心电图刷新入口（由 shell 的模态定时器调用）
pub fn ecg_modal_tick() {
    if ECG_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
        with_state(|st| st.ui.gfx.ecg_render(ui::now_ms()));
    }
}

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
const JOB_TASK_PROCS: u32 = 7;
const JOB_BG_UPDATE: u32 = 8;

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
struct ToastItem {
    id: u64,
    text: String,
    is_error: bool,
    born: u64,
    expires: u64,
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

#[derive(Clone)]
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

type PendingGameRestore = (Vec<AppEntry>, Vec<String>, String, Option<String>);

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
    // sonner 风格叠放提示
    toasts: Vec<ToastItem>,
    toast_seq: u64,
    /// 拖入文件后的落点高亮截止时间（ms）
    drop_flash_until: u64,
    /// 待弹出的启动失败对话框（在释放 STATE 借用后由窗口过程显示）
    pending_error_dialog: Option<(String, String)>,
    /// 每日自动检查更新是否已在本进程内检查过（跨进程通过配置目录 update_check.txt 按日期去重）
    daily_update_check_started: bool,
    /// 每日自动检查发现的新版本，在释放 STATE 借用后弹出更新窗口
    pending_auto_update: Option<crate::update::UpdateInfo>,
    /// 后台定时检查更新是否正在进行
    bg_update_checking: bool,
    /// 后台 3 小时检查更新的定时器是否已启动
    bg_update_timer_on: bool,
    /// 本次运行已通过系统通知提醒过的新版本号，避免同一版本每 3 小时重复打扰
    bg_update_notified_version: Option<String>,
    /// 已通过系统通知提醒的新版本信息；用户点击通知时打开更新窗口
    pending_notify_update: Option<crate::update::UpdateInfo>,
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
    pending_game_restore: Option<PendingGameRestore>,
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
    task_scan_inflight: bool,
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
    static STATE: RefCell<Option<MainState>> = const { RefCell::new(None) };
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
        for g in &cfg.games {
            // 游戏改为只按当前进程检测，启动时清掉旧版本可能残留的游戏进程轨迹
            crate::tracker::clear_key(&crate::tracker::entry_key(g));
        }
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
            toasts: Vec::new(),
            toast_seq: 0,
            drop_flash_until: 0,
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
            bg_update_checking: false,
            bg_update_timer_on: false,
            bg_update_notified_version: None,
            pending_notify_update: None,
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
            task_scan_inflight: false,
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

    /// 记录主窗口当前普通状态下的逻辑尺寸（DIP）；最小化/最大化时不覆盖
    fn capture_window_size(&mut self) {
        unsafe {
            if w32::IsIconic(self.hwnd) != 0 || w32::IsZoomed(self.hwnd) != 0 {
                return;
            }
            let mut r = RECT::default();
            if w32::GetWindowRect(self.hwnd, &mut r) != 0 {
                let dw = r.right - r.left;
                let dh = r.bottom - r.top;
                if dw > 0 && dh > 0 {
                    let scale = shell::dpi_scale(self.hwnd).max(0.5);
                    let lw = ((dw as f32) / scale).round() as i32;
                    let lh = ((dh as f32) / scale).round() as i32;
                    self.settings.window_width = lw.clamp(790, 10000);
                    self.settings.window_height = lh.clamp(590, 10000);
                }
            }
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
        let mut line = format!("[{}] 启动失败：{}\n", util::timestamp_local(), who);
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

    /// 首次关闭询问弹窗销毁前的收尾：先把主窗口隐藏到托盘 / 隐藏后退出，再关闭弹窗，
/// 避免弹窗先消失、主窗口还来不及隐藏而闪一下。
fn on_close_prompt_before_destroy(result: i32) {
    if result == w32::IDYES {
        apply_background_from_settings(true);
        with_state(|st| st.hide_to_tray());
    } else if result == w32::IDNO {
        apply_background_from_settings(false);
        with_state(|st| {
            st.exiting = true;
            crate::quit_flag::set();
            unsafe {
                w32::ShowWindow(st.hwnd, w32::SW_HIDE);
            }
            st.exit_application();
        });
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
        let now = ui::now_ms();
        let ms = ((message.chars().count() as u64) * 95).clamp(3200, 8000);
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.toasts.push(ToastItem {
            id: self.toast_seq,
            text: message.to_string(),
            is_error,
            born: now,
            expires: now + ms,
        });
        if self.toasts.len() > 3 {
            let remove = self.toasts.len() - 3;
            let removed: Vec<u64> = self.toasts.drain(0..remove).map(|t| t.id).collect();
            for id in removed {
                self.ui.forget_anim(ui::wid(&format!("toast_y_{}", id)));
            }
        }
        self.schedule_toast_timer();
        shell::invalidate(self.hwnd);
    }

    fn schedule_toast_timer(&mut self) {
        if self.toast_timer_on {
            unsafe {
                w32::KillTimer(self.hwnd, TIMER_TOAST);
            }
            self.toast_timer_on = false;
        }
        let Some(next) = self.toasts.iter().map(|t| t.expires).min() else { return };
        let now = ui::now_ms();
        let wait = next.saturating_sub(now).max(30).min(u32::MAX as u64) as u32;
        unsafe {
            w32::SetTimer(self.hwnd, TIMER_TOAST, wait, None);
        }
        self.toast_timer_on = true;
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
            self.stop_bg_update_timer();
            if !self.status_timer_on || self.status_ms != 1500 {
                self.stop_status_timer();
                self.start_status_timer(1500);
                self.request_refresh();
            }
            return;
        }
        self.start_bg_update_timer();
        self.stop_status_timer();
        let watch = (self.settings.game_mode && !self.games.is_empty()) || self.items.iter().any(|i| i.entry.auto_restart);
        if watch {
            self.start_status_timer(2200);
        }
    }

    fn start_bg_update_timer(&mut self) {
        if !self.bg_update_timer_on {
            unsafe {
                w32::SetTimer(self.hwnd, TIMER_BG_UPDATE, 3 * 60 * 60 * 1000, None);
            }
            self.bg_update_timer_on = true;
        }
    }

    fn stop_bg_update_timer(&mut self) {
        if self.bg_update_timer_on {
            unsafe {
                w32::KillTimer(self.hwnd, TIMER_BG_UPDATE);
            }
            self.bg_update_timer_on = false;
        }
    }

    fn trigger_background_update_check(&mut self) {
        if self.exiting || self.bg_update_checking || self.is_active_for_polling() {
            return;
        }
        self.bg_update_checking = true;
        crate::diag::log("后台定时检查更新：开始检查 GitHub 最新版本");
        shell::spawn_job(self.hwnd, JOB_BG_UPDATE, || Box::new(crate::update::check_latest()));
    }

    fn on_bg_update_done(&mut self) {
        if let Some(res) = shell::take_job::<Result<crate::update::UpdateInfo, String>>(self.hwnd, JOB_BG_UPDATE) {
            self.bg_update_checking = false;
            match *res {
                Ok(info) => {
                    let cur = crate::update::current_version().to_string();
                    if crate::update::is_newer(&info.version, &cur) {
                        crate::diag::log(&format!("后台定时检查更新：发现新版本 v{}（当前 v{}）", info.version, cur));
                        if !self.is_active_for_polling() {
                            self.notify_background_update(&info, &cur);
                        }
                    } else if crate::update::is_newer(&cur, &info.version) {
                        crate::diag::log(&format!(
                            "后台定时检查更新：GitHub 最新为 v{}，当前本地 v{}（本地版本更新，尚未发布）",
                            info.version, cur
                        ));
                    } else {
                        crate::diag::log(&format!("后台定时检查更新：已是最新版本（当前 v{}）", cur));
                    }
                }
                Err(e) => {
                    crate::diag::log(&format!("后台定时检查更新失败：{}", e));
                }
            }
        }
    }

    fn notify_background_update(&mut self, info: &crate::update::UpdateInfo, cur: &str) {
        if self.bg_update_notified_version.as_deref() == Some(info.version.as_str()) {
            return;
        }
        let title = t("应用一键开关 - 发现新版本");
        let msg = tf(
            "发现新版本 v{0}（当前 v{1}），点击此通知即可打开更新窗口",
            &[info.version.clone(), cur.to_string()],
        );
        if let Some(tr) = &self.tray {
            if tr.added {
                tr.balloon(&title, &msg, false);
                self.bg_update_notified_version = Some(info.version.clone());
                self.pending_notify_update = Some(info.clone());
                crate::diag::log(&format!("后台定时检查更新：已通过系统通知提醒新版本 v{}", info.version));
            }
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
                let push = |entry: &AppEntry, out: &mut Vec<Item>, seen: &mut Vec<String>| {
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

    fn enqueue_task_fires(&mut self, fires: Vec<tasks::TaskFire>) {
        for fire in fires {
            // 繁忙期间同一任务可能被轮询多次：按动作 + 分组 + 描述去重，避免重复堆积
            let dup = self.task_queue.iter().any(|q| q.action == fire.action && q.group == fire.group && q.desc == fire.desc);
            if !dup && self.task_queue.len() < 64 {
                self.task_queue.push(fire);
            }
        }
    }

    fn drain_task_queue(&mut self) {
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

    fn on_task_timer(&mut self) {
        if self.exiting {
            return;
        }
        self.task_engine.load_if_changed(false);
        if !self.task_engine.has_any() && self.task_queue.is_empty() {
            return;
        }
        let has_when = self.task_engine.has_when_tasks();
        // 即使正在批量操作（busy），也要轮询不依赖进程快照的定时 / 间隔任务，避免错过那一分钟导致当天漏执行
        if !self.busy && has_when && !self.task_scan_inflight {
            // 进程快照放到后台线程，避免界面线程卡顿；本轮先用 None 轮询定时与间隔任务
            self.task_scan_inflight = true;
            let hwnd = self.hwnd;
            shell::spawn_job(hwnd, JOB_TASK_PROCS, || Box::new(core::process_snapshot()));
        }
        let mut now = w32::SYSTEMTIME::default();
        unsafe {
            w32::GetLocalTime(&mut now);
        }
        // 正在扫描进程时先不评估 When 任务；定时 / 间隔任务照常评估
        let fires = self.task_engine.poll(&now, core::tick_ms() as i64, tasks::current_unix_ms(), None);
        self.enqueue_task_fires(fires);
        self.drain_task_queue();
    }

    fn on_task_scan_done(&mut self) {
        self.task_scan_inflight = false;
        let procs = shell::take_job::<Vec<core::ProcInfo>>(self.hwnd, JOB_TASK_PROCS);
        if self.exiting {
            return;
        }
        if let Some(procs) = procs {
            self.task_engine.load_if_changed(false);
            let mut now = w32::SYSTEMTIME::default();
            unsafe {
                w32::GetLocalTime(&mut now);
            }
            let fires = self.task_engine.poll(&now, core::tick_ms() as i64, tasks::current_unix_ms(), Some(&procs));
            self.enqueue_task_fires(fires);
        }
        self.drain_task_queue();
    }

    fn request_refresh(&mut self) {
        if self.refresh_inflight {
            self.refresh_pending = true;
            return;
        }
        let query: Vec<AppEntry> = self.items.iter().map(|i| i.entry.clone()).collect();
        let n_items = query.len();
        let mut game_query: Vec<AppEntry> = Vec::new();
        if self.settings.game_mode && !self.games.is_empty() {
            game_query = self.games.clone();
        }
        if query.is_empty() && game_query.is_empty() {
            self.game_any_running = false;
            return;
        }
        self.refresh_items_len = n_items;
        self.refresh_inflight = true;
        let hwnd = self.hwnd;
        shell::spawn_job(hwnd, JOB_REFRESH, move || {
            let mut flags = core::entries_running(&query);
            if !game_query.is_empty() {
                // 游戏检测只看当前游戏进程本身，避免历史轨迹/PID 复用把其他进程误认成游戏仍在运行
                flags.extend(core::entries_running_direct(&game_query));
            }
            Box::new(flags)
        });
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
            diag::log(&format!(
                "游戏模式：检测到游戏已启动，当前正在运行 {} 个应用，需要自动关闭 {} 个：{}",
                running_ids.len(),
                to_close.len(),
                to_close.iter().map(|e| e.name.clone()).collect::<Vec<_>>().join("、")
            ));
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
                diag::log("游戏模式：检测到游戏已退出，但当前没有进行中的游戏会话，无需恢复");
                return;
            }
            let ids = std::mem::take(&mut self.game_closed_ids);
            let entries = std::mem::take(&mut self.game_closed_entries);
            diag::log(&format!("游戏模式：检测到游戏已退出，准备恢复 {} 个之前关闭的应用", entries.len()));
            self.game_session_active = false;
            self.restore_closed_apps(entries, ids, t("游戏已退出，已自动重新打开 {0} 个之前正在运行的应用。"), None);
        }
    }

    fn restore_closed_apps(&mut self, entries: Vec<AppEntry>, ids: Vec<String>, fmt: String, empty_toast: Option<String>) {
        let to_open = core::select_entries_to_reopen(&entries, &ids);
        if to_open.is_empty() {
            diag::log(&format!("游戏模式：没有可恢复的应用（记录 {} 个，ID {} 个）", entries.len(), ids.len()));
            if let Some(m) = empty_toast {
                self.show_toast(&m, false);
            }
            return;
        }
        if self.busy {
            diag::log("游戏模式：当前正忙，已暂存恢复请求，空闲后立即恢复");
            self.pending_game_restore = Some((entries, ids, fmt, empty_toast));
            return;
        }
        diag::log(&format!(
            "游戏模式：开始恢复启动：{}",
            to_open.iter().map(|e| e.name.clone()).collect::<Vec<_>>().join("、")
        ));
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
            diag::log(&format!(
                "游戏模式：自动关闭应用完成：已关闭 {} 个，失败 {} 个，未运行 {} 个",
                res.closed, res.failed, res.not_running
            ));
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
            diag::log(&format!(
                "游戏模式：恢复启动完成：成功 {} 个，失败 {} 个，跳过 {} 个",
                res.started, res.failed, res.skipped
            ));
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
        let msg = tf("已从列表移除“{0}”（不会关闭或删除软件）", std::slice::from_ref(&removed.entry.name));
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
        shell::spawn_job(hwnd, JOB_START, move || Box::new(elevation::launch_entries_smart(&entries, single)));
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
                        msg = tf("检测到进程退出，已自动拉起：{0}", std::slice::from_ref(&ctx.name));
                        diag::log(&format!("自动拉起：{} 成功启动 {} 个", ctx.name, res.started));
                    } else if res.skipped > 0 && res.failed == 0 {
                        msg = tf("“{0}”已恢复运行", std::slice::from_ref(&ctx.name));
                    } else {
                        msg = tf("自动拉起“{0}”失败：{1}", &[ctx.name.clone(), first_error(&res.errors)]);
                        is_error = true;
                    }
                } else if ctx.single {
                    if res.started > 0 {
                        if ctx.silent {
                            msg = if ctx.tray {
                                tf("已在后台启动“{0}”，并驻留在右下角托盘", std::slice::from_ref(&ctx.name))
                            } else {
                                tf("已隐藏窗口启动“{0}”", std::slice::from_ref(&ctx.name))
                            };
                        } else {
                            msg = tf("已打开“{0}”", std::slice::from_ref(&ctx.name));
                        }
                    } else if res.skipped > 0 {
                        if res.focused > 0 {
                            msg = tf("“{0}”已经在运行，已切换到前台", std::slice::from_ref(&ctx.name));
                        } else {
                            msg = tf("“{0}”已经在运行", std::slice::from_ref(&ctx.name));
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
                        msg = tf("已取消关闭“{0}”", std::slice::from_ref(&ctx.name));
                    } else if res.closed > 0 {
                        msg = tf("已关闭“{0}”", std::slice::from_ref(&ctx.name));
                    } else if res.not_running > 0 {
                        msg = tf("“{0}”没有在运行", std::slice::from_ref(&ctx.name));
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
            if (!enabled || core::has_legacy_auto_start_value())
                && core::try_set_auto_start(true).is_err() {
                    self.settings.auto_start = false;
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
        self.capture_window_size();
        self.save_settings();
        self.close_settings_window();
        // 当前持有 STATE 借用时，WM_SHOWWINDOW 里的 try_borrow_mut 会失败；这里先显式重置动画状态
        self.anim_on = false;
        ECG_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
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
        // 退出前记住当前窗口大小，下次启动按上次关闭时的尺寸恢复
        self.capture_window_size();
        self.save_settings();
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
        self.toasts.clear();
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
