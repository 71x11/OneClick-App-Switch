// 更新弹窗：检测到新版本后直接在当前窗口下载最新版，并显示下载进度
#![allow(dead_code)]
use crate::gfx::{HAlign, Rect, VAlign};
use crate::l10n::{t, tf};
use crate::mainwin;
use crate::shell::{self, CapCmd};
use crate::theme::{self, Theme};
use crate::ui::{self, BtnIcon, BtnKind, Ui};
use crate::update::{self, UpdateInfo};
use crate::w32;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

const CLASS_UPDATE: &str = "OneClickAppsRustUpdate";
const WIN_W: f32 = 560.0;
const WIN_H: f32 = 384.0;
const WM_APP_DL_PROGRESS: u32 = w32::WM_APP + 30;
const WM_APP_DL_DONE: u32 = w32::WM_APP + 31;

const PH_IDLE: u8 = 0;
const PH_RUNNING: u8 = 1;
const PH_DONE: u8 = 2;
const PH_ERR: u8 = 3;
const PH_CANCELLED: u8 = 4;

#[derive(Clone, Default)]
struct DownloadShared {
    phase: u8,
    downloaded: u64,
    total: Option<u64>,
    error: String,
    path: String,
}

enum UpdateAction {
    OpenUrl(String),
    OpenFolder(PathBuf),
    Install(PathBuf),
}

struct UpdateState {
    hwnd: HWND,
    owner: HWND,
    ui: Ui,
    theme: Theme,
    info: UpdateInfo,
    target_name: String,
    t0: u64,
    entrance_anchor: (f32, f32),
    anim_on: bool,
    request_close: bool,
    shared: Arc<Mutex<DownloadShared>>,
    cancel: Arc<AtomicBool>,
    downloading: bool,
    cancelled: bool,
    error: Option<String>,
    open_error: Option<String>,
    install_error: Option<String>,
    done_path: Option<PathBuf>,
    pending_action: Option<UpdateAction>,
}

thread_local! {
    static STATE: RefCell<Option<UpdateState>> = const { RefCell::new(None) };
    static WIN: Cell<isize> = const { Cell::new(0) };
}

fn with_state<R>(f: impl FnOnce(&mut UpdateState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        b.as_mut().map(f)
    })
}

fn sanitize_filename(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    let cleaned = out.trim().trim_matches('.').to_string();
    cleaned
}

fn target_filename(info: &UpdateInfo) -> String {
    if let Some(n) = &info.asset_name {
        let s = sanitize_filename(n);
        if !s.is_empty() {
            return s;
        }
    }
    if let Some(url) = &info.download_url {
        if let Some(last) = url.rsplit('/').next() {
            let base = last.split('?').next().unwrap_or(last);
            let s = sanitize_filename(base);
            if !s.is_empty() {
                return s;
            }
        }
    }
    format!("OneClick App Switch-v{}.exe", info.version)
}

fn downloads_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let d = PathBuf::from(profile).join("Downloads");
        if d.exists() || std::fs::create_dir_all(&d).is_ok() {
            return d;
        }
    }
    crate::config::config_directory()
}

