use std::mem::{ManuallyDrop, size_of};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_BRUSH_PROPERTIES1, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_BRUSH_PROPERTIES, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Bitmap, ID2D1Bitmap1, ID2D1Device,
    ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter, IDXGIDevice,
    IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::core::{BOOL, Interface, w};

pub fn apply_window_backdrop(hwnd: HWND, mica: bool) {
    unsafe {
        let dark: BOOL = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            size_of::<BOOL>() as u32,
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let border_col: u32 = 0x00403A36;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_col as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let backdrop: DWM_SYSTEMBACKDROP_TYPE = if mica {
            DWMSBT_MAINWINDOW
        } else {
            DWMSBT_TRANSIENTWINDOW
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const _,
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        );
    }
}

pub struct GlassGpu {
    pub d3d_device: ID3D11Device,
    pub d3d_context: ID3D11DeviceContext,
    pub dxgi_device: IDXGIDevice,
    pub dxgi_factory: IDXGIFactory2,
    pub d2d_factory: ID2D1Factory1,
    pub d2d_device: ID2D1Device,
    pub dcomp: IDCompositionDevice,
}

impl GlassGpu {
    /// Initializes minimal GPU pipeline (skips DirectWrite until a UI window is actually opened).
    pub fn new() -> Result<Self, String> {
        unsafe {
            let levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_0,
            ];
            let mut d3d_device = None;
            let mut d3d_context = None;

            let hr = D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            );
            if hr.is_err() {
                D3D11CreateDevice(
                    None::<&IDXGIAdapter>,
                    D3D_DRIVER_TYPE_WARP,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    Some(&mut d3d_context),
                )
                .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;
            }

            let d3d_device = d3d_device.ok_or("No D3D11 device")?;
            let d3d_context = d3d_context.ok_or("No D3D11 context")?;

            if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            let dxgi_device: IDXGIDevice = d3d_device
                .cast()
                .map_err(|e| format!("IDXGIDevice cast failed: {e}"))?;
            let adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| format!("GetAdapter failed: {e}"))?;
            let dxgi_factory: IDXGIFactory2 = adapter
                .GetParent()
                .map_err(|e| format!("GetParent IDXGIFactory2 failed: {e}"))?;

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;
            let d2d_device = d2d_factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| format!("CreateDevice D2D failed: {e}"))?;

            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| format!("DCompositionCreateDevice failed: {e}"))?;

            Ok(Self {
                d3d_device,
                d3d_context,
                dxgi_device,
                dxgi_factory,
                d2d_factory,
                d2d_device,
                dcomp,
            })
        }
    }
}

pub struct UiFonts {
    pub font_title: IDWriteTextFormat,
    pub font_semibold: IDWriteTextFormat,
    pub font_medium: IDWriteTextFormat,
    pub font_regular: IDWriteTextFormat,
    pub font_small: IDWriteTextFormat,
}

impl UiFonts {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;
            Ok(Self {
                font_title: make_font(&dwrite, 19.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                font_semibold: make_font(&dwrite, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                font_medium: make_font(&dwrite, 13.5, DWRITE_FONT_WEIGHT_MEDIUM)?,
                font_regular: make_font(&dwrite, 13.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                font_small: make_font(&dwrite, 11.5, DWRITE_FONT_WEIGHT_NORMAL)?,
            })
        }
    }
}

fn make_font(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat, String> {
    unsafe {
        let fmt = dwrite
            .CreateTextFormat(
                w!("Segoe UI Variable Display"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )
            .or_else(|_| {
                dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )
            })
            .map_err(|e| format!("CreateTextFormat failed: {e}"))?;
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        Ok(fmt)
    }
}

pub struct GlassSurface {
    pub swap_chain: IDXGISwapChain1,
    pub d2d_ctx: ID2D1DeviceContext,
    pub _target: IDCompositionTarget,
    pub _visual: IDCompositionVisual,
    pub width: u32,
    pub height: u32,
    pub dpi: f32,
}

impl GlassSurface {
    pub fn create(
        gpu: &GlassGpu,
        hwnd: HWND,
        width: u32,
        height: u32,
        dpi: f32,
    ) -> Result<Self, String> {
        unsafe {
            let w = width.max(1);
            let h = height.max(1);
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let swap_chain = gpu
                .dxgi_factory
                .CreateSwapChainForComposition(&gpu.d3d_device, &desc, None)
                .map_err(|e| format!("CreateSwapChainForComposition failed: {e}"))?;

            let target = gpu
                .dcomp
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| format!("CreateTargetForHwnd failed: {e}"))?;
            let visual = gpu
                .dcomp
                .CreateVisual()
                .map_err(|e| format!("CreateVisual failed: {e}"))?;
            visual
                .SetContent(&swap_chain)
                .map_err(|e| format!("SetContent failed: {e}"))?;
            target
                .SetRoot(&visual)
                .map_err(|e| format!("SetRoot failed: {e}"))?;
            gpu.dcomp
                .Commit()
                .map_err(|e| format!("dcomp.Commit failed: {e}"))?;

            let d2d_ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| format!("CreateDeviceContext failed: {e}"))?;
            d2d_ctx.SetDpi(dpi, dpi);

            let mut surface = Self {
                swap_chain,
                d2d_ctx,
                _target: target,
                _visual: visual,
                width: w,
                height: h,
                dpi,
            };
            surface.bind_backbuffer()?;
            Ok(surface)
        }
    }

