// 软件介绍窗口：简洁说明软件定位、主要功能和上手方式
#![allow(dead_code)]
use crate::core;
use crate::gfx::{HAlign, Rect, VAlign};
use crate::l10n::{t, tf};
use crate::shell::{self, CapCmd};
use crate::theme::{self, Theme};
use crate::ui::{self, BtnIcon, BtnKind};
use crate::w32;
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::WindowsAndMessaging::HICON;

const CLASS_ABOUT: &str = "OneClickAppsRustAbout";

#[derive(Clone)]
struct ChangeEntry {
    version: String,
    date: String,
    changes: Vec<String>,
}

const CHANGELOG_EN_SEPARATOR: &str = "==================== English ====================";

fn parse_changelog(text: &str) -> Vec<ChangeEntry> {
    parse_changelog_for(text, crate::l10n::is_english())
}

/// 按界面语言解析更新日志：每个版本的英文内容位于分隔号之后，逐版本成对排列
fn parse_changelog_for(text: &str, want_english: bool) -> Vec<ChangeEntry> {
    let mut in_english = false;
    let mut entries: Vec<ChangeEntry> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line == CHANGELOG_EN_SEPARATOR {
            in_english = true;
            continue;
        }
        if line.starts_with('[') {
            if let Some(end) = line.find(']') {
                let version = line[1..end].trim().to_string();
                let date = line[end + 1..].trim().trim_start_matches('-').trim().to_string();
                entries.push(ChangeEntry { version, date, changes: Vec::new() });
                in_english = false;
                continue;
            }
        }
        if in_english != want_english {
            continue;
        }
        if let Some(last) = entries.last_mut() {
            if let Some(rest) = line.strip_prefix("- ") {
                last.changes.push(rest.trim().to_string());
            } else if !line.is_empty() && !last.changes.is_empty() {
                let n = last.changes.len() - 1;
                last.changes[n].push(' ');
                last.changes[n].push_str(line);
            }
        }
    }
    entries.truncate(3);
    entries
}

struct AboutState {
    hwnd: HWND,
    owner: HWND,
    ui: ui::Ui,
    theme: Theme,
    t0: u64,
    entrance_anchor: (f32, f32),
    anim_on: bool,
    request_close: bool,
    logo_bmp: Option<ID2D1Bitmap>,
    show_history: bool,
    fitted_for: Option<bool>,
    history: Vec<ChangeEntry>,
    /// 当前帧绘制结束后再调整窗口尺寸（绘制过程中不能重建交换链）
    pending_resize: Option<(i32, i32, i32, i32)>,
}

thread_local! {
    static STATE: RefCell<Option<AboutState>> = const { RefCell::new(None) };
    static WIN: Cell<isize> = const { Cell::new(0) };
}

