// 主窗口自绘界面与交互实现（由 mainwin.rs 拆分出的子模块）
use super::*;
use super::commands::ItemAct;
use super::commands::tabs_tabw;

impl MainState {
    /// 绘制一帧，返回需要延迟执行（避免重入 RefCell 借用）的命令
    pub(super) fn frame(&mut self) -> Vec<Cmd> {
        let mut cmds: Vec<Cmd> = Vec::new();
        let now = ui::now_ms();
        let live_search = ui::get_edit_text(self.search_edit);
        if live_search != self.search_query {
            self.search_query = live_search;
            self.drag_item = None;
            self.drag_active = false;
        }
        self.ui.begin_frame(None);
        self.ui.blocked = self.dialog_open;
        self.drag_ws_target = None;
        if !self.settings.workspace_mode {
            self.ws_drag_idx = None;
            self.ws_drag_moved = false;
        }
        let theme = self.theme.clone();
        let hwnd = self.hwnd;
        let w = self.ui.width;
        let h = self.ui.height;
        let maximized = unsafe { w32::IsZoomed(hwnd) != 0 };

        // 背景 + 主题光晕
        shell::draw_window_background(&mut self.ui, &theme);
        shell::draw_glow(&mut self.ui, &theme, w - 70.0, 30.0, 250.0, theme.glow1);
        shell::draw_glow(&mut self.ui, &theme, 20.0, h, 210.0, theme.glow2);

        let reduce = self.ui.reduce_motion;
        let (es, eo) = ui::entrance_scale_alpha(now, self.t0, reduce, &mut self.ui.animating);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);

        // 标题栏
        let title = self.app_title();
        let cap = shell::caption(&mut self.ui, hwnd, &title, true, maximized, theme::TEXT_SECONDARY);
        match cap {
            CapCmd::Close => cmds.push(Cmd::CloseWindow),
            CapCmd::Minimize => cmds.push(Cmd::Minimize),
            CapCmd::Maximize => cmds.push(Cmd::MaximizeToggle),
            CapCmd::None => {}
        }

        let root_x = 26.0;
        let root_w = (w - 52.0).max(100.0);
        let mut y = shell::CAPTION_H + 22.0;
        let bottom_limit = h - 16.0;

        // ===== 主窗口不使用入场位移动画 =====
        let slide = |delay: u64, offset: f32, ui: &mut Ui| -> f32 {
            let _ = (delay, offset, ui);
            0.0
        };

