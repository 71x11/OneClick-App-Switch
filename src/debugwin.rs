// 调试模式窗口：一键模拟各种运行条件并运行功能自检，帮助发现功能联动中的异常
#![allow(dead_code)]
use crate::diag;
use crate::gfx::{HAlign, Rect, VAlign};
use crate::l10n::{t, tf};
use crate::mainwin::{self, DebugCheck, DebugTaskKind};
use crate::shell::{self, CapCmd};
use crate::theme::{self, Theme};
use crate::ui::{self, BtnIcon, BtnKind};
use crate::w32;
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::HICON;

const CLASS_DEBUG: &str = "OneClickAppsRustDebug";
const CARD_GAP: f32 = 12.0;
const BTN_H: f32 = 38.0;
const BTN_GAP: f32 = 10.0;

struct Status {
    text: String,
    is_error: bool,
}

struct DebugState {
    hwnd: HWND,
    owner: HWND,
    ui: ui::Ui,
    theme: Theme,
    t0: u64,
    entrance_anchor: (f32, f32),
    anim_on: bool,
    request_close: bool,
    scroll_ready: bool,
    real: bool,
    results: Vec<DebugCheck>,
    status: Option<Status>,
    want_self_test: bool,
}

thread_local! {
    static STATE: RefCell<Option<DebugState>> = const { RefCell::new(None) };
    static WIN: Cell<isize> = const { Cell::new(0) };
}

fn with_state<R>(f: impl FnOnce(&mut DebugState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        b.as_mut().map(f)
    })
}

