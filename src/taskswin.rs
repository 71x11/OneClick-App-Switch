// 定时 / 触发任务管理窗口：可视化添加、立即执行与删除任务
#![allow(dead_code)]
use crate::config::AppSettings;
use crate::core;
use crate::gfx::{Rect, HAlign, VAlign};
use crate::l10n::{self, t, tf};
use crate::mainwin;
use crate::shell::{self, CapCmd};
use crate::tasks;
use crate::theme::{self, Theme};
use crate::ui::{self, BtnIcon, BtnKind};
use crate::util::{file_name, from_wide};
use crate::w32;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use windows::core::PWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::HICON;

const CLASS_TASKS: &str = "OneClickAppsRustTasks";
const TIMER_STATUS: usize = 2;
const EDIT_TIME_ID: u64 = 101;
const EDIT_MIN_ID: u64 = 102;
const EDIT_PROC_ID: u64 = 103;
const JOB_PROCS: u32 = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FormKind {
    Daily,
    Every,
    When,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListAct {
    Run,
    Delete,
}

#[derive(Clone)]
struct ProcPick {
    exe: String,
    title: String,
}

struct Status {
    text: String,
    is_error: bool,
    at: u64,
    timer_on: bool,
}

struct TasksState {
    hwnd: HWND,
    owner: HWND,
    ui: ui::Ui,
    theme: Theme,
    defs: Vec<tasks::TaskDef>,
    groups: Vec<String>,
    form_kind: FormKind,
    form_action: tasks::TaskAction,
    form_group: Option<String>,
    form_when_running: bool,
    edit_time: HWND,
    edit_min: HWND,
    edit_proc: HWND,
    status: Option<Status>,
    t0: u64,
    entrance_anchor: (f32, f32),
    anim_on: bool,
    request_close: bool,
    scroll_ready: bool,
    active_field: Rect,
    picker_open: bool,
    picker_tab_all: bool,
    picker_entries: Vec<ProcPick>,
    procs_inflight: bool,
    procs_pending: bool,
    request_capture: bool,
}

thread_local! {
    static STATE: RefCell<Option<TasksState>> = const { RefCell::new(None) };
    static WIN: Cell<isize> = const { Cell::new(0) };
}

fn with_state<R>(f: impl FnOnce(&mut TasksState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        b.as_mut().map(f)
    })
}

