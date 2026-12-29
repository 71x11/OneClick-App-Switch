// 设置窗口：主题色、皮肤与透明度、语言、关闭行为与开机启动
#![allow(dead_code)]
use crate::config::AppSettings;
use crate::dialog;
use crate::gfx::{HAlign, Rect, VAlign};
use crate::l10n::{self, t, tf};
use crate::mainwin;
use crate::shell::{self, CapCmd};
use crate::theme::{self, Theme};
use crate::ui::{self, BtnIcon, BtnKind, SwitchKind, Ui};
use crate::w32;
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

const CLASS_SETTINGS: &str = "OneClickAppsRustSettings";
const TIMER_STATUS: usize = 2;
const JOB_UPDATE: u32 = 0x9101;
const ROW_SCROLL_ID: &str = "settings_scroll";

#[repr(C)]
struct ChooseColorW {
    l_struct_size: u32,
    hwnd_owner: HWND,
    h_instance: *mut std::ffi::c_void,
    rgb_result: u32,
    lp_cust_colors: *mut u32,
    flags: u32,
    l_cust_data: isize,
    lpfn_hook: *const std::ffi::c_void,
    lp_template_name: *const u16,
}

#[link(name = "comdlg32")]
extern "system" {
    fn ChooseColorW(cc: *mut ChooseColorW) -> i32;
}

thread_local! {
    static CUSTOM_COLORS: RefCell<[u32; 16]> = const { RefCell::new([0; 16]) };
}

struct Status {
    text: String,
    is_error: bool,
    at: u64,
    timer_on: bool,
}

#[derive(Clone, PartialEq, Eq)]
enum PendingAction {
    OpenTasks,
    EditTasks,
    OpenLog,
    Diagnostics,
    OpenDebug,
    ClearLog,
    OpenConfigDir,
    OpenUpdatePage(String),
}

struct SettingsState {
    hwnd: HWND,
    owner: HWND,
    ui: Ui,
    theme: Theme,
    settings: AppSettings,
    status: Option<Status>,
    t0: u64,
    entrance_anchor: (f32, f32),
    anim_on: bool,
    request_close: bool,
    slider_drag: bool,
    pop_swatch: Option<(usize, u64)>,
    pop_skin: Option<u64>,
    panel_anim_at: Option<u64>,
    scroll_ready: bool,
    pending_action: Option<PendingAction>,
    pending_open_update: Option<crate::update::UpdateInfo>,
    update_checking: bool,
    update_status: String,
    /// 0 普通，1 发现新版本，2 检查失败
    update_status_kind: u8,
    update_url: String,
}

thread_local! {
    static STATE: RefCell<Option<SettingsState>> = const { RefCell::new(None) };
}

pub fn open(owner: HWND) -> Result<HWND, String> {
    shell::register_class(CLASS_SETTINGS, wnd_proc, windows::Win32::UI::WindowsAndMessaging::HICON(std::ptr::null_mut()), false);
    let settings = mainwin::settings_clone();
    let theme = Theme::from_settings(&settings);
    let style = w32::WS_POPUP | w32::WS_THICKFRAME | w32::WS_MINIMIZEBOX | w32::WS_MAXIMIZEBOX | w32::WS_SYSMENU | w32::WS_CLIPCHILDREN;
    let title = t("设置");
    let hwnd = shell::create_window(CLASS_SETTINGS, &title, style, 0, 0, 0, 200, 200, owner);
    if hwnd.0.is_null() {
        return Err(t("创建设置窗口失败"));
    }
    let scale = shell::dpi_scale(hwnd);
    let work = shell::work_area_for_window(owner);
    let (w, h) = shell::clamp_size_to_work((620.0 * scale).round() as i32, (950.0 * scale).round() as i32, &work, 12);
    let (x, y) = shell::center_on_owner(owner, w, h);
    unsafe {
        w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), x, y, w, h, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
    }
    shell::set_min_size(hwnd, 560, 620);
    let mut ui = Ui::new(hwnd)?;
    ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
    ui.reduce_motion = settings.reduce_motion;
    let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
    let st = SettingsState {
        hwnd,
        owner,
        ui,
        theme,
        settings,
        status: None,
        t0: ui::now_ms(),
        entrance_anchor,
        anim_on: false,
        request_close: false,
        slider_drag: false,
        pop_swatch: None,
        pop_skin: None,
        panel_anim_at: None,
        scroll_ready: false,
        pending_action: None,
        pending_open_update: None,
        update_checking: false,
        update_status: tf("当前版本 v{0}", &[crate::update::current_version().to_string()]),
        update_status_kind: 0,
        update_url: crate::update::releases_page().to_string(),
    };
    STATE.with(|s| *s.borrow_mut() = Some(st));
    unsafe {
        w32::ShowWindow(hwnd, w32::SW_SHOW);
        w32::SetForegroundWindow(hwnd);
    }
    shell::invalidate(hwnd);
    Ok(hwnd)
}

fn with_state<R>(f: impl FnOnce(&mut SettingsState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        b.as_mut().map(f)
    })
}

fn ease_out_back(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    // 比标准回弹更克制，弹一下立刻收稳，避免突兀的过冲
    let c1 = 1.25;
    let c3 = c1 + 1.0;
    1.0 + c3 * (p - 1.0).powi(3) + c1 * (p - 1.0).powi(2)
}

struct Metrics {
    area: Rect,
    card_x: f32,
    card_w: f32,
    total: f32,
}

impl SettingsState {
    // ---------- 布局测量 ----------
    fn desc_h(&mut self, text: &str, size: f32, weight: u32, width: f32) -> f32 {
        self.ui.wrapped_size(text, size, weight, width.max(20.0)).1
    }

    fn skin_card_h(&mut self, col_w: f32, desc: &str) -> f32 {
        let info_w = col_w - 24.0 - 22.0 - 6.0;
        let dh = self.desc_h(desc, 11.5, 400, info_w);
        let info_h = (self.ui.line_h(13.5, 600) + 3.0 + dh).max(22.0);
        12.0 + 70.0 + 10.0 + info_h + 12.0
    }

    fn general_row_h(&mut self, desc: &str, row_inner_w: f32) -> f32 {
        let text_w = row_inner_w - 38.0 - 12.0 - 10.0 - 54.0;
        let dh = self.desc_h(desc, 11.5, 400, text_w);
        let th = self.ui.line_h(13.5, 600) + 3.0 + dh;
        9.0 + th.max(38.0).max(32.0) + 9.0
    }

    fn metrics(&mut self, w: f32, h: f32) -> Metrics {
        let card_x = 22.0;
        let card_w = w - 22.0 - 34.0;
        let iw = card_w - 32.0;
        // 头部高度
        let head_h = 54.0;
        let area_top = shell::CAPTION_H + 18.0 + head_h + 16.0;
        let footer_top = h - 16.0 - 38.0;
        // 滚动区域向右延伸进窗口右侧留白，滚动条贴右停靠，不遮挡卡片右边缘
        let area = Rect::new(card_x + 0.0, area_top, (w - 10.0 - card_x).max(100.0), (footer_top - 10.0 - area_top).max(60.0));

        // 主题卡片
        let _tw = t("主题色");
        let tdesc = t("选中项、主要按钮、开关和强调文字使用的颜色");
        let pill_w = self.ui.text_w(&self.theme_pill_text(), 12.0, 600) + 20.0;
        let tleft_w = iw - pill_w - 8.0;
        let th_h = (self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&tdesc, 12.0, 400, tleft_w)).max(24.0);
        let sw = self.ui.wrapped_size("", 1.0, 400, 1.0);
        let _ = sw;
        let per_row = ((iw + 2.0) / 38.0).floor().max(1.0);
        let rows = (theme::PALETTE.len() as f32 / per_row).ceil();
        let h_theme = 14.0 + th_h + 12.0 + rows * 42.0 + 8.0 + 38.0 + 14.0;

