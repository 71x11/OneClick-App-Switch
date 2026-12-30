// 分组命名弹窗（新建分组 / 重命名分组）
#![allow(dead_code)]
#![allow(clippy::too_many_arguments)]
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
    static STATE: RefCell<Option<DialogState>> = const { RefCell::new(None) };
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
        let (es, eo) = self.ui.entrance_scale_alpha(now, self.t0, reduce);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);
        let title = self.title.clone();
        let cap = shell::caption(&mut self.ui, self.hwnd, &title, false, false, theme::TEXT_SECONDARY);
        if cap == CapCmd::Close {
            self.cancel();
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
            self.ui.request_anim();
            if (now / 530).is_multiple_of(2) {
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
        shell::update_anim_timer(self.hwnd, animating, self.ui.fast_anim_active(), &mut self.anim_on);
        if c1 {
            self.accept();
        } else if c2 {
            self.cancel();
        }
    }
}

fn render(hwnd: HWND) {
    let info = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        let st = b.as_mut()?;
        st.frame();
        st.finish.take().map(|f| (st.owner, f))
    });
    if let Some((owner, (kind, result))) = info {
        unsafe {
            // 先恢复属主可用并切回属主，再销毁当前前台弹窗，避免销毁瞬间 Windows 将下一个应用窗口顶到最前导致闪屏
            activate_owner_before_destroy(owner);
            w32::DestroyWindow(hwnd);
        }
        mainwin::on_workspace_dialog_result(kind, result);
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
            let id = wp.0 & 0xFFFF;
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
                    // 兜底：若弹窗不是经 render 的正常关闭路径销毁，也确保属主窗口恢复可用
                    if !owner.0.is_null() && w32::IsWindow(owner) != 0 {
                        w32::EnableWindow(owner, 1);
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

// ================= 主题化消息 / 确认弹窗 =================
// 替代 Windows 原生 MessageBox：与主界面一致的圆角、主题色、自绘标题栏和按钮风格。

const CLASS_MSG: &str = "OneClickAppsRustMessageDialog";
const MSG_W: f32 = 470.0;
const MSG_PAD: f32 = 22.0;
const MSG_BADGE: f32 = 34.0;
const MSG_TEXT_X: f32 = 70.0;
const MSG_TEXT_W: f32 = MSG_W - MSG_TEXT_X - MSG_PAD;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MsgKind {
    Info,
    Question,
    Warning,
    Error,
}

#[derive(Clone)]
pub struct MsgButton {
    pub label: String,
    pub kind: BtnKind,
    pub result: i32,
}

struct MsgState {
    hwnd: HWND,
    owner: HWND,
    ui: Ui,
    theme: Theme,
    title: String,
    body: String,
    kind: MsgKind,
    buttons: Vec<MsgButton>,
    default_idx: usize,
    cancel_result: i32,
    t0: u64,
    entrance_anchor: (f32, f32),
    anim_on: bool,
    finish: Option<i32>,
    /// 弹窗销毁前执行的动作（用于最小化到托盘/直接退出时先隐藏主窗口，避免关闭瞬间闪一下）
    pre_close: Option<fn(i32)>,
}

thread_local! {
    static MSG_STATE: RefCell<Option<MsgState>> = const { RefCell::new(None) };
    static MSG_RESULT: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

struct MsgLayout {
    head: String,
    detail: String,
    head_size: f32,
    head_weight: u32,
    head_h: f32,
    detail_h: f32,
}

fn split_msg_body(body: &str) -> (String, String) {
    let trimmed = body.trim_matches('\n');
    if let Some(pos) = trimmed.find('\n') {
        let head = trimmed[..pos].trim();
        let rest = trimmed[pos + 1..].trim_matches('\n').trim();
        if !head.is_empty() && !rest.is_empty() {
            return (head.to_string(), rest.to_string());
        }
    }
    (trimmed.trim().to_string(), String::new())
}

impl MsgState {
    fn compute_layout(&mut self) -> MsgLayout {
        let (head, detail) = split_msg_body(&self.body);
        let has_detail = !detail.is_empty();
        let head_size = if has_detail { 14.5 } else { 13.5 };
        let head_weight = if has_detail { 600 } else { 500 };
        let (_, hh) = self.ui.wrapped_size(&head, head_size, head_weight, MSG_TEXT_W);
        let head_h = hh.max(20.0);
        let detail_h = if has_detail {
            let (_, dh) = self.ui.wrapped_size(&detail, 12.5, 400, MSG_TEXT_W);
            dh.max(16.0)
        } else {
            0.0
        };
        MsgLayout { head, detail, head_size, head_weight, head_h, detail_h }
    }

    fn content_height(&mut self) -> f32 {
        let m = self.compute_layout();
        let body_h = m.head_h + if m.detail.is_empty() { 0.0 } else { 8.0 + m.detail_h };
        shell::CAPTION_H + 20.0 + body_h + 18.0 + 36.0 + 20.0
    }

    fn relayout(&mut self, center_owner: bool) {
        let total = self.content_height();
        let scale = self.ui.scale;
        unsafe {
            let mut wr = RECT::default();
            w32::GetWindowRect(self.hwnd, &mut wr);
            let mut x = wr.left;
            let mut y = wr.top;
            if center_owner {
                let (nx, ny) = shell::centered_rect((MSG_W * scale) as i32, (total * scale) as i32, self.owner, scale);
                x = nx;
                y = ny;
            }
            w32::SetWindowPos(
                self.hwnd,
                HWND(std::ptr::null_mut()),
                x,
                y,
                (MSG_W * scale).round() as i32,
                (total * scale).round() as i32,
                w32::SWP_NOZORDER | w32::SWP_NOACTIVATE,
            );
        }
    }

    fn choose(&mut self, result: i32) {
        if self.finish.is_none() {
            self.finish = Some(result);
        }
    }

    fn cancel(&mut self) {
        self.choose(self.cancel_result);
    }

    fn frame(&mut self) {
        let now = ui::now_ms();
        self.ui.begin_frame(None);
        let theme = self.theme.clone();
        shell::draw_window_background(&mut self.ui, &theme);
        let reduce = self.ui.reduce_motion;
        let (es, eo) = self.ui.entrance_scale_alpha(now, self.t0, reduce);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);
        let title = self.title.clone();
        if shell::caption(&mut self.ui, self.hwnd, &title, false, false, theme::TEXT_SECONDARY) == CapCmd::Close {
            self.cancel();
        }
        let layout = self.compute_layout();
        let body_y = shell::CAPTION_H + 20.0;
        let body_h = layout.head_h + if layout.detail.is_empty() { 0.0 } else { 8.0 + layout.detail_h };
        // 左侧图标徽标
        let (badge_bg, badge_fg, glyph) = match self.kind {
            MsgKind::Question => (theme.accent_soft, theme.accent, "?"),
            MsgKind::Info => (theme.accent_soft, theme.accent, "i"),
            MsgKind::Warning => (theme::with_a(theme::rgb(217, 119, 6), 28), theme::rgb(217, 119, 6), "!"),
            MsgKind::Error => (theme::with_a(theme::DANGER, 26), theme::DANGER, "!"),
        };
        let badge_r = Rect::new(MSG_PAD, body_y, MSG_BADGE, MSG_BADGE);
        self.ui.gfx.fill_round_rect(badge_r, MSG_BADGE / 2.0, badge_bg);
        self.ui.gfx.draw_text_in(badge_r, glyph, 18.0, 700, badge_fg, HAlign::Center, VAlign::Center, false, false);
        // 标题句 + 详细说明
        self.ui.gfx.draw_text_in(
            Rect::new(MSG_TEXT_X, body_y, MSG_TEXT_W, layout.head_h + 1.0),
            &layout.head,
            layout.head_size,
            layout.head_weight,
            theme::TEXT_PRIMARY,
            HAlign::Left,
            VAlign::Top,
            true,
            false,
        );
        if !layout.detail.is_empty() {
            let dy = body_y + layout.head_h + 8.0;
            self.ui.gfx.draw_text_in(
                Rect::new(MSG_TEXT_X, dy, MSG_TEXT_W, layout.detail_h + 1.0),
                &layout.detail,
                12.5,
                400,
                theme::TEXT_BODY,
                HAlign::Left,
                VAlign::Top,
                true,
                false,
            );
        }
        // 底部按钮（右对齐；按钮顺序与传入一致）
        let btn_y = body_y + body_h + 18.0;
        let labels: Vec<String> = self.buttons.iter().map(|b| b.label.clone()).collect();
        let mut widths: Vec<f32> = labels
            .iter()
            .map(|l| (self.ui.text_w(l, 13.0, 600) + 32.0).max(88.0))
            .collect();
        let gap = 10.0;
        let available = MSG_W - MSG_PAD * 2.0;
        let total: f32 = widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32;
        if total > available && !widths.is_empty() {
            // 英文长标签时适当压缩按钮宽度和间距，保持单行排列
            let factor = available / total;
            for w in widths.iter_mut() {
                *w = (*w * factor).max(64.0);
            }
        }
        let gap = if total > available { 6.0 } else { gap };
        let total2: f32 = widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32;
        let mut bx = MSG_W - MSG_PAD - total2;
        let mut clicked: Option<i32> = None;
        for (i, b) in self.buttons.iter().enumerate() {
            let w = widths[i];
            let r = Rect::new(bx, btn_y, w, 36.0);
            let lbl = labels[i].clone();
            let c = self.ui.button_ex(&theme, ui::wid(&format!("msg_btn_{}", i)), r, &lbl, 13.0, b.kind, BtnIcon::None, true, None);
            if c {
                clicked = Some(b.result);
            }
            bx += w + gap;
        }
        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(self.hwnd, animating, self.ui.fast_anim_active(), &mut self.anim_on);
        if let Some(res) = clicked {
            self.choose(res);
        }
    }
}

fn render_msg(hwnd: HWND) {
    let (finish, pre_close, owner) = MSG_STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return (None, None, HWND(std::ptr::null_mut())),
        };
        let Some(st) = b.as_mut() else { return (None, None, HWND(std::ptr::null_mut())) };
        st.frame();
        let finish = st.finish;
        // 仅在真正结束这一帧才取走 pre_close，避免首次绘制把回调提前拿走
        let pre_close = if finish.is_some() { st.pre_close.take() } else { None };
        (finish, pre_close, st.owner)
    });
    if let Some(res) = finish {
        // 先执行调用方的收尾动作（例如隐藏主窗口），再销毁弹窗
        if let Some(cb) = pre_close {
            cb(res);
        }
        MSG_RESULT.with(|c| c.set(Some(res)));
        unsafe {
            // 销毁前先恢复属主可用并切回属主：弹窗是当前前台窗口，
            // 若在属主仍禁用时就销毁它，Windows 会把下一个应用窗口（如浏览器）顶到最前，造成主界面闪一下。
            activate_owner_before_destroy(owner);
            w32::DestroyWindow(hwnd);
        }
    }
}

