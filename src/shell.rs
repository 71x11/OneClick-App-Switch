// 公共窗口基础设施：注册窗口类、无边框标题栏、命中测试、消息辅助、后台任务队列、原生文件对话框
#![allow(dead_code)]
#![allow(clippy::too_many_arguments)]
use crate::gfx::Rect;
use crate::theme::{self, Color, Theme};
use crate::ui::{self, CursorKind, Ui};
use crate::util::{from_wide, from_wide_ptr, to_wide};
use crate::w32;
use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{HICON, MINMAXINFO, WNDCLASSEXW};

pub const CAPTION_H: f32 = 32.0;
pub const RESIZE_BORDER: f32 = 6.0;
pub const WM_APP_REFRESH: u32 = w32::WM_APP + 20;
pub const WM_APP_SHOW_MAIN: u32 = w32::WM_APP + 21;
pub const WM_APP_COMMAND: u32 = w32::WM_APP + 22;
pub const TIMER_ANIM: usize = 1;

pub type JobPayload = Box<dyn Any + Send>;

static JOBS: Mutex<Vec<(u64, isize, u32, JobPayload)>> = Mutex::new(Vec::new());
static NEXT_JOB_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static MINSIZE: RefCell<HashMap<isize, (i32, i32)>> = RefCell::new(HashMap::new());
}

pub fn spawn_job(hwnd: HWND, job: u32, f: impl FnOnce() -> JobPayload + Send + 'static) {
    let key = hwnd.0 as isize;
    std::thread::spawn(move || {
        let payload = f();
        let id = NEXT_JOB_ID.fetch_add(1, Ordering::Relaxed);
        {
            let mut q = JOBS.lock().unwrap_or_else(|e| e.into_inner());
            q.push((id, key, job, payload));
        }
        let ok = unsafe {
            w32::PostMessageW(HWND(key as *mut std::ffi::c_void), w32::WM_APP_JOB_DONE, WPARAM(job as usize), LPARAM(0))
        };
        if ok == 0 {
            // 目标窗口已销毁：立刻回收结果，避免后台任务对象一直滞留在队列里
            let mut q = JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = q.iter().position(|(jid, _, _, _)| *jid == id) {
                q.remove(pos);
            }
        }
    });
}

pub fn take_job<T: 'static>(hwnd: HWND, job: u32) -> Option<Box<T>> {
    let mut q = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    let key = hwnd.0 as isize;
    if let Some(pos) = q.iter().position(|(_, h, j, _)| *h == key && *j == job) {
        let (_, _, _, p) = q.remove(pos);
        return p.downcast::<T>().ok();
    }
    None
}

/// 窗口销毁时清理所有投递给它、但尚未被取走的后台任务结果。
pub fn drop_jobs_for_window(hwnd: HWND) {
    let key = hwnd.0 as isize;
    let mut q = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    q.retain(|(_, h, _, _)| *h != key);
}

pub fn hinst() -> HINSTANCE {
    unsafe {
        let hm = w32::GetModuleHandleW(PCWSTR::null());
        HINSTANCE(hm.0)
    }
}

pub fn register_class(name: &str, proc: w32::WndProc, icon: HICON, with_dblclks: bool) {
    unsafe {
        let wname = to_wide(name);
        let cursor = w32::LoadCursorW(HINSTANCE(std::ptr::null_mut()), w32::IDC_ARROW);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(w32::CS_HREDRAW | w32::CS_VREDRAW | if with_dblclks { w32::CS_DBLCLKS } else { 0 }),
            lpfnWndProc: Some(proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst(),
            hIcon: icon,
            hCursor: cursor,
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(std::ptr::null_mut()),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(wname.as_ptr()),
            hIconSm: icon,
        };
        w32::RegisterClassExW(&wc);
    }
}

pub fn set_min_size(hwnd: HWND, w: i32, h: i32) {
    // 以 DIP 为单位保存，WM_GETMINMAXINFO 时按当前所在显示器的 DPI 实时换算
    MINSIZE.with(|m| m.borrow_mut().insert(hwnd.0 as isize, (w, h)));
}

pub fn remove_min_size(hwnd: HWND) {
    MINSIZE.with(|m| m.borrow_mut().remove(&(hwnd.0 as isize)));
}

#[repr(C)]
struct MonitorInfo {
    cb_size: u32,
    rc_monitor: RECT,
    rc_work: RECT,
    dw_flags: u32,
}

fn monitor_work_rect(mon: *mut c_void) -> Option<RECT> {
    if mon.is_null() {
        return None;
    }
    unsafe {
        let mut mi = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
            rc_monitor: RECT::default(),
            rc_work: RECT::default(),
            dw_flags: 0,
        };
        if w32::GetMonitorInfoW(mon, &mut mi as *mut MonitorInfo as *mut c_void) != 0 && mi.rc_work.right > mi.rc_work.left && mi.rc_work.bottom > mi.rc_work.top {
            Some(mi.rc_work)
        } else {
            None
        }
    }
}

