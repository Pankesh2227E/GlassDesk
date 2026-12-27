use std::fs::File;
use std::io::BufReader;
use std::mem::ManuallyDrop;
use std::path::Path;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HWND, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_PROPERTIES1, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, K32EmptyWorkingSet, PROCESS_MEMORY_COUNTERS,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcess, GetCurrentThreadId};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

use crate::glass::{GlassGpu, bitmap_from_hbitmap};

pub fn force_foreground(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        if fg_tid != 0 && fg_tid != cur_tid {
            let _ = AttachThreadInput(cur_tid, fg_tid, true);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        } else {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub fn get_process_ram_mb() -> f64 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok() {
            pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

pub fn trim_working_set() {
    unsafe {
        let proc = GetCurrentProcess();
        let _ = K32EmptyWorkingSet(proc);
        let _ = SetProcessWorkingSetSizeEx(proc, usize::MAX, usize::MAX, Default::default());
    }
}

pub fn pick_wallpaper_file(owner: HWND) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 512];
        let filter: Vec<u16> = "Live & Static Wallpapers (*.mp4;*.gif;*.webp;*.mov;*.mkv;*.jpg;*.png)\0*.mp4;*.gif;*.webp;*.mov;*.mkv;*.jpg;*.jpeg;*.png\0MP4 Video (*.mp4)\0*.mp4\0Animated GIF (*.gif)\0*.gif\0WebP Image (*.webp)\0*.webp\0All Files (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "Choose Wallpaper (MP4 / GIF / WebP / JPG / PNG)\0"
            .encode_utf16()
            .collect();
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: owner,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            nFilterIndex: 1,
            lpstrFile: PWSTR(buf.as_mut_ptr()),
            nMaxFile: buf.len() as u32,
            lpstrTitle: PCWSTR(title.as_ptr()),
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if GetOpenFileNameW(&mut ofn).as_bool() {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..end]))
        } else {
            None
        }
    }
}

/// Extracts a compact preview thumbnail (capped to 360x204) for `.mp4`, `.gif`, `.webp`, or images.
pub fn extract_wallpaper_thumbnail(
    ctx: &ID2D1DeviceContext,
    path: &str,
    w: i32,
    h: i32,
) -> Option<ID2D1Bitmap1> {
    if !Path::new(path).exists() {
        return None;
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    if ext == "gif" {
        if let Some(bmp) = decode_gif_first_frame_bmp(ctx, path) {
            return Some(bmp);
        }
    } else if ext == "webp" {
        if let Some(bmp) = decode_webp_first_frame_bmp(ctx, path) {
            return Some(bmp);
        }
    }

    unsafe {
        let wide = HSTRING::from(path);
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbm = factory
            .GetImage(
                SIZE { cx: w, cy: h },
                SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;
        let bmp = bitmap_from_hbitmap(ctx, hbm);
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        bmp
    }
}

/// Captures a D3D11 backbuffer texture to a lightweight JPEG file on disk via WIC.
pub fn save_d3d_texture_to_jpeg(
    gpu: &GlassGpu,
    tex: &ID3D11Texture2D,
    dst: &Path,
) -> Result<(), String> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        if desc.Width == 0 || desc.Height == 0 {
            return Err("empty texture".into());
        }

        let mut staging_desc = desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        staging_desc.MiscFlags = 0;
        staging_desc.MipLevels = 1;
        staging_desc.ArraySize = 1;

        let mut staging: Option<ID3D11Texture2D> = None;
        gpu.d3d_device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .map_err(|e| format!("CreateTexture2D staging: {e}"))?;
        let staging = staging.ok_or("No staging texture")?;

        gpu.d3d_context.CopyResource(&staging, tex);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.d3d_context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("Map staging: {e}"))?;

        let w = desc.Width as usize;
        let h = desc.Height as usize;
        let row_pitch = mapped.RowPitch as usize;
        let mut bgr = vec![0u8; w * h * 3];

        let src_ptr = mapped.pData as *const u8;
        for y in 0..h {
            let row_slice = std::slice::from_raw_parts(src_ptr.add(y * row_pitch), w * 4);
            let dst_row = &mut bgr[y * w * 3..(y + 1) * w * 3];
            for (px_s, px_d) in row_slice.chunks_exact(4).zip(dst_row.chunks_exact_mut(3)) {
                px_d[0] = px_s[0];
                px_d[1] = px_s[1];
                px_d[2] = px_s[2];
            }
        }
        gpu.d3d_context.Unmap(&staging, 0);
        drop(staging);

        save_bgr24_to_jpeg(desc.Width, desc.Height, &bgr, dst)
    }
}

pub fn save_bgra_to_jpeg(w: u32, h: u32, bgra: &[u8], dst: &Path) -> Result<(), String> {
    let mut bgr = Vec::with_capacity((w * h * 3) as usize);
    for px in bgra.chunks_exact(4) {
        bgr.extend_from_slice(&px[..3]);
    }
    save_bgr24_to_jpeg(w, h, &bgr, dst)
}

