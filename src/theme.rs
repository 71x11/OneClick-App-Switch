// 主题色、皮肤（默认 / 亚克力）与配色计算，公式与 C# AppearanceManager 一致
use crate::config::{AppSettings, DEFAULT_ACRYLIC_TRANSPARENCY, DEFAULT_THEME_COLOR, SKIN_ACRYLIC, SKIN_DEFAULT};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

pub type Color = D2D1_COLOR_F;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
}

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: a as f32 / 255.0 }
}

pub fn with_a(c: Color, a: u8) -> Color {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: a as f32 / 255.0 }
}

pub fn with_a_f(c: Color, a: f32) -> Color {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a }
}

pub fn transparent() -> Color {
    D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }
}

pub fn is_valid_color_hex(hex: &str) -> bool {
    if hex.len() != 7 || !hex.starts_with('#') {
        return false;
    }
    hex[1..].chars().all(|c| c.is_ascii_hexdigit())
}

pub fn parse_color(hex: &str, fallback: Color) -> Color {
    if !is_valid_color_hex(hex) {
        return fallback;
    }
    let r = u8::from_str_radix(&hex[1..3], 16).unwrap_or(0);
    let g = u8::from_str_radix(&hex[3..5], 16).unwrap_or(0);
    let b = u8::from_str_radix(&hex[5..7], 16).unwrap_or(0);
    rgb(r, g, b)
}

pub fn darken(c: Color, amount: f32) -> Color {
    let a = amount.clamp(0.0, 1.0);
    let f = 1.0 - a;
    rgb((c.r * f * 255.0).round() as u8, (c.g * f * 255.0).round() as u8, (c.b * f * 255.0).round() as u8)
}

/// weight_a 为 a 的权重（与 C# Blend 一致），结果不透明。
pub fn blend(a: Color, b: Color, weight_a: f32) -> Color {
    let w = weight_a.clamp(0.0, 1.0);
    rgb(
        (a.r * 255.0 * w + b.r * 255.0 * (1.0 - w)).round() as u8,
        (a.g * 255.0 * w + b.g * 255.0 * (1.0 - w)).round() as u8,
        (a.b * 255.0 * w + b.b * 255.0 * (1.0 - w)).round() as u8,
    )
}

fn hue_to_rgb(p: f64, q: f64, mut t: f64) -> f64 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 0.5 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    p
}