fn primary_work_rect() -> RECT {
    unsafe {
        let mon = w32::MonitorFromPoint(POINT { x: 0, y: 0 }, w32::MONITOR_DEFAULTTOPRIMARY);
        monitor_work_rect(mon).unwrap_or(RECT { left: 0, top: 0, right: w32::GetSystemMetrics(w32::SM_CXSCREEN).max(1), bottom: w32::GetSystemMetrics(w32::SM_CYSCREEN).max(1) })
    }
}

/// 获取窗口所在显示器（找不到时取最近显示器）的可用工作区（不含任务栏）
pub fn work_area_for_window(hwnd: HWND) -> RECT {
    unsafe {
        if hwnd.0.is_null() {
            return primary_work_rect();
        }
        let mon = w32::MonitorFromWindow(hwnd, w32::MONITOR_DEFAULTTONEAREST);
        monitor_work_rect(mon).unwrap_or_else(primary_work_rect)
    }
}

pub fn clamp_size_to_work(w: i32, h: i32, work: &RECT, margin: i32) -> (i32, i32) {
    let max_w = (work.right - work.left - margin * 2).max(1);
    let max_h = (work.bottom - work.top - margin * 2).max(1);
    (w.min(max_w).max(1), h.min(max_h).max(1))
}

pub fn center_rect_in(work: &RECT, w: i32, h: i32) -> (i32, i32) {
    let ww = work.right - work.left;
    let wh = work.bottom - work.top;
    let x = work.left + ((ww - w) / 2).max(0);
    let y = work.top + ((wh - h) / 2).max(0);
    (x, y)
}

/// 在 owner 所在显示器的可用工作区内居中（优先相对 owner 窗口居中，并保证不越界）
pub fn center_on_owner(owner: HWND, w: i32, h: i32) -> (i32, i32) {
    let valid = !owner.0.is_null() && unsafe { w32::IsWindow(owner) != 0 };
    let work = if valid { work_area_for_window(owner) } else { primary_work_rect() };
    let (mut x, mut y) = center_rect_in(&work, w, h);
    if valid {
        let mut r = RECT::default();
        unsafe {
            if w32::GetWindowRect(owner, &mut r) != 0 && r.right > r.left && r.bottom > r.top {
                x = r.left + ((r.right - r.left) - w) / 2;
                y = r.top + ((r.bottom - r.top) - h) / 2;
            }
        }
    }
    let max_x = (work.right - w).max(work.left);
    let max_y = (work.bottom - h).max(work.top);
    (x.clamp(work.left, max_x), y.clamp(work.top, max_y))
}

/// 显示器分辨率/数量变化后，把窗口拉回当前所在显示器的可见工作区
pub fn ensure_window_visible(hwnd: HWND) {
    unsafe {
        if hwnd.0.is_null() || w32::IsWindow(hwnd) == 0 || w32::IsIconic(hwnd) != 0 || w32::IsZoomed(hwnd) != 0 {
            return;
        }
        let work = work_area_for_window(hwnd);
        let mut r = RECT::default();
        if w32::GetWindowRect(hwnd, &mut r) == 0 {
            return;
        }
        let ww = (work.right - work.left).max(1);
        let wh = (work.bottom - work.top).max(1);
        let w = (r.right - r.left).max(1);
        let h = (r.bottom - r.top).max(1);
        let nw = w.min(ww);
        let nh = h.min(wh);
        let max_x = (work.right - nw).max(work.left);
        let max_y = (work.bottom - nh).max(work.top);
        let nx = r.left.clamp(work.left, max_x);
        let ny = r.top.clamp(work.top, max_y);
        if nx != r.left || ny != r.top || nw != w || nh != h {
            w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), nx, ny, nw, nh, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
        }
    }
}

pub fn min_max_info(hwnd: HWND, lp: LPARAM) -> LRESULT {
    let info = MINSIZE.with(|m| m.borrow().get(&(hwnd.0 as isize)).copied());
    if let Some((dw, dh)) = info {
        unsafe {
            let mm = lp.0 as *mut MINMAXINFO;
            if !mm.is_null() {
                let s = dpi_scale(hwnd);
                let work = work_area_for_window(hwnd);
                let ww = (work.right - work.left).max(1);
                let wh = (work.bottom - work.top).max(1);
                let w = ((dw as f32 * s).round() as i32).min(ww).max(1);
                let h = ((dh as f32 * s).round() as i32).min(wh).max(1);
                (*mm).ptMinTrackSize = POINT { x: w, y: h };
            }
        }
    }
    LRESULT(0)
}

