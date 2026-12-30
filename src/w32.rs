// 原生 Win32 API 声明（直接链接系统 DLL，签名与 C 头文件一一对应，避免 crate 包装带来的 Result/Param 差异）
#![allow(non_snake_case, dead_code)]
#![allow(clippy::upper_case_acronyms)]
use core::ffi::c_void;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, FILETIME, HANDLE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{HBRUSH, HDC, HFONT, HGDIOBJ, PAINTSTRUCT};
use windows::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W;
use windows::Win32::System::Threading::{PROCESS_INFORMATION, STARTUPINFOW};
use windows::Win32::UI::Shell::{SHELLEXECUTEINFOW, SHFILEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{HICON, HMENU, MSG, WNDCLASSEXW};

#[repr(C)]
pub struct TRACKMOUSEEVENT {
    pub cbSize: u32,
    pub dwFlags: u32,
    pub hwndTrack: HWND,
    pub dwHoverTime: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct SYSTEMTIME {
    pub wYear: u16,
    pub wMonth: u16,
    pub wDayOfWeek: u16,
    pub wDay: u16,
    pub wHour: u16,
    pub wMinute: u16,
    pub wSecond: u16,
    pub wMilliseconds: u16,
}

pub type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
pub type TimerProc = unsafe extern "system" fn(HWND, u32, usize, u32);
pub type EnumWindowsProc = unsafe extern "system" fn(HWND, LPARAM) -> i32;

pub const INVALID_HANDLE_VALUE: HANDLE = HANDLE(usize::MAX as *mut core::ffi::c_void);
pub const WAIT_OBJECT_0: u32 = 0;
pub const WAIT_TIMEOUT: u32 = 0x102;
pub const ERROR_ALREADY_EXISTS: u32 = 183;
pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_PIPE_CONNECTED: u32 = 535;
pub const ERROR_IO_PENDING: u32 = 997;
pub const ERROR_MORE_DATA: u32 = 234;
pub const ERROR_PIPE_BUSY: u32 = 231;
pub const ERROR_CANCELLED: u32 = 1223;
pub const GENERIC_READ: u32 = 0x80000000;
pub const GENERIC_WRITE: u32 = 0x40000000;
pub const FILE_SHARE_READ: u32 = 1;
pub const FILE_SHARE_WRITE: u32 = 2;
pub const OPEN_EXISTING: u32 = 3;
pub const CREATE_ALWAYS: u32 = 2;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
pub const PIPE_ACCESS_DUPLEX: u32 = 0x00000003;
pub const PIPE_TYPE_BYTE: u32 = 0x00000000;
pub const PIPE_READMODE_BYTE: u32 = 0x00000000;
pub const PIPE_WAIT: u32 = 0x00000000;
pub const PIPE_UNLIMITED_INSTANCES: u32 = 255;
pub const SYNCHRONIZE: u32 = 0x00100000;
pub const EVENT_MODIFY_STATE: u32 = 0x0002;
pub const PROCESS_TERMINATE: u32 = 0x0001;
pub const PROCESS_SYNCHRONIZE: u32 = 0x00100000;
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
pub const TOKEN_QUERY: u32 = 0x0008;
pub const TOKEN_ELEVATION_TYPE_CLASS: u32 = 18;
pub const TOKEN_ELEVATION_CLASS: u32 = 20;
pub const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x00004000;
pub const NORMAL_PRIORITY_CLASS: u32 = 0x00000020;
pub const CREATE_NO_WINDOW: u32 = 0x08000000;
pub const CREATE_UNICODE_ENVIRONMENT: u32 = 0x00000400;
pub const STARTF_USESHOWWINDOW: u32 = 0x00000001;
pub const SW_HIDE: i32 = 0;
pub const SW_SHOW: i32 = 5;
pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_SHOWMINNOACTIVE: i32 = 7;
pub const SW_SHOWMINIMIZED: i32 = 2;
pub const SW_RESTORE: i32 = 9;
pub const DETACHED_PROCESS: u32 = 0x00000008;
pub const COINIT_APARTMENTTHREADED: u32 = 0x2;
pub const COINIT_DISABLE_OLE1DDE: u32 = 0x4;

#[link(name = "kernel32")]
extern "system" {
    pub fn CloseHandle(h: HANDLE) -> i32;
    pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> HANDLE;
    pub fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
        pub fn TerminateProcess(h: HANDLE, code: u32) -> i32;
    pub fn QueryFullProcessImageNameW(h: HANDLE, flags: u32, buf: PWSTR, size: *mut u32) -> i32;
    pub fn GetProcessTimes(h: HANDLE, creation: *mut FILETIME, exit: *mut FILETIME, kernel: *mut FILETIME, user: *mut FILETIME) -> i32;
    pub fn GetProcessId(h: HANDLE) -> u32;
    pub fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
    pub fn Process32FirstW(h: HANDLE, pe: *mut PROCESSENTRY32W) -> i32;
    pub fn Process32NextW(h: HANDLE, pe: *mut PROCESSENTRY32W) -> i32;
    pub fn OpenProcessToken(h: HANDLE, access: u32, out: *mut HANDLE) -> i32;
    pub fn GetTokenInformation(h: HANDLE, class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
    pub fn SetProcessWorkingSetSize(h: HANDLE, min: usize, max: usize) -> i32;
    pub fn GetPriorityClass(h: HANDLE) -> u32;
    pub fn SetPriorityClass(h: HANDLE, class: u32) -> i32;
    pub fn GetModuleFileNameW(h: HMODULE, buf: PWSTR, size: u32) -> u32;
    pub fn CreateMutexW(attrs: *const c_void, owner: i32, name: PCWSTR) -> HANDLE;
    pub fn CreateEventW(attrs: *const c_void, manual: i32, init: i32, name: PCWSTR) -> HANDLE;
    pub fn OpenEventW(access: u32, inherit: i32, name: PCWSTR) -> HANDLE;
    pub fn SetEvent(h: HANDLE) -> i32;
    pub fn ResetEvent(h: HANDLE) -> i32;
    pub fn CreateNamedPipeW(name: PCWSTR, openmode: u32, pipemode: u32, max: u32, outbuf: u32, inbuf: u32, timeout: u32, sa: *const c_void) -> HANDLE;
    pub fn GetNamedPipeClientProcessId(h: HANDLE, pid: *mut u32) -> i32;
    pub fn ConnectNamedPipe(h: HANDLE, ov: *mut c_void) -> i32;
    pub fn DisconnectNamedPipe(h: HANDLE) -> i32;
    pub fn WaitNamedPipeW(name: PCWSTR, timeout: u32) -> i32;
    pub fn CreateFileW(name: PCWSTR, access: u32, share: u32, sa: *const c_void, disp: u32, flags: u32, tmpl: HANDLE) -> HANDLE;
    pub fn ReadFile(h: HANDLE, buf: *mut c_void, n: u32, got: *mut u32, ov: *mut c_void) -> i32;
    pub fn WriteFile(h: HANDLE, buf: *const c_void, n: u32, written: *mut u32, ov: *mut c_void) -> i32;
    pub fn FlushFileBuffers(h: HANDLE) -> i32;
    pub fn CreateProcessW(app: PCWSTR, cmd: PWSTR, pa: *const c_void, ta: *const c_void, inherit: i32, flags: u32, env: *const c_void, cwd: PCWSTR, si: *const STARTUPINFOW, pi: *mut PROCESS_INFORMATION) -> i32;
    pub fn GetWindowsDirectoryW(buf: PWSTR, size: u32) -> u32;
    pub fn GetTickCount64() -> u64;
    pub fn GetLocalTime(lpSystemTime: *mut SYSTEMTIME);
    pub fn ExpandEnvironmentStringsW(src: PCWSTR, dst: PWSTR, size: u32) -> u32;
    pub fn ProcessIdToSessionId(pid: u32, sid: *mut u32) -> i32;
    pub fn GetLastError() -> u32;
    pub fn SetLastError(code: u32);
    pub fn Sleep(ms: u32);
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn GetCurrentProcessId() -> u32;
    pub fn GetCurrentThreadId() -> u32;
    pub fn WaitForMultipleObjects(count: u32, handles: *const HANDLE, wait_all: i32, ms: u32) -> u32;
    pub fn GetModuleHandleW(name: PCWSTR) -> HMODULE;
    pub fn GetProcAddress(m: HMODULE, name: *const u8) -> *const c_void;
}

#[link(name = "advapi32")]
extern "system" {
    pub fn DuplicateTokenEx(
        existing_token: HANDLE,
        desired_access: u32,
        token_attributes: *const c_void,
        impersonation_level: u32,
        token_type: u32,
        new_token: *mut HANDLE,
    ) -> i32;
    pub fn CreateProcessWithTokenW(
        token: HANDLE,
        logon_flags: u32,
        application_name: PCWSTR,
        command_line: PWSTR,
        creation_flags: u32,
        environment: *const c_void,
        current_directory: PCWSTR,
        startup_info: *const STARTUPINFOW,
        process_info: *mut PROCESS_INFORMATION,
    ) -> i32;
}

#[link(name = "version")]
extern "system" {
    pub fn GetFileVersionInfoSizeW(path: PCWSTR, handle: *mut u32) -> u32;
    pub fn GetFileVersionInfoW(path: PCWSTR, handle: u32, len: u32, data: *mut c_void) -> i32;
    pub fn VerQueryValueW(block: *const c_void, sub: PCWSTR, out: *mut *mut c_void, len: *mut u32) -> i32;
}

#[link(name = "user32")]
extern "system" {
    pub fn EnumWindows(cb: Option<EnumWindowsProc>, lp: LPARAM) -> i32;
    pub fn CreateWindowExW(ex: u32, class: PCWSTR, title: PCWSTR, style: u32, x: i32, y: i32, w: i32, h: i32, parent: HWND, menu: HMENU, inst: HINSTANCE, param: *const c_void) -> HWND;
    pub fn RegisterClassExW(wc: *const WNDCLASSEXW) -> u16;
    pub fn DefWindowProcW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
    pub fn GetMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32) -> i32;
    pub fn PeekMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> i32;
    pub fn MsgWaitForMultipleObjects(count: u32, handles: *const HANDLE, wait_all: i32, ms: u32, wake_mask: u32) -> u32;
    pub fn TranslateMessage(msg: *const MSG) -> i32;
    pub fn DispatchMessageW(msg: *const MSG) -> LRESULT;
    pub fn PostQuitMessage(code: i32);
    pub fn SetWindowLongPtrW(hwnd: HWND, idx: i32, val: isize) -> isize;
    pub fn GetWindowLongPtrW(hwnd: HWND, idx: i32) -> isize;
    pub fn SetTimer(hwnd: HWND, id: usize, ms: u32, proc: Option<TimerProc>) -> usize;
    pub fn KillTimer(hwnd: HWND, id: usize) -> i32;
    pub fn LoadCursorW(inst: HINSTANCE, name: PCWSTR) -> windows::Win32::UI::WindowsAndMessaging::HCURSOR;
    pub fn LoadIconW(inst: HINSTANCE, name: PCWSTR) -> HICON;
    pub fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    pub fn UpdateWindow(hwnd: HWND) -> i32;
    pub fn SetForegroundWindow(hwnd: HWND) -> i32;
    pub fn BringWindowToTop(hwnd: HWND) -> i32;
    pub fn GetWindow(hwnd: HWND, cmd: u32) -> HWND;
    pub fn GetForegroundWindow() -> HWND;
    pub fn IsWindowVisible(hwnd: HWND) -> i32;
    pub fn IsIconic(hwnd: HWND) -> i32;
    pub fn IsWindow(hwnd: HWND) -> i32;
    pub fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
    pub fn PostMessageW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> i32;
    pub fn SendMessageW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
    pub fn GetClientRect(hwnd: HWND, r: *mut RECT) -> i32;
    pub fn GetCursorPos(pt: *mut POINT) -> i32;
    pub fn ScreenToClient(hwnd: HWND, pt: *mut POINT) -> i32;
    pub fn GetWindowRect(hwnd: HWND, r: *mut RECT) -> i32;
    pub fn MoveWindow(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    pub fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    pub fn InvalidateRect(hwnd: HWND, r: *const RECT, erase: i32) -> i32;
    pub fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    pub fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> i32;
    pub fn GetDC(hwnd: HWND) -> HDC;
    pub fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    pub fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
    pub fn GetFocus() -> HWND;
    pub fn SetFocus(hwnd: HWND) -> HWND;
    pub fn SetCursor(c: windows::Win32::UI::WindowsAndMessaging::HCURSOR) -> windows::Win32::UI::WindowsAndMessaging::HCURSOR;
    pub fn SystemParametersInfoW(action: u32, param: u32, pv: *mut c_void, winini: u32) -> i32;
    pub fn DestroyWindow(hwnd: HWND) -> i32;
    pub fn SetWindowTextW(hwnd: HWND, text: PCWSTR) -> i32;
    pub fn GetWindowTextW(hwnd: HWND, buf: PWSTR, max: i32) -> i32;
    pub fn GetWindowTextLengthW(hwnd: HWND) -> i32;
    pub fn TrackPopupMenu(menu: HMENU, flags: u32, x: i32, y: i32, reserved: i32, hwnd: HWND, rect: *const RECT) -> i32;
    pub fn CreatePopupMenu() -> HMENU;
    pub fn AppendMenuW(menu: HMENU, flags: u32, id: usize, text: PCWSTR) -> i32;
    pub fn DestroyMenu(menu: HMENU) -> i32;
    pub fn SetMenuDefaultItem(menu: HMENU, item: u32, bypos: u32) -> i32;
    pub fn MessageBoxW(hwnd: HWND, text: PCWSTR, caption: PCWSTR, utype: u32) -> i32;
    pub fn GetShellWindow() -> HWND;
    pub fn PrivateExtractIconsW(file: PCWSTR, index: i32, cx: i32, cy: i32, icon: *mut HICON, id: *mut u32, count: u32, flags: u32) -> u32;
    pub fn DestroyIcon(icon: HICON) -> i32;
    pub fn SetCapture(hwnd: HWND) -> HWND;
    pub fn ReleaseCapture() -> i32;
    pub fn EnableWindow(hwnd: HWND, enable: i32) -> i32;
    pub fn GetSystemMetrics(index: i32) -> i32;
    pub fn TrackMouseEvent(tme: *mut TRACKMOUSEEVENT) -> i32;
    // SetWindowCompositionAttribute 不在系统导入库中，运行时由 GetProcAddress 解析（见 shell.rs）
    pub fn IsZoomed(hwnd: HWND) -> i32;
    pub fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
    pub fn ClientToScreen(hwnd: HWND, p: *mut windows::Win32::Foundation::POINT) -> i32;
    pub fn GetMonitorInfoW(mon: *mut c_void, info: *mut c_void) -> i32;
    pub fn MonitorFromWindow(hwnd: HWND, flags: u32) -> *mut c_void;
    pub fn MonitorFromPoint(pt: windows::Win32::Foundation::POINT, flags: u32) -> *mut c_void;
    pub fn GetKeyState(vk: i32) -> i16;
    pub fn SetWindowLongW(hwnd: HWND, idx: i32, val: i32) -> i32;
    pub fn GetWindowLongW(hwnd: HWND, idx: i32) -> i32;
    pub fn FlashWindow(hwnd: HWND, invert: i32) -> i32;
    pub fn SetActiveWindow(hwnd: HWND) -> HWND;
    pub fn GetDpiForWindow(hwnd: HWND) -> u32;
    pub fn RegisterWindowMessageW(name: PCWSTR) -> u32;
    pub fn RegisterHotKey(hwnd: HWND, id: i32, modifiers: u32, vk: u32) -> i32;
    pub fn UnregisterHotKey(hwnd: HWND, id: i32) -> i32;
    pub fn RedrawWindow(hwnd: HWND, rc: *const RECT, rgn: *mut c_void, flags: u32) -> i32;
    pub fn SetLayeredWindowAttributes(hwnd: HWND, key: COLORREF, alpha: u8, flags: u32) -> i32;
    pub fn GetClassNameW(hwnd: HWND, buf: PWSTR, max: i32) -> i32;
    pub fn SetWindowRgn(hwnd: HWND, rgn: *mut c_void, redraw: i32) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    pub fn CreateFontW(h: i32, w: i32, esc: i32, orient: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, outprec: u32, clipprec: u32, quality: u32, pitch: u32, face: PCWSTR) -> HFONT;
    pub fn CreateSolidBrush(c: COLORREF) -> HBRUSH;
    pub fn DeleteObject(o: HGDIOBJ) -> i32;
    pub fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    pub fn SetTextColor(hdc: HDC, c: COLORREF) -> u32;
    pub fn AddFontMemResourceEx(data: *const c_void, size: u32, res: *const c_void, num: *mut u32) -> HANDLE;
    pub fn SelectObject(hdc: HDC, obj: HGDIOBJ) -> HGDIOBJ;
    pub fn CreateCompatibleDC(hdc: HDC) -> HDC;
    pub fn CreateCompatibleBitmap(hdc: HDC, w: i32, h: i32) -> windows::Win32::Graphics::Gdi::HBITMAP;
    pub fn DeleteDC(hdc: HDC) -> i32;
    pub fn GetDIBits(hdc: HDC, bmp: windows::Win32::Graphics::Gdi::HBITMAP, start: u32, lines: u32, bits: *mut c_void, bi: *mut c_void, usage: u32) -> i32;
    pub fn CreateRoundRectRgn(x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> *mut c_void;
    pub fn GetDeviceCaps(hdc: HDC, index: i32) -> i32;
    pub fn FillRect(hdc: HDC, rc: *const RECT, brush: HBRUSH) -> i32;
    pub fn DrawTextW(hdc: HDC, text: PCWSTR, cch: i32, rc: *mut RECT, format: u32) -> i32;
}

#[link(name = "winmm")]
extern "system" {
    pub fn timeBeginPeriod(ms: u32) -> u32;
    pub fn timeEndPeriod(ms: u32) -> u32;
}

pub const VREFRESH: i32 = 116;

#[link(name = "shell32")]
extern "system" {
    pub fn ShellExecuteExW(info: *mut SHELLEXECUTEINFOW) -> i32;
    pub fn SHGetFileInfoW(path: PCWSTR, attrs: u32, info: *mut SHFILEINFOW, size: u32, flags: u32) -> usize;
    pub fn DragAcceptFiles(hwnd: HWND, accept: i32);
    pub fn DragQueryFileW(drop: windows::Win32::UI::Shell::HDROP, index: u32, buf: PWSTR, max: u32) -> u32;
    pub fn DragFinish(drop: windows::Win32::UI::Shell::HDROP);
    pub fn Shell_NotifyIconW(msg: u32, data: *const c_void) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    pub fn CoInitializeEx(reserved: *const c_void, coinit: u32) -> i32;
    pub fn CoUninitialize();
    pub fn CoTaskMemFree(p: *const c_void);
    pub fn CoCreateGuid(g: *mut windows::core::GUID) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    pub fn DwmSetWindowAttribute(hwnd: HWND, attr: u32, val: *const c_void, size: u32) -> i32;
    pub fn DwmExtendFrameIntoClientArea(hwnd: HWND, margins: *const windows::Win32::UI::Controls::MARGINS) -> i32;
    pub fn DwmFlush() -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    pub fn RegCreateKeyExW(key: HKEY, sub: PCWSTR, reserved: u32, class: PCWSTR, options: u32, sam: u32, sa: *const c_void, out: *mut HKEY, disp: *mut u32) -> i32;
    pub fn RegSetValueExW(key: HKEY, name: PCWSTR, reserved: u32, ty: u32, data: *const u8, len: u32) -> i32;
    pub fn RegQueryValueExW(key: HKEY, name: PCWSTR, reserved: *const u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> i32;
    pub fn RegDeleteValueW(key: HKEY, name: PCWSTR) -> i32;
    pub fn RegOpenKeyExW(key: HKEY, sub: PCWSTR, options: u32, sam: u32, out: *mut HKEY) -> i32;
    pub fn RegCloseKey(key: HKEY) -> i32;
}

pub type HKEY = *mut c_void;
pub const HKEY_CURRENT_USER: HKEY = 0x80000001u32 as usize as HKEY;
pub const KEY_READ: u32 = 0x20019;
pub const KEY_WRITE: u32 = 0x20006;
pub const REG_SZ: u32 = 1;
pub const RRF_RT_REG_SZ: u32 = 2;

// 消息常量（部分在 crate 中缺失的在这里补齐）
pub const WM_NULL: u32 = 0;
pub const WM_CREATE: u32 = 0x0001;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_MOVE: u32 = 0x0003;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_ACTIVATE: u32 = 0x0006;
pub const WM_SETFOCUS: u32 = 0x0007;
pub const WM_KILLFOCUS: u32 = 0x0008;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_QUIT: u32 = 0x0012;
pub const PM_REMOVE: u32 = 0x0001;
pub const QS_ALLINPUT: u32 = 0x04FF;
pub const INFINITE: u32 = 0xFFFF_FFFF;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_QUERYENDSESSION: u32 = 0x0011;
pub const WM_ENDSESSION: u32 = 0x0016;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_SHOWWINDOW: u32 = 0x0018;
pub const WM_SETTINGCHANGE: u32 = 0x001A;
pub const WM_SYSCOMMAND: u32 = 0x0112;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_HOTKEY: u32 = 0x0312;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const WM_CAPTURECHANGED: u32 = 0x0215;
pub const WM_ENTERSIZEMOVE: u32 = 0x0231;
pub const WM_EXITSIZEMOVE: u32 = 0x0232;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_COMMAND: u32 = 0x0111;
pub const WM_CTLCOLOREDIT: u32 = 0x0133;
pub const WM_CTLCOLORSTATIC: u32 = 0x0138;
pub const WM_NCCREATE: u32 = 0x0081;
pub const WM_NCCALCSIZE: u32 = 0x0083;
pub const WM_NCHITTEST: u32 = 0x0084;
pub const WM_NCACTIVATE: u32 = 0x0086;
pub const WM_NCPAINT: u32 = 0x0085;
pub const WM_GETMINMAXINFO: u32 = 0x0024;
pub const WM_DPICHANGED: u32 = 0x02E0;
pub const WM_DISPLAYCHANGE: u32 = 0x007E;
pub const WM_DROPFILES: u32 = 0x0233;
pub const WM_APP: u32 = 0x8000;
pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_WORKER_SHOW: u32 = WM_APP + 2;
pub const WM_APP_JOB_DONE: u32 = WM_APP + 3;
pub const WM_APP_TOAST: u32 = WM_APP + 4;
pub const WM_APP_GAME_EVENT: u32 = WM_APP + 5;
pub const WM_APP_POLL: u32 = WM_APP + 6;

pub const EM_SETSEL: u32 = 0x00B1;
pub const EM_SETMARGINS: u32 = 0x00D3;
pub const EC_LEFTMARGIN: usize = 0x1;
pub const EC_RIGHTMARGIN: usize = 0x2;
pub const ES_LEFT: u32 = 0x0000;
pub const ES_CENTER: u32 = 0x0001;
pub const ES_AUTOHSCROLL: u32 = 0x0080;
pub const ES_NOHIDESEL: u32 = 0x0100;
pub const WS_OVERLAPPED: u32 = 0x00000000;
pub const WS_POPUP: u32 = 0x80000000;
pub const WS_CHILD: u32 = 0x40000000;
pub const WS_VISIBLE: u32 = 0x10000000;
pub const WS_MINIMIZEBOX: u32 = 0x00020000;
pub const WS_MAXIMIZEBOX: u32 = 0x00010000;
pub const WS_THICKFRAME: u32 = 0x00040000;
pub const WS_SYSMENU: u32 = 0x00080000;
pub const WS_CAPTION: u32 = 0x00C00000;
pub const WS_CLIPCHILDREN: u32 = 0x02000000;
pub const WS_CLIPSIBLINGS: u32 = 0x04000000;
pub const WS_EX_TRANSPARENT: u32 = 0x00000020;
pub const WS_EX_TOPMOST: u32 = 0x00000008;
pub const WS_EX_TOOLWINDOW: u32 = 0x00000080;
pub const WS_EX_NOACTIVATE: u32 = 0x08000000;
pub const WS_EX_APPWINDOW: u32 = 0x00040000;
pub const WS_EX_LAYERED: u32 = 0x00080000;
pub const LWA_ALPHA: u32 = 0x00000002;
pub const SM_XVIRTUALSCREEN: i32 = 76;
pub const SM_YVIRTUALSCREEN: i32 = 77;
pub const SM_CXVIRTUALSCREEN: i32 = 78;
pub const SM_CYVIRTUALSCREEN: i32 = 79;
pub const DT_CENTER: u32 = 0x00000001;
pub const DT_VCENTER: u32 = 0x00000004;
pub const DT_SINGLELINE: u32 = 0x00000020;
pub const DT_NOPREFIX: u32 = 0x00000800;
pub const CS_HREDRAW: u32 = 0x0002;
pub const CS_VREDRAW: u32 = 0x0001;
pub const CS_DBLCLKS: u32 = 0x0008;
pub const IDC_ARROW: PCWSTR = PCWSTR(32512_usize as *const u16);
pub const IDC_CROSS: PCWSTR = PCWSTR(32515_usize as *const u16);
pub const IDC_HAND: PCWSTR = PCWSTR(32649_usize as *const u16);
pub const IDC_IBEAM: PCWSTR = PCWSTR(32513_usize as *const u16);
pub const IDC_SIZEALL: PCWSTR = PCWSTR(32646_usize as *const u16);
pub const IDC_SIZEWE: PCWSTR = PCWSTR(32644_usize as *const u16);
pub const IDC_SIZENS: PCWSTR = PCWSTR(32645_usize as *const u16);
pub const IDC_SIZENWSE: PCWSTR = PCWSTR(32642_usize as *const u16);
pub const IDC_SIZENESW: PCWSTR = PCWSTR(32643_usize as *const u16);
pub const HTCLIENT: isize = 1;
pub const HTCAPTION: isize = 2;
pub const HTLEFT: isize = 10;
pub const HTRIGHT: isize = 11;
pub const HTTOP: isize = 12;
pub const HTTOPLEFT: isize = 13;
pub const HTTOPRIGHT: isize = 14;
pub const HTBOTTOM: isize = 15;
pub const HTBOTTOMLEFT: isize = 16;
pub const HTBOTTOMRIGHT: isize = 17;
pub const SM_CXSIZEFRAME: i32 = 32;
pub const SM_CYSIZEFRAME: i32 = 33;
pub const SM_CXPADDEDBORDER: i32 = 92;
pub const SM_CXICON: i32 = 11;
pub const SM_CXSMICON: i32 = 49;
pub const GWL_STYLE: i32 = -16;
pub const GWL_EXSTYLE: i32 = -20;
pub const GW_OWNER: u32 = 4;
pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_NOZORDER: u32 = 0x0004;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_FRAMECHANGED: u32 = 0x0020;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const SWP_HIDEWINDOW: u32 = 0x0080;
pub const SC_MINIMIZE: usize = 0xF020;
pub const SC_MAXIMIZE: usize = 0xF030;
pub const SC_RESTORE: usize = 0xF120;
pub const SC_CLOSE: usize = 0xF060;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const TME_LEAVE: u32 = 0x00000002;
pub const NIN_SELECT: u32 = 0x0400;
pub const NIN_KEYSELECT: u32 = 0x0401;
pub const NIN_BALLOONUSERCLICK: u32 = 0x0405;
pub const WM_CONTEXTMENU: u32 = 0x007B;
pub const MF_STRING: u32 = 0x00000000;
pub const MF_SEPARATOR: u32 = 0x00000800;
pub const MF_GRAYED: u32 = 0x00000001;
pub const MF_DISABLED: u32 = 0x00000002;
pub const MF_CHECKED: u32 = 0x00000008;
pub const TPM_RIGHTBUTTON: u32 = 0x0002;
pub const TPM_BOTTOMALIGN: u32 = 0x0020;
pub const TPM_NONOTIFY: u32 = 0x0080;
pub const TPM_RETURNCMD: u32 = 0x0100;
pub const MB_OK: u32 = 0x0;
pub const MB_YESNO: u32 = 0x4;
pub const MB_OKCANCEL: u32 = 0x1;
pub const MB_ICONQUESTION: u32 = 0x20;
pub const MB_ICONWARNING: u32 = 0x30;
pub const MB_ICONINFORMATION: u32 = 0x40;
pub const MB_ICONERROR: u32 = 0x10;
pub const MB_TOPMOST: u32 = 0x40000;
pub const IDYES: i32 = 6;
pub const IDNO: i32 = 7;
pub const IDOK: i32 = 1;
pub const IDCANCEL: i32 = 2;
pub const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
pub const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWA_CAPTION_COLOR: u32 = 35;
pub const DWMWCP_ROUND: u32 = 2;
pub const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
pub const DWMSBT_MAINWINDOW: u32 = 2; // Mica
pub const DWMSBT_TRANSIENTWINDOW: u32 = 3; // Acrylic
pub const ACCENT_ENABLE_ACRYLICBLURBEHIND: i32 = 4;
pub const ACCENT_ENABLE_BLURBEHIND: i32 = 3;
pub const WCA_ACCENT_POLICY: i32 = 19;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_F5: u32 = 0x74;
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_NOREPEAT: u32 = 0x4000;
pub const MK_CONTROL: usize = 0x0008;
pub const VK_SHIFT: i32 = 0x10;
pub const VK_CONTROL: i32 = 0x11;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const NIM_ADD: u32 = 0;
pub const NIM_MODIFY: u32 = 1;
pub const NIM_DELETE: u32 = 2;
pub const NIF_MESSAGE: u32 = 1;
pub const NIF_ICON: u32 = 2;
pub const NIF_TIP: u32 = 4;
pub const NIF_INFO: u32 = 0x10;
pub const NIIF_INFO: u32 = 1;
pub const NIIF_ERROR: u32 = 3;
pub const SM_CXSCREEN: i32 = 0;
pub const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
pub const MONITOR_DEFAULTTONEAREST: u32 = 2;
pub const RDW_INVALIDATE: u32 = 0x0001;
pub const RDW_UPDATENOW: u32 = 0x0100;
pub const EM_SETCUEBANNER: u32 = 0x1501;
pub const SM_CYSCREEN: i32 = 1;
pub const WM_GETICON: u32 = 0x007F;
pub const ICON_BIG: usize = 1;
pub const ICON_SMALL: usize = 0;
pub const ICON_SMALL2: usize = 2;