pub fn shift_hue(color: Color, degrees: f64) -> Color {
    let r = (color.r * 255.0) as f64 / 255.0;
    let g = (color.g * 255.0) as f64 / 255.0;
    let b = (color.b * 255.0) as f64 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let (mut h, s);
    if (max - min).abs() < 0.0001 {
        h = 0.0;
        s = 0.0;
    } else {
        let d = max - min;
        s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
        h = if max == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h /= 6.0;
    }
    h = (h + degrees / 360.0) % 1.0;
    if h < 0.0 {
        h += 1.0;
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    rgb(
        (hue_to_rgb(p, q, h + 1.0 / 3.0) * 255.0).round() as u8,
        (hue_to_rgb(p, q, h) * 255.0).round() as u8,
        (hue_to_rgb(p, q, h - 1.0 / 3.0) * 255.0).round() as u8,
    )
}

/// 18 个预设主题色（名称, 颜色）
pub const PALETTE: &[(&str, &str)] = &[
    ("橙色", "#EA580C"),
    ("蓝色", "#2563EB"),
    ("靛蓝", "#4F46E5"),
    ("紫色", "#9333EA"),
    ("玫红", "#DB2777"),
    ("红色", "#DC2626"),
    ("琥珀", "#B45309"),
    ("绿色", "#16A34A"),
    ("青色", "#0D9488"),
    ("灰蓝", "#475569"),
    ("天蓝", "#0284C7"),
    ("蓝紫", "#6366F1"),
    ("粉红", "#EC4899"),
    ("珊瑚", "#F43F5E"),
    ("薄荷", "#10B981"),
    ("草绿", "#65A30D"),
    ("金色", "#CA8A04"),
    ("深蓝", "#1D4ED8"),
];

pub const SKIN_HEX_DEFAULT: &str = SKIN_DEFAULT;
pub const SKIN_HEX_ACRYLIC: &str = SKIN_ACRYLIC;

pub fn normalize_settings(s: &mut AppSettings) -> bool {
    let mut changed = false;
    if !is_valid_color_hex(&s.theme_color) {
        s.theme_color = DEFAULT_THEME_COLOR.to_string();
        changed = true;
    }
    let upper = s.theme_color.to_uppercase();
    if upper != s.theme_color {
        s.theme_color = upper;
        changed = true;
    }
    if s.skin.eq_ignore_ascii_case(SKIN_ACRYLIC) {
        if s.skin != SKIN_ACRYLIC {
            s.skin = SKIN_ACRYLIC.to_string();
            changed = true;
        }
    } else if s.skin != SKIN_DEFAULT {
        s.skin = SKIN_DEFAULT.to_string();
        changed = true;
    }
    if s.acrylic_transparency < 0 {
        s.acrylic_transparency = 0;
        changed = true;
    }
    if s.acrylic_transparency > 90 {
        s.acrylic_transparency = 90;
        changed = true;
    }
    if s.acrylic_transparency == 0 && DEFAULT_ACRYLIC_TRANSPARENCY != 0 && false {
        changed = true;
    }
    changed
}

pub fn is_acrylic(s: &AppSettings) -> bool {
    s.skin.eq_ignore_ascii_case(SKIN_ACRYLIC)
}

pub fn background_alpha(transparency: i32) -> u8 {
    let alpha = 86.0 - transparency as f64 * 0.55;
    let fraction = alpha.clamp(0.0, 100.0) / 100.0;
    let mut value = (fraction * 255.0).round() as i32;
    if value < 90 {
        value = 90;
    }
    if value > 225 {
        value = 225;
    }
    value as u8
}

pub fn card_alpha(transparency: i32) -> u8 {
    let mut value = 255 - (transparency as f64 * 1.25).round() as i32;
    if value < 120 {
        value = 120;
    }
    if value > 255 {
        value = 255;
    }
    value as u8
}

#[derive(Clone)]
pub struct Theme {
    pub accent: Color,
    pub accent_text: Color,
    pub accent_soft: Color,
    pub accent_soft_border: Color,
    pub accent_focus: Color,
    pub accent_grad_end: Color,
    pub logo_grad_end: Color,
    pub glow1: Color,
    pub glow2: Color,
    pub acrylic: bool,
    pub bg_top: Color,
    pub bg_mid: Color,
    pub bg_bottom: Color,
    pub tint: Color,
    pub caption_inset: f32,
    pub card: Color,
    pub card_border: Color,
    pub subtle: Color,
    pub subtle_border: Color,
    pub shadow_alpha: f32,
    pub transparency: i32,
    pub accent_hex: String,
    pub high_contrast: bool,
}

impl Theme {
    pub fn from_settings(s: &AppSettings) -> Theme {
        let high_contrast = s.high_contrast;
        let white = rgb(255, 255, 255);
        let accent = parse_color(&s.theme_color, parse_color(DEFAULT_THEME_COLOR, rgb(65, 105, 225)));
        // 高对比度模式下强制使用不透明纯色背景，避免亚克力/半透明影响文字可读性
        let acrylic = is_acrylic(s) && !high_contrast;
        let transparency = s.acrylic_transparency.clamp(0, 90);
        let glow_alpha: u8 = if high_contrast { 0 } else if acrylic { 42 } else { 56 };
        let glow2_alpha = if high_contrast { 0 } else { std::cmp::max(26, glow_alpha as i32 - 16) as u8 };
        let g1 = accent;
        let g2 = shift_hue(accent, 32.0);

        let (mut bg_top, mut bg_mid, mut bg_bottom, tint, caption_inset, mut card, mut card_border, mut subtle, mut subtle_border) = if !acrylic {
            (
                blend(accent, white, 0.15),
                parse_color("#F7F9FD", rgb(245, 245, 245)),
                parse_color("#F3F6FB", rgb(245, 245, 245)),
                transparent(),
                0.0f32,
                white,
                parse_color("#E4E9F2", rgb(220, 220, 220)),
                parse_color("#F8FAFC", rgb(248, 250, 252)),
                parse_color("#E8EDF5", rgb(220, 220, 220)),
            )
        } else {
            let t = blend(accent, white, 0.10);
            let bg_alpha = background_alpha(transparency);
            let ca = card_alpha(transparency);
            let sa = std::cmp::max(100, ca as i32 - 28) as u8;
            (
                white,
                white,
                white,
                with_a(t, bg_alpha),
                32.0f32,
                with_a(white, ca),
                with_a(white, std::cmp::min(220, ca as i32 + 10) as u8),
                with_a(white, sa),
                with_a(white, std::cmp::max(90, sa as i32 - 12) as u8),
            )
        };

        if high_contrast {
            // 纯白不透明背景 + 近黑边框 + 高对比度浅灰填充
            bg_top = white;
            bg_mid = white;
            bg_bottom = white;
            card = white;
            card_border = rgb(17, 24, 39);
            subtle = rgb(241, 245, 249);
            subtle_border = rgb(55, 65, 81);
        }
        let accent_soft = if high_contrast { blend(accent, white, 0.04) } else { blend(accent, white, 0.10) };
        let accent_soft_border = if high_contrast { accent } else { blend(accent, white, 0.36) };
        let accent_focus = if high_contrast { accent } else { blend(accent, white, 0.52) };
        Theme {
            accent,
            accent_text: darken(accent, 0.16),
            accent_soft,
            accent_soft_border,
            accent_focus,
            accent_grad_end: shift_hue(accent, 20.0),
            logo_grad_end: shift_hue(accent, 34.0),
            glow1: with_a(g1, glow_alpha),
            glow2: with_a(g2, glow2_alpha),
            acrylic,
            bg_top,
            bg_mid,
            bg_bottom,
            tint,
            caption_inset,
            card,
            card_border,
            subtle,
            subtle_border,
            shadow_alpha: if high_contrast { 0.0 } else if acrylic { 0.045 } else { 0.075 },
            transparency,
            accent_hex: s.theme_color.clone(),
            high_contrast,
        }
    }
}

// 常用中性色
pub const TEXT_PRIMARY: Color = rgb(15, 23, 42);
pub const TEXT_SECONDARY: Color = rgb(71, 85, 105);
pub const TEXT_TERTIARY: Color = rgb(148, 163, 184);
pub const TEXT_BODY: Color = rgb(51, 65, 85);
pub const TEXT_SLATE: Color = rgb(100, 116, 139);
pub const DANGER: Color = rgb(220, 38, 38);
pub const WHITE: Color = rgb(255, 255, 255);