pub fn create_window(class: &str, title: &str, style: u32, ex: u32, x: i32, y: i32, w: i32, h: i32, owner: HWND) -> HWND {
    unsafe {
        let wc = to_wide(class);
        let wt = to_wide(title);
        w32::CreateWindowExW(
            ex,
            PCWSTR(wc.as_ptr()),
            PCWSTR(wt.as_ptr()),
            style,
            x,
            y,
            w,
            h,
            owner,
            windows::Win32::UI::WindowsAndMessaging::HMENU(std::ptr::null_mut()),
            hinst(),
            std::ptr::null(),
        )
    }
}

/// 屏幕居中（owner 非空时在 owner 内居中）
pub fn centered_rect(w: i32, h: i32, owner: HWND, _scale: f32) -> (i32, i32) {
    center_on_owner(owner, w, h)
}

pub fn dpi_scale(hwnd: HWND) -> f32 {
    let d = unsafe { w32::GetDpiForWindow(hwnd) };
    if d == 0 {
        1.0
    } else {
        d as f32 / 96.0
    }
}

pub fn nc_calc_size(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if wp.0 != 0 && unsafe { w32::IsZoomed(hwnd) } != 0 {
        unsafe {
            let r = lp.0 as *mut RECT;
            if !r.is_null() {
                let fx = w32::GetSystemMetrics(w32::SM_CXSIZEFRAME) + w32::GetSystemMetrics(w32::SM_CXPADDEDBORDER);
                let fy = w32::GetSystemMetrics(w32::SM_CYSIZEFRAME) + w32::GetSystemMetrics(w32::SM_CXPADDEDBORDER);
                (*r).left += fx;
                (*r).right -= fx;
                (*r).top += fy;
                (*r).bottom -= fy;
            }
        }
    }
    LRESULT(0)
}

/// 标题栏按钮（固定位置：右上角，每个 46×32）
pub fn caption_btn_rects(width: f32, resizable: bool) -> (Option<Rect>, Option<Rect>, Rect) {
    let w = 46.0;
    let h = CAPTION_H;
    let close = Rect::new(width - w, 0.0, w, h);
    if resizable {
        let max = Rect::new(width - w * 2.0, 0.0, w, h);
        let min = Rect::new(width - w * 3.0, 0.0, w, h);
        (Some(min), Some(max), close)
    } else {
        (None, None, close)
    }
}

pub fn caption_excludes(width: f32, resizable: bool) -> Vec<Rect> {
    let (min, max, close) = caption_btn_rects(width, resizable);
    let mut v = vec![close];
    if let Some(r) = max {
        v.push(r);
    }
    if let Some(r) = min {
        v.push(r);
    }
    v
}

pub fn hit_test(hwnd: HWND, lp: LPARAM, resizable: bool, excludes: &[Rect]) -> LRESULT {
    let sx = (lp.0 & 0xFFFF) as i16 as i32;
    let sy = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    unsafe {
        let mut wr = RECT::default();
        w32::GetWindowRect(hwnd, &mut wr);
        let scale = dpi_scale(hwnd);
        if resizable && w32::IsZoomed(hwnd) == 0 {
            let b = (RESIZE_BORDER * scale).round() as i32;
            let left = sx >= wr.left && sx < wr.left + b;
            let right = sx > wr.right - b && sx <= wr.right;
            let top = sy >= wr.top && sy < wr.top + b;
            let bottom = sy > wr.bottom - b && sy <= wr.bottom;
            if top && left {
                return LRESULT(w32::HTTOPLEFT);
            }
            if top && right {
                return LRESULT(w32::HTTOPRIGHT);
            }
            if bottom && left {
                return LRESULT(w32::HTBOTTOMLEFT);
            }
            if bottom && right {
                return LRESULT(w32::HTBOTTOMRIGHT);
            }
            if left {
                return LRESULT(w32::HTLEFT);
            }
            if right {
                return LRESULT(w32::HTRIGHT);
            }
            if top {
                return LRESULT(w32::HTTOP);
            }
            if bottom {
                return LRESULT(w32::HTBOTTOM);
            }
        }
        let cx = (sx - wr.left) as f32 / scale;
        let cy = (sy - wr.top) as f32 / scale;
        if (0.0..CAPTION_H).contains(&cy) {
            for r in excludes {
                if r.contains(cx, cy) {
                    return LRESULT(w32::HTCLIENT);
                }
            }
            return LRESULT(w32::HTCAPTION);
        }
        LRESULT(w32::HTCLIENT)
    }
}

pub fn lparam_xy(lp: LPARAM) -> (f32, f32) {
    ((lp.0 & 0xFFFF) as i16 as f32, ((lp.0 >> 16) & 0xFFFF) as i16 as f32)
}