    fn bind_backbuffer(&mut self) -> Result<(), String> {
        unsafe {
            let backbuffer: IDXGISurface = self
                .swap_chain
                .GetBuffer(0)
                .map_err(|e| format!("SwapChain GetBuffer failed: {e}"))?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: ManuallyDrop::new(None),
            };
            let target_bmp = self
                .d2d_ctx
                .CreateBitmapFromDxgiSurface(&backbuffer, Some(&props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface failed: {e}"))?;
            self.d2d_ctx.SetTarget(&target_bmp);
            self.d2d_ctx.SetDpi(self.dpi, self.dpi);
            Ok(())
        }
    }

    pub fn resize(&mut self, width: u32, height: u32, dpi: f32) -> Result<(), String> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h && (self.dpi - dpi).abs() < 0.1 {
            return Ok(());
        }
        unsafe {
            self.d2d_ctx.SetTarget(None);
            self.swap_chain
                .ResizeBuffers(0, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))
                .map_err(|e| format!("ResizeBuffers failed: {e}"))?;
            self.width = w;
            self.height = h;
            self.dpi = dpi;
            self.bind_backbuffer()
        }
    }

    pub fn begin_draw(&self) {
        unsafe {
            self.d2d_ctx.BeginDraw();
            self.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
    }

    pub fn end_draw(&self) {
        unsafe {
            let _ = self.d2d_ctx.EndDraw(None, None);
            let _ = self.swap_chain.Present(1, DXGI_PRESENT(0));
        }
    }

    pub fn logical_size(&self) -> (f32, f32) {
        let scale = (self.dpi / 96.0).max(1.0);
        (self.width as f32 / scale, self.height as f32 / scale)
    }
}

pub fn rgba_color(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub fn make_brush(ctx: &ID2D1DeviceContext, color: D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> {
    unsafe { ctx.CreateSolidColorBrush(&color, None).ok() }
}

pub fn draw_glass_card(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    fill: D2D1_COLOR_F,
    border: D2D1_COLOR_F,
    border_width: f32,
) {
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        if let Some(fill_b) = make_brush(ctx, fill) {
            ctx.FillRoundedRectangle(&rr, &fill_b);
        }
        if border_width > 0.0 {
            if let Some(border_b) = make_brush(ctx, border) {
                ctx.DrawRoundedRectangle(&rr, &border_b, border_width, None);
            }
        }
    }
}

/// Draws a bitmap aspect-filled inside a smooth rounded rectangle using `ID2D1BitmapBrush1`.
pub fn draw_rounded_bitmap(
    ctx: &ID2D1DeviceContext,
    bmp: &ID2D1Bitmap1,
    dst: D2D_RECT_F,
    radius: f32,
) {
    unsafe {
        let sz = bmp.GetPixelSize();
        let sw = sz.width.max(1) as f32;
        let sh = sz.height.max(1) as f32;
        let dw = (dst.right - dst.left).max(1.0);
        let dh = (dst.bottom - dst.top).max(1.0);
        let scale = (dw / sw).max(dh / sh);
        let tx = dst.left + (dw - sw * scale) * 0.5;
        let ty = dst.top + (dh - sh * scale) * 0.5;

        let bprops = D2D1_BITMAP_BRUSH_PROPERTIES1 {
            extendModeX: D2D1_EXTEND_MODE_CLAMP,
            extendModeY: D2D1_EXTEND_MODE_CLAMP,
            interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
        };
        let props = D2D1_BRUSH_PROPERTIES {
            opacity: 1.0,
            transform: windows_numerics::Matrix3x2 {
                m11: scale,
                m12: 0.0,
                m21: 0.0,
                m22: scale,
                m31: tx,
                m32: ty,
            },
        };
        if let Ok(base) = bmp.cast::<ID2D1Bitmap>() {
            if let Ok(brush) = ctx.CreateBitmapBrush(&base, Some(&bprops), Some(&props)) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: dst,
                    radiusX: radius,
                    radiusY: radius,
                };
                ctx.FillRoundedRectangle(&rr, &brush);
            }
        }
    }
}

