// Direct2D / DirectWrite / WIC 封装：渲染目标、文本、渐变、位图、内嵌字体
#![allow(clippy::too_many_arguments)]
use crate::theme::Color;
use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use windows::core::{w, Interface, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_POINT_2F, D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Brush, ID2D1Device, ID2D1DeviceContext, ID2D1Factory,
    ID2D1Image, ID2D1PathGeometry, ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_BRUSH_PROPERTIES, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_LINE_JOIN_ROUND, ID2D1StrokeStyle,
    ID2D1Bitmap, ID2D1GradientStopCollection,
    D2D1_LAYER_PARAMETERS1, D2D1_LAYER_OPTIONS1_NONE, ID2D1Layer,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory5, IDWriteFontCollection, IDWriteTextFormat,
    IDWriteTextLayout, IDWriteInMemoryFontFileLoader, IDWriteFontFile, IDWriteFontSetBuilder1, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_FAR, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    IWICImagingFactory, CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use crate::w32;
use std::sync::atomic::{AtomicBool, Ordering};

/// 功能说明按段落（\n）排版时，段与段之间额外的留白
pub const PARA_GAP: f32 = 4.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect { x: self.x + dx, y: self.y + dy, w: (self.w - 2.0 * dx).max(0.0), h: (self.h - 2.0 * dy).max(0.0) }
    }
    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        Rect { x: self.x + dx, y: self.y + dy, w: self.w, h: self.h }
    }
    pub fn with_h(&self, h: f32) -> Rect {
        Rect { x: self.x, y: self.y, w: self.w, h }
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x1 = self.x.max(o.x);
        let y1 = self.y.max(o.y);
        let x2 = self.right().min(o.right());
        let y2 = self.bottom().min(o.bottom());
        Rect { x: x1, y: y1, w: (x2 - x1).max(0.0), h: (y2 - y1).max(0.0) }
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

impl From<Rect> for D2D_RECT_F {
    fn from(r: Rect) -> D2D_RECT_F {
        D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VAlign {
    Top,
    Center,
    Bottom,
}

pub fn font_weight(w: u32) -> DWRITE_FONT_WEIGHT {
    DWRITE_FONT_WEIGHT(w as i32)
}

// ---------------- 共享对象（工厂、字体） ----------------

struct Shared {
    factory: ID2D1Factory,
    d2d_device: ID2D1Device,
    dxgi_factory: IDXGIFactory2,
    _d3d: ID3D11Device,
    _dxgi: IDXGIDevice,
    dwrite: IDWriteFactory,
    wic: IWICImagingFactory,
    font_family: String,
    font_collection: Option<IDWriteFontCollection>,
    _loader: Option<IDWriteInMemoryFontFileLoader>,
    _font_files: Vec<IDWriteFontFile>,
}

thread_local! {
    static SHARED: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

/// 性能模式：开启时优先使用独立/集成显卡 GPU 硬件渲染（Direct3D 11 HARDWARE），
/// 关闭时改用 CPU 软件光栅化（WARP）以降低显卡占用。默认开启以保持既有 GPU 加速体验。
static PERFORMANCE_MODE: AtomicBool = AtomicBool::new(true);
static HARDWARE_RENDERER: AtomicBool = AtomicBool::new(false);

pub fn set_performance_mode(on: bool) {
    PERFORMANCE_MODE.store(on, Ordering::Relaxed);
}

pub fn performance_mode_enabled() -> bool {
    PERFORMANCE_MODE.load(Ordering::Relaxed)
}

/// 当前进程实际使用的渲染后端是否为 GPU 硬件设备（WARP 回退时为 false）
pub fn is_hardware_renderer() -> bool {
    HARDWARE_RENDERER.load(Ordering::Relaxed)
}

static FONT_REGULAR: &[u8] = include_bytes!("../assets/fonts/ResourceHanRoundedCN-Regular.ttf");
static FONT_MEDIUM: &[u8] = include_bytes!("../assets/fonts/ResourceHanRoundedCN-Medium.ttf");
static FONT_BOLD: &[u8] = include_bytes!("../assets/fonts/ResourceHanRoundedCN-Bold.ttf");

#[link(name = "gdi32")]
extern "system" {
    fn AddFontResourceExW(name: *const u16, fl: u32, pdv: *const core::ffi::c_void) -> i32;
}

/// 把内嵌的圆体字体释放到本地目录并以进程私有字体注册，使 DirectWrite 的字体集合能按家族名找到它；
/// 同时保证发送单个 exe 给别人时无需系统预装该字体。
fn register_embedded_font_family() {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("OneClick App Switch")
        .join("fonts");
    let _ = std::fs::create_dir_all(&base);
    let files: [(&str, &[u8]); 3] = [
        ("ResourceHanRoundedCN-Regular.ttf", FONT_REGULAR),
        ("ResourceHanRoundedCN-Medium.ttf", FONT_MEDIUM),
        ("ResourceHanRoundedCN-Bold.ttf", FONT_BOLD),
    ];
    for (name, data) in files {
        let path = base.join(name);
        let need_write = match std::fs::metadata(&path) {
            Ok(m) => m.len() != data.len() as u64,
            Err(_) => true,
        };
        if need_write {
            let _ = std::fs::write(&path, data);
        }
        if let Some(s) = path.to_str() {
            let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            unsafe {
                // FR_PRIVATE = 0x10：仅当前进程可见，不污染系统字体目录
                AddFontResourceExW(wide.as_ptr(), 0x10, std::ptr::null());
            }
        }
    }
}

fn init_shared() -> Result<(), String> {
    unsafe {
        let factory: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(|e| format!("{}: {}", crate::l10n::t("Direct2D 初始化失败"), e))?;
        // D3D11 设备 + D2D 设备：用于 DirectComposition 透明合成（支持真亚克力/毛玻璃底层）
        let mut d3d_dev: Option<ID3D11Device> = None;
        let mut fl = D3D_FEATURE_LEVEL_11_0;
        let mut used_hw = false;
        if PERFORMANCE_MODE.load(Ordering::Relaxed) {
            // 性能模式：强制尝试显卡 GPU 硬件设备（Direct3D 11 HARDWARE）
            let create = D3D11CreateDevice(
                None,
                windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE(std::ptr::null_mut()),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d3d_dev),
                Some(&mut fl),
                None,
            );
            used_hw = create.is_ok() && d3d_dev.is_some();
        }
        if !used_hw {
            // 性能模式关闭时使用 CPU 软件光栅化（WARP）以节省显卡资源；
            // 性能模式开启但硬件设备不可用（如远程桌面/虚拟机）时也回退到 WARP，保证软件仍能运行。
            d3d_dev = None;
            let _ = D3D11CreateDevice(
                None,
                windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP,
                windows::Win32::Foundation::HMODULE(std::ptr::null_mut()),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d3d_dev),
                Some(&mut fl),
                None,
            );
        }
        HARDWARE_RENDERER.store(used_hw, Ordering::Relaxed);
        let d3d = d3d_dev.ok_or_else(|| crate::l10n::t("Direct3D 初始化失败"))?;
        let dxgi: IDXGIDevice = d3d.cast().map_err(|e| format!("{}: {}", crate::l10n::t("DXGI 设备获取失败"), e))?;
        // 设备与几何/描边样式等资源必须来自同一工厂实例，否则 EndDraw 报 D2DERR_INCOMPATIBLE_RESOURCE
        let factory1: windows::Win32::Graphics::Direct2D::ID2D1Factory1 = factory.cast().map_err(|e| format!("{}: {}", crate::l10n::t("Direct2D 工厂版本不匹配"), e))?;
        let d2d_device: ID2D1Device =
            factory1.CreateDevice(&dxgi).map_err(|e| format!("{}: {}", crate::l10n::t("Direct2D 设备初始化失败"), e))?;
        let dxgi_factory: IDXGIFactory2 = CreateDXGIFactory1().map_err(|e| format!("{}: {}", crate::l10n::t("DXGI 工厂初始化失败"), e))?;
        let dwrite: IDWriteFactory =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| format!("{}: {}", crate::l10n::t("DirectWrite 初始化失败"), e))?;
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("{}: {}", crate::l10n::t("WIC 初始化失败"), e))?;

        let mut font_family = "Resource Han Rounded CN Medium".to_string();
        register_embedded_font_family();
        let mut loader_keep: Option<IDWriteInMemoryFontFileLoader> = None;
        let mut files_keep: Vec<IDWriteFontFile> = Vec::new();
        let mut embedded_collection: Option<IDWriteFontCollection> = None;

        if let Ok(f5) = dwrite.cast::<IDWriteFactory5>() {
            if let Ok(loader) = f5.CreateInMemoryFontFileLoader() {
                let mut ok = f5.RegisterFontFileLoader(&loader).is_ok();
                if ok {
                    for data in [FONT_REGULAR, FONT_MEDIUM, FONT_BOLD] {
                        match loader.CreateInMemoryFontFileReference(&dwrite, data.as_ptr() as *const core::ffi::c_void, data.len() as u32, None) {
                            Ok(f) => files_keep.push(f),
                            Err(_) => {
                                ok = false;
                                break;
                            }
                        }
                    }
                }
                if ok {
                    // 用内嵌字体文件建立私有字体集合，并直接传给 CreateTextFormat，
                    // 这样不依赖系统字体目录或进程私有字体是否被 DirectWrite 枚举。
                    if let Ok(builder) = f5.CreateFontSetBuilder() {
                        if let Ok(b1) = builder.cast::<IDWriteFontSetBuilder1>() {
                            let mut all_added = true;
                            for f in &files_keep {
                                if b1.AddFontFile(f).is_err() {
                                    all_added = false;
                                    break;
                                }
                            }
                            if all_added {
                                if let Ok(set) = builder.CreateFontSet() {
                                    if let Ok(coll1) = f5.CreateFontCollectionFromFontSet(&set) {
                                        if let Ok(coll) = coll1.cast::<IDWriteFontCollection>() {
                                            embedded_collection = Some(coll);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    loader_keep = Some(loader);
                }
            }
        }

        // 确认字体在字体集合里可见；不可见则退回系统字体
        let mut visible = false;
        let mut coll_found = false;
        if let Some(c) = &embedded_collection {
            let wide: Vec<u16> = font_family.encode_utf16().chain(std::iter::once(0)).collect();
            let mut idx = 0u32;
            let mut exists = windows::Win32::Foundation::BOOL(0);
            if c.FindFamilyName(PCWSTR(wide.as_ptr()), &mut idx, &mut exists).is_ok() {
                visible = exists.as_bool();
                coll_found = visible;
            }
        }
        if !visible {
            let mut coll: Option<IDWriteFontCollection> = None;
            if dwrite.GetSystemFontCollection(&mut coll, false).is_ok() {
                if let Some(c) = &coll {
                    let wide: Vec<u16> = font_family.encode_utf16().chain(std::iter::once(0)).collect();
                    let mut idx = 0u32;
                    let mut exists = windows::Win32::Foundation::BOOL(0);
                    if c.FindFamilyName(PCWSTR(wide.as_ptr()), &mut idx, &mut exists).is_ok() {
                        visible = exists.as_bool();
                    }
                }
            }
        }
        if !visible {
            font_family = "Resource Han Rounded CN".to_string();
            coll_found = false;
            // 再确认常规家族名是否可用，否则退回微软雅黑
            let mut ok_regular = false;
            let check_coll = embedded_collection.as_ref();
            if let Some(c) = check_coll {
                let wide: Vec<u16> = font_family.encode_utf16().chain(std::iter::once(0)).collect();
                let mut idx = 0u32;
                let mut exists = windows::Win32::Foundation::BOOL(0);
                if c.FindFamilyName(PCWSTR(wide.as_ptr()), &mut idx, &mut exists).is_ok() {
                    ok_regular = exists.as_bool();
                }
            }
            if ok_regular {
                coll_found = true;
            } else {
                font_family = "Microsoft YaHei UI".to_string();
            }
        }
        let font_collection = if coll_found { embedded_collection } else { None };

        // 同时把字体注册给 GDI，供原生 EDIT 子控件使用
        for data in [FONT_REGULAR, FONT_MEDIUM, FONT_BOLD] {
            let num_fonts: u32 = 0;
            let _ = windows::Win32::Graphics::Gdi::AddFontMemResourceEx(
                data.as_ptr() as *const core::ffi::c_void,
                data.len() as u32,
                None,
                &num_fonts,
            );
        }

        SHARED.with(|s| {
            *s.borrow_mut() = Some(Shared {
                factory,
                d2d_device,
                dxgi_factory,
                _d3d: d3d,
                _dxgi: dxgi,
                dwrite,
                wic,
                font_family,
                font_collection,
                _loader: loader_keep,
                _font_files: files_keep,
            });
        });
        Ok(())
    }
}

fn shared<R>(f: impl FnOnce(&Shared) -> R) -> R {
    SHARED.with(|s| {
        let b = s.borrow();
        f(b.as_ref().expect("graphics not initialized"))
    })
}

pub fn init_graphics() -> Result<(), String> {
    let inited = SHARED.with(|s| s.borrow().is_some());
    if inited {
        return Ok(());
    }
    init_shared()
}

pub fn font_family_name() -> String {
    shared(|s| s.font_family.clone())
}

// ---------------- 心电图状态线（独立小图层） ----------------
// 心电波形单独渲染到一个很小的交换链图层，挂到主窗口 DirectComposition 根视觉之下，
// 不再每帧重绘整个主界面，避免仅仅为了心电图而让整窗 UI 持续 165Hz 全量刷新。

pub const ECG_PERIOD: f32 = 100.0;

/// 不规则心电波形关键点（周期坐标 0..100，纵轴 0..1）
pub const ECG_KEYS: &[(f32, f32)] = &[
    (0.0, 0.04), (6.0, 0.04), (9.0, 0.14), (12.0, 0.04), (15.0, 0.34), (17.8, 0.06), (20.5, 0.22),
    (23.0, 0.05), (25.5, 0.46), (28.0, 0.08), (30.5, 0.28), (33.0, 0.06), (35.5, 0.62), (37.8, 0.10),
    (40.0, 0.30), (42.2, 1.00), (44.6, 0.12), (47.0, 0.54), (49.4, 0.16), (52.0, 0.72), (54.6, 0.20),
    (57.0, 0.42), (59.5, 0.10), (62.0, 0.34), (65.0, 0.26), (67.6, 0.44), (70.2, 0.10), (72.8, 0.24),
    (75.5, 0.18), (78.5, 0.30), (81.0, 0.08), (84.0, 0.18), (87.0, 0.06), (90.0, 0.12), (93.0, 0.04),
    (97.0, 0.04), (100.0, 0.04),
];

pub fn ecg_sample(t: f32) -> f32 {
    let t = t.rem_euclid(ECG_PERIOD);
    for w in ECG_KEYS.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        if t >= x0 && t <= x1 {
            let u = if x1 > x0 { (t - x0) / (x1 - x0) } else { 0.0 };
            return y0 + (y1 - y0) * u;
        }
    }
    0.0
}

struct EcgOverlay {
    swap: IDXGISwapChain1,
    dc: ID2D1DeviceContext,
    rt: ID2D1RenderTarget,
    bitmap: Option<ID2D1Bitmap1>,
    visual: IDCompositionVisual,
    solid: ID2D1SolidColorBrush,
    stroke: Option<ID2D1StrokeStyle>,
    pixel_w: u32,
    pixel_h: u32,
    scale: f32,
    rect: Rect,
    live: f32,
    color: Color,
    animate: bool,
    enabled: bool,
    last_px_x: f32,
    last_px_y: f32,
}

impl EcgOverlay {
    fn new(
        dxgi_device: &IDXGIDevice,
        dxgi_factory: &IDXGIFactory2,
        d2d_device: &ID2D1Device,
        dcomp: &IDCompositionDevice,
    ) -> Result<EcgOverlay, String> {
        unsafe {
            let w0 = 162u32;
            let h0 = 39u32;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w0,
                Height: h0,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let swap: IDXGISwapChain1 = dxgi_factory
                .CreateSwapChainForComposition(dxgi_device, &desc, None)
                .map_err(|e| e.to_string())?;
            let visual: IDCompositionVisual = dcomp.CreateVisual().map_err(|e| e.to_string())?;
            visual.SetContent(&swap).map_err(|e| e.to_string())?;
            let dc: ID2D1DeviceContext = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| e.to_string())?;
            let rt: ID2D1RenderTarget = dc.cast().map_err(|e| e.to_string())?;
            rt.SetDpi(96.0, 96.0);
            rt.SetTextAntialiasMode(windows::Win32::Graphics::Direct2D::D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let bitmap = make_target_bitmap(&dc, &swap)?;
            let img: ID2D1Image = bitmap.cast().map_err(|e| e.to_string())?;
            dc.SetTarget(&img);
            let solid = rt
                .CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None)
                .map_err(|e| e.to_string())?;
            let stroke = shared(|s| {
                let props = D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                };
                s.factory.CreateStrokeStyle(&props, None).ok()
            });
            Ok(EcgOverlay {
                swap,
                dc,
                rt,
                bitmap: Some(bitmap),
                visual,
                solid,
                stroke,
                pixel_w: w0,
                pixel_h: h0,
                scale: 1.0,
                rect: Rect::new(0.0, 0.0, 108.0, 26.0),
                live: 0.0,
                color: crate::theme::rgb(148, 163, 184),
                animate: false,
                enabled: false,
                last_px_x: -99999.0,
                last_px_y: -99999.0,
            })
        }
    }

    fn resize(&mut self, pw: u32, ph: u32) {
        if pw == self.pixel_w && ph == self.pixel_h {
            return;
        }
        unsafe {
            self.dc.SetTarget(None::<&ID2D1Image>);
            self.bitmap = None;
            if self.swap.ResizeBuffers(2, pw, ph, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0)).is_ok() {
                if let Ok(bmp) = make_target_bitmap(&self.dc, &self.swap) {
                    if let Ok(img) = bmp.cast::<ID2D1Image>() {
                        self.dc.SetTarget(&img);
                    }
                    self.bitmap = Some(bmp);
                }
                self.pixel_w = pw;
                self.pixel_h = ph;
            }
        }
    }

    fn draw(&mut self, now_ms: u64) {
        if !self.enabled {
            return;
        }
        unsafe {
            self.rt.BeginDraw();
            self.rt.Clear(None);
            let s = self.scale;
            let m = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: 0.0, M32: 0.0 };
            self.rt.SetTransform(&m);
            let phase = if self.animate { (now_ms as f32 * 0.014) % ECG_PERIOD } else { 0.0 };
            let wave_w = 100.0f32;
            let wave_amp = 9.0f32;
            let local_x0 = 4.0f32;
            let local_cy = 13.0f32;
            let steps = 140usize;
            let factory = shared(|sh| sh.factory.clone());
            if let Ok(geo) = factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F { x: local_x0, y: local_cy - ecg_sample(phase) * 0.45 * wave_amp * self.live },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    for i in 1..=steps {
                        let px = wave_w * i as f32 / steps as f32;
                        let u = px / wave_w;
                        let bell = (std::f32::consts::PI * u).sin().clamp(0.0, 1.0);
                        let env = 0.45 + 0.55 * bell.powf(1.1);
                        let v = ecg_sample(px + phase) * env;
                        sink.AddLine(D2D_POINT_2F {
                            x: local_x0 + px,
                            y: local_cy - v * wave_amp * self.live,
                        });
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    self.solid.SetColor(&self.color);
                    self.rt.DrawGeometry(&geo, &self.solid, 1.7, self.stroke.as_ref());
                }
            }
            // 小图层使用异步呈现，不阻塞 UI 线程等待垂直同步
            let _ = self.dc.EndDraw(None, None);
            let _ = self.swap.Present(0, DXGI_PRESENT(0));
        }
    }
}
// ---------------- 渲染目标 ----------------