/// 更新鼠标位置并返回是否需要重绘：只有进入/离开可交互悬停区域、按住拖动、
/// 悬停提示跟随或首帧前才需要重绘；在空白静态区域移动不会触发整窗重绘。
pub fn mouse_move(hwnd: HWND, ui: &mut Ui, lp: LPARAM) -> bool {
    let old = ui.mouse;
    let was_inside = ui.mouse_inside;
    let (x, y) = lparam_xy(lp);
    ui.mouse = (x / ui.scale, y / ui.scale);
    if !ui.mouse_inside {
        ui.applied_cursor = None;
    }
    ui.mouse_inside = true;
    unsafe {
        let mut tme = w32::TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<w32::TRACKMOUSEEVENT>() as u32,
            dwFlags: w32::TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        w32::TrackMouseEvent(&mut tme);
    }
    let new = ui.mouse;
    !was_inside
        || ui.lbutton_down
        || ui.tip_active()
        || !ui.hot_ready()
        || ui.hot_signature(old.0, old.1) != ui.hot_signature(new.0, new.1)
}

pub fn mouse_down(ui: &mut Ui, lp: LPARAM) {
    let (x, y) = lparam_xy(lp);
    ui.mouse = (x / ui.scale, y / ui.scale);
    ui.mouse_inside = true;
    ui.lbutton_down = true;
    ui.press_fresh = true;
    ui.press_target = None;
}

pub fn mouse_up(ui: &mut Ui, lp: LPARAM) {
    let (x, y) = lparam_xy(lp);
    ui.mouse = (x / ui.scale, y / ui.scale);
    ui.lbutton_down = false;
    ui.release_pending = true;
    ui.release_pos = ui.mouse;
}

pub fn mouse_wheel(hwnd: HWND, ui: &mut Ui, wp: WPARAM, lp: LPARAM) {
    let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f32;
    let px = (lp.0 & 0xFFFF) as i16 as i32;
    let py = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    unsafe {
        let mut wr = RECT::default();
        w32::GetWindowRect(hwnd, &mut wr);
        ui.mouse = ((px - wr.left) as f32 / ui.scale, (py - wr.top) as f32 / ui.scale);
    }
    ui.wheel += delta;
}

/// 查询主显示器当前刷新率（Hz），失败时退回 60
pub fn monitor_refresh_hz() -> u32 {
    unsafe {
        let hdc = w32::GetDC(HWND(std::ptr::null_mut()));
        if hdc.0.is_null() {
            return 60;
        }
        let hz = w32::GetDeviceCaps(hdc, w32::VREFRESH);
        w32::ReleaseDC(HWND(std::ptr::null_mut()), hdc);
        if !(30..=500).contains(&hz) {
            60
        } else {
            hz as u32
        }
    }
}

/// 动画帧间隔（毫秒）：按屏幕刷新率取整（165Hz→6ms，144Hz→6ms，120Hz→8ms，60Hz→16ms），
/// 配合 timeBeginPeriod(1) 的高精度定时器与 Direct2D 呈现时的垂直同步等待，使帧节奏与刷新率对齐。
pub fn frame_interval_ms() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static CACHED: AtomicU32 = AtomicU32::new(0);
    let v = CACHED.load(Ordering::Relaxed);
    if v != 0 {
        return v;
    }
    let hz = monitor_refresh_hz().max(30);
    let ms = ((1000.0 / hz as f32).floor() as u32).clamp(1, 40);
    CACHED.store(ms, Ordering::Relaxed);
    ms
}

/// (窗口句柄, 是否需要满帧动画)；仅悬停呼吸动画时为 false，可降到约 30fps
static ANIM_WINDOWS: Mutex<Vec<(isize, bool)>> = Mutex::new(Vec::new());

fn register_anim_window(hwnd: HWND, fast: bool) {
    let raw = hwnd.0 as isize;
    if let Ok(mut list) = ANIM_WINDOWS.lock() {
        if let Some(item) = list.iter_mut().find(|(x, _)| *x == raw) {
            item.1 = fast;
        } else {
            list.push((raw, fast));
        }
    }
}

fn unregister_anim_window(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    if let Ok(mut list) = ANIM_WINDOWS.lock() {
        list.retain(|(x, _)| *x != raw);
    }
}

/// 窗口隐藏到托盘等场景：立即把窗口移出动画列表，避免后台空转
pub fn stop_anim_window(hwnd: HWND) {
    unregister_anim_window(hwnd);
}

pub fn update_anim_timer(hwnd: HWND, animating: bool, fast: bool, flag: &mut bool) {
    if animating {
        // 幂等注册：即使隐藏期间状态标记因重入而没有重置，恢复后也能确保窗口回到动画队列
        *flag = true;
        register_anim_window(hwnd, fast);
    } else {
        *flag = false;
        unregister_anim_window(hwnd);
    }
}

/// 收集当前可见且未最小化的动画窗口，以及它们是否需要满帧（60fps）。
fn active_anim_targets() -> (Vec<HWND>, bool) {
    let mut any_fast = false;
    let mut targets = Vec::new();
    if let Ok(mut list) = ANIM_WINDOWS.lock() {
        list.retain(|(raw, _)| unsafe { w32::IsWindow(HWND(*raw as *mut c_void)) != 0 });
        for &(raw, fast) in list.iter() {
            let h = HWND(raw as *mut c_void);
            let visible = unsafe { w32::IsWindowVisible(h) != 0 && w32::IsIconic(h) == 0 };
            if visible {
                targets.push(h);
                any_fast |= fast;
            }
        }
    }
    (targets, any_fast)
}