fn default_result_of() -> Option<i32> {
    MSG_STATE.with(|s| {
        let b = s.try_borrow().ok()?;
        let st = b.as_ref()?;
        if st.buttons.is_empty() {
            Some(st.cancel_result)
        } else {
            let idx = st.default_idx.min(st.buttons.len() - 1);
            Some(st.buttons[idx].result)
        }
    })
}

unsafe extern "system" fn msg_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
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
        w32::WM_ERASEBKGND => LRESULT(1),
        w32::WM_NCHITTEST => {
            let w = MSG_STATE.with(|s| s.try_borrow().ok().and_then(|b| b.as_ref().map(|st| st.ui.width)).unwrap_or(MSG_W));
            let ex = shell::caption_excludes(w, false);
            shell::hit_test(hwnd, lp, false, &ex)
        }
        w32::WM_PAINT => unsafe {
            let mut ps = std::mem::zeroed();
            w32::BeginPaint(hwnd, &mut ps);
            render_msg(hwnd);
            w32::EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        w32::WM_MOUSEMOVE => {
            MSG_STATE.with(|s| {
                if let Ok(mut b) = s.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if shell::mouse_move(hwnd, &mut st.ui, lp) {
                            shell::invalidate(hwnd);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        w32::WM_MOUSELEAVE => {
            MSG_STATE.with(|s| {
                if let Ok(mut b) = s.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.ui.mouse_inside = false;
                        shell::invalidate(hwnd);
                    }
                }
            });
            LRESULT(0)
        }
        w32::WM_LBUTTONDOWN => {
            MSG_STATE.with(|s| {
                if let Ok(mut b) = s.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        shell::mouse_down(&mut st.ui, lp);
                        w32::SetCapture(hwnd);
                        shell::invalidate(hwnd);
                    }
                }
            });
            LRESULT(0)
        }
        w32::WM_LBUTTONUP => {
            MSG_STATE.with(|s| {
                if let Ok(mut b) = s.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        shell::mouse_up(&mut st.ui, lp);
                        w32::ReleaseCapture();
                        shell::invalidate(hwnd);
                    }
                }
            });
            LRESULT(0)
        }
        w32::WM_CAPTURECHANGED => {
            MSG_STATE.with(|s| {
                if let Ok(mut b) = s.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.ui.lbutton_down {
                            st.ui.lbutton_down = false;
                            st.ui.press_target = None;
                            st.ui.release_pending = false;
                            shell::invalidate(hwnd);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        w32::WM_SIZE => {
            shell::apply_rounded_corners(hwnd);
            MSG_STATE.with(|s| {
                if let Ok(mut b) = s.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.ui.on_resize();
                    }
                }
            });
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_DPICHANGED => {
            let rc = lp.0 as *const RECT;
            if !rc.is_null() {
                let r = *rc;
                w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), r.left, r.top, r.right - r.left, r.bottom - r.top, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
            }
            MSG_STATE.with(|s| {
                if let Ok(mut b) = s.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.ui.on_resize();
                        st.relayout(true);
                    }
                }
            });
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_SHOWWINDOW => {
            if wp.0 != 0 {
                MSG_STATE.with(|s| {
                    if let Ok(mut b) = s.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.ui.gfx.recommit_composition();
                            st.ui.on_resize();
                            shell::invalidate(hwnd);
                        }
                    }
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
        w32::WM_KEYDOWN => {
            let vk = wp.0 as u32;
            if vk == w32::VK_RETURN {
                if let Some(res) = default_result_of() {
                    MSG_STATE.with(|s| {
                        if let Ok(mut b) = s.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.choose(res);
                            }
                        }
                    });
                    shell::invalidate(hwnd);
                }
            } else if vk == w32::VK_ESCAPE {
                let cancel = MSG_STATE.with(|s| s.try_borrow().ok().and_then(|b| b.as_ref().map(|st| st.cancel_result)));
                if let Some(res) = cancel {
                    MSG_STATE.with(|s| {
                        if let Ok(mut b) = s.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.choose(res);
                            }
                        }
                    });
                    shell::invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        w32::WM_CLOSE => {
            let info = MSG_STATE.with(|s| {
                let mut b = match s.try_borrow_mut() {
                    Ok(b) => b,
                    Err(_) => return None,
                };
                let st = b.as_mut()?;
                st.cancel();
                let res = st.finish?;
                Some((st.owner, res, st.pre_close.take()))
            });
            if let Some((owner, res, pre_close)) = info {
                if let Some(cb) = pre_close {
                    cb(res);
                }
                MSG_RESULT.with(|c| c.set(Some(res)));
                unsafe {
                    activate_owner_before_destroy(owner);
                    w32::DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        w32::WM_DESTROY => {
            // 只清理弹窗状态；属主窗口的启用与焦点恢复延后到弹窗完全销毁之后，
            // 避免关闭弹窗（尤其选择最小化到托盘/直接退出时）属主窗口在弹窗仍显示时被激活而闪一下。
            MSG_STATE.with(|s| {
                if let Ok(mut b) = s.try_borrow_mut() {
                    let _ = b.take();
                }
            });
            LRESULT(0)
        }
        _ => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 与软件整体风格一致的消息 / 确认弹窗（阻塞当前调用，直到用户选择）。
/// buttons 按从左到右排列；default_idx 为按 Enter 触发的按钮；cancel_result 为 Esc / 关闭按钮的结果。
pub fn message(owner: HWND, title: &str, body: &str, kind: MsgKind, buttons: Vec<MsgButton>, default_idx: usize, cancel_result: i32) -> i32 {
    message_impl(owner, title, body, kind, buttons, default_idx, cancel_result, None)
}

/// 与 message 相同，但在销毁弹窗之前先执行 pre_close(result)，用于关闭主窗口流程中先隐藏主窗口再关闭弹窗，避免闪屏。
pub fn message_before_destroy(owner: HWND, title: &str, body: &str, kind: MsgKind, buttons: Vec<MsgButton>, default_idx: usize, cancel_result: i32, pre_close: fn(i32)) -> i32 {
    message_impl(owner, title, body, kind, buttons, default_idx, cancel_result, Some(pre_close))
}

fn message_impl(owner: HWND, title: &str, body: &str, kind: MsgKind, buttons: Vec<MsgButton>, default_idx: usize, cancel_result: i32, pre_close: Option<fn(i32)>) -> i32 {
    shell::register_class(CLASS_MSG, msg_wnd_proc, windows::Win32::UI::WindowsAndMessaging::HICON(std::ptr::null_mut()), false);
    let scale = if owner.0.is_null() { 1.0 } else { shell::dpi_scale(owner) };
    let style = w32::WS_POPUP | w32::WS_CLIPCHILDREN;
    let pw = (MSG_W * scale).round() as i32;
    let ph = (200.0 * scale).round() as i32;
    let (cx, cy) = shell::centered_rect(pw, ph, owner, scale);
    let hwnd = shell::create_window(CLASS_MSG, title, style, 0, cx, cy, pw, ph, owner);
    if hwnd.0.is_null() {
        return cancel_result;
    }
    let mut ui = match Ui::new(hwnd) {
        Ok(u) => u,
        Err(_) => {
            unsafe {
                w32::DestroyWindow(hwnd);
            }
            return cancel_result;
        }
    };
    let settings = mainwin::settings_clone();
    let theme = Theme::from_settings(&settings);
    ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
    ui.reduce_motion = settings.reduce_motion;
    let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
    MSG_RESULT.with(|c| c.set(None));
    let st = MsgState {
        hwnd,
        owner,
        ui,
        theme,
        title: title.to_string(),
        body: body.to_string(),
        kind,
        buttons,
        default_idx,
        cancel_result,
        t0: ui::now_ms(),
        entrance_anchor,
        anim_on: false,
        finish: None,
        pre_close,
    };
    MSG_STATE.with(|s| *s.borrow_mut() = Some(st));
    MSG_STATE.with(|s| {
        if let Ok(mut b) = s.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.relayout(true);
            }
        }
    });
    unsafe {
        if !owner.0.is_null() {
            w32::EnableWindow(owner, 0);
        }
        w32::ShowWindow(hwnd, w32::SW_SHOW);
        w32::SetForegroundWindow(hwnd);
        w32::SetFocus(hwnd);
    }
    shell::invalidate(hwnd);
    // 局部模态消息循环：等待弹窗自身销毁后再把结果返回给调用方
    let mut last_frame = std::time::Instant::now();
    let mut last_ecg = std::time::Instant::now();
    let mut anim_active = false;
    loop {
        if MSG_RESULT.with(|c| c.get()).is_some() {
            break;
        }
        let mut quit = false;
        let mut had = false;
        for _ in 0..8 {
            let mut m: windows::Win32::UI::WindowsAndMessaging::MSG = unsafe { std::mem::zeroed() };
            let has = unsafe { w32::PeekMessageW(&mut m, HWND(std::ptr::null_mut()), 0, 0, w32::PM_REMOVE) };
            if has == 0 {
                break;
            }
            had = true;
            if m.message == w32::WM_QUIT {
                quit = true;
                break;
            }
            unsafe {
                w32::TranslateMessage(&m);
                w32::DispatchMessageW(&m);
            }
            shell::paint_anim_frame_if_due(&mut last_frame, &mut anim_active);
        }
        if quit {
            break;
        }
        shell::paint_anim_frame_if_due(&mut last_frame, &mut anim_active);
        // 弹窗是局部模态循环，主循环此时暂停；同步驱动主窗口的心电图层，避免弹出确认框时心电图停住
        mainwin::ecg_tick_if_due(&mut last_ecg);
        if !had {
            let wait_ms = shell::anim_wait_timeout_ms(&last_frame, anim_active)
                .min(mainwin::ecg_wait_timeout_ms(&last_ecg));
            unsafe {
                w32::MsgWaitForMultipleObjects(0, std::ptr::null(), 0, wait_ms, w32::QS_ALLINPUT);
            }
        }
    }
    let result = MSG_RESULT.with(|c| c.get()).unwrap_or(cancel_result);
    // 若因退出消息提前结束，确保弹窗和属主状态被清理
    if unsafe { w32::IsWindow(hwnd) } != 0 {
        unsafe {
            w32::DestroyWindow(hwnd);
        }
    }
    // 弹窗已完全销毁后再恢复属主窗口可用；不主动激活属主，交由调用方按后续动作决定是否恢复焦点
    if !owner.0.is_null() && unsafe { w32::IsWindow(owner) } != 0 {
        unsafe {
            w32::EnableWindow(owner, 1);
        }
    }
    let _ = ui::now_ms;
    result
}

/// 销毁弹窗前恢复属主窗口可用并切回属主。
/// 弹窗销毁时若属主仍处于禁用状态（EnableWindow(0)），Windows 会转而激活下一个应用窗口，
/// 导致该应用短暂盖住主界面（用户看到“主界面闪一下”）；因此必须先恢复属主再销毁弹窗。
unsafe fn activate_owner_before_destroy(owner: HWND) {
    if owner.0.is_null() || w32::IsWindow(owner) == 0 {
        return;
    }
    w32::EnableWindow(owner, 1);
    if w32::IsWindowVisible(owner) != 0 {
        w32::SetForegroundWindow(owner);
    }
}

/// 弹窗关闭且主窗口需要继续停留时，在弹窗完全销毁后恢复属主焦点（避免关闭瞬间闪烁）。
pub fn restore_focus(owner: HWND) {
    if !owner.0.is_null() && unsafe { w32::IsWindow(owner) } != 0 {
        unsafe {
            if w32::IsWindowVisible(owner) != 0 {
                w32::SetForegroundWindow(owner);
            }
        }
    }
}

// ---------- 跨线程弹窗桥接（后台关闭线程请求主窗口显示主题化“强制关闭确认”） ----------
pub const WM_APP_ASK_FORCE: u32 = w32::WM_APP + 23;

static UI_OWNER_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static NEXT_FORCE_REQ_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static FORCE_REQS: std::sync::Mutex<Vec<(u64, ForceAskMsg)>> = std::sync::Mutex::new(Vec::new());

struct ForceAskMsg {
    title: String,
    body: String,
    slot: std::sync::Arc<(std::sync::Mutex<Option<i32>>, std::sync::Condvar)>,
}

pub fn register_owner_window(hwnd: HWND) {
    UI_OWNER_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
}

pub fn unregister_owner_window() {
    UI_OWNER_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
    // 主窗口销毁后不会再处理弹窗请求，清空队列让等待线程尽快退出，避免请求对象滞留
    FORCE_REQS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// 后台线程调用：把弹窗请求投递到主窗口线程并等待结果；无可用 UI 时返回 None（调用方可回退原生提示）。
pub fn ask_force_close_from_thread(title: &str, body: &str) -> Option<i32> {
    let raw = UI_OWNER_HWND.load(std::sync::atomic::Ordering::Relaxed);
    if raw == 0 {
        return None;
    }
    let slot = std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
    let req = ForceAskMsg { title: title.to_string(), body: body.to_string(), slot: slot.clone() };
    let id = NEXT_FORCE_REQ_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    FORCE_REQS.lock().unwrap_or_else(|e| e.into_inner()).push((id, req));
    let ok = unsafe { w32::PostMessageW(HWND(raw as *mut std::ffi::c_void), WM_APP_ASK_FORCE, WPARAM(0), LPARAM(id as isize)) };
    if ok == 0 {
        let mut q = FORCE_REQS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = q.iter().position(|(rid, _)| *rid == id) {
            q.remove(pos);
        }
        return None;
    }
    let (lock, cv) = &*slot;
    let mut g = lock.lock().ok()?;
    loop {
        if let Some(v) = *g {
            return Some(v);
        }
        let (ng, wait) = cv.wait_timeout(g, std::time::Duration::from_millis(250)).ok()?;
        g = ng;
        if wait.timed_out() {
            let now = UI_OWNER_HWND.load(std::sync::atomic::Ordering::Relaxed);
            if now == 0 || unsafe { w32::IsWindow(HWND(now as *mut std::ffi::c_void)) } == 0 {
                return Some(w32::IDNO);
            }
        }
    }
}

/// 主窗口过程收到 WM_APP_ASK_FORCE 后调用：显示主题化确认框并把结果回传给后台线程。
pub unsafe fn handle_force_ask_message(hwnd: HWND, lp: LPARAM) -> LRESULT {
    if lp.0 == 0 {
        return LRESULT(0);
    }
    let req = {
        let mut q = FORCE_REQS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = q.iter().position(|(rid, _)| *rid as isize == lp.0) else {
            return LRESULT(0);
        };
        q.remove(pos).1
    };
    let res = message(
        hwnd,
        &req.title,
        &req.body,
        MsgKind::Warning,
        vec![
            MsgButton { label: t("保留应用"), kind: BtnKind::Secondary, result: w32::IDNO },
            MsgButton { label: t("强制结束"), kind: BtnKind::Danger, result: w32::IDYES },
        ],
        0,
        w32::IDNO,
    );
    restore_focus(hwnd);
    let (lock, cv) = &*req.slot;
    if let Ok(mut g) = lock.lock() {
        *g = Some(res);
        cv.notify_all();
    }
    LRESULT(0)
}