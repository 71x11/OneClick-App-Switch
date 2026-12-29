// 分组命名弹窗（新建分组 / 重命名分组）
#![allow(dead_code)]
use crate::gfx::{HAlign, Rect, VAlign};
use crate::l10n::t;
use crate::mainwin;
use crate::shell::{self, CapCmd};
use crate::theme::{self, Theme};
use crate::ui::{self, BtnIcon, BtnKind, Ui};
use crate::w32;
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};

const CLASS_DIALOG: &str = "OneClickAppsRustWorkspaceDialog";
const EDIT_ID: usize = 0x5210;
const DIALOG_W: f32 = 390.0;

struct DialogState {
    hwnd: HWND,
    owner: HWND,
    ui: Ui,
    theme: Theme,
    title: String,
    kind: u32,
    prompt: String,
    ok_label: String,
    edit: HWND,
    input_text: String,
    input_rect: Rect,
    existing: Vec<String>,
    error: Option<String>,
    t0: u64,
    entrance_anchor: (f32, f32),
    anim_on: bool,
    finish: Option<(u32, Option<String>)>,
    cur_height: f32,
}

thread_local! {
    static STATE: RefCell<Option<DialogState>> = RefCell::new(None);
}

fn validate(text: &str, existing: &[String]) -> Option<String> {
    let name = text.trim();
    if name.is_empty() {
        return Some(t("请输入分组名称"));
    }
    if name.chars().count() > 24 {
        return Some(t("分组名称最多 24 个字符"));
    }
    for e in existing {
        if e.to_lowercase() == name.to_lowercase() {
            return Some(t("已存在同名分组，请换一个名称"));
        }
    }
    None
}

/// kind: 0 新建 / 1 重命名
pub fn open(owner: HWND, kind: u32, title: &str, prompt: &str, initial: &str, ok_label: &str, existing: Vec<String>) -> Result<HWND, String> {
    shell::register_class(CLASS_DIALOG, wnd_proc, windows::Win32::UI::WindowsAndMessaging::HICON(std::ptr::null_mut()), false);
    let scale = shell::dpi_scale(owner);
    let style = w32::WS_POPUP | w32::WS_CLIPCHILDREN;
    let ex = 0u32;
    let pw = (DIALOG_W * scale).round() as i32;
    let ph = (200.0 * scale).round() as i32;
    let (cx, cy) = shell::centered_rect(pw, ph, owner, scale);
    let hwnd = shell::create_window(CLASS_DIALOG, title, style, ex, cx, cy, pw, ph, owner);
    if hwnd.0.is_null() {
        return Err(t("创建窗口失败"));
    }
    let mut ui = Ui::new(hwnd)?;
    let settings = mainwin::settings_clone();
    let theme = Theme::from_settings(&settings);
    ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
    ui.reduce_motion = settings.reduce_motion;
    let edit = ui::create_edit(hwnd, EDIT_ID as u64, scale, 14.0, 400);
    ui::register_edit(edit, hwnd, EDIT_ID as u64);
    ui::set_edit_text(edit, initial);
    let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
    let st = DialogState {
        hwnd,
        owner,
        ui,
        theme,
        title: title.to_string(),
        kind,
        prompt: prompt.to_string(),
        ok_label: ok_label.to_string(),
        edit,
        input_text: initial.to_string(),
        input_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        existing,
        error: None,
        t0: ui::now_ms(),
        entrance_anchor,
        anim_on: false,
        finish: None,
        cur_height: 0.0,
    };
    STATE.with(|s| *s.borrow_mut() = Some(st));
    mainwin::set_dialog_open(true);
    unsafe {
        w32::EnableWindow(owner, 0);
        w32::DragAcceptFiles(hwnd, 0);
    }
    with_state(|st| {
        st.relayout(true);
    });
    unsafe {
        w32::ShowWindow(hwnd, w32::SW_SHOW);
        w32::SetForegroundWindow(hwnd);
    }
    with_state(|st| {
        ui::focus_edit(st.edit);
        // 全选初始文本
        unsafe {
            w32::SendMessageW(st.edit, w32::EM_SETSEL, WPARAM(0), LPARAM(-1));
        }
    });
    shell::invalidate(hwnd);
    Ok(hwnd)
}