/// 当前帧间隔：始终使用屏幕刷新率
fn active_anim_interval_ms(_any_fast: bool) -> u32 {
    frame_interval_ms().max(1)
}

/// 在主消息循环中按屏幕刷新率驱动一帧动画绘制。
/// 不通过 PostMessage(WM_TIMER) / 同步 UpdateWindow 连续投递，避免动画消息优先级高于输入消息
/// 造成消息队列被动画帧淹没、鼠标悬停时界面无响应；
/// 也不依赖低优先级 WM_PAINT，保证有鼠标输入持续涌入时心电图等常驻动画仍能按帧刷新。
/// 返回是否真正绘制了一帧。
pub fn paint_anim_frame_if_due(last_frame: &mut std::time::Instant, active: &mut bool) -> bool {
    let (targets, any_fast) = active_anim_targets();
    if targets.is_empty() {
        *active = false;
        return false;
    }
    let interval = std::time::Duration::from_millis(active_anim_interval_ms(any_fast) as u64);
    if !*active || last_frame.elapsed() >= interval {
        *active = true;
        *last_frame = std::time::Instant::now();
        unsafe {
            for &h in &targets {
                w32::InvalidateRect(h, std::ptr::null(), 0);
                w32::UpdateWindow(h);
            }
        }
        return true;
    }
    false
}

/// 消息循环等待时长：动画进行中时最多等到下一帧到期，空闲时无限等待。
pub fn anim_wait_timeout_ms(last_frame: &std::time::Instant, active: bool) -> u32 {
    if !active {
        return w32::INFINITE;
    }
    let (_, any_fast) = active_anim_targets();
    let interval = std::time::Duration::from_millis(active_anim_interval_ms(any_fast) as u64);
    let elapsed = last_frame.elapsed();
    if elapsed >= interval {
        return 1;
    }
    ((interval - elapsed).as_millis() as u32).max(1)
}

pub const TIMER_MODAL_ANIM: usize = 2;

unsafe extern "system" fn modal_anim_timer_proc(_hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
    let (targets, _) = active_anim_targets();
    for &h in &targets {
        w32::InvalidateRect(h, std::ptr::null(), 0);
        w32::UpdateWindow(h);
    }
    // 拖动/缩放窗口进入模态循环时，也要继续驱动心电图小图层
    crate::mainwin::ecg_modal_tick();
}

/// 拖动/缩放窗口时系统会进入自带的消息模态循环，主消息循环的动画泵暂时停摆。
/// 此时改用低优先级 Timer 回调按帧重绘所有动画窗口，让主界面心电图在拖动设置窗口等操作期间保持流动，
/// 同时不会像高优先级投递消息那样把拖动输入挤掉。
pub fn start_modal_anim_pump(hwnd: HWND) {
    let ms = frame_interval_ms().clamp(10, 16);
    unsafe {
        w32::SetTimer(hwnd, TIMER_MODAL_ANIM, ms, Some(modal_anim_timer_proc));
    }
}

