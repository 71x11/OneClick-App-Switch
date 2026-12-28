// 窗口捕获：全屏半透明遮罩，按住鼠标拖动框选任意应用窗口，松开后取该窗口的进程名
#![allow(dead_code)]
use crate::core::{self, ImagePath};
use crate::l10n::{self, t};
use crate::shell;
use crate::taskswin;
use crate::util::{file_name, from_wide, to_wide};
use crate::w32;
use std::cell::RefCell;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{HGDIOBJ, HFONT, PAINTSTRUCT};
use windows::Win32::UI::WindowsAndMessaging::{HICON, HMENU};

const CLASS_CAPTURE: &str = "OneClickAppsRustCapture";
const LAYER_ALPHA: u8 = 104;

struct CapState {
    hwnd: HWND,
    origin_x: i32,
    origin_y: i32,
    w: i32,
    h: i32,
    dragging: bool,
    start: POINT,
    cur: POINT,
}

thread_local! {
    static CAP: RefCell<Option<CapState>> = RefCell::new(None);
}

fn cref(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}

fn cursor_pos() -> POINT {
    let mut p = POINT { x: 0, y: 0 };
    unsafe {
        w32::GetCursorPos(&mut p);
    }
    p
}

fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { w32::GetClassNameW(h, windows::core::PWSTR(buf.as_mut_ptr()), buf.len() as i32) };
    if n > 0 {
        from_wide(&buf[..n as usize])
    } else {
        String::new()
    }
}

struct Probe {
    self_pid: u32,
    point: POINT,
    center: POINT,
    point_mode: bool,
    sel: RECT,
    found: HWND,
    best_area: i64,
    best_rect: RECT,
}

fn intersect_area(a: &RECT, b: &RECT) -> i64 {
    let l = a.left.max(b.left) as i64;
    let t = a.top.max(b.top) as i64;
    let r = a.right.min(b.right) as i64;
    let bt = a.bottom.min(b.bottom) as i64;
    if r > l && bt > t {
        (r - l) * (bt - t)
    } else {
        0
    }
}

unsafe extern "system" fn enum_probe(hwnd: HWND, lp: LPARAM) -> i32 {
    let ctx = &mut *(lp.0 as *mut Probe);
    if w32::IsWindowVisible(hwnd) == 0 || w32::IsIconic(hwnd) != 0 {
        return 1;
    }
    let mut pid = 0u32;
    w32::GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 || pid == ctx.self_pid {
        return 1;
    }
    if w32::GetWindowTextLengthW(hwnd) <= 0 {
        return 1;
    }
    let cls = class_name(hwnd);
    if matches!(
        cls.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow" | "ForegroundStaging"
    ) {
        return 1;
    }
    let mut r = RECT::default();
    if w32::GetWindowRect(hwnd, &mut r) == 0 || r.right - r.left < 2 || r.bottom - r.top < 2 {
        return 1;
    }
    let contains = |p: POINT| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
    if ctx.point_mode {
        if contains(ctx.point) {
            ctx.found = hwnd;
            return 0;
        }
        return 1;
    }
    // 先优先“选中框中心点所在的最上层窗口”，通常正是用户想选的窗口
    if contains(ctx.center) {
        ctx.found = hwnd;
        return 0;
    }
    let area = intersect_area(&ctx.sel, &r);
    if area > ctx.best_area {
        ctx.best_area = area;
        ctx.best_rect = r;
        ctx.found = hwnd;
    }
    1
}

fn find_target(sel_screen: RECT, point_mode: bool, point: POINT) -> Option<HWND> {
    let mut ctx = Probe {
        self_pid: core::self_pid(),
        point,
        center: POINT { x: (sel_screen.left + sel_screen.right) / 2, y: (sel_screen.top + sel_screen.bottom) / 2 },
        point_mode,
        sel: sel_screen,
        found: HWND(std::ptr::null_mut()),
        best_area: 0,
        best_rect: RECT::default(),
    };
    unsafe {
        w32::EnumWindows(Some(enum_probe), LPARAM(&mut ctx as *mut Probe as isize));
    }
    if ctx.found.0.is_null() {
        None
    } else {
        Some(ctx.found)
    }
}