        // 皮肤卡片
        let sdesc = t("默认皮肤清爽不透明；亚克力皮肤使用系统半透明模糊效果，可调整透明度");
        let sh_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&sdesc, 12.0, 400, iw);
        let col_w = (iw - 12.0) / 2.0;
        let c1 = self.skin_card_h(col_w, &t("不透明浅色背景，清晰稳定"));
        let c2 = self.skin_card_h(col_w, &t("半透明模糊背景，可调整透明度"));
        let mut h_skin = 14.0 + sh_h + 12.0 + c1.max(c2) + 16.0;
        if theme::is_acrylic(&self.settings) {
            let trans_val = tf("{0}%（越高越透明）", &[self.settings.acrylic_transparency.to_string()]);
            let pv_h = self.ui.line_h(11.5, 600) + 4.0;
            let ph = (self.ui.line_h(13.0, 600) + 2.0).max(pv_h) + 10.0 + 24.0 + 6.0 + self.ui.line_h(11.5, 400) + 1.0;
            let _ = trans_val;
            h_skin += 12.0 + 11.0 + ph + 12.0;
        }

        // 显示与动效（辅助功能）卡片
        let adesc = t("减少动效会关闭入场、悬停呼吸、平滑滚动和淡入淡出动画；高对比度会使用不透明背景并加深边框");
        let ah_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&adesc, 12.0, 400, iw);
        let row_inner = iw - 22.0;
        let a1 = self.general_row_h(&t("关闭界面入场、按钮悬停呼吸、按下缩放、平滑滚动与提示淡入淡出动画"), row_inner);
        let a2 = self.general_row_h(&t("关闭半透明与背景光晕，使用纯白不透明背景和更深的边框，提高文字与控件辨识度"), row_inner);
        let h_a11y = 14.0 + ah_h + 9.0 + a1 + 9.0 + a2 + 16.0;

        // 性能卡片
        let pdesc = t("性能模式开启后使用显卡 GPU 硬件加速渲染界面，动画与滚动更流畅；关闭后使用 CPU 软件渲染以降低显卡占用。切换后会自动重启程序");
        let ph_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&pdesc, 12.0, 400, iw);
        let p1 = self.general_row_h(&self.perf_mode_desc(), row_inner);
        let h_perf = 14.0 + ph_h + 9.0 + p1 + 16.0;

        // 语言卡片
        let ldesc = t("选择界面显示语言；默认跟随 Windows 显示语言，切换后会自动重启程序");
        let lh_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&ldesc, 12.0, 400, iw);
        let h_lang = 14.0 + lh_h + 12.0 + 34.0 + 16.0;

        // 通用卡片
        let gdesc = t("控制关闭行为、开机启动、全局快捷键与后台内存回收；修改后立即生效");
        let gh_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&gdesc, 12.0, 400, iw);
        let r1 = self.general_row_h(&t("开启后，点击主窗口右上角的关闭按钮不会退出，而是藏到右下角系统托盘继续运行；可从托盘菜单彻底退出"), row_inner);
        let r2 = self.general_row_h(&self.autostart_desc(), row_inner);
        let r3 = self.general_row_h(&t("开启后，按 Ctrl+Alt+O 一键打开全部应用，按 Ctrl+Alt+C 一键关闭全部应用；程序隐藏在托盘时同样有效"), row_inner);
        let r4 = self.general_row_h(&self.tray_balloons_desc(), row_inner);
        let r5 = self.general_row_h(&self.trim_periodic_desc(), row_inner);
        let r6 = self.general_row_h(&self.confirm_force_desc(), row_inner);
        let h_general = 14.0 + gh_h + 9.0 + r1 + 9.0 + r2 + 9.0 + r3 + 9.0 + r4 + 9.0 + r5 + 9.0 + r6 + 16.0;

        // 定时与触发任务卡片
        let tkdesc = t("可视化添加、立即执行或删除定时 / 进程触发任务，例如每天定时开关应用或分组，或在某个程序启动、退出时自动执行动作；保存后立即生效");
        let tk_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&tkdesc, 12.0, 400, iw);
        let h_tasks = 14.0 + tk_h + 12.0 + 38.0 + 16.0;

        // 运行日志与诊断卡片
        let dgdesc = t("记录启动、关闭、自动拉起与定时任务执行情况；单份日志超过 1MB 自动轮转并保留最近 3 份历史日志；可生成诊断报告或清空日志");
        let dg_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&dgdesc, 12.0, 400, iw);
        let h_diag = 14.0 + dg_h + 12.0 + 38.0 + 10.0 + 38.0 + 16.0;

        // 调试模式卡片
        let dbdesc = t("开启后可在调试面板中一键模拟通知、启动失败、自动拉起、游戏模式与定时 / 进程触发任务等条件，并运行自检检查各功能联动是否正常；安全模拟不会实际启停应用");
        let db_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&dbdesc, 12.0, 400, iw);
        let db_row = self.general_row_h(&t("启用后仅显示调试面板入口，不改变正常启停、任务与后台行为"), row_inner);
        let h_debug = 14.0 + db_h + 9.0 + db_row + 12.0 + 38.0 + 16.0;

        // 配置与备份卡片
        let bdesc = t("每次修改会自动把旧配置备份到配置目录的 backups 文件夹（保留最近 12 份）；也可以手动导出或导入 XML 配置文件");
        let bh_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&bdesc, 12.0, 400, iw);
        let h_backup = 14.0 + bh_h + 12.0 + 38.0 + 16.0;

        // 检查更新卡片
        let udesc = t("每天首次打开软件时会自动检查一次更新，发现新版本会直接弹出更新窗口；也可以点击下方按钮手动检查并下载最新版");
        let uh_h = self.ui.line_h(15.0, 700) + 6.0 + self.desc_h(&udesc, 12.0, 400, iw);
        let status_for_measure = self.update_status.clone();
        let ust_h = self.desc_h(&status_for_measure, 12.0, 600, iw).max(self.ui.line_h(12.0, 600));
        let h_update = 14.0 + uh_h + 10.0 + ust_h + 10.0 + 38.0 + 16.0;

        let total = h_theme + 12.0 + h_skin + 12.0 + h_a11y + 12.0 + h_perf + 12.0 + h_lang + 12.0 + h_general + 12.0 + h_tasks + 12.0 + h_diag + 12.0 + h_debug + 12.0 + h_backup + 12.0 + h_update + 12.0 + 8.0;
        Metrics { area, card_x, card_w, total }
    }

    fn theme_pill_text(&self) -> String {
        let cur = self.settings.theme_color.to_uppercase();
        for (name, hex) in theme::PALETTE {
            if hex.eq_ignore_ascii_case(&cur) {
                return t(name);
            }
        }
        t("自定义")
    }

    fn tray_balloons_desc(&self) -> String {
        let sep = if l10n::is_english() { ". " } else { "。\n" };
        format!(
            "{}{}{}",
            t("开启后，程序在后台（托盘）时通过系统气泡通知告知启动失败、自动拉起等消息；关闭后仅写入运行日志"),
            sep,
            t("提示：请确保已打开 Windows 原生通知，并且没有开启免打扰模式")
        )
    }

    fn trim_periodic_desc(&self) -> String {
        let sep = if l10n::is_english() { ". " } else { "。\n" };
        format!(
            "{}{}{}",
            t("关闭时：每次进入后台只回收一次内存，后台内存占用随后可能小幅回升并保持稳定，对性能影响最小"),
            sep,
            t("开启后：启用强力后台内存回收，程序隐藏在后台时每 60 秒向系统归还一次暂时用不到的内存，任务管理器里的内存数字会保持更低；代价是可能略微增加缺页与 CPU 开销，通常影响很小")
        )
    }

    fn confirm_force_desc(&self) -> String {
        t("开启后：关闭应用等待 2.5 秒仍未退出且仍有可见窗口时，会弹出确认提示；\n关闭后：等待 2.5 秒仍未退出将直接强制结束，不再提示。\n注意：游戏模式、定时任务、命令行等自动关闭不会弹出确认框")
    }

    fn autostart_desc(&self) -> String {
        if self.settings.background {
            t("登录 Windows 后自动启动本程序，并直接藏到右下角系统托盘")
        } else {
            t("登录 Windows 后自动启动本程序")
        }
    }

    fn perf_mode_desc(&self) -> String {
        if self.settings.performance_mode {
            if crate::gfx::is_hardware_renderer() {
                t("当前状态：GPU 硬件渲染（Direct3D 硬件加速）")
            } else {
                t("当前状态：未检测到可用的 GPU，已回退到 CPU 软件渲染")
            }
        } else {
            t("当前状态：CPU 软件渲染（WARP），更省显卡资源")
        }
    }

    // ---------- 动作 ----------
    fn show_footer(&mut self, text: &str, is_error: bool) {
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
                w32::SetTimer(self.hwnd, TIMER_STATUS, 3500, None);
            }
            timer_on = true;
        }
        self.status = Some(Status { text: text.to_string(), is_error, at: now, timer_on });
        shell::invalidate(self.hwnd);
    }

    fn reset_footer(&mut self) {
        self.status = None;
        shell::invalidate(self.hwnd);
    }

    fn apply_theme_locally(&mut self) {
        self.theme = Theme::from_settings(&self.settings);
        self.ui.theme_is_acrylic = shell::apply_backdrop(self.hwnd, &self.theme);
        self.ui.reduce_motion = self.settings.reduce_motion;
    }

    fn apply_custom_color(&mut self, hex: String) {
        let hex = hex.trim().to_uppercase();
        if !theme::is_valid_color_hex(&hex) {
            return;
        }
        if self.settings.theme_color.eq_ignore_ascii_case(&hex) {
            return;
        }
        self.settings.theme_color = hex.clone();
        mainwin::apply_appearance_from_settings(&self.settings);
        self.apply_theme_locally();
        let msg = tf("已应用自定义主题色 {0}", &[hex]);
        self.show_footer(&msg, false);
    }

    fn pick_custom_color(&mut self) {
        let cur = theme::parse_color(&self.settings.theme_color, theme::rgb(37, 99, 235));
        let cr = (cur.r * 255.0).round().clamp(0.0, 255.0) as u32;
        let cg = (cur.g * 255.0).round().clamp(0.0, 255.0) as u32;
        let cb = (cur.b * 255.0).round().clamp(0.0, 255.0) as u32;
        let init = cr | (cg << 8) | (cb << 16);
        let mut colors = CUSTOM_COLORS.with(|c| *c.borrow());
        let mut cc = ChooseColorW {
            l_struct_size: std::mem::size_of::<ChooseColorW>() as u32,
            hwnd_owner: self.hwnd,
            h_instance: std::ptr::null_mut(),
            rgb_result: init,
            lp_cust_colors: colors.as_mut_ptr(),
            flags: 0x1 | 0x2, // CC_RGBINIT | CC_FULLOPEN
            l_cust_data: 0,
            lpfn_hook: std::ptr::null(),
            lp_template_name: std::ptr::null(),
        };
        let ok = unsafe { ChooseColorW(&mut cc) };
        CUSTOM_COLORS.with(|c| *c.borrow_mut() = colors);
        if ok != 0 {
            let v = cc.rgb_result;
            let hex = format!("#{:02X}{:02X}{:02X}", v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF);
            self.apply_custom_color(hex);
        }
    }

    fn click_aux(&mut self, reduce_motion: bool, want: bool) {
        if reduce_motion {
            if self.settings.reduce_motion == want {
                return;
            }
            self.settings.reduce_motion = want;
        } else {
            if self.settings.high_contrast == want {
                return;
            }
            self.settings.high_contrast = want;
        }
        mainwin::apply_appearance_from_settings(&self.settings);
        self.apply_theme_locally();
        let msg = if reduce_motion {
            if want { t("已开启“减少动效”：已关闭入场、悬停呼吸与平滑滚动动画") } else { t("已关闭“减少动效”") }
        } else if want {
            t("已开启“高对比度”：使用不透明纯色背景并加深边框")
        } else {
            t("已关闭“高对比度”")
        };
        self.show_footer(&msg, false);
    }

    fn click_perf(&mut self, want: bool) {
        if self.settings.performance_mode == want {
            return;
        }
        self.settings.performance_mode = want;
        mainwin::apply_performance_mode_from_settings(want);
        self.show_footer(&t("性能模式设置已保存，正在重启程序…"), false);
        shell::invalidate(self.hwnd);
    }

    fn select_theme(&mut self, idx: usize) {
        if idx >= theme::PALETTE.len() {
            return;
        }
        let hex = theme::PALETTE[idx].1.to_uppercase();
        if self.settings.theme_color.to_uppercase() == hex {
            return;
        }
        self.settings.theme_color = hex;
        mainwin::apply_appearance_from_settings(&self.settings);
        self.apply_theme_locally();
        self.pop_swatch = Some((idx, ui::now_ms()));
        shell::invalidate(self.hwnd);
    }

    fn select_skin(&mut self, acrylic: bool) {
        let new_skin = if acrylic { crate::config::SKIN_ACRYLIC } else { crate::config::SKIN_DEFAULT };
        let is_ac = self.settings.skin.eq_ignore_ascii_case(crate::config::SKIN_ACRYLIC);
        if is_ac == acrylic {
            return;
        }
        self.settings.skin = new_skin.to_string();
        mainwin::apply_appearance_from_settings(&self.settings);
        self.apply_theme_locally();
        self.pop_skin = Some(ui::now_ms());
        if acrylic {
            self.panel_anim_at = Some(ui::now_ms());
        }
        shell::invalidate(self.hwnd);
    }

    fn set_transparency(&mut self, value: i32) {
        let v = value.clamp(0, 90);
        if v == self.settings.acrylic_transparency {
            return;
        }
        self.settings.acrylic_transparency = v;
        mainwin::apply_appearance_from_settings(&self.settings);
        self.apply_theme_locally();
        shell::invalidate(self.hwnd);
    }

    fn click_background(&mut self, on: bool) {
        mainwin::apply_background_from_settings(on);
        self.settings.background = on;
        self.settings.close_behavior_chosen = true;
        let msg = if on {
            t("已开启“关闭时隐藏到托盘”：点关闭按钮会藏到系统托盘")
        } else {
            t("已关闭“关闭时隐藏到托盘”：点关闭按钮将直接退出")
        };
        self.show_footer(&msg, false);
    }

    fn click_hotkeys(&mut self, want: bool) {
        let registered = mainwin::apply_hotkeys_from_settings(want);
        self.settings.hotkeys_enabled = want;
        if want {
            if registered {
                self.show_footer(&t("已开启全局快捷键：Ctrl+Alt+O 打开全部，Ctrl+Alt+C 关闭全部"), false);
            } else {
                self.show_footer(&t("快捷键注册失败，可能被其他程序占用"), true);
            }
        } else {
            self.show_footer(&t("已关闭全局快捷键"), false);
        }
    }

    fn click_tray_balloons(&mut self, want: bool) {
        if self.settings.tray_balloons == want {
            return;
        }
        self.settings.tray_balloons = want;
        mainwin::apply_tray_balloons_from_settings(want);
        let msg = if want { t("已开启托盘气泡通知") } else { t("已关闭托盘气泡通知：程序在后台时将不再弹出系统通知") };
        self.show_footer(&msg, false);
    }

    fn click_trim_periodic(&mut self, want: bool) {
        if self.settings.trim_periodic == want {
            return;
        }
        self.settings.trim_periodic = want;
        mainwin::apply_trim_periodic_from_settings(want);
        let msg = if want {
            t("已开启强力后台内存回收：后台内存数字会更低，但可能略微增加缺页与 CPU 开销")
        } else {
            t("已关闭强力后台内存回收：每次进入后台只回收一次")
        };
        self.show_footer(&msg, false);
    }

    fn click_confirm_force_close(&mut self, want: bool) {
        if self.settings.confirm_force_close == want {
            return;
        }
        self.settings.confirm_force_close = want;
        mainwin::apply_confirm_force_close_from_settings(want);
        let msg = if want {
            t("已开启确认强制关闭：超时未退出时会先询问是否强制结束")
        } else {
            t("已关闭确认强制关闭：超时未退出将直接强制结束，不再提示")
        };
        self.show_footer(&msg, false);
    }

    fn click_tasks_manage(&mut self) {
        self.pending_action = Some(PendingAction::OpenTasks);
    }

    fn click_tasks_edit(&mut self) {
        // 外部进程 / Shell 调用必须等本帧绘制结束、释放 STATE 借用后再执行，避免消息重入触发 RefCell panic
        self.pending_action = Some(PendingAction::EditTasks);
    }

    fn click_tasks_reload(&mut self) {
        let (n, invalid) = mainwin::reload_tasks_now();
        if invalid.is_empty() {
            let msg = if n == 0 { t("任务文件里还没有有效任务（以 # 开头的行是注释）").to_string() } else { tf("已载入 {0} 条定时 / 触发任务，将自动生效", &[n.to_string()]) };
            self.show_footer(&msg, false);
        } else {
            let msg = tf("已载入 {0} 条任务，但有 {1} 行格式无法识别（详见运行日志）", &[n.to_string(), invalid.len().to_string()]);
            self.show_footer(&msg, true);
        }
    }

    fn click_open_log(&mut self) {
        self.pending_action = Some(PendingAction::OpenLog);
    }

    fn click_diagnostics(&mut self) {
        self.pending_action = Some(PendingAction::Diagnostics);
    }

    fn click_clear_log(&mut self) {
        self.pending_action = Some(PendingAction::ClearLog);
    }

    fn click_open_config_dir(&mut self) {
        self.pending_action = Some(PendingAction::OpenConfigDir);
    }

    fn click_check_update(&mut self) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.update_status = t("正在检查 GitHub 更新…");
        self.update_status_kind = 0;
        self.update_url = crate::update::releases_page().to_string();
        self.show_footer(&self.update_status.clone(), false);
        shell::spawn_job(self.hwnd, JOB_UPDATE, || Box::new(crate::update::check_latest()));
        shell::invalidate(self.hwnd);
    }

    fn click_debug_mode(&mut self, want: bool) {
        if self.settings.debug_mode == want {
            return;
        }
        self.settings.debug_mode = want;
        mainwin::apply_debug_mode_from_settings(want);
        let msg = if want {
            t("已开启调试模式：可打开调试面板，一键模拟各种条件并运行自检")
        } else {
            t("已关闭调试模式：调试面板入口已停用")
        };
        self.show_footer(&msg, false);
    }

    fn click_debug_open(&mut self) {
        if !self.settings.debug_mode {
            self.show_footer(&t("请先开启调试模式，再打开调试面板"), true);
            return;
        }
        self.pending_action = Some(PendingAction::OpenDebug);
    }

    fn click_export_config(&mut self) {
        let Some(folder) = shell::pick_folder(self.hwnd, &t("选择导出配置的文件夹")) else {
            return;
        };
        match mainwin::export_config_to_folder(&folder) {
            Ok(path) => {
                let msg = tf("配置已导出：{0}", &[path]);
                self.show_footer(&msg, false);
            }
            Err(e) => {
                let msg = format!("{}{}", t("导出配置失败："), if e.is_empty() { t("未知错误") } else { e });
                self.show_footer(&msg, true);
            }
        }
    }

    fn click_import_config(&mut self) {
        let files = shell::pick_files(self.hwnd, &t("选择要导入的配置文件"), &t("XML 配置文件 (*.xml)|*.xml"));
        let Some(path) = files.into_iter().next() else {
            return;
        };
        let confirm = dialog::message(
            self.hwnd,
            &t("导入配置"),
            &t("导入配置会覆盖当前的应用列表与设置，并自动重启程序。是否继续？"),
            dialog::MsgKind::Question,
            vec![
                dialog::MsgButton { label: t("取消"), kind: BtnKind::Secondary, result: w32::IDCANCEL },
                dialog::MsgButton { label: t("继续导入"), kind: BtnKind::Primary, result: w32::IDYES },
            ],
            1,
            w32::IDCANCEL,
        );
        if confirm != w32::IDYES {
            dialog::restore_focus(self.hwnd);
            return;
        }
        match mainwin::import_config_and_restart(&path) {
            Ok(()) => {
                self.show_footer(&t("配置已导入，正在重启程序…"), false);
            }
            Err(e) => {
                dialog::restore_focus(self.hwnd);
                let msg = format!("{}{}", t("导入配置失败："), if e.is_empty() { t("未知错误") } else { e });
                self.show_footer(&msg, true);
            }
        }
    }

    fn click_autostart(&mut self, want: bool) {
        match mainwin::apply_autostart_from_settings(want) {
            Ok(()) => {
                self.settings.auto_start = want;
                let msg = if want {
                    if self.settings.background {
                        t("已开启“开机自动启动”：登录后直接在托盘运行")
                    } else {
                        t("已开启“开机自动启动”：登录后会自动打开主窗口")
                    }
                } else {
                    t("已关闭“开机自动启动”")
                };
                self.show_footer(&msg, false);
            }
            Err(e) => {
                let detail = if e.is_empty() { t("未知错误") } else { e };
                let msg = format!("{}{}", t("设置“开机自动启动”失败："), detail);
                self.show_footer(&msg, true);
            }
        }
    }

    fn click_language(&mut self, value: &str) {
        let next = l10n::normalize_setting(value);
        let current = l10n::normalize_setting(&self.settings.language);
        if next == current {
            return;
        }
        self.settings.language = next.to_string();
        self.show_footer(&t("语言设置已保存，正在重启程序…"), false);
        mainwin::apply_language_from_settings(next);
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
        let (es, eo) = ui::entrance_scale_alpha(now, self.t0, reduce, &mut self.ui.animating);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);
        let title = t("设置");
        match shell::caption(&mut self.ui, hwnd, &title, true, maximized, theme::TEXT_SECONDARY) {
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

        // 内容通过 gfx.push_entrance 统一做从点击按钮处放大淡入
        let entrance = 0.0;

        let root_x = 22.0;
        let root_w = w - 44.0;
        let y = shell::CAPTION_H + 18.0;

        // ---- 头部 ----
        let hy = entrance;
        {
            let title_lbl = t("设置");
            self.ui.gfx.draw_text_in(Rect::new(root_x, y + hy, root_w * 0.6, 34.0), &title_lbl, 25.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let sub = t("外观、语言、启动、自动化任务与诊断");
            self.ui.gfx.draw_text_in(Rect::new(root_x, y + hy + 33.0, root_w * 0.7, 19.0), &sub, 12.5, 400, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, true);
            let badge_txt = t("外观、系统与任务");
            let bw = self.ui.text_w(&badge_txt, 11.5, 600) + 22.0;
            let bh = self.ui.line_h(11.5, 600) + 10.0;
            let badge = Rect::new(root_x + root_w - bw, y + hy + 27.0 - bh / 2.0, bw, bh);
            self.ui.gfx.fill_round_rect(badge, 11.0, theme.accent_soft);
            self.ui.gfx.stroke_round_rect(badge, 11.0, theme.accent_soft_border, 1.0);
            self.ui.gfx.draw_text_in(badge, &badge_txt, 11.5, 600, theme.accent_text, HAlign::Center, VAlign::Center, false, false);
        }
        let m = self.metrics(w, h);
        let area = m.area;
        let sid = ui::wid(ROW_SCROLL_ID);
        let off = self.ui.begin_scroll(sid, area, m.total, area.h, false);
        let card_x = m.card_x;
        let cw = m.card_w;
        let iw = cw - 32.0;
        let ix = card_x + 16.0;
        let mut cy = area.y - off;

        // ===== 主题色卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let tw = t("主题色");
            let tdesc = t("选中项、主要按钮、开关和强调文字使用的颜色");
            let pill_text = self.theme_pill_text();
            let pill_w = self.ui.text_w(&pill_text, 12.0, 600) + 20.0;
            let pill_h = self.ui.line_h(12.0, 600) + 8.0;
            let tleft_w = iw - pill_w - 8.0;
            let desc_h = self.desc_h(&tdesc, 12.0, 400, tleft_w);
            let th_h = (lh15 + 6.0 + desc_h).max(pill_h + 2.0);
            let per_row = ((iw + 2.0) / 38.0).floor().max(1.0);
            let rows = (theme::PALETTE.len() as f32 / per_row).ceil();
            let card_h = 14.0 + th_h + 12.0 + rows * 42.0 + 8.0 + 38.0 + 14.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                // 标题 + 描述
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, tleft_w, 22.0), &tw, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, tleft_w, desc_h + 1.0), &tdesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let pill = Rect::new(ix + iw - pill_w, cy + 14.0 + (th_h - pill_h) / 2.0, pill_w, pill_h);
                self.ui.gfx.fill_round_rect(pill, 9.0, theme.accent_soft);
                self.ui.gfx.draw_text_in(pill, &pill_text, 12.0, 600, theme.accent_text, HAlign::Center, VAlign::Center, false, false);
                // 色板
                let mut sy = cy + 14.0 + th_h + 12.0;
                let mut sxp = ix;
                for (i, (name, hex)) in theme::PALETTE.iter().enumerate() {
                    if sxp + 36.0 > ix + iw + 2.0 && sxp > ix {
                        sxp = ix;
                        sy += 42.0;
                    }
                    let cell = Rect::new(sxp, sy, 36.0, 36.0);
                    let id = ui::wid(&format!("swatch_{}", i));
                    let (hovered, clicked, _pressed) = self.ui.hit_press(id, cell);
                    // 与按钮一致的悬停呼吸动画：从中心略微放大再缩回，反复循环
                    let scale = self.ui.breathe_scale(id, hovered, 1.08);
                    let mut pop = 1.0f32;
                    if !self.ui.reduce_motion {
                        if let Some((pi, at)) = self.pop_swatch {
                            if pi == i {
                                let p = ((now.saturating_sub(at)) as f32 / 260.0).clamp(0.0, 1.0);
                                pop = 0.82 + 0.18 * ease_out_back(p);
                                if p < 1.0 {
                                    self.ui.animating = true;
                                }
                            }
                        }
                    }
                    let sc = scale * pop;
                    if (sc - 1.0).abs() > 0.001 {
                        self.ui.gfx.push_scale_about(cell.cx(), cell.cy(), sc);
                    }
                    let selected = self.settings.theme_color.eq_ignore_ascii_case(hex);
                    let sel_amt = if reduce {
                        if selected { 1.0 } else { 0.0 }
                    } else {
                        self.ui.anim_to(id ^ 0x5151_A11A, if selected { 1.0 } else { 0.0 }, 0.065)
                    };
                    let c = theme::parse_color(hex, theme.accent);
                    // 外环与勾选标记随选中状态平滑淡入
                    let ring = Rect::new(cell.x + 1.5, cell.y + 1.5, 33.0, 33.0);
                    self.ui.gfx.fill_circle(ring.cx(), ring.cy(), 16.5, theme::WHITE);
                    if sel_amt > 0.01 {
                        self.ui.gfx.stroke_circle(ring.cx(), ring.cy(), 16.5, theme::with_a(theme::TEXT_PRIMARY, (255.0 * sel_amt) as u8), 2.0);
                    }
                    let dot = Rect::new(cell.x + 5.5, cell.y + 5.5, 25.0, 25.0);
                    self.ui.gfx.fill_circle(dot.cx(), dot.cy(), 12.5, c);
                    if sel_amt > 0.01 {
                        self.ui.gfx.draw_glyph(dot, '\u{E73E}', 10.0, theme::with_a(theme::WHITE, (255.0 * sel_amt) as u8));
                    }
                    if (sc - 1.0).abs() > 0.001 {
                        self.ui.gfx.pop_transform();
                    }
                    if hovered {
                        let tipn = t(name);
                        self.ui.tip(id, true, &tipn);
                    }
                    if clicked {
                        self.select_theme(i);
                    }
                    sxp += 38.0;
                }
                // 自定义颜色按钮（调用系统取色器选择任意颜色）
                let by = cy + 14.0 + th_h + 12.0 + rows * 42.0 + 8.0;
                let custom_r = Rect::new(ix, by, iw, 38.0);
                let is_custom = !theme::PALETTE.iter().any(|(_, hex)| self.settings.theme_color.eq_ignore_ascii_case(hex));
                let custom_lbl = if is_custom {
                    format!("{}  {}", t("自定义颜色…"), self.settings.theme_color.to_uppercase())
                } else {
                    t("自定义颜色…")
                };
                let custom_tip = t("打开系统取色器，自定义任意主题色");
                if self.ui.button_ex(&theme, ui::wid("btn_custom_color"), custom_r, &custom_lbl, 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&custom_tip)) {
                    self.pick_custom_color();
                }
                // 左侧颜色预览圆点：显示当前实际生效的主题色
                let pvx = custom_r.x + 22.0;
                self.ui.gfx.fill_circle(pvx, custom_r.cy(), 9.0, theme::WHITE);
                self.ui.gfx.stroke_circle(pvx, custom_r.cy(), 9.0, theme.subtle_border, 1.0);
                self.ui.gfx.fill_circle(pvx, custom_r.cy(), 6.5, theme.accent);
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 皮肤卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_s = t("皮肤");
            let sdesc = t("默认皮肤清爽不透明；亚克力皮肤使用系统半透明模糊效果，可调整透明度");
            let desc_h = self.desc_h(&sdesc, 12.0, 400, iw);
            let sh_h = lh15 + 6.0 + desc_h;
            let col_w = (iw - 12.0) / 2.0;
            let c1 = self.skin_card_h(col_w, &t("不透明浅色背景，清晰稳定"));
            let c2 = self.skin_card_h(col_w, &t("半透明模糊背景，可调整透明度"));
            let row_h = c1.max(c2);
            let acrylic = theme::is_acrylic(&self.settings);
            let mut card_h = 14.0 + sh_h + 12.0 + row_h + 16.0;
            let panel_h = if acrylic { 11.0 + 24.0 + 10.0 + 24.0 + 6.0 + self.ui.line_h(11.5, 400) + 1.0 + 12.0 } else { 0.0 };
            if acrylic {
                card_h += 12.0 + panel_h;
            }
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_s, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &sdesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let gy = cy + 14.0 + sh_h + 12.0;
                for k in 0..2 {
                    let is_ac = k == 1;
                    let cx0 = ix + (k as f32) * (col_w + 12.0);
                    let sel = acrylic == is_ac;
                    let sc_rect = Rect::new(cx0, gy, col_w, row_h);
                    let id = ui::wid(if is_ac { "skin_acrylic" } else { "skin_default" });
                    let (hovered, clicked, _pressed) = self.ui.hit_press(id, sc_rect);
                    let s = if hovered { self.ui.anim_to(id, 1.015, 0.07) } else { self.ui.anim_to(id, 1.0, 0.07) };
                    if (s - 1.0).abs() > 0.001 {
                        self.ui.gfx.push_scale_about(sc_rect.cx(), sc_rect.cy(), s);
                    }
                    let sel_amt = if reduce {
                        if sel { 1.0 } else { 0.0 }
                    } else {
                        self.ui.anim_to(id ^ 0xA1A1_5E1E, if sel { 1.0 } else { 0.0 }, 0.07)
                    };
                    self.ui.gfx.fill_round_rect(sc_rect, 16.0, theme.card);
                    self.ui.gfx.stroke_round_rect(sc_rect, 16.0, theme::blend(theme.accent, theme.card_border, sel_amt), 1.0 + 1.0 * sel_amt);
                    // 预览
                    let pv = Rect::new(sc_rect.x + 12.0, sc_rect.y + 12.0, col_w - 24.0, 70.0);
                    self.ui.gfx.push_clip(pv);
                    if is_ac {
                        self.ui.gfx.fill_linear_gradient(pv, 11.0, (pv.x, pv.y), (pv.right(), pv.bottom()), &[(0.0, theme::rgba(96, 165, 250, 0)), (0.5, theme::rgba(192, 132, 252, 0)), (1.0, theme::rgba(249, 168, 212, 0))]);
                        // 彩色模糊底
                        self.ui.gfx.fill_linear_gradient(pv, 11.0, (pv.x, pv.y), (pv.right(), pv.bottom()), &[(0.0, theme::rgb(96, 165, 250)), (0.5, theme::rgb(192, 132, 252)), (1.0, theme::rgb(249, 168, 212))]);
                        self.ui.gfx.fill_circle(pv.right() - 16.0 - 35.0, pv.y - 24.0 + 35.0, 35.0, theme::rgba(255, 255, 255, 120));
                        self.ui.gfx.fill_rect(pv, theme::rgba(255, 255, 255, 96));
                    } else {
                        self.ui.gfx.fill_linear_gradient(pv, 11.0, (pv.x, pv.y), (pv.x, pv.bottom()), &[(0.0, theme::rgb(237, 244, 255)), (1.0, theme::rgb(246, 248, 252))]);
                        self.ui.gfx.fill_circle(pv.right() + 18.0 - 42.0, pv.y - 34.0 + 42.0, 42.0, theme::rgba(96, 165, 250, 58));
                    }
                    // 模拟卡片
                    let mock = Rect::new(pv.x + 14.0, pv.y + 13.0, 138.0, 50.0);
                    self.ui.gfx.fill_round_rect(mock, 9.0, if is_ac { theme::rgba(255, 255, 255, 196) } else { theme::WHITE });
                    self.ui.gfx.stroke_round_rect(mock, 9.0, if is_ac { theme::rgba(255, 255, 255, 170) } else { theme::rgb(230, 234, 242) }, 1.0);
                    self.ui.gfx.fill_linear_gradient(Rect::new(mock.x + 10.0, mock.y + 9.0, 48.0, 5.0), 2.5, (mock.x + 10.0, mock.y + 9.0), (mock.x + 58.0, mock.y + 14.0), &[(0.0, theme.accent), (1.0, theme.accent_grad_end)]);
                    self.ui.gfx.fill_round_rect(Rect::new(mock.x + 10.0, mock.y + 21.0, 82.0, 4.0), 2.0, theme::rgb(203, 213, 225));
                    self.ui.gfx.fill_round_rect(Rect::new(mock.x + 10.0, mock.y + 30.0, 56.0, 4.0), 2.0, theme::rgb(226, 232, 240));
                    self.ui.gfx.pop_clip();
                    self.ui.gfx.stroke_round_rect(pv, 11.0, theme::rgba(255, 255, 255, 51), 1.0);
                    // 信息
                    let info_y = pv.bottom() + 10.0;
                    let name_s = if is_ac { t("亚克力皮肤") } else { t("默认皮肤") };
                    let desc_s = if is_ac { t("半透明模糊背景，可调整透明度") } else { t("不透明浅色背景，清晰稳定") };
                    let text_w = col_w - 24.0 - 22.0 - 6.0;
                    let (_, dh) = self.ui.wrapped_size(&desc_s, 11.5, 400, text_w);
                    let info_h = (self.ui.line_h(13.5, 600) + 3.0 + dh).max(22.0);
                    self.ui.gfx.draw_text_in(Rect::new(sc_rect.x + 12.0, info_y, text_w, 20.0), &name_s, 13.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                    self.ui.gfx.draw_text_in(Rect::new(sc_rect.x + 12.0, info_y + 20.0, text_w, dh + 1.0), &desc_s, 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                    if sel {
                        let ccx = sc_rect.right() - 12.0 - 11.0;
                        let ccy = info_y + info_h / 2.0;
                        let mut pop = 1.0f32;
                        if !self.ui.reduce_motion {
                            if let Some(at) = self.pop_skin {
                                let p = ((now.saturating_sub(at)) as f32 / 260.0).clamp(0.0, 1.0);
                                pop = 0.82 + 0.18 * ease_out_back(p);
                                if p < 1.0 {
                                    self.ui.animating = true;
                                }
                            }
                        }
                        if (pop - 1.0).abs() > 0.001 {
                            self.ui.gfx.push_scale_about(ccx, ccy, pop);
                        }
                        self.ui.gfx.fill_circle(ccx, ccy, 11.0, theme.accent);
                        self.ui.gfx.draw_glyph(Rect::new(ccx - 11.0, ccy - 11.0, 22.0, 22.0), '\u{E73E}', 10.0, theme::WHITE);
                        if (pop - 1.0).abs() > 0.001 {
                            self.ui.gfx.pop_transform();
                        }
                    }
                    if (s - 1.0).abs() > 0.001 {
                        self.ui.gfx.pop_transform();
                    }
                    if clicked {
                        self.select_skin(is_ac);
                    }
                }
                // 透明度面板
                if acrylic {
                    let py = gy + row_h + 12.0;
                    let panel = Rect::new(ix, py, iw, panel_h);
                    let mut alpha = 1.0f32;
                    if !self.ui.reduce_motion {
                        if let Some(at) = self.panel_anim_at {
                            let el = now.saturating_sub(at) as f32;
                            let p = ((el - 200.0) / 220.0).clamp(0.0, 1.0);
                            alpha = ui::ease_out_quart(p);
                            if p < 1.0 {
                                self.ui.animating = true;
                            }
                        }
                    }
                    let prev_op = prev_opacity();
                    let _ = prev_op;
                    let a = |c: theme::Color| theme::with_a_f(c, c.a * alpha);
                    self.ui.gfx.fill_round_rect(panel, 14.0, a(theme.subtle));
                    self.ui.gfx.stroke_round_rect(panel, 14.0, a(theme.subtle_border), 1.0);
                    let pl = t("亚克力透明度");
                    self.ui.gfx.draw_text_in(Rect::new(panel.x + 14.0, panel.y + 11.0, 160.0, 24.0), &pl, 13.0, 600, a(theme::TEXT_PRIMARY), HAlign::Left, VAlign::Center, false, false);
                    let val = tf("{0}%（越高越透明）", &[self.settings.acrylic_transparency.to_string()]);
                    let vw = self.ui.text_w(&val, 11.5, 600) + 16.0;
                    let vh = self.ui.line_h(11.5, 600) + 4.0;
                    let vpill = Rect::new(panel.right() - 14.0 - vw, panel.y + 11.0 + (24.0 - vh) / 2.0, vw, vh);
                    self.ui.gfx.fill_round_rect(vpill, 8.0, a(theme.accent_soft));
                    self.ui.gfx.draw_text_in(vpill, &val, 11.5, 600, a(theme.accent_text), HAlign::Center, VAlign::Center, false, false);
                    let slider_r = Rect::new(panel.x + 14.0, panel.y + 11.0 + 24.0 + 10.0, panel.w - 28.0, 24.0);
                    let mut v = self.settings.acrylic_transparency;
                    let sl_tip = t("拖动滑块实时调整亚克力背景透明度");
                    let before = v;
                    let changed = self.ui.slider(&theme, ui::wid("acrylic_slider"), slider_r, &mut v, 0, 90, true);
                    if self.ui.hover(slider_r) {
                        self.ui.tip(ui::wid("acrylic_slider"), true, &sl_tip);
                    }
                    if changed && v != before {
                        self.set_transparency(v);
                    }
                    let hint = t("数值越高，窗口越透明；建议 20%～60%。");
                    self.ui.gfx.draw_text_in(Rect::new(panel.x + 14.0, panel.y + 11.0 + 24.0 + 10.0 + 24.0 + 6.0, panel.w - 28.0, 18.0), &hint, 11.5, 400, a(theme::rgb(100, 116, 139)), HAlign::Left, VAlign::Center, false, true);
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 显示与动效卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_a = t("显示与动效");
            let adesc = t("减少动效会关闭入场、悬停呼吸、平滑滚动和淡入淡出动画；高对比度会使用不透明背景并加深边框");
            let desc_h = self.desc_h(&adesc, 12.0, 400, iw);
            let ah_h = lh15 + 6.0 + desc_h;
            let row_inner = iw - 22.0;
            let d1 = t("关闭界面入场、按钮悬停呼吸、按下缩放、平滑滚动与提示淡入淡出动画");
            let d2 = t("关闭半透明与背景光晕，使用纯白不透明背景和更深的边框，提高文字与控件辨识度");
            let r1 = self.general_row_h(&d1, row_inner);
            let r2 = self.general_row_h(&d2, row_inner);
            let card_h = 14.0 + ah_h + 9.0 + r1 + 9.0 + r2 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_a, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &adesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let mut ry = cy + 14.0 + ah_h + 9.0;
                for k in 0..2 {
                    let glyph = if l10n::is_english() {
                        if k == 0 { "R" } else { "C" }
                    } else if k == 0 { "动" } else { "比" };
                    let (glyph, ttl, desc, on, rh) = if k == 0 {
                        (glyph, t("减少动效"), d1.clone(), self.settings.reduce_motion, r1)
                    } else {
                        (glyph, t("高对比度"), d2.clone(), self.settings.high_contrast, r2)
                    };
                    let row = Rect::new(ix, ry, iw, rh);
                    self.ui.gfx.fill_round_rect(row, 14.0, theme.subtle);
                    self.ui.gfx.stroke_round_rect(row, 14.0, theme.subtle_border, 1.0);
                    let tile = Rect::new(row.x + 11.0, row.cy() - 19.0, 38.0, 38.0);
                    self.ui.gfx.fill_round_rect(tile, 12.0, theme.accent_soft);
                    self.ui.gfx.stroke_round_rect(tile, 12.0, theme.accent_soft_border, 1.0);
                    self.ui.gfx.draw_text_in(tile, glyph, 15.0, 700, theme.accent, HAlign::Center, VAlign::Center, false, false);
                    let text_x = tile.right() + 12.0;
                    let text_w = row.right() - 11.0 - 52.0 - 10.0 - text_x;
                    let dh = self.desc_h(&desc, 11.5, 400, text_w);
                    let th = self.ui.line_h(13.5, 600) + 3.0 + dh;
                    let ty = row.cy() - th / 2.0;
                    self.ui.gfx.draw_text_in(Rect::new(text_x, ty, text_w, 20.0), &ttl, 13.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                    self.ui.gfx.draw_text_in(Rect::new(text_x, ty + 20.0, text_w, dh + 1.0), &desc, 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                    let sw_r = Rect::new(row.right() - 11.0 - 52.0, row.cy() - 16.0, 52.0, 32.0);
                    let tip = if k == 0 {
                        t("关闭界面动画，适合追求简洁响应或容易晕动的用户")
                    } else {
                        t("使用高对比度纯色外观，关闭半透明与光晕，提升可读性")
                    };
                    let id = ui::wid(if k == 0 { "sw_reduce_motion" } else { "sw_high_contrast" });
                    if let Some(v) = self.ui.switch(&theme, id, sw_r, "", on, SwitchKind::Row, true, Some(&tip)) {
                        self.click_aux(k == 0, v);
                    }
                    ry += rh + 9.0;
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 性能卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_p = t("性能");
            let pdesc = t("性能模式开启后使用显卡 GPU 硬件加速渲染界面，动画与滚动更流畅；关闭后使用 CPU 软件渲染以降低显卡占用。切换后会自动重启程序");
            let desc_h = self.desc_h(&pdesc, 12.0, 400, iw);
            let ph_h = lh15 + 6.0 + desc_h;
            let row_inner = iw - 22.0;
            let pd = self.perf_mode_desc();
            let r1 = self.general_row_h(&pd, row_inner);
            let card_h = 14.0 + ph_h + 9.0 + r1 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_p, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &pdesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let ry = cy + 14.0 + ph_h + 9.0;
                let glyph = if l10n::is_english() { "P" } else { "性" };
                let ttl = t("性能模式");
                let row = Rect::new(ix, ry, iw, r1);
                self.ui.gfx.fill_round_rect(row, 14.0, theme.subtle);
                self.ui.gfx.stroke_round_rect(row, 14.0, theme.subtle_border, 1.0);
                let tile = Rect::new(row.x + 11.0, row.cy() - 19.0, 38.0, 38.0);
                self.ui.gfx.fill_round_rect(tile, 12.0, theme.accent_soft);
                self.ui.gfx.stroke_round_rect(tile, 12.0, theme.accent_soft_border, 1.0);
                self.ui.gfx.draw_text_in(tile, glyph, 15.0, 700, theme.accent, HAlign::Center, VAlign::Center, false, false);
                let text_x = tile.right() + 12.0;
                let text_w = row.right() - 11.0 - 52.0 - 10.0 - text_x;
                let dh = self.desc_h(&pd, 11.5, 400, text_w);
                let th = self.ui.line_h(13.5, 600) + 3.0 + dh;
                let ty = row.cy() - th / 2.0;
                self.ui.gfx.draw_text_in(Rect::new(text_x, ty, text_w, 20.0), &ttl, 13.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(text_x, ty + 20.0, text_w, dh + 1.0), &pd, 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let sw_r = Rect::new(row.right() - 11.0 - 52.0, row.cy() - 16.0, 52.0, 32.0);
                let tip = t("开启后使用 GPU 硬件加速渲染界面；关闭后使用 CPU 软件渲染。切换后会自动重启程序");
                let id = ui::wid("sw_performance_mode");
                if let Some(v) = self.ui.switch(&theme, id, sw_r, "", self.settings.performance_mode, SwitchKind::Row, true, Some(&tip)) {
                    self.click_perf(v);
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 语言卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_l = t("语言");
            let ldesc = t("选择界面显示语言；默认跟随 Windows 显示语言，切换后会自动重启程序");
            let desc_h = self.desc_h(&ldesc, 12.0, 400, iw);
            let lh_h = lh15 + 6.0 + desc_h;
            let card_h = 14.0 + lh_h + 12.0 + 34.0 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_l, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &ldesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let gy = cy + 14.0 + lh_h + 12.0;
                let bw = (iw - 16.0) / 3.0;
                let cur = l10n::normalize_setting(&self.settings.language);
                let items: [(&str, String, String); 3] = [
                    (l10n::LANG_SYSTEM, t("跟随设备"), t("跟随 Windows 显示语言：系统是中文就显示中文，否则显示 English")),
                    (l10n::LANG_ZH, "简体中文".to_string(), t("始终使用简体中文界面")),
                    (l10n::LANG_EN, "English".to_string(), t("始终使用英文界面")),
                ];
                for (k, (val, label, tip)) in items.iter().enumerate() {
                    let r = Rect::new(ix + (k as f32) * (bw + 8.0), gy, bw, 34.0);
                    let selected = cur.eq_ignore_ascii_case(val);
                    let kind = if selected { BtnKind::Primary } else { BtnKind::Secondary };
                    let id = ui::wid(&format!("lang_{}", k));
                    if self.ui.button_ex(&theme, id, r, label, 12.5, kind, BtnIcon::None, true, Some(tip)) {
                        self.click_language(val);
                    }
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 通用卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_g = t("关闭行为、开机启动、快捷键与内存");
            let gdesc = t("控制关闭行为、开机启动、全局快捷键与后台内存回收；修改后立即生效");
            let desc_h = self.desc_h(&gdesc, 12.0, 400, iw);
            let gh_h = lh15 + 6.0 + desc_h;
            let row_inner = iw - 22.0;
            let d1 = t("开启后，点击主窗口右上角的关闭按钮不会退出，而是藏到右下角系统托盘继续运行；可从托盘菜单彻底退出");
            let d2 = self.autostart_desc();
            let d3 = t("开启后，按 Ctrl+Alt+O 一键打开全部应用，按 Ctrl+Alt+C 一键关闭全部应用；程序隐藏在托盘时同样有效");
            let d4 = self.tray_balloons_desc();
            let d5 = self.trim_periodic_desc();
            let d6 = self.confirm_force_desc();
            let r1 = self.general_row_h(&d1, row_inner);
            let r2 = self.general_row_h(&d2, row_inner);
            let r3 = self.general_row_h(&d3, row_inner);
            let r4 = self.general_row_h(&d4, row_inner);
            let r5 = self.general_row_h(&d5, row_inner);
            let r6 = self.general_row_h(&d6, row_inner);
            let card_h = 14.0 + gh_h + 9.0 + r1 + 9.0 + r2 + 9.0 + r3 + 9.0 + r4 + 9.0 + r5 + 9.0 + r6 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_g, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &gdesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let mut ry = cy + 14.0 + gh_h + 9.0;
                for k in 0..6 {
                    let glyph = if l10n::is_english() {
                        match k { 0 => "T", 1 => "A", 2 => "H", 3 => "N", 4 => "M", _ => "F" }
                    } else {
                        match k { 0 => "托", 1 => "启", 2 => "键", 3 => "知", 4 => "存", _ => "确" }
                    };
                    let (glyph, ttl, desc, on, rh) = if k == 0 {
                        (glyph, t("关闭时隐藏到托盘"), d1.clone(), self.settings.background, r1)
                    } else if k == 1 {
                        (glyph, t("开机自动启动"), d2.clone(), self.settings.auto_start, r2)
                    } else if k == 2 {
                        (glyph, t("全局快捷键"), d3.clone(), self.settings.hotkeys_enabled, r3)
                    } else if k == 3 {
                        (glyph, t("托盘气泡通知"), d4.clone(), self.settings.tray_balloons, r4)
                    } else if k == 4 {
                        (glyph, t("强力后台内存回收"), d5.clone(), self.settings.trim_periodic, r5)
                    } else {
                        (glyph, t("确认强制关闭"), d6.clone(), self.settings.confirm_force_close, r6)
                    };
                    let row = Rect::new(ix, ry, iw, rh);
                    self.ui.gfx.fill_round_rect(row, 14.0, theme.subtle);
                    self.ui.gfx.stroke_round_rect(row, 14.0, theme.subtle_border, 1.0);
                    let tile = Rect::new(row.x + 11.0, row.cy() - 19.0, 38.0, 38.0);
                    self.ui.gfx.fill_round_rect(tile, 12.0, theme.accent_soft);
                    self.ui.gfx.stroke_round_rect(tile, 12.0, theme.accent_soft_border, 1.0);
                    self.ui.gfx.draw_text_in(tile, glyph, 15.0, 700, theme.accent, HAlign::Center, VAlign::Center, false, false);
                    let text_x = tile.right() + 12.0;
                    let text_w = row.right() - 11.0 - 52.0 - 10.0 - text_x;
                    let dh = self.desc_h(&desc, 11.5, 400, text_w);
                    let th = self.ui.line_h(13.5, 600) + 3.0 + dh;
                    let ty = row.cy() - th / 2.0;
                    self.ui.gfx.draw_text_in(Rect::new(text_x, ty, text_w, 20.0), &ttl, 13.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                    self.ui.gfx.draw_text_in(Rect::new(text_x, ty + 20.0, text_w, dh + 1.0), &desc, 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                    let sw_r = Rect::new(row.right() - 11.0 - 52.0, row.cy() - 16.0, 52.0, 32.0);
                    let tip = if k == 0 {
                        t("开启后，点击主窗口关闭按钮会藏到系统托盘继续运行；从托盘菜单可以彻底退出")
                    } else if k == 1 {
                        t("开启后，登录 Windows 时会自动启动本程序")
                    } else if k == 2 {
                        t("Ctrl+Alt+O 打开全部，Ctrl+Alt+C 关闭全部")
                    } else if k == 3 {
                        t("控制程序隐藏在托盘时是否弹出系统气泡通知")
                    } else if k == 4 {
                        t("开启强力后台内存回收后，程序在后台时每 60 秒回收一次内存，内存数字更低，但可能略微增加缺页与 CPU 开销")
                    } else {
                        t("关闭后将恢复旧行为：等待 2.5 秒仍未退出就直接强制结束，不再弹出确认提示。\n注意：游戏模式、定时任务、命令行等自动关闭不会弹出确认框")
                    };
                    let id = ui::wid(match k {
                        0 => "sw_background",
                        1 => "sw_autostart",
                        2 => "sw_hotkeys",
                        3 => "sw_tray_balloons",
                        4 => "sw_trim_periodic",
                        _ => "sw_confirm_force_close",
                    });
                    if let Some(v) = self.ui.switch(&theme, id, sw_r, "", on, SwitchKind::Row, true, Some(&tip)) {
                        if k == 0 {
                            self.click_background(v);
                        } else if k == 1 {
                            self.click_autostart(v);
                        } else if k == 2 {
                            self.click_hotkeys(v);
                        } else if k == 3 {
                            self.click_tray_balloons(v);
                        } else if k == 4 {
                            self.click_trim_periodic(v);
                        } else {
                            self.click_confirm_force_close(v);
                        }
                    }
                    ry += rh + 9.0;
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 定时与触发任务卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_tk = t("定时与触发任务");
            let tkdesc = t("可视化添加、立即执行或删除定时 / 进程触发任务，例如每天定时开关应用或分组，或在某个程序启动、退出时自动执行动作；保存后立即生效");
            let desc_h = self.desc_h(&tkdesc, 12.0, 400, iw);
            let tk_h = lh15 + 6.0 + desc_h;
            let card_h = 14.0 + tk_h + 12.0 + 38.0 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_tk, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &tkdesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let by = cy + 14.0 + tk_h + 12.0;
                let bw = (iw - 10.0) / 2.0;
                let r_edit = Rect::new(ix, by, bw, 38.0);
                let r_reload = Rect::new(ix + bw + 10.0, by, bw, 38.0);
                if self.ui.button_ex(&theme, ui::wid("btn_tasks_manage"), r_edit, &t("管理任务…"), 13.0, BtnKind::Primary, BtnIcon::None, true, Some(&t("打开可视化管理页面，添加、立即执行或删除任务"))) {
                    self.click_tasks_manage();
                }
                if self.ui.button_ex(&theme, ui::wid("btn_tasks_edit"), r_reload, &t("编辑 tasks.txt…"), 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("高级：用记事本直接编辑原始任务文本，保存后自动重载"))) {
                    self.click_tasks_edit();
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 运行日志与诊断卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_dg = t("运行日志与诊断");
            let dgdesc = t("记录启动、关闭、自动拉起与定时任务执行情况；单份日志超过 1MB 自动轮转并保留最近 3 份历史日志；可生成诊断报告或清空日志");
            let desc_h = self.desc_h(&dgdesc, 12.0, 400, iw);
            let dg_h = lh15 + 6.0 + desc_h;
            let card_h = 14.0 + dg_h + 12.0 + 38.0 + 10.0 + 38.0 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_dg, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &dgdesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let by = cy + 14.0 + dg_h + 12.0;
                let bw = (iw - 10.0) / 2.0;
                let r_log = Rect::new(ix, by, bw, 38.0);
                let r_diag = Rect::new(ix + bw + 10.0, by, bw, 38.0);
                if self.ui.button_ex(&theme, ui::wid("btn_open_log"), r_log, &t("打开运行日志"), 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("用默认程序打开 run.log 查看运行记录"))) {
                    self.click_open_log();
                }
                if self.ui.button_ex(&theme, ui::wid("btn_diagnostics"), r_diag, &t("生成诊断报告"), 13.0, BtnKind::Primary, BtnIcon::None, true, Some(&t("生成 diagnostics.txt 并自动打开，便于排查问题"))) {
                    self.click_diagnostics();
                }
                let by2 = by + 48.0;
                let r_clear = Rect::new(ix, by2, bw, 38.0);
                let r_dir = Rect::new(ix + bw + 10.0, by2, bw, 38.0);
                if self.ui.button_ex(&theme, ui::wid("btn_clear_log"), r_clear, &t("清空运行日志"), 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("删除当前日志与历史轮转日志，下次记录会重新生成 run.log"))) {
                    self.click_clear_log();
                }
                if self.ui.button_ex(&theme, ui::wid("btn_open_config_dir"), r_dir, &t("打开配置目录"), 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("在文件管理器中打开配置、备份与运行日志所在的文件夹"))) {
                    self.click_open_config_dir();
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 调试模式卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_db = t("调试模式");
            let dbdesc = t("开启后可在调试面板中一键模拟通知、启动失败、自动拉起、游戏模式与定时 / 进程触发任务等条件，并运行自检检查各功能联动是否正常；安全模拟不会实际启停应用");
            let desc_h = self.desc_h(&dbdesc, 12.0, 400, iw);
            let db_h = lh15 + 6.0 + desc_h;
            let row_inner = iw - 22.0;
            let db_desc_row = t("启用后仅显示调试面板入口，不改变正常启停、任务与后台行为");
            let db_row = self.general_row_h(&db_desc_row, row_inner);
            let card_h = 14.0 + db_h + 9.0 + db_row + 12.0 + 38.0 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_db, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &dbdesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let row_y = cy + 14.0 + db_h + 9.0;
                let row = Rect::new(ix, row_y, iw, db_row);
                self.ui.gfx.fill_round_rect(row, 14.0, theme.subtle);
                self.ui.gfx.stroke_round_rect(row, 14.0, theme.subtle_border, 1.0);
                let tile = Rect::new(row.x + 11.0, row.cy() - 19.0, 38.0, 38.0);
                self.ui.gfx.fill_round_rect(tile, 12.0, theme.accent_soft);
                self.ui.gfx.stroke_round_rect(tile, 12.0, theme.accent_soft_border, 1.0);
                let glyph = if l10n::is_english() { "D" } else { "调" };
                self.ui.gfx.draw_text_in(tile, glyph, 15.0, 700, theme.accent, HAlign::Center, VAlign::Center, false, false);
                let text_x = tile.right() + 12.0;
                let text_w = row.right() - 11.0 - 52.0 - 10.0 - text_x;
                let dh = self.desc_h(&db_desc_row, 11.5, 400, text_w);
                let th = self.ui.line_h(13.5, 600) + 3.0 + dh;
                let ty = row.cy() - th / 2.0;
                let row_title = t("启用调试模式");
                self.ui.gfx.draw_text_in(Rect::new(text_x, ty, text_w, 20.0), &row_title, 13.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(text_x, ty + 20.0, text_w, dh + 1.0), &db_desc_row, 11.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let sw_r = Rect::new(row.right() - 11.0 - 52.0, row.cy() - 16.0, 52.0, 32.0);
                let sw_tip = t("开启后显示调试面板入口，用于模拟各种触发条件与功能自检");
                if let Some(v) = self.ui.switch(&theme, ui::wid("sw_debug_mode"), sw_r, "", self.settings.debug_mode, SwitchKind::Row, true, Some(&sw_tip)) {
                    self.click_debug_mode(v);
                }
                let by = row_y + db_row + 12.0;
                let btn_r = Rect::new(ix, by, iw, 38.0);
                let enabled = self.settings.debug_mode;
                let btn_lbl = t("打开调试面板…");
                let btn_tip = if enabled {
                    t("打开调试面板：一键模拟通知、任务、自动拉起、游戏模式、后台回收等条件，并运行自检")
                } else {
                    t("请先开启上方的“启用调试模式”开关")
                };
                if self.ui.button_ex(&theme, ui::wid("btn_open_debug"), btn_r, &btn_lbl, 13.0, BtnKind::Primary, BtnIcon::None, enabled, Some(&btn_tip)) {
                    self.click_debug_open();
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 配置与备份卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_b = t("配置与备份");
            let bdesc = t("每次修改会自动把旧配置备份到配置目录的 backups 文件夹（保留最近 12 份）；也可以手动导出或导入 XML 配置文件");
            let desc_h = self.desc_h(&bdesc, 12.0, 400, iw);
            let bh_h = lh15 + 6.0 + desc_h;
            let card_h = 14.0 + bh_h + 12.0 + 38.0 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_b, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &bdesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let by = cy + 14.0 + bh_h + 12.0;
                let bw = (iw - 10.0) / 2.0;
                let r_exp = Rect::new(ix, by, bw, 38.0);
                let r_imp = Rect::new(ix + bw + 10.0, by, bw, 38.0);
                if self.ui.button_ex(&theme, ui::wid("btn_export_config"), r_exp, &t("导出配置"), 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("把当前配置导出为 XML 文件"))) {
                    self.click_export_config();
                }
                if self.ui.button_ex(&theme, ui::wid("btn_import_config"), r_imp, &t("导入配置"), 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("从 XML 文件导入配置并重启程序"))) {
                    self.click_import_config();
                }
            }
            cy += card_h + 12.0 - dy;
        }

        // ===== 检查更新卡片 =====
        let dy = entrance;
        cy += dy;
        {
            let title_up = t("检查更新");
            let udesc = t("每天首次打开软件时会自动检查一次更新，发现新版本会直接弹出更新窗口；也可以点击下方按钮手动检查并下载最新版");
            let desc_h = self.desc_h(&udesc, 12.0, 400, iw);
            let uh_h = lh15 + 6.0 + desc_h;
            let status_text = self.update_status.clone();
            let status_kind = self.update_status_kind;
            let ust_h = self.desc_h(&status_text, 12.0, 600, iw).max(self.ui.line_h(12.0, 600));
            let card_h = 14.0 + uh_h + 10.0 + ust_h + 10.0 + 38.0 + 16.0;
            if cy < area.bottom() + 20.0 && cy + card_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, cw, card_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0, iw, 22.0), &title_up, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 14.0 + lh15 + 6.0, iw, desc_h + 1.0), &udesc, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
                let sy = cy + 14.0 + uh_h + 10.0;
                let scolor = match status_kind {
                    1 => theme.accent,
                    2 => theme::DANGER,
                    _ => theme::TEXT_SLATE,
                };
                self.ui.gfx.draw_text_in(Rect::new(ix, sy, iw, ust_h + 1.0), &status_text, 12.0, 600, scolor, HAlign::Left, VAlign::Top, true, false);
                let by = sy + ust_h + 10.0;
                let bw = (iw - 10.0) / 2.0;
                let r_check = Rect::new(ix, by, bw, 38.0);
                let r_open = Rect::new(ix + bw + 10.0, by, bw, 38.0);
                let checking = self.update_checking;
                let check_lbl = if checking { t("正在检查…") } else { t("检查更新") };
                if self.ui.button_ex(&theme, ui::wid("btn_check_update"), r_check, &check_lbl, 13.0, BtnKind::Primary, BtnIcon::None, !checking, Some(&t("连接 GitHub 查询最新 Releases 版本"))) {
                    self.click_check_update();
                }
                let can_open = !self.update_url.is_empty();
                let open_tip = t("在浏览器中打开 GitHub Releases 页面（有新版本时直接打开对应发布页）");
                if self.ui.button_ex(&theme, ui::wid("btn_open_releases"), r_open, &t("打开下载页面"), 13.0, BtnKind::Secondary, BtnIcon::None, can_open, Some(&open_tip)) {
                    let url = if self.update_url.is_empty() { crate::update::releases_page().to_string() } else { self.update_url.clone() };
                    self.pending_action = Some(PendingAction::OpenUpdatePage(url));
                }
            }
        }
        self.ui.end_scroll(&theme, sid);

        // ===== 底部 =====
        let dy = entrance;
        {
            let fy = h - 16.0 - 38.0 + dy;
            let done_lbl = t("完成");
            let dw = (self.ui.text_w(&done_lbl, 13.0, 600) + 36.0).max(92.0);
            let done_r = Rect::new(root_x + root_w - dw, fy, dw, 38.0);
            // 状态文本
            let (text, color, alpha) = match &self.status {
                Some(s) => {
                    let el = now.saturating_sub(s.at) as f32;
                    let a = if self.ui.reduce_motion { 1.0 } else { (el / 180.0).clamp(0.0, 1.0) };
                    if a < 1.0 {
                        self.ui.animating = true;
                    }
                    let c = if s.is_error { theme::DANGER } else { theme.accent_text };
                    (s.text.clone(), c, a)
                }
                None => (t("修改会立即应用到所有窗口并自动保存"), theme::TEXT_TERTIARY, 1.0),
            };
            let st_w = (done_r.x - 12.0 - root_x).max(40.0);
            self.ui.gfx.draw_text_in(Rect::new(root_x, fy, st_w, 38.0), &text, 11.5, 400, theme::with_a_f(color, alpha), HAlign::Left, VAlign::Center, false, true);
            if self.ui.button_ex(&theme, ui::wid("btn_done"), done_r, &done_lbl, 13.0, BtnKind::Primary, BtnIcon::None, true, None) {
                self.request_close = true;
            }
        }

        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(hwnd, animating, &mut self.anim_on);
    }
}

fn prev_opacity() -> f32 {
    1.0
}

fn render(hwnd: HWND) {
    let (close, action, popup_update) = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return (false, None, None),
        };
        let Some(st) = b.as_mut() else { return (false, None, None) };
        st.frame();
        (st.request_close, st.pending_action.take(), st.pending_open_update.take())
    });
    if close {
        unsafe {
            w32::DestroyWindow(hwnd);
        }
        return;
    }
    if let Some(info) = popup_update {
        let _ = crate::updatewin::open(hwnd, info);
    }
    if let Some(act) = action {
        run_pending_action(hwnd, act);
    }
}