fn with_state<R>(f: impl FnOnce(&mut AboutState) -> R) -> Option<R> {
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
    shell::register_class(CLASS_ABOUT, wnd_proc, HICON(std::ptr::null_mut()), false);
    let settings = crate::mainwin::settings_clone();
    let theme = Theme::from_settings(&settings);
    let style = w32::WS_POPUP | w32::WS_THICKFRAME | w32::WS_MINIMIZEBOX | w32::WS_MAXIMIZEBOX | w32::WS_SYSMENU | w32::WS_CLIPCHILDREN;
    let title = t("软件介绍");
    let hwnd = shell::create_window(CLASS_ABOUT, &title, style, 0, 0, 0, 200, 200, owner);
    if hwnd.0.is_null() {
        return Err(t("创建软件介绍窗口失败"));
    }
    let scale = shell::dpi_scale(hwnd);
    let work = shell::work_area_for_window(owner);
    let (w, h) = shell::clamp_size_to_work((660.0 * scale).round() as i32, (920.0 * scale).round() as i32, &work, 12);
    let (x, y) = shell::center_on_owner(owner, w, h);
    unsafe {
        w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), x, y, w, h, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
    }
    shell::set_min_size(hwnd, 540, 460);
    let mut ui = ui::Ui::new(hwnd)?;
    ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
    ui.reduce_motion = settings.reduce_motion;
    let logo_bmp = std::env::current_exe()
        .ok()
        .and_then(|p| core::load_executable_hicon_sized(&p.to_string_lossy(), 256))
        .and_then(|h| {
            let bmp = ui.gfx.bitmap_from_hicon(h);
            core::destroy_icon(h);
            bmp
        });
    let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
    let st = AboutState {
        hwnd,
        owner,
        ui,
        theme,
        t0: ui::now_ms(),
        entrance_anchor,
        anim_on: false,
        request_close: false,
        logo_bmp,
        show_history: false,
        fitted_for: None,
        history: parse_changelog(include_str!("../更新日志.txt")),
        pending_resize: None,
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

impl AboutState {
    fn desc_h(&mut self, text: &str, size: f32, weight: u32, width: f32) -> f32 {
        self.ui.wrapped_size(text, size, weight, width.max(20.0)).1
    }

    fn fit_height(&mut self, hwnd: HWND, w: f32, y: f32, content_h: f32, current_h: f32) {
        let desired = (y + content_h + 10.0 + 38.0 + 16.0).ceil().max(460.0);
        if (desired - current_h).abs() <= 4.0 {
            return;
        }
        let scale = shell::dpi_scale(hwnd);
        let work = shell::work_area_for_window(self.owner);
        let (nw, nh) = shell::clamp_size_to_work(
            (w * scale).round() as i32,
            (desired * scale).round() as i32,
            &work,
            12,
        );
        let (nx, ny) = shell::center_on_owner(self.owner, nw, nh);
        // 不在绘制中途重建交换链，等本帧 Present 完成后在 render() 中调整窗口
        self.pending_resize = Some((nx, ny, nw, nh));
    }

    fn frame(&mut self) {
        let now = ui::now_ms();
        self.ui.begin_frame(None);
        let lh15 = self.ui.line_h(15.0, 700);
        let lh135 = self.ui.line_h(13.5, 600);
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
        let cap_title = t("软件介绍");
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

        let root_x = 24.0;
        let root_w = (w - 48.0).max(120.0);
        let mut y = shell::CAPTION_H + 18.0;

        // ===== 头部：图标 + 名称 + 一句话定位 =====
        let hy = slide(20, 8.0, &mut self.ui);
        {
            let logo = Rect::new(root_x, y + hy, 52.0, 52.0);
            if let Some(bmp) = &self.logo_bmp {
                let dst = Rect::new(logo.x - 1.5, logo.y - 1.5, 55.0, 55.0);
                self.ui.gfx.draw_bitmap(bmp, dst, 1.0);
            } else {
                self.ui.gfx.fill_linear_gradient(logo, 16.0, (logo.x, logo.y), (logo.right(), logo.bottom()), &[(0.0, theme.accent), (1.0, theme.logo_grad_end)]);
                self.ui.gfx.draw_glyph(logo, '\u{E7E8}', 24.0, theme::WHITE);
            }
            let tx = root_x + 52.0 + 14.0;
            let badge_txt = t("Windows 桌面工具");
            let bw = self.ui.text_w(&badge_txt, 11.5, 600) + 22.0;
            let bh = self.ui.line_h(11.5, 600) + 10.0;
            let badge = Rect::new(root_x + root_w - bw, y + hy + 15.5 - bh / 2.0, bw, bh);
            let title_str = t("应用一键开关");
            let tmax = (badge.x - 12.0 - tx).max(80.0);
            self.ui.gfx.draw_text_in(Rect::new(tx, y + hy + 1.0, tmax, 31.0), &title_str, 24.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
            let subtitle = t("把常用软件放在一起，一键全部打开或关闭");
            // 副标题占满整行，避免英文等较长文案被右侧标签挤压截断
            self.ui.gfx.draw_text_in(Rect::new(tx, y + hy + 31.0, (root_x + root_w - tx).max(80.0), 20.0), &subtitle, 12.5, 400, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, true);
            self.ui.gfx.fill_round_rect(badge, 11.0, theme.accent_soft);
            self.ui.gfx.stroke_round_rect(badge, 11.0, theme.accent_soft_border, 1.0);
            self.ui.gfx.draw_text_in(badge, &badge_txt, 11.5, 600, theme.accent_text, HAlign::Center, VAlign::Center, false, false);
        }
        y += 54.0 + 14.0 - hy;

        let card_x = root_x;
        let card_w = root_w - 14.0;
        let iw = (card_w - 32.0).max(80.0);
        let ix = card_x + 16.0;
        let footer_top = h - 16.0 - 38.0;
        let area = Rect::new(card_x, y, (w - 10.0 - card_x).max(100.0), (footer_top - 10.0 - y).max(60.0));
        let gap = 12.0;

        // ===== 预计算各卡片高度 =====
        let intro_title = t("这是什么？");
        let intro_desc = t("应用一键开关是一款面向 Windows 的桌面工具：把常用软件和游戏集中在一个窗口里，用分组管理不同场景，一键全部打开或关闭，省去逐个点击的麻烦。");
        let c1_desc_h = self.desc_h(&intro_desc, 12.5, 400, iw);
        let h1 = 15.0 + lh15 + 7.0 + c1_desc_h + 16.0;

        let feat_title = t("主要功能");
        let feats: [(String, String); 6] = [
            (t("一键开关"), t("批量启动列表里的全部应用，或一键关闭正在运行的应用；关闭时会递归结束进程树，避免残留。")),
            (t("应用管理"), t("支持 .exe 程序和快捷方式，可拖拽排序、分组，并提供隐藏启动、启动到托盘与掉线自动拉起。")),
            (t("游戏模式"), t("游戏启动时自动关闭其他应用，全部游戏退出后只恢复刚才被关闭的那批，不影响原本未运行的应用。")),
            (t("定时触发任务"), t("按指定时间、间隔、进程出现或消失自动执行启动 / 关闭，也支持通过命令行调用来控制。")),
            (t("分组模式"), t("可以为办公、游戏、影音等场景创建不同分组，切换分组即可切换当前管理的应用范围。")),
            (t("调试与诊断"), t("内置调试模式、功能自检、运行日志和诊断报告，支持中英文界面、圆角与亚克力主题。")),
        ];
        let mut max_feat_name_w: f32 = 0.0;
        for (name, _desc) in &feats {
            let nw = self.ui.text_w(name, 13.5, 600);
            if nw > max_feat_name_w {
                max_feat_name_w = nw;
            }
        }
        // 按当前语言最长功能名自适应列宽，避免英文功能名被截断
        let feat_name_w = (max_feat_name_w.ceil() + 14.0).max(112.0);
        let feat_desc_w = (iw - feat_name_w - 18.0).max(100.0);
        let mut feats_h = 0.0;
        for (i, (_name, desc)) in feats.iter().enumerate() {
            let dh = self.desc_h(desc, 12.0, 400, feat_desc_w);
            feats_h += lh135.max(dh) + 10.0;
            if i + 1 < feats.len() {
                feats_h += 2.0;
            }
        }
        let h2 = 15.0 + lh15 + 11.0 + feats_h + 13.0;

        let tips_title = t("快速上手");
        let tips: [String; 4] = [
            t("把程序或快捷方式直接拖进窗口，或点击主界面右上角的“＋ 添加应用”来添加。"),
            t("在主界面点击“一键打开全部 / 一键关闭全部”，也可以使用每行右侧的按钮单独操作或置前。"),
            t("点击右上角齿轮进入设置，可调整语言、主题、开机自启、后台内存回收和确认强制关闭等。"),
            t("游戏模式、定时 / 触发任务、分组模式等入口都在主界面，鼠标悬停即可查看说明。"),
        ];
        let tip_w = (iw - 16.0).max(100.0);
        let mut tips_h = 0.0;
        for (i, tip) in tips.iter().enumerate() {
            tips_h += self.desc_h(tip, 12.0, 400, tip_w);
            if i + 1 < tips.len() {
                tips_h += 8.0;
            }
        }
        let h3 = 15.0 + lh15 + 10.0 + tips_h + 15.0;

        let total = h1 + gap + h2 + gap + h3 + 8.0;

        // 首次显示及切换“软件介绍 / 更新记录”视图时按内容自适应窗口高度
        if !self.show_history && self.fitted_for != Some(false) && !maximized {
            self.fitted_for = Some(false);
            self.fit_height(hwnd, w, y, total, h);
        }

        let sid = ui::wid("about_scroll");
        if self.show_history {
            let hist_title = t("更新记录");
            let hist_sub = t("最近 3 次更新");
            let sub_h = self.desc_h(&hist_sub, 12.0, 400, iw);
            let history = self.history.clone();
            let mut hist_h = 15.0 + lh15 + 6.0 + sub_h + 12.0;
            for (ei, ent) in history.iter().enumerate() {
                hist_h += self.ui.line_h(13.5, 700) + 6.0;
                for ch in &ent.changes {
                    hist_h += self.desc_h(ch, 12.0, 400, (iw - 16.0).max(60.0)) + 4.0;
                }
                if ei + 1 < history.len() {
                    hist_h += 8.0;
                }
            }
            hist_h += 10.0;
            let hist_total = hist_h + 8.0;
            if self.fitted_for != Some(true) && !maximized {
                self.fitted_for = Some(true);
                self.fit_height(hwnd, w, y, hist_total, h);
            }
            let off = self.ui.begin_scroll(sid, area, hist_total, area.h, false);
            let cy = area.y - off;
            if cy < area.bottom() + 20.0 && cy + hist_h > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, hist_h), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 15.0, iw, lh15 + 2.0), &hist_title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 15.0 + lh15 + 6.0, iw, sub_h + 1.0), &hist_sub, 12.0, 400, theme::TEXT_SLATE, HAlign::Left, VAlign::Top, true, false);
                let mut yy = cy + 15.0 + lh15 + 6.0 + sub_h + 12.0;
                for (ei, ent) in history.iter().enumerate() {
                    let vh = self.ui.line_h(13.5, 700);
                    let heading = tf("版本 {0} · {1}", &[ent.version.clone(), ent.date.clone()]);
                    self.ui.gfx.draw_text_in(Rect::new(ix, yy, iw, vh + 1.0), &heading, 13.5, 700, theme.accent_text, HAlign::Left, VAlign::Top, false, true);
                    yy += vh + 6.0;
                    for ch in &ent.changes {
                        let dh = self.desc_h(ch, 12.0, 400, (iw - 16.0).max(60.0));
                        if yy < area.bottom() + 20.0 && yy + dh > area.y - 20.0 {
                            self.ui.gfx.fill_circle(ix + 3.0, yy + 8.0, 2.2, theme.accent);
                            self.ui.gfx.draw_text_in(Rect::new(ix + 14.0, yy, (iw - 14.0).max(60.0), dh + 2.0), ch, 12.0, 400, theme::TEXT_BODY, HAlign::Left, VAlign::Top, true, false);
                        }
                        yy += dh + 4.0;
                    }
                    if ei + 1 < history.len() {
                        if yy < area.bottom() + 20.0 && yy + 1.0 > area.y - 20.0 {
                            self.ui.gfx.fill_round_rect(Rect::new(ix, yy + 3.0, iw, 1.0), 0.5, theme.subtle_border);
                        }
                        yy += 8.0;
                    }
                }
            }
            self.ui.end_scroll(&theme, sid);
        } else {
        let off = self.ui.begin_scroll(sid, area, total, area.h, false);
        let mut cy = area.y - off;

        // ===== 这是什么？ =====
        let dy = slide(55, 10.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h1 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h1), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 15.0, iw, lh15 + 2.0), &intro_title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 15.0 + lh15 + 7.0, iw, c1_desc_h + 2.0), &intro_desc, 12.5, 400, theme::TEXT_BODY, HAlign::Left, VAlign::Top, true, false);
            }
            cy += h1 + gap - dy;
        }

        // ===== 主要功能 =====
        let dy = slide(85, 10.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h2 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h2), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 15.0, iw, lh15 + 2.0), &feat_title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                let mut fy = cy + 15.0 + lh15 + 11.0;
                for (i, (name, desc)) in feats.iter().enumerate() {
                    let dh = self.desc_h(desc, 12.0, 400, feat_desc_w);
                    let rh = lh135.max(dh) + 10.0;
                    if fy < area.bottom() + 20.0 && fy + rh > area.y - 20.0 {
                        // 左侧小圆点 + 功能名
                        self.ui.gfx.fill_circle(ix + 3.0, fy + lh135 / 2.0, 2.6, theme.accent);
                        self.ui.gfx.draw_text_in(Rect::new(ix + 12.0, fy, feat_name_w - 12.0, lh135 + 1.0), name, 13.5, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Top, false, true);
                        self.ui.gfx.draw_text_in(Rect::new(ix + feat_name_w + 8.0, fy + 1.0, feat_desc_w, dh + 2.0), desc, 12.0, 400, theme::TEXT_SLATE, HAlign::Left, VAlign::Top, true, false);
                    }
                    fy += rh;
                    if i + 1 < feats.len() {
                        if fy < area.bottom() + 20.0 && fy > area.y - 20.0 {
                            self.ui.gfx.fill_round_rect(Rect::new(ix + 12.0, fy + 0.5, iw - 12.0, 1.0), 0.5, theme.subtle_border);
                        }
                        fy += 2.0;
                    }
                }
            }
            cy += h2 + gap - dy;
        }

        // ===== 快速上手 =====
        let dy = slide(115, 10.0, &mut self.ui);
        cy += dy;
        {
            if cy < area.bottom() + 20.0 && cy + h3 > area.y - 20.0 {
                self.ui.card(&theme, Rect::new(card_x, cy, card_w, h3), 20.0);
                self.ui.gfx.draw_text_in(Rect::new(ix, cy + 15.0, iw, lh15 + 2.0), &tips_title, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
                let mut ty = cy + 15.0 + lh15 + 10.0;
                for (i, tip) in tips.iter().enumerate() {
                    let dh = self.desc_h(tip, 12.0, 400, tip_w);
                    if ty < area.bottom() + 20.0 && ty + dh > area.y - 20.0 {
                        let num = format!("{}", i + 1);
                        let cr = Rect::new(ix, ty + 1.0, 17.0, 17.0);
                        self.ui.gfx.fill_circle(cr.cx(), cr.cy(), 8.5, theme.accent_soft);
                        self.ui.gfx.draw_text_in(cr, &num, 10.5, 700, theme.accent_text, HAlign::Center, VAlign::Center, false, false);
                        self.ui.gfx.draw_text_in(Rect::new(ix + 25.0, ty, tip_w, dh + 2.0), tip, 12.0, 400, theme::TEXT_BODY, HAlign::Left, VAlign::Top, true, false);
                    }
                    ty += dh + 8.0;
                }
            }
        }
        self.ui.end_scroll(&theme, sid);
        }

        // ===== 底部 =====
        let dy2 = slide(150, 6.0, &mut self.ui);
        {
            let fy = footer_top + dy2;
            let foot_l = tf("应用一键开关 · 版本 {0}", &[env!("CARGO_PKG_VERSION").to_string()]);
            let done_lbl = t("知道了");
            let dw = (self.ui.text_w(&done_lbl, 13.0, 600) + 36.0).max(96.0);
            let done_r = Rect::new(root_x + root_w - dw - 14.0, fy, dw, 38.0);
            let hist_lbl = if self.show_history { t("返回") } else { t("更新记录") };
            let hw = (self.ui.text_w(&hist_lbl, 13.0, 600) + 32.0).max(104.0);
            let hist_r = Rect::new(done_r.x - 8.0 - hw, fy, hw, 38.0);
            let st_w = (hist_r.x - 12.0 - root_x).max(40.0);
            self.ui.gfx.draw_text_in(Rect::new(root_x, fy, st_w, 38.0), &foot_l, 11.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
            let hist_tip = if self.show_history { t("返回软件介绍") } else { t("查看最近 3 次更新记录") };
            if self.ui.button_ex(&theme, ui::wid("btn_about_history"), hist_r, &hist_lbl, 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&hist_tip)) {
                self.show_history = !self.show_history;
                self.ui.scroll_to_top(sid);
                shell::invalidate(hwnd);
            }
            if self.ui.button_ex(&theme, ui::wid("btn_about_done"), done_r, &done_lbl, 13.0, BtnKind::Primary, BtnIcon::None, true, None) {
                self.request_close = true;
            }
        }

        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(hwnd, animating, self.ui.fast_anim_active(), &mut self.anim_on);
    }
}