fn resolve_exe(hwnd: HWND) -> Option<String> {
    let mut pid = 0u32;
    unsafe {
        w32::GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == 0 {
        return None;
    }
    match core::process_image_path(pid) {
        ImagePath::Path(p) => {
            let n = file_name(&p);
            if n.is_empty() {
                None
            } else {
                Some(n)
            }
        }
        _ => core::process_snapshot()
            .into_iter()
            .find(|p| p.pid == pid)
            .map(|p| p.exe)
            .filter(|s| !s.is_empty()),
    }
}

/// 开始窗口捕获。owner 仅用于取消/完成后回到任务窗口，不做模态禁用。
pub fn start(owner: HWND) {
    let _ = owner;
    let already = CAP.with(|c| c.borrow().is_some());
    if already {
        return;
    }
    unsafe {
        shell::register_class(CLASS_CAPTURE, wnd_proc, HICON(std::ptr::null_mut()), false);
        let mut vx = w32::GetSystemMetrics(w32::SM_XVIRTUALSCREEN);
        let mut vy = w32::GetSystemMetrics(w32::SM_YVIRTUALSCREEN);
        let mut vw = w32::GetSystemMetrics(w32::SM_CXVIRTUALSCREEN);
        let mut vh = w32::GetSystemMetrics(w32::SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            vx = 0;
            vy = 0;
            vw = w32::GetSystemMetrics(w32::SM_CXSCREEN).max(1);
            vh = w32::GetSystemMetrics(w32::SM_CYSCREEN).max(1);
        }
        let hm = w32::GetModuleHandleW(PCWSTR::null());
        let inst = HINSTANCE(hm.0);
        let cls = to_wide(CLASS_CAPTURE);
        let title_str = t("选择应用窗口");
        let title = to_wide(&title_str);
        let hwnd = w32::CreateWindowExW(
            w32::WS_EX_TOPMOST | w32::WS_EX_TOOLWINDOW | w32::WS_EX_LAYERED,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            w32::WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            HWND(std::ptr::null_mut()),
            HMENU(std::ptr::null_mut()),
            inst,
            std::ptr::null(),
        );
        if hwnd.0.is_null() {
            return;
        }
        w32::SetLayeredWindowAttributes(hwnd, COLORREF(0), LAYER_ALPHA, w32::LWA_ALPHA);
        let p = cursor_pos();
        CAP.with(|c| {
            *c.borrow_mut() = Some(CapState {
                hwnd,
                origin_x: vx,
                origin_y: vy,
                w: vw,
                h: vh,
                dragging: false,
                start: p,
                cur: p,
            });
        });
        w32::ShowWindow(hwnd, w32::SW_SHOW);
        w32::SetForegroundWindow(hwnd);
        w32::SetFocus(hwnd);
        w32::SetCapture(hwnd);
        let cur = w32::LoadCursorW(HINSTANCE(std::ptr::null_mut()), w32::IDC_CROSS);
        w32::SetCursor(cur);
        w32::InvalidateRect(hwnd, std::ptr::null(), 1);
    }
}

fn close_and_cancel(hwnd: HWND) {
    unsafe {
        w32::ReleaseCapture();
        CAP.with(|c| {
            *c.borrow_mut() = None;
        });
        w32::DestroyWindow(hwnd);
    }
    taskswin::on_capture_cancel();
}

fn close_and_finish(hwnd: HWND, exe: Option<String>) {
    unsafe {
        w32::ReleaseCapture();
        CAP.with(|c| {
            *c.borrow_mut() = None;
        });
        w32::DestroyWindow(hwnd);
    }
    taskswin::on_capture_result(exe);
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = w32::BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            w32::EndPaint(hwnd, &ps);
            return;
        }
        let mut cr = RECT::default();
        w32::GetClientRect(hwnd, &mut cr);
        let cw = cr.right.max(1);
        let ch = cr.bottom.max(1);
        // 半透明深色遮罩底
        let bg = w32::CreateSolidBrush(cref(15, 23, 42));
        w32::FillRect(hdc, &cr, bg);
        w32::DeleteObject(HGDIOBJ(bg.0));

        let st = CAP.with(|c| {
            c.borrow().as_ref().map(|s| {
                (
                    s.dragging,
                    s.start,
                    s.cur,
                    s.origin_x,
                    s.origin_y,
                    s.w,
                    s.h,
                )
            })
        });
        if let Some((dragging, start, cur, ox, oy, _sw, _sh)) = st {
            if dragging {
                let x1 = (start.x.min(cur.x) - ox).max(0).min(cw);
                let y1 = (start.y.min(cur.y) - oy).max(0).min(ch);
                let x2 = (start.x.max(cur.x) - ox).max(0).min(cw);
                let y2 = (start.y.max(cur.y) - oy).max(0).min(ch);
                let sel = RECT { left: x1, top: y1, right: x2, bottom: y2 };
                if sel.right - sel.left >= 2 && sel.bottom - sel.top >= 2 {
                    // 选区内部淡蓝提亮
                    let fill = w32::CreateSolidBrush(cref(59, 130, 246));
                    w32::FillRect(hdc, &sel, fill);
                    w32::DeleteObject(HGDIOBJ(fill.0));
                    // 选区白色边框
                    let bd = w32::CreateSolidBrush(cref(255, 255, 255));
                    let t = 3i32;
                    let tops = [
                        RECT { left: sel.left - t, top: sel.top - t, right: sel.right + t, bottom: sel.top },
                        RECT { left: sel.left - t, top: sel.bottom, right: sel.right + t, bottom: sel.bottom + t },
                        RECT { left: sel.left - t, top: sel.top, right: sel.left, bottom: sel.bottom },
                        RECT { left: sel.right, top: sel.top, right: sel.right + t, bottom: sel.bottom },
                    ];
                    for r in tops {
                        w32::FillRect(hdc, &r, bd);
                    }
                    w32::DeleteObject(HGDIOBJ(bd.0));
                }
            }
        }

        // 顶部操作提示条
        let tip = t("按住鼠标左键拖动，框选目标应用窗口 · 松开完成 · Esc / 右键取消");
        let base_w = if l10n::is_english() { 1040 } else { 720 };
        let box_w = base_w.min(cw - 40).max(200);
        let box_h = 52i32;
        let bx = (cw - box_w) / 2;
        let by = 36i32;
        let bar = RECT { left: bx, top: by, right: bx + box_w, bottom: by + box_h };
        let bar_brush = w32::CreateSolidBrush(cref(30, 58, 138));
        w32::FillRect(hdc, &bar, bar_brush);
        w32::DeleteObject(HGDIOBJ(bar_brush.0));

        let family = to_wide(&crate::gfx::font_family_name());
        let font: HFONT = w32::CreateFontW(
            -22,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            PCWSTR(family.as_ptr()),
        );
        let old = w32::SelectObject(hdc, HGDIOBJ(font.0));
        w32::SetBkMode(hdc, 1);
        w32::SetTextColor(hdc, COLORREF(0x00FFFFFF));
        let text = to_wide(&tip);
        let mut tr = bar;
        w32::DrawTextW(hdc, PCWSTR(text.as_ptr()), text.len() as i32 - 1, &mut tr, w32::DT_CENTER | w32::DT_VCENTER | w32::DT_SINGLELINE | w32::DT_NOPREFIX);
        w32::SelectObject(hdc, old);
        w32::DeleteObject(HGDIOBJ(font.0));

        w32::EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        w32::WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        w32::WM_ERASEBKGND => LRESULT(1),
        0x0020 /* WM_SETCURSOR */ => {
            let cur = w32::LoadCursorW(HINSTANCE(std::ptr::null_mut()), w32::IDC_CROSS);
            w32::SetCursor(cur);
            LRESULT(1)
        }
        w32::WM_LBUTTONDOWN => {
            let p = cursor_pos();
            CAP.with(|c| {
                if let Some(st) = c.borrow_mut().as_mut() {
                    st.dragging = true;
                    st.start = p;
                    st.cur = p;
                }
            });
            w32::SetCapture(hwnd);
            w32::InvalidateRect(hwnd, std::ptr::null(), 0);
            LRESULT(0)
        }
        w32::WM_MOUSEMOVE => {
            let p = cursor_pos();
            let mut need = false;
            CAP.with(|c| {
                if let Some(st) = c.borrow_mut().as_mut() {
                    if st.dragging && (st.cur.x != p.x || st.cur.y != p.y) {
                        st.cur = p;
                        need = true;
                    }
                }
            });
            if need {
                w32::InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            LRESULT(0)
        }
        w32::WM_LBUTTONUP => {
            let p = cursor_pos();
            let (start, origin_x, origin_y) = CAP.with(|c| {
                c.borrow()
                    .as_ref()
                    .map(|st| (st.start, st.origin_x, st.origin_y))
                    .unwrap_or((p, 0, 0))
            });
            let sx1 = start.x.min(p.x);
            let sy1 = start.y.min(p.y);
            let sx2 = start.x.max(p.x);
            let sy2 = start.y.max(p.y);
            let w = sx2 - sx1;
            let h = sy2 - sy1;
            let _ = (origin_x, origin_y);
            let point_mode = w < 8 || h < 8;
            let sel = RECT { left: sx1, top: sy1, right: sx2, bottom: sy2 };
            let probe_pt = if point_mode { p } else { p };
            let exe = find_target(sel, point_mode, probe_pt).and_then(resolve_exe);
            close_and_finish(hwnd, exe);
            LRESULT(0)
        }
        w32::WM_RBUTTONDOWN => {
            close_and_cancel(hwnd);
            LRESULT(0)
        }
        w32::WM_KEYDOWN => {
            if wp.0 as u32 == w32::VK_ESCAPE {
                close_and_cancel(hwnd);
            }
            LRESULT(0)
        }
        w32::WM_CLOSE => {
            close_and_cancel(hwnd);
            LRESULT(0)
        }
        w32::WM_DESTROY => {
            CAP.with(|c| {
                *c.borrow_mut() = None;
            });
            LRESULT(0)
        }
        _ => w32::DefWindowProcW(hwnd, msg, wp, lp),
    }
}