// 游戏模式 - 管理游戏窗口：选择文件夹、扫描、勾选添加、移出列表
#![allow(dead_code)]
use crate::config::AppEntry;
use crate::core;
use crate::gfx::{HAlign, Rect, VAlign};
use crate::l10n::{t, tf};
use crate::mainwin;
use crate::shell::{self, CapCmd};
use crate::theme::{self, Theme};
use crate::ui::{self, BtnKind, Ui};
use crate::util;
use crate::w32;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

const CLASS_GAME: &str = "OneClickAppsRustGame";
const JOB_SCAN: u32 = 11;
const EDIT_SEARCH_ID: usize = 0x5310;

struct ScanRow {
    name: String,
    exe_path: String,
    source_path: String,
    search_text: String,
    checked: bool,
}

struct GameState {
    hwnd: HWND,
    owner: HWND,
    ui: Ui,
    theme: Theme,
    games: Vec<AppEntry>,
    selected_dir: String,
    rows: Vec<ScanRow>,
    busy: bool,
    status: String,
    search_text: String,
    search_rect: Rect,
    edit: HWND,
    t0: u64,
    entrance_anchor: (f32, f32),
    anim_on: bool,
    request_close: bool,
    icon_cache: HashMap<String, Option<ID2D1Bitmap>>,
    scroll_ready: bool,
}

thread_local! {
    static STATE: RefCell<Option<GameState>> = const { RefCell::new(None) };
}

pub fn open(owner: HWND) -> Result<HWND, String> {
    shell::register_class(CLASS_GAME, wnd_proc, windows::Win32::UI::WindowsAndMessaging::HICON(std::ptr::null_mut()), false);
    let games = mainwin::games_list();
    let saved_dir = mainwin::game_scan_directory();
    let settings = mainwin::settings_clone();
    let theme = Theme::from_settings(&settings);
    let style = w32::WS_POPUP | w32::WS_THICKFRAME | w32::WS_MINIMIZEBOX | w32::WS_MAXIMIZEBOX | w32::WS_SYSMENU | w32::WS_CLIPCHILDREN;
    let title = t("游戏模式 - 管理游戏");
    let hwnd = shell::create_window(CLASS_GAME, &title, style, 0, 0, 0, 200, 200, owner);
    if hwnd.0.is_null() {
        return Err(t("创建游戏窗口失败"));
    }
    let scale = shell::dpi_scale(hwnd);
    let work = shell::work_area_for_window(owner);
    let (w, h) = shell::clamp_size_to_work((880.0 * scale).round() as i32, (700.0 * scale).round() as i32, &work, 12);
    let (x, y) = shell::center_on_owner(owner, w, h);
    unsafe {
        w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), x, y, w, h, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
    }
    shell::set_min_size(hwnd, 760, 590);
    let mut ui = Ui::new(hwnd)?;
    ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
    ui.reduce_motion = settings.reduce_motion;
    let edit = ui::create_edit(hwnd, EDIT_SEARCH_ID as u64, scale, 12.5, 400);
    ui::register_edit(edit, hwnd, EDIT_SEARCH_ID as u64);
    // 搜索框占位提示交给原生 EDIT 自己绘制（D2D 画的占位文字会被 EDIT 盖住）
    {
        let cue = util::to_wide(&t("搜索扫描结果（名称或路径）..."));
        unsafe {
            w32::SendMessageW(edit, w32::EM_SETCUEBANNER, WPARAM(1), LPARAM(cue.as_ptr() as isize));
        }
    }

    let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
    let mut st = GameState {
        hwnd,
        owner,
        ui,
        theme,
        games,
        selected_dir: String::new(),
        rows: Vec::new(),
        busy: false,
        status: String::new(),
        search_text: String::new(),
        search_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        edit,
        t0: ui::now_ms(),
        entrance_anchor,
        anim_on: false,
        request_close: false,
        icon_cache: HashMap::new(),
        scroll_ready: false,
    };
    if !saved_dir.trim().is_empty() {
        st.selected_dir = saved_dir.clone();
        if util::dir_exists(&saved_dir) {
            st.status = format!("{}{}{}", t("已记住上次使用的游戏文件夹："), saved_dir, t("，可以直接点击“扫描”。"));
        } else {
            st.status = format!("{}{}{}", t("已记住上次的游戏文件夹，但当前找不到该文件夹："), saved_dir, t("，请点击“选择文件夹”重新选择。"));
        }
    } else {
        st.status = t("提示：点击“选择文件夹”选择存放游戏的文件夹，再点击“扫描”查找其中的程序。");
    }
    STATE.with(|s| *s.borrow_mut() = Some(st));
    unsafe {
        w32::ShowWindow(hwnd, w32::SW_SHOW);
        w32::SetForegroundWindow(hwnd);
    }
    shell::invalidate(hwnd);
    Ok(hwnd)
}

fn with_state<R>(f: impl FnOnce(&mut GameState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        b.as_mut().map(f)
    })
}