fn with_state<R>(f: impl FnOnce(&mut DialogState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        b.as_mut().map(f)
    })
}

impl DialogState {
    fn content_height(&mut self) -> f32 {
        let text_w = DIALOG_W - 44.0;
        let (_, ph) = self.ui.wrapped_size(&self.prompt, 13.0, 600, text_w);
        let mut h = 18.0 + ph.max(20.0) + 10.0 + 34.0;
        if let Some(err) = self.error.clone() {
            let (_, eh) = self.ui.wrapped_size(&err, 12.0, 400, text_w - 4.0);
            h += 7.0 + eh.max(16.0);
        }
        h += 16.0 + 36.0 + 18.0;
        h
    }

    fn relayout(&mut self, center_owner: bool) {
        let ch = self.content_height();
        let total = shell::CAPTION_H + ch;
        self.cur_height = total;
        let scale = self.ui.scale;
        let pw = self.ui.width;
        unsafe {
            let mut wr = RECT::default();
            w32::GetWindowRect(self.hwnd, &mut wr);
            let mut x = wr.left;
            let mut y = wr.top;
            if center_owner {
                let (nx, ny) = shell::centered_rect((DIALOG_W * scale) as i32, (total * scale) as i32, self.owner, scale);
                x = nx;
                y = ny;
            }
            w32::SetWindowPos(
                self.hwnd,
                HWND(std::ptr::null_mut()),
                x,
                y,
                (DIALOG_W * scale).round() as i32,
                (total * scale).round() as i32,
                w32::SWP_NOZORDER | w32::SWP_NOACTIVATE,
            );
        }
        let content_h = total;
        let (_, ph) = {
            let text_w = DIALOG_W - 44.0;
            self.ui.wrapped_size(&self.prompt, 13.0, 600, text_w)
        };
        let prompt_h = ph.max(20.0);
        let _ = prompt_h;
        // 原生 EDIT 缩成 1x1 隐藏，只负责接收键盘/输入法；文字和光标由 D2D 绘制，避免被 D2D 图层遮挡
        ui::position_edit(self.edit, Rect::new(200.0, 150.0, 1.0, 1.0), self.ui.scale);
        let _ = content_h;
        let _ = pw;
    }

    fn show_error(&mut self, err: String) {
        self.error = Some(err);
        self.relayout(false);
        ui::focus_edit(self.edit);
        shell::invalidate(self.hwnd);
    }

    fn accept(&mut self) {
        if self.finish.is_some() {
            return;
        }
        let text = ui::get_edit_text(self.edit);
        if let Some(err) = validate(&text, &self.existing) {
            self.show_error(err);
            return;
        }
        let name = text.trim().to_string();
        self.finish = Some((self.kind, Some(name)));
    }

    fn cancel(&mut self) {
        if self.finish.is_some() {
            return;
        }
        self.finish = Some((self.kind, None));
    }