pub fn notify_refresh() {
    let h = WIN.with(|w| w.get());
    if h != 0 {
        unsafe {
            w32::PostMessageW(HWND(h as *mut std::ffi::c_void), shell::WM_APP_REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn open(owner: HWND) -> Result<HWND, String> {
    let existing = WIN.with(|w| w.get());
    if existing != 0 {
        let h = HWND(existing as *mut std::ffi::c_void);
        unsafe {
            if w32::IsWindow(h) != 0 {
                w32::ShowWindow(h, w32::SW_SHOW);
                w32::SetForegroundWindow(h);
                return Ok(h);
            }
        }
        WIN.with(|w| w.set(0));
    }
    shell::register_class(CLASS_TASKS, wnd_proc, HICON(std::ptr::null_mut()), false);
    let settings = mainwin::settings_clone();
    let theme = Theme::from_settings(&settings);
    let style = w32::WS_POPUP | w32::WS_THICKFRAME | w32::WS_MINIMIZEBOX | w32::WS_MAXIMIZEBOX | w32::WS_SYSMENU | w32::WS_CLIPCHILDREN;
    let title = t("定时与触发任务");
    let hwnd = shell::create_window(CLASS_TASKS, &title, style, 0, 0, 0, 200, 200, owner);
    if hwnd.0.is_null() {
        return Err(t("创建任务管理窗口失败"));
    }
    let scale = shell::dpi_scale(hwnd);
    let work = shell::work_area_for_window(owner);
    let (w, h) = shell::clamp_size_to_work((840.0 * scale).round() as i32, (760.0 * scale).round() as i32, &work, 12);
    let (x, y) = shell::center_on_owner(owner, w, h);
    unsafe {
        w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), x, y, w, h, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
    }
    shell::set_min_size(hwnd, 660, 560);
    let mut ui = ui::Ui::new(hwnd)?;
    ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
    ui.reduce_motion = settings.reduce_motion;

    let edit_time = ui::create_edit(hwnd, EDIT_TIME_ID, scale, 13.0, 400);
    ui::register_edit(edit_time, hwnd, EDIT_TIME_ID);
    let edit_min = ui::create_edit(hwnd, EDIT_MIN_ID, scale, 13.0, 400);
    ui::register_edit(edit_min, hwnd, EDIT_MIN_ID);
    let edit_proc = ui::create_edit(hwnd, EDIT_PROC_ID, scale, 13.0, 400);
    ui::register_edit(edit_proc, hwnd, EDIT_PROC_ID);
    ui::set_edit_text(edit_time, "08:30");
    ui::set_edit_text(edit_min, "60");
    ui::set_edit_text(edit_proc, "msedge.exe");
    for (ed, cue) in [
        (edit_time, "08:30"),
        (edit_min, "60"),
        (edit_proc, "msedge.exe"),
    ] {
        let wc = crate::util::to_wide(cue);
        unsafe {
            w32::SendMessageW(ed, 0x0419 /* EM_SETLIMITTEXT */, WPARAM(120), LPARAM(0));
            w32::SendMessageW(ed, w32::EM_SETCUEBANNER, WPARAM(1), LPARAM(wc.as_ptr() as isize));
            ui::show_edit(ed, false);
        }
    }

    let (defs, invalid) = tasks::load_defs();
    let groups = mainwin::workspace_names();
    let status = if invalid > 0 {
        Some(Status {
            text: tf("已载入 {0} 条任务；另有 {1} 行格式无法识别，可点“编辑 tasks.txt…”修正", &[defs.len().to_string(), invalid.to_string()]),
            is_error: true,
            at: ui::now_ms(),
            timer_on: false,
        })
    } else {
        None
    };
    let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
    let st = TasksState {
        hwnd,
        owner,
        ui,
        theme,
        defs,
        groups,
        form_kind: FormKind::Daily,
        form_action: tasks::TaskAction::Open,
        form_group: None,
        form_when_running: true,
        edit_time,
        edit_min,
        edit_proc,
        status,
        t0: ui::now_ms(),
        entrance_anchor,
        anim_on: false,
        request_close: false,
        scroll_ready: false,
        active_field: Rect::new(0.0, 0.0, 0.0, 0.0),
        picker_open: false,
        picker_tab_all: false,
        picker_entries: Vec::new(),
        procs_inflight: false,
        procs_pending: false,
        request_capture: false,
    };
    STATE.with(|s| *s.borrow_mut() = Some(st));
    WIN.with(|w| w.set(hwnd.0 as isize));
    unsafe {
        w32::ShowWindow(hwnd, w32::SW_SHOW);
        w32::SetForegroundWindow(hwnd);
    }
    shell::invalidate(hwnd);
    Ok(hwnd)
}

// ---------------- 进程选择数据 ----------------

fn own_exe_name() -> String {
    let mut buf = [0u16; 1024];
    let n = unsafe {
        w32::GetModuleFileNameW(
            windows::Win32::Foundation::HMODULE(std::ptr::null_mut()),
            PWSTR(buf.as_mut_ptr()),
            buf.len() as u32,
        )
    };
    if n > 0 {
        file_name(&from_wide(&buf[..n as usize]))
    } else {
        String::new()
    }
}

fn window_class(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { w32::GetClassNameW(h, PWSTR(buf.as_mut_ptr()), buf.len() as i32) };
    if n > 0 {
        from_wide(&buf[..n as usize])
    } else {
        String::new()
    }
}

struct WinEnumCtx {
    self_pid: u32,
    items: Vec<(u32, String)>,
}

unsafe extern "system" fn enum_visible_windows(hwnd: HWND, lp: LPARAM) -> i32 {
    let ctx = &mut *(lp.0 as *mut WinEnumCtx);
    if w32::IsWindowVisible(hwnd) == 0 || w32::IsIconic(hwnd) != 0 {
        return 1;
    }
    let len = w32::GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return 1;
    }
    let cls = window_class(hwnd);
    if matches!(
        cls.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow" | "ForegroundStaging"
    ) {
        return 1;
    }
    let mut pid = 0u32;
    w32::GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 || pid == ctx.self_pid {
        return 1;
    }
    let mut buf = vec![0u16; (len + 2) as usize];
    let n = w32::GetWindowTextW(hwnd, PWSTR(buf.as_mut_ptr()), buf.len() as i32);
    if n <= 0 {
        return 1;
    }
    let title = from_wide(&buf[..n as usize]).trim().to_string();
    if title.is_empty() {
        return 1;
    }
    ctx.items.push((pid, title));
    1
}

fn collect_window_procs() -> Vec<ProcPick> {
    let self_pid = core::self_pid();
    let own = own_exe_name().to_ascii_lowercase();
    let snap = core::process_snapshot();
    let mut map: HashMap<u32, String> = HashMap::new();
    for p in snap {
        if p.pid == 0 || p.pid == self_pid {
            continue;
        }
        let exe = p.exe.trim();
        if exe.is_empty() || exe.to_ascii_lowercase() == own {
            continue;
        }
        map.insert(p.pid, exe.to_string());
    }
    let mut ctx = WinEnumCtx { self_pid, items: Vec::new() };
    unsafe {
        w32::EnumWindows(Some(enum_visible_windows), LPARAM(&mut ctx as *mut WinEnumCtx as isize));
    }
    let mut out: Vec<ProcPick> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (pid, title) in ctx.items {
        let Some(exe) = map.get(&pid).cloned() else { continue };
        if seen.iter().any(|s| s.eq_ignore_ascii_case(&exe)) {
            continue;
        }
        seen.push(exe.clone());
        out.push(ProcPick { exe, title });
    }
    out.sort_by_key(|a| a.exe.to_ascii_lowercase());
    out
}

fn collect_all_procs() -> Vec<ProcPick> {
    const SKIP: &[&str] = &[
        "system", "registry", "memory compression", "secure system", "idle", "smss.exe", "csrss.exe",
        "wininit.exe", "services.exe", "lsass.exe", "winlogon.exe", "dwm.exe", "fontdrvhost.exe",
        "conhost.exe", "svchost.exe", "taskhostw.exe", "taskhost.exe", "sihost.exe", "ctfmon.exe",
        "dllhost.exe", "runtimebroker.exe", "searchhost.exe", "startmenuexperiencehost.exe",
        "shellexperiencehost.exe", "applicationframehost.exe", "systemsettings.exe", "lockapp.exe",
        "textinputhost.exe", "wmiprvse.exe", "spoolsv.exe", "audiodg.exe", "msmpeng.exe",
        "securityhealthservice.exe", "nissrv.exe", "wudfhost.exe", "searchindexer.exe", "searchapp.exe",
        "smartscreen.exe", "backgroundtaskhost.exe", "compattelrunner.exe", "devicecensus.exe",
    ];
    let self_pid = core::self_pid();
    let own = own_exe_name().to_ascii_lowercase();
    let mut out: Vec<ProcPick> = Vec::new();
    for p in core::process_snapshot() {
        if p.pid == 0 || p.pid == self_pid {
            continue;
        }
        let exe = p.exe.trim().to_string();
        if exe.is_empty() {
            continue;
        }
        let low = exe.to_ascii_lowercase();
        if low == own || SKIP.contains(&low.as_str()) {
            continue;
        }
        if out.iter().any(|x| x.exe.eq_ignore_ascii_case(&exe)) {
            continue;
        }
        out.push(ProcPick { exe, title: String::new() });
    }
    out.sort_by_key(|a| a.exe.to_ascii_lowercase());
    out
}

/// 窗口捕获完成后回调：把捕获到的进程名填入输入框；None 表示未选中可用窗口
pub fn on_capture_result(exe: Option<String>) {
    with_state(|st| {
        st.form_kind = FormKind::When;
        match exe {
            Some(name) => {
                ui::set_edit_text(st.edit_proc, &name);
                st.picker_open = false;
                let msg = tf("已捕获进程：{0}", &[name]);
                st.set_status(&msg, false);
            }
            None => {
                let msg = t("没有捕获到应用窗口，请重新点击“捕获窗口”，拖动框选其他应用窗口");
                st.set_status(&msg, true);
            }
        }
        unsafe {
            if w32::IsWindow(st.hwnd) != 0 {
                w32::ShowWindow(st.hwnd, w32::SW_SHOW);
                w32::SetForegroundWindow(st.hwnd);
            }
        }
        shell::invalidate(st.hwnd);
    });
}

/// 用户按 Esc / 右键取消了窗口捕获
pub fn on_capture_cancel() {
    with_state(|st| {
        unsafe {
            if w32::IsWindow(st.hwnd) != 0 {
                w32::ShowWindow(st.hwnd, w32::SW_SHOW);
                w32::SetForegroundWindow(st.hwnd);
            }
        }
        shell::invalidate(st.hwnd);
    });
}

impl TasksState {
    fn set_status(&mut self, text: &str, is_error: bool) {
        let now = ui::now_ms();
        if let Some(s) = self.status.as_mut() {
            if s.timer_on {
                unsafe {
                    w32::KillTimer(self.hwnd, TIMER_STATUS);
                }
            }
        }
        let mut timer_on = false;
        if !is_error {
            unsafe {
                w32::SetTimer(self.hwnd, TIMER_STATUS, 4000, None);
            }
            timer_on = true;
        }
        self.status = Some(Status { text: text.to_string(), is_error, at: now, timer_on });
        shell::invalidate(self.hwnd);
    }

    fn desc_h(&mut self, text: &str, size: f32, weight: u32, width: f32) -> f32 {
        self.ui.wrapped_size(text, size, weight, width.max(20.0)).1
    }

    fn chip_items(&self) -> Vec<(Option<String>, String)> {
        let mut out: Vec<(Option<String>, String)> = Vec::new();
        out.push((None, t("当前列表").to_string()));
        let has_all = self.groups.iter().any(|g| g.eq_ignore_ascii_case("全部") || g.eq_ignore_ascii_case("all"));
        if !has_all {
            out.push((Some("全部".to_string()), t("全部").to_string()));
        }
        for g in &self.groups {
            if !out.iter().any(|(o, _)| o.as_deref() == Some(g.as_str())) {
                out.push((Some(g.clone()), g.clone()));
            }
        }
        out
    }

    /// 返回 (索引, 相对 x, 相对 y, 宽度) 列表与总高度
    fn chip_layout(&mut self, width: f32) -> (Vec<(usize, f32, f32, f32)>, f32) {
        let items = self.chip_items();
        let mut out = Vec::new();
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let gap = 8.0f32;
        let row_h = 32.0f32;
        for (i, (_, label)) in items.iter().enumerate() {
            let w = (self.ui.text_w(label, 12.0, 600) + 28.0).max(64.0);
            if x > 0.0 && x + w > width {
                x = 0.0;
                y += row_h + gap;
            }
            out.push((i, x, y, w));
            x += w + gap;
        }
        let h = if out.is_empty() { 0.0 } else { y + row_h };
        (out, h)
    }

    fn refresh_process_list(&mut self) {
        // 进程快照与枚举窗口放到后台线程，避免点击进程选择时卡住界面线程
        if self.procs_inflight {
            self.procs_pending = true;
            return;
        }
        self.procs_inflight = true;
        let all = self.picker_tab_all;
        shell::spawn_job(self.hwnd, JOB_PROCS, move || {
            let list = if all { collect_all_procs() } else { collect_window_procs() };
            Box::new((all, list))
        });
    }

    fn on_procs_done(&mut self) {
        self.procs_inflight = false;
        if let Some(res) = shell::take_job::<(bool, Vec<ProcPick>)>(self.hwnd, JOB_PROCS) {
            let (all, list) = *res;
            if self.picker_open && self.picker_tab_all == all {
                self.picker_entries = list;
            }
        }
        if self.procs_pending {
            self.procs_pending = false;
            self.refresh_process_list();
        }
        shell::invalidate(self.hwnd);
    }

    fn select_proc(&mut self, exe: &str) {
        ui::set_edit_text(self.edit_proc, exe);
        self.picker_open = false;
        let msg = tf("已选择进程：{0}", &[exe.to_string()]);
        self.set_status(&msg, false);
    }

    /// 进程选择面板内的芯片流式布局（相对面板内容区左侧 12px 处）
    fn picker_chip_layout(&mut self, ctl_w: f32) -> (Vec<(usize, f32, f32, f32)>, f32) {
        let inner_w = (ctl_w - 24.0).max(80.0);
        let names: Vec<String> = self.picker_entries.iter().map(|p| p.exe.clone()).collect();
        let mut out = Vec::new();
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let gap = 8.0f32;
        let row_h = 28.0f32;
        for (i, name) in names.iter().enumerate() {
            let w = (self.ui.text_w(name, 11.5, 600) + 26.0).max(64.0).min(inner_w);
            if x > 0.0 && x + w > inner_w {
                x = 0.0;
                y += row_h + gap;
            }
            out.push((i, x, y, w));
            x += w + gap;
        }
        let h = if out.is_empty() { 22.0 } else { y + row_h };
        (out, h)
    }

    fn picker_panel_h(&mut self, ctl_w: f32) -> f32 {
        let (_, chips_h) = self.picker_chip_layout(ctl_w);
        10.0 + 26.0 + 8.0 + chips_h + 12.0
    }

    /// 触发参数区域占用高度：进程触发多一行“输入框 + 选择进程 + 捕获窗口”，展开选择面板时再增加
    fn param_block_h(&mut self, ctl_w: f32) -> f32 {
        match self.form_kind {
            FormKind::When => {
                108.0 + if self.picker_open { self.picker_panel_h(ctl_w) + 8.0 } else { 0.0 }
            }
            _ => 58.0,
        }
    }

    fn form_card_h(&mut self, iw: f32) -> f32 {
        let lh15 = self.ui.line_h(15.0, 700);
        let desc = t("选择触发方式、执行动作和触发参数，然后点击“添加任务”");
        let dh = self.desc_h(&desc, 12.0, 400, iw);
        let ctl_w = (iw - 76.0).max(100.0);
        let (_, chips_h) = self.chip_layout(ctl_w);
        let param_h = self.param_block_h(ctl_w);
        14.0 + lh15 + 4.0 + dh + 12.0 + 34.0 + 10.0 + 34.0 + 10.0 + 32.0f32.max(chips_h) + 12.0 + param_h + 10.0 + 38.0 + 16.0
    }

    fn list_card_h(&mut self, iw: f32) -> f32 {
        let lh15 = self.ui.line_h(15.0, 700);
        let desc = t("任务保存在本机并在后台持续生效；可以立即执行验证效果，或删除不再需要的任务");
        let dh = self.desc_h(&desc, 12.0, 400, iw);
        let mut h = 14.0 + lh15 + 4.0 + dh + 12.0;
        if self.defs.is_empty() {
            h += 58.0 + 16.0;
        } else {
            let n = self.defs.len() as f32;
            h += n * 76.0 + (n - 1.0).max(0.0) * 10.0 + 16.0;
        }
        h
    }

    fn measure_total(&mut self, iw: f32) -> f32 {
        let f = self.form_card_h(iw);
        let l = self.list_card_h(iw);
        f + 12.0 + l + 12.0
    }

    fn parse_form(&mut self) -> Result<tasks::TaskDef, String> {
        let kind = match self.form_kind {
            FormKind::Daily => {
                let raw = ui::get_edit_text(self.edit_time);
                let s = raw.trim();
                let mut it = s.split(':');
                let (Some(hs), Some(ms), None) = (it.next(), it.next(), it.next()) else {
                    return Err(t("时间格式应为 HH:MM，例如 08:30").to_string());
                };
                let h: u32 = hs.trim().parse().map_err(|_| t("小时必须是 0-23 的数字").to_string())?;
                let m: u32 = ms.trim().parse().map_err(|_| t("分钟必须是 0-59 的数字").to_string())?;
                if h > 23 || m > 59 {
                    return Err(t("时间超出范围：小时 0-23，分钟 0-59").to_string());
                }
                tasks::TaskKind::Daily { hour: h as u16, minute: m as u16 }
            }
            FormKind::Every => {
                let raw = ui::get_edit_text(self.edit_min);
                let s = raw.trim();
                let n: u64 = s.parse().map_err(|_| t("间隔时间必须填写整数分钟数，例如 120").to_string())?;
                if n == 0 {
                    return Err(t("间隔分钟数必须大于 0").to_string());
                }
                if n > 43200 {
                    return Err(t("间隔分钟数不能超过 43200（30 天）").to_string());
                }
                tasks::TaskKind::Every { minutes: n }
            }
            FormKind::When => {
                let raw = ui::get_edit_text(self.edit_proc);
                let s = raw.trim().trim_matches('"');
                if s.is_empty() {
                    return Err(t("请填写要监视的进程名，例如 msedge.exe").to_string());
                }
                if s.chars().any(|c| c.is_whitespace()) {
                    return Err(t("进程名不能包含空格，只填程序文件名即可，例如 chrome.exe").to_string());
                }
                if s.chars().count() > 120 {
                    return Err(t("进程名太长").to_string());
                }
                tasks::TaskKind::When { running: self.form_when_running, proc_key: s.to_string() }
            }
        };
        Ok(tasks::TaskDef { kind, action: self.form_action, group: self.form_group.clone() })
    }

    fn add_task_from_form(&mut self) {
        let def = match self.parse_form() {
            Ok(d) => d,
            Err(e) => {
                self.set_status(&e, true);
                return;
            }
        };
        let line = def.to_line();
        if self.defs.iter().any(|d| d.to_line().eq_ignore_ascii_case(&line)) {
            self.set_status(&tf("该任务已存在：{0}", &[line]), true);
            return;
        }
        self.defs.push(def);
        match tasks::save_defs(&self.defs) {
            Ok(()) => {
                mainwin::reload_tasks_now();
                self.set_status(&tf("已添加任务：{0}，将自动生效", &[line]), false);
            }
            Err(e) => {
                self.defs.pop();
                self.set_status(&tf("保存任务失败：{0}", &[e]), true);
            }
        }
    }

    fn delete_task(&mut self, idx: usize) {
        if idx >= self.defs.len() {
            return;
        }
        let removed = self.defs.remove(idx);
        match tasks::save_defs(&self.defs) {
            Ok(()) => {
                mainwin::reload_tasks_now();
                self.set_status(&tf("已删除任务：{0}", &[removed.to_line()]), false);
            }
            Err(e) => {
                self.defs.insert(idx, removed);
                self.set_status(&tf("保存任务失败：{0}", &[e]), true);
            }
        }
    }

    fn run_task(&mut self, idx: usize) {
        let Some(def) = self.defs.get(idx).cloned() else { return };
        match mainwin::run_task_now(def.action, &def.group) {
            Ok(msg) => self.set_status(&msg, false),
            Err(msg) => self.set_status(&msg, true),
        }
    }

    /// 原生 EDIT 仅作为键盘/输入法接收器，缩成 1x1 藏在窗口背景处；输入内容由 D2D 绘制
    fn sync_native_edit(&mut self, edit: HWND, active: bool) {
        ui::show_edit(edit, active);
        if active {
            ui::position_edit(edit, Rect::new(200.0, 150.0, 1.0, 1.0), self.ui.scale);
        }
    }

    fn draw_field(&mut self, theme: &Theme, field: Rect) {
        self.ui.gfx.fill_round_rect(field, 10.0, theme::rgb(248, 250, 252));
        self.ui.gfx.stroke_round_rect(field, 10.0, theme.subtle_border, 1.0);
    }

    fn draw_field_text(&mut self, _theme: &Theme, field: Rect, edit: HWND, placeholder: &str) {
        let text = ui::get_edit_text(edit);
        let inner = Rect::new(field.x + 9.0, field.y, (field.w - 18.0).max(10.0), field.h);
        if text.is_empty() {
            self.ui.gfx.draw_text_in(inner, placeholder, 12.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
        } else {
            self.ui.gfx.draw_text_in(inner, &text, 13.0, 400, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
        }
        if ui::edit_has_focus(edit) {
            self.ui.request_anim();
            if (ui::now_ms() / 530).is_multiple_of(2) {
                let idx = ui::edit_caret_index(edit);
                let prefix = String::from_utf16_lossy(&text.encode_utf16().take(idx).collect::<Vec<u16>>());
                let pw = self.ui.text_w(&prefix, 13.0, 400);
                let cx = (inner.x + pw).min(inner.right() - 1.0);
                let lh = self.ui.line_h(13.0, 400);
                self.ui.gfx.fill_rect(Rect::new(cx, field.cy() - lh / 2.0, 1.4, lh), theme::TEXT_PRIMARY);
            }
        }
    }

    // ---------- 绘制 ----------
    fn frame(&mut self) {
        let now = ui::now_ms();
        self.ui.begin_frame(None);
        let lh15 = self.ui.line_h(15.0, 700);
        let theme = self.theme.clone();
        let hwnd = self.hwnd;
        let w = self.ui.width;
        let h = self.ui.height;
        let maximized = unsafe { w32::IsZoomed(hwnd) != 0 };

        shell::draw_window_background(&mut self.ui, &theme);
        shell::draw_glow(&mut self.ui, &theme, w - 60.0, 30.0, 210.0, theme.glow1);
        shell::draw_glow(&mut self.ui, &theme, 30.0, h - 20.0, 180.0, theme.glow2);
        let reduce = self.ui.reduce_motion;
        let (es, eo) = self.ui.entrance_scale_alpha(now, self.t0, reduce);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);
        let cap_title = t("定时与触发任务");
        match shell::caption(&mut self.ui, hwnd, &cap_title, true, maximized, theme::TEXT_SECONDARY) {
            CapCmd::Close => self.request_close = true,
            CapCmd::Minimize => unsafe {
                w32::ShowWindow(hwnd, w32::SW_SHOWMINIMIZED);
            },
            CapCmd::Maximize => unsafe {
                if w32::IsZoomed(hwnd) != 0 {
                    w32::ShowWindow(hwnd, w32::SW_RESTORE);
                } else {
                    w32::ShowWindow(hwnd, 3);
                }
            },
            CapCmd::None => {}
        }

        let slide = |delay: u64, offset: f32, ui: &mut ui::Ui| -> f32 {
            let _ = (delay, offset, ui);
            0.0
        };

        let root_x = 22.0;
        let root_w = w - 44.0;
        let mut y = shell::CAPTION_H + 18.0;

        // 头部
        let hy = slide(20, 8.0, &mut self.ui);
        {
            let title_lbl = t("定时与触发任务");
            self.ui.gfx.draw_text_in(Rect::new(root_x, y + hy, root_w * 0.65, 34.0), &title_lbl, 25.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let sub = t("可视化添加、立即执行或删除定时 / 进程触发任务，保存后自动生效");
            self.ui.gfx.draw_text_in(Rect::new(root_x, y + hy + 33.0, root_w * 0.8, 19.0), &sub, 12.5, 400, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, true);
            let badge_txt = tf("共 {0} 条任务", &[self.defs.len().to_string()]);
            let bw = self.ui.text_w(&badge_txt, 11.5, 600) + 22.0;
            let bh = self.ui.line_h(11.5, 600) + 10.0;
            let badge = Rect::new(root_x + root_w - bw, y + hy + 27.0 - bh / 2.0, bw, bh);
            self.ui.gfx.fill_round_rect(badge, 11.0, theme.accent_soft);
            self.ui.gfx.stroke_round_rect(badge, 11.0, theme.accent_soft_border, 1.0);
            self.ui.gfx.draw_text_in(badge, &badge_txt, 11.5, 600, theme.accent_text, HAlign::Center, VAlign::Center, false, false);
        }
        y += 54.0 + 16.0 - hy;

        let card_x = 22.0;
        let card_w = w - 22.0 - 34.0;
        let iw = card_w - 32.0;
        let footer_top = h - 16.0 - 38.0;
        let area = Rect::new(card_x, y, (w - 10.0 - card_x).max(100.0), (footer_top - 10.0 - y).max(60.0));
        let total = self.measure_total(iw);
        let sid = ui::wid("tasks_scroll");
        let off = self.ui.begin_scroll(sid, area, total, area.h, false);
        let ix = card_x + 16.0;
        let ctl_x = ix + 76.0;
        let ctl_w = (iw - 76.0).max(100.0);
        let mut cy = area.y - off;

        // ===== 新建任务卡片 =====
        let dy = slide(60, 12.0, &mut self.ui);
        cy += dy;
        {
            let form_h = self.form_card_h(iw);
            if cy < area.bottom() + 20.0 && cy + form_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, form_h), 20.0);
                let title_f = t("新建任务");
                let desc_f = t("选择触发方式、执行动作和触发参数，然后点击“添加任务”");
                let desc_h = self.desc_h(&desc_f, 12.0, 400, iw);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_f, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 4.0, iw, desc_h + 1.0), &desc_f, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let mut ry = cy + 14.0 + lh15 + 4.0 + desc_h + 12.0;

                // 触发方式
                self.ui.gfx.draw_text_in(Rect::new(ix, ry, 76.0, 34.0), &t("触发方式"), 12.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                let kinds = [(FormKind::Daily, t("每天定时")), (FormKind::Every, t("间隔执行")), (FormKind::When, t("进程触发"))];
                let bw = ((ctl_w - 16.0) / 3.0).max(60.0);
                for (k, (kind, label)) in kinds.iter().enumerate() {
                    let r = Rect::new(ctl_x + k as f32 * (bw + 8.0), ry, bw, 34.0);
                    let selected = self.form_kind == *kind;
                    let tk = if selected { BtnKind::Primary } else { BtnKind::Secondary };
                    let id = ui::wid(&format!("task_kind_{}", k));
                    let tip = match kind {
                        FormKind::Daily => t("每天到达指定时间时自动执行"),
                        FormKind::Every => t("每隔指定分钟数执行一次"),
                        FormKind::When => t("当指定进程启动或退出时执行"),
                    };
                    if self.ui.button_ex(&theme, id, r, label, 12.5, tk, BtnIcon::None, true, Some(tip.as_str())) {
                        self.form_kind = *kind;
                    }
                }
                ry += 34.0 + 10.0;

                // 执行动作
                self.ui.gfx.draw_text_in(Rect::new(ix, ry, 76.0, 34.0), &t("执行动作"), 12.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                let acts = [(tasks::TaskAction::Open, t("启动应用")), (tasks::TaskAction::Close, t("关闭应用"))];
                let aw = ((ctl_w - 10.0) / 2.0).max(60.0);
                for (k, (act, label)) in acts.iter().enumerate() {
                    let r = Rect::new(ctl_x + k as f32 * (aw + 10.0), ry, aw, 34.0);
                    let selected = self.form_action == *act;
                    let tk = if selected { BtnKind::Primary } else { BtnKind::Secondary };
                    let id = ui::wid(&format!("task_action_{}", k));
                    if self.ui.button_ex(&theme, id, r, label, 12.5, tk, BtnIcon::None, true, None) {
                        self.form_action = *act;
                    }
                }
                ry += 34.0 + 10.0;

                // 作用范围
                let (lay, chips_h) = self.chip_layout(ctl_w);
                self.ui.gfx.draw_text_in(Rect::new(ix, ry, 76.0, 32.0), &t("作用范围"), 12.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                let items = self.chip_items();
                for (idx, xrel, yrel, cw) in lay {
                    if idx >= items.len() {
                        continue;
                    }
                    let r = Rect::new(ctl_x + xrel, ry + yrel, cw, 32.0);
                    let (ref opt, ref label) = items[idx];
                    let selected = self.form_group == *opt;
                    let tk = if selected { BtnKind::Primary } else { BtnKind::Secondary };
                    let id = ui::wid(&format!("task_group_{}", idx));
                    let tip = match opt {
                        None => t("只操作主窗口当前列表里的应用"),
                        Some(g) if g == "全部" && !self.groups.iter().any(|x| x.eq_ignore_ascii_case("全部")) => t("操作所有分组以及游戏列表里的全部应用"),
                        Some(_) => t("只操作该分组里的应用"),
                    };
                    if self.ui.button_ex(&theme, id, r, label, 12.0, tk, BtnIcon::None, true, Some(tip.as_str())) {
                        self.form_group = opt.clone();
                    }
                }
                ry += 32.0f32.max(chips_h) + 12.0;

                // 触发参数
                self.ui.gfx.draw_text_in(Rect::new(ix, ry, 76.0, 34.0), &t("触发参数"), 12.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                let dummy = Rect::new(-1000.0, -1000.0, 10.0, 10.0);
                let mut time_field = dummy;
                let mut min_field = dummy;
                let mut proc_field = dummy;
                let mut toggle_pick = false;
                let mut switch_tab: Option<bool> = None;
                let mut refresh_pick = false;
                let mut picked_exe: Option<String> = None;
                let mut want_capture = false;
                match self.form_kind {
                    FormKind::Daily => {
                        time_field = Rect::new(ctl_x, ry + 1.0, 120.0, 32.0);
                        self.draw_field(&theme, time_field);
                        self.draw_field_text(&theme, time_field, self.edit_time, "08:30");
                        self.ui.gfx.draw_text_in(Rect::new(time_field.right() + 12.0, ry, ctl_w - 132.0, 34.0), &t("每天到达该时间时执行（24 小时制，本机时间）"), 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Center, false, true);
                    }
                    FormKind::Every => {
                        min_field = Rect::new(ctl_x, ry + 1.0, 110.0, 32.0);
                        self.draw_field(&theme, min_field);
                        self.draw_field_text(&theme, min_field, self.edit_min, "60");
                        self.ui.gfx.draw_text_in(Rect::new(min_field.right() + 12.0, ry, ctl_w - 122.0, 34.0), &t("每隔多少分钟执行一次（最小 1 分钟）"), 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Center, false, true);
                    }
                    FormKind::When => {
                        // 第一行：进程启动 / 退出
                        let modes = [(true, t("进程启动时")), (false, t("进程退出时"))];
                        let mw = (self.ui.text_w(&t("进程启动时"), 12.0, 600) + 28.0).max(100.0);
                        for (k, (running, label)) in modes.iter().enumerate() {
                            let r = Rect::new(ctl_x + k as f32 * (mw + 8.0), ry, mw, 34.0);
                            let selected = self.form_when_running == *running;
                            let tk = if selected { BtnKind::Primary } else { BtnKind::Secondary };
                            let id = ui::wid(&format!("task_when_{}", k));
                            if self.ui.button_ex(&theme, id, r, label, 12.0, tk, BtnIcon::None, true, None) {
                                self.form_when_running = *running;
                            }
                        }
                        self.ui.gfx.draw_text_in(Rect::new(ctl_x + 2.0 * (mw + 8.0) + 6.0, ry, (ctl_w - 2.0 * (mw + 8.0) - 6.0).max(40.0), 34.0), &t("当该进程启动或退出时执行任务"), 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Center, false, true);
                        // 第二行：进程名输入框 + 选择进程 + 捕获窗口
                        let row2 = ry + 42.0;
                        proc_field = Rect::new(ctl_x, row2 + 1.0, 220.0, 32.0);
                        self.draw_field(&theme, proc_field);
                        self.draw_field_text(&theme, proc_field, self.edit_proc, "msedge.exe");
                        let choose_lbl = if self.picker_open { t("收起列表") } else { t("选择进程") };
                        let choose_r = Rect::new(proc_field.right() + 8.0, row2, 112.0, 34.0);
                        if self.ui.button_ex(
                            &theme,
                            ui::wid("btn_task_proc_pick"),
                            choose_r,
                            &choose_lbl,
                            12.0,
                            BtnKind::Secondary,
                            BtnIcon::None,
                            true,
                            Some(&t("从正在运行的应用和进程中选择，自动填入进程名")),
                        ) {
                            toggle_pick = true;
                        }
                        let cap_r = Rect::new(choose_r.right() + 8.0, row2, 112.0, 34.0);
                        if self.ui.button_ex(
                            &theme,
                            ui::wid("btn_task_proc_capture"),
                            cap_r,
                            &t("捕获窗口"),
                            12.0,
                            BtnKind::Secondary,
                            BtnIcon::None,
                            true,
                            Some(&t("按住鼠标拖动框选任意应用窗口，松开后自动获取它的进程名")),
                        ) {
                            want_capture = true;
                        }
                        self.ui.gfx.draw_text_in(Rect::new(ctl_x, ry + 82.0, ctl_w, 18.0), &t("可在上方选择正在运行的进程，或点“捕获窗口”拖动框选；进程名不区分大小写，如 msedge.exe"), 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Center, false, true);

                        // 展开的进程选择面板
                        if self.picker_open {
                            let py = ry + 108.0;
                            let panel_h = self.picker_panel_h(ctl_w);
                            let panel = Rect::new(ctl_x, py, ctl_w, panel_h);
                            self.ui.gfx.fill_round_rect(panel, 12.0, theme::rgb(248, 250, 252));
                            self.ui.gfx.stroke_round_rect(panel, 12.0, theme.subtle_border, 1.0);
                            // 顶部标签与刷新按钮
                            let tabs_y = py + 10.0;
                            let tab1_w = (self.ui.text_w(&t("窗口应用"), 11.5, 600) + 28.0).max(88.0);
                            let tab2_w = (self.ui.text_w(&t("全部进程"), 11.5, 600) + 28.0).max(88.0);
                            let tab1 = Rect::new(panel.x + 12.0, tabs_y, tab1_w, 26.0);
                            let tab2 = Rect::new(tab1.right() + 6.0, tabs_y, tab2_w, 26.0);
                            let tab_tk1 = if !self.picker_tab_all { BtnKind::Primary } else { BtnKind::Secondary };
                            let tab_tk2 = if self.picker_tab_all { BtnKind::Primary } else { BtnKind::Secondary };
                            if self.ui.button_ex(&theme, ui::wid("task_proc_tab_win"), tab1, &t("窗口应用"), 11.5, tab_tk1, BtnIcon::None, true, Some(&t("只列出当前拥有可见窗口的应用")))
                                && self.picker_tab_all {
                                    switch_tab = Some(false);
                                }
                            if self.ui.button_ex(&theme, ui::wid("task_proc_tab_all"), tab2, &t("全部进程"), 11.5, tab_tk2, BtnIcon::None, true, Some(&t("列出当前所有正在运行的进程（已过滤系统后台进程）")))
                                && !self.picker_tab_all {
                                    switch_tab = Some(true);
                                }
                            let ref_r = Rect::new(panel.right() - 12.0 - 64.0, tabs_y, 64.0, 26.0);
                            if self.ui.button_ex(&theme, ui::wid("task_proc_refresh"), ref_r, &t("刷新"), 11.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("重新扫描当前正在运行的进程"))) {
                                refresh_pick = true;
                            }
                            let entries = self.picker_entries.clone();
                            let chips_y = py + 10.0 + 26.0 + 8.0;
                            if entries.is_empty() {
                                let msg = t("没有扫描到可选的进程，请点击“刷新”或使用“捕获窗口”");
                                self.ui.gfx.draw_text_in(Rect::new(panel.x + 12.0, chips_y, panel.w - 24.0, 22.0), &msg, 11.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
                            } else {
                                let (lay, _chips_h) = self.picker_chip_layout(ctl_w);
                                for (idx, xrel, yrel, cw) in lay {
                                    if idx >= entries.len() {
                                        continue;
                                    }
                                    let r = Rect::new(panel.x + 12.0 + xrel, chips_y + yrel, cw, 28.0);
                                    let tip = if entries[idx].title.is_empty() {
                                        entries[idx].exe.clone()
                                    } else {
                                        format!("{} · {}", entries[idx].exe, entries[idx].title)
                                    };
                                    let id = ui::wid(&format!("task_proc_pick_{}_{}", if self.picker_tab_all { 1 } else { 0 }, idx));
                                    if self.ui.button_ex(&theme, id, r, &entries[idx].exe, 11.5, BtnKind::Secondary, BtnIcon::None, true, Some(tip.as_str())) {
                                        picked_exe = Some(entries[idx].exe.clone());
                                    }
                                }
                            }
                        }
                    }
                }
                if toggle_pick {
                    self.picker_open = !self.picker_open;
                    if self.picker_open {
                        self.picker_tab_all = false;
                        self.picker_entries.clear();
                        self.refresh_process_list();
                    }
                }
                if let Some(all) = switch_tab {
                    self.picker_tab_all = all;
                    self.picker_entries.clear();
                    self.refresh_process_list();
                    shell::invalidate(self.hwnd);
                } else if refresh_pick {
                    self.refresh_process_list();
                    shell::invalidate(self.hwnd);
                }
                if let Some(exe) = picked_exe {
                    self.select_proc(&exe);
                }
                if want_capture {
                    self.request_capture = true;
                }
                self.active_field = match self.form_kind {
                    FormKind::Daily => time_field,
                    FormKind::Every => min_field,
                    FormKind::When => proc_field,
                };
                let clip = area;
                let in_clip = self.active_field.y >= clip.y - 2.0 && self.active_field.bottom() <= clip.bottom() + 2.0;
                self.active_field = if in_clip { self.active_field } else { Rect::new(-1000.0, -1000.0, 10.0, 10.0) };
                self.sync_native_edit(self.edit_time, self.form_kind == FormKind::Daily && in_clip);
                self.sync_native_edit(self.edit_min, self.form_kind == FormKind::Every && in_clip);
                self.sync_native_edit(self.edit_proc, self.form_kind == FormKind::When && in_clip);
                let param_h = self.param_block_h(ctl_w);
                ry += param_h + 10.0;

                // 添加按钮
                let add_lbl = t("添加任务");
                let add_w = 132.0;
                let add_r = Rect::new(ix + iw - add_w, ry, add_w, 38.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, ry, (iw - add_w - 12.0).max(40.0), 38.0), &t("提示：在输入框中按 Enter 也可以快速添加"), 11.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
                if self.ui.button_ex(&theme, ui::wid("btn_task_add"), add_r, &add_lbl, 13.0, BtnKind::Primary, BtnIcon::None, true, Some(&t("把当前表单配置保存为一条任务并立即生效"))) {
                    self.add_task_from_form();
                }
            } else {
                self.active_field = Rect::new(-1000.0, -1000.0, 10.0, 10.0);
                ui::show_edit(self.edit_time, false);
                ui::show_edit(self.edit_min, false);
                ui::show_edit(self.edit_proc, false);
            }
            cy += form_h + 12.0 - dy;
        }

        // ===== 已添加任务卡片 =====
        let dy = slide(130, 12.0, &mut self.ui);
        cy += dy;
        let mut acts: Vec<(usize, ListAct)> = Vec::new();
        {
            let list_h = self.list_card_h(iw);
            if cy < area.bottom() + 20.0 && cy + list_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, list_h), 20.0);
                let title_l = tf("已添加任务（{0}）", &[self.defs.len().to_string()]);
                let desc_l = t("任务保存在本机并在后台持续生效；可以立即执行验证效果，或删除不再需要的任务");
                let desc_h = self.desc_h(&desc_l, 12.0, 400, iw);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_l, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 4.0, iw, desc_h + 1.0), &desc_l, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let mut ry = cy + 14.0 + lh15 + 4.0 + desc_h + 12.0;
                if self.defs.is_empty() {
                    let empty = Rect::new(ix, ry, iw, 58.0);
                    self.ui.gfx.fill_round_rect(empty, 14.0, theme.subtle);
                    self.ui.gfx.stroke_round_rect(empty, 14.0, theme.subtle_border, 1.0);
                    self.ui.gfx.draw_text_in(empty, &t("还没有任务，在上方选择条件后点击“添加任务”即可创建第一条"), 12.0, 400, theme::TEXT_TERTIARY, HAlign::Center, VAlign::Center, false, true);
                } else {
                    let n = self.defs.len();
                    for idx in 0..n {
                        let def = self.defs[idx].clone();
                        let row = Rect::new(ix, ry, iw, 76.0);
                        self.ui.gfx.fill_round_rect(row, 14.0, theme.subtle);
                        self.ui.gfx.stroke_round_rect(row, 14.0, theme.subtle_border, 1.0);
                        let tile = Rect::new(row.x + 12.0, row.cy() - 19.0, 38.0, 38.0);
                        self.ui.gfx.fill_round_rect(tile, 12.0, theme.accent_soft);
                        self.ui.gfx.stroke_round_rect(tile, 12.0, theme.accent_soft_border, 1.0);
                        let glyph = match def.kind {
                            tasks::TaskKind::Daily { .. } => if l10n::is_english() { "D" } else { "时" },
                            tasks::TaskKind::Every { .. } => if l10n::is_english() { "I" } else { "隔" },
                            tasks::TaskKind::When { running: true, .. } => if l10n::is_english() { "S" } else { "启" },
                            tasks::TaskKind::When { running: false, .. } => if l10n::is_english() { "E" } else { "退" },
                        };
                        self.ui.gfx.draw_text_in(tile, glyph, 15.0, 700, theme.accent, HAlign::Center, VAlign::Center, false, false);
                        let del_w = 68.0;
                        let run_w = 92.0;
                        let btns_w = del_w + 8.0 + run_w + 12.0;
                        let text_x = tile.right() + 12.0;
                        let text_w = (row.right() - btns_w - text_x).max(80.0);
                        let ttl = format!("{} · {} · {}", def.kind_label(), def.action_label(), def.group_label());
                        self.ui.gfx.draw_text_in(Rect::new(text_x, row.y + 12.0, text_w, 22.0), &ttl, 13.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
                        let sub = def.to_line();
                        self.ui.gfx.draw_text_in(Rect::new(text_x, row.y + 37.0, text_w, 18.0), &sub, 11.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
                        let del_r = Rect::new(row.right() - 12.0 - del_w, row.cy() - 16.0, del_w, 32.0);
                        let run_r = Rect::new(del_r.x - 8.0 - run_w, row.cy() - 16.0, run_w, 32.0);
                        if self.ui.button_ex(&theme, ui::wid(&format!("task_run_{}", idx)), run_r, &t("立即执行"), 12.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("不等待触发条件，马上启动或关闭该任务范围内的应用"))) {
                            acts.push((idx, ListAct::Run));
                        }
                        if self.ui.button_ex(&theme, ui::wid(&format!("task_del_{}", idx)), del_r, &t("删除"), 12.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("从任务列表和 tasks.txt 中移除此任务"))) {
                            acts.push((idx, ListAct::Delete));
                        }
                        ry += 76.0 + 10.0;
                    }
                }
            }
        }
        for (idx, act) in acts {
            match act {
                ListAct::Run => self.run_task(idx),
                ListAct::Delete => self.delete_task(idx),
            }
        }
        self.ui.end_scroll(&theme, sid);

        // ===== 底部状态与完成 =====
        let dy2 = slide(180, 8.0, &mut self.ui);
        {
            let fy = footer_top + dy2;
            let done_lbl = t("完成");
            let dw = (self.ui.text_w(&done_lbl, 13.0, 600) + 36.0).max(92.0);
            let done_r = Rect::new(root_x + root_w - dw, fy, dw, 38.0);
            let (text, color, alpha) = match &self.status {
                Some(s) => {
                    let el = now.saturating_sub(s.at) as f32;
                    let a = if self.ui.reduce_motion { 1.0 } else { (el / 180.0).clamp(0.0, 1.0) };
                    if a < 1.0 {
                        self.ui.request_anim();
                    }
                    let c = if s.is_error { theme::DANGER } else { theme.accent_text };
                    (s.text.clone(), c, a)
                }
                None => (t("修改后立即生效，任务配置保存在本机").to_string(), theme::TEXT_TERTIARY, 1.0),
            };
            let st_w = (done_r.x - 12.0 - root_x).max(40.0);
            self.ui.gfx.draw_text_in(Rect::new(root_x, fy, st_w, 38.0), &text, 11.5, 400, theme::with_a_f(color, alpha), HAlign::Left, VAlign::Center, false, true);
            if self.ui.button_ex(&theme, ui::wid("btn_tasks_done"), done_r, &done_lbl, 13.0, BtnKind::Primary, BtnIcon::None, true, None) {
                self.request_close = true;
            }
        }

        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(hwnd, animating, self.ui.fast_anim_active(), &mut self.anim_on);
    }
}