fn unique_download_path(dest: PathBuf) -> PathBuf {
    if !dest.exists() {
        return dest;
    }
    let parent = dest.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("download").to_string();
    let ext = dest.extension().and_then(|s| s.to_str()).map(|s| format!(".{}", s)).unwrap_or_default();
    for i in 1..10000u32 {
        let cand = parent.join(format!("{} ({}){}", stem, i, ext));
        if !cand.exists() {
            return cand;
        }
    }
    dest
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

pub fn open(owner: HWND, info: UpdateInfo) -> Result<HWND, String> {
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
    shell::register_class(CLASS_UPDATE, wnd_proc, windows::Win32::UI::WindowsAndMessaging::HICON(std::ptr::null_mut()), false);
    let settings = mainwin::settings_clone();
    let theme = Theme::from_settings(&settings);
    let style = w32::WS_POPUP | w32::WS_CLIPCHILDREN;
    let title = t("发现新版本");
    let scale = shell::dpi_scale(owner);
    let pw = (WIN_W * scale).round() as i32;
    let ph = (WIN_H * scale).round() as i32;
    let (cx, cy) = shell::centered_rect(pw, ph, owner, scale);
    let hwnd = shell::create_window(CLASS_UPDATE, &title, style, 0, cx, cy, pw, ph, owner);
    if hwnd.0.is_null() {
        return Err(t("创建更新窗口失败"));
    }
    let mut ui = Ui::new(hwnd)?;
    ui.theme_is_acrylic = shell::apply_backdrop(hwnd, &theme);
    ui.reduce_motion = settings.reduce_motion;
    let entrance_anchor = shell::cursor_entrance_anchor(hwnd, ui.width, ui.height);
    let target_name = target_filename(&info);
    let st = UpdateState {
        hwnd,
        owner,
        ui,
        theme,
        info,
        target_name,
        t0: ui::now_ms(),
        entrance_anchor,
        anim_on: false,
        request_close: false,
        shared: Arc::new(Mutex::new(DownloadShared::default())),
        cancel: Arc::new(AtomicBool::new(false)),
        downloading: false,
        cancelled: false,
        error: None,
        open_error: None,
        install_error: None,
        done_path: None,
        pending_action: None,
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

impl UpdateState {
    fn sync_download(&mut self) -> DownloadShared {
        let dl = self.shared.lock().map(|g| g.clone()).unwrap_or_default();
        if self.downloading && dl.phase != PH_RUNNING {
            self.downloading = false;
            match dl.phase {
                PH_DONE => {
                    self.error = None;
                    self.open_error = None;
                    self.cancelled = false;
                    if !dl.path.is_empty() {
                        self.done_path = Some(PathBuf::from(&dl.path));
                    }
                }
                PH_CANCELLED => {
                    self.error = None;
                    self.cancelled = true;
                }
                PH_ERR => {
                    self.cancelled = false;
                    self.error = Some(if dl.error.is_empty() { t("下载失败").to_string() } else { dl.error.clone() });
                }
                _ => {}
            }
        }
        dl
    }

    fn begin_download(&mut self) {
        if self.downloading {
            return;
        }
        let Some(url) = self.info.download_url.clone() else { return };
        let dir = downloads_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.error = Some(tf("无法创建下载目录：{0}", &[e.to_string()]));
            self.open_error = None;
            self.cancelled = false;
            self.done_path = None;
            return;
        }
        let dest = unique_download_path(dir.join(&self.target_name));
        let part = part_path(&dest);
        let shared = Arc::new(Mutex::new(DownloadShared {
            phase: PH_RUNNING,
            downloaded: 0,
            total: self.info.asset_size,
            error: String::new(),
            path: String::new(),
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        self.shared = shared.clone();
        self.cancel = cancel.clone();
        self.downloading = true;
        self.cancelled = false;
        self.error = None;
        self.open_error = None;
        self.install_error = None;
        self.done_path = None;
        let hwnd_raw = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
            let shared_cb = shared.clone();
            let cancel_thread = cancel.clone();
            let part_thread = part.clone();
            let mut last_post: Option<Instant> = None;
            let res = update::download_file(&url, &part, &cancel, |downloaded, total| {
                if let Ok(mut s) = shared_cb.lock() {
                    s.downloaded = downloaded;
                    if let Some(t) = total {
                        s.total = Some(t);
                    }
                }
                let now = Instant::now();
                let should_post = match last_post {
                    None => true,
                    Some(prev) => now.duration_since(prev) >= Duration::from_millis(60),
                };
                if should_post {
                    last_post = Some(now);
                    unsafe {
                        w32::PostMessageW(hwnd, WM_APP_DL_PROGRESS, WPARAM(0), LPARAM(0));
                    }
                }
            });
            let mut final_path = String::new();
            let mut final_error = String::new();
            let mut phase = PH_DONE;
            match res {
                Ok(()) => {
                    if cancel_thread.load(Ordering::Relaxed) {
                        let _ = std::fs::remove_file(&part_thread);
                        phase = PH_CANCELLED;
                    } else {
                        match std::fs::rename(&part_thread, &dest) {
                            Ok(_) => final_path = dest.to_string_lossy().to_string(),
                            Err(e) => {
                                let _ = std::fs::remove_file(&part_thread);
                                phase = PH_ERR;
                                final_error = format!("{}{}", t("保存下载文件失败："), e);
                            }
                        }
                    }
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&part_thread);
                    if cancel_thread.load(Ordering::Relaxed) {
                        phase = PH_CANCELLED;
                    } else {
                        phase = PH_ERR;
                        final_error = e;
                    }
                }
            }
            if let Ok(mut s) = shared.lock() {
                s.phase = phase;
                s.path = final_path;
                if !final_error.is_empty() {
                    s.error = final_error;
                }
            }
            unsafe {
                w32::PostMessageW(hwnd, WM_APP_DL_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn frame(&mut self) {
        let now = ui::now_ms();
        let dl = self.sync_download();
        let cancel_requested = self.cancel.load(Ordering::Relaxed);
        self.ui.begin_frame(None);
        let theme = self.theme.clone();
        let hwnd = self.hwnd;
        let w = self.ui.width;
        let h = self.ui.height;
        shell::draw_window_background(&mut self.ui, &theme);
        shell::draw_glow(&mut self.ui, &theme, w - 60.0, 30.0, 190.0, theme.glow1);
        shell::draw_glow(&mut self.ui, &theme, 30.0, h - 20.0, 170.0, theme.glow2);
        let reduce = self.ui.reduce_motion;
        let (es, eo) = self.ui.entrance_scale_alpha(now, self.t0, reduce);
        self.ui.gfx.push_entrance(self.entrance_anchor.0, self.entrance_anchor.1, es, eo);
        let cap_title = t("发现新版本");
        if shell::caption(&mut self.ui, hwnd, &cap_title, false, false, theme::TEXT_SECONDARY) == CapCmd::Close { self.request_close = true }

        let x = 24.0;
        let tw = w - 48.0;
        let y = shell::CAPTION_H + 12.0;
        let head_title = t("发现新版本");
        self.ui.gfx.draw_text_in(Rect::new(x, y, tw, 30.0), &head_title, 23.0, 700, theme::TEXT_PRIMARY, HAlign::Left, VAlign::Center, false, true);
        let cur = update::current_version().to_string();
        let sub = tf("当前版本 v{0}", &[cur]);
        self.ui.gfx.draw_text_in(Rect::new(x, y + 30.0, tw, 18.0), &sub, 12.0, 400, theme::TEXT_SLATE, HAlign::Left, VAlign::Center, false, true);

        let card_y = shell::CAPTION_H + 62.0;
        let card_h = (h - card_y - 20.0).max(220.0);
        self.ui.card(&theme, Rect::new(x, card_y, tw, card_h), 20.0);
        let ix = x + 18.0;
        let iw = tw - 36.0;
        let mut cy = card_y + 16.0;
        let version_lbl = tf("发现新版本 v{0}", std::slice::from_ref(&self.info.version));
        self.ui.gfx.draw_text_in(Rect::new(ix, cy, iw, 24.0), &version_lbl, 17.0, 700, theme.accent, HAlign::Left, VAlign::Center, false, true);
        cy += 28.0;
        let has_direct = self.info.download_url.is_some();
        let desc = if has_direct {
            t("点击“下载最新版”即可下载安装包；下载完成后点击“确认安装更新”，会自动替换当前版本并重新启动。").to_string()
        } else {
            t("此发布没有可直接下载的 .exe 程序，请点击“打开下载页面”手动选择文件。").to_string()
        };
        let (_, dh) = self.ui.wrapped_size(&desc, 12.5, 400, iw);
        let desc_h = dh.max(18.0);
        self.ui.gfx.draw_text_in(Rect::new(ix, cy, iw, desc_h + 2.0), &desc, 12.5, 400, theme::TEXT_SLATE, HAlign::Left, VAlign::Top, true, false);
        cy += desc_h + 10.0;

        // ===== 进度区 =====
        let total = dl.total.filter(|t| *t > 0);
        let done = self.done_path.is_some();
        let has_err = self.error.is_some() || self.open_error.is_some() || self.install_error.is_some();
        let status_left = if self.install_error.is_some() {
            t("安装失败").to_string()
        } else if self.open_error.is_some() {
            t("打开失败").to_string()
        } else if self.error.is_some() {
            t("下载失败").to_string()
        } else if done {
            t("下载完成").to_string()
        } else if self.downloading {
            if cancel_requested { t("正在取消…").to_string() } else { t("正在下载…").to_string() }
        } else if self.cancelled {
            t("已取消下载").to_string()
        } else {
            t("准备就绪").to_string()
        };
        let (frac_target, right_label) = if done {
            (1.0f32, "100%".to_string())
        } else if let Some(tot) = total {
            let f = (dl.downloaded as f32 / tot as f32).clamp(0.0, 1.0);
            (
                f,
                format!("{:.0}%  {:.1} MB / {:.1} MB", f * 100.0, dl.downloaded as f64 / 1_048_576.0, tot as f64 / 1_048_576.0),
            )
        } else if self.downloading {
            self.ui.request_anim();
            let phase = (now % 1100) as f32 / 1100.0;
            let pulse = 0.12 + 0.38 * (phase * std::f32::consts::PI).sin().abs();
            let label = if dl.downloaded > 0 {
                format!("{:.1} MB", dl.downloaded as f64 / 1_048_576.0)
            } else {
                "0%".to_string()
            };
            (pulse, label)
        } else if dl.downloaded > 0 {
            (0.0f32, format!("{:.1} MB", dl.downloaded as f64 / 1_048_576.0))
        } else {
            (0.0f32, "0%".to_string())
        };
        // 进度条宽度平滑追赶实际比例，下载回调跳跃时也不会生硬跳变
        let frac = if reduce {
            frac_target
        } else {
            self.ui.anim_to(ui::wid("upd_frac"), frac_target, 0.085)
        };
        let lh = self.ui.line_h(12.0, 600).max(16.0);
        let status_col = if has_err { theme::DANGER } else if done { theme.accent } else { theme::TEXT_SLATE };
        self.ui.gfx.draw_text_in(Rect::new(ix, cy, iw * 0.45, lh + 2.0), &status_left, 12.0, 600, status_col, HAlign::Left, VAlign::Center, false, true);
        self.ui.gfx.draw_text_in(Rect::new(ix + iw * 0.45, cy, iw * 0.55, lh + 2.0), &right_label, 11.5, 400, theme::TEXT_SLATE, HAlign::Right, VAlign::Center, false, true);
        let bar_y = cy + lh + 7.0;
        let bar_r = Rect::new(ix, bar_y, iw, 10.0);
        self.ui.gfx.fill_round_rect(bar_r, 5.0, theme::rgb(226, 232, 242));
        if frac > 0.0 {
            let fw = (iw * frac).clamp(6.0, iw);
            self.ui.gfx.fill_round_rect(Rect::new(ix, bar_y, fw, 10.0), 5.0, theme.accent);
        }
        cy = bar_y + 10.0 + 12.0;

        // ===== 详情 / 错误信息 =====
        let buttons_y = card_y + card_h - 18.0 - 38.0;
        let detail_h = (buttons_y - 8.0 - cy).max(18.0);
        let (detail, dcol) = if let Some(e) = self.install_error.clone() {
            (e, theme::DANGER)
        } else if let Some(e) = self.open_error.clone() {
            (e, theme::DANGER)
        } else if let Some(e) = self.error.clone() {
            (e, theme::DANGER)
        } else if let Some(p) = &self.done_path {
            (
                tf("下载完成，已保存到：{0}\n点击“确认安装更新”会自动替换当前版本并重新启动。", &[p.to_string_lossy().to_string()]),
                theme.accent,
            )
        } else if self.cancelled {
            (t("已取消下载，可重新点击“下载最新版”。").to_string(), theme::TEXT_SLATE)
        } else if has_direct {
            (tf("下载文件：{0}", std::slice::from_ref(&self.target_name)), theme::TEXT_SLATE)
        } else {
            (String::new(), theme::TEXT_SLATE)
        };
        if !detail.is_empty() {
            self.ui.gfx.draw_text_in(Rect::new(ix, cy, iw, detail_h + 1.0), &detail, 12.0, 400, dcol, HAlign::Left, VAlign::Top, true, true);
        }

        // ===== 按钮区 =====
        let right = x + tw - 18.0;
        let close_lbl = t("关闭");
        let close_w = (self.ui.text_w(&close_lbl, 13.0, 600) + 30.0).max(76.0);
        if done {
            let install_lbl = t("确认安装更新");
            let install_w = (self.ui.text_w(&install_lbl, 13.0, 600) + 36.0).max(136.0);
            let install_r = Rect::new(right - install_w, buttons_y, install_w, 38.0);
            let open_lbl = t("打开所在文件夹");
            let open_w = (self.ui.text_w(&open_lbl, 13.0, 600) + 36.0).max(140.0);
            let open_r = Rect::new(install_r.x - 10.0 - open_w, buttons_y, open_w, 38.0);
            let close_r = Rect::new(open_r.x - 10.0 - close_w, buttons_y, close_w, 38.0);
            if self.ui.button_ex(&theme, ui::wid("upd_confirm_install"), install_r, &install_lbl, 13.0, BtnKind::Primary, BtnIcon::None, true, Some(&t("自动安装并替换当前版本，随后重新启动软件"))) {
                if let Some(p) = self.done_path.clone() {
                    self.install_error = None;
                    self.pending_action = Some(UpdateAction::Install(p));
                }
            }
            if self.ui.button_ex(&theme, ui::wid("upd_open_folder"), open_r, &open_lbl, 13.0, BtnKind::Secondary, BtnIcon::None, true, None) {
                if let Some(p) = self.done_path.clone() {
                    let folder = p.parent().map(|f| f.to_path_buf()).unwrap_or(p);
                    self.open_error = None;
                    self.pending_action = Some(UpdateAction::OpenFolder(folder));
                }
            }
            if self.ui.button_ex(&theme, ui::wid("upd_close"), close_r, &close_lbl, 13.0, BtnKind::Secondary, BtnIcon::None, true, None) {
                self.request_close = true;
            }
        } else {
            let page_lbl = t("打开下载页面");
            let sec_label = if self.downloading {
                if cancel_requested { t("正在取消…") } else { t("取消下载") }.to_string()
            } else {
                page_lbl.clone()
            };
            let pri_label = if self.downloading {
                t("正在下载…").to_string()
            } else if self.error.is_some() || self.cancelled {
                t("重试下载").to_string()
            } else {
                t("下载最新版").to_string()
            };
            let sec_w = (self.ui.text_w(&sec_label, 13.0, 600) + 32.0).max(112.0);
            let pri_w = (self.ui.text_w(&pri_label, 13.0, 600) + 36.0).max(132.0);
            let pri_r = Rect::new(right - pri_w, buttons_y, pri_w, 38.0);
            let sec_r = Rect::new(pri_r.x - 10.0 - sec_w, buttons_y, sec_w, 38.0);
            let close_r = Rect::new(sec_r.x - 10.0 - close_w, buttons_y, close_w, 38.0);
            if self.ui.button_ex(&theme, ui::wid("upd_close"), close_r, &close_lbl, 13.0, BtnKind::Secondary, BtnIcon::None, true, None) {
                self.request_close = true;
            }
            if self.downloading {
                let can_cancel = !cancel_requested;
                if self.ui.button_ex(&theme, ui::wid("upd_cancel"), sec_r, &sec_label, 13.0, BtnKind::Secondary, BtnIcon::None, can_cancel, Some(&t("停止下载并删除未完成的临时文件"))) {
                    self.cancel.store(true, Ordering::Relaxed);
                    shell::invalidate(hwnd);
                }
            } else if self.ui.button_ex(&theme, ui::wid("upd_page"), sec_r, &sec_label, 13.0, BtnKind::Secondary, BtnIcon::None, true, Some(&t("在浏览器中打开 GitHub Releases 发布页"))) {
                self.open_error = None;
                self.pending_action = Some(UpdateAction::OpenUrl(self.info.url.clone()));
            }
            let pri_tip = if !has_direct {
                Some(t("此发布没有可直接下载的 .exe 程序"))
            } else {
                Some(t("直接下载最新版安装包到“下载”文件夹"))
            };
            let pri_enabled = has_direct && !self.downloading;
            if self.ui.button_ex(&theme, ui::wid("upd_download"), pri_r, &pri_label, 13.0, BtnKind::Primary, BtnIcon::None, pri_enabled, pri_tip.as_deref()) {
                self.begin_download();
            }
        }

        let animating = self.ui.end_frame();
        shell::apply_cursor(&mut self.ui);
        shell::update_anim_timer(hwnd, animating, self.ui.fast_anim_active(), &mut self.anim_on);
    }
}

fn render(hwnd: HWND) {
    let (mut close, action) = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return (false, None),
        };
        let Some(st) = b.as_mut() else { return (false, None) };
        st.frame();
        (st.request_close, st.pending_action.take())
    });
    let mut exit_after_install = false;
    if let Some(act) = action {
        match act {
            UpdateAction::OpenUrl(url) => {
                if crate::diag::open_with_default(&url).is_err() {
                    with_state(|st| {
                        st.open_error = Some(tf("无法打开：{0}", std::slice::from_ref(&url)));
                    });
                    shell::invalidate(hwnd);
                }
            }
            UpdateAction::OpenFolder(folder) => {
                let p = folder.to_string_lossy().to_string();
                if crate::diag::open_with_default(&p).is_err() {
                    with_state(|st| {
                        st.open_error = Some(tf("无法打开：{0}", std::slice::from_ref(&p)));
                    });
                    shell::invalidate(hwnd);
                }
            }
            UpdateAction::Install(path) => match update::start_install(&path) {
                Ok(()) => {
                    crate::diag::log("自动安装更新：用户确认安装，主程序即将退出并替换为新版");
                    close = true;
                    exit_after_install = true;
                }
                Err(e) => {
                    with_state(|st| {
                        st.install_error = Some(e);
                    });
                    shell::invalidate(hwnd);
                }
            },
        }
    }
    if close {
        unsafe {
            w32::DestroyWindow(hwnd);
        }
    }
    if exit_after_install {
        mainwin::exit_for_update();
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
            let w = STATE.with(|s| s.borrow().as_ref().map(|st| st.ui.width).unwrap_or(WIN_W));
            let ex = shell::caption_excludes(w, false);
            shell::hit_test(hwnd, lp, false, &ex)
        }
        w32::WM_PAINT => {
            let mut ps = std::mem::zeroed();
            w32::BeginPaint(hwnd, &mut ps);
            render(hwnd);
            w32::EndPaint(hwnd, &ps);
            LRESULT(0)
        }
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
        w32::WM_TIMER => {
            if wp.0 == shell::TIMER_ANIM {
                shell::anim_invalidate(hwnd);
            }
            LRESULT(0)
        }
        x if x == WM_APP_DL_PROGRESS || x == WM_APP_DL_DONE => {
            shell::invalidate(hwnd);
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
            let info = STATE.with(|s| s.borrow_mut().take());
            if let Some(st) = info {
                st.cancel.store(true, Ordering::Relaxed);
                let mh = mainwin::hwnd();
                if !mh.0.is_null() {
                    shell::invalidate(mh);
                }
                let _ = st.owner;
            }
            WIN.with(|w| w.set(0));
            LRESULT(0)
        }
        _ => w32::DefWindowProcW(hwnd, msg, wp, lp),
    }
}