    fn frame(&mut self) {
        let now = ui::now_ms();
        self.ui.begin_frame(None);
        let theme = self.theme.clone();
        let w = self.ui.width;
        let h = self.ui.height;
        let _ = (w, h);
        shell::draw_window_background(&mut self.ui, &theme);
        let reduce = self.ui.reduce_motion;
        let (es, eo) = ui::entrance_scale_alpha(now, self.t0, reduce, &mut self.ui.animating);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);
        let title = self.title.clone();
        let cap = shell::caption(&mut self.ui, self.hwnd, &title, false, false, theme::TEXT_SECONDARY);
        match cap {
            CapCmd::Close => {
                self.cancel();
            }
            _ => {}
        }
        // 独立窗口不使用入场位移动画
        let dy = 0.0;
        let x = 22.0;
        let tw = DIALOG_W - 44.0;
        let mut y = shell::CAPTION_H + 18.0 + dy;
        let (_, ph) = self.ui.wrapped_size(&self.prompt, 13.0, 600, tw);
        let prompt_h = ph.max(20.0);
        self.ui.gfx.draw_text_in(Rect::new(x, y, tw, prompt_h + 1.0), &self.prompt, 13.0, 600, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Top, true, false);
        y += prompt_h + 10.0;
        // 输入框容器（文字与光标由 D2D 自绘，原生 EDIT 隐藏接收输入）
        let input_r = Rect::new(x, y, tw, 34.0);
        self.input_rect = input_r;
        let focused = ui::edit_has_focus(self.edit);
        self.ui.gfx.fill_round_rect(input_r, 10.0, theme::WHITE);
        let border_col = if self.error.is_some() {
            theme::DANGER
        } else if focused {
            theme.accent
        } else {
            theme.subtle_border
        };
        self.ui.gfx.stroke_round_rect(input_r, 10.0, border_col, if focused { 1.5 } else { 1.0 });
        let tr = Rect::new(input_r.x + 11.0, input_r.y, input_r.w - 22.0, input_r.h);
        self.ui.gfx.draw_text_in(tr, &self.input_text, 14.0, 400, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
        if focused {
            self.ui.animating = true;
            if (now / 530) % 2 == 0 {
                let idx = ui::edit_caret_index(self.edit);
                let prefix: String = String::from_utf16_lossy(&self.input_text.encode_utf16().take(idx).collect::<Vec<u16>>());
                let pw = self.ui.text_w(&prefix, 14.0, 400);
                let cx = (tr.x + pw).min(tr.right());
                let lh = self.ui.line_h(14.0, 400);
                let cy = input_r.cy() - lh / 2.0;
                self.ui.gfx.fill_rect(Rect::new(cx, cy, 1.4, lh), theme::TEXT_PRIMARY);
            }
        }
        ui::position_edit(self.edit, Rect::new(200.0, 150.0, 1.0, 1.0), self.ui.scale);
        y += 34.0;
        let mut btn_y = y + 16.0;
        if let Some(err) = self.error.clone() {
            y += 7.0;
            let (_, eh) = self.ui.wrapped_size(&err, 12.0, 400, tw - 4.0);
            let eh = eh.max(16.0);
            self.ui.gfx.draw_text_in(Rect::new(x + 2.0, y, tw - 4.0, eh + 1.0), &err, 12.0, 400, theme::DANGER, HAlign::Left, VAlign::Top, true, false);
            btn_y = y + eh + 16.0;
        }
        // 按钮行（右对齐）
        let ok_lbl = self.ok_label.clone();
        let cancel_lbl = t("取消");
        let ok_w = (self.ui.text_w(&ok_lbl, 13.0, 600) + 32.0).max(90.0);
        let cancel_w = (self.ui.text_w(&cancel_lbl, 13.0, 600) + 32.0).max(86.0);
        let right = DIALOG_W - 22.0;
        let ok_r = Rect::new(right - ok_w, btn_y, ok_w, 36.0);
        let cancel_r = Rect::new(ok_r.x - 10.0 - cancel_w, btn_y, cancel_w, 36.0);
        let c1 = self.ui.button_ex(&theme, ui::wid("dlg_ok"), ok_r, &ok_lbl, 13.0, BtnKind::Primary, BtnIcon::None, true, None);
        let c2 = self.ui.button_ex(&theme, ui::wid("dlg_cancel"), cancel_r, &cancel_lbl, 13.0, BtnKind::Secondary, BtnIcon::None, true, None);
        let _ = self.cur_height;
        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(self.hwnd, animating, &mut self.anim_on);
        if c1 {
            self.accept();
        } else if c2 {
            self.cancel();
        }
    }
}