fn render(hwnd: HWND) {
    let (close, capture) = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return (false, false),
        };
        let Some(st) = b.as_mut() else { return (false, false) };
        st.frame();
        (st.request_close, st.request_capture)
    });
    if close {
        unsafe {
            w32::DestroyWindow(hwnd);
        }
        return;
    }
    if capture {
        // 状态借用释放后再启动全屏捕获遮罩，避免窗口消息重入时二次借用
        STATE.with(|s| {
            if let Ok(mut b) = s.try_borrow_mut() {
                if let Some(st) = b.as_mut() {
                    st.request_capture = false;
                }
            }
        });
        crate::capture::start(hwnd);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        w32::WM_NCCALCSIZE => shell::nc_calc_size(hwnd, wp, lp),
        w32::WM_ENTERSIZEMOVE => {
            shell::start_modal_anim_pump(hwnd);
            LRESULT(0)
        }
        w32::WM_EXITSIZEMOVE => {
            shell::stop_modal_anim_pump(hwnd);
            LRESULT(0)
        }
        w32::WM_NCACTIVATE => LRESULT(1),
        w32::WM_GETMINMAXINFO => shell::min_max_info(hwnd, lp),
        w32::WM_NCHITTEST => {
            let w = STATE.with(|s| {
                s.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref().map(|st| st.ui.width))
                    .unwrap_or(840.0)
            });
            let ex = shell::caption_excludes(w, true);
            shell::hit_test(hwnd, lp, true, &ex)
        }
        w32::WM_ERASEBKGND => LRESULT(1),
        w32::WM_PAINT => unsafe {
            let mut ps = std::mem::zeroed();
            w32::BeginPaint(hwnd, &mut ps);
            render(hwnd);
            w32::EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        w32::WM_SIZE => {
            shell::apply_rounded_corners(hwnd);
            with_state(|st| st.ui.on_resize());
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_DPICHANGED => {
            let rc = lp.0 as *const windows::Win32::Foundation::RECT;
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
            shell::ensure_window_visible(hwnd);
            shell::apply_rounded_corners(hwnd);
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_MOUSEMOVE => {
            with_state(|st| {
                if shell::mouse_move(hwnd, &mut st.ui, lp) {
                    shell::invalidate(hwnd);
                }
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
                unsafe {
                    let m = st.ui.mouse;
                    let hit = st.active_field.contains(m.0, m.1);
                    let ed = match st.form_kind {
                        FormKind::Daily => st.edit_time,
                        FormKind::Every => st.edit_min,
                        FormKind::When => st.edit_proc,
                    };
                    if hit {
                        w32::SetFocus(ed);
                    } else if w32::GetFocus() != st.hwnd {
                        w32::SetFocus(st.hwnd);
                    }
                    w32::SetCapture(st.hwnd);
                }
                shell::invalidate(st.hwnd);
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
        w32::WM_COMMAND => {
            let notif = ((wp.0 >> 16) & 0xFFFF) as u32;
            let id = wp.0 & 0xFFFF;
            // 输入框内容变化（EN_CHANGE）时立即重绘自绘文字与光标
            if notif == 0x0300 && (id == EDIT_TIME_ID as usize || id == EDIT_MIN_ID as usize || id == EDIT_PROC_ID as usize) {
                shell::invalidate(hwnd);
            }
            LRESULT(0)
        }
        w32::WM_CTLCOLOREDIT => LRESULT(ui::handle_ctlcolor(wp, lp, (248, 250, 252), (15, 23, 42))),
        x if x == ui::WM_APP_EDIT_KEY => {
            let vk = wp.0 as u32;
            with_state(|st| {
                if vk == w32::VK_ESCAPE {
                    unsafe {
                        w32::SetFocus(st.hwnd);
                    }
                } else if vk == w32::VK_RETURN {
                    st.add_task_from_form();
                }
            });
            LRESULT(0)
        }
        w32::WM_TIMER => {
            let id = wp.0;
            if id == TIMER_STATUS {
                unsafe {
                    w32::KillTimer(hwnd, TIMER_STATUS);
                }
                with_state(|st| {
                    if let Some(s) = st.status.as_mut() {
                        s.timer_on = false;
                    }
                    st.status = None;
                    shell::invalidate(hwnd);
                });
            } else if id == shell::TIMER_ANIM {
                shell::anim_invalidate(hwnd);
            }
            LRESULT(0)
        }
        x if x == shell::WM_APP_REFRESH => {
            with_state(|st| {
                let s: AppSettings = mainwin::settings_clone();
                st.theme = Theme::from_settings(&s);
                st.ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &st.theme);
                st.ui.reduce_motion = s.reduce_motion;
                st.groups = mainwin::workspace_names();
                let (defs, _inv) = tasks::load_defs();
                st.defs = defs;
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        x if x == w32::WM_APP_JOB_DONE => {
            with_state(|st| st.on_procs_done());
            LRESULT(0)
        }
        w32::WM_CLOSE => {
            with_state(|st| st.request_close = true);
            render(hwnd);
            LRESULT(0)
        }
        w32::WM_DESTROY => {
            shell::drop_jobs_for_window(hwnd);
            let owner = STATE.with(|s| s.borrow().as_ref().map(|st| st.owner).unwrap_or(HWND(std::ptr::null_mut())));
            STATE.with(|s| {
                *s.borrow_mut() = None;
            });
            WIN.with(|w| w.set(0));
            unsafe {
                if !owner.0.is_null() && w32::IsWindow(owner) != 0 {
                    shell::invalidate(owner);
                }
                let mh = mainwin::hwnd();
                if !mh.0.is_null() {
                    shell::invalidate(mh);
                }
            }
            LRESULT(0)
        }
        _ => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
    }
}