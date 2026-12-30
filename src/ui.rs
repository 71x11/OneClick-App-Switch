// 轻量立即模式 UI 工具包：按钮 / 开关 / 复选 / 滑块 / 滚动区 / 提示 / 动效
#![allow(clippy::too_many_arguments)]
use crate::gfx::{font_family_name, Gfx, HAlign, Rect, VAlign};
use crate::theme::{self, Color, Theme};
use crate::util::{from_wide, to_wide};
use crate::w32;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{HBRUSH, HDC, HFONT};
use windows::Win32::UI::WindowsAndMessaging::HMENU;

pub fn wid(name: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in name.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 缓动函数：先快后慢，末尾收得非常轻，让过渡更顺滑
pub fn ease_out_cubic(p: f32) -> f32 {
    let q = 1.0 - p.clamp(0.0, 1.0);
    1.0 - q * q * q
}

pub fn ease_out_quart(p: f32) -> f32 {
    let q = 1.0 - p.clamp(0.0, 1.0);
    1.0 - q * q * q * q
}

/// 独立窗口内容入场进度：约 200ms 内从 96.2% 放大到 100%，同时平滑淡入。
/// 开启“减少动效”时直接返回最终状态。
pub fn entrance_scale_alpha(now: u64, t0: u64, reduce_motion: bool, animating: &mut bool) -> (f32, f32) {
    if reduce_motion {
        return (1.0, 1.0);
    }
    let p = (now.saturating_sub(t0) as f32 / 200.0).clamp(0.0, 1.0);
    if p < 1.0 {
        *animating = true;
    }
    let e = ease_out_quart(p);
    (0.962 + 0.038 * e, e)
}

pub fn now_ms() -> u64 {
    // 用高精度单调时钟代替 GetTickCount64（后者在部分机器上只有约 15.6ms 粒度），
    // 避免入场、悬停、滚动等动画的进度按 15.6ms 台阶跳动造成肉眼可见的顿挫。
    use std::sync::OnceLock;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let t0 = START.get_or_init(std::time::Instant::now);
    (t0.elapsed().as_micros() / 1000) as u64 + 1000
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorKind {
    Arrow,
    Hand,
    SizeAll,
    IBeam,
}

// ---------------- 按钮 ----------------

#[derive(Clone, Copy, PartialEq)]
pub enum BtnKind {
    Primary,
    PrimarySmall,
    Info,
    Danger,
    DangerSmall,
    Secondary,
    SecondarySmall,
    SmallStart,
    SmallClose,
    Icon,
    Plain,
    Tab,
}

pub enum BtnIcon {
    None,
    Play,
    Stop,
    Glyph(char), // Segoe MDL2 字形
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SwitchKind {
    Main, // 44x24
    Item, // 32x18
    Row,  // 46x26（仅轨道）
}

#[derive(Default, Clone)]
pub struct ScrollState {
    pub cur: f32,
    pub target: f32,
    pub max: f32,
    pub viewport: f32,
    pub content: f32,
    pub horizontal: bool,
    pub last_active: u64,
    pub dragging: bool,
    pub grab: f32,
    pub bar_hover: bool,
    pub alpha: f32,
    pub last_bar: Rect,
    pub last_thumb: Rect,
}

pub struct Ui {
    pub gfx: Gfx,
    /// 当前窗口是否为前台激活窗口：失焦（例如被设置窗口覆盖）时不响应悬停高亮/呼吸动画，
    /// 避免后台窗口继续以高帧率重绘，与前台动画争抢绘制时间造成偶发卡顿。
    pub window_active: bool,
    pub hwnd: HWND,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    // 输入
    pub mouse: (f32, f32),
    pub mouse_inside: bool,
    pub lbutton_down: bool,
    pub press_target: Option<u64>,
    pub press_pos: (f32, f32),
    pub press_fresh: bool,
    pub release_pending: bool,
    pub release_pos: (f32, f32),
    pub wheel: f32,
    pub hover_id: Option<u64>,
    pub cursor: CursorKind,
    pub cursor_set: bool,
    /// 上一次真正调用 SetCursor 设置的光标类型；仅在类型变化或重新进入窗口时更新，
    /// 避免悬停动画逐帧重设同一光标导致系统动画光标（.ani）动画被反复打断而抖动
    pub applied_cursor: Option<CursorKind>,
    /// 是否有模态弹窗覆盖（覆盖后主界面不响应输入）
    pub blocked: bool,
    // 动画
    anims: HashMap<u64, f32>,
    hover_since: HashMap<u64, u64>,
    last_tick: Instant,
    dt: f32,
    pub animating: bool,
    /// 当前帧是否存在需要 60fps 流畅度的动画（入场、过渡、滚动、提示条等）；
    /// 仅悬停呼吸动画时可降到约 30fps，减少整窗持续重绘的 CPU/GPU 占用
    fast_anim: bool,
    // 滚动
    scrolls: HashMap<u64, ScrollState>,
    /// 当前滚动区命中裁剪：裁剪区域外的内容即使绘制出来（或绘制被裁剪）也不响应鼠标
    hit_clip_stack: Vec<Rect>,
    // 提示
    tip_candidate: Option<(u64, String)>,
    tip_id: Option<u64>,
    tip_since: u64,
    tip_text: String,
    tip_pos: (f32, f32),
    tip_alpha: f32,
    // 字体格式缓存大小
    pub theme_is_acrylic: bool,
    /// 减少动效：跳过悬停呼吸、按压缩放、平滑滚动、淡入淡出等动画
    pub reduce_motion: bool,
    /// 本帧登记的所有“鼠标悬停会改变外观/光标”的区域（逻辑坐标）。
    /// 下一次鼠标移动时先比较新旧位置命中的区域集合，集合没变就不必整窗重绘。
    hot_rects: Vec<Rect>,
}

impl Ui {
    pub fn new(hwnd: HWND) -> Result<Ui, String> {
        let gfx = Gfx::new(hwnd)?;
        let scale = gfx.scale;
        let width = gfx.width;
        let height = gfx.height;
        Ok(Ui {
            gfx,
            window_active: true,
            hwnd,
            width,
            height,
            scale,
            mouse: (-1000.0, -1000.0),
            mouse_inside: false,
            lbutton_down: false,
            press_target: None,
            press_pos: (0.0, 0.0),
            press_fresh: false,
            release_pending: false,
            release_pos: (0.0, 0.0),
            wheel: 0.0,
            hover_id: None,
            cursor: CursorKind::Arrow,
            cursor_set: false,
            applied_cursor: None,
            blocked: false,
            anims: HashMap::new(),
            hover_since: HashMap::new(),
            last_tick: Instant::now(),
            dt: 0.016,
            animating: false,
            fast_anim: false,
            scrolls: HashMap::new(),
            hit_clip_stack: Vec::new(),
            tip_candidate: None,
            tip_id: None,
            tip_since: 0,
            tip_text: String::new(),
            tip_pos: (0.0, 0.0),
            tip_alpha: 0.0,
            theme_is_acrylic: false,
            reduce_motion: false,
            hot_rects: Vec::new(),
        })
    }

    pub fn on_resize(&mut self) {
        self.gfx.resize();
        self.width = self.gfx.width;
        self.height = self.gfx.height;
        self.scale = self.gfx.scale;
    }

    pub fn begin_frame(&mut self, clear: Option<Color>) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.dt = dt.clamp(0.0, 0.08);
        self.last_tick = now;
        self.animating = false;
        self.fast_anim = false;
        self.hover_id = None;
        self.tip_candidate = None;
        self.hit_clip_stack.clear();
        self.hot_rects.clear();
        self.cursor = CursorKind::Arrow;
        self.cursor_set = false;
        unsafe {
            let active = crate::w32::GetForegroundWindow() == self.hwnd;
            if active != self.window_active {
                self.applied_cursor = None;
            }
            self.window_active = active;
        }
        self.gfx.begin(clear);
    }

    /// 入场缩放淡入（按 60fps 标记为需要正常帧率的动画）
    pub fn entrance_scale_alpha(&mut self, now: u64, t0: u64, reduce: bool) -> (f32, f32) {
        let mut anim = false;
        let (es, eo) = entrance_scale_alpha(now, t0, reduce, &mut anim);
        if anim {
            self.request_anim();
        }
        (es, eo)
    }

    /// 标记本帧有需要正常帧率的动画（区别于可以降帧的悬停呼吸动画）
    pub fn request_anim(&mut self) {
        self.animating = true;
        self.fast_anim = true;
    }

    /// 本帧结束后：是否仍有需要 60fps 的动画（仅悬停呼吸时为 false）
    pub fn fast_anim_active(&self) -> bool {
        self.animating && self.fast_anim
    }

    pub fn end_frame(&mut self) -> bool {
        // 提示条：延迟后平滑淡入并轻微放大，移开鼠标时柔和淡出（减少动效时直接显示/隐藏）
        let reduce = self.reduce_motion;
        if !self.window_active {
            self.tip_candidate = None;
            self.tip_id = None;
            self.tip_alpha = 0.0;
        }
        let now = now_ms();
        let delay = if reduce { 0 } else { 420 };
        let fade_ms = if reduce { 0.0 } else { 130.0 };
        if let Some((id, text)) = self.tip_candidate.clone() {
            if self.tip_id != Some(id) {
                self.tip_id = Some(id);
                self.tip_since = now;
                self.tip_text = text;
                self.tip_alpha = if reduce { 1.0 } else { 0.0 };
            } else if self.tip_text != text {
                self.tip_text = text;
            }
            // 悬停期间提示跟随鼠标更新位置；淡出时保留最后位置
            self.tip_pos = self.mouse;
            let elapsed = now.saturating_sub(self.tip_since);
            if elapsed < delay {
                self.request_anim();
            } else if reduce {
                self.tip_alpha = 1.0;
                self.draw_tooltip(1.0);
            } else {
                let p = ((elapsed - delay) as f32 / fade_ms).clamp(0.0, 1.0);
                let a = ease_out_cubic(p);
                self.tip_alpha = a;
                if p < 1.0 {
                    self.request_anim();
                }
                self.draw_tooltip(a);
            }
        } else if self.tip_id.is_some() {
            if reduce {
                self.tip_alpha = 0.0;
                self.tip_id = None;
            } else {
                let k = 1.0 - (-self.dt / 0.05).exp();
                self.tip_alpha -= self.tip_alpha * k;
                if self.tip_alpha <= 0.012 {
                    self.tip_alpha = 0.0;
                    self.tip_id = None;
                } else {
                    self.request_anim();
                    self.draw_tooltip(self.tip_alpha);
                }
            }
        }
        self.release_pending = false;
        self.press_fresh = false;
        if !self.lbutton_down && self.press_target.is_some() && !self.release_pending {
            self.press_target = None;
        }
        if !self.lbutton_down {
            for s in self.scrolls.values_mut() {
                s.dragging = false;
            }
        }
        self.gfx.end();
        // D2D HwndRenderTarget 会把整帧画面直接贴到窗口上，会盖住原生 EDIT 子控件；
        // 每帧结束后让属于本窗口的 EDIT 立即重绘，保证文字始终可见。
        refresh_edits(self.gfx.hwnd);
        self.animating
    }

    fn draw_tooltip(&mut self, alpha: f32) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.005 {
            return;
        }
        let text = self.tip_text.clone();
        if text.is_empty() {
            return;
        }
        let max_w = 360.0f32;
        let (tw, _) = self.gfx.measure(&text, 12.0, 400);
        let w = tw.min(max_w).max(30.0);
        // 高度按自动换行测量
        let h = self.measure_wrapped_height(&text, w, 12.0, 400);
        let pad_x = 10.0;
        let pad_y = 7.0;
        let bw = w + pad_x * 2.0;
        let bh = h + pad_y * 2.0;
        let (mx, my) = self.tip_pos;
        let mut x = mx + 14.0;
        let mut y = my + 20.0;
        if x + bw > self.width - 4.0 {
            x = self.width - bw - 4.0;
        }
        if x < 4.0 {
            x = 4.0;
        }
        if y + bh > self.height - 4.0 {
            y = my - bh - 8.0;
        }
        if y < 4.0 {
            y = 4.0;
        }
        let r = Rect::new(x, y, bw, bh);
        // 轻微从左上角放大 + 淡入，保持贴近鼠标的浮层感
        let s = 0.972 + 0.028 * alpha;
        if (s - 1.0).abs() > 0.0005 {
            self.gfx.push_scale_about(r.x, r.y + 8.0, s);
        }
        self.shadow(r, 8.0, 0.24 * alpha);
        // 参考 floating-ui：深色浮层 + 高对比浅色文字，靠近窗口边缘自动翻转/收拢
        self.gfx.fill_round_rect(r, 8.0, theme::with_a(theme::rgb(15, 23, 42), (255.0 * alpha) as u8));
        self.gfx.stroke_round_rect(r, 8.0, theme::with_a(theme::WHITE, (28.0 * alpha) as u8), 1.0);
        self.gfx.draw_text_in(Rect::new(x + pad_x, y + pad_y, w, h), &text, 12.0, 400, theme::with_a(theme::WHITE, (255.0 * alpha) as u8), HAlign::Left, VAlign::Top, true, false);
        if (s - 1.0).abs() > 0.0005 {
            self.gfx.pop_transform();
        }
    }

    fn measure_wrapped_height(&mut self, text: &str, width: f32, size: f32, weight: u32) -> f32 {
        // 用临时单行高度估算，逐行累加
        let mut lines = 0usize;
        for seg in text.split('\n') {
            let (sw, _) = self.gfx.measure(seg, size, weight);
            let n = ((sw / width.max(1.0)).ceil() as usize).max(1);
            lines += n;
        }
        let (_, lh) = self.gfx.measure("中Ay", size, weight);
        lh.max(size * 1.25) * lines.max(1) as f32
    }

    // ---------------- 命中与按压 ----------------

    /// 登记一个对悬停敏感的区域（手动 contains 命中的控件也用它参与鼠标移动判定）
    pub fn mark_hot(&mut self, r: Rect) {
        self.hot_rects.push(r);
    }

    /// 当前是否已有待显示/正在显示的悬停提示（提示位置跟随鼠标，需要正常重绘）
    pub fn tip_active(&self) -> bool {
        self.tip_id.is_some()
    }

    /// 上一次完整绘制时登记过悬停区域吗（首帧之前为空，不能跳过重绘）
    pub fn hot_ready(&self) -> bool {
        !self.hot_rects.is_empty()
    }

    /// 某个鼠标位置命中的悬停区域集合指纹：集合不变，外观/光标就不会变
    pub fn hot_signature(&self, x: f32, y: f32) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for (i, r) in self.hot_rects.iter().enumerate() {
            if r.contains(x, y) {
                h ^= (i as u64).wrapping_mul(0x9e3779b97f4a7c15);
                h = h.wrapping_mul(0x100000001b3);
                h = h.rotate_left(17);
            }
        }
        h
    }

    pub fn hover(&mut self, r: Rect) -> bool {
        self.hot_rects.push(r);
        if self.blocked || !self.mouse_inside || !self.window_active {
            return false;
        }
        if let Some(clip) = self.hit_clip_stack.last() {
            if !clip.contains(self.mouse.0, self.mouse.1) {
                return false;
            }
        }
        r.contains(self.mouse.0, self.mouse.1)
    }

    fn claim(&mut self, id: u64, hovered: bool) {
        if hovered && self.press_fresh && self.lbutton_down && self.press_target.is_none() {
            self.press_target = Some(id);
        }
    }

    /// 悬停呼吸缩放：悬停时“略微放大 → 缩回原大小”循环；移开后平滑回原大小
    pub fn breathe_scale(&mut self, id: u64, hovered: bool, hover_scale: f32) -> f32 {
        if self.reduce_motion {
            self.hover_since.remove(&id);
            return 1.0;
        }
        if !hovered {
            self.hover_since.remove(&id);
            if !self.window_active {
                // 窗口失焦（如被设置窗口覆盖）时直接归位，不再做回弹动画，
                // 避免后台窗口在入场动画期间继续占用绘制时间导致前台掉帧。
                self.anims.insert(id, 1.0);
                return 1.0;
            }
            return self.anim_to(id, 1.0, 0.06);
        }
        // 周期 900ms，从 1.0 平滑放大到 hover_scale，再缩回 1.0，反复循环
        let now = now_ms();
        let t0 = *self.hover_since.entry(id).or_insert(now);
        const PERIOD_MS: u64 = 900;
        let phase = (now.saturating_sub(t0) % PERIOD_MS) as f32 / PERIOD_MS as f32;
        let ease = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
        let s = 1.0 + (hover_scale - 1.0) * ease;
        self.anims.insert(id, s);
        // 悬停呼吸动画保持屏幕刷新率（60fps）满帧播放
        self.request_anim();
        s
    }

    /// 悬浮缩放：悬停时循环呼吸；按下缩小；移开后平滑回原大小
    pub fn press_scale(&mut self, id: u64, hovered: bool, hover_scale: f32) -> f32 {
        if self.reduce_motion {
            return 1.0;
        }
        let pressed = self.press_target == Some(id) && self.lbutton_down;
        if hovered && pressed {
            return self.anim_to(id, 0.96, 0.04);
        }
        if !self.window_active {
            self.hover_since.remove(&id);
            self.anims.insert(id, 1.0);
            return 1.0;
        }
        self.breathe_scale(id, hovered, hover_scale)
    }

    fn anim_to_impl(&mut self, id: u64, target: f32, tau: f32) -> f32 {
        let v = match self.anims.get(&id) {
            Some(v) => *v,
            None => {
                self.anims.insert(id, target);
                target
            }
        };
        if (v - target).abs() < 0.0015 {
            if v != target {
                self.anims.insert(id, target);
            }
            return target;
        }
        let k = 1.0 - (-self.dt / tau).exp();
        let nv = v + (target - v) * k;
        self.anims.insert(id, nv);
        self.request_anim();
        nv
    }

    pub fn anim_to(&mut self, id: u64, target: f32, tau: f32) -> f32 {
        if self.reduce_motion || !self.window_active {
            // 失焦窗口不做过渡动画：直接落到目标值，避免后台窗口归还悬停/提示动画时
            // 继续占用帧预算，与前台窗口的入场动画争抢绘制时间。
            self.anims.insert(id, target);
            return target;
        }
        self.anim_to_impl(id, target, tau)
    }

    /// 与 anim_to 相同，但即使窗口不是前台也继续平滑过渡（用于需要持续播放的常驻动画指标）
    pub fn anim_to_always(&mut self, id: u64, target: f32, tau: f32) -> f32 {
        if self.reduce_motion {
            self.anims.insert(id, target);
            return target;
        }
        self.anim_to_impl(id, target, tau)
    }

    pub fn anim_get(&self, id: u64, default: f32) -> f32 {
        self.anims.get(&id).copied().unwrap_or(default)
    }

    /// 清除某个前缀空间的动画缓存（如列表行删除后）
    pub fn forget_anim(&mut self, id: u64) {
        self.anims.remove(&id);
    }

    pub fn shadow(&self, r: Rect, radius: f32, alpha: f32) {
        // 用多层半透明圆角矩形模拟 WPF 的 DropShadowEffect（模糊 26、深度 6）
        let layers: [(f32, f32, f32); 5] = [(6.0, 2.0, 0.30), (4.0, 3.5, 0.28), (2.0, 5.0, 0.22), (0.0, 6.5, 0.14), (-1.0, 8.0, 0.08)];
        for (spread, dy, w) in layers {
            let rr = Rect::new(r.x - spread, r.y + dy - spread * 0.2, r.w + spread * 2.0, r.h + spread * 2.0);
            self.gfx.fill_round_rect(rr, radius + spread * 0.6, theme::rgba(30, 41, 59, (255.0 * alpha * w) as u8));
        }
    }

    pub fn card(&self, theme: &Theme, r: Rect, radius: f32) {
        self.shadow(r, radius, theme.shadow_alpha);
        self.gfx.fill_round_rect(r, radius, theme.card);
        self.gfx.stroke_round_rect(r, radius, theme.card_border, 1.0);
    }

    pub fn draw_glyph(&mut self, rect: Rect, glyph: char, size: f32, color: Color) {
        self.gfx.draw_glyph(rect, glyph, size, color);
    }

    // ---------------- 按钮 ----------------

    pub fn button(&mut self, theme: &Theme, id: u64, rect: Rect, label: &str, kind: BtnKind, icon: BtnIcon, enabled: bool, tooltip: Option<&str>) -> bool {
        let hovered = enabled && self.hover(rect);
        if hovered {
            self.hover_id = Some(id);
            self.cursor = CursorKind::Hand;
        }
        self.claim(id, hovered);
        let clicked = enabled && self.release_pending && self.press_target == Some(id) && self.hover(rect);
        let s = self.press_scale(id, hovered, 1.03);
        let pressed = self.press_target == Some(id) && self.lbutton_down && hovered;
        // 悬停/按下的明暗变化也做平滑过渡，避免颜色瞬间跳变
        let dim_target = if !enabled { 0.5 } else if pressed { 0.78 } else if hovered { 0.9 } else { 1.0 };
        let op = self.anim_to(id ^ 0x9E37_79B9_7F4A_7C15, dim_target, 0.055);
        let hv = match kind {
            BtnKind::Icon => self.anim_to(id ^ 0x1C0_9F00, if enabled && hovered { 1.0 } else { 0.0 }, 0.065),
            BtnKind::Plain => self.anim_to(id ^ 0x0F1A_1A00, if enabled && hovered { 1.0 } else { 0.0 }, 0.065),
            _ => 0.0,
        };

        self.paint_button_std(theme, rect, label, kind, icon, enabled, s, op, hv);
        if let Some(tp) = tooltip {
            if hovered {
                self.tip(id, true, tp);
            }
        }
        if !hovered {
            self.press_scale(id, false, 1.0);
        }
        clicked
    }

    fn paint_button_std(&mut self, theme: &Theme, rect: Rect, label: &str, kind: BtnKind, icon: BtnIcon, enabled: bool, s: f32, op: f32, hv: f32) {
        self.gfx.push_scale_about(rect.cx(), rect.cy(), s);
        match kind {
            BtnKind::Primary | BtnKind::PrimarySmall => {
                let c0 = theme.accent;
                let c1 = theme.accent_grad_end;
                let (g0, g1) = if op < 1.0 {
                    (theme::blend(c0, theme::WHITE, op), theme::blend(c1, theme::WHITE, op))
                } else {
                    (c0, c1)
                };
                self.gfx.fill_linear_gradient(rect, 12.0, (rect.x, rect.y), (rect.right(), rect.bottom()), &[(0.0, g0), (1.0, g1)]);
                let fs = if kind == BtnKind::Primary { 15.0 } else { 13.5 };
                let has_icon = !matches!(icon, BtnIcon::None);
                let (tw, _) = self.gfx.measure(label, fs, 600);
                let icon_w = if has_icon { 18.0 } else { 0.0 };
                let content_w = tw + icon_w;
                let start_x = rect.cx() - content_w / 2.0;
                if has_icon {
                    self.draw_btn_icon(icon, Rect::new(start_x, rect.y, 16.0, rect.h), theme::WHITE);
                }
                self.gfx.draw_text_in(Rect::new(start_x + icon_w, rect.y, tw + 2.0, rect.h), label, fs, 600, theme::WHITE, HAlign::Left, VAlign::Center, false, false);
            }
            BtnKind::Info => {
                // 软件介绍按钮：与蓝色主操作、白色普通按钮区分开的青绿色渐变
                let c0 = theme::rgb(13, 148, 136);
                let c1 = theme::rgb(8, 145, 178);
                let (g0, g1) = if op < 1.0 {
                    (theme::blend(c0, theme::WHITE, op), theme::blend(c1, theme::WHITE, op))
                } else {
                    (c0, c1)
                };
                self.gfx.fill_linear_gradient(rect, 12.0, (rect.x, rect.y), (rect.right(), rect.bottom()), &[(0.0, g0), (1.0, g1)]);
                self.gfx.draw_text_in(rect, label, 13.0, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
            }
            BtnKind::Danger | BtnKind::DangerSmall => {
                let bg = theme::rgb(255, 241, 243);
                let fg = theme::rgb(220, 38, 38);
                let bd = theme::rgb(250, 205, 211);
                let (bg2, fg2, bd2) = if op < 1.0 {
                    (theme::blend(bg, theme::WHITE, op), theme::blend(fg, theme::WHITE, op), theme::blend(bd, theme::WHITE, op))
                } else {
                    (bg, fg, bd)
                };
                self.gfx.fill_round_rect(rect, 12.0, bg2);
                self.gfx.stroke_round_rect(rect, 12.0, bd2, 1.0);
                let fs = if kind == BtnKind::Danger { 15.0 } else { 11.5 };
                let has_icon = !matches!(icon, BtnIcon::None);
                let (tw, _) = self.gfx.measure(label, fs, 600);
                let icon_w = if has_icon { 18.0 } else { 0.0 };
                let content_w = tw + icon_w;
                let start_x = rect.cx() - content_w / 2.0;
                if has_icon {
                    self.draw_btn_icon(icon, Rect::new(start_x, rect.y, 16.0, rect.h), fg2);
                }
                self.gfx.draw_text_in(Rect::new(start_x + icon_w, rect.y, tw + 2.0, rect.h), label, fs, 600, fg2, HAlign::Left, VAlign::Center, false, false);
            }
            BtnKind::Secondary | BtnKind::SecondarySmall => {
                let bg = theme::WHITE;
                let fg = theme::TEXT_PRIMARY;
                let bd = theme::rgb(217, 225, 236);
                self.gfx.fill_round_rect(rect, 12.0, bg);
                self.gfx.stroke_round_rect(rect, 12.0, bd, 1.0);
                let fs = if kind == BtnKind::Secondary { 13.0 } else { 11.5 };
                match icon {
                    BtnIcon::Glyph(ch) => {
                        // 图标按钮（如设置齿轮）
                        let gcol = if enabled { theme::rgb(71, 85, 105) } else { theme::TEXT_TERTIARY };
                        self.gfx.draw_glyph(rect, ch, 16.0, gcol);
                    }
                    _ => {
                        let col = if op < 1.0 { theme::blend(fg, theme::WHITE, op) } else { fg };
                        self.gfx.draw_text_in(rect, label, fs, 600, col, HAlign::Center, VAlign::Center, false, false);
                    }
                }
            }
            BtnKind::SmallStart | BtnKind::SmallClose => {
                let (bg0, fg0, bd0) = if !enabled {
                    (theme::rgb(248, 250, 252), theme::rgb(160, 170, 184), theme::rgb(229, 234, 241))
                } else if kind == BtnKind::SmallStart {
                    (theme.accent_soft, theme.accent, theme.accent_soft_border)
                } else {
                    (theme::WHITE, theme::rgb(220, 38, 38), theme::rgb(254, 202, 202))
                };
                let (bg, fg, bd) = if enabled && op < 1.0 {
                    (theme::blend(bg0, theme::WHITE, op), theme::blend(fg0, theme::WHITE, op), theme::blend(bd0, theme::WHITE, op))
                } else {
                    (bg0, fg0, bd0)
                };
                self.gfx.fill_round_rect(rect, 12.0, bg);
                self.gfx.stroke_round_rect(rect, 12.0, bd, 1.0);
                self.gfx.draw_text_in(rect, label, 12.0, 600, fg, HAlign::Center, VAlign::Center, false, false);
            }
            BtnKind::Icon => {
                let fg_base = if !enabled { theme::rgb(148, 163, 184) } else { theme::blend(theme::rgb(220, 38, 38), theme::rgb(148, 163, 184), hv) };
                let fg = if !enabled { theme::with_a(fg_base, 40) } else { fg_base };
                if hv > 0.01 {
                    self.gfx.fill_round_rect(rect, 12.0, theme::with_a(theme::rgb(241, 245, 249), (230.0 * hv) as u8));
                }
                self.gfx.draw_text_in(rect, label, 14.0, 600, fg, HAlign::Center, VAlign::Center, false, false);
            }
            BtnKind::Plain => {
                let col = if !enabled {
                    theme::TEXT_TERTIARY
                } else {
                    theme::blend(theme.accent, theme::TEXT_SLATE, hv)
                };
                if hv > 0.01 {
                    self.gfx.fill_round_rect(rect, 8.0, theme::with_a(theme::rgb(241, 245, 249), (200.0 * hv) as u8));
                }
                self.gfx.draw_text_in(rect, label, 12.0, 600, col, HAlign::Center, VAlign::Center, false, false);
            }
            BtnKind::Tab => {
                // 分组标签（选中态由调用者把 kind 转成 TabSelected 实现），这里按未选中绘制
            }
        }
        self.gfx.pop_transform();
    }

    pub fn tab_button(&mut self, theme: &Theme, id: u64, rect: Rect, label: &str, selected: bool, enabled: bool, tooltip: Option<&str>) -> bool {
        let hovered = enabled && self.hover(rect);
        if hovered {
            self.hover_id = Some(id);
            self.cursor = CursorKind::Hand;
        }
        self.claim(id, hovered);
        let clicked = enabled && self.release_pending && self.press_target == Some(id) && self.hover(rect);
        let s = self.press_scale(id, hovered, 1.035);
        // 标签选中与悬停状态平滑过渡，不再瞬间切换底色和文字颜色
        let sel = self.anim_to(id ^ 0x51ED_7AB1, if selected { 1.0 } else { 0.0 }, 0.065);
        let hov = self.anim_to(id ^ 0x7A3C_9B22, if hovered && !selected { 1.0 } else { 0.0 }, 0.07);
        let base = theme::blend(theme::rgb(244, 247, 251), theme::WHITE, hov);
        let c0 = theme::blend(theme.accent, base, sel);
        let c1 = theme::blend(theme.accent_grad_end, base, sel);
        let bd = theme::blend(theme.accent, theme::rgb(217, 225, 236), sel);
        let txt = theme::blend(theme::WHITE, theme::rgb(51, 65, 85), sel);
        self.paint_tab_body(rect, label, c0, c1, bd, txt, s);
        if let Some(tp) = tooltip {
            if hovered {
                self.tip(id, true, tp);
            }
        }
        clicked
    }

    fn paint_tab_body(&mut self, rect: Rect, label: &str, c0: Color, c1: Color, bd: Color, txt: Color, s: f32) {
        self.gfx.push_scale_about(rect.cx(), rect.cy(), s);
        self.gfx.fill_linear_gradient(rect, 10.0, (rect.x, rect.y), (rect.right(), rect.bottom()), &[(0.0, c0), (1.0, c1)]);
        self.gfx.stroke_round_rect(rect, 10.0, bd, 1.0);
        self.gfx.draw_text_in(rect, label, 12.0, 600, txt, HAlign::Center, VAlign::Center, false, false);
        self.gfx.pop_transform();
    }

    fn draw_btn_icon(&mut self, icon: BtnIcon, r: Rect, color: Color) {
        match icon {
            BtnIcon::Play => {
                // 白色三角形
                let cx = r.x + 8.0;
                let cy = r.cy();
                self.gfx.polyline(&[(cx - 3.5, cy - 5.5), (cx + 5.5, cy), (cx - 3.5, cy + 5.5)], color, 0.0, true, true);
            }
            BtnIcon::Stop => {
                let cx = r.x + 8.0;
                let cy = r.cy();
                self.gfx.fill_round_rect(Rect::new(cx - 5.0, cy - 5.0, 10.0, 10.0), 2.0, color);
            }
            BtnIcon::Glyph(ch) => {
                self.gfx.draw_glyph(r, ch, 13.0, color);
            }
            BtnIcon::None => {}
        }
    }

    // ---------------- 开关 ----------------

    /// 返回点击后建议的新状态（未点击返回 None）
    pub fn switch(&mut self, theme: &Theme, id: u64, rect: Rect, label: &str, on: bool, kind: SwitchKind, enabled: bool, tooltip: Option<&str>) -> Option<bool> {
        let hovered = enabled && self.hover(rect);
        if hovered {
            self.hover_id = Some(id);
            self.cursor = CursorKind::Hand;
        }
        self.claim(id, hovered);
        let clicked = enabled && self.release_pending && self.press_target == Some(id) && self.hover(rect);
        let (track_w, track_h, knob, pad) = match kind {
            SwitchKind::Main => (44.0, 24.0, 18.0, 3.0),
            SwitchKind::Item => (32.0, 18.0, 14.0, 2.0),
            SwitchKind::Row => (46.0, 26.0, 20.0, 3.0),
        };
        let anim_id = id ^ 0x5555_1234_0000_0000;
        let pos = self.anim_to(anim_id, if on { 1.0 } else { 0.0 }, 0.065);
        let alpha = if enabled { 1.0 } else { 0.5 };
        let track_r = Rect::new(rect.right() - track_w, rect.cy() - track_h / 2.0, track_w, track_h);
        // 标签（可选）
        if !label.is_empty() {
            let fs = match kind {
                SwitchKind::Main => 12.5,
                SwitchKind::Item => 11.5,
                SwitchKind::Row => 12.0,
            };
            let off_fg = if kind == SwitchKind::Item {
                theme::rgb(100, 116, 139)
            } else {
                theme::rgb(71, 85, 105)
            };
            let base_fg = theme::blend(theme.accent_text, off_fg, pos);
            let fg = if !enabled {
                theme::with_a(theme::blend(base_fg, theme::WHITE, 0.5), 255)
            } else {
                base_fg
            };
            let label_r = Rect::new(rect.x, rect.y, (track_r.x - rect.x - 6.0).max(0.0), rect.h);
            self.gfx.draw_text_in(label_r, label, fs, 600, fg, HAlign::Right, VAlign::Center, false, true);
        }
        // 轨道颜色随滑块位置平滑过渡，而不是切换瞬间变色
        let track_base = theme::blend(theme.accent, theme::rgb(210, 219, 231), pos);
        let track_col = theme::with_a(track_base, (255.0 * alpha) as u8);
        self.gfx.fill_round_rect(track_r, track_h / 2.0, track_col);
        let travel = track_w - knob - pad * 2.0;
        let kx = track_r.x + pad + travel * pos;
        let knob_r = Rect::new(kx, track_r.y + (track_h - knob) / 2.0, knob, knob);
        self.gfx.fill_circle(knob_r.cx(), knob_r.cy() + 0.6, knob / 2.0, theme::rgba(15, 23, 42, (40.0 * alpha) as u8));
        self.gfx.fill_circle(knob_r.cx(), knob_r.cy(), knob / 2.0, theme::with_a(theme::WHITE, (255.0 * alpha) as u8));
        if let Some(tp) = tooltip {
            if hovered {
                self.tip(id, true, tp);
            }
        }
        if clicked {
            Some(!on)
        } else {
            None
        }
    }

    // ---------------- 复选框 ----------------

    pub fn checkbox(&mut self, theme: &Theme, id: u64, rect: Rect, label: &str, checked: bool, enabled: bool) -> bool {
        let hovered = enabled && self.hover(rect);
        if hovered {
            self.hover_id = Some(id);
            self.cursor = CursorKind::Hand;
        }
        self.claim(id, hovered);
        let clicked = enabled && self.release_pending && self.press_target == Some(id) && self.hover(rect);
        let alpha = if enabled { 1.0 } else { 0.45 };
        let bx = Rect::new(rect.x + 2.0, rect.cy() - 8.0, 16.0, 16.0);
        let ck = self.anim_to(id ^ 0xC4EC_5A11, if checked { 1.0 } else { 0.0 }, 0.06);
        let bg = theme::blend(theme.accent, theme::WHITE, ck);
        let bd = theme::blend(theme.accent, theme::rgb(203, 213, 225), ck);
        self.gfx.fill_round_rect(bx, 4.0, theme::with_a(bg, (255.0 * alpha) as u8));
        self.gfx.stroke_round_rect(bx, 4.0, theme::with_a(bd, (255.0 * alpha) as u8), 1.5);
        if ck > 0.03 {
            let cx = bx.cx();
            let cy = bx.cy();
            self.gfx.polyline(
                &[(cx - 4.2, cy + 0.2), (cx - 1.2, cy + 3.2), (cx + 4.4, cy - 3.2)],
                theme::with_a(theme::WHITE, (255.0 * alpha * ck) as u8),
                2.0,
                false,
                false,
            );
        }
        if !label.is_empty() {
            let col = if enabled { theme::TEXT_BODY } else { theme::TEXT_TERTIARY };
            let lr = Rect::new(bx.right() + 8.0, rect.y, rect.right() - bx.right() - 8.0, rect.h);
            self.gfx.draw_text_in(lr, label, 12.5, 400, col, HAlign::Left, VAlign::Center, false, true);
        }
        clicked
    }

    // ---------------- 滑块 ----------------

    pub fn slider(&mut self, theme: &Theme, id: u64, rect: Rect, value: &mut i32, min: i32, max: i32, enabled: bool) -> bool {
        let hovered = enabled && self.hover(rect);
        if hovered {
            self.hover_id = Some(id);
            self.cursor = CursorKind::Hand;
        }
        self.claim(id, hovered);
        let active = self.press_target == Some(id) && self.lbutton_down;
        let mut changed = false;
        let thumb_r = 9.0;
        let track_x = rect.x + thumb_r;
        let track_w = (rect.w - thumb_r * 2.0).max(1.0);
        if active {
            let t = ((self.mouse.0 - track_x) / track_w).clamp(0.0, 1.0);
            let nv = min + ((max - min) as f32 * t).round() as i32;
            if nv != *value {
                *value = nv;
                changed = true;
            }
        }
        let alpha = if enabled { 1.0 } else { 0.45 };
        let cy = rect.cy();
        let track = Rect::new(rect.x + 2.0, cy - 3.0, rect.w - 4.0, 6.0);
        self.gfx.fill_round_rect(track, 3.0, theme::with_a(theme::rgb(226, 232, 242), (255.0 * alpha) as u8));
        let frac = if max > min { ((*value - min) as f32 / (max - min) as f32).clamp(0.0, 1.0) } else { 0.0 };
        let kx = track_x + track_w * frac;
        if frac > 0.001 {
            let fill = Rect::new(track.x, track.y, (kx - track.x).max(3.0), 6.0);
            self.gfx.fill_linear_gradient(fill, 3.0, (fill.x, 0.0), (fill.right(), 0.0), &[
                (0.0, theme::with_a(theme.accent, (255.0 * alpha) as u8)),
                (1.0, theme::with_a(theme.accent_grad_end, (255.0 * alpha) as u8)),
            ]);
        }
        let hover_anim = self.anim_to(id ^ 0x7777, if (hovered || active) && enabled { 1.0 } else { 0.0 }, 0.05);
        let stroke_w = 2.0 + 0.8 * hover_anim;
        if active {
            self.gfx.fill_circle(kx, cy + 1.5, thumb_r, theme::rgba(30, 41, 59, 30));
        } else if hover_anim > 0.02 {
            self.gfx.fill_circle(kx, cy + 1.2, thumb_r + 1.0 * hover_anim, theme::rgba(30, 41, 59, (30.0 * hover_anim) as u8));
        }
        self.gfx.fill_circle(kx, cy, thumb_r, theme::WHITE);
        self.gfx.stroke_circle(kx, cy, thumb_r - stroke_w / 2.0 + 0.5, theme::with_a(theme.accent, (255.0 * alpha) as u8), stroke_w);
        changed
    }

    // ---------------- 滚动区 ----------------

    pub fn begin_scroll(&mut self, id: u64, area: Rect, content_len: f32, viewport_len: f32, horizontal: bool) -> f32 {
        let now = now_ms();
        let hovered_area = self.hover(area);
        let st = self.scrolls.entry(id).or_default();
        st.horizontal = horizontal;
        st.viewport = viewport_len;
        st.content = content_len;
        st.max = (content_len - viewport_len).max(0.0);
        if hovered_area && !horizontal && self.wheel != 0.0 && st.max > 0.0 {
            st.target -= (self.wheel / 120.0) * 72.0;
            st.last_active = now;
            self.wheel = 0.0;
        }
        if st.target > st.max {
            st.target = st.max;
        }
        if st.target < 0.0 {
            st.target = 0.0;
        }
        if st.cur > st.max {
            st.cur = st.max;
        }
        if !self.lbutton_down && st.dragging {
            st.dragging = false;
            self.press_target = None;
        }
        // 平滑滚动（减少动效时直接跳到目标位置）
        let mut need_fast_anim = false;
        let diff = st.target - st.cur;
        if self.reduce_motion {
            st.cur = st.target;
        } else if diff.abs() > 0.20 {
            let k = 1.0 - (-self.dt / 0.068).exp();
            st.cur += diff * k;
            need_fast_anim = true;
        } else {
            st.cur = st.target;
        }
        // 滚动条可见度（柔和淡入淡出）
        let want_alpha = if st.dragging || st.bar_hover || now.saturating_sub(st.last_active) < 1000 { 1.0 } else { 0.0 };
        let cur_alpha = st.alpha;
        let na = if self.reduce_motion || (cur_alpha - want_alpha).abs() < 0.008 {
            want_alpha
        } else {
            let k = 1.0 - (-self.dt / 0.16).exp();
            need_fast_anim = true;
            cur_alpha + (want_alpha - cur_alpha) * k
        };
        let off = st.cur;
        if need_fast_anim {
            self.request_anim();
        }
        let st = self.scrolls.get_mut(&id).unwrap();
        st.alpha = na;
        // 滚动条几何（用于绘制与命中）
        let (bar, thumb) = scrollbar_geom(area, st.max, st.viewport, st.content, st.cur, horizontal);
        st.last_bar = bar;
        st.last_thumb = thumb;
        // 命中滚动条（不依赖是否可见：鼠标移到右侧条区域即显示）
        let hit_bar = expand_rect(bar, 4.0);
        self.hot_rects.push(hit_bar);
        let hover_bar = self.mouse_inside && hit_bar.contains(self.mouse.0, self.mouse.1);
        let st = self.scrolls.get_mut(&id).unwrap();
        st.bar_hover = hover_bar && st.max > 0.0;
        if st.bar_hover {
            self.hover_id = Some(id);
            self.cursor = CursorKind::Hand;
        }
        if self.mouse_inside && self.press_fresh && self.lbutton_down && self.press_target.is_none() && st.max > 0.0
            && hover_bar {
                // 滚动条任意位置按下都可拖动：按在滑块上保持抓取偏移；
                // 按在空白轨道上则让滑块中心直接对齐鼠标位置，再跟随拖动（不再整页跳转）
                let on_thumb = if horizontal {
                    self.mouse.0 >= thumb.x && self.mouse.0 <= thumb.x + thumb.w
                } else {
                    self.mouse.1 >= thumb.y && self.mouse.1 <= thumb.y + thumb.h
                };
                let grab = if on_thumb {
                    if horizontal { self.mouse.0 - thumb.x } else { self.mouse.1 - thumb.y }
                } else if horizontal {
                    thumb.w / 2.0
                } else {
                    thumb.h / 2.0
                };
                let st = self.scrolls.get_mut(&id).unwrap();
                st.dragging = true;
                st.grab = grab;
                st.last_active = now;
                self.press_target = Some(id);
            }
        // 拖动
        let dragging = self.scrolls.get(&id).map(|s| s.dragging).unwrap_or(false);
        if dragging && self.lbutton_down {
            let (st, area_c, max, viewport, content, screen) = {
                let s = self.scrolls.get(&id).unwrap();
                (s.grab, area, s.max, s.viewport, s.content, if horizontal { self.mouse.0 } else { self.mouse.1 })
            };
            let (_, thumb0) = scrollbar_geom(area_c, max, viewport, content, 0.0, horizontal);
            // 滑块从滚动区起点偏移 8px（bar 内缩 4 + track 内缩 4）
            let track_span = if horizontal { thumb0.x - area.x } else { thumb0.y - area.y };
            let travel = (if horizontal { area.w } else { area.h }) - track_span * 2.0 - (if horizontal { thumb0.w } else { thumb0.h });
            if travel > 1.0 && max > 0.0 {
                // 使用滑块的绝对起点（thumb0.x/y，含 area 偏移）换算位置；
                // 之前误用相对偏移 track_span，导致拖动时位置恒偏大、直接跳到顶/底
                let thumb_start = if horizontal { thumb0.x } else { thumb0.y };
                let pos = ((screen - st - thumb_start) / travel).clamp(0.0, 1.0);
                let st = self.scrolls.get_mut(&id).unwrap();
                st.cur = pos * max;
                st.target = st.cur;
                st.last_active = now_ms();
                self.request_anim();
            }
        }
        self.gfx.push_clip(area);
        self.hit_clip_stack.push(area);
        off
    }

    pub fn end_scroll(&mut self, theme: &Theme, id: u64) {
        self.gfx.pop_clip();
        self.hit_clip_stack.pop();
        let Some(st) = self.scrolls.get(&id).cloned() else { return };
        if st.max <= 0.0 || st.alpha <= 0.01 {
            return;
        }
        let col = if st.dragging {
            theme.accent
        } else if st.bar_hover {
            theme::rgb(148, 163, 184)
        } else {
            theme::rgb(199, 210, 226)
        };
        let body = st.last_thumb.inset(1.5, 1.5);
        self.gfx.fill_round_rect(body, 4.0, theme::with_a(col, (255.0 * st.alpha) as u8));
    }

    // ---------------- 提示 ----------------

    pub fn tip(&mut self, id: u64, hovered: bool, text: &str) {
        if hovered && !text.is_empty() && self.tip_candidate.is_none() {
            self.tip_candidate = Some((id, text.to_string()));
        }
    }

    // ---------------- 自定义控件辅助 ----------------

    /// 通用命中/按压判定：返回 (悬停, 已点击, 按下中)
    pub fn hit_press(&mut self, id: u64, r: Rect) -> (bool, bool, bool) {
        let hovered = self.hover(r);
        if hovered {
            self.hover_id = Some(id);
            self.cursor = CursorKind::Hand;
        }
        if hovered && self.press_fresh && self.lbutton_down && self.press_target.is_none() {
            self.press_target = Some(id);
        }
        let pressed = self.press_target == Some(id) && self.lbutton_down && hovered;
        let clicked = hovered && self.release_pending && self.press_target == Some(id);
        (hovered, clicked, pressed)
    }

    pub fn text_w(&mut self, text: &str, size: f32, weight: u32) -> f32 {
        self.gfx.measure(text, size, weight).0
    }

    pub fn line_h(&mut self, size: f32, weight: u32) -> f32 {
        let (_, lh) = self.gfx.measure("中Ay", size, weight);
        lh.max(size * 1.25)
    }

    /// 估算自动换行后的 (最大宽度, 高度)，按段落（\n）分别换行并保留段间距
    pub fn wrapped_size(&mut self, text: &str, size: f32, weight: u32, max_w: f32) -> (f32, f32) {
        self.gfx.measure_wrapped(text, size, weight, max_w.max(1.0))
    }

    // ---------------- 滚动控制 ----------------

    pub fn scroll_to_top(&mut self, id: u64) {
        if let Some(s) = self.scrolls.get_mut(&id) {
            s.cur = 0.0;
            s.target = 0.0;
        }
    }

    pub fn scroll_to_end(&mut self, id: u64) {
        if let Some(s) = self.scrolls.get_mut(&id) {
            s.target = s.max;
            s.cur = s.max;
            s.last_active = now_ms();
        }
    }

    pub fn scroll_by(&mut self, id: u64, delta: f32) {
        if let Some(s) = self.scrolls.get_mut(&id) {
            s.target = (s.target + delta).clamp(0.0, s.max);
            s.last_active = now_ms();
            s.cur = s.target;
        }
    }

    pub fn scroll_offset(&self, id: u64) -> f32 {
        self.scrolls.get(&id).map(|s| s.cur).unwrap_or(0.0)
    }

    /// 可指定字号与外框的通用按钮（Primary / Secondary / Danger，半径 12）
    pub fn button_ex(&mut self, theme: &Theme, id: u64, rect: Rect, label: &str, fs: f32, kind: BtnKind, icon: BtnIcon, enabled: bool, tooltip: Option<&str>) -> bool {
        let hovered = enabled && self.hover(rect);
        if hovered {
            self.hover_id = Some(id);
            self.cursor = CursorKind::Hand;
        }
        self.claim(id, hovered);
        let clicked = enabled && self.release_pending && self.press_target == Some(id) && self.hover(rect);
        let s = self.press_scale(id, hovered, 1.03);
        let pressed = self.press_target == Some(id) && self.lbutton_down && hovered;
        let dim_target = if !enabled { 0.5 } else if pressed { 0.78 } else if hovered { 0.9 } else { 1.0 };
        let op = self.anim_to(id ^ 0x9E37_79B9_7F4A_7C15, dim_target, 0.055);
        self.paint_button_ex_body(theme, rect, label, fs, kind, icon, enabled, s, op);
        if hovered {
            if let Some(t) = tooltip {
                self.tip(id, true, t);
            }
        }
        clicked
    }

    fn paint_button_ex_body(&mut self, theme: &Theme, rect: Rect, label: &str, fs: f32, kind: BtnKind, icon: BtnIcon, enabled: bool, s: f32, op: f32) {
        self.gfx.push_scale_about(rect.cx(), rect.cy(), s);
        match kind {
            BtnKind::Primary | BtnKind::PrimarySmall => {
                let c0 = theme.accent;
                let c1 = theme.accent_grad_end;
                let (g0, g1) = if op < 1.0 {
                    (theme::blend(c0, theme::WHITE, op), theme::blend(c1, theme::WHITE, op))
                } else {
                    (c0, c1)
                };
                self.gfx.fill_linear_gradient(rect, 12.0, (rect.x, rect.y), (rect.right(), rect.bottom()), &[(0.0, g0), (1.0, g1)]);
                self.gfx.draw_text_in(rect, label, fs, 600, theme::WHITE, HAlign::Center, VAlign::Center, false, false);
            }
            BtnKind::Danger | BtnKind::DangerSmall => {
                let bg = theme::rgb(255, 241, 243);
                let fg = theme::rgb(220, 38, 38);
                let bd = theme::rgb(250, 205, 211);
                let (bg2, fg2, bd2) = if op < 1.0 {
                    (theme::blend(bg, theme::WHITE, op), theme::blend(fg, theme::WHITE, op), theme::blend(bd, theme::WHITE, op))
                } else {
                    (bg, fg, bd)
                };
                self.gfx.fill_round_rect(rect, 12.0, bg2);
                self.gfx.stroke_round_rect(rect, 12.0, bd2, 1.0);
                self.gfx.draw_text_in(rect, label, fs, 600, fg2, HAlign::Center, VAlign::Center, false, false);
            }
            _ => {
                let bg = theme::WHITE;
                let fg = theme::TEXT_PRIMARY;
                let bd = theme::rgb(217, 225, 236);
                let (bg2, fg2) = if op < 1.0 {
                    (theme::blend(bg, theme::WHITE, op), theme::blend(fg, theme::WHITE, op))
                } else {
                    (bg, fg)
                };
                self.gfx.fill_round_rect(rect, 12.0, bg2);
                self.gfx.stroke_round_rect(rect, 12.0, bd, 1.0);
                match icon {
                    BtnIcon::Glyph(ch) => {
                        let gcol = if enabled { theme::rgb(71, 85, 105) } else { theme::TEXT_TERTIARY };
                        self.gfx.draw_glyph(rect, ch, 16.0, gcol);
                    }
                    BtnIcon::Play | BtnIcon::Stop => {
                        let c = if enabled { fg2 } else { theme::TEXT_TERTIARY };
                        self.draw_btn_icon(icon, Rect::new(rect.cx() - 5.0, rect.y, 10.0, rect.h), c);
                    }
                    BtnIcon::None => {
                        self.gfx.draw_text_in(rect, label, fs, 600, fg2, HAlign::Center, VAlign::Center, false, false);
                    }
                }
            }
        }
        self.gfx.pop_transform();
    }
}

fn expand_rect(r: Rect, d: f32) -> Rect {
    Rect::new(r.x - d, r.y - d, r.w + d * 2.0, r.h + d * 2.0)
}

fn scrollbar_geom(area: Rect, max: f32, viewport: f32, content: f32, cur: f32, horizontal: bool) -> (Rect, Rect) {
    if horizontal {
        let bar = Rect::new(area.x + 4.0, area.bottom() - 10.0, (area.w - 8.0).max(0.0), 10.0);
        let track_len = (bar.w - 8.0).max(1.0);
        let thumb_len = (track_len * (viewport / content.max(1.0)).clamp(0.0, 1.0)).max(28.0).min(track_len);
        let frac = if max > 0.0 { (cur / max).clamp(0.0, 1.0) } else { 0.0 };
        let tx = bar.x + 4.0 + frac * (track_len - thumb_len);
        let thumb = Rect::new(tx, bar.y, thumb_len, 10.0);
        (bar, thumb)
    } else {
        let bar = Rect::new(area.right() - 10.0, area.y + 4.0, 10.0, (area.h - 8.0).max(0.0));
        let track_len = (bar.h - 8.0).max(1.0);
        let thumb_len = (track_len * (viewport / content.max(1.0)).clamp(0.0, 1.0)).max(28.0).min(track_len);
        let frac = if max > 0.0 { (cur / max).clamp(0.0, 1.0) } else { 0.0 };
        let ty = bar.y + 4.0 + frac * (track_len - thumb_len);
        let thumb = Rect::new(bar.x, ty, 10.0, thumb_len);
        (bar, thumb)
    }
}

// ---------------- 原生 EDIT 子控件（搜索框 / 分组名输入） ----------------

thread_local! {
    static EDIT_BRUSHES: RefCell<HashMap<u32, HBRUSH>> = RefCell::new(HashMap::new());
    static EDIT_FONTS: RefCell<HashMap<(i32, i32), HFONT>> = RefCell::new(HashMap::new());
    static EDIT_LIST: RefCell<Vec<EditInfo>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy)]