pub fn stop_modal_anim_pump(hwnd: HWND) {
    unsafe {
        w32::KillTimer(hwnd, TIMER_MODAL_ANIM);
    }
}
/// 兼容旧调用：仅标记窗口需要重绘（真正的重绘由主消息循环的动画泵按帧驱动）
pub fn anim_invalidate(hwnd: HWND) {
    unsafe {
        if w32::IsIconic(hwnd) == 0 && w32::IsWindowVisible(hwnd) != 0 {
            w32::InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
}
pub fn invalidate(hwnd: HWND) {
    unsafe {
        w32::InvalidateRect(hwnd, std::ptr::null(), 0);
    }
}

pub fn screen_to_client_logical(hwnd: HWND, sx: i32, sy: i32, scale: f32) -> (f32, f32) {
    unsafe {
        let mut wr = RECT::default();
        w32::GetWindowRect(hwnd, &mut wr);
        ((sx - wr.left) as f32 / scale, (sy - wr.top) as f32 / scale)
    }
}

pub fn cursor_for(kind: CursorKind) -> PCWSTR {
    match kind {
        CursorKind::Arrow => w32::IDC_ARROW,
        CursorKind::Hand => w32::IDC_HAND,
        CursorKind::SizeAll => w32::IDC_SIZEALL,
        CursorKind::IBeam => w32::IDC_IBEAM,
    }
}

pub fn apply_cursor(ui: &mut Ui) {
    if !ui.mouse_inside {
        ui.applied_cursor = None;
        return;
    }
    // 悬停呼吸动画会持续重绘窗口，但光标类型没变时不应反复调用 SetCursor：
    // 对 InputTip 等系统动画光标（.ani）重复重设会把动画打断，看起来像鼠标在轻微晃动。
    if ui.cursor_set || ui.applied_cursor == Some(ui.cursor) {
        return;
    }
    ui.cursor_set = true;
    ui.applied_cursor = Some(ui.cursor);
    unsafe {
        let hc = w32::LoadCursorW(HINSTANCE(std::ptr::null_mut()), cursor_for(ui.cursor));
        w32::SetCursor(hc);
    }
}

// ---------------- 标题栏 ----------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CapCmd {
    None,
    Minimize,
    Maximize,
    Close,
}

pub fn caption(
    ui: &mut Ui,
    hwnd: HWND,
    _title: &str,
    resizable: bool,
    maximized: bool,
    color: Color,
) -> CapCmd {
    let cx = ui.scale;
    let _ = cx;
    let width = ui.width;
    // 背景覆盖整条标题栏（亚克力模式下保持透明，不遮挡系统材质）
    let (min_r, max_r, close_r) = caption_btn_rects(width, resizable);
    let mut cmd = CapCmd::None;
    let btn = |ui: &mut Ui, id: u64, r: Rect| -> (bool, bool) {
        let hovered = ui.hover(r);
        if hovered {
            ui.hover_id = Some(id);
            ui.cursor = CursorKind::Arrow;
        }
        if hovered && ui.press_fresh && ui.lbutton_down && ui.press_target.is_none() {
            ui.press_target = Some(id);
        }
        let clicked = ui.release_pending && ui.press_target == Some(id) && hovered;
        (hovered, clicked)
    };
    let mut title_right = close_r.x;
    let hover_amt = |ui: &mut Ui, id: u64, hov: bool| -> f32 {
        ui.anim_to(id ^ 0xC0DE_CAFE_0000_0001, if hov { 1.0 } else { 0.0 }, 0.06)
    };
    if let Some(r) = max_r {
        title_right = title_right.min(r.x);
        let (hov, clicked) = btn(ui, ui::wid("cap_max"), r);
        let ha = hover_amt(ui, ui::wid("cap_max"), hov);
        if ha > 0.01 {
            let a = (if ui.theme_is_acrylic { 22.0 } else { 14.0 } * ha) as u8;
            ui.gfx.fill_rect(r, theme::with_a(theme::rgb(15, 23, 42), a));
        }
        ui.gfx.draw_glyph(r, if maximized { '\u{E923}' } else { '\u{E922}' }, 9.0, color);
        if clicked {
            cmd = CapCmd::Maximize;
        }
    }
    if let Some(r) = min_r {
        title_right = title_right.min(r.x);
        let (hov, clicked) = btn(ui, ui::wid("cap_min"), r);
        let ha = hover_amt(ui, ui::wid("cap_min"), hov);
        if ha > 0.01 {
            let a = (if ui.theme_is_acrylic { 22.0 } else { 14.0 } * ha) as u8;
            ui.gfx.fill_rect(r, theme::with_a(theme::rgb(15, 23, 42), a));
        }
        ui.gfx.draw_glyph(r, '\u{E921}', 10.0, color);
        if clicked {
            cmd = CapCmd::Minimize;
        }
    }
    {
        let (hov, clicked) = btn(ui, ui::wid("cap_close"), close_r);
        let ha = hover_amt(ui, ui::wid("cap_close"), hov);
        if ha > 0.01 {
            ui.gfx.fill_rect(close_r, theme::with_a(theme::rgb(232, 17, 35), (255.0 * ha) as u8));
        }
        ui.gfx.draw_glyph(close_r, '\u{E8BB}', 10.0, theme::blend(theme::WHITE, color, ha));
        if clicked {
            cmd = CapCmd::Close;
        }
    }
    // 标题栏不绘制文字，保持顶部简洁（系统任务栏 / Alt+Tab 仍保留窗口标题）
    let _ = title_right;
    let _ = hwnd;
    cmd
}

// ---------------- 背景材质 ----------------

#[repr(C)]
struct AccentPolicy {
    state: i32,
    flags: i32,
    gradient: u32,
    anim: i32,
}
#[repr(C)]
struct WcaData {
    attr: i32,
    data: *mut c_void,
    size: usize,
}

fn set_accent(hwnd: HWND, state: i32, flags: i32, gradient: u32) -> bool {
    type Fn = unsafe extern "system" fn(HWND, *mut c_void) -> i32;
    unsafe {
        let u32n = to_wide("user32.dll");
        let hm = w32::GetModuleHandleW(PCWSTR(u32n.as_ptr()));
        if hm.0.is_null() {
            return false;
        }
        let fname = b"SetWindowCompositionAttribute\0";
        let proc = w32::GetProcAddress(hm, fname.as_ptr());
        if proc.is_null() {
            return false;
        }
        let f: Fn = std::mem::transmute(proc);
        let mut policy = AccentPolicy { state, flags, gradient, anim: 0 };
        let mut data = WcaData {
            attr: w32::WCA_ACCENT_POLICY,
            data: &mut policy as *mut AccentPolicy as *mut c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        f(hwnd, &mut data as *mut WcaData as *mut c_void) != 0
    }
}

fn byte(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u32
}

/// 应用窗口背景材质：亚克力皮肤用 DWM 系统亚克力（Win11）或旧版 Acrylic 模糊；默认皮肤为不透明。
/// 返回是否成功启用亚克力。
/// 把窗口四个直角做成圆角。Win11 用 DWM 原生圆角（DWMWA_WINDOW_CORNER_PREFERENCE）；
/// 旧系统不支持时退回 SetWindowRgn 圆角区域裁剪。
pub fn apply_rounded_corners(hwnd: HWND) {
    unsafe {
        let pref: u32 = w32::DWMWCP_ROUND;
        let hr = w32::DwmSetWindowAttribute(hwnd, w32::DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const u32 as *const c_void, 4);
        if hr != 0 {
            // 旧系统回退：圆角窗口区域（最大化时清掉区域，由系统铺满）
            if w32::IsZoomed(hwnd) == 0 {
                let mut r = RECT::default();
                w32::GetWindowRect(hwnd, &mut r);
                let w = r.right - r.left;
                let h = r.bottom - r.top;
                if w > 0 && h > 0 {
                    let radius = (12.0 * dpi_scale(hwnd)).round() as i32;
                    let rgn = w32::CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2);
                    if !rgn.is_null() {
                        w32::SetWindowRgn(hwnd, rgn, 1);
                    }
                }
            } else {
                w32::SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
            }
        }
    }
}

pub fn apply_backdrop(hwnd: HWND, t: &Theme) -> bool {
    apply_rounded_corners(hwnd);
    unsafe {
        // 不要调用 DwmExtendFrameIntoClientArea(-1) 扩展玻璃边框：
        // 实测扩展边框后，系统模糊材质会被渲染成不透明灰白底（Win11 26H2），
        // 桌面内容完全透不出来；保持 0 边距并由 DirectComposition 透明合成 +
        // SetWindowCompositionAttribute 的 Acrylic 模糊材质铺在窗口底层即可看到真实毛玻璃。
        let zero = windows::Win32::UI::Controls::MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: 0 };
        let _ = w32::DwmExtendFrameIntoClientArea(hwnd, &zero);
        let none: u32 = 1; // DWMSBT_NONE，避免与 Acrylic 模糊叠加
        let _ = w32::DwmSetWindowAttribute(hwnd, w32::DWMWA_SYSTEMBACKDROP_TYPE, &none as *const u32 as *const c_void, 4);
        if t.acrylic {
            // 真·亚克力（毛玻璃）：系统模糊材质铺满窗口底层，透过 DirectComposition 预乘 alpha 的窗口内容透出；
            // 主题色与透明度通过 GradientColor(0xAABBGGRR) 控制，修改透明度时实时重设即可。
            let grad: u32 = (byte(t.tint.a) << 24) | (byte(t.tint.b) << 16) | (byte(t.tint.g) << 8) | byte(t.tint.r);
            if set_accent(hwnd, w32::ACCENT_ENABLE_ACRYLICBLURBEHIND, 2, grad) {
                return true;
            }
            return false;
        }
        set_accent(hwnd, 0, 0, 0);
        false
    }
}