fn save_bgr24_to_jpeg(w: u32, h: u32, bgr: &[u8], dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory: {e}"))?;
        let stream = factory
            .CreateStream()
            .map_err(|e| format!("WIC stream: {e}"))?;
        let wide = HSTRING::from(dst.to_string_lossy().as_ref());
        stream
            .InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE.0)
            .map_err(|e| format!("WIC open write: {e}"))?;

        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .map_err(|e| format!("WIC jpeg encoder: {e}"))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("WIC encoder init: {e}"))?;

        let mut frame = None;
        let mut bag = None;
        encoder
            .CreateNewFrame(&mut frame, &mut bag)
            .map_err(|e| format!("WIC new frame: {e}"))?;
        let frame = frame.ok_or("No WIC frame")?;
        frame
            .Initialize(bag.as_ref())
            .map_err(|e| format!("WIC frame init: {e}"))?;
        frame
            .SetSize(w, h)
            .map_err(|e| format!("WIC set size: {e}"))?;

        let mut pf = GUID_WICPixelFormat24bppBGR;
        frame
            .SetPixelFormat(&mut pf)
            .map_err(|e| format!("WIC set pixel format: {e}"))?;
        frame
            .WritePixels(h, w * 3, bgr)
            .map_err(|e| format!("WIC write pixels: {e}"))?;
        frame.Commit().map_err(|e| format!("WIC frame commit: {e}"))?;
        encoder
            .Commit()
            .map_err(|e| format!("WIC encoder commit: {e}"))?;
        Ok(())
    }
}

/// Decodes a JPEG, PNG, or BMP image via Windows Imaging Component directly into a D2D1 bitmap.
pub fn load_wic_bitmap(
    ctx: &ID2D1DeviceContext,
    path: &str,
) -> Result<(u32, u32, ID2D1Bitmap1), String> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory: {e}"))?;
        let wide = HSTRING::from(path);
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|e| format!("WIC open image: {e}"))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|e| format!("WIC get frame: {e}"))?;
        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| format!("WIC converter: {e}"))?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("WIC convert PBGRA: {e}"))?;

        let mut w = 0u32;
        let mut h = 0u32;
        converter
            .GetSize(&mut w, &mut h)
            .map_err(|e| format!("WIC get size: {e}"))?;
        let w = w.max(1);
        let h = h.max(1);

        let mut buf = vec![0u8; (w * h * 4) as usize];
        converter
            .CopyPixels(std::ptr::null(), w * 4, &mut buf)
            .map_err(|e| format!("WIC copy pixels: {e}"))?;

        let bmp = create_bgra_bmp(ctx, w, h, &buf).ok_or("CreateBitmap WIC")?;
        Ok((w, h, bmp))
    }
}

fn decode_gif_first_frame_bmp(ctx: &ID2D1DeviceContext, path: &str) -> Option<ID2D1Bitmap1> {
    let f = File::open(path).ok()?;
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut dec = opts.read_info(BufReader::new(f)).ok()?;
    let frame = dec.read_next_frame().ok()??;
    let w = frame.width as u32;
    let h = frame.height as u32;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for (s, d) in frame.buffer.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = 255;
    }
    let (tw, th, small) = downsample_bgra_max(&bgra, w, h, 360, 204);
    create_bgra_bmp(ctx, tw, th, &small)
}

fn decode_webp_first_frame_bmp(ctx: &ID2D1DeviceContext, path: &str) -> Option<ID2D1Bitmap1> {
    let f = File::open(path).ok()?;
    let mut dec = image_webp::WebPDecoder::new(BufReader::new(f)).ok()?;
    let (w, h) = dec.dimensions();
    let sz = dec.output_buffer_size()?;
    let mut raw = vec![0u8; sz];
    if dec.is_animated() {
        dec.read_frame(&mut raw).ok()?;
    } else {
        dec.read_image(&mut raw).ok()?;
    }
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    if dec.has_alpha() {
        for (s, d) in raw.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
    } else {
        for (s, d) in raw.chunks_exact(3).zip(bgra.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
    }
    drop(raw);
    let (tw, th, small) = downsample_bgra_max(&bgra, w, h, 360, 204);
    create_bgra_bmp(ctx, tw, th, &small)
}

fn downsample_bgra_max(src: &[u8], w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    if w <= max_w && h <= max_h {
        return (w, h, src.to_vec());
    }
    let scale = (max_w as f32 / w.max(1) as f32).min(max_h as f32 / h.max(1) as f32);
    let tw = ((w as f32 * scale).round() as u32).max(1);
    let th = ((h as f32 * scale).round() as u32).max(1);
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for y in 0..th {
        let sy = (y as u64 * h as u64 / th as u64) as u32;
        for x in 0..tw {
            let sx = (x as u64 * w as u64 / tw as u64) as u32;
            let si = ((sy * w + sx) * 4) as usize;
            let di = ((y * tw + x) * 4) as usize;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    (tw, th, out)
}

fn create_bgra_bmp(
    ctx: &ID2D1DeviceContext,
    w: u32,
    h: u32,
    bgra: &[u8],
) -> Option<ID2D1Bitmap1> {
    unsafe {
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
                width: w.max(1),
                height: h.max(1),
            },
            Some(bgra.as_ptr() as *const _),
            w.max(1) * 4,
            &props,
        )
        .ok()
    }
}
