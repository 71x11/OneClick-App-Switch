// 系统托盘图标与右键菜单
#![allow(dead_code)]
use crate::l10n::t;
use crate::util::to_wide;
use crate::w32;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::HICON;

#[repr(C)]
struct NotifyIconDataW {
    cb_size: u32,
    hwnd: HWND,
    u_id: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: HICON,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: [u32; 4],
    h_balloon_icon: HICON,
}

fn fill_wide(dst: &mut [u16], s: &str) {
    for c in dst.iter_mut() {
        *c = 0;
    }
    for (i, ch) in s.encode_utf16().enumerate() {
        if i + 1 >= dst.len() {
            break;
        }
        dst[i] = ch;
    }
}

pub struct Tray {
    pub hwnd: HWND,
    pub icon: HICON,
    pub added: bool,
    pub tip: String,
}

impl Tray {
    pub fn create(hwnd: HWND) -> Tray {
        let exe = crate::core::current_exe_path();
        let mut hicon = HICON(std::ptr::null_mut());
        unsafe {
            let wexe = to_wide(&exe);
            let n = w32::PrivateExtractIconsW(PCWSTR(wexe.as_ptr()), 0, 32, 32, &mut hicon, std::ptr::null_mut(), 1, 0);
            if n == 0 || hicon.0.is_null() {
                hicon = w32::LoadIconW(windows::Win32::Foundation::HINSTANCE(std::ptr::null_mut()), w32::IDC_ARROW);
                // 兜底使用系统应用程序图标
                hicon = w32::LoadIconW(windows::Win32::Foundation::HINSTANCE(std::ptr::null_mut()), PCWSTR(32512 as usize as *const u16));
            }
        }
        let mut tray = Tray { hwnd, icon: hicon, added: false, tip: String::new() };
        tray.set_tip(&t("应用一键开关"));
        tray.add();
        tray
    }

    fn base_data(&self, tip: &str) -> NotifyIconDataW {
        let mut d = NotifyIconDataW {
            cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
            hwnd: self.hwnd,
            u_id: 1,
            u_flags: 0,
            u_callback_message: w32::WM_APP_TRAY,
            h_icon: self.icon,
            sz_tip: [0; 128],
            dw_state: 0,
            dw_state_mask: 0,
            sz_info: [0; 256],
            u_version: 0,
            sz_info_title: [0; 64],
            dw_info_flags: 0,
            guid_item: [0; 4],
            h_balloon_icon: HICON(std::ptr::null_mut()),
        };
        fill_wide(&mut d.sz_tip, tip);
        d
    }

    pub fn add(&mut self) {
        let mut d = self.base_data(&self.tip);
        // 必须带 NIF_MESSAGE | NIF_ICON | NIF_TIP：分别决定回调消息（点击/右键）、显示的图标和鼠标悬停提示
        d.u_flags = w32::NIF_MESSAGE | w32::NIF_ICON | w32::NIF_TIP;
        let ok = unsafe { w32::Shell_NotifyIconW(w32::NIM_ADD, &d as *const NotifyIconDataW as *const std::ffi::c_void) };
        self.added = ok != 0;
    }

    /// Explorer 重启后重新注册托盘图标
    pub fn re_add(&mut self) {
        self.added = false;
        self.add();
    }

    pub fn set_tip(&mut self, tip: &str) {
        let mut clip: String = tip.chars().take(63).collect();
        if clip.is_empty() {
            clip = t("应用一键开关");
        }
        if clip == self.tip && self.added {
            return;
        }
        self.tip = clip;
        if !self.added {
            return;
        }
        let mut d = self.base_data(&self.tip);
        d.u_flags = w32::NIF_TIP;
        unsafe {
            w32::Shell_NotifyIconW(w32::NIM_MODIFY, &d as *const NotifyIconDataW as *const std::ffi::c_void);
        }
    }

    pub fn balloon(&self, title: &str, message: &str, is_error: bool) {
        if !self.added || message.is_empty() {
            return;
        }
        let mut d = self.base_data(&self.tip);
        d.u_flags = w32::NIF_INFO;
        fill_wide(&mut d.sz_info, message);
        fill_wide(&mut d.sz_info_title, title);
        d.dw_info_flags = if is_error { w32::NIIF_ERROR } else { w32::NIIF_INFO };
        d.u_version = 3500;
        unsafe {
            w32::Shell_NotifyIconW(w32::NIM_MODIFY, &d as *const NotifyIconDataW as *const std::ffi::c_void);
        }
    }

    pub fn remove(&mut self) {
        if self.added {
            let d = self.base_data(&self.tip);
            unsafe {
                w32::Shell_NotifyIconW(w32::NIM_DELETE, &d as *const NotifyIconDataW as *const std::ffi::c_void);
            }
            self.added = false;
        }
    }

    /// 弹出右键菜单并返回选中的命令：1 显示主窗口 / 2 一键打开全部 / 3 一键关闭全部 / 4 退出
    pub fn popup_menu(&self) -> i32 {
        unsafe {
            let menu = w32::CreatePopupMenu();
            if menu.0.is_null() {
                return 0;
            }
            let add = |id: usize, text: &str| {
                let w = to_wide(text);
                w32::AppendMenuW(menu, w32::MF_STRING, id, PCWSTR(w.as_ptr()));
            };
            add(1, &t("显示主窗口"));
            w32::AppendMenuW(menu, w32::MF_SEPARATOR, 0, PCWSTR::null());
            add(2, &t("一键打开全部"));
            add(3, &t("一键关闭全部"));
            w32::AppendMenuW(menu, w32::MF_SEPARATOR, 0, PCWSTR::null());
            add(5, &t("打开设置"));
            add(6, &t("打开运行日志"));
            add(7, &t("生成诊断报告"));
            w32::AppendMenuW(menu, w32::MF_SEPARATOR, 0, PCWSTR::null());
            add(4, &t("退出应用一键开关"));
            let mut pt = POINT { x: 0, y: 0 };
            w32::GetCursorPos(&mut pt);
            w32::SetForegroundWindow(self.hwnd);
            let cmd = w32::TrackPopupMenu(
                menu,
                w32::TPM_RIGHTBUTTON | w32::TPM_RETURNCMD | w32::TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                std::ptr::null(),
            );
            w32::DestroyMenu(menu);
            w32::PostMessageW(self.hwnd, w32::WM_NULL, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
            cmd
        }
    }
}

#[allow(dead_code)]
fn _unused(_: PWSTR) {}