/// 窗口背景绘制：默认皮肤为不透明垂直渐变；亚克力皮肤保持整窗透明，由系统模糊材质负责背景与主题色调罩层。
/// 窗口内容入场动画的缩放锚点：优先取打开窗口时鼠标所在位置（即刚点击的按钮），
/// 转换为窗口内逻辑坐标；若鼠标不在窗口范围内则退回窗口中心。
pub fn cursor_entrance_anchor(hwnd: HWND, w: f32, h: f32) -> (f32, f32) {
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        if w32::GetCursorPos(&mut pt) != 0 && w32::ScreenToClient(hwnd, &mut pt) != 0 {
            let scale = dpi_scale(hwnd).max(0.1);
            let x = (pt.x as f32 / scale).clamp(0.0, w);
            let y = (pt.y as f32 / scale).clamp(0.0, h);
            return (x, y);
        }
    }
    (w * 0.5, h * 0.45)
}

pub fn draw_window_background(ui: &mut Ui, theme: &Theme) {
    let w = ui.width;
    let h = ui.height;
    if theme.acrylic && ui.theme_is_acrylic {
        // 真·亚克力（毛玻璃）：背景与主题色罩层由系统 Acrylic 材质提供（见 apply_backdrop），
        // 这里保持完全透明，让桌面内容模糊透出
        return;
    }
    if theme.acrylic {
        // 系统不支持亚克力时的兜底：不透明冷色渐变模拟
        let b_top = theme::rgb(198, 214, 238);
        let b_bot = theme::rgb(228, 237, 249);
        let a = theme.tint.a.clamp(0.0, 1.0);
        let c0 = theme::blend(theme.tint, b_top, a);
        let c1 = theme::blend(theme.tint, b_bot, a);
        let cm = theme::blend(c0, c1, 0.5);
        ui.gfx.fill_linear_gradient(
            Rect::new(0.0, 0.0, w, h),
            0.0,
            (0.0, 0.0),
            (0.0, h),
            &[(0.0, c0), (0.45, cm), (1.0, c1)],
        );
    } else {
        ui.gfx.fill_linear_gradient(
            Rect::new(0.0, 0.0, w, h),
            0.0,
            (0.0, 0.0),
            (0.0, h),
            &[(0.0, theme.bg_top), (0.4, theme.bg_mid), (1.0, theme.bg_bottom)],
        );
    }
}