/// 在帧绘制结束、STATE 借用已释放后执行外部文件打开 / 诊断生成，避免消息重入 panic
fn run_pending_action(hwnd: HWND, act: PendingAction) {
    let (msg, is_error) = match act {
        PendingAction::OpenTasks => match crate::taskswin::open(hwnd) {
            Ok(_) => (t("已打开任务管理页面").to_string(), false),
            Err(e) => (tf("打开任务管理页面失败：{0}", &[e]), true),
        },
        PendingAction::EditTasks => match mainwin::open_tasks_file() {
            Ok(p) => (tf("已打开任务文件：{0}（保存后会自动载入，也可点“重载任务”立即生效）", &[p]), false),
            Err(p) => (tf("无法打开任务文件：{0}，请手动用记事本编辑", &[p]), true),
        },
        PendingAction::OpenLog => {
            mainwin::open_run_log();
            (t("已打开运行日志 run.log").to_string(), false)
        }
        PendingAction::Diagnostics => {
            let (path, _preview) = mainwin::make_diagnostics();
            let opened = crate::diag::open_text_file(&path).is_ok();
            if opened {
                (tf("诊断报告已生成并打开：{0}", &[path]), false)
            } else {
                (tf("诊断报告已生成：{0}（可用记事本打开）", &[path]), true)
            }
        }
        PendingAction::OpenDebug => match crate::debugwin::open(hwnd) {
            Ok(_) => (t("已打开调试面板").to_string(), false),
            Err(e) => (tf("打开调试面板失败：{0}", &[e]), true),
        },
        PendingAction::ClearLog => match crate::diag::clear_logs() {
            Ok(n) => {
                crate::diag::log(&format!("用户清空了运行日志（删除 {} 个日志文件）", n));
                if n == 0 {
                    (t("当前没有运行日志可清空").to_string(), false)
                } else {
                    (tf("已清空运行日志（删除 {0} 个日志文件），后续记录会重新生成 run.log", &[n.to_string()]), false)
                }
            }
            Err(e) => (tf("清空运行日志失败：{0}", &[e]), true),
        },
        PendingAction::OpenConfigDir => {
            let dir = crate::config::config_directory();
            let path = dir.to_string_lossy().to_string();
            match crate::diag::open_with_default(&path) {
                Ok(_) => (tf("已打开配置目录：{0}", &[path]), false),
                Err(_) => (tf("打开配置目录失败：{0}", &[path]), true),
            }
        }
        PendingAction::OpenUpdatePage(url) => match crate::diag::open_with_default(&url) {
            Ok(_) => (t("已在浏览器中打开 GitHub Releases 下载页面").to_string(), false),
            Err(_) => (t("打开浏览器失败，请手动访问 GitHub Releases 页面").to_string(), true),
        },
    };
    STATE.with(|s| {
        if let Ok(mut b) = s.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                if st.hwnd == hwnd {
                    st.show_footer(&msg, is_error);
                }
            }
        }
    });
    shell::invalidate(hwnd);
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
            let w = STATE.with(|s| s.try_borrow().ok().and_then(|b| b.as_ref().map(|st| st.ui.width)).unwrap_or(620.0));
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
            with_state(|st| {
                st.ui.on_resize();
            });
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
                // 捕获鼠标：拖动滑条/按钮时即使滑出窗口外松开，也能收到 WM_LBUTTONUP
                unsafe {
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
            // 只处理“按住期间意外丢失捕获”（Alt+Tab、弹窗等）；正常松开后的捕获变化不动点击判定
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
                unsafe {
                    w32::KillTimer(hwnd, TIMER_STATUS);
                }
                with_state(|st| {
                    if let Some(s) = st.status.as_mut() {
                        s.timer_on = false;
                    }
                    st.reset_footer();
                });
            } else if id == shell::TIMER_ANIM {
                shell::anim_invalidate(hwnd);
            }
            LRESULT(0)
        }
        x if x == shell::WM_APP_REFRESH => {
            with_state(|st| {
                st.settings = mainwin::settings_clone();
                st.apply_theme_locally();
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        x if x == w32::WM_APP_JOB_DONE => {
            let job = wp.0 as u32;
            if job == JOB_UPDATE {
                with_state(|st| {
                    if let Some(res) = shell::take_job::<Result<crate::update::UpdateInfo, String>>(st.hwnd, JOB_UPDATE) {
                        st.update_checking = false;
                        st.update_url = crate::update::releases_page().to_string();
                        match *res {
                            Ok(info) => {
                                let cur = crate::update::current_version().to_string();
                                if crate::update::is_newer(&info.version, &cur) {
                                    st.update_status = tf("发现新版本 v{0}（当前 v{1}）", &[info.version.clone(), cur]);
                                    st.update_status_kind = 1;
                                    st.pending_open_update = Some(info.clone());
                                } else if crate::update::is_newer(&cur, &info.version) {
                                    st.update_status = tf("GitHub 最新为 v{0}，当前本地 v{1}（本地版本更新，尚未发布）", &[info.version.clone(), cur]);
                                    st.update_status_kind = 0;
                                } else {
                                    st.update_status = tf("已是最新版本（当前 v{0}）", &[cur]);
                                    st.update_status_kind = 0;
                                }
                                st.update_url = info.url.clone();
                            }
                            Err(e) => {
                                st.update_status = format!("{}{}", t("检查失败："), e);
                                st.update_status_kind = 2;
                            }
                        }
                        shell::invalidate(hwnd);
                    }
                });
            }
            LRESULT(0)
        }
        w32::WM_CLOSE => {
            with_state(|st| st.request_close = true);
            render(hwnd);
            LRESULT(0)
        }
        w32::WM_DESTROY => {
            shell::drop_jobs_for_window(hwnd);
            STATE.with(|s| {
                *s.borrow_mut() = None;
            });
            mainwin::set_settings_hwnd(HWND(std::ptr::null_mut()));
            shell::invalidate(mainwin::hwnd());
            LRESULT(0)
        }
        _ => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
    }
}