pub fn draw_toggle_switch(
    ctx: &ID2D1DeviceContext,
    r: D2D_RECT_F,
    on: bool,
    hovered: bool,
) {
    let h = (r.bottom - r.top).max(14.0);
    let rad = h * 0.5;
    let fill = if on {
        rgba_color(72, 180, 238, if hovered { 1.0 } else { 0.88 })
    } else {
        rgba_color(255, 255, 255, if hovered { 0.16 } else { 0.10 })
    };
    let border = if on {
        rgba_color(140, 220, 255, 0.55)
    } else {
        rgba_color(255, 255, 255, 0.25)
    };
    draw_glass_card(ctx, r, rad, fill, border, 1.0);

    let pad = 3.0;
    let knob_d = h - pad * 2.0;
    let kx = if on { r.right - pad - knob_d } else { r.left + pad };
    let ky = r.top + pad;
    draw_glass_card(
        ctx,
        rect(kx, ky, kx + knob_d, ky + knob_d),
        knob_d * 0.5,
        if on {
            rgba_color(16, 20, 28, 0.96)
        } else {
            rgba_color(228, 234, 244, 0.90)
        },
        rgba_color(0, 0, 0, 0.0),
        0.0,
    );
}

#[derive(Clone, Copy)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

pub fn draw_text(
    ctx: &ID2D1DeviceContext,
    text: &str,
    fmt: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    color: D2D1_COLOR_F,
    align: TextAlign,
    wrap: bool,
) {
    unsafe {
        let _ = fmt.SetTextAlignment(match align {
            TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        });
        let _ = fmt.SetParagraphAlignment(if wrap {
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR
        } else {
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER
        });
        let _ = fmt.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        });

        if let Some(brush) = make_brush(ctx, color) {
            let wide: Vec<u16> = text.encode_utf16().collect();
            ctx.DrawText(
                &wide,
                fmt,
                &rect,
                &brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP
                    | windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

pub fn bitmap_from_hbitmap(ctx: &ID2D1DeviceContext, hbm: HBITMAP) -> Option<ID2D1Bitmap1> {
    unsafe {
        if hbm.is_invalid() {
            return None;
        }
        let mut bmp = BITMAP::default();
        if GetObjectW(
            HGDIOBJ(hbm.0),
            size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut _ as *mut _),
        ) == 0
        {
            return None;
        }
        let w = bmp.bmWidth.max(1) as u32;
        let h = bmp.bmHeight.abs().max(1) as u32;

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bgra = vec![0u8; (w * h * 4) as usize];
        let hdc = CreateCompatibleDC(None);
        let ok = GetDIBits(
            hdc,
            hbm,
            0,
            h,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        ) != 0;
        let _ = DeleteDC(hdc);
        if !ok {
            return None;
        }
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: Default::default(),
            colorContext: ManuallyDrop::new(None),
        };
        ctx.CreateBitmap(
            D2D_SIZE_U {
                width: w,
                height: h,
            },
            Some(bgra.as_ptr() as *const _),
            w * 4,
            &props,
        )
        .ok()
    }
}

pub fn pt_in_rect(x: f32, y: f32, r: D2D_RECT_F) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

pub fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

pub fn aspect_fill_rect(src_w: f32, src_h: f32, dst_w: f32, dst_h: f32) -> D2D_RECT_F {
    if src_w <= 0.0 || src_h <= 0.0 || dst_w <= 0.0 || dst_h <= 0.0 {
        return rect(0.0, 0.0, dst_w, dst_h);
    }
    let scale = (dst_w / src_w).max(dst_h / src_h);
    let rw = src_w * scale;
    let rh = src_h * scale;
    let x = (dst_w - rw) * 0.5;
    let y = (dst_h - rh) * 0.5;
    rect(x, y, x + rw, y + rh)
}