fn render(hwnd: HWND) {
    let finish = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        let st = b.as_mut()?;
        st.frame();
        st.finish.take()
    });
    if let Some((kind, result)) = finish {
        unsafe {
            w32::DestroyWindow(hwnd);
        }
        mainwin::on_workspace_dialog_result(kind, result);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        w32::WM_NCCALCSIZE => shell::nc_calc_size(hwnd, wp, lp),
        w32::WM_NCACTIVATE => LRESULT(1),
        w32::WM_ERASEBKGND => LRESULT(1),
        w32::WM_NCHITTEST => {
            let w = STATE.with(|s| s.borrow().as_ref().map(|st| st.ui.width).unwrap_or(DIALOG_W));
            let ex = shell::caption_excludes(w, false);
            shell::hit_test(hwnd, lp, false, &ex)
        }
        w32::WM_PAINT => unsafe {
            let mut ps = std::mem::zeroed();
            w32::BeginPaint(hwnd, &mut ps);
            render(hwnd);
            w32::EndPaint(hwnd, &ps);
            LRESULT(0)
        },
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
                let (mx, my) = shell::lparam_xy(lp);
                if st.input_rect.contains(mx, my) {
                    ui::focus_edit(st.edit);
                }
                shell::mouse_down(&mut st.ui, lp);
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
        w32::WM_SIZE => {
            shell::apply_rounded_corners(hwnd);
            with_state(|st| {
                st.ui.on_resize();
                let h = st.cur_height.max(st.ui.height);
                let scale = st.ui.scale;
                let text_w = DIALOG_W - 44.0;
                let (_, ph) = st.ui.wrapped_size(&st.prompt, 13.0, 600, text_w);
                let _ = h;
                let prompt_h = ph.max(20.0);
                let edit_y = shell::CAPTION_H + 18.0 + prompt_h + 10.0;
                let er = Rect::new(22.0 + 11.0, edit_y + 7.0, text_w - 22.0, 20.0);
                ui::position_edit(st.edit, er, scale);
            });
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_DPICHANGED => {
            let rc = lp.0 as *const RECT;
            if !rc.is_null() {
                unsafe {
                    let r = *rc;
                    w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), r.left, r.top, r.right - r.left, r.bottom - r.top, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
                }
            }
            with_state(|st| {
                st.ui.on_resize();
                st.relayout(true);
            });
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
        w32::WM_TIMER => {
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_COMMAND => {
            let notif = ((wp.0 >> 16) & 0xFFFF) as u32;
            let id = (wp.0 & 0xFFFF) as usize;
            if notif == 0x0300 && id == EDIT_ID {
                with_state(|st| {
                    let live = ui::get_edit_text(st.edit);
                    if live != st.input_text {
                        st.input_text = live;
                        shell::invalidate(hwnd);
                    }
                });
            }
            LRESULT(0)
        }
        w32::WM_CTLCOLOREDIT => {
            let r = ui::handle_ctlcolor(wp, lp, (255, 255, 255), (15, 23, 42));
            LRESULT(r)
        }
        x if x == ui::WM_APP_EDIT_KEY => {
            let vk = wp.0 as u32;
            if vk == w32::VK_RETURN {
                with_state(|st| st.accept());
            } else if vk == w32::VK_ESCAPE {
                with_state(|st| st.cancel());
            }
            LRESULT(0)
        }
        w32::WM_KEYDOWN => {
            let vk = wp.0 as u32;
            if vk == w32::VK_RETURN {
                with_state(|st| st.accept());
            } else if vk == w32::VK_ESCAPE {
                with_state(|st| st.cancel());
            }
            LRESULT(0)
        }
        w32::WM_CLOSE => {
            with_state(|st| st.cancel());
            LRESULT(0)
        }
        w32::WM_DESTROY => {
            let info = STATE.with(|s| s.borrow_mut().take().map(|st| (st.owner, st.edit)));
            if let Some((owner, edit)) = info {
                unsafe {
                    w32::EnableWindow(owner, 1);
                    if w32::IsWindow(owner) != 0 {
                        w32::SetForegroundWindow(owner);
                    }
                    let _ = edit;
                }
            }
            mainwin::set_dialog_open(false);
            LRESULT(0)
        }
        _ => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
    }
}