fn norm_path(p: &str) -> String {
    let t = p.trim().trim_matches('"').to_string();
    let f = util::full_path(&t);
    f.trim_end_matches('\\').to_string()
}

impl GameState {
    fn visible_rows(&self) -> Vec<usize> {
        let q = self.search_text.trim().to_lowercase();
        if q.is_empty() {
            return (0..self.rows.len()).collect();
        }
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.search_text.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect()
    }

    fn count_selected(&self) -> usize {
        self.rows.iter().filter(|r| r.checked).count()
    }

    fn set_status(&mut self, s: String) {
        self.status = s;
        shell::invalidate(self.hwnd);
    }

    fn ensure_icon(&mut self, path: &str) {
        if path.is_empty() {
            return;
        }
        let key = path.to_lowercase();
        if self.icon_cache.contains_key(&key) {
            return;
        }
        let bmp = if util::file_exists(path) {
            match core::load_executable_hicon(path) {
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

    fn choose_directory(&mut self) {
        if self.busy {
            return;
        }
        let title = t("选择存放游戏程序的文件夹（扫描会包含里面的子文件夹）");
        if let Some(dir) = shell::pick_folder(self.hwnd, &title) {
            if dir.trim().is_empty() {
                return;
            }
            self.selected_dir = dir.clone();
            mainwin::save_game_directory(&dir);
            let msg = format!("{}{}{}", t("已选择并记住游戏文件夹："), dir, t("，点击“扫描”查找其中的游戏程序。"));
            self.set_status(msg);
        }
    }

    fn start_scan(&mut self) {
        if self.busy {
            return;
        }
        if self.selected_dir.is_empty() {
            self.set_status(t("请先点击“选择文件夹”选择要扫描的游戏文件夹。"));
            return;
        }
        let directory = self.selected_dir.clone();
        if !self.search_text.is_empty() {
            self.search_text.clear();
            ui::set_edit_text(self.edit, "");
        }
        self.busy = true;
        self.set_status(format!("{}{} ...", t("正在扫描："), directory));
        let hwnd = self.hwnd;
        shell::spawn_job(hwnd, JOB_SCAN, move || Box::new(core::scan_programs_in_directory(&directory)));
    }

    fn on_scan_done(&mut self) {
        let Some(res) = shell::take_job::<core::ScanResult>(self.hwnd, JOB_SCAN) else {
            return;
        };
        self.busy = false;
        if let Some(err) = res.error.clone() {
            if !err.is_empty() {
                self.rows.clear();
                self.set_status(format!("{}{}", t("扫描失败："), err));
                return;
            }
        }
        let mut existing: HashSet<String> = HashSet::new();
        for g in &self.games {
            if !g.executable_path.is_empty() {
                existing.insert(norm_path(&g.executable_path));
            }
        }
        let mut fresh: Vec<core::ScanCandidate> = Vec::new();
        let mut already = 0i32;
        for c in &res.candidates {
            let key = norm_path(&c.executable_path);
            if existing.contains(&key) {
                already += 1;
            } else {
                fresh.push(c.clone());
            }
        }
        let fresh_len = fresh.len();
        self.rows = fresh
            .into_iter()
            .map(|c| {
                let name = if c.name.is_empty() { util::file_stem(&c.executable_path) } else { c.name.clone() };
                let search = format!("{}\n{}\n{}", name, c.executable_path, c.source_path);
                ScanRow { name, exe_path: c.executable_path, source_path: c.source_path, search_text: search, checked: false }
            })
            .collect();
        self.ui.scroll_to_top(ui::wid("scan_scroll"));
        if fresh_len == 0 {
            let msg = if already > 0 {
                tf("扫描完成：这个文件夹里找到的游戏都已经添加过了（{0} 个，另过滤 {1} 个非游戏程序）。", &[already.to_string(), res.filtered_out_count.to_string()])
            } else if res.filtered_out_count > 0 {
                tf("扫描完成：这个文件夹里的 {0} 个程序都被判断为非游戏程序，没有可添加的游戏。", &[res.filtered_out_count.to_string()])
            } else {
                t("扫描完成：这个文件夹里没有找到可添加的游戏程序。")
            };
            self.set_status(msg);
            return;
        }
        let mut message = tf("扫描完成：自动筛选后找到 {0} 个可添加的游戏程序。", &[fresh_len.to_string()]);
        if res.filtered_out_count > 0 {
            message.push_str(&tf("（已过滤 {0} 个工具/组件等非游戏程序）", &[res.filtered_out_count.to_string()]));
        }
        if already > 0 {
            message.push_str(&tf("（另有 {0} 个已经添加过了）", &[already.to_string()]));
        }
        if res.omitted_count > 0 {
            message.push_str(&tf(" 游戏程序较多，仅列出前 {0} 个，建议选择更具体的子文件夹。", &[fresh_len.to_string()]));
        }
        message.push_str(&t("请勾选要添加的游戏，再点击“添加所选游戏”。"));
        self.set_status(message);
    }

    fn add_selected(&mut self) {
        if self.busy {
            return;
        }
        let selected: Vec<usize> = self.rows.iter().enumerate().filter(|(_, r)| r.checked).map(|(i, _)| i).collect();
        if selected.is_empty() {
            self.set_status(t("请先勾选要添加的游戏程序。"));
            return;
        }
        let mut added = 0i32;
        let mut errors: Vec<String> = Vec::new();
        let mut added_idx: HashSet<usize> = HashSet::new();
        for &i in &selected {
            let source = self.rows[i].source_path.clone();
            let name = self.rows[i].name.clone();
            match core::try_create_entry(&source, &self.games) {
                Ok(entry) => {
                    self.games.push(entry);
                    added += 1;
                    added_idx.insert(i);
                }
                Err(err) => errors.push(tf("“{0}”：{1}", &[name, err])),
            }
        }
        if added > 0 {
            mainwin::set_games(self.games.clone());
        }
        let remaining: Vec<ScanRow> = self
            .rows
            .drain(..)
            .enumerate()
            .filter(|(i, _)| !added_idx.contains(i))
            .map(|(_, r)| r)
            .collect();
        self.rows = remaining;
        self.ui.scroll_to_top(ui::wid("scan_scroll"));
        let msg = if added > 0 && errors.is_empty() {
            tf("已添加 {0} 个游戏。", &[added.to_string()])
        } else if added > 0 {
            tf("已添加 {0} 个游戏；{1} 个未添加：{2}", &[added.to_string(), errors.len().to_string(), errors[0].clone()])
        } else {
            let first = if errors.is_empty() { t("没有可添加的程序") } else { errors[0].clone() };
            format!("{}{}", t("添加失败："), first)
        };
        self.set_status(msg);
    }

    fn remove_game(&mut self, idx: usize) {
        if self.busy || idx >= self.games.len() {
            return;
        }
        let removed = self.games.remove(idx);
        mainwin::set_games(self.games.clone());
        let msg = tf("已将“{0}”移出列表。", std::slice::from_ref(&removed.name));
        self.set_status(msg);
    }

    fn frame(&mut self) {
        let now = ui::now_ms();
        // 同步搜索框文本
        let live = ui::get_edit_text(self.edit);
        if live != self.search_text {
            self.search_text = live;
        }
        self.ui.begin_frame(None);
        let theme = self.theme.clone();
        let hwnd = self.hwnd;
        let w = self.ui.width;
        let h = self.ui.height;
                let maximized = unsafe { w32::IsZoomed(hwnd) != 0 };
        shell::draw_window_background(&mut self.ui, &theme);
        shell::draw_glow(&mut self.ui, &theme, w - 70.0, 30.0, 250.0, theme.glow1);
        shell::draw_glow(&mut self.ui, &theme, 20.0, h, 210.0, theme.glow2);
        let reduce = self.ui.reduce_motion;
        let (es, eo) = self.ui.entrance_scale_alpha(now, self.t0, reduce);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);
        let title = t("游戏模式 - 管理游戏");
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

        let slide = |delay: u64, offset: f32, ui: &mut Ui| -> f32 {
            let _ = (delay, offset, ui);
            0.0
        };

        let root_x = 24.0;
        let root_w = (w - 48.0).max(100.0);
        let mut y = shell::CAPTION_H + 20.0;

        // ===== 顶部标题 =====
        let dy = slide(20, 8.0, &mut self.ui);
        {
            let hd = t("游戏模式");
            self.ui.gfx.draw_text_in(Rect::new(root_x, y + dy, root_w, 32.0), &hd, 24.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let sub = [
                t("在这里添加要检测的游戏程序；主界面开启“游戏模式”后，约每 1.5 秒检测一次这些游戏是否在运行。"),
                t("• 任一已添加的游戏启动时，自动关闭主列表里当时正在运行的应用（自动关闭不会弹出“强制关闭确认”）。"),
                t("• 所有已添加的游戏全部退出后，只重新打开刚才被游戏模式关闭的那批应用；原本没运行的应用不会被打开，恢复时遵循各应用的“隐藏启动”设置。"),
                t("• 之后手动打开的应用不会被反复关闭；在主界面关闭“游戏模式”总开关时，会立即重新打开之前被它关闭的应用。"),
            ].join("\n");
            let (_, sh) = self.ui.wrapped_size(&sub, 12.5, 400, root_w);
            self.ui.gfx.draw_text_in(Rect::new(root_x, y + dy + 32.0 + 5.0, root_w, sh + 1.0), &sub, 12.5, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
            y += 32.0 + 5.0 + sh;
        }
        y -= dy;

        // ===== 目录与扫描栏 =====
        let dy = slide(55, 10.0, &mut self.ui);
        y += 14.0 + dy;
        {
            let card = Rect::new(root_x, y, root_w, 60.0);
            self.ui.card(&theme, card, 20.0);
            let iy = y + 12.0;
            let label = t("游戏文件夹");
            let lw = self.ui.text_w(&label, 13.0, 600);
            let lx = root_x + 14.0;
            self.ui.gfx.draw_text_in(Rect::new(lx, iy, lw + 2.0, 36.0), &label, 13.0, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let scan_lbl = t("扫描");
            let scan_w = (self.ui.text_w(&scan_lbl, 13.0, 600) + 32.0).max(84.0);
            let scan_r = Rect::new(card.right() - 14.0 - scan_w, iy, scan_w, 36.0);
            let choose_lbl = t("选择文件夹");
            let choose_w = self.ui.text_w(&choose_lbl, 13.0, 600) + 28.0;
            let choose_r = Rect::new(scan_r.x - 8.0 - choose_w, iy, choose_w, 36.0);
            let box_x = lx + lw + 10.0;
            let pbox = Rect::new(box_x, iy, (choose_r.x - 8.0 - box_x).max(40.0), 36.0);
            self.ui.gfx.fill_round_rect(pbox, 10.0, theme.subtle);
            self.ui.gfx.stroke_round_rect(pbox, 10.0, theme.subtle_border, 1.0);
            let (ptxt, pcol) = if self.selected_dir.is_empty() {
                (t("尚未选择文件夹"), theme::rgb(100, 116, 139))
            } else {
                (self.selected_dir.clone(), theme::TEXT_PRIMARY)
            };
            let pr = Rect::new(pbox.x + 11.0, pbox.y, pbox.w - 22.0, pbox.h);
            self.ui.gfx.draw_text_in(pr, &ptxt, 12.5, 400, pcol, HAlign::Left, VAlign::Center, false, true);
            if !self.selected_dir.is_empty() && self.ui.hover(pr) {
                let sid = ui::wid("dir_tip");
                let stxt = self.selected_dir.clone();
                self.ui.tip(sid, true, &stxt);
            }
            let tip_choose = t("选择存放游戏程序的文件夹，会记住上次选的文件夹");
            let tip_scan = t("扫描所选文件夹及里面的子文件夹，自动挑出游戏程序（.exe 和 .lnk）");
            if self.ui.button_ex(&theme, ui::wid("btn_choose_dir"), choose_r, &choose_lbl, 13.0, BtnKind::Secondary, ui::BtnIcon::None, !self.busy, Some(&tip_choose)) {
                self.choose_directory();
            }
            if self.ui.button_ex(&theme, ui::wid("btn_scan"), scan_r, &scan_lbl, 13.0, BtnKind::Primary, ui::BtnIcon::None, !self.busy, Some(&tip_scan)) {
                self.start_scan();
            }
            y += 60.0;
        }
        y -= dy;

        // ===== 扫描结果标题栏 =====
        let mut visible = self.visible_rows();
        let mut total_rows = self.rows.len();
        let query = self.search_text.trim().to_string();
        let has_query = !query.is_empty();
        let selected_total = self.count_selected();
        y += 14.0;
        {
            let hdr = Rect::new(root_x + 2.0, y, root_w - 4.0, 34.0);
            let h_lbl = t("扫描结果");
            let hw = self.ui.text_w(&h_lbl, 15.0, 700);
            self.ui.gfx.draw_text_in(Rect::new(hdr.x, hdr.y, hw + 2.0, 34.0), &h_lbl, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let sum = if has_query && total_rows > 0 {
                tf("{0} / {1} 个", &[visible.len().to_string(), total_rows.to_string()])
            } else {
                tf("{0} 个", &[total_rows.to_string()])
            };
            let sw = self.ui.text_w(&sum, 11.5, 600) + 16.0;
            let shh = self.ui.line_h(11.5, 600) + 4.0;
            let badge = Rect::new(hdr.x + hw + 8.0, hdr.cy() - shh / 2.0, sw, shh);
            self.ui.gfx.fill_round_rect(badge, 9.0, theme.accent_soft);
            self.ui.gfx.draw_text_in(badge, &sum, 11.5, 600, theme.accent, HAlign::Center, VAlign::Center, false, false);
            // 右侧：添加按钮
            let add_lbl = if selected_total > 0 {
                tf("添加所选游戏（{0}）", &[selected_total.to_string()])
            } else {
                t("添加所选游戏")
            };
            let add_w = (self.ui.text_w(&add_lbl, 12.5, 600) + 28.0).max(124.0);
            let add_r = Rect::new(hdr.right() - add_w, hdr.y, add_w, 34.0);
            let tip_add = t("把勾选的游戏加入下方“已添加的游戏”");
            if self.ui.button_ex(&theme, ui::wid("btn_add_selected"), add_r, &add_lbl, 12.5, BtnKind::Primary, ui::BtnIcon::None, !self.busy && selected_total > 0, Some(&tip_add)) {
                self.add_selected();
                // 添加后 self.rows 已缩短，必须立即刷新可见列表，避免后续仍使用旧索引导致越界
                visible = self.visible_rows();
                total_rows = self.rows.len();
            }
            // 全选
            let mut left_of_search = add_r.x - 12.0;
            if total_rows > 0 {
                let ca_lbl = t("全选");
                // 复选框(2+16) + 间距(8) + 文字，留足宽度避免“全选”被裁剪成“全”
                let cw = self.ui.text_w(&ca_lbl, 12.5, 400) + 36.0;
                let ca_r = Rect::new(left_of_search - cw, hdr.y + 5.0, cw, 24.0);
                let vis_total = visible.len();
                let vis_sel = visible.iter().filter(|&&i| self.rows[i].checked).count();
                let all_checked = vis_total > 0 && vis_sel == vis_total;
                let ca_tip = t("勾选当前搜索结果中的全部游戏");
                let id = ui::wid("chk_all");
                let changed = self.ui.checkbox(&theme, id, ca_r, &ca_lbl, all_checked, !self.busy && vis_total > 0);
                if self.ui.hover(ca_r) {
                    self.ui.tip(id, true, &ca_tip);
                }
                if changed && !self.busy {
                    let new_val = !all_checked;
                    for &i in &visible {
                        self.rows[i].checked = new_val;
                    }
                }
                left_of_search = ca_r.x - 10.0;
            }
            // 搜索框
            let sbox = Rect::new(hdr.x + hw + 8.0 + sw + 16.0, hdr.y, (left_of_search - 12.0 - (hdr.x + hw + 8.0 + sw + 16.0)).max(60.0), 34.0);
            // D2D 图层位于原生 EDIT 之上，这里用不透明底色盖住 EDIT，文字与光标由 D2D 自绘，
            // EDIT 仅负责接收键盘输入（WM_COMMAND EN_CHANGE 同步文本）
            self.ui.gfx.fill_round_rect(sbox, 10.0, theme::rgb(248, 250, 252));
            let focused = ui::edit_has_focus(self.edit);
            let border_col = if focused { theme.accent } else { theme.card_border };
            self.ui.gfx.stroke_round_rect(sbox, 10.0, border_col, if focused { 1.5 } else { 1.0 });
            let tr = Rect::new(sbox.x + 10.0, sbox.y, sbox.w - 20.0, sbox.h);
            if self.search_text.is_empty() {
                let ph = t("搜索扫描结果（名称或路径）...");
                self.ui.gfx.draw_text_in(tr, &ph, 12.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
            } else {
                self.ui.gfx.draw_text_in(tr, &self.search_text, 12.5, 400, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
            }
            if focused {
                // 保持重绘以让光标闪烁
                self.ui.request_anim();
                if (now / 530).is_multiple_of(2) {
                    let idx = ui::edit_caret_index(self.edit);
                    let prefix: String = String::from_utf16_lossy(&self.search_text.encode_utf16().take(idx).collect::<Vec<u16>>());
                    let pw = self.ui.text_w(&prefix, 12.5, 400);
                    let cx = (sbox.x + 10.0 + pw).min(sbox.right() - 10.0);
                    let lh = self.ui.line_h(12.5, 400);
                    let cy = sbox.cy() - lh / 2.0;
                    self.ui.gfx.fill_rect(Rect::new(cx, cy, 1.4, lh), theme::TEXT_PRIMARY);
                }
            }
            // 原生 EDIT 缩成 1x1 固定藏在“游戏文件夹”白色输入框的不透明底色下面，仅作为键盘/输入法
            // 输入接收器；不随搜索框布局移动，避免它自身的白色背景/残留光标露出圆角框。
            self.search_rect = sbox;
            ui::position_edit(self.edit, Rect::new(200.0, 150.0, 1.0, 1.0), self.ui.scale);
            if self.ui.hover(sbox) {
                let sid = ui::wid("search_tip");
                let tip = t("输入关键字直接搜索扫描结果（游戏名称或路径），按 Esc 清空；只显示匹配的游戏");
                self.ui.tip(sid, true, &tip);
            }
        }
        y += 34.0 + 8.0;

        // ===== 两个列表 + 底部状态 =====
        let bottom = h - 16.0;
        let st_text = self.status.clone();
        let (_, st_h) = self.ui.wrapped_size(&st_text, 12.0, 400, root_w - 4.0);
        let st_h = st_h.max(17.0);
        let st_y = bottom - st_h;
        let lists_bottom = st_y - 10.0;
        // 已添加游戏标题行高度
        let gh_y = lists_bottom - (34.0 + 8.0) - (self.games_hint_h()) - 14.0;
        let _ = gh_y;
        // 重新按顺序计算：gamesHeader 位于 gamesCard 上方，其高度 34+8+14(上边距)
        let games_header_block = 14.0 + 34.0 + 8.0;
        let avail = (lists_bottom - y - games_header_block).max(60.0);
        let scan_h = (avail * (1.15 / 2.15)).floor().max(30.0);
        let games_y = y + scan_h + games_header_block;

        // --- 扫描结果卡片 ---
        let dy = slide(90, 10.0, &mut self.ui);
        {
            let card = Rect::new(root_x, y, root_w, scan_h + dy);
            let card = Rect::new(card.x, card.y, card.w, scan_h);
            self.ui.card(&theme, card, 18.0);
            let inner = Rect::new(card.x + 8.0, card.y + 8.0, card.w - 16.0, card.h - 12.0);
            let sid = ui::wid("scan_scroll");
            let row_h = 57.0;
            let content_len = visible.len() as f32 * row_h + 4.0;
            let off = self.ui.begin_scroll(sid, inner, content_len, inner.h, false);
            let prev_blocked = self.ui.blocked;
            if !inner.contains(self.ui.mouse.0, self.ui.mouse.1) {
                self.ui.blocked = true;
            }
            if visible.is_empty() {
                let text = if total_rows == 0 {
                    t("选择游戏文件夹后点击“扫描”，扫描到的程序会显示在这里。\n勾选要添加的游戏程序，再点击“添加所选游戏”。")
                } else {
                    tf("没有找到匹配“{0}”的游戏程序。\n可以换个关键词，或清空搜索框查看全部结果。", std::slice::from_ref(&query))
                };
                let maxw = (inner.w - 40.0).max(60.0);
                let (tw, th) = self.ui.wrapped_size(&text, 12.5, 400, maxw);
                let bx = inner.cx() - tw / 2.0;
                let by = inner.cy() - th / 2.0;
                self.ui.gfx.draw_text_in(Rect::new(bx, by, tw + 2.0, th + 2.0), &text, 12.5, 400, theme::TEXT_TERTIARY, HAlign::Center, VAlign::Top, true, false);
            } else {
                for (vi, &ri) in visible.iter().enumerate() {
                    let row_y = inner.y + vi as f32 * row_h - off;
                    let rr = Rect::new(inner.x, row_y, (inner.w - 14.0).max(60.0), 51.0);
                    if rr.bottom() < inner.y - 1.0 || rr.y > inner.bottom() + 1.0 {
                        continue;
                    }
                    self.ui.gfx.fill_round_rect(rr, 10.0, theme.subtle);
                    let row_id = ui::wid(&format!("scan_row_{}", ri));
                    let (hovered, clicked, _p) = self.ui.hit_press(row_id, rr);
                    if clicked && !self.busy {
                        self.rows[ri].checked = !self.rows[ri].checked;
                    }
                    let name = self.rows[ri].name.clone();
                    let exe = self.rows[ri].exe_path.clone();
                    let src = self.rows[ri].source_path.clone();
                    let checked = self.rows[ri].checked;
                    self.ensure_icon(&exe);
                    // 复选框
                    let cb = Rect::new(rr.x + 10.0, rr.cy() - 8.0, 16.0, 16.0);
                    if checked {
                        self.ui.gfx.fill_round_rect(cb, 4.0, theme.accent);
                        self.ui.gfx.draw_glyph(cb, '\u{E73E}', 10.0, theme::WHITE);
                    } else {
                        self.ui.gfx.fill_round_rect(cb, 4.0, theme::WHITE);
                        self.ui.gfx.stroke_round_rect(cb, 4.0, if hovered { theme.accent } else { theme::rgb(148, 163, 184) }, 1.5);
                    }
                    // 图标
                    let icon_r = Rect::new(rr.x + 10.0 + 26.0, rr.cy() - 13.0, 26.0, 26.0);
                    let key = exe.to_lowercase();
                    let mut drew = false;
                    if let Some(Some(bmp)) = self.icon_cache.get(&key) {
                        self.ui.gfx.draw_bitmap(bmp, icon_r, 1.0);
                        drew = true;
                    }
                    if !drew {
                        self.ui.gfx.fill_round_rect(icon_r, 6.5, theme.accent);
                        let initial = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "G".to_string());
                        self.ui.gfx.draw_text_in(icon_r, &initial, 11.0, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
                    }
                    // 文本
                    let tx = icon_r.right() + 8.0;
                    let tw = (rr.right() - 10.0 - 4.0 - tx).max(20.0);
                    let lh13 = self.ui.line_h(13.0, 600);
                    let lh11 = self.ui.line_h(11.0, 400);
                    let th = lh13 + 2.0 + lh11;
                    let ty = rr.cy() - th / 2.0;
                    self.ui.gfx.draw_text_in(Rect::new(tx, ty, tw, lh13 + 1.0), &name, 13.0, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
                    self.ui.gfx.draw_text_in(Rect::new(tx, ty + lh13 + 2.0, tw, lh11 + 1.0), &exe, 11.0, 400, theme::rgb(124, 136, 155), HAlign::Left, VAlign::Center, false, true);
                    // 路径悬停提示
                    let pr = Rect::new(tx, ty + lh13 + 2.0, tw, lh11 + 1.0);
                    if self.ui.hover(pr) {
                        let tip = if src.is_empty() { exe.clone() } else { src.clone() };
                        let tid = ui::wid(&format!("scan_tip_{}", ri));
                        self.ui.tip(tid, true, &tip);
                    }
                }
            }
            self.ui.blocked = prev_blocked;
            self.ui.end_scroll(&theme, sid);
        }
        y += scan_h;
        let _ = dy;

        // --- 已添加的游戏标题 ---
        {
            let hy = y + 14.0;
            let hdr = Rect::new(root_x + 2.0, hy, root_w - 4.0, 34.0);
            let h_lbl = t("已添加的游戏");
            let hw = self.ui.text_w(&h_lbl, 15.0, 700);
            self.ui.gfx.draw_text_in(Rect::new(hdr.x, hdr.y, hw + 2.0, 34.0), &h_lbl, 15.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let sum = tf("{0} 个", &[self.games.len().to_string()]);
            let sw = self.ui.text_w(&sum, 11.5, 600) + 16.0;
            let shh = self.ui.line_h(11.5, 600) + 4.0;
            let badge = Rect::new(hdr.x + hw + 8.0, hdr.cy() - shh / 2.0, sw, shh);
            self.ui.gfx.fill_round_rect(badge, 9.0, theme.accent_soft);
            self.ui.gfx.draw_text_in(badge, &sum, 11.5, 600, theme.accent, HAlign::Center, VAlign::Center, false, false);
            let hint = t("这些游戏启动时触发游戏模式");
            let hw2 = self.ui.text_w(&hint, 12.0, 400);
            self.ui.gfx.draw_text_in(Rect::new(hdr.right() - hw2 - 2.0, hdr.y, hw2 + 2.0, 34.0), &hint, 12.0, 400, theme::TEXT_TERTIARY, HAlign::Right, VAlign::Center, false, true);
        }

        // --- 已添加的游戏卡片 ---
        let games_h = (lists_bottom - games_y).max(30.0);
        {
            let sys_dy = slide(125, 10.0, &mut self.ui);
            let card = Rect::new(root_x, games_y + sys_dy, root_w, games_h);
            self.ui.card(&theme, card, 18.0);
            let inner = Rect::new(card.x + 8.0, card.y + 8.0, card.w - 16.0, card.h - 12.0);
            let sid = ui::wid("games_scroll");
            let row_h = 55.0;
            let content_len = self.games.len() as f32 * row_h + 4.0;
            let off = self.ui.begin_scroll(sid, inner, content_len, inner.h, false);
            if self.games.is_empty() {
                let text = t("还没有添加游戏。先选择游戏文件夹并扫描，勾选要检测的游戏程序后点击“添加所选游戏”。");
                let maxw = (inner.w - 40.0).max(60.0);
                let (tw, th) = self.ui.wrapped_size(&text, 12.5, 400, maxw);
                let bx = inner.cx() - tw / 2.0;
                let by = inner.cy() - th / 2.0;
                self.ui.gfx.draw_text_in(Rect::new(bx, by, tw + 2.0, th + 2.0), &text, 12.5, 400, theme::TEXT_TERTIARY, HAlign::Center, VAlign::Top, true, false);
            } else {
                let mut remove_idx: Option<usize> = None;
                for i in 0..self.games.len() {
                    let row_y = inner.y + i as f32 * row_h - off;
                    let rr = Rect::new(inner.x, row_y, (inner.w - 14.0).max(60.0), 49.0);
                    if rr.bottom() < inner.y - 1.0 || rr.y > inner.bottom() + 1.0 {
                        continue;
                    }
                    self.ui.gfx.fill_round_rect(rr, 10.0, theme.subtle);
                    let name = self.games[i].name.clone();
                    let exe = self.games[i].executable_path.clone();
                    self.ensure_icon(&exe);
                    let icon_r = Rect::new(rr.x + 10.0, rr.cy() - 16.0, 32.0, 32.0);
                    let key = exe.to_lowercase();
                    let mut drew = false;
                    if let Some(Some(bmp)) = self.icon_cache.get(&key) {
                        let dst = Rect::new(icon_r.x + 1.0, icon_r.y + 1.0, 30.0, 30.0);
                        self.ui.gfx.draw_bitmap(bmp, dst, 1.0);
                        drew = true;
                    }
                    if !drew {
                        self.ui.gfx.fill_round_rect(icon_r, 8.0, theme.accent);
                        let initial = if name.is_empty() { "G".to_string() } else { name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "G".to_string()) };
                        self.ui.gfx.draw_text_in(icon_r, &initial, 13.4, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
                    }
                    // 移出按钮
                    let rm_lbl = t("移出列表");
                    let rm_w = (self.ui.text_w(&rm_lbl, 11.5, 600) + 20.0).max(50.0);
                    let rm_r = Rect::new(rr.right() - 10.0 - rm_w, rr.cy() - 14.0, rm_w, 28.0);
                    let tx = icon_r.right() + 10.0;
                    let tw = (rm_r.x - 10.0 - tx).max(20.0);
                    let lh13 = self.ui.line_h(13.0, 600);
                    let lh11 = self.ui.line_h(11.0, 400);
                    let th = lh13 + 2.0 + lh11;
                    let ty = rr.cy() - th / 2.0;
                    self.ui.gfx.draw_text_in(Rect::new(tx, ty, tw, lh13 + 1.0), &name, 13.0, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
                    self.ui.gfx.draw_text_in(Rect::new(tx, ty + lh13 + 2.0, tw, lh11 + 1.0), &exe, 11.0, 400, theme::rgb(124, 136, 155), HAlign::Left, VAlign::Center, false, true);
                    let pr = Rect::new(tx, ty + lh13 + 2.0, tw, lh11 + 1.0);
                    if self.ui.hover(pr) && !exe.is_empty() {
                        let tip = exe.clone();
                        let tid = ui::wid(&format!("game_tip_{}", i));
                        self.ui.tip(tid, true, &tip);
                    }
                    let tip_rm = t("从已添加的游戏里移出（不会删除游戏文件）");
                    if self.ui.button_ex(&theme, ui::wid(&format!("btn_rm_game_{}", i)), rm_r, &rm_lbl, 11.5, BtnKind::SmallClose, ui::BtnIcon::None, !self.busy, Some(&tip_rm)) {
                        remove_idx = Some(i);
                    }
                }
                if let Some(i) = remove_idx {
                    self.remove_game(i);
                }
            }
            self.ui.end_scroll(&theme, sid);
        }

        // --- 底部状态 ---
        {
            let cur_status = self.status.clone();
            self.ui.gfx.draw_text_in(Rect::new(root_x + 2.0, st_y, root_w - 4.0, st_h + 1.0), &cur_status, 12.0, 400, theme::rgb(100, 116, 139), HAlign::Left, VAlign::Top, true, false);
        }
        let _ = self.games_hint_h();

        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(hwnd, animating, self.ui.fast_anim_active(), &mut self.anim_on);
    }

    fn games_hint_h(&self) -> f32 {
        0.0
    }
}

fn render(hwnd: HWND) {
    let close = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return false,
        };
        let Some(st) = b.as_mut() else { return false };
        st.frame();
        st.request_close
    });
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
            let w = STATE.with(|s| s.borrow().as_ref().map(|st| st.ui.width).unwrap_or(880.0));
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
                    if st.search_rect.contains(st.ui.mouse.0, st.ui.mouse.1) {
                        w32::SetFocus(st.edit);
                    } else if w32::GetFocus() == st.edit {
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
        w32::WM_COMMAND => {
            let notif = ((wp.0 >> 16) & 0xFFFF) as u32;
            let id = wp.0 & 0xFFFF;
            // 搜索框每次输入变化（EN_CHANGE）立即同步并重绘，列表实时过滤
            if notif == 0x0300 && id == EDIT_SEARCH_ID {
                with_state(|st| {
                    let live = ui::get_edit_text(st.edit);
                    if live != st.search_text {
                        st.search_text = live;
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
                    st.search_text.clear();
                    ui::set_edit_text(st.edit, "");
                    shell::invalidate(hwnd);
                }
            });
            LRESULT(0)
        }
        w32::WM_KEYDOWN => {
            let vk = wp.0 as u32;
            let ctrl = unsafe { (w32::GetKeyState(w32::VK_CONTROL) as u16 & 0x8000) != 0 };
            if ctrl && vk == 'F' as u32 {
                with_state(|st| {
                    ui::focus_edit(st.edit);
                    unsafe {
                        w32::SendMessageW(st.edit, w32::EM_SETSEL, WPARAM(0), LPARAM(-1));
                    }
                });
            }
            LRESULT(0)
        }
        w32::WM_TIMER => {
            let id = wp.0;
            if id == shell::TIMER_ANIM {
                shell::anim_invalidate(hwnd);
            }
            LRESULT(0)
        }
        w32::WM_APP_JOB_DONE => {
            let job = wp.0 as u32;
            if job == JOB_SCAN {
                with_state(|st| st.on_scan_done());
                shell::invalidate(hwnd);
            }
            LRESULT(0)
        }
        x if x == shell::WM_APP_REFRESH => {
            with_state(|st| {
                let s = mainwin::settings_clone();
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
            shell::drop_jobs_for_window(hwnd);
            STATE.with(|s| {
                *s.borrow_mut() = None;
            });
            mainwin::set_game_hwnd(HWND(std::ptr::null_mut()));
            shell::invalidate(mainwin::hwnd());
            LRESULT(0)
        }
        _ => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
    }
}