        // ===== 顶部标题栏 =====
        let header_h = 54.0;
        let logo = Rect::new(root_x, y, 48.0, 48.0);
        if let Some(bmp) = &self.logo_bmp {
            // 图标 PNG 仅保留少量透明留白，略微外扩让主体视觉尺寸与其他元素对齐
            let dst = Rect::new(logo.x - 1.5, logo.y - 1.5, 51.0, 51.0);
            self.ui.gfx.draw_bitmap(bmp, dst, 1.0);
        } else {
            self.ui.gfx.fill_linear_gradient(logo, 15.0, (logo.x, logo.y), (logo.right(), logo.bottom()), &[(0.0, theme.accent), (1.0, theme.logo_grad_end)]);
            self.ui.gfx.draw_glyph(logo, '\u{E7E8}', 22.0, theme::WHITE);
        }
        let tx = root_x + 48.0 + 14.0;
        let right_y = y + (header_h - 38.0) / 2.0;
        // 右侧按钮：齿轮 38×38、添加应用、软件介绍
        let set_r = Rect::new(root_x + root_w - 38.0, right_y, 38.0, 38.0);
        let add_label = t("＋ 添加应用");
        let add_w = self.ui.text_w(&add_label, 13.5, 600) + 36.0;
        let add_r = Rect::new(set_r.x - 8.0 - add_w, right_y, add_w, 38.0);
        let about_label = t("软件介绍");
        let about_w = self.ui.text_w(&about_label, 13.0, 600) + 32.0;
        let about_r = Rect::new(add_r.x - 8.0 - about_w, right_y, about_w, 38.0);
        let tx_max = about_r.x - 14.0;
        let title_str = t("应用一键开关");
        self.ui.gfx.draw_text_in(Rect::new(tx, y + 1.0, (tx_max - tx).max(10.0), 32.0), &title_str, 24.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
        let subtitle = t("把常用软件放在一起，一键全部打开或关闭");
        self.ui.gfx.draw_text_in(Rect::new(tx, y + 33.0, (tx_max - tx).max(10.0), 19.0), &subtitle, 12.5, 400, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, true);
        {
            let tip_add = t("添加 .exe 程序或 .lnk 快捷方式（Ctrl+O）");
            let tip_about = t("了解应用一键开关的主要功能和使用方法");
            let tip_set = t("设置");
            let about_clicked = self.ui.button(&theme, ui::wid("btn_about_header"), about_r, &about_label, BtnKind::Secondary, BtnIcon::None, true, Some(&tip_about));
            let add_clicked = self.ui.button(&theme, ui::wid("btn_add_header"), add_r, &add_label, BtnKind::PrimarySmall, BtnIcon::None, !self.busy, Some(&tip_add));
            let set_clicked = self.ui.button(&theme, ui::wid("btn_settings"), set_r, "", BtnKind::Secondary, BtnIcon::Glyph('\u{E713}'), !self.busy, Some(&tip_set));
            if about_clicked {
                cmds.push(Cmd::ShowAbout);
            }
            if add_clicked {
                cmds.push(Cmd::AddApps);
            }
            if set_clicked {
                cmds.push(Cmd::ShowSettings);
            }
        }
        y += header_h;

        // ===== 批量操作 + 实时概览（数字平滑变化） =====
        let dy = slide(30, 10.0, &mut self.ui);
        y += 18.0 + dy;
        let action_h = 84.0;
        let action_rect = Rect::new(root_x, y, root_w, action_h);
        self.ui.card(&theme, action_rect, 22.0);
        {
            let ix = action_rect.x + 16.0;
            let iy = action_rect.y + 16.0;
            let open_r = Rect::new(ix, iy, 182.0, 52.0);
            let close_r = Rect::new(ix + 182.0 + 10.0, iy, 182.0, 52.0);
            let tip_open = t("启动列表里所有尚未运行的应用");
            let tip_close = t("关闭列表里所有正在运行的应用");
            let lbl_open = t("一键打开全部");
            let lbl_close = t("一键关闭全部");
            let btn_open = self.ui.button(&theme, ui::wid("btn_open_all"), open_r, &lbl_open, BtnKind::Primary, BtnIcon::Play, !self.busy, Some(&tip_open));
            let btn_close = self.ui.button(&theme, ui::wid("btn_close_all"), close_r, &lbl_close, BtnKind::Danger, BtnIcon::Stop, !self.busy, Some(&tip_close));
            if btn_open {
                cmds.push(Cmd::OpenAll);
            }
            if btn_close {
                cmds.push(Cmd::CloseAll);
            }
            let total = self.items.len();
            let running = self.items.iter().filter(|i| i.is_running).count();
            // number-flow 风格：数值变化时平滑过渡，而不是瞬间跳变
            let anim_total = self.ui.anim_to_always(ui::wid("metric_total"), total as f32, 0.11);
            let anim_run = self.ui.anim_to_always(ui::wid("metric_running"), running as f32, 0.11);
            let live = self.ui.anim_to_always(ui::wid("metric_live"), if running > 0 { 1.0 } else { 0.0 }, 0.14);
            let live_ease = live * live * (3.0 - 2.0 * live);
            let stats_w = 236.0;
            let stats_r = Rect::new(action_rect.right() - 16.0 - stats_w, action_rect.y + 12.0, stats_w, action_h - 24.0);
            self.ui.gfx.fill_round_rect(stats_r, 14.0, theme.subtle);
            self.ui.gfx.stroke_round_rect(stats_r, 14.0, theme.subtle_border, 1.0);
            // 左列：应用总数
            let col1 = stats_r.x + 16.0;
            let lbl_total = t("应用总数");
            self.ui.gfx.draw_text_in(Rect::new(col1, stats_r.y + 7.0, 86.0, 16.0), &lbl_total, 11.5, 500, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, true);
            let total_str = format!("{}", anim_total.round() as i32);
            self.ui.gfx.draw_text_in(Rect::new(col1, stats_r.y + 22.0, 86.0, 29.0), &total_str, 24.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            // 分隔线
            self.ui.gfx.fill_rect(Rect::new(stats_r.x + 104.0, stats_r.y + 11.0, 1.0, stats_r.h - 22.0), theme.subtle_border);
            // 右列：运行中 + 有心跳感的运行状态线
            let col2 = stats_r.x + 118.0;
            let run_green = theme::rgb(22, 163, 74);
            let run_gray = theme::rgb(148, 163, 184);
            let run_col = theme::blend(run_green, run_gray, live_ease);
            self.ui.gfx.fill_circle(col2 + 4.0, stats_r.y + 15.0, 3.0, run_col);
            let lbl_run = t("运行中");
            self.ui.gfx.draw_text_in(Rect::new(col2 + 12.0, stats_r.y + 7.0, 90.0, 16.0), &lbl_run, 11.5, 500, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, true);
            let run_str = format!("{}", anim_run.round() as i32);
            self.ui.gfx.draw_text_in(Rect::new(col2, stats_r.y + 22.0, 100.0, 29.0), &run_str, 24.0, 700, run_col, HAlign::Left, VAlign::Center, false, false);
            // 底部状态线：有应用运行时为缓慢流动的心电图波形，
            // 波形在中间段起伏更明显、两端收敛，始终限制在数字下方的小范围内，不干扰数字；
            // 没有应用运行时振幅平滑收为 0，同一根线渐变为灰色直线（描边粗细全程保持一致）。
            let wave_cy = stats_r.y + 54.3;
            let wave_x = col2;
            let reduce = self.ui.reduce_motion;
            // 只要主窗口可见且未最小化，即使焦点在别的窗口上心电图也持续播放；
            // 只有隐藏到托盘或最小化时由 WM_SHOWWINDOW / ticker 停止。
            let visible = unsafe { w32::IsWindowVisible(self.hwnd) != 0 && w32::IsIconic(self.hwnd) == 0 };
            let ecg_animate = !reduce && visible && (running > 0 || live > 0.002);
            // 心电图交给独立的小交换链图层绘制，这里只同步位置/颜色/是否播放，
            // 不再因为心电跳动而把整个主界面按屏幕刷新率反复重绘。
            let ecg_rect = Rect::new(wave_x - 4.0, wave_cy - 13.0, 108.0, 26.0);
            self.ui.gfx.ecg_configure(ecg_rect, live_ease, run_col, visible, ecg_animate);
            ECG_ACTIVE.store(ecg_animate, std::sync::atomic::Ordering::Relaxed);
        }
        y += action_h + 14.0 - dy;

        // ===== 分组栏 =====
        if self.settings.workspace_mode {
            let bar = Rect::new(root_x, y, root_w, 50.0);
            self.ui.card(&theme, bar, 16.0);
            let iy = bar.y + 9.0;
            let label = t("分组");
            let lw = self.ui.text_w(&label, 12.5, 600);
            let lx = bar.x + 12.0 + 2.0;
            self.ui.gfx.draw_text_in(Rect::new(lx, iy, lw + 2.0, 30.0), &label, 12.5, 600, theme::TEXT_SECONDARY, HAlign::Left, VAlign::Center, false, false);
            // 右侧操作按钮
            let lbl_new = t("＋ 新建");
            let lbl_ren = t("重命名");
            let lbl_del = t("删除");
            let nw = self.ui.text_w(&lbl_new, 11.5, 600) + 20.0;
            let rw = self.ui.text_w(&lbl_ren, 11.5, 600) + 20.0;
            let dw = self.ui.text_w(&lbl_del, 11.5, 600) + 20.0;
            let right_pad = bar.right() - 10.0;
            let del_r = Rect::new(right_pad - dw, iy, dw, 30.0);
            let ren_r = Rect::new(del_r.x - 6.0 - rw, iy, rw, 30.0);
            let new_r = Rect::new(ren_r.x - 6.0 - nw, iy, nw, 30.0);
            let tip_new = t("新建一个分组并切换过去");
            let tip_ren = t("给当前分组改名");
            let tip_del = t("删除当前分组（只删除列表，不会关闭或删除其中的软件）");
            // 用自绘按钮保持 11.5 号字体高度 30
            let draw_small_btn = |ui: &mut Ui, id: u64, r: Rect, label: &str, danger: bool, enabled: bool, tip: &str| -> bool {
                let hovered = enabled && ui.hover(r);
                if hovered {
                    ui.hover_id = Some(id);
                    ui.cursor = CursorKind::Hand;
                }
                if hovered && ui.press_fresh && ui.lbutton_down && ui.press_target.is_none() {
                    ui.press_target = Some(id);
                }
                let pressed = ui.press_target == Some(id) && ui.lbutton_down && hovered;
                let clicked = hovered && ui.release_pending && ui.press_target == Some(id);
                let s = ui.anim_to(id, if pressed && hovered { 0.96 } else if hovered { 1.03 } else { 1.0 }, 0.045);
                ui.gfx.push_scale_about(r.cx(), r.cy(), s);
                let op_target = if !enabled { 0.5 } else if pressed { 0.78 } else if hovered { 0.9 } else { 1.0 };
                let op = ui.anim_to(id ^ 0x9E37_79B9_7F4A_7C15, op_target, 0.055);
                let (bg, fg, bd) = if danger {
                    (theme::rgb(255, 241, 243), theme::rgb(220, 38, 38), theme::rgb(250, 205, 211))
                } else {
                    (theme::WHITE, theme::TEXT_PRIMARY, theme::rgb(217, 225, 236))
                };
                let bg = if op < 1.0 { theme::blend(bg, theme::WHITE, op) } else { bg };
                let fg = if op < 1.0 { theme::blend(fg, theme::WHITE, op) } else { fg };
                let bd = if op < 1.0 { theme::blend(bd, theme::WHITE, op) } else { bd };
                ui.gfx.fill_round_rect(r, 12.0, bg);
                ui.gfx.stroke_round_rect(r, 12.0, bd, 1.0);
                ui.gfx.draw_text_in(r, label, 11.5, 600, fg, HAlign::Center, VAlign::Center, false, false);
                ui.gfx.pop_transform();
                if hovered {
                    ui.tip(id, true, tip);
                }
                clicked
            };
            let mut ws_click: Option<usize> = None;
            {
                let tabs_x = lx + lw + 10.0;
                let tabs_w = (new_r.x - 8.0 - tabs_x).max(10.0);
                let tabs_area = Rect::new(tabs_x, iy - 1.0, tabs_w, 32.0);
                // 标签栏内部拖动排序：移动超过阈值后进入拖动状态
                if self.ws_drag_idx.is_some() && self.ui.lbutton_down && !self.ws_drag_moved
                    && (self.ui.mouse.0 - self.ws_drag_origin_x).abs() >= 8.0 {
                        self.ws_drag_moved = true;
                    }
                let tab_drag_active = self.ws_drag_moved && self.ws_drag_idx.is_some();
                let mut total_w = 0.0f32;
                let mut widths: Vec<f32> = Vec::new();
                for ws in &self.workspaces {
                    let tw = self.ui.text_w(&ws.name, 12.0, 600) + 26.0;
                    widths.push(tw);
                    total_w += tw + 6.0;
                }
                let sid = ui::wid("ws_scroll");
                let off = self.ui.begin_scroll(sid, tabs_area, total_w, tabs_tabw(tabs_w), true);
                let mut x = tabs_x - off;
                let mut tab_rects: Vec<Rect> = Vec::with_capacity(self.workspaces.len());
                let mut start_ws_drag: Option<(usize, f32)> = None;
                let mut drop_target: Option<usize> = None;
                let mut drop_hint: Option<String> = None;
                let dragging_app = self.drag_item.is_some() && self.drag_active;
                for (i, ws) in self.workspaces.iter().enumerate() {
                    let tw = widths[i];
                    let r = Rect::new(x, tabs_area.y, tw, 32.0);
                    tab_rects.push(r);
                    if r.right() > tabs_x - 2.0 && r.x < tabs_x + tabs_w + 2.0 {
                        let selected = self.active_ws == Some(i);
                        let hovered_tab = self.ui.hover(r);
                        if hovered_tab && start_ws_drag.is_none() && self.ws_drag_idx.is_none() && self.drag_item.is_none() && !self.busy && self.ui.press_fresh && self.ui.lbutton_down && self.ui.press_target.is_none() {
                            start_ws_drag = Some((i, self.ui.mouse.0));
                        }
                        let tip = tf("切换到分组“{0}”（{1} 个应用）", &[ws.name.clone(), ws.apps.len().to_string()]);
                        let tip_opt = if dragging_app || tab_drag_active { None } else { Some(tip.as_str()) };
                        if self.ui.tab_button(&theme, ui::wid(&format!("ws_tab_{}", i)), r, &ws.name, selected, !self.busy, tip_opt)
                            && !tab_drag_active {
                                ws_click = Some(i);
                            }
                        if dragging_app && hovered_tab {
                            self.ui.cursor = CursorKind::SizeAll;
                            if self.active_ws != Some(i) {
                                self.ui.gfx.stroke_round_rect(r, 10.0, theme.accent, 1.8);
                                drop_target = Some(i);
                                drop_hint = Some(ws.name.clone());
                            }
                        }
                        if tab_drag_active && self.ws_drag_idx == Some(i) {
                            self.ui.cursor = CursorKind::SizeAll;
                            self.ui.gfx.stroke_round_rect(r, 10.0, theme.accent, 1.8);
                        }
                    }
                    x += tw + 6.0;
                }
                // 开始拖动分组标签
                if let Some((idx, ox)) = start_ws_drag {
                    if self.ws_drag_idx.is_none() {
                        self.ws_drag_idx = Some(idx);
                        self.ws_drag_origin_x = ox;
                        self.ws_drag_moved = false;
                    }
                }
                // 按鼠标位置重排分组顺序
                if self.ui.lbutton_down && self.ws_drag_idx.is_some() && self.ws_drag_moved && self.workspaces.len() > 1 && !tab_rects.is_empty() {
                    let di = self.ws_drag_idx.unwrap_or(0);
                    let mx = self.ui.mouse.0;
                    let mut target = 0usize;
                    let mut best = f32::INFINITY;
                    for (k, tr) in tab_rects.iter().enumerate() {
                        let d = (tr.cx() - mx).abs();
                        if d < best {
                            best = d;
                            target = k;
                        }
                    }
                    target = target.min(self.workspaces.len() - 1);
                    if target != di && di < self.workspaces.len() {
                        let active_id = self.settings.active_workspace_id.clone();
                        let moved = self.workspaces.remove(di);
                        self.workspaces.insert(target, moved);
                        if let Some(ai) = self.workspaces.iter().position(|w| w.id == active_id) {
                            self.active_ws = Some(ai);
                        }
                        self.ws_drag_idx = Some(target);
                    }
                }
                self.drag_ws_target = drop_target;
                self.ui.end_scroll(&theme, sid);
                // 应用拖动到分组标签上方时的提示气泡
                if let Some(name) = drop_hint {
                    let hint = tf("松开放入分组“{0}”", &[name]);
                    let hw_ = self.ui.text_w(&hint, 11.5, 600) + 22.0;
                    let hx = (self.ui.mouse.0 + 14.0).min((self.ui.width - hw_ - 4.0).max(4.0)).max(4.0);
                    let hy = (self.ui.mouse.1 + 18.0).min((self.ui.height - 30.0).max(4.0)).max(4.0);
                    let hr = Rect::new(hx, hy, hw_, 26.0);
                    self.ui.gfx.fill_round_rect(hr, 13.0, theme.accent);
                    self.ui.gfx.draw_text_in(hr, &hint, 11.5, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
                }
                // 松开后结束分组标签拖动
                if !self.ui.lbutton_down && self.ws_drag_idx.is_some() {
                    let moved = self.ws_drag_moved;
                    self.ws_drag_idx = None;
                    self.ws_drag_moved = false;
                    if moved {
                        ws_click = None;
                        self.save_settings();
                        self.show_toast(&t("已调整分组顺序"), false);
                    }
                }
            }
            if draw_small_btn(&mut self.ui, ui::wid("ws_new"), new_r, &lbl_new, false, !self.busy, &tip_new) {
                cmds.push(Cmd::NewWorkspace);
            }
            if draw_small_btn(&mut self.ui, ui::wid("ws_ren"), ren_r, &lbl_ren, false, !self.busy && self.active_ws.is_some(), &tip_ren) {
                cmds.push(Cmd::RenameWorkspace);
            }
            if draw_small_btn(&mut self.ui, ui::wid("ws_del"), del_r, &lbl_del, true, !self.busy && self.workspaces.len() > 1, &tip_del) {
                cmds.push(Cmd::DeleteWorkspace);
            }
            if let Some(i) = ws_click {
                cmds.push(Cmd::SwitchWorkspace(i));
            }
            y += 50.0 + 12.0;
        }

        // ===== 列表标题 =====
        let dy2 = slide(65, 9.0, &mut self.ui);
        y += 3.0 + dy2;
        let section = Rect::new(root_x + 2.0, y, root_w - 4.0, 30.0);
        {
            let h_lbl = t("我的应用");
            let hw = self.ui.text_w(&h_lbl, 17.0, 700);
            self.ui.gfx.draw_text_in(Rect::new(section.x, section.y, hw + 2.0, 30.0), &h_lbl, 17.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, false);
            let count_s = format!("{}", self.ui.anim_to(ui::wid("metric_total"), self.items.len() as f32, 0.11).round() as i32);
            let cw = self.ui.text_w(&count_s, 11.5, 600) + 16.0;
            let ch = self.ui.line_h(11.5, 600) + 4.0;
            let badge = Rect::new(section.x + hw + 8.0, section.cy() - ch / 2.0, cw, ch);
            self.ui.gfx.fill_round_rect(badge, 9.0, theme.accent_soft);
            self.ui.gfx.draw_text_in(badge, &count_s, 11.5, 600, theme.accent, HAlign::Center, VAlign::Center, false, false);
            // 右侧开关组
            let mut rx = section.right() + 8.0;
            let g_lbl = t("管理游戏");
            let gw = self.ui.text_w(&g_lbl, 12.0, 600) + 20.0;
            rx -= gw;
            let game_btn = Rect::new(rx, section.cy() - 15.0, gw, 30.0);
            let gm_lbl = t("游戏模式");
            let gmw = self.ui.text_w(&gm_lbl, 12.5, 600) + 68.0;
            rx -= 10.0 + gmw;
            let gm_rect = Rect::new(rx, section.cy() - 17.0, gmw, 34.0);
            let wm_lbl = t("分组模式");
            let wmw = self.ui.text_w(&wm_lbl, 12.5, 600) + 68.0;
            rx -= 2.0 + wmw;
            let wm_rect = Rect::new(rx, section.cy() - 17.0, wmw, 34.0);
            let tip_wm = t("开启后可以把软件分成多个“分组”（例如办公、游戏、影音），点上方分组标签即可切换；一键打开、一键关闭和每个应用里的“启动/关闭”只作用于当前分组。关闭后恢复成只有一份应用列表");
            let tip_gm = t("开启后，先点右边“管理游戏”添加要检测的游戏；约每 1.5 秒检测一次，任一已添加游戏启动时自动关闭当前列表里正在运行的应用（不弹强制关闭确认），所有已添加游戏全部退出后再重新打开这批应用。原本没运行的应用不会被打开，恢复时遵循各应用的“隐藏启动”设置；关闭本开关会立即重新打开之前被它关闭的应用");
            let tip_play = t("打开“管理游戏”窗口：选择游戏文件夹、扫描并勾选要检测的游戏");
            if let Some(v) = self.ui.switch(&theme, ui::wid("sw_ws_mode"), wm_rect, &wm_lbl, self.settings.workspace_mode, SwitchKind::Main, !self.busy, Some(&tip_wm)) {
                cmds.push(Cmd::ToggleWorkspaceMode(v));
            }
            if let Some(v) = self.ui.switch(&theme, ui::wid("sw_game_mode"), gm_rect, &gm_lbl, self.settings.game_mode, SwitchKind::Main, !self.busy, Some(&tip_gm)) {
                cmds.push(Cmd::ToggleGameMode(v));
            }
            // “管理游戏”按钮（12 号字）
            let hovered = !self.busy && self.ui.hover(game_btn);
            if hovered {
                self.ui.hover_id = Some(ui::wid("btn_game_list"));
                self.ui.cursor = CursorKind::Hand;
            }
            let gid = ui::wid("btn_game_list");
            if hovered && self.ui.press_fresh && self.ui.lbutton_down && self.ui.press_target.is_none() {
                self.ui.press_target = Some(gid);
            }
            let gclick = hovered && self.ui.release_pending && self.ui.press_target == Some(gid);
            self.ui.gfx.fill_round_rect(game_btn, 12.0, theme::WHITE);
            self.ui.gfx.stroke_round_rect(game_btn, 12.0, theme::rgb(217, 225, 236), 1.0);
            self.ui.gfx.draw_text_in(game_btn, &g_lbl, 12.0, 600, theme::TEXT_PRIMARY, HAlign::Center, VAlign::Center, false, false);
            if hovered {
                self.ui.tip(gid, true, &tip_play);
            }
            if gclick {
                cmds.push(Cmd::ShowGame);
            }
        }
        y += 30.0 + 11.0 - dy2;

        // ===== 搜索与筛选栏（cmdk 风格搜索框 + 带计数的筛选胶囊） =====
        if !self.items.is_empty() {
            let bar_h = 38.0;
            let bar_r = Rect::new(section.x, y, section.w, bar_h);
            let total_cnt = self.items.len();
            let run_cnt = self.items.iter().filter(|i| i.is_running).count();
            let stop_cnt = total_cnt.saturating_sub(run_cnt);
            let filter_defs: [(RunFilter, String); 3] = [
                (RunFilter::All, format!("{}  {}", t("全部"), total_cnt)),
                (RunFilter::Running, format!("{}  {}", t("运行中"), run_cnt)),
                (RunFilter::Stopped, format!("{}  {}", t("未运行"), stop_cnt)),
            ];
            let fw: Vec<f32> = filter_defs.iter().map(|(_, s)| self.ui.text_w(s, 12.0, 600) + 26.0).collect();
            let total_fw: f32 = fw.iter().sum::<f32>() + 6.0 * (filter_defs.len() as f32 - 1.0);
            let filter_x = bar_r.right() - total_fw;
            let avail = (filter_x - 10.0 - bar_r.x).max(140.0);
            let search_w = avail.min(360.0);
            let sbox = Rect::new(bar_r.x, bar_r.y, search_w, bar_h);
            self.search_rect = sbox;
            // 与游戏窗口一致：不透明底色由 D2D 自绘，原生 EDIT 缩成 1×1 仅负责接收键盘与输入法
            self.ui.gfx.fill_round_rect(sbox, 12.0, theme::rgb(248, 250, 252));
            let focused = ui::edit_has_focus(self.search_edit);
            let border_col = if focused { theme.accent } else { theme.card_border };
            self.ui.gfx.stroke_round_rect(sbox, 12.0, border_col, if focused { 1.5 } else { 1.0 });
            // 放大镜图标
            self.ui.gfx.draw_glyph(Rect::new(sbox.x + 11.0, sbox.y, 18.0, bar_h), '\u{E721}', 12.5, if focused { theme.accent } else { theme::rgb(148, 163, 184) });
            let has_query = !self.search_query.is_empty();
            let tr = Rect::new(sbox.x + 33.0, sbox.y, (sbox.w - 33.0 - 48.0).max(20.0), bar_h);
            if !has_query {
                let ph = t("搜索应用（名称或路径）...");
                self.ui.gfx.draw_text_in(tr, &ph, 12.5, 400, theme::TEXT_TERTIARY, HAlign::Left, VAlign::Center, false, true);
            } else {
                self.ui.gfx.draw_text_in(tr, &self.search_query, 12.5, 400, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
            }
            if focused {
                self.ui.animating = true;
                if (now / 530).is_multiple_of(2) {
                    let idx = ui::edit_caret_index(self.search_edit);
                    let prefix: String = String::from_utf16_lossy(&self.search_query.encode_utf16().take(idx).collect::<Vec<u16>>());
                    let pw = self.ui.text_w(&prefix, 12.5, 400);
                    let cx = (sbox.x + 33.0 + pw).min(tr.right() - 1.0);
                    let lh = self.ui.line_h(12.5, 400);
                    let cy = sbox.cy() - lh / 2.0;
                    self.ui.gfx.fill_rect(Rect::new(cx, cy, 1.4, lh), theme::TEXT_PRIMARY);
                }
            }
            // 右侧快捷键帽 / 清空按钮
            if !has_query {
                let key_r = Rect::new(sbox.right() - 52.0, sbox.cy() - 10.0, 44.0, 20.0);
                self.ui.gfx.fill_round_rect(key_r, 6.0, theme::rgb(238, 242, 247));
                self.ui.gfx.stroke_round_rect(key_r, 6.0, theme::rgb(226, 232, 240), 1.0);
                self.ui.gfx.draw_text_in(key_r, "Ctrl F", 10.0, 600, theme::rgb(100, 116, 139), HAlign::Center, VAlign::Center, false, false);
            } else {
                let clear_id = ui::wid("btn_search_clear");
                let clear_r = Rect::new(sbox.right() - 32.0, sbox.cy() - 13.0, 24.0, 26.0);
                let ch = self.ui.hover(clear_r);
                if ch {
                    self.ui.hover_id = Some(clear_id);
                    self.ui.cursor = CursorKind::Hand;
                    self.ui.gfx.fill_round_rect(clear_r, 8.0, theme::rgb(238, 242, 247));
                }
                self.ui.gfx.draw_text_in(clear_r, "×", 15.0, 600, if ch { theme::TEXT_PRIMARY } else { theme::TEXT_TERTIARY }, HAlign::Center, VAlign::Center, false, false);
                if ch && self.ui.release_pending {
                    self.search_query.clear();
                    ui::set_edit_text(self.search_edit, "");
                    self.drag_item = None;
                    self.drag_active = false;
                    self.ui.scroll_to_top(ui::wid("list_scroll"));
                    shell::invalidate(hwnd);
                }
            }
            ui::position_edit(self.search_edit, Rect::new(sbox.x + 10.0, sbox.y + 9.0, 1.0, 1.0), self.ui.scale);
            if self.ui.hover(sbox) {
                let sid = ui::wid("main_search_tip");
                let tip = t("输入关键字搜索应用名称或路径，按 Esc 清空；按 Ctrl+F 可快速聚焦搜索框");
                self.ui.tip(sid, true, &tip);
            }
            let mut fx = filter_x;
            let filter_tip = t("按运行状态筛选列表");
            for (idx, (rf, label)) in filter_defs.iter().enumerate() {
                let r = Rect::new(fx, bar_r.y + 1.0, fw[idx], 36.0);
                let sid = ui::wid(&format!("main_filter_{}", idx));
                let selected = self.run_filter == *rf;
                let tip_opt = if selected { None } else { Some(filter_tip.as_str()) };
                if self.ui.tab_button(&theme, sid, r, label, selected, true, tip_opt)
                    && self.run_filter != *rf {
                        self.run_filter = *rf;
                        self.drag_item = None;
                        self.drag_active = false;
                        self.ui.scroll_to_top(ui::wid("list_scroll"));
                    }
                fx += fw[idx] + 6.0;
            }
            y += bar_h + 10.0;
        } else {
            self.search_rect = Rect::new(0.0, 0.0, 0.0, 0.0);
        }

        // ===== 内容区 =====
        let query_lower = self.search_query.trim().to_lowercase();
        let filtering = !query_lower.is_empty() || self.run_filter != RunFilter::All;
        let visible_idxs: Vec<usize> = if self.items.is_empty() {
            Vec::new()
        } else {
            self.items
                .iter()
                .enumerate()
                .filter(|(_, it)| {
                    let status_ok = match self.run_filter {
                        RunFilter::All => true,
                        RunFilter::Running => it.is_running,
                        RunFilter::Stopped => !it.is_running,
                    };
                    if !status_ok {
                        return false;
                    }
                    if query_lower.is_empty() {
                        true
                    } else {
                        it.entry.name.to_lowercase().contains(&query_lower)
                            || it.entry.executable_path.to_lowercase().contains(&query_lower)
                    }
                })
                .map(|(i, _)| i)
                .collect()
        };
        let footer_h = 32.0;
        let footer_y = bottom_limit - footer_h;
        let content = Rect::new(root_x, y, root_w, (footer_y - 10.0 - y).max(20.0));
        let dy3 = slide(95, 10.0, &mut self.ui);

        if self.items.is_empty() {
            let panel = Rect::new(content.x, content.y, content.w - 4.0, content.h);
            self.ui.card(&theme, panel, 22.0);
            let (et, es) = self.empty_labels();
            let _tw = self.ui.text_w(&et, 17.0, 600);
            let th = self.ui.line_h(17.0, 600);
            let sub_max = (panel.w - 80.0).max(60.0);
            let (sw, sh) = self.ui.wrapped_size(&es, 12.5, 400, sub_max);
            let total = 66.0 + 16.0 + th + 7.0 + sh + 20.0 + 40.0 + 12.0 + 18.0;
            let cx = panel.cx();
            let top = panel.cy() - total / 2.0;
            self.ui.gfx.fill_circle(cx, top + 33.0, 33.0, theme.accent_soft);
            self.ui.gfx.draw_glyph(Rect::new(cx - 33.0, top, 66.0, 66.0), '\u{E710}', 24.0, theme.accent);
            let mut ty = top + 66.0 + 16.0;
            self.ui.gfx.draw_text_in(Rect::new(cx - 200.0, ty, 400.0, th + 2.0), &et, 17.0, 600, theme::TEXT_PRIMARY, HAlign::Center, VAlign::Center, false, false);
            ty += th + 7.0;
            let sw2 = sw.min(panel.w - 60.0).max(60.0);
            self.ui.gfx.draw_text_in(Rect::new(cx - sw2 / 2.0, ty, sw2, sh + 2.0), &es, 12.5, 400, theme::TEXT_SLATE, HAlign::Center, VAlign::Top, true, false);
            ty += sh + 20.0;
            let lx = cx - 69.0;
            let lbl = t("＋ 添加应用");
            let btn = self.ui.button(&theme, ui::wid("btn_add_empty"), Rect::new(lx, ty, 138.0, 40.0), &lbl, BtnKind::PrimarySmall, BtnIcon::None, !self.busy, None);
            if btn {
                cmds.push(Cmd::AddApps);
            }
            ty += 40.0 + 12.0;
            let drag_tip = t("也可以把 .exe 或 .lnk 拖到窗口任意位置添加");
            self.ui.gfx.draw_text_in(Rect::new(cx - 240.0, ty, 480.0, 18.0), &drag_tip, 11.5, 400, theme::TEXT_TERTIARY, HAlign::Center, VAlign::Center, false, true);
        } else if visible_idxs.is_empty() {
            let panel = Rect::new(content.x, content.y, content.w - 4.0, content.h);
            self.ui.card(&theme, panel, 22.0);
            let et = t("没有找到匹配的应用");
            let es = t("试试更换关键词，或把状态筛选切换为“全部”");
            let tw = self.ui.text_w(&et, 17.0, 600);
            let _ = tw;
            let th = self.ui.line_h(17.0, 600);
            let sub_max = (panel.w - 80.0).max(60.0);
            let (sw, sh) = self.ui.wrapped_size(&es, 12.5, 400, sub_max);
            let total_h = 58.0 + 14.0 + th + 7.0 + sh + 20.0 + 40.0;
            let cx = panel.cx();
            let top = panel.cy() - total_h / 2.0;
            self.ui.gfx.fill_circle(cx, top + 29.0, 29.0, theme.accent_soft);
            self.ui.gfx.draw_glyph(Rect::new(cx - 29.0, top, 58.0, 58.0), '\u{E721}', 21.0, theme.accent);
            let mut ty = top + 58.0 + 14.0;
            self.ui.gfx.draw_text_in(Rect::new(cx - 200.0, ty, 400.0, th + 2.0), &et, 17.0, 600, theme::TEXT_PRIMARY, HAlign::Center, VAlign::Center, false, false);
            ty += th + 7.0;
            let sw2 = sw.min(panel.w - 60.0).max(60.0);
            self.ui.gfx.draw_text_in(Rect::new(cx - sw2 / 2.0, ty, sw2, sh + 2.0), &es, 12.5, 400, theme::TEXT_SLATE, HAlign::Center, VAlign::Top, true, false);
            ty += sh + 20.0;
            let clear_lbl = t("清空搜索和筛选");
            let bw = self.ui.text_w(&clear_lbl, 13.0, 600) + 36.0;
            let btn = self.ui.button(&theme, ui::wid("btn_clear_filter"), Rect::new(cx - bw / 2.0, ty, bw, 40.0), &clear_lbl, BtnKind::PrimarySmall, BtnIcon::None, true, None);
            if btn {
                self.search_query.clear();
                ui::set_edit_text(self.search_edit, "");
                self.run_filter = RunFilter::All;
                self.ui.scroll_to_top(ui::wid("list_scroll"));
                shell::invalidate(hwnd);
            }
        } else {
            let list_id = ui::wid("list_scroll");
            let ws_key: i64 = self.active_ws.map(|i| i as i64).unwrap_or(-1);
            let n = visible_idxs.len();
            let row_h = 78.0;
            let content_h = n as f32 * row_h;
            // 滚动区域比卡片列向右多出 14px：滚动条停靠在窗口右侧留白里，不再压在卡片与“关闭/删除”按钮上
            let scroll_area = Rect::new(content.x, content.y, content.w + 14.0, content.h);
            let off = self.ui.begin_scroll(list_id, scroll_area, content_h, content.h, false);
            let mouse_in_list = content.contains(self.ui.mouse.0, self.ui.mouse.1);
            let prev_blocked = self.ui.blocked;
            if !mouse_in_list {
                self.ui.blocked = true;
            }
            // 拖动状态更新：搜索/筛选时顺序被打乱，暂不支持拖动排序
            if !filtering {
                self.update_drag(content, off, row_h, mouse_in_list);
            } else {
                self.drag_item = None;
                self.drag_active = false;
            }
            let mut acts: Vec<(usize, ItemAct)> = Vec::new();
            for (vis_pos, &i) in visible_idxs.iter().enumerate() {
                let entry = self.items[i].entry.clone();
                let is_running = self.items[i].is_running;
                // 列表行位置平滑过渡：排序、筛选、删除后剩余行柔和滑到新位置
                let slot_target = vis_pos as f32 * row_h;
                let slot_id = ui::wid(&format!("row_slot_{}_{}", ws_key, entry.id));
                let slot = if reduce { slot_target } else { self.ui.anim_to(slot_id, slot_target, 0.065) };
                let row_y = content.y + slot - off;
                let card = Rect::new(content.x, row_y, (content.w - 4.0).max(50.0), 68.0);
                if card.bottom() < content.y - 1.0 || card.y > content.bottom() + 1.0 {
                    continue;
                }
                let dragging = self.drag_item == Some(i) && self.drag_active;
                let card_hover = self.ui.hover(card);
                // dnd-kit 风格：悬停/拖动时的阴影、描边与抬升都平滑过渡
                let hover_id = ui::wid(&format!("card_hover_{}_{}", ws_key, entry.id));
                let hover_target = if card_hover || dragging { 1.0 } else { 0.0 };
                let hv = if reduce { hover_target } else { self.ui.anim_to(hover_id, hover_target, 0.07) };
                let lift = if reduce {
                    if dragging { 1.0 } else { 0.0 }
                } else {
                    self.ui.anim_to(ui::wid("drag_card_lift"), if dragging { 1.0 } else { 0.0 }, 0.075)
                };
                let mut scaled = false;
                let s = 1.0 + 0.018 * lift;
                if (s - 1.0).abs() > 0.0005 {
                    self.ui.gfx.push_scale_about(card.cx(), card.cy(), s);
                    scaled = true;
                }
                let shadow_a = 0.07 * hv + 0.11 * lift;
                if shadow_a > 0.005 {
                    self.ui.shadow(card, 16.0, shadow_a);
                }
                let border_col = theme::blend(
                    theme::blend(theme.accent_soft_border, theme.card_border, hv),
                    theme.accent,
                    lift,
                );
                self.ui.gfx.fill_round_rect(card, 16.0, theme.card);
                self.ui.gfx.stroke_round_rect(card, 16.0, border_col, 1.0 + 0.8 * lift);
                // 运行中的应用左侧加一条主题色指示条
                if is_running {
                    self.ui.gfx.fill_round_rect(Rect::new(card.x + 1.0, card.y + 16.0, 3.0, 36.0), 1.5, theme.accent);
                }

                // 拖动把手
                let handle = Rect::new(card.x + 8.0, card.cy() - 21.0, 18.0, 42.0);
                let h_hover = self.ui.hover(handle);
                let hid = ui::wid(&format!("item_handle_{}", i));
                let handle_hv_target = if h_hover && !filtering { 1.0 } else { 0.0 };
                let handle_hv = if reduce { handle_hv_target } else { self.ui.anim_to(hid ^ 0x4A4E_D1E0, handle_hv_target, 0.06) };
                if h_hover && !filtering {
                    self.ui.hover_id = Some(hid);
                    self.ui.cursor = CursorKind::SizeAll;
                }
                if handle_hv > 0.01 {
                    self.ui.gfx.fill_round_rect(handle, 9.0, theme::with_a(theme.accent_soft, (theme.accent_soft.a * 255.0 * handle_hv) as u8));
                }
                let dot = theme::with_a(theme.accent, 128);
                for col in 0..2 {
                    let dx = handle.cx() + if col == 0 { -2.75 } else { 2.75 };
                    for rowk in 0..3 {
                        let dy = handle.cy() + (rowk as f32 - 1.0) * 5.5;
                        self.ui.gfx.fill_circle(dx, dy, 1.5, dot);
                    }
                }
                if h_hover && !filtering && self.ui.press_fresh && self.ui.lbutton_down && self.drag_item.is_none() && self.ui.press_target.is_none() && !self.busy {
                    self.ui.press_target = Some(hid);
                    self.drag_item = Some(i);
                    self.drag_active = false;
                    self.drag_moved = false;
                    self.drag_start_y = self.ui.mouse.1 - content.y + off;
                }
                if h_hover {
                    let tip = if filtering {
                        t("清空搜索或筛选后可按住拖动调整顺序")
                    } else if self.settings.workspace_mode {
                        t("按住拖动调整顺序；拖到上方的分组标签即可移动过去")
                    } else {
                        t("按住拖动调整顺序")
                    };
                    self.ui.tip(hid, true, &tip);
                }

                // 图标
                let icon_r = Rect::new(card.x + 8.0 + 20.0, card.cy() - 21.0, 42.0, 42.0);
                self.ensure_icon(&entry);
                let key = entry.executable_path.to_lowercase();
                let mut drew_icon = false;
                if let Some(Some(bmp)) = self.icon_cache.get(&key) {
                    let dst = Rect::new(icon_r.x + 2.0, icon_r.y + 2.0, 38.0, 38.0);
                    self.ui.gfx.draw_bitmap(bmp, dst, if dragging { 0.72 } else { 1.0 });
                    drew_icon = true;
                }
                if !drew_icon {
                    let n = if entry.name.trim().is_empty() { "A".to_string() } else { entry.name.trim().to_string() };
                    let initial: String = n.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "A".to_string());
                    let mut hash: i32 = 0;
                    for ch in n.encode_utf16() {
                        hash = (hash.wrapping_mul(31).wrapping_add(ch as i32)) & 0x7FFF_FFFF;
                    }
                    let col = TILE_COLORS[(hash as usize) % TILE_COLORS.len()];
                    self.ui.gfx.fill_round_rect(icon_r, 12.0, col);
                    self.ui.gfx.draw_text_in(icon_r, &initial, 17.0, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
                }

                // 名称 + 状态（先量出右侧控件宽度，避免名称与控件重叠）
                let close_lbl = t("关闭");
                let start_lbl = t("启动");
                let tray_lbl = t("启动到托盘");
                let silent_lbl = t("隐藏启动");
                let auto_lbl = t("自动拉起");
                let close_w = (self.ui.text_w(&close_lbl, 12.0, 600) + 20.0).max(58.0);
                let start_w = (self.ui.text_w(&start_lbl, 12.0, 600) + 20.0).max(58.0);
                let tray_w = 12.0 + self.ui.text_w(&tray_lbl, 11.5, 600) + 6.0 + 32.0;
                let silent_w = 12.0 + self.ui.text_w(&silent_lbl, 11.5, 600) + 6.0 + 32.0;
                let auto_w = 12.0 + self.ui.text_w(&auto_lbl, 11.5, 600) + 6.0 + 32.0;
                let controls_w = auto_w + 4.0 + silent_w + 4.0 + tray_w + 8.0 + start_w + 8.0 + close_w + 4.0 + 32.0 + 12.0;
                let name_x = card.x + 8.0 + 20.0 + 42.0 + 12.0;
                let name_w = (card.right() - controls_w - 12.0 - name_x).max(60.0);
                let missing = entry.executable_path.is_empty() || !util::file_exists(&entry.executable_path);
                let name_rect = Rect::new(name_x, card.cy() - 22.0, name_w, 22.0);
                self.ui.gfx.draw_text_in(name_rect, &entry.name, 15.0, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
                // 状态徽标
                let (st_text, st_bg, st_dot, st_fg) = if is_running {
                    (t("运行中"), theme::rgb(220, 252, 231), theme::rgb(34, 197, 94), theme::rgb(21, 128, 61))
                } else if missing {
                    (t("文件缺失"), theme::rgb(254, 243, 199), theme::rgb(245, 158, 11), theme::rgb(180, 83, 9))
                } else {
                    (t("未运行"), theme::rgb(241, 245, 249), theme::rgb(148, 163, 184), theme::rgb(100, 116, 139))
                };
                let stw = self.ui.text_w(&st_text, 11.0, 400);
                let lh11 = self.ui.line_h(11.0, 400);
                let bw = 8.0 + 6.0 + 5.0 + stw + 8.0;
                let bh = lh11 + 4.0;
                let badge = Rect::new(name_x, card.cy() + 3.0, bw, bh);
                self.ui.gfx.fill_round_rect(badge, 10.0, st_bg);
                self.ui.gfx.fill_circle(badge.x + 8.0 + 3.0, badge.cy(), 3.0, st_dot);
                self.ui.gfx.draw_text_in(Rect::new(badge.x + 8.0 + 6.0 + 5.0, badge.y, stw + 2.0, bh), &st_text, 11.0, 400, st_fg, HAlign::Left, VAlign::Center, false, false);
                // 副标题
                let path_text = if entry.executable_path.is_empty() { t("未知路径") } else { entry.executable_path.clone() };
                let sub = if missing && !entry.executable_path.is_empty() {
                    format!("{}{}", t("找不到程序文件 · "), path_text)
                } else {
                    path_text.clone()
                };
                let sub_x = badge.right() + 8.0;
                let sub_r = Rect::new(sub_x, badge.y, (name_x + name_w - sub_x).max(10.0), bh);
                self.ui.gfx.draw_text_in(sub_r, &sub, 11.5, 400, theme::rgb(124, 136, 155), HAlign::Left, VAlign::Center, false, true);
                if self.ui.hover(sub_r) && !dragging {
                    let mut tip = format!("{}{}", t("程序："), path_text);
                    if !entry.arguments.is_empty() {
                        tip.push('\n');
                        tip.push_str(&format!("{}{}", t("参数："), entry.arguments));
                    }
                    if !entry.shortcut_path.is_empty() {
                        tip.push('\n');
                        tip.push_str(&format!("{}{}", t("快捷方式："), entry.shortcut_path));
                    }
                    let sid = ui::wid(&format!("item_tip_{}", i));
                    self.ui.tip(sid, true, &tip);
                }

                // 右侧控件（从右往左排，宽度已在前面量好）
                let cy = card.cy();
                let mut rx = card.right() - 12.0;
                let rm_r = Rect::new(rx - 32.0, cy - 16.0, 32.0, 32.0);
                rx = rm_r.x - 4.0;
                let item_close_r = Rect::new(rx - close_w, cy - 16.0, close_w, 32.0);
                rx = item_close_r.x - 8.0;
                let item_start_r = Rect::new(rx - start_w, cy - 16.0, start_w, 32.0);
                rx = item_start_r.x - 8.0;
                let tray_r = Rect::new(rx - tray_w, cy - 14.0, tray_w, 28.0);
                rx = tray_r.x - 4.0;
                let silent_r = Rect::new(rx - silent_w, cy - 14.0, silent_w, 28.0);
                rx = silent_r.x - 4.0;
                let auto_r = Rect::new(rx - auto_w, cy - 14.0, auto_w, 28.0);
                let tip_auto = t("开启后，这个应用在运行中意外退出时会被自动重新拉起；通过本软件点“关闭”不会触发重启。");

                let tip_silent = t("开启后，启动这个应用时不显示它的主窗口，直接在后台运行");
                let tip_tray = t("仅在开启“隐藏启动”时生效：启动时让程序自己退到右下角系统托盘并显示托盘图标。适用于关闭按钮会最小化到托盘的程序（例如 BandiCamera）；普通程序不要开启，否则可能被直接关闭。");
                let tip_start = t("启动这个应用");
                let tip_close = t("关闭这个应用");
                let tip_remove = t("从列表移除（不会删除软件）");
                if let Some(v) = self.ui.switch(&theme, ui::wid(&format!("sw_auto_{}", entry.id)), auto_r, &auto_lbl, entry.auto_restart, SwitchKind::Item, !self.busy, Some(&tip_auto)) {
                    acts.push((i, ItemAct::Auto(v)));
                }
                if let Some(v) = self.ui.switch(&theme, ui::wid(&format!("sw_silent_{}", entry.id)), silent_r, &silent_lbl, entry.silent_launch, SwitchKind::Item, !self.busy, Some(&tip_silent)) {
                    acts.push((i, ItemAct::Silent(v)));
                }
                if let Some(v) = self.ui.switch(&theme, ui::wid(&format!("sw_tray_{}", entry.id)), tray_r, &tray_lbl, entry.tray_on_silent, SwitchKind::Item, !self.busy && entry.silent_launch, Some(&tip_tray)) {
                    acts.push((i, ItemAct::Tray(v)));
                }
                if self.ui.button(&theme, ui::wid(&format!("btn_start_{}", entry.id)), item_start_r, &start_lbl, BtnKind::SmallStart, BtnIcon::None, !self.busy, Some(&tip_start)) {
                    acts.push((i, ItemAct::Start));
                }
                if self.ui.button(&theme, ui::wid(&format!("btn_close_{}", entry.id)), item_close_r, &close_lbl, BtnKind::SmallClose, BtnIcon::None, !self.busy, Some(&tip_close)) {
                    acts.push((i, ItemAct::Close));
                }
                if self.ui.button(&theme, ui::wid(&format!("btn_remove_{}", entry.id)), rm_r, "×", BtnKind::Icon, BtnIcon::None, !self.busy, Some(&tip_remove)) {
                    acts.push((i, ItemAct::Remove));
                }
                // 卡片空白区域也可以按住拖动排序（控件会先占用 press_target，不会误触）
                if card_hover && !filtering && self.drag_item.is_none() && !self.busy && self.ui.press_fresh && self.ui.lbutton_down && self.ui.press_target.is_none() {
                    let hid = ui::wid(&format!("item_handle_{}", i));
                    self.ui.press_target = Some(hid);
                    self.drag_item = Some(i);
                    self.drag_active = false;
                    self.drag_moved = false;
                    self.drag_start_y = self.ui.mouse.1 - content.y + off;
                    self.ui.cursor = CursorKind::SizeAll;
                }
                if scaled {
                    self.ui.gfx.pop_transform();
                }
            }
            self.ui.blocked = prev_blocked;
            // 松手结束拖动
            if self.drag_item.is_some() && !self.ui.lbutton_down {
                self.end_drag(true);
            }
            self.ui.end_scroll(&theme, list_id);
            if self.drag_item.is_some() && self.drag_active && self.drag_ws_target.is_none() {
                let hint = t("松开鼠标完成排序");
                let hw_ = self.ui.text_w(&hint, 11.5, 600) + 22.0;
                let hx = (self.ui.mouse.0 + 14.0).min((self.ui.width - hw_ - 4.0).max(4.0)).max(4.0);
                let hy = (self.ui.mouse.1 + 18.0).min((self.ui.height - 30.0).max(4.0)).max(4.0);
                let hr = Rect::new(hx, hy, hw_, 26.0);
                self.ui.gfx.fill_round_rect(hr, 13.0, theme.accent);
                self.ui.gfx.draw_text_in(hr, &hint, 11.5, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
            }
            for (idx, act) in acts {
                if let Some(d) = self.drag_item {
                    if d == idx {
                        self.drag_item = None;
                        self.drag_active = false;
                    }
                }
                match act {
                    ItemAct::Silent(v) => {
                        if idx < self.items.len() && !self.busy {
                            self.items[idx].entry.silent_launch = v;
                            if !v {
                                self.items[idx].entry.tray_on_silent = false;
                            }
                            let name = self.items[idx].entry.name.clone();
                            self.save_items();
                            let msg = if v {
                                tf("已开启“{0}”的隐藏启动：启动时不显示它的主窗口，直接在后台运行。需要右下角托盘图标时可再开启“启动到托盘”。", &[name])
                            } else {
                                tf("已关闭“{0}”的隐藏启动：启动时会正常显示窗口。", &[name])
                            };
                            self.show_toast(&msg, false);
                        }
                    }
                    ItemAct::Tray(v) => {
                        if idx < self.items.len() && !self.busy {
                            self.items[idx].entry.tray_on_silent = v;
                            let name = self.items[idx].entry.name.clone();
                            self.save_items();
                            let msg = if v {
                                tf("已开启“{0}”的启动到托盘：隐藏启动时会让它退到系统托盘并显示右下角图标。", &[name])
                            } else {
                                tf("已关闭“{0}”的启动到托盘：隐藏启动时只把它的窗口藏起来。", &[name])
                            };
                            self.show_toast(&msg, false);
                        }
                    }
                    ItemAct::Auto(v) => {
                        if idx < self.items.len() && !self.busy {
                            self.items[idx].entry.auto_restart = v;
                            let name = self.items[idx].entry.name.clone();
                            self.save_items();
                            self.manual_closed.clear();
                            self.restarting_ids.clear();
                            let key = restart_key(&self.items[idx].entry);
                            self.restart_attempts.remove(&key);
                            self.restart_paused.retain(|x| x != &key);
                            self.update_polling_state();
                            let msg = if v {
                                tf("已开启“{0}”的自动拉起：运行中意外退出会自动重新启动", &[name])
                            } else {
                                tf("已关闭“{0}”的自动拉起", &[name])
                            };
                            self.show_toast(&msg, false);
                        }
                    }
                    ItemAct::Start => {
                        if idx < self.items.len() {
                            let it = self.items[idx].clone();
                            self.start_items(vec![it], true);
                        }
                    }
                    ItemAct::Close => {
                        if idx < self.items.len() {
                            let it = self.items[idx].clone();
                            self.close_items(vec![it], true, true);
                        }
                    }
                    ItemAct::Remove => {
                        if idx < self.items.len() {
                            self.remove_item(idx);
                        }
                    }
                }
            }
        }
        let _ = dy3;

        // ===== 底部拖放区（react-dropzone 风格） =====
        let dy4 = slide(125, 8.0, &mut self.ui);
        let fy = footer_y + dy4;
        {
            let dz = Rect::new(section.x, fy, section.w, 30.0);
            let flash_target = if now < self.drop_flash_until { 1.0 } else { 0.0 };
            let f = if reduce { flash_target } else { self.ui.anim_to(ui::wid("drop_flash"), flash_target, 0.06) };
            let bg = theme::blend(theme.accent_soft, theme::rgb(248, 250, 252), f);
            let bd = theme::blend(theme.accent, theme.subtle_border, f);
            self.ui.gfx.fill_round_rect(dz, 12.0, bg);
            self.ui.gfx.stroke_round_rect(dz, 12.0, bd, 1.0 + 0.6 * f);
            let icx = dz.x + 19.0;
            self.ui.gfx.fill_circle(icx, dz.cy(), 10.0, theme::blend(theme.accent, theme.accent_soft, f));
            self.ui.gfx.draw_glyph(Rect::new(icx - 8.0, dz.cy() - 8.0, 16.0, 16.0), '\u{E710}', 11.0, theme::blend(theme::WHITE, theme.accent, f));
            let left = t("把 .exe 或 .lnk 拖到这里添加应用");
            let right = t("关闭时先尝试正常退出，2.5 秒未退出将强制结束");
            let rw = self.ui.text_w(&right, 11.5, 400);
            self.ui.gfx.draw_text_in(Rect::new(dz.right() - rw - 14.0, dz.y, rw + 2.0, dz.h), &right, 11.5, 400, theme::TEXT_TERTIARY, HAlign::Right, VAlign::Center, false, true);
            let lmax = (dz.w - 40.0 - rw - 22.0).max(40.0);
            self.ui.gfx.draw_text_in(Rect::new(dz.x + 35.0, dz.y, lmax, dz.h), &left, 12.0, 600, theme::blend(theme.accent_text, theme::rgb(71, 85, 105), f), HAlign::Left, VAlign::Center, false, true);
        }

        // ===== Toast（sonner 风格叠放提示） =====
        self.draw_toasts(now);

        // ===== 提示条 & 帧结束 =====
        let animating = self.ui.end_frame();
        // 主界面这一帧结束后同步绘制一次心电图层（小图层，开销很小）
        self.ui.gfx.ecg_render(now);
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(hwnd, animating, &mut self.anim_on);
        cmds
    }

    fn empty_labels(&self) -> (String, String) {
        if self.settings.workspace_mode {
            if let Some(w) = self.active_ws_ref() {
                return (t("这个分组还没有应用"), tf("当前分组：“{0}”，添加你常用的软件，之后就能一键全部打开或关闭", std::slice::from_ref(&w.name)));
            }
        }
        (t("还没有添加应用"), t("添加你常用的软件，之后就能一键全部打开或关闭"))
    }

    fn update_drag(&mut self, content: Rect, off: f32, row_h: f32, mouse_in_list: bool) {
        let Some(cur) = self.drag_item else { return };
        if !self.ui.lbutton_down {
            return;
        }
        if cur >= self.items.len() {
            self.drag_item = None;
            return;
        }
        let y_content = self.ui.mouse.1 - content.y + off;
        if !self.drag_active {
            if (y_content - self.drag_start_y).abs() < 4.0 {
                return;
            }
            self.drag_active = true;
            self.ui.cursor = CursorKind::SizeAll;
        } else {
            self.ui.cursor = CursorKind::SizeAll;
        }
        let _ = mouse_in_list;
        // 拖到上方分组标签/标题区域时不参与列表内重排，也不触发列表边缘自动滚动
        let in_band = self.ui.mouse.1 >= content.y - 4.0 && self.ui.mouse.1 <= content.bottom() + 4.0;
        if !in_band {
            return;
        }
        // 靠近上下边缘自动滚动
        let viewport_y = self.ui.mouse.1 - content.y;
        if viewport_y < 26.0 {
            self.ui.scroll_by(ui::wid("list_scroll"), -18.0);
        } else if viewport_y > content.h - 26.0 {
            self.ui.scroll_by(ui::wid("list_scroll"), 18.0);
        }
        let count = self.items.len();
        if count < 2 {
            return;
        }
        let off2 = self.ui.scroll_offset(ui::wid("list_scroll"));
        let yc = self.ui.mouse.1 - content.y + off2;
        let mut target = 0usize;
        for i in 0..count {
            let center = i as f32 * row_h + 34.0;
            if yc > center {
                target = i + 1;
            }
        }
        let target = target.min(count - 1);
        if target != cur {
            let it = self.items.remove(cur);
            self.items.insert(target, it);
            self.drag_item = Some(target);
            self.drag_moved = true;
        }
    }

    fn end_drag(&mut self, commit: bool) {
        let was_active = self.drag_active;
        let drag_idx = self.drag_item;
        let drop_ws = if was_active { self.drag_ws_target } else { None };
        self.drag_item = None;
        self.drag_active = false;
        self.drag_moved = false;
        self.drag_ws_target = None;
        if !was_active || !commit {
            return;
        }
        // 拖到另一个分组标签上：把应用移动到目标分组
        if let Some(t) = drop_ws {
            if t < self.workspaces.len() && Some(t) != self.active_ws {
                if let Some(idx) = drag_idx {
                    if idx < self.items.len() {
                        let moved_item = self.items.remove(idx);
                        let app_name = moved_item.entry.name.clone();
                        let ws_name = self.workspaces[t].name.clone();
                        let key = moved_item.entry.executable_path.trim_end_matches('\\').to_lowercase();
                        let duplicate = self.workspaces[t].apps.iter().any(|a| {
                            a.executable_path.trim_end_matches('\\').to_lowercase() == key
                        });
                        if !duplicate {
                            self.workspaces[t].apps.push(moved_item.entry);
                        }
                        self.save_config_state("保存配置失败：");
                        self.prev_running.clear();
                        self.request_refresh();
                        if duplicate {
                            let msg = tf("分组“{1}”里已有“{0}”，已从当前分组移除", &[app_name, ws_name]);
                            self.show_toast(&msg, false);
                        } else {
                            let msg = tf("已将“{0}”移动到分组“{1}”", &[app_name, ws_name]);
                            self.show_toast(&msg, false);
                        }
                        return;
                    }
                }
            }
        }
        // 列表顺序变化后清空上一次运行快照，避免按旧位置比较触发误判自动拉起
        self.prev_running.clear();
        self.save_settings();
        self.show_toast(&t("已调整应用顺序"), false);
    }

    // ---------------- sonner 风格叠放提示 ----------------

    fn draw_toasts(&mut self, now: u64) {
        if self.toasts.is_empty() {
            return;
        }
        let items: Vec<ToastItem> = self.toasts.clone();
        let w = self.ui.width;
        let h = self.ui.height;
        let reduce = self.ui.reduce_motion;
        let theme = self.theme.clone();
        let max_w = (w - 60.0).clamp(220.0, 360.0);
        let mut y_bottom = h - 22.0;
        let mut close_id: Option<u64> = None;
        // 倒计时进度条需要逐帧重绘
        self.ui.animating = true;
        // 最新的在最下方，较早的卡片向上堆叠并略微收窄
        for (rev, t) in items.iter().rev().enumerate() {
            let pad_x = 14.0;
            let icon_slot = 22.0 + 10.0;
            let close_slot = 22.0;
            let stack_w = (max_w - rev as f32 * 10.0).max(210.0);
            let text_max_w = (stack_w - pad_x * 2.0 - icon_slot - close_slot - 4.0).max(80.0);
            let (tw, th) = self.ui.wrapped_size(&t.text, 12.5, 500, text_max_w);
            let text_w = tw.min(text_max_w).max(24.0);
            let bw = (pad_x * 2.0 + icon_slot + text_w + close_slot + 4.0).min(stack_w).max(210.0);
            let bh = (th.max(20.0) + 26.0).max(52.0);
            let remaining = t.expires.saturating_sub(now);
            let age = now.saturating_sub(t.born);
            let p_in = if reduce { 1.0 } else { (age as f32 / 220.0).clamp(0.0, 1.0) };
            let ease = ui::ease_out_quart(p_in);
            let mut alpha = ease;
            let mut slide_x = if reduce { 0.0 } else { 18.0 * (1.0 - ease) };
            if !reduce && remaining < 260 {
                let k = (remaining as f32 / 260.0).clamp(0.0, 1.0);
                // smoothstep 淡出：开始柔和、结束也柔和，不突兀消失
                let out_ease = k * k * (3.0 - 2.0 * k);
                alpha *= out_ease;
                slide_x += 14.0 * (1.0 - out_ease);
            }
            if p_in < 1.0 || (!reduce && remaining < 280) {
                self.ui.animating = true;
            }
            if alpha <= 0.01 {
                continue;
            }
            let x = w - 18.0 - bw + slide_x;
            let target_y = y_bottom - bh;
            // 叠放位置平滑过渡：上方提示消失/新提示加入时，其余卡片柔和滑动重新排列
            let y = if reduce {
                target_y
            } else {
                self.ui.anim_to(ui::wid(&format!("toast_y_{}", t.id)), target_y, 0.075)
            };
            let r = Rect::new(x, y, bw, bh);
            let a255 = |c: Color| theme::with_a(c, (255.0 * alpha) as u8);
            self.ui.shadow(r, 13.0, 0.14 * alpha);
            self.ui.gfx.fill_round_rect(r, 13.0, a255(theme::WHITE));
            let border = if t.is_error { theme::rgb(254, 202, 202) } else { theme::rgb(226, 232, 240) };
            self.ui.gfx.stroke_round_rect(r, 13.0, a255(border), 1.0);
            // 左侧状态图标
            let ic = Rect::new(x + pad_x, r.cy() - 11.0, 22.0, 22.0);
            let (ibg, ifg) = if t.is_error {
                (theme::rgb(254, 226, 226), theme::rgb(220, 38, 38))
            } else {
                (theme::rgb(220, 252, 231), theme::rgb(22, 163, 74))
            };
            self.ui.gfx.fill_circle(ic.cx(), ic.cy(), 11.0, a255(ibg));
            if t.is_error {
                self.ui.gfx.draw_text_in(ic, "!", 13.0, 700, a255(ifg), HAlign::Center, VAlign::Center, false, false);
            } else {
                self.ui.gfx.polyline(&[(ic.cx() - 4.0, ic.cy() + 0.5), (ic.cx() - 1.0, ic.cy() + 3.5), (ic.cx() + 4.5, ic.cy() - 3.0)], a255(ifg), 1.8, false, false);
            }
            // 文本
            let tx = ic.right() + 10.0;
            self.ui.gfx.draw_text_in(Rect::new(tx, r.y + 8.0, text_w + 2.0, bh - 16.0), &t.text, 12.5, 500, a255(theme::TEXT_PRIMARY), HAlign::Left, VAlign::Center, true, false);
            // 关闭按钮
            let close_r = Rect::new(r.right() - 27.0, r.y + 8.0, 18.0, 18.0);
            let hov_close = self.ui.mouse_inside && close_r.contains(self.ui.mouse.0, self.ui.mouse.1) && !self.dialog_open;
            if hov_close {
                self.ui.cursor = CursorKind::Hand;
                self.ui.gfx.fill_circle(close_r.cx(), close_r.cy(), 9.0, a255(theme::rgb(241, 245, 249)));
            }
            self.ui.gfx.draw_text_in(close_r, "×", 13.0, 600, a255(if hov_close { theme::TEXT_PRIMARY } else { theme::TEXT_TERTIARY }), HAlign::Center, VAlign::Center, false, false);
            if hov_close && self.ui.release_pending && !self.ui.lbutton_down {
                close_id = Some(t.id);
            }
            // 底部倒计时进度条
            let dur = t.expires.saturating_sub(t.born).max(1) as f32;
            let frac = (remaining as f32 / dur).clamp(0.0, 1.0);
            let track = Rect::new(x + pad_x, r.bottom() - 6.0, bw - pad_x * 2.0, 2.5);
            self.ui.gfx.fill_round_rect(track, 1.25, a255(theme::rgb(226, 232, 240)));
            if frac > 0.01 {
                let bar_col = if t.is_error { theme::rgb(220, 38, 38) } else { theme.accent };
                self.ui.gfx.fill_round_rect(Rect::new(track.x, track.y, (track.w * frac).max(3.0), track.h), 1.25, a255(bar_col));
            }
            y_bottom -= bh + 8.0;
        }
        if let Some(id) = close_id {
            self.toasts.retain(|t| t.id != id);
            self.ui.forget_anim(ui::wid(&format!("toast_y_{}", id)));
            self.schedule_toast_timer();
            self.ui.animating = true;
            shell::invalidate(self.hwnd);
        }
    }
}