fn render(hwnd: HWND) {
    let (close, resize) = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return (false, None),
        };
        let Some(st) = b.as_mut() else { return (false, None) };
        st.frame();
        (st.request_close, st.pending_resize.take())
    });
    if close {
        unsafe {
            w32::DestroyWindow(hwnd);
        }
        return;
    }
    if let Some((x, y, w, h)) = resize {
        unsafe {
            w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), x, y, w, h, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
        }
        with_state(|st| {
            st.ui.on_resize();
            st.ui.scroll_to_top(ui::wid("about_scroll"));
        });
        shell::invalidate(hwnd);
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
                    .unwrap_or(660.0)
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
                let s = crate::mainwin::settings_clone();
                st.theme = Theme::from_settings(&s);
                st.ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &st.theme);
                st.ui.reduce_motion = s.reduce_motion;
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
            let owner = STATE.with(|s| s.borrow().as_ref().map(|st| st.owner).unwrap_or(HWND(std::ptr::null_mut())));
            STATE.with(|s| {
                *s.borrow_mut() = None;
            });
            WIN.with(|w| w.set(0));
            unsafe {
                if !owner.0.is_null() && w32::IsWindow(owner) != 0 {
                    shell::invalidate(owner);
                }
                let mh = crate::mainwin::hwnd();
                if !mh.0.is_null() {
                    shell::invalidate(mh);
                }
            }
            LRESULT(0)
        }
        _ => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "[1.0.1] - 2026-01-02\n- 中文一\n- 中文二续行\n==================== English ====================\n- English one\n- English two\n[1.0.0] - 2026-01-01\n- 旧版中文\n==================== English ====================\n- Old English\n";

    #[test]
    fn parses_paired_english_changelog_by_version() {
        let entries = parse_changelog_for(SAMPLE, true);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].version, "1.0.1");
        assert_eq!(entries[0].changes, vec!["English one", "English two"]);
        assert_eq!(entries[1].version, "1.0.0");
        assert_eq!(entries[1].changes, vec!["Old English"]);
    }

    #[test]
    fn parses_chinese_changelog_and_joins_wrapped_lines() {
        let entries = parse_changelog_for(SAMPLE, false);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].changes, vec!["中文一", "中文二续行"]);
        assert_eq!(entries[1].changes, vec!["旧版中文"]);
    }

    #[test]
    fn changelog_keeps_latest_three_entries() {
        let mut text = String::new();
        for i in (1..=5).rev() {
            text.push_str(&format!("[1.0.{}] - 2026-01-0{}\n- item {}\n==================== English ====================\n- item {}\n", i, i, i, i));
        }
        let entries = parse_changelog_for(&text, true);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].version, "1.0.5");
        assert_eq!(entries[2].version, "1.0.3");
    }
}