pub struct Gfx {
    pub hwnd: HWND,
    pub rt: ID2D1RenderTarget,
    dc: ID2D1DeviceContext,
    swap: IDXGISwapChain1,
    target_bitmap: Option<ID2D1Bitmap1>,
    _dcomp: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    pixel_w: u32,
    pixel_h: u32,
    pub solid: ID2D1SolidColorBrush,
    ecg: Option<EcgOverlay>,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    formats: HashMap<(u32, u32), IDWriteTextFormat>,
    transforms: Vec<Matrix3x2>,
    clip_depth: i32,
    entrance_scaled: bool,
    entrance_layer: bool,
}

unsafe fn make_target_bitmap(dc: &ID2D1DeviceContext, swap: &IDXGISwapChain1) -> Result<ID2D1Bitmap1, String> {
    let surface: windows::Win32::Graphics::Dxgi::IDXGISurface = swap.GetBuffer(0).map_err(|e| e.to_string())?;
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    dc.CreateBitmapFromDxgiSurface(&surface, Some(&props)).map_err(|e| e.to_string())
}

impl Gfx {
    pub fn new(hwnd: HWND) -> Result<Gfx, String> {
        init_graphics()?;
        unsafe {
            let mut rect = RECT::default();
            w32::GetClientRect(hwnd, &mut rect);
            let w = (rect.right - rect.left).max(1) as u32;
            let h = (rect.bottom - rect.top).max(1) as u32;
            let dpi = { let v = w32::GetDpiForWindow(hwnd); if v == 0 { 96 } else { v } };
            let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };

            let (d2d_device, dxgi_factory, dxgi_device) = shared(|s| {
                let dxgi: IDXGIDevice = s._d3d.cast().expect("idxgidevice");
                (s.d2d_device.clone(), s.dxgi_factory.clone(), dxgi)
            });
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let swap: IDXGISwapChain1 = dxgi_factory
                .CreateSwapChainForComposition(&dxgi_device, &desc, None)
                .map_err(|e| format!("{}: {}", crate::l10n::t("交换链创建失败"), e))?;
            // DirectComposition：把交换链内容挂到窗口上，支持预乘 alpha 透明（亚克力材质透出）
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device).map_err(|e| format!("{}: {}", crate::l10n::t("DirectComposition 初始化失败"), e))?;
            let dcomp_target: IDCompositionTarget = dcomp.CreateTargetForHwnd(hwnd, true).map_err(|e| e.to_string())?;
            let dcomp_visual: IDCompositionVisual = dcomp.CreateVisual().map_err(|e| e.to_string())?;
            dcomp_visual.SetContent(&swap).map_err(|e| e.to_string())?;
            dcomp_target.SetRoot(&dcomp_visual).map_err(|e| e.to_string())?;
            dcomp.Commit().map_err(|e| e.to_string())?;