pub struct EditInfo {
    pub edit: HWND,
    pub owner: HWND,
    pub id: u64,
}

pub const WM_APP_EDIT_KEY: u32 = 0x8000 + 71;

pub fn create_edit(parent: HWND, id: u64, scale: f32, font_px: f32, font_weight: i32) -> HWND {
    unsafe {
        let class = w!("EDIT");
        let style = w32::WS_CHILD | w32::WS_VISIBLE | w32::ES_LEFT | w32::ES_AUTOHSCROLL | w32::ES_NOHIDESEL;
        let h = w32::CreateWindowExW(
            w32::WS_EX_TRANSPARENT,
            class,
            w!(""),
            style,
            0,
            0,
            10,
            10,
            parent,
            HMENU(id as usize as *mut std::ffi::c_void),
            HINSTANCE(std::ptr::null_mut()),
            std::ptr::null(),
        );
        let hf = edit_font(font_px, font_weight, scale);
        w32::SendMessageW(h, 0x0030 /* WM_SETFONT */, WPARAM(hf.0 as usize), LPARAM(0));
        EDIT_LIST.with(|l| l.borrow_mut().push(EditInfo { edit: h, owner: parent, id }));
        h
    }
}

fn edit_font(px: f32, weight: i32, scale: f32) -> HFONT {
    let key = ((px * 10.0) as i32, weight);
    if let Some(f) = EDIT_FONTS.with(|m| m.borrow().get(&key).copied()) {
        return f;
    }
    let family = font_family_name();
    let wfam: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
    let f = unsafe {
        w32::CreateFontW(
            -((px * scale).round() as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,    // DEFAULT_CHARSET
            0,    // OUT_DEFAULT_PRECIS
            0,    // CLIP_DEFAULT_PRECIS
            5,    // CLEARTYPE_QUALITY
            0,    // DEFAULT_PITCH | FF_DONTCARE
            PCWSTR(wfam.as_ptr()),
        )
    };
    EDIT_FONTS.with(|m| m.borrow_mut().insert(key, f));
    f
}

pub fn position_edit(edit: HWND, r: Rect, scale: f32) {
    unsafe {
        w32::MoveWindow(
            edit,
            (r.x * scale).round() as i32,
            (r.y * scale).round() as i32,
            (r.w * scale).round().max(1.0) as i32,
            (r.h * scale).round().max(1.0) as i32,
            1,
        );
    }
}

pub fn set_edit_text(edit: HWND, text: &str) {
    let w = to_wide(text);
    unsafe {
        w32::SetWindowTextW(edit, PCWSTR(w.as_ptr()));
    }
}

pub fn get_edit_text(edit: HWND) -> String {
    unsafe {
        let len = w32::GetWindowTextLengthW(edit);
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = w32::GetWindowTextW(edit, PWSTR(buf.as_mut_ptr()), len + 1);
        from_wide(&buf[..n.max(0) as usize])
    }
}

pub fn show_edit(edit: HWND, visible: bool) {
    unsafe {
        w32::ShowWindow(edit, if visible { w32::SW_SHOW } else { w32::SW_HIDE });
    }
}

pub fn focus_edit(edit: HWND) {
    unsafe {
        w32::SetFocus(edit);
        w32::SendMessageW(edit, w32::EM_SETSEL, WPARAM(0), LPARAM(-1));
    }
}

/// 原生 EDIT 当前光标位置（字符索引）
pub fn edit_caret_index(edit: HWND) -> usize {
    unsafe {
        let mut start: u32 = 0;
        w32::SendMessageW(edit, 0x00B0 /* EM_GETSEL */, WPARAM(&mut start as *mut u32 as usize), LPARAM(0));
        start as usize
    }
}

pub fn edit_has_focus(edit: HWND) -> bool {
    unsafe { w32::GetFocus() == edit }
}

/// 父窗口 WM_CTLCOLOREDIT / WM_CTLCOLORSTATIC 处理：返回匹配浅色背景的刷子。
pub fn handle_ctlcolor(wparam: WPARAM, lparam: LPARAM, bg_hex: (u8, u8, u8), text_hex: (u8, u8, u8)) -> isize {
    unsafe {
        let hdc = HDC(wparam.0 as *mut std::ffi::c_void);
        w32::SetBkMode(hdc, 1);
        let cr = (text_hex.0 as u32) | ((text_hex.1 as u32) << 8) | ((text_hex.2 as u32) << 16);
        w32::SetTextColor(hdc, COLORREF(cr));
        let _ = lparam;
        let c = (bg_hex.0 as u32) | ((bg_hex.1 as u32) << 8) | ((bg_hex.2 as u32) << 16);
        let brush = EDIT_BRUSHES.with(|m| {
            let mut m = m.borrow_mut();
            *m.entry(c).or_insert_with(|| w32::CreateSolidBrush(COLORREF(c)))
        });
        brush.0 as isize
    }
}

/// 主消息循环中调用：当前焦点是 EDIT 子控件且按了 Enter / Esc 时，通知其父窗口。
pub fn intercept_edit_key(msg: &windows::Win32::UI::WindowsAndMessaging::MSG) -> bool {
    if msg.message != w32::WM_KEYDOWN {
        return false;
    }
    let vk = msg.wParam.0 as u32;
    let focus = unsafe { w32::GetFocus() };
    let found = EDIT_LIST.with(|l| l.borrow().iter().find(|e| e.edit == focus).copied());
    let Some(info) = found else { return false; };
    if vk == w32::VK_RETURN || vk == w32::VK_ESCAPE {
        unsafe {
            w32::PostMessageW(info.owner, WM_APP_EDIT_KEY, WPARAM(vk as usize), LPARAM(info.id as isize));
        }
        return true;
    }
    false
}

pub fn register_edit(edit: HWND, owner: HWND, id: u64) {
    EDIT_LIST.with(|l| {
        let mut l = l.borrow_mut();
        if l.iter().any(|e| e.edit == edit) {
            return;
        }
        l.push(EditInfo { edit, owner, id });
    });
}

/// 让归属 owner 的可见 EDIT 子控件在父窗口绘制后立即重绘到最上层
pub fn refresh_edits(owner: HWND) {
    let list: Vec<EditInfo> = EDIT_LIST.with(|l| l.borrow().iter().filter(|e| e.owner == owner).copied().collect());
    for e in list {
        unsafe {
            if w32::IsWindow(e.edit) != 0 && w32::IsWindowVisible(e.edit) != 0 {
                w32::RedrawWindow(
                    e.edit,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    w32::RDW_INVALIDATE | w32::RDW_UPDATENOW,
                );
            }
        }
    }
}