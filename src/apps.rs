use std::fs::File;
use std::io::BufReader;
use std::mem::ManuallyDrop;
use std::path::Path;
use windows::Win32::Foundation::{HWND, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_PROPERTIES1, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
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

use crate::glass::bitmap_from_hbitmap;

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
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

pub fn pick_wallpaper_file(owner: HWND) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 512];
        let filter: Vec<u16> = "Live Wallpapers (*.mp4;*.gif;*.webp;*.mov;*.mkv)\0*.mp4;*.gif;*.webp;*.mov;*.mkv\0MP4 Video (*.mp4)\0*.mp4\0Animated GIF (*.gif)\0*.gif\0WebP Image (*.webp)\0*.webp\0All Files (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "Choose Live Wallpaper (MP4 / GIF / WebP)\0"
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

/// Extracts a crisp preview thumbnail for `.mp4`, `.gif`, or `.webp` using Windows Shell
/// (`IShellItemImageFactory`) with direct pure-Rust fallback for GIF/WebP first frames.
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
    create_bgra_bmp(ctx, w, h, &bgra)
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
    create_bgra_bmp(ctx, w, h, &bgra)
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