            let dc: ID2D1DeviceContext = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| format!("{}: {}", crate::l10n::t("设备上下文创建失败"), e))?;
            let rt: ID2D1RenderTarget = dc.cast().map_err(|e| e.to_string())?;
            rt.SetDpi(96.0, 96.0);
            rt.SetTextAntialiasMode(windows::Win32::Graphics::Direct2D::D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let bitmap = make_target_bitmap(&dc, &swap)?;
            let img: ID2D1Image = bitmap.cast().map_err(|e| e.to_string())?;
            dc.SetTarget(&img);
            let solid = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None).map_err(|e| e.to_string())?;
            let ecg = EcgOverlay::new(&dxgi_device, &dxgi_factory, &d2d_device, &dcomp)?;
            dcomp_visual.AddVisual(&ecg.visual, true, None::<&IDCompositionVisual>).map_err(|e| e.to_string())?;
            dcomp.Commit().map_err(|e| e.to_string())?;
            Ok(Gfx {
                hwnd,
                rt,
                dc,
                swap,
                target_bitmap: Some(bitmap),
                _dcomp: dcomp,
                _dcomp_target: dcomp_target,
                _dcomp_visual: dcomp_visual,
                pixel_w: w,
                pixel_h: h,
                solid,
                ecg: Some(ecg),
                width: w as f32 / scale,
                height: h as f32 / scale,
                scale,
                formats: HashMap::new(),
                transforms: Vec::new(),
                clip_depth: 0,
                entrance_scaled: false,
                entrance_layer: false,
            })
        }
    }

    pub fn resize(&mut self) {
        unsafe {
            let mut rect = RECT::default();
            w32::GetClientRect(self.hwnd, &mut rect);
            let pw = (rect.right - rect.left).max(1) as u32;
            let ph = (rect.bottom - rect.top).max(1) as u32;
            let dpi = { let v = w32::GetDpiForWindow(self.hwnd); if v == 0 { 96 } else { v } };
            self.scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
            self.width = pw as f32 / self.scale;
            self.height = ph as f32 / self.scale;
            if pw == self.pixel_w && ph == self.pixel_h {
                return;
            }
            // 释放旧的后备缓冲引用，再调整交换链尺寸
            self.dc.SetTarget(None::<&ID2D1Image>);
            self.target_bitmap = None;
            if self.swap.ResizeBuffers(2, pw, ph, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0)).is_ok() {
                if let Ok(bmp) = make_target_bitmap(&self.dc, &self.swap) {
                    if let Ok(img) = bmp.cast::<ID2D1Image>() {
                        self.dc.SetTarget(&img);
                    }
                    self.target_bitmap = Some(bmp);
                }
                self.pixel_w = pw;
                self.pixel_h = ph;
            }
        }
    }

    pub fn begin(&mut self, clear: Option<Color>) {
        unsafe {
            self.rt.BeginDraw();
            match clear {
                Some(c) => {
                    self.rt.Clear(Some(&c));
                }
                None => {
                    self.rt.Clear(None);
                }
            }
            self.transforms.clear();
            let s = self.scale;
            let m = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: 0.0, M32: 0.0 };
            self.rt.SetTransform(&m);
            self.transforms.push(m);
            self.clip_depth = 0;
        }
    }

    pub fn end(&mut self) {
        unsafe {
            while self.clip_depth > 0 {
                self.rt.PopAxisAlignedClip();
                self.clip_depth -= 1;
            }
            if self.entrance_scaled {
                self.pop_transform();
                self.entrance_scaled = false;
            }
            if self.entrance_layer {
                self.dc.PopLayer();
                self.entrance_layer = false;
            }
            let _ = self.dc.EndDraw(None, None);
            // 垂直同步呈现（与屏幕刷新率对齐）
            let _ = self.swap.Present(1, DXGI_PRESENT(0));
        }
    }

    /// 窗口从托盘隐藏后重新显示时，重新把交换链接回 DirectComposition 并提交，
    /// 避免隐藏再显示后窗口内容丢失（整窗空白/透明）。
    pub fn recommit_composition(&mut self) {
        unsafe {
            let _ = self._dcomp_visual.SetContent(&self.swap);
            if let Some(o) = &self.ecg {
                let _ = o.visual.SetContent(&o.swap);
            }
            let _ = self._dcomp_target.SetRoot(&self._dcomp_visual);
            let _ = self._dcomp.Commit();
        }
    }

    /// 由主界面每帧同步心电图小图层的位置、颜色与是否播放，不触发主窗口整窗重绘。
    pub fn ecg_configure(&mut self, rect: Rect, live: f32, color: Color, visible: bool, animate: bool) {
        let scale = self.scale;
        let Some(o) = self.ecg.as_mut() else { return };
        o.enabled = visible;
        o.rect = rect;
        o.live = live.clamp(0.0, 1.0);
        o.color = color;
        o.animate = animate;
        o.scale = scale;
        let pw = (rect.w * scale).ceil().max(1.0) as u32;
        let ph = (rect.h * scale).ceil().max(1.0) as u32;
        o.resize(pw, ph);
        let px_x = rect.x * scale;
        let px_y = rect.y * scale;
        if (px_x - o.last_px_x).abs() > 0.01 || (px_y - o.last_px_y).abs() > 0.01 {
            unsafe {
                let _ = o.visual.SetOffsetX2(px_x);
                let _ = o.visual.SetOffsetY2(px_y);
            }
            o.last_px_x = px_x;
            o.last_px_y = px_y;
            unsafe {
                let _ = self._dcomp.Commit();
            }
        }
    }

    /// 仅绘制心电图小图层（约 162×39 像素），不重绘主界面其他内容。
    pub fn ecg_render(&mut self, now_ms: u64) {
        if let Some(o) = self.ecg.as_mut() {
            o.draw(now_ms);
        }
    }

    // ---- 变换 ----

    /// 内容入场效果：围绕锚点从略微缩小放大到原尺寸并淡入；背景不参与缩放/淡入。
    /// 结束由 end() 自动收尾，调用方无需手动 pop。
    pub fn push_entrance(&mut self, anchor_x: f32, anchor_y: f32, scale: f32, opacity: f32) {
        let op = opacity.clamp(0.0, 1.0);
        if op < 0.998 {
            unsafe {
                let params = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: self.width + 16.0,
                        bottom: self.height + 16.0,
                    },
                    geometricMask: ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: op,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                };
                self.dc.PushLayer(&params, None::<&ID2D1Layer>);
                self.entrance_layer = true;
            }
        }
        let sc = scale.clamp(0.5, 1.0);
        if (sc - 1.0).abs() >= 0.0005 {
            self.push_scale_about(anchor_x, anchor_y, sc);
            self.entrance_scaled = true;
        }
    }

    fn current_matrix(&self) -> Matrix3x2 {
        *self.transforms.last().unwrap()
    }

    // 以逻辑坐标 (cx, cy) 为中心缩放：先在逻辑坐标系内做围绕中心的缩放，
    // 再叠加当前变换（当前变换里含 DPI 缩放，必须先缩放后叠加，否则中心会偏移到左上角）
    pub fn push_scale_about(&mut self, cx: f32, cy: f32, s: f32) {
        if (s - 1.0).abs() < 0.0005 {
            return;
        }
        let cur = self.current_matrix();
        let t1 = Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: -cx, M32: -cy };
        let sc = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: 0.0, M32: 0.0 };
        let t2 = Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: cx, M32: cy };
        let local = mat_mul(mat_mul(mat_mul(t1, sc), t2), cur);
        self.transforms.push(local);
        unsafe {
            self.rt.SetTransform(&local);
        }
    }

    pub fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
            let m = self.current_matrix();
            unsafe {
                self.rt.SetTransform(&m);
            }
        }
    }

    // ---- 裁剪 ----

    pub fn push_clip(&mut self, r: Rect) {
        unsafe {
            let rr: D2D_RECT_F = r.into();
            self.rt.PushAxisAlignedClip(&rr, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.clip_depth += 1;
        }
    }

    pub fn pop_clip(&mut self) {
        if self.clip_depth > 0 {
            unsafe {
                self.rt.PopAxisAlignedClip();
            }
            self.clip_depth -= 1;
        }
    }

    // ---- 基本图形 ----

    fn set(&self, c: Color) {
        unsafe {
            self.solid.SetColor(&c);
        }
    }

    pub fn fill_rect(&self, r: Rect, c: Color) {
        if c.a <= 0.0 || r.is_empty() {
            return;
        }
        self.set(c);
        let rr: D2D_RECT_F = r.into();
        unsafe {
            self.rt.FillRectangle(&rr, &self.solid);
        }
    }

    pub fn fill_round_rect(&self, r: Rect, radius: f32, c: Color) {
        if c.a <= 0.0 || r.is_empty() {
            return;
        }
        let radius = radius.max(0.0).min(r.w / 2.0).min(r.h / 2.0);
        if radius <= 0.1 {
            self.fill_rect(r, c);
            return;
        }
        self.set(c);
        let rr = D2D1_ROUNDED_RECT { rect: r.into(), radiusX: radius, radiusY: radius };
        unsafe {
            self.rt.FillRoundedRectangle(&rr, &self.solid);
        }
    }

    pub fn stroke_round_rect(&self, r: Rect, radius: f32, c: Color, width: f32) {
        if c.a <= 0.0 || r.is_empty() {
            return;
        }
        let radius = radius.max(0.0).min(r.w / 2.0).min(r.h / 2.0);
        self.set(c);
        let rr = D2D1_ROUNDED_RECT { rect: r.into(), radiusX: radius, radiusY: radius };
        unsafe {
            self.rt.DrawRoundedRectangle(&rr, &self.solid, width, None);
        }
    }

    pub fn stroke_rect(&self, r: Rect, c: Color, width: f32) {
        self.stroke_round_rect(r, 0.0, c, width);
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, c: Color) {
        if c.a <= 0.0 || radius <= 0.0 {
            return;
        }
        self.set(c);
        let e = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt.FillEllipse(&e, &self.solid);
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, radius: f32, c: Color, width: f32) {
        if c.a <= 0.0 || radius <= 0.0 {
            return;
        }
        self.set(c);
        let e = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt.DrawEllipse(&e, &self.solid, width, None);
        }
    }

    pub fn fill_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: Color) {
        if c.a <= 0.0 || rx <= 0.0 || ry <= 0.0 {
            return;
        }
        self.set(c);
        let e = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: rx,
            radiusY: ry,
        };
        unsafe {
            self.rt.FillEllipse(&e, &self.solid);
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, c: Color, width: f32) {
        if c.a <= 0.0 {
            return;
        }
        self.set(c);
        unsafe {
            self.rt.DrawLine(D2D_POINT_2F { x: x1, y: y1 }, D2D_POINT_2F { x: x2, y: y2 }, &self.solid, width, None);
        }
    }

    /// 折线（圆头圆角描边）
    pub fn polyline(&self, pts: &[(f32, f32)], c: Color, width: f32, closed: bool, filled: bool) {
        if c.a <= 0.0 || pts.len() < 2 {
            return;
        }
        unsafe {
            let factory = shared(|s| s.factory.clone());
            let Ok(geo) = factory.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(D2D_POINT_2F { x: pts[0].0, y: pts[0].1 }, if filled { D2D1_FIGURE_BEGIN_FILLED } else { windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_BEGIN_HOLLOW });
            for p in &pts[1..] {
                sink.AddLine(D2D_POINT_2F { x: p.0, y: p.1 });
            }
            sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            let _ = sink.Close();
            self.set(c);
            if filled {
                self.rt.FillGeometry(&geo, &self.solid, None);
            } else {
                let style = self.round_stroke_style();
                self.rt.DrawGeometry(&geo, &self.solid, width, style.as_ref());
            }
        }
    }

    fn round_stroke_style(&self) -> Option<ID2D1StrokeStyle> {
        unsafe {
            let factory = shared(|s| s.factory.clone());
            let props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            factory.CreateStrokeStyle(&props, None).ok()
        }
    }

    // ---- 渐变 ----

    pub fn fill_linear_gradient(&self, r: Rect, radius: f32, start: (f32, f32), end: (f32, f32), stops: &[(f32, Color)]) {
        if r.is_empty() || stops.is_empty() {
            return;
        }
        unsafe {
            let gs: Vec<D2D1_GRADIENT_STOP> = stops
                .iter()
                .map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: *c })
                .collect();
            let Ok(coll) = self.rt.CreateGradientStopCollection(&gs, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: D2D_POINT_2F { x: start.0, y: start.1 },
                endPoint: D2D_POINT_2F { x: end.0, y: end.1 },
            };
            let Ok(brush) = self.rt.CreateLinearGradientBrush(&props, None, &coll) else { return };
            if radius > 0.1 {
                let rr = D2D1_ROUNDED_RECT { rect: r.into(), radiusX: radius, radiusY: radius };
                self.rt.FillRoundedRectangle(&rr, &brush);
            } else {
                let rr: D2D_RECT_F = r.into();
                self.rt.FillRectangle(&rr, &brush);
            }
        }
    }

    pub fn fill_radial_gradient(&self, cx: f32, cy: f32, rx: f32, ry: f32, stops: &[(f32, Color)]) {
        if rx <= 0.0 || ry <= 0.0 || stops.is_empty() {
            return;
        }
        unsafe {
            let gs: Vec<D2D1_GRADIENT_STOP> = stops
                .iter()
                .map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: *c })
                .collect();
            let Ok(coll) = self.rt.CreateGradientStopCollection(&gs, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: D2D_POINT_2F { x: cx, y: cy },
                gradientOriginOffset: D2D_POINT_2F { x: 0.0, y: 0.0 },
                radiusX: rx,
                radiusY: ry,
            };
            let Ok(brush) = self.rt.CreateRadialGradientBrush(&props, None, &coll) else { return };
            let e = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            };
            self.rt.FillEllipse(&e, &brush);
        }
    }

    // ---- 文本 ----

    fn text_format(&mut self, size: f32, weight: u32) -> IDWriteTextFormat {
        let key = ((size * 10.0).round() as u32, weight);
        if let Some(f) = self.formats.get(&key) {
            return f.clone();
        }
        let (dwrite, family, collection) = shared(|s| (s.dwrite.clone(), s.font_family.clone(), s.font_collection.clone()));
        let wfam: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
        let mk = |fname: PCWSTR, coll: Option<&IDWriteFontCollection>| unsafe {
            dwrite.CreateTextFormat(
                fname,
                coll,
                font_weight(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )
        };
        let fmt = mk(PCWSTR(wfam.as_ptr()), collection.as_ref()).or_else(|_| {
            let reg: Vec<u16> = "Resource Han Rounded CN".encode_utf16().chain(std::iter::once(0)).collect();
            mk(PCWSTR(reg.as_ptr()), collection.as_ref()).or_else(|_| mk(w!("Microsoft YaHei UI"), None))
        });
        let fmt = match fmt {
            Ok(f) => f,
            Err(_) => {
                // 极端兜底：返回一个默认格式（不应发生）
                unsafe {
                    dwrite
                        .CreateTextFormat(
                            w!("Segoe UI"),
                            None,
                            font_weight(weight),
                            DWRITE_FONT_STYLE_NORMAL,
                            DWRITE_FONT_STRETCH_NORMAL,
                            size,
                            w!("en-US"),
                        )
                        .expect("create text format")
                }
            }
        };
        unsafe {
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        }
        self.formats.insert(key, fmt.clone());
        fmt
    }

    fn make_layout(&mut self, text: &str, width: f32, height: f32, size: f32, weight: u32, h: HAlign, v: VAlign, wrap: bool) -> Option<IDWriteTextLayout> {
        let fmt = self.text_format(size, weight);
        unsafe {
            let _ = fmt.SetTextAlignment(match h {
                HAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                HAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                HAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(match v {
                VAlign::Top => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                VAlign::Center => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                VAlign::Bottom => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
            });
            let _ = fmt.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP });
        }
        let dwrite = shared(|s| s.dwrite.clone());
        let units: Vec<u16> = text.encode_utf16().collect();
        unsafe { dwrite.CreateTextLayout(&units, &fmt, width.max(1.0), height.max(1.0)).ok() }
    }

    pub fn measure(&mut self, text: &str, size: f32, weight: u32) -> (f32, f32) {
        if text.is_empty() {
            return (0.0, size * 1.3);
        }
        let Some(layout) = self.make_layout(text, 100000.0, 100000.0, size, weight, HAlign::Left, VAlign::Top, false) else {
            return (text.chars().count() as f32 * size * 0.6, size * 1.3);
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = layout.GetMetrics(&mut m);
        }
        (m.widthIncludingTrailingWhitespace.max(m.width), m.height)
    }

    /// 测量自动换行后的尺寸；段落（换行分段）之间额外留出固定间距 PARA_GAP
    pub fn measure_wrapped(&mut self, text: &str, size: f32, weight: u32, max_w: f32) -> (f32, f32) {
        let max_w = max_w.max(1.0);
        let segs: Vec<&str> = text.split('\n').collect();
        let mut wmax = 0.0f32;
        let mut total_h = 0.0f32;
        let fallback_lh = (size * 1.25).max(self.measure("中Ay", size, weight).1);
        for (i, seg) in segs.iter().enumerate() {
            if seg.is_empty() {
                total_h += fallback_lh;
            } else if let Some(layout) = self.make_layout(seg, max_w, 100000.0, size, weight, HAlign::Left, VAlign::Top, true) {
                let mut m = DWRITE_TEXT_METRICS::default();
                unsafe {
                    let _ = layout.GetMetrics(&mut m);
                }
                wmax = wmax.max(m.widthIncludingTrailingWhitespace.min(max_w));
                total_h += m.height.max(fallback_lh);
            } else {
                let w = seg.chars().count() as f32 * size * 0.6;
                wmax = wmax.max(w.min(max_w));
                total_h += ((w / max_w).ceil().max(1.0)) * fallback_lh;
            }
            if i + 1 < segs.len() {
                total_h += PARA_GAP;
            }
        }
        (wmax, total_h.max(fallback_lh))
    }

    /// 左上角起绘制单行文本，不裁剪。
    pub fn draw_text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: u32, color: Color) {
        if text.is_empty() || color.a <= 0.0 {
            return;
        }
        let Some(layout) = self.make_layout(text, 100000.0, 100000.0, size, weight, HAlign::Left, VAlign::Top, false) else { return };
        self.set(color);
        unsafe {
            self.rt.DrawTextLayout(D2D_POINT_2F { x, y }, &layout, &self.solid, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }

    /// 在矩形内绘制文本（对齐 / 换行 / 省略号）。
    pub fn draw_text_in(&mut self, r: Rect, text: &str, size: f32, weight: u32, color: Color, h: HAlign, v: VAlign, wrap: bool, ellipsis: bool) {
        if text.is_empty() || color.a <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        // 多段落说明：逐段绘制，段间留出固定空隙，阅读更有层次
        if wrap && !ellipsis && text.contains('\n') {
            let segs: Vec<&str> = text.split('\n').collect();
            let fallback_lh = (size * 1.25).max(self.measure("中Ay", size, weight).1);
            self.set(color);
            let mut y = r.y;
            for (i, seg) in segs.iter().enumerate() {
                let mut drawn_h = fallback_lh;
                if !seg.is_empty() {
                    if let Some(layout) = self.make_layout(seg, r.w, 100000.0, size, weight, h, VAlign::Top, true) {
                        let mut m = DWRITE_TEXT_METRICS::default();
                        unsafe {
                            let _ = layout.GetMetrics(&mut m);
                            self.rt.DrawTextLayout(D2D_POINT_2F { x: r.x, y }, &layout, &self.solid, D2D1_DRAW_TEXT_OPTIONS_NONE);
                        }
                        drawn_h = m.height.max(fallback_lh);
                    }
                }
                y += drawn_h;
                if i + 1 < segs.len() {
                    y += PARA_GAP;
                }
            }
            return;
        }
        let Some(layout) = self.make_layout(text, r.w, r.h, size, weight, h, v, wrap && !ellipsis) else { return };
        if ellipsis {
            let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            unsafe {
                let _ = layout.SetTrimming(&trimming, None);
            }
        }
        self.set(color);
        unsafe {
            self.rt.DrawTextLayout(D2D_POINT_2F { x: r.x, y: r.y }, &layout, &self.solid, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    /// 使用 Segoe MDL2 Assets 字体绘制图标字形，居中于 rect
    pub fn draw_glyph(&mut self, rect: Rect, glyph: char, size: f32, color: Color) {
        let dwrite = shared(|s| s.dwrite.clone());
        let fmt = unsafe {
            dwrite.CreateTextFormat(
                w!("Segoe MDL2 Assets"),
                None,
                font_weight(400),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-US"),
            )
        };
        let Ok(fmt) = fmt else { return };
        unsafe {
            let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        }
        let units: Vec<u16> = vec![glyph as u16];
        if let Ok(layout) = unsafe { dwrite.CreateTextLayout(&units, &fmt, rect.w.max(1.0), rect.h.max(1.0)) } {
            self.set(color);
            unsafe {
                self.rt.DrawTextLayout(D2D_POINT_2F { x: rect.x, y: rect.y }, &layout, &self.solid, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        }
    }

    // ---- 位图 ----

    pub fn bitmap_from_hicon(&self, hicon: windows::Win32::UI::WindowsAndMessaging::HICON) -> Option<ID2D1Bitmap> {
        unsafe {
            let wic_bmp = shared(|s| s.wic.CreateBitmapFromHICON(hicon).ok())?;
            // HICON 得到的是直通 alpha 的 32bppBGRA；Direct2D 要求预乘 alpha，先用 WIC 转成 32bppPBGRA
            let conv = shared(|s| s.wic.CreateFormatConverter().ok())?;
            conv.Initialize(&wic_bmp, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
                .ok()?;
            self.rt.CreateBitmapFromWicBitmap(&conv, None).ok()
        }
    }

    pub fn draw_bitmap(&self, bmp: &ID2D1Bitmap, dst: Rect, opacity: f32) {
        if opacity <= 0.0 {
            return;
        }
        unsafe {
            let r: D2D_RECT_F = dst.into();
            self.rt.DrawBitmap(
                bmp,
                Some(&r),
                opacity,
                windows::Win32::Graphics::Direct2D::D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }
}

fn mat_mul(a: Matrix3x2, b: Matrix3x2) -> Matrix3x2 {
    Matrix3x2 {
        M11: a.M11 * b.M11 + a.M12 * b.M21,
        M12: a.M11 * b.M12 + a.M12 * b.M22,
        M21: a.M21 * b.M11 + a.M22 * b.M21,
        M22: a.M21 * b.M12 + a.M22 * b.M22,
        M31: a.M31 * b.M11 + a.M32 * b.M21 + b.M31,
        M32: a.M31 * b.M12 + a.M32 * b.M22 + b.M32,
    }
}

#[allow(dead_code)]
fn _unused(_: D2D1_ROUNDED_RECT, _: ID2D1Brush, _: ID2D1RenderTarget, _: ID2D1GradientStopCollection, _: D2D1_BRUSH_PROPERTIES, _: D2D1_BEZIER_SEGMENT, _: ID2D1PathGeometry) {}