pub fn draw_glow(ui: &mut Ui, theme: &Theme, cx: f32, cy: f32, radius: f32, color: Color) {
    let _ = theme;
    let mid = theme::with_a(color, (color.a * 255.0 * 0.45) as u8);
    let edge = theme::with_a(color, 0);
    ui.gfx.fill_radial_gradient(cx, cy, radius, radius, &[(0.0, color), (0.55, mid), (1.0, edge)]);
}

// ---------------- 原生文件对话框 ----------------

fn collect_items(dialog: &windows::Win32::UI::Shell::IFileOpenDialog) -> Vec<String> {
    use windows::Win32::UI::Shell::{SIGDN_FILESYSPATH};
    let mut out = Vec::new();
    unsafe {
        if let Ok(results) = dialog.GetResults() {
            let count = results.GetCount().unwrap_or(0);
            for i in 0..count {
                if let Ok(item) = results.GetItemAt(i) {
                    if let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                        let s = from_wide_ptr(p.0);
                        w32::CoTaskMemFree(p.0 as *const c_void);
                        if !s.is_empty() {
                            out.push(s);
                        }
                    }
                }
            }
        }
    }
    out
}

pub fn pick_files(owner: HWND, title: &str, filter: &str) -> Vec<String> {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST};
    unsafe {
        let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else { return Vec::new() };
        let mut opts = dialog.GetOptions().unwrap_or_default();
        opts |= FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
        let _ = dialog.SetOptions(opts);
        let wt = to_wide(title);
        let _ = dialog.SetTitle(PCWSTR(wt.as_ptr()));
        // 过滤器格式：描述|模式|描述|模式
        let parts: Vec<&str> = filter.split('|').collect();
        let mut keep: Vec<Vec<u16>> = Vec::new();
        let mut specs: Vec<windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC> = Vec::new();
        let mut i = 0;
        while i + 1 < parts.len() {
            keep.push(to_wide(parts[i]));
            keep.push(to_wide(parts[i + 1]));
            let n = keep.len();
            specs.push(windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC {
                pszName: PCWSTR(keep[n - 2].as_ptr()),
                pszSpec: PCWSTR(keep[n - 1].as_ptr()),
            });
            i += 2;
        }
        if !specs.is_empty() {
            let _ = dialog.SetFileTypes(&specs);
        }
        if dialog.Show(owner).is_err() {
            return Vec::new();
        }
        collect_items(&dialog)
    }
}

pub fn pick_folder(owner: HWND, title: &str) -> Option<String> {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS};
    unsafe {
        let dialog = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut opts = dialog.GetOptions().unwrap_or_default();
        opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
        let _ = dialog.SetOptions(opts);
        let wt = to_wide(title);
        let _ = dialog.SetTitle(PCWSTR(wt.as_ptr()));
        if dialog.Show(owner).is_err() {
            return None;
        }
        collect_items(&dialog).into_iter().next()
    }
}

pub fn message_box(owner: HWND, text: &str, caption: &str, flags: u32) -> i32 {
    unsafe {
        let wt = to_wide(text);
        let wc = to_wide(caption);
        w32::MessageBoxW(owner, PCWSTR(wt.as_ptr()), PCWSTR(wc.as_ptr()), flags)
    }
}

/// 读取拖放进来的文件列表（WM_DROPFILES）
pub fn drop_files(hdrop: windows::Win32::UI::Shell::HDROP) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let count = w32::DragQueryFileW(hdrop, 0xFFFF_FFFF, PWSTR::null(), 0);
        for i in 0..count {
            let len = w32::DragQueryFileW(hdrop, i, PWSTR::null(), 0);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            let n = w32::DragQueryFileW(hdrop, i, PWSTR(buf.as_mut_ptr()), len + 1);
            out.push(from_wide(&buf[..n as usize]));
        }
        w32::DragFinish(hdrop);
    }
    out
}

#[allow(unused_imports)]
use windows::core::w as _w_unused;
#[allow(dead_code)]
fn _keep(_: PCWSTR) {
    let _ = w!("");
}
#[allow(dead_code)]
fn _unused(p: *const c_void) -> HWND {
    HWND(p as *mut c_void)
}