pub fn close_if_open() {
    let h = WIN.with(|w| w.get());
    if h != 0 {
        unsafe {
            let hw = HWND(h as *mut std::ffi::c_void);
            if w32::IsWindow(hw) != 0 {
                w32::PostMessageW(hw, w32::WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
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
    shell::register_class(CLASS_DEBUG, wnd_proc, HICON(std::ptr::null_mut()), false);
    let settings = mainwin::settings_clone();
    let theme = Theme::from_settings(&settings);
    let style = w32::WS_POPUP | w32::WS_THICKFRAME | w32::WS_MINIMIZEBOX | w32::WS_MAXIMIZEBOX | w32::WS_SYSMENU | w32::WS_CLIPCHILDREN;
    let title = t("调试模式");
    let hwnd = shell::create_window(CLASS_DEBUG, &title, style, 0, 0, 0, 200, 200, owner);
    if hwnd.0.is_null() {
        return Err(t("创建调试窗口失败"));
    }
    let scale = shell::dpi_scale(hwnd);
    let work = shell::work_area_for_window(owner);
    let (w, h) = shell::clamp_size_to_work((920.0 * scale).round() as i32, (820.0 * scale).round() as i32, &work, 12);
    let (x, y) = shell::center_on_owner(owner, w, h);
    unsafe {
        w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), x, y, w, h, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
    }
    shell::set_min_size(hwnd, 720, 620);
    let mut ui = ui::Ui::new(hwnd)?;
    ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
    ui.reduce_motion = settings.reduce_motion;
    let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
    let st = DebugState {
        hwnd,
        owner,
        ui,
        theme,
        t0: ui::now_ms(),
        entrance_anchor,
        anim_on: false,
        request_close: false,
        scroll_ready: false,
        real: false,
        results: Vec::new(),
        status: None,
        want_self_test: false,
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

impl DebugState {
    fn desc_h(&mut self, text: &str, size: f32, weight: u32, width: f32) -> f32 {
        self.ui.wrapped_size(text, size, weight, width.max(20.0)).1
    }

    fn set_status(&mut self, text: impl Into<String>, is_error: bool) {
        self.status = Some(Status { text: text.into(), is_error });
        shell::invalidate(self.hwnd);
    }

    fn apply_result(&mut self, res: Result<String, String>) -> bool {
        match res {
            Ok(msg) => {
                self.set_status(msg, false);
                true
            }
            Err(msg) => {
                self.set_status(msg, true);
                false
            }
        }
    }

    fn run_self_test(&mut self) {
        let results = mainwin::debug_self_test();
        let passed = results.iter().filter(|r| r.ok).count();
        let total = results.len();
        self.results = results;
        if passed == total {
            self.set_status(tf("自检完成：{0}/{1} 项全部通过", &[passed.to_string(), total.to_string()]), false);
        } else {
            self.set_status(tf("自检完成：{0}/{1} 项通过，{2} 项异常，请查看下方结果", &[passed.to_string(), total.to_string(), (total - passed).to_string()]), true);
        }
    }

    fn run_all_safe(&mut self) {
        let mut ok = 0usize;
        let mut skipped = 0usize;
        let mut first_err = String::new();
        let count = |res: Result<String, String>, ok: &mut usize, skipped: &mut usize, first_err: &mut String| {
            match res {
                Ok(_) => *ok += 1,
                Err(e) => {
                    *skipped += 1;
                    if first_err.is_empty() {
                        *first_err = e;
                    }
                }
            }
        };
        count(mainwin::debug_simulate_background(true), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_trim_memory(), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_show_toast(false), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_show_toast(true), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_tray_balloon(false), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_tray_balloon(true), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_simulate_update_found(), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_simulate_task(DebugTaskKind::Timed, false, false), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_simulate_task(DebugTaskKind::Timed, true, false), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_simulate_task(DebugTaskKind::Process, false, false), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_simulate_auto_restart(false), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_simulate_game_start(false), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_simulate_game_exit(false), &mut ok, &mut skipped, &mut first_err);
        count(mainwin::debug_simulate_background(false), &mut ok, &mut skipped, &mut first_err);
        diag::log(&format!("[调试] 一键运行全部安全模拟：成功 {} 项，跳过/不可用 {} 项", ok, skipped));
        if skipped == 0 {
            self.set_status(tf("一键安全模拟完成：{0} 项均已触发，详见运行日志", &[ok.to_string()]), false);
        } else {
            diag::log(&format!("[调试] 首个跳过原因：{}", first_err));
            self.set_status(
                tf("一键安全模拟完成：成功 {0} 项，跳过/不可用 {1} 项（{2}）", &[ok.to_string(), skipped.to_string(), first_err]),
                false,
            );
        }
    }

    fn check_row_h(&mut self, detail: &str, text_w: f32) -> f32 {
        let dh = self.desc_h(detail, 11.5, 400, text_w);
        12.0 + self.ui.line_h(13.5, 600) + 3.0 + dh + 12.0
    }

    fn checks_card_h(&mut self, iw: f32) -> f32 {
        let lh15 = self.ui.line_h(15.0, 700);
        let desc = t("运行“运行全部自检”后在此列出每项检查的通过 / 失败与说明；结果同时写入 run.log 便于追踪");
        let dh = self.desc_h(&desc, 12.0, 400, iw);
        let head = lh15 + 4.0 + dh + 12.0;
        let body = if self.results.is_empty() {
            58.0
        } else {
            let res = self.results.clone();
            let text_w = (iw - 24.0 - 58.0 - 10.0).max(80.0);
            let mut h = 0.0;
            for (i, r) in res.iter().enumerate() {
                h += self.check_row_h(&r.detail, text_w);
                if i + 1 < res.len() {
                    h += 8.0;
                }
            }
            h
        };
        14.0 + head + body + 16.0
    }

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
        let cap_title = t("调试模式");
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
            let title_lbl = t("调试模式");
            self.ui.gfx.draw_text_in(Rect::new(root_x, y + hy, root_w * 0.65, 34.0), &title_lbl, 25.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let sub = t("一键模拟各种运行条件并检查功能联动，帮助快速发现异常");
            self.ui.gfx.draw_text_in(Rect::new(root_x, y + hy + 33.0, root_w * 0.8, 19.0), &sub, 12.5, 400, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, true);
            let badge_txt = t("调试工具");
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
        let ix = card_x + 16.0;
        let footer_top = h - 16.0 - 38.0;
        let area = Rect::new(card_x, y, (w - 10.0 - card_x).max(100.0), (footer_top - 10.0 - y).max(60.0));
        let gap = CARD_GAP;

        // 预计算总高度
        let c1_desc = t("安全模拟只记录并提示将发生什么，不会实际启动 / 关闭应用；真实执行会调用与正式功能相同的链路，请谨慎操作");
        let c1_head = lh15 + 4.0 + self.desc_h(&c1_desc, 12.0, 400, iw);
        let h1 = 14.0 + c1_head + 12.0 + 36.0 + BTN_GAP + BTN_H + 16.0;

        let c2_desc = t("模拟应用内 toast、系统托盘气泡、后台发现更新时的系统通知提醒与启动失败错误对话框，检查通知开关、提示样式与置顶行为");
        let c2_head = lh15 + 4.0 + self.desc_h(&c2_desc, 12.0, 400, iw);
        let h2 = 14.0 + c2_head + 12.0 + BTN_H * 4.0 + BTN_GAP * 3.0 + 16.0;

        let c3_desc = t("模拟定时 / 进程触发任务与进程掉线自动拉起；安全模拟只计算并提示将执行什么，真实执行才会实际启动或关闭应用");
        let c3_head = lh15 + 4.0 + self.desc_h(&c3_desc, 12.0, 400, iw);
        let h3 = 14.0 + c3_head + 12.0 + BTN_H * 2.0 + BTN_GAP + 16.0;

        let c4_desc = t("模拟游戏启动与退出，检查“启动时自动关闭当前应用、退出后恢复”的联动；需要先开启游戏模式并在“管理游戏”里添加游戏");
        let c4_head = lh15 + 4.0 + self.desc_h(&c4_desc, 12.0, 400, iw);
        let h4 = 14.0 + c4_head + 12.0 + BTN_H + 16.0;

        let c5_desc = t("模拟进入后台 / 回到前台与立即回收内存（不会隐藏主窗口）；也可以直接打开运行日志或生成诊断报告核对联动记录");
        let c5_head = lh15 + 4.0 + self.desc_h(&c5_desc, 12.0, 400, iw);
        let h5 = 14.0 + c5_head + 12.0 + BTN_H * 3.0 + BTN_GAP * 2.0 + 16.0;

        let h6 = self.checks_card_h(iw);

        let total = h1 + gap + h2 + gap + h3 + gap + h4 + gap + h5 + gap + h6 + gap + 8.0;
        let sid = ui::wid("debug_scroll");
        let off = self.ui.begin_scroll(sid, area, total, area.h, false);
        let mut cy = area.y - off;

        // ===== 模拟控制 =====
        let dy = slide(60, 12.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h1 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h1), 20.0);
                let title = t("模拟模式与一键运行");
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                let dcol = if self.real { theme::DANGER } else { theme::rgb(100, 116, 139) };
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 4.0, iw, c1_head - lh15 - 4.0 + 1.0), &c1_desc, 12.0, 400, dcol, HAlign::Left, VAlign::Top, true, false);
                let by = cy + 14.0 + c1_head + 12.0;
                let bw = (iw - BTN_GAP) / 2.0;
                let r_safe = Rect::new(ix, by, bw, 36.0);
                let r_real = Rect::new(ix + bw + BTN_GAP, by, bw, 36.0);
                let safe_lbl = t("安全模拟（默认）");
                let real_lbl = t("真实执行（会启停应用）");
                let safe_tip = t("只记录并提示将会发生什么，不会实际启动或关闭任何应用");
                let real_tip = t("调用与正式功能相同的链路，可能实际启动 / 关闭应用或触发游戏模式");
                if self.ui.button_ex(&theme, ui::wid("dbg_mode_safe"), r_safe, &safe_lbl, 12.5, if self.real { BtnKind::Secondary } else { BtnKind::Primary }, BtnIcon::None, true, Some(&safe_tip)) {
                    self.real = false;
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_mode_real"), r_real, &real_lbl, 12.5, if self.real { BtnKind::Primary } else { BtnKind::Secondary }, BtnIcon::None, true, Some(&real_tip)) {
                    self.real = true;
                }
                let ry = by + 36.0 + BTN_GAP;
                let r_all = Rect::new(ix, ry, bw, BTN_H);
                let r_test = Rect::new(ix + bw + BTN_GAP, ry, bw, BTN_H);
                if self.ui.button_ex(&theme, ui::wid("dbg_run_all"), r_all, &t("一键运行全部安全模拟"), 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("依次触发通知、任务、自动拉起、游戏模式与后台回收的安全模拟（不会真实启停应用）"))) {
                    self.run_all_safe();
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_self_test"), r_test, &t("运行全部自检"), 13.0, BtnKind::Primary, BtnIcon::None, true, Some(&t("检查配置、语言、任务、进程、托盘、快捷键与窗口状态，并列出通过 / 失败结果"))) {
                    // 自检结果会改变下方“自检结果”卡片高度：在下一帧再写入结果并重算布局，避免同帧重排溢出
                    self.want_self_test = true;
                    self.set_status(t("正在运行自检…"), false);
                }
            }
            cy += h1 + gap - dy;
        }

        // ===== 通知与弹窗 =====
        let dy = slide(100, 12.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h2 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h2), 20.0);
                let title = t("通知与弹窗");
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 4.0, iw, c2_head - lh15 - 4.0 + 1.0), &c2_desc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let by = cy + 14.0 + c2_head + 12.0;
                let bw = (iw - BTN_GAP) / 2.0;
                let b0 = Rect::new(ix, by, bw, BTN_H);
                let b1 = Rect::new(ix + bw + BTN_GAP, by, bw, BTN_H);
                let b2 = Rect::new(ix, by + BTN_H + BTN_GAP, bw, BTN_H);
                let b3 = Rect::new(ix + bw + BTN_GAP, by + BTN_H + BTN_GAP, bw, BTN_H);
                let b4 = Rect::new(ix, by + (BTN_H + BTN_GAP) * 2.0, iw, BTN_H);
                let b5 = Rect::new(ix, by + (BTN_H + BTN_GAP) * 3.0, iw, BTN_H);
                if self.ui.button_ex(&theme, ui::wid("dbg_toast_ok"), b0, &t("普通通知（应用内 toast）"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟启动成功、自动拉起等普通提示；主窗口在后台时会按真实逻辑转为托盘气泡"))) {
                    let r = mainwin::debug_show_toast(false);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_toast_err"), b1, &t("错误通知（应用内 toast）"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟启动失败、关闭失败或任务异常等错误提示"))) {
                    let r = mainwin::debug_show_toast(true);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_tray_ok"), b2, &t("托盘普通气泡"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("直接通过系统托盘发送普通气泡，验证 Windows 原生通知设置"))) {
                    let r = mainwin::debug_tray_balloon(false);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_tray_err"), b3, &t("托盘错误气泡"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("直接通过系统托盘发送错误气泡，验证系统通知与免打扰状态"))) {
                    let r = mainwin::debug_tray_balloon(true);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_error_dialog"), b4, &t("模拟启动失败错误弹窗"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("走真实错误弹窗链路，检查置顶、标题、正文与关闭按钮"))) {
                    let r = mainwin::debug_show_error_dialog();
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_update_found"), b5, &t("模拟后台发现更新"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟后台定时检查发现新版本：弹出系统通知提醒，点击通知即可打开更新窗口"))) {
                    let r = mainwin::debug_simulate_update_found();
                    self.apply_result(r);
                }
            }
            cy += h2 + gap - dy;
        }

        // ===== 任务与自动拉起 =====
        let dy = slide(140, 12.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h3 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h3), 20.0);
                let title = t("任务与自动拉起");
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 4.0, iw, c3_head - lh15 - 4.0 + 1.0), &c3_desc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let by = cy + 14.0 + c3_head + 12.0;
                let bw = (iw - BTN_GAP) / 2.0;
                let b0 = Rect::new(ix, by, bw, BTN_H);
                let b1 = Rect::new(ix + bw + BTN_GAP, by, bw, BTN_H);
                let b2 = Rect::new(ix, by + BTN_H + BTN_GAP, bw, BTN_H);
                let b3 = Rect::new(ix + bw + BTN_GAP, by + BTN_H + BTN_GAP, bw, BTN_H);
                if self.ui.button_ex(&theme, ui::wid("dbg_task_open"), b0, &t("模拟定时任务（启动）"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟定时 / 间隔任务到点并执行启动；有真实任务时优先使用该任务的动作与范围"))) {
                    let r = mainwin::debug_simulate_task(DebugTaskKind::Timed, false, self.real);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_task_close"), b1, &t("模拟定时任务（关闭）"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟定时 / 间隔任务到点并执行关闭；有真实任务时优先使用该任务的动作与范围"))) {
                    let r = mainwin::debug_simulate_task(DebugTaskKind::Timed, true, self.real);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_task_proc"), b2, &t("模拟进程触发任务"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟某个被监视进程启动后触发任务；有进程触发任务时优先使用该任务"))) {
                    let r = mainwin::debug_simulate_task(DebugTaskKind::Process, false, self.real);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_auto_restart"), b3, &t("模拟进程掉线自动拉起"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟应用意外退出后触发自动拉起；真实执行时会按隐藏启动等设置重新启动该应用"))) {
                    let r = mainwin::debug_simulate_auto_restart(self.real);
                    self.apply_result(r);
                }
            }
            cy += h3 + gap - dy;
        }

        // ===== 游戏模式 =====
        let dy = slide(180, 12.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h4 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h4), 20.0);
                let title = t("游戏模式");
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 4.0, iw, c4_head - lh15 - 4.0 + 1.0), &c4_desc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let by = cy + 14.0 + c4_head + 12.0;
                let bw = (iw - BTN_GAP) / 2.0;
                let b0 = Rect::new(ix, by, bw, BTN_H);
                let b1 = Rect::new(ix + bw + BTN_GAP, by, bw, BTN_H);
                if self.ui.button_ex(&theme, ui::wid("dbg_game_start"), b0, &t("模拟游戏启动"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟检测到游戏启动，检查是否按规则自动关闭当前正在运行的应用并显示通知"))) {
                    let r = mainwin::debug_simulate_game_start(self.real);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_game_exit"), b1, &t("模拟游戏退出"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("模拟检测到游戏退出，检查之前被游戏模式关闭的应用是否按规则恢复"))) {
                    let r = mainwin::debug_simulate_game_exit(self.real);
                    self.apply_result(r);
                }
            }
            cy += h4 + gap - dy;
        }

        // ===== 后台、回收与诊断 =====
        let dy = slide(220, 12.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h5 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h5), 20.0);
                let title = t("后台、内存回收与诊断");
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 4.0, iw, c5_head - lh15 - 4.0 + 1.0), &c5_desc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let by = cy + 14.0 + c5_head + 12.0;
                let bw = (iw - BTN_GAP) / 2.0;
                let b0 = Rect::new(ix, by, bw, BTN_H);
                let b1 = Rect::new(ix + bw + BTN_GAP, by, bw, BTN_H);
                let b2 = Rect::new(ix, by + BTN_H + BTN_GAP, bw, BTN_H);
                let b3 = Rect::new(ix + bw + BTN_GAP, by + BTN_H + BTN_GAP, bw, BTN_H);
                let b4 = Rect::new(ix, by + (BTN_H + BTN_GAP) * 2.0, iw, BTN_H);
                if self.ui.button_ex(&theme, ui::wid("dbg_bg_enter"), b0, &t("模拟进入后台"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("切换后台优先级并立即回收一次内存，不会隐藏主窗口"))) {
                    let r = mainwin::debug_simulate_background(true);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_bg_exit"), b1, &t("模拟回到前台"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("恢复前台优先级与列表轮询"))) {
                    let r = mainwin::debug_simulate_background(false);
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_trim"), b2, &t("立即回收一次内存"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("立即触发一次与后台相同的内存回收，便于观察是否正常执行"))) {
                    let r = mainwin::debug_trim_memory();
                    self.apply_result(r);
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_diag"), b3, &t("生成诊断报告"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("生成 diagnostics.txt 并打开，便于核对设置、运行状态与最近日志"))) {
                    let (path, _preview) = mainwin::make_diagnostics();
                    let opened = diag::open_text_file(&path).is_ok();
                    if opened {
                        self.set_status(tf("诊断报告已生成并打开：{0}", &[path]), false);
                    } else {
                        self.set_status(tf("诊断报告已生成：{0}（可用记事本打开）", &[path]), true);
                    }
                }
                if self.ui.button_ex(&theme, ui::wid("dbg_log"), b4, &t("打开运行日志"), 12.5, BtnKind::Secondary, BtnIcon::None, true, Some(&t("用默认程序打开 run.log，核对调试模拟与自检记录"))) {
                    mainwin::open_run_log();
                    self.set_status(t("已打开运行日志 run.log"), false);
                }
            }
            cy += h5 + gap - dy;
        }

        // ===== 自检结果 =====
        let dy = slide(260, 12.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h6 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h6), 20.0);
                let title = t("自检结果");
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw * 0.6, 22.0), &title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                if !self.results.is_empty() {
                    let passed = self.results.iter().filter(|r| r.ok).count();
                    let total_checks = self.results.len();
                    let badge_txt = tf("{0} / {1} 通过", &[passed.to_string(), total_checks.to_string()]);
                    let bw = self.ui.text_w(&badge_txt, 11.5, 600) + 20.0;
                    let bh = self.ui.line_h(11.5, 600) + 8.0;
                    let badge = Rect::new(ix + iw - bw, cy + 25.0 - bh / 2.0, bw, bh);
                    let (bg, border, fg) = if passed == total_checks {
                        (theme.accent_soft, theme.accent_soft_border, theme.accent_text)
                    } else {
                        (theme::rgb(254, 226, 226), theme::rgb(248, 113, 113), theme::DANGER)
                    };
                    self.ui.gfx.fill_round_rect(badge, 9.0, bg);
                    self.ui.gfx.stroke_round_rect(badge, 9.0, border, 1.0);
                    self.ui.gfx.draw_text_in(badge, &badge_txt, 11.5, 600, fg, HAlign::Center, VAlign::Center, false, false);
                }
                let desc = t("运行“运行全部自检”后在此列出每项检查的通过 / 失败与说明；结果同时写入 run.log 便于追踪");
                let dh = self.desc_h(&desc, 12.0, 400, iw);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 4.0, iw, dh + 1.0), &desc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let mut ry = cy + 14.0 + lh15 + 4.0 + dh + 12.0;
                if self.results.is_empty() {
                    let empty = Rect::new(ix, ry, iw, 58.0);
                    self.ui.gfx.fill_round_rect(empty, 14.0, theme.subtle);
                    self.ui.gfx.stroke_round_rect(empty, 14.0, theme.subtle_border, 1.0);
                    self.ui.gfx.draw_text_in(empty, &t("还没有运行自检；点击上方“运行全部自检”即可检查当前各项功能是否正常"), 12.0, 400, theme::TEXT_TERTIARY, HAlign::Center, VAlign::Center, false, true);
                } else {
                    let res = self.results.clone();
                    let badge_w = 58.0;
                    let text_w = (iw - 24.0 - badge_w - 10.0).max(80.0);
                    for r in &res {
                        let rh = self.check_row_h(&r.detail, text_w);
                        let row = Rect::new(ix, ry, iw, rh);
                        self.ui.gfx.fill_round_rect(row, 14.0, theme.subtle);
                        self.ui.gfx.stroke_round_rect(row, 14.0, theme.subtle_border, 1.0);
                        let pill = Rect::new(row.x + 12.0, row.cy() - 13.0, badge_w, 26.0);
                        let (bg, border, fg, lbl) = if r.ok {
                            (theme.accent_soft, theme.accent_soft_border, theme.accent_text, t("通过"))
                        } else {
                            (theme::rgb(254, 226, 226), theme::rgb(248, 113, 113), theme::DANGER, t("失败"))
                        };
                        self.ui.gfx.fill_round_rect(pill, 8.0, bg);
                        self.ui.gfx.stroke_round_rect(pill, 8.0, border, 1.0);
                        self.ui.gfx.draw_text_in(pill, &lbl, 11.5, 600, fg, HAlign::Center, VAlign::Center, false, false);
                        let tx = pill.right() + 10.0;
                        let name_h = self.ui.line_h(13.5, 600);
                        self.ui.gfx.draw_text_in(Rect::new(tx, row.y + 12.0, text_w, name_h + 1.0), &r.name, 13.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Top, false, true);
                        self.ui.gfx.draw_text_in(Rect::new(tx, row.y + 12.0 + name_h + 3.0, text_w, rh - 24.0 - name_h - 3.0 + 1.0), &r.detail, 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                        ry += rh + 8.0;
                    }
                }
            }
        }
        self.ui.end_scroll(&theme, sid);

        // ===== 底部状态与完成 =====
        let dy2 = slide(300, 8.0, &mut self.ui);
        {
            let fy = footer_top + dy2;
            let done_lbl = t("完成");
            let dw = (self.ui.text_w(&done_lbl, 13.0, 600) + 36.0).max(92.0);
            let done_r = Rect::new(root_x + root_w - dw, fy, dw, 38.0);
            let (text, color) = match &self.status {
                Some(s) => {
                    let c = if s.is_error { theme::DANGER } else { theme.accent_text };
                    (s.text.clone(), c)
                }
                None => (t("安全模拟不会实际启停应用；可随时运行自检检查功能联动").to_string(), theme::TEXT_TERTIARY),
            };
            let st_w = (done_r.x - 12.0 - root_x).max(40.0);
            self.ui.gfx.draw_text_in(Rect::new(root_x, fy, st_w, 38.0), &text, 11.5, 400, color, HAlign::Left, VAlign::Center, false, true);
            if self.ui.button_ex(&theme, ui::wid("btn_debug_done"), done_r, &done_lbl, 13.0, BtnKind::Primary, BtnIcon::None, true, None) {
                self.request_close = true;
            }
        }

        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(hwnd, animating, self.ui.fast_anim_active(), &mut self.anim_on);
    }
}

fn render(hwnd: HWND) {
    let (close, run_test) = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return (false, false),
        };
        let Some(st) = b.as_mut() else { return (false, false) };
        st.frame();
        (st.request_close, std::mem::take(&mut st.want_self_test))
    });
    if run_test {
        // 在帧绘制结束、UI 借用释放后再运行自检并写入结果；下一帧按真实结果高度重绘
        STATE.with(|s| {
            if let Ok(mut b) = s.try_borrow_mut() {
                if let Some(st) = b.as_mut() {
                    if st.hwnd == hwnd {
                        st.run_self_test();
                    }
                }
            }
        });
        shell::invalidate(hwnd);
    }
    if close {
        unsafe {
            w32::DestroyWindow(hwnd);
        }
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
                    .unwrap_or(920.0)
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
                    w32::SetFocus(st.hwnd);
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
        w32::WM_TIMER => {
            if wp.0 == shell::TIMER_ANIM {
                shell::anim_invalidate(hwnd);
            }
            LRESULT(0)
        }
        x if x == shell::WM_APP_REFRESH => {
            with_state(|st| {
                let s = mainwin::settings_clone();
                st.theme = Theme::from_settings(&s);
                st.ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &st.theme);
                st.ui.reduce_motion = s.reduce_motion;
                if !s.debug_mode {
                    st.request_close = true;
                }
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_CLOSE => {
            with_state(|st| st.request_close = true);
            render(hwnd);
            LRESULT(0)
        }
        w32::WM_DESTROY => {
            // 关闭调试面板时按主窗口真实状态恢复后台优先级，避免“模拟进入后台”残留
            mainwin::debug_cleanup();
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