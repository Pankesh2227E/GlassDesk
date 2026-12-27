use gif::{ColorOutput, DecodeOptions, Decoder, DisposalMethod};
use image_webp::{DecodingError, WebPDecoder};
use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, S_OK, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, ID2D1Bitmap,
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1RenderTarget,
};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::DirectComposition::{IDCompositionTarget, IDCompositionVisual};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGISurface, IDXGISwapChain1,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HGDIOBJ,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFMediaEngine, IMFMediaEngineClassFactory,
    IMFMediaEngineNotify, IMFMediaEngineNotify_Impl, IMFDXGIDeviceManager,
    MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT_CANPLAY,
    MF_MEDIA_ENGINE_EVENT_ENDED, MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_REAL_TIME_MODE,
    MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION, MFCreateAttributes, MFCreateDXGIDeviceManager,
    MFSTARTUP_NOSOCKET, MFStartup, MFVideoNormalizedRect,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HTTRANSPARENT, RegisterClassExW, WM_NCHITTEST, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, BSTR, HSTRING, Interface, PCWSTR, implement, w};

use crate::apps::{
    load_wic_bitmap, save_bgra_to_jpeg, save_d3d_texture_to_jpeg, trim_working_set,
};
use crate::config::frozen_frame_path;
use crate::desktop;
use crate::glass::{GlassGpu, aspect_fill_rect, rect, rgba_color};

#[implement(IMFMediaEngineNotify)]
struct MediaNotify {
    can_play: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    errored: Arc<AtomicBool>,
}

impl IMFMediaEngineNotify_Impl for MediaNotify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 as u32 {
            self.can_play.store(true, Ordering::Release);
        } else if event == MF_MEDIA_ENGINE_EVENT_ENDED.0 as u32 {
            self.ended.store(true, Ordering::Release);
        } else if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
            self.errored.store(true, Ordering::Release);
        }
        Ok(())
    }
}

struct Mp4Player {
    engine: IMFMediaEngine,
    _dxgi_mgr: IMFDXGIDeviceManager,
    _notify: IMFMediaEngineNotify,
    can_play: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    errored: Arc<AtomicBool>,
    started_play: bool,
    rendered_first_frame: bool,
    seek_on_play: Option<f64>,
    last_frame_at: Option<Instant>,
    avg_frame_ms: f32,
}

impl Mp4Player {
    fn new(
        gpu: &GlassGpu,
        path: &str,
        muted: bool,
        volume: f32,
        seek_pos: Option<f64>,
    ) -> Result<Self, String> {
        let (engine, dxgi_mgr, notify, can_play, ended, errored) = create_media_engine(gpu)?;
        unsafe {
            let _ = engine.SetLoop(true);
            let _ = engine.SetAutoPlay(true);
            let _ = engine.SetMuted(muted);
            let _ = engine.SetVolume(volume.clamp(0.0, 1.0) as f64);

            let uri = to_file_uri(path);
            let bstr = BSTR::from(uri.as_str());
            engine
                .SetSource(&bstr)
                .map_err(|e| format!("MediaEngine SetSource: {e}"))?;
            let _ = engine.Load();
        }
        Ok(Self {
            engine,
            _dxgi_mgr: dxgi_mgr,
            _notify: notify,
            can_play,
            ended,
            errored,
            started_play: false,
            rendered_first_frame: false,
            seek_on_play: seek_pos.filter(|&p| p > 0.2),
            last_frame_at: None,
            avg_frame_ms: 16.0,
        })
    }

    fn set_paused(&mut self, paused: bool) {
        unsafe {
            if paused {
                let _ = self.engine.Pause();
                self.started_play = false;
            } else if self.can_play.load(Ordering::Acquire) {
                let _ = self.engine.Play();
                self.started_play = true;
            }
        }
    }

    fn set_audio(&self, muted: bool, volume: f32) {
        unsafe {
            let _ = self.engine.SetMuted(muted);
            let _ = self.engine.SetVolume(volume.clamp(0.0, 1.0) as f64);
        }
    }

    fn current_time(&self) -> f64 {
        unsafe { self.engine.GetCurrentTime() }
    }

    fn tick_render(
        &mut self,
        swap_chain: &IDXGISwapChain1,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<bool, String> {
        if self.errored.load(Ordering::Acquire) {
            return Err("MediaFoundation reported decode error".into());
        }
        unsafe {
            if !self.started_play && self.can_play.load(Ordering::Acquire) {
                if let Some(seek) = self.seek_on_play.take() {
                    let _ = self.engine.SetCurrentTime(seek);
                }
                let _ = self.engine.Play();
                self.started_play = true;
            }
            if self.ended.swap(false, Ordering::AcqRel) {
                let _ = self.engine.SetCurrentTime(0.0);
                let _ = self.engine.Play();
            }

            let mut pts = 0i64;
            let tick_hr = (Interface::vtable(&self.engine).OnVideoStreamTick)(
                Interface::as_raw(&self.engine),
                &mut pts,
            );
            if tick_hr == S_OK && self.engine.HasVideo().as_bool() {
                let backbuffer: ID3D11Texture2D = swap_chain
                    .GetBuffer(0)
                    .map_err(|e| format!("GetBuffer(0): {e}"))?;

                let mut vw = 0u32;
                let mut vh = 0u32;
                let _ = self.engine.GetNativeVideoSize(Some(&mut vw), Some(&mut vh));
                let src = cover_normalized_rect(vw, vh, dst_w, dst_h);
                let dst = RECT {
                    left: 0,
                    top: 0,
                    right: dst_w as i32,
                    bottom: dst_h as i32,
                };
                if self
                    .engine
                    .TransferVideoFrame(&backbuffer, Some(&src), &dst, None)
                    .is_ok()
                {
                    let _ = swap_chain.Present(1, DXGI_PRESENT(0));
                    self.rendered_first_frame = true;
                    let now = Instant::now();
                    if let Some(prev) = self.last_frame_at {
                        let dt = now.duration_since(prev).as_secs_f32() * 1000.0;
                        if dt >= 8.0 && dt <= 60.0 {
                            self.avg_frame_ms = self.avg_frame_ms * 0.8 + dt * 0.2;
                        }
                    }
                    self.last_frame_at = Some(now);
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

impl Drop for Mp4Player {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Pause();
            let _ = self.engine.Shutdown();
        }
    }
}

fn to_file_uri(path: &str) -> String {
    if path.starts_with("file://") || path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    let abs = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string());
    let cleaned = abs.strip_prefix("\\\\?\\").unwrap_or(&abs).replace('\\', "/");
    let mut encoded = String::with_capacity(cleaned.len() + 16);
    for ch in cleaned.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '#' => encoded.push_str("%23"),
            '?' => encoded.push_str("%3F"),
            ' ' => encoded.push_str("%20"),
            '[' => encoded.push_str("%5B"),
            ']' => encoded.push_str("%5D"),
            _ => encoded.push(ch),
        }
    }
    format!("file:///{encoded}")
}

fn cover_normalized_rect(vw: u32, vh: u32, dw: u32, dh: u32) -> MFVideoNormalizedRect {
    if vw == 0 || vh == 0 || dw == 0 || dh == 0 {
        return MFVideoNormalizedRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
    }
    let src_ar = vw as f32 / vh as f32;
    let dst_ar = dw as f32 / dh as f32;
    if src_ar > dst_ar {
        let keep = dst_ar / src_ar;
        let margin = (1.0 - keep) * 0.5;
        MFVideoNormalizedRect {
            left: margin,
            top: 0.0,
            right: 1.0 - margin,
            bottom: 1.0,
        }
    } else {
        let keep = src_ar / dst_ar;
        let margin = (1.0 - keep) * 0.5;
        MFVideoNormalizedRect {
            left: 0.0,
            top: margin,
            right: 1.0,
            bottom: 1.0 - margin,
        }
    }
}

struct GifPlayer {
    path: String,
    decoder: Decoder<BufReader<File>>,
    width: u32,
    height: u32,
    canvas_bgra: Vec<u8>,
    prev_bgra: Option<Vec<u8>>,
    bitmap: ID2D1Bitmap1,
    next_due: Instant,
}

impl GifPlayer {
    fn open(d2d: &ID2D1DeviceContext, path: &str) -> Result<Self, String> {
        let decoder = Self::make_decoder(path)?;
        let width = decoder.width().max(1) as u32;
        let height = decoder.height().max(1) as u32;
        let mut canvas_bgra = vec![0u8; (width * height * 4) as usize];
        for px in canvas_bgra.chunks_exact_mut(4) {
            px[0] = 16;
            px[1] = 14;
            px[2] = 12;
            px[3] = 255;
        }
        let bitmap = create_streaming_bitmap(d2d, width, height, &canvas_bgra)?;
        let mut player = Self {
            path: path.to_string(),
            decoder,
            width,
            height,
            canvas_bgra,
            prev_bgra: None,
            bitmap,
            next_due: Instant::now(),
        };
        player.advance_frame()?;
        Ok(player)
    }

    fn make_decoder(path: &str) -> Result<Decoder<BufReader<File>>, String> {
        let f = File::open(path).map_err(|e| format!("open gif: {e}"))?;
        let mut opts = DecodeOptions::new();
        opts.set_color_output(ColorOutput::RGBA);
        opts.read_info(BufReader::new(f))
            .map_err(|e| format!("gif header: {e}"))
    }

    fn advance_frame(&mut self) -> Result<bool, String> {
        let frame_opt = self
            .decoder
            .read_next_frame()
            .map_err(|e| format!("gif frame: {e}"))?;

        if let Some(frame) = frame_opt {
            let delay_ms = (frame.delay as u64 * 10).max(20);
            composite_gif_frame(
                &mut self.canvas_bgra,
                &mut self.prev_bgra,
                &self.bitmap,
                self.width,
                self.height,
                frame.dispose,
                frame.left as u32,
                frame.top as u32,
                frame.width as u32,
                frame.height as u32,
                frame.buffer.as_ref(),
            );
            self.next_due = Instant::now() + Duration::from_millis(delay_ms);
            return Ok(true);
        }

        self.decoder = Self::make_decoder(&self.path)?;
        for px in self.canvas_bgra.chunks_exact_mut(4) {
            px[0] = 16;
            px[1] = 14;
            px[2] = 12;
            px[3] = 255;
        }
        let Some(first) = self
            .decoder
            .read_next_frame()
            .map_err(|e| format!("gif restart: {e}"))?
        else {
            return Ok(false);
        };
        let delay_ms = (first.delay as u64 * 10).max(20);
        composite_gif_frame(
            &mut self.canvas_bgra,
            &mut self.prev_bgra,
            &self.bitmap,
            self.width,
            self.height,
            first.dispose,
            first.left as u32,
            first.top as u32,
            first.width as u32,
            first.height as u32,
            first.buffer.as_ref(),
        );
        self.next_due = Instant::now() + Duration::from_millis(delay_ms);
        Ok(true)
    }
}

#[allow(clippy::too_many_arguments)]
fn composite_gif_frame(
    canvas_bgra: &mut [u8],
    prev_bgra: &mut Option<Vec<u8>>,
    bitmap: &ID2D1Bitmap1,
    width: u32,
    height: u32,
    dispose: DisposalMethod,
    left: u32,
    top: u32,
    fw: u32,
    fh: u32,
    rgba: &[u8],
) {
    if dispose == DisposalMethod::Previous {
        let backup = prev_bgra.get_or_insert_with(|| vec![0u8; canvas_bgra.len()]);
        backup.copy_from_slice(canvas_bgra);
    }

    for row in 0..fh {
        let dy = top + row;
        if dy >= height {
            break;
        }
        for col in 0..fw {
            let dx = left + col;
            if dx >= width {
                break;
            }
            let src_i = ((row * fw + col) * 4) as usize;
            let dst_i = ((dy * width + dx) * 4) as usize;
            if src_i + 3 >= rgba.len() || dst_i + 3 >= canvas_bgra.len() {
                continue;
            }
            let a = rgba[src_i + 3];
            if a == 255 {
                canvas_bgra[dst_i] = rgba[src_i + 2];
                canvas_bgra[dst_i + 1] = rgba[src_i + 1];
                canvas_bgra[dst_i + 2] = rgba[src_i];
                canvas_bgra[dst_i + 3] = 255;
            } else if a > 0 {
                let alpha = a as u16;
                let inv = 255 - alpha;
                canvas_bgra[dst_i] =
                    ((rgba[src_i + 2] as u16 * alpha + canvas_bgra[dst_i] as u16 * inv) / 255)
                        as u8;
                canvas_bgra[dst_i + 1] =
                    ((rgba[src_i + 1] as u16 * alpha + canvas_bgra[dst_i + 1] as u16 * inv) / 255)
                        as u8;
                canvas_bgra[dst_i + 2] =
                    ((rgba[src_i] as u16 * alpha + canvas_bgra[dst_i + 2] as u16 * inv) / 255)
                        as u8;
                canvas_bgra[dst_i + 3] = 255;
            }
        }
    }

    unsafe {
        let _ = bitmap.CopyFromMemory(None, canvas_bgra.as_ptr() as *const _, width * 4);
    }

    match dispose {
        DisposalMethod::Background => {
            for row in 0..fh {
                let dy = top + row;
                if dy >= height {
                    break;
                }
                for col in 0..fw {
                    let dx = left + col;
                    if dx >= width {
                        break;
                    }
                    let dst_i = ((dy * width + dx) * 4) as usize;
                    if dst_i + 3 < canvas_bgra.len() {
                        canvas_bgra[dst_i] = 16;
                        canvas_bgra[dst_i + 1] = 14;
                        canvas_bgra[dst_i + 2] = 12;
                        canvas_bgra[dst_i + 3] = 255;
                    }
                }
            }
        }
        DisposalMethod::Previous => {
            if let Some(prev) = prev_bgra {
                canvas_bgra.copy_from_slice(prev);
            }
        }
        _ => {}
    }
}

struct WebpPlayer {
    decoder: Option<WebPDecoder<BufReader<File>>>,
    width: u32,
    height: u32,
    has_alpha: bool,
    animated: bool,
    // When `has_alpha == true`, `decode_buf` is converted in-place so `bgra_buf` stays empty (50% RAM cut).
    decode_buf: Vec<u8>,
    bgra_buf: Vec<u8>,
    bitmap: ID2D1Bitmap1,
    next_due: Instant,
    drawn_static: bool,
}

impl WebpPlayer {
    fn open(d2d: &ID2D1DeviceContext, path: &str) -> Result<Self, String> {
        let mut f = File::open(path).map_err(|e| format!("open webp: {e}"))?;
        let _ = f.seek(SeekFrom::Start(0));
        let mut decoder =
            WebPDecoder::new(BufReader::new(f)).map_err(|e| format!("webp header: {e}"))?;
        let (width, height) = decoder.dimensions();
        let has_alpha = decoder.has_alpha();
        let animated = decoder.is_animated();
        let out_size = decoder
            .output_buffer_size()
            .ok_or("WebP image dimensions overflow")?;
        let mut decode_buf = vec![0u8; out_size];

        let mut duration_ms = 33u64;
        if animated {
            duration_ms = decoder
                .read_frame(&mut decode_buf)
                .map_err(|e| format!("webp first frame: {e}"))?
                .max(16) as u64;
        } else {
            decoder
                .read_image(&mut decode_buf)
                .map_err(|e| format!("webp decode: {e}"))?;
        }

        let mut bgra_buf = if has_alpha {
            Vec::new()
        } else {
            vec![0u8; (width * height * 4) as usize]
        };

        let bgra_slice: &[u8] = if has_alpha {
            pack_rgba_to_bgra_inplace(&mut decode_buf);
            &decode_buf
        } else {
            pack_rgb_to_bgra(&decode_buf, &mut bgra_buf);
            &bgra_buf
        };

        let bitmap = create_streaming_bitmap(d2d, width.max(1), height.max(1), bgra_slice)?;

        let (decoder_opt, decode_vec, bgra_vec) = if animated {
            (Some(decoder), decode_buf, bgra_buf)
        } else {
            (None, Vec::new(), Vec::new())
        };

        Ok(Self {
            decoder: decoder_opt,
            width: width.max(1),
            height: height.max(1),
            has_alpha,
            animated,
            decode_buf: decode_vec,
            bgra_buf: bgra_vec,
            bitmap,
            next_due: Instant::now() + Duration::from_millis(duration_ms),
            drawn_static: false,
        })
    }

    fn tick(&mut self) -> Result<bool, String> {
        if !self.animated {
            if !self.drawn_static {
                self.drawn_static = true;
                return Ok(true);
            }
            return Ok(false);
        }
        let now = Instant::now();
        if now < self.next_due {
            return Ok(false);
        }
        let Some(dec) = self.decoder.as_mut() else {
            return Ok(false);
        };
        let dur = match dec.read_frame(&mut self.decode_buf) {
            Ok(ms) => ms,
            Err(DecodingError::NoMoreFrames) => {
                dec.reset_animation();
                dec.read_frame(&mut self.decode_buf)
                    .map_err(|e| format!("webp restart: {e}"))?
            }
            Err(e) => return Err(format!("webp frame: {e}")),
        };

        let ptr = if self.has_alpha {
            pack_rgba_to_bgra_inplace(&mut self.decode_buf);
            self.decode_buf.as_ptr()
        } else {
            pack_rgb_to_bgra(&self.decode_buf, &mut self.bgra_buf);
            self.bgra_buf.as_ptr()
        };
        unsafe {
            let _ = self
                .bitmap
                .CopyFromMemory(None, ptr as *const _, self.width * 4);
        }
        self.next_due = now + Duration::from_millis((dur as u64).max(16));
        Ok(true)
    }
}

fn pack_rgba_to_bgra_inplace(buf: &mut [u8]) {
    for px in buf.chunks_exact_mut(4) {
        let r = px[0] as u16;
        let g = px[1] as u16;
        let b = px[2] as u16;
        let a = px[3] as u16;
        px[0] = ((b * a) / 255) as u8;
        px[1] = ((g * a) / 255) as u8;
        px[2] = ((r * a) / 255) as u8;
        px[3] = 255;
    }
}

fn pack_rgb_to_bgra(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(3).zip(dst.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = 255;
    }
}

fn create_streaming_bitmap(
    d2d: &ID2D1DeviceContext,
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<ID2D1Bitmap1, String> {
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
        d2d.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(bgra.as_ptr() as *const _),
            width * 4,
            &props,
        )
        .map_err(|e| format!("CreateBitmap: {e}"))
    }
}

enum MediaBackend {
    Ambient,
    Mp4(Mp4Player),
    Gif(GifPlayer),
    Webp(WebpPlayer),
    Static(ID2D1Bitmap1, u32, u32),
    Frozen(PathBuf),
}

pub struct WallpaperEngine {
    pub hwnd: HWND,
    pub host_hwnd: HWND,
    pub width: u32,
    pub height: u32,
    swap_chain: IDXGISwapChain1,
    d2d_ctx: Option<ID2D1DeviceContext>,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    backend: MediaBackend,
    pub current_path: Option<String>,
    pub last_error: Option<String>,
    ambient_drawn: bool,
    paused_user: bool,
    paused_auto: bool,
    muted_user: bool,
    muted_auto: bool,
    volume: f32,
    saved_mp4_pos: f64,
    trim_due: Option<Instant>,
}

impl WallpaperEngine {
    pub fn create(
        gpu: &GlassGpu,
        initial_path: Option<&str>,
        paused: bool,
        muted: bool,
        volume: f32,
    ) -> Result<Self, String> {
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let class_name = w!("GlassDeskWallpaperClass");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wallpaper_wndproc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let (sw, sh) = desktop::primary_screen_size();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP,
                class_name,
                w!("GlassDeskWallpaper"),
                WS_POPUP,
                0,
                0,
                sw,
                sh,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("CreateWindowExW wallpaper: {e}"))?;

            let (aw, ah, host_hwnd) =
                desktop::attach_to_desktop(hwnd).unwrap_or((sw, sh, HWND::default()));
            let w = aw.max(1) as u32;
            let h = ah.max(1) as u32;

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
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            let swap_chain = gpu
                .dxgi_factory
                .CreateSwapChainForComposition(&gpu.d3d_device, &desc, None)
                .map_err(|e| format!("wallpaper CreateSwapChainForComposition: {e}"))?;

            let target = gpu
                .dcomp
                .CreateTargetForHwnd(hwnd, false)
                .map_err(|e| format!("wallpaper CreateTargetForHwnd: {e}"))?;
            let visual = gpu
                .dcomp
                .CreateVisual()
                .map_err(|e| format!("wallpaper CreateVisual: {e}"))?;
            visual
                .SetContent(&swap_chain)
                .map_err(|e| format!("wallpaper SetContent: {e}"))?;
            target
                .SetRoot(&visual)
                .map_err(|e| format!("wallpaper SetRoot: {e}"))?;
            gpu.dcomp
                .Commit()
                .map_err(|e| format!("wallpaper dcomp.Commit: {e}"))?;

            let mut engine = Self {
                hwnd,
                host_hwnd,
                width: w,
                height: h,
                swap_chain,
                d2d_ctx: None,
                _target: target,
                _visual: visual,
                backend: MediaBackend::Ambient,
                current_path: None,
                last_error: None,
                ambient_drawn: false,
                paused_user: paused,
                paused_auto: false,
                muted_user: muted,
                muted_auto: false,
                volume,
                saved_mp4_pos: 0.0,
                trim_due: Some(Instant::now() + Duration::from_secs(2)),
            };

            if let Some(p) = initial_path {
                if let Err(err) = engine.load(gpu, p) {
                    engine.last_error = Some(err);
                }
            }
            engine.tick(gpu);
            Ok(engine)
        }
    }

    fn ensure_d2d_ctx(&mut self, gpu: &GlassGpu) -> Result<&ID2D1DeviceContext, String> {
        if self.d2d_ctx.is_none() {
            let ctx = unsafe {
                gpu.d2d_device
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                    .map_err(|e| format!("wallpaper CreateDeviceContext: {e}"))?
            };
            self.d2d_ctx = Some(ctx);
        }
        Ok(self.d2d_ctx.as_ref().unwrap())
    }

    pub fn load(&mut self, gpu: &GlassGpu, path: &str) -> Result<(), String> {
        self.saved_mp4_pos = 0.0;
        self.load_internal(gpu, path, None, false)
    }

    fn load_internal(
        &mut self,
        gpu: &GlassGpu,
        path: &str,
        seek_pos: Option<f64>,
        keep_frozen_frame_until_ready: bool,
    ) -> Result<(), String> {
        self.backend = MediaBackend::Ambient;
        self.ambient_drawn = keep_frozen_frame_until_ready;
        self.last_error = None;

        if !Path::new(path).exists() {
            let err = format!("File not found: {path}");
            self.last_error = Some(err.clone());
            return Err(err);
        }

        let ext = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();

        let effective_mute = self.muted_user || self.muted_auto;

        match ext.as_str() {
            "gif" => {
                let d2d = self.ensure_d2d_ctx(gpu)?.clone();
                let gif = GifPlayer::open(&d2d, path)?;
                self.backend = MediaBackend::Gif(gif);
                self.current_path = Some(path.to_string());
                self.draw_current_d2d_frame(gpu);
            }
            "webp" => {
                let d2d = self.ensure_d2d_ctx(gpu)?.clone();
                let webp = WebpPlayer::open(&d2d, path)?;
                let is_static = !webp.animated;
                self.backend = MediaBackend::Webp(webp);
                self.current_path = Some(path.to_string());
                self.draw_current_d2d_frame(gpu);
                if is_static {
                    self.d2d_ctx = None;
                }
            }
            "jpg" | "jpeg" | "png" | "bmp" => {
                let d2d = self.ensure_d2d_ctx(gpu)?.clone();
                let (bw, bh, bmp) = load_wic_bitmap(&d2d, path)?;
                self.backend = MediaBackend::Static(bmp, bw, bh);
                self.current_path = Some(path.to_string());
                self.draw_current_d2d_frame(gpu);
                self.d2d_ctx = None;
            }
            _ => {
                self.d2d_ctx = None;
                let mut mp4 = Mp4Player::new(gpu, path, effective_mute, self.volume, seek_pos)?;
                mp4.set_paused(self.paused_user || self.paused_auto);
                self.backend = MediaBackend::Mp4(mp4);
                self.current_path = Some(path.to_string());
            }
        }
        self.trim_due = Some(Instant::now() + Duration::from_secs(2));
        Ok(())
    }

    pub fn set_user_paused(&mut self, paused: bool) {
        self.paused_user = paused;
        let effective = self.paused_user || self.paused_auto;
        if let MediaBackend::Mp4(mp4) = &mut self.backend {
            mp4.set_paused(effective);
        }
    }

    /// Auto-pauses for fullscreen games / videos by saving the active frame to a JPEG file,
    /// rendering the static frozen backdrop, and unloading all video/GIF/WebP decoder memory.
    /// Automatically reloads and resumes playback when fullscreen closes.
    pub fn set_auto_paused(&mut self, gpu: &GlassGpu, paused: bool) {
        if self.paused_auto == paused {
            return;
        }
        self.paused_auto = paused;

        if paused {
            self.freeze_active_to_jpeg(gpu);
        } else if matches!(self.backend, MediaBackend::Frozen(_)) {
            if let Some(path) = self.current_path.clone() {
                let pos = Some(self.saved_mp4_pos);
                let _ = self.load_internal(gpu, &path, pos, true);
            }
        } else if !self.paused_user {
            if let MediaBackend::Mp4(mp4) = &mut self.backend {
                mp4.set_paused(false);
            }
        }
    }

    fn freeze_active_to_jpeg(&mut self, gpu: &GlassGpu) {
        let frozen_path = frozen_frame_path();
        let captured = match &self.backend {
            MediaBackend::Mp4(mp4) => {
                let pos = mp4.current_time();
                if pos > 0.2 {
                    self.saved_mp4_pos = pos;
                }
                let mut ok = false;
                if mp4.rendered_first_frame {
                    if let Ok(tex) = unsafe { self.swap_chain.GetBuffer::<ID3D11Texture2D>(0) } {
                        ok = save_d3d_texture_to_jpeg(gpu, &tex, &frozen_path).is_ok();
                    }
                }
                if !ok {
                    if let Some(src) = &self.current_path {
                        ok = save_shell_thumbnail_to_jpeg(src, &frozen_path);
                    }
                }
                ok
            }
            MediaBackend::Gif(gif) => {
                save_bgra_to_jpeg(gif.width, gif.height, &gif.canvas_bgra, &frozen_path).is_ok()
            }
            MediaBackend::Webp(_) => unsafe {
                self.swap_chain
                    .GetBuffer::<ID3D11Texture2D>(0)
                    .ok()
                    .and_then(|tex| save_d3d_texture_to_jpeg(gpu, &tex, &frozen_path).ok())
                    .is_some()
            },
            MediaBackend::Ambient | MediaBackend::Static(..) | MediaBackend::Frozen(_) => {
                return;
            }
        };

        // Unload heavy decoder buffers first, then show the frozen JPEG on the swapchain
        self.backend = MediaBackend::Ambient;
        self.d2d_ctx = None;

        if captured {
            if let Ok(d2d) = self.ensure_d2d_ctx(gpu).map(|c| c.clone()) {
                if let Ok((fw, fh, bmp)) = load_wic_bitmap(&d2d, &frozen_path.to_string_lossy()) {
                    draw_bitmap_to_swapchain(&d2d, &self.swap_chain, self.width, self.height, &bmp, fw as f32, fh as f32);
                }
            }
            self.backend = MediaBackend::Frozen(frozen_path);
            self.d2d_ctx = None;
        }
        trim_working_set();
        self.trim_due = None;
    }

    pub fn is_auto_paused(&self) -> bool {
        self.paused_auto
    }

    pub fn is_frozen(&self) -> bool {
        matches!(self.backend, MediaBackend::Frozen(_))
    }

    pub fn set_user_audio(&mut self, muted: bool, volume: f32) {
        self.muted_user = muted;
        self.volume = volume;
        self.apply_effective_audio();
    }

    pub fn set_auto_muted(&mut self, muted: bool) {
        if self.muted_auto != muted {
            self.muted_auto = muted;
            self.apply_effective_audio();
        }
    }

    pub fn is_auto_muted(&self) -> bool {
        self.muted_auto
    }

    fn apply_effective_audio(&self) {
        if let MediaBackend::Mp4(mp4) = &self.backend {
            mp4.set_audio(self.muted_user || self.muted_auto, self.volume);
        }
    }

    pub fn ensure_attached(&mut self, gpu: &GlassGpu) -> bool {
        if desktop::is_attached_valid(self.hwnd, self.host_hwnd) {
            return true;
        }
        if let Ok((aw, ah, host)) = desktop::attach_to_desktop(self.hwnd) {
            self.host_hwnd = host;
            let w = aw.max(1) as u32;
            let h = ah.max(1) as u32;
            if w != self.width || h != self.height {
                self.width = w;
                self.height = h;
                unsafe {
                    if let Some(d2d) = &self.d2d_ctx {
                        d2d.SetTarget(None);
                    }
                    let _ = self.swap_chain.ResizeBuffers(
                        0,
                        w,
                        h,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0),
                    );
                }
                self.ambient_drawn = false;
                if let MediaBackend::Frozen(path) = &self.backend {
                    let path_str = path.to_string_lossy().to_string();
                    if let Ok(d2d) = self.ensure_d2d_ctx(gpu).map(|c| c.clone()) {
                        if let Ok((fw, fh, bmp)) = load_wic_bitmap(&d2d, &path_str) {
                            draw_bitmap_to_swapchain(
                                &d2d,
                                &self.swap_chain,
                                self.width,
                                self.height,
                                &bmp,
                                fw as f32,
                                fh as f32,
                            );
                        }
                    }
                    self.d2d_ctx = None;
                }
            }
            return desktop::is_attached_valid(self.hwnd, self.host_hwnd);
        }
        false
    }

    pub fn next_wait_ms(&self) -> u32 {
        if self.paused_user || self.paused_auto {
            return 450;
        }
        match &self.backend {
            MediaBackend::Ambient | MediaBackend::Static(..) | MediaBackend::Frozen(_) => 500,
            MediaBackend::Mp4(mp4) => (mp4.avg_frame_ms * 0.85).round().clamp(12.0, 32.0) as u32,
            MediaBackend::Gif(gif) => {
                let now = Instant::now();
                if gif.next_due <= now {
                    8
                } else {
                    (gif.next_due - now).as_millis().clamp(5, 500) as u32
                }
            }
            MediaBackend::Webp(webp) => {
                if !webp.animated {
                    return 500;
                }
                let now = Instant::now();
                if webp.next_due <= now {
                    8
                } else {
                    (webp.next_due - now).as_millis().clamp(5, 500) as u32
                }
            }
        }
    }

    pub fn maybe_trim_cold_pages(&mut self) {
        if let Some(due) = self.trim_due {
            if Instant::now() >= due {
                self.trim_due = None;
                trim_working_set();
            }
        }
    }

    /// Verifies Media Foundation + DXGI hardware video pipeline can initialize on this GPU.
    pub fn probe_mp4_pipeline(gpu: &GlassGpu) -> Result<(), String> {
        let (engine, _dxgi_mgr, _notify, _, _, _) = create_media_engine(gpu)?;
        unsafe {
            let _ = engine.Shutdown();
        }
        Ok(())
    }

    pub fn format_label(&self) -> &'static str {
        match self.backend {
            MediaBackend::Ambient => "Ambient Gradient",
            MediaBackend::Mp4(_) => "MP4 (GPU Video)",
            MediaBackend::Gif(_) => "GIF (Streaming)",
            MediaBackend::Webp(_) => "WebP (Streaming)",
            MediaBackend::Static(..) => "Static Image",
            MediaBackend::Frozen(_) => "Frozen (JPEG)",
        }
    }

    pub fn tick(&mut self, gpu: &GlassGpu) {
        let paused = self.paused_user || self.paused_auto;
        match &mut self.backend {
            MediaBackend::Ambient => {
                if !self.ambient_drawn {
                    self.draw_ambient_gradient(gpu);
                    self.ambient_drawn = true;
                }
            }
            MediaBackend::Static(..) | MediaBackend::Frozen(_) => {}
            MediaBackend::Mp4(mp4) => {
                if paused {
                    return;
                }
                if let Err(err) = mp4.tick_render(&self.swap_chain, self.width, self.height) {
                    self.last_error = Some(err);
                    self.backend = MediaBackend::Ambient;
                    self.ambient_drawn = false;
                }
            }
            MediaBackend::Gif(gif) => {
                if paused {
                    return;
                }
                if Instant::now() >= gif.next_due {
                    match gif.advance_frame() {
                        Ok(true) => self.draw_current_d2d_frame(gpu),
                        Ok(false) => {}
                        Err(err) => {
                            self.last_error = Some(err);
                            self.backend = MediaBackend::Ambient;
                            self.ambient_drawn = false;
                        }
                    }
                }
            }
            MediaBackend::Webp(webp) => {
                if paused && webp.drawn_static {
                    return;
                }
                match webp.tick() {
                    Ok(true) => self.draw_current_d2d_frame(gpu),
                    Ok(false) => {}
                    Err(err) => {
                        self.last_error = Some(err);
                        self.backend = MediaBackend::Ambient;
                        self.ambient_drawn = false;
                    }
                }
            }
        }
    }

    fn draw_current_d2d_frame(&mut self, gpu: &GlassGpu) {
        if self.ensure_d2d_ctx(gpu).is_err() {
            return;
        }
        let Some(d2d) = &self.d2d_ctx else {
            return;
        };
        let (bmp, bw, bh) = match &self.backend {
            MediaBackend::Gif(g) => (&g.bitmap, g.width as f32, g.height as f32),
            MediaBackend::Webp(w) => (&w.bitmap, w.width as f32, w.height as f32),
            MediaBackend::Static(b, w, h) => (b, *w as f32, *h as f32),
            _ => return,
        };
        draw_bitmap_to_swapchain(
            d2d,
            &self.swap_chain,
            self.width,
            self.height,
            bmp,
            bw,
            bh,
        );
    }

    fn draw_ambient_gradient(&mut self, gpu: &GlassGpu) {
        if self.ensure_d2d_ctx(gpu).is_err() {
            return;
        }
        let Some(d2d) = &self.d2d_ctx else {
            return;
        };
        if bind_swapchain_target(d2d, &self.swap_chain).is_err() {
            return;
        }
        unsafe {
            d2d.BeginDraw();
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: rgba_color(12, 16, 28, 1.0),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.52,
                    color: rgba_color(19, 28, 46, 1.0),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: rgba_color(12, 20, 32, 1.0),
                },
            ];
            let full: D2D_RECT_F = rect(0.0, 0.0, self.width as f32, self.height as f32);
            if let Ok(rt) = d2d.cast::<ID2D1RenderTarget>() {
                if let Ok(col) =
                    rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                {
                    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: windows_numerics::Vector2 { x: 0.0, y: 0.0 },
                        endPoint: windows_numerics::Vector2 {
                            x: self.width as f32,
                            y: self.height as f32,
                        },
                    };
                    if let Ok(brush) = rt.CreateLinearGradientBrush(&props, None, &col) {
                        d2d.FillRectangle(&full, &brush);
                    }
                }
            } else {
                d2d.Clear(Some(&rgba_color(15, 20, 32, 1.0)));
            }
            let _ = d2d.EndDraw(None, None);
            d2d.SetTarget(None);
            let _ = self.swap_chain.Present(1, DXGI_PRESENT(0));
        }
    }
}

fn draw_bitmap_to_swapchain(
    d2d_ctx: &ID2D1DeviceContext,
    swap_chain: &IDXGISwapChain1,
    dst_w: u32,
    dst_h: u32,
    bmp: &ID2D1Bitmap1,
    bw: f32,
    bh: f32,
) {
    if bind_swapchain_target(d2d_ctx, swap_chain).is_err() {
        return;
    }
    unsafe {
        let dst = aspect_fill_rect(bw, bh, dst_w as f32, dst_h as f32);
        d2d_ctx.BeginDraw();
        d2d_ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.04,
            g: 0.05,
            b: 0.08,
            a: 1.0,
        }));
        if let Ok(base) = bmp.cast::<ID2D1Bitmap>() {
            d2d_ctx.DrawBitmap(
                &base,
                Some(&dst),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        let _ = d2d_ctx.EndDraw(None, None);
        d2d_ctx.SetTarget(None);
        let _ = swap_chain.Present(1, DXGI_PRESENT(0));
    }
}

fn save_shell_thumbnail_to_jpeg(src_path: &str, dst: &Path) -> bool {
    unsafe {
        let wide = HSTRING::from(src_path);
        let Ok(factory) = SHCreateItemFromParsingName::<_, _, IShellItemImageFactory>(
            PCWSTR(wide.as_ptr()),
            None,
        ) else {
            return false;
        };
        let Ok(hbm) = factory.GetImage(
            windows::Win32::Foundation::SIZE { cx: 1280, cy: 720 },
            SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
        ) else {
            return false;
        };
        let mut bmp = BITMAP::default();
        let ok = if GetObjectW(
            HGDIOBJ(hbm.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut _ as *mut _),
        ) != 0
        {
            let w = bmp.bmWidth.max(1) as u32;
            let h = bmp.bmHeight.abs().max(1) as u32;
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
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
            let got = GetDIBits(
                hdc,
                hbm,
                0,
                h,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            ) != 0;
            let _ = DeleteDC(hdc);
            if got {
                save_bgra_to_jpeg(w, h, &bgra, dst).is_ok()
            } else {
                false
            }
        } else {
            false
        };
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        ok
    }
}

fn create_media_engine(
    gpu: &GlassGpu,
) -> Result<
    (
        IMFMediaEngine,
        IMFDXGIDeviceManager,
        IMFMediaEngineNotify,
        Arc<AtomicBool>,
        Arc<AtomicBool>,
        Arc<AtomicBool>,
    ),
    String,
> {
    unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);

        let mut reset_token = 0u32;
        let mut dxgi_mgr: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_mgr)
            .map_err(|e| format!("MFCreateDXGIDeviceManager: {e}"))?;
        let dxgi_mgr = dxgi_mgr.ok_or("No IMFDXGIDeviceManager")?;
        dxgi_mgr
            .ResetDevice(&gpu.d3d_device, reset_token)
            .map_err(|e| format!("ResetDevice: {e}"))?;

        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 4).map_err(|e| format!("MFCreateAttributes: {e}"))?;
        let attrs = attrs.ok_or("No IMFAttributes")?;

        let can_play = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let errored = Arc::new(AtomicBool::new(false));

        let notify: IMFMediaEngineNotify = MediaNotify {
            can_play: can_play.clone(),
            ended: ended.clone(),
            errored: errored.clone(),
        }
        .into();

        attrs
            .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)
            .map_err(|e| format!("SetUnknown callback: {e}"))?;
        attrs
            .SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &dxgi_mgr)
            .map_err(|e| format!("SetUnknown dxgi_mgr: {e}"))?;
        attrs
            .SetUINT32(
                &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
            )
            .map_err(|e| format!("SetUINT32 format: {e}"))?;

        let factory: IMFMediaEngineClassFactory =
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance MediaEngineClassFactory: {e}"))?;
        let engine = factory
            .CreateInstance(MF_MEDIA_ENGINE_REAL_TIME_MODE.0 as u32, &attrs)
            .map_err(|e| format!("CreateInstance IMFMediaEngine: {e}"))?;

        Ok((engine, dxgi_mgr, notify, can_play, ended, errored))
    }
}

fn bind_swapchain_target(
    d2d_ctx: &ID2D1DeviceContext,
    swap_chain: &IDXGISwapChain1,
) -> Result<(), String> {
    unsafe {
        let backbuffer: IDXGISurface = swap_chain
            .GetBuffer(0)
            .map_err(|e| format!("GetBuffer(0): {e}"))?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        let bmp = d2d_ctx
            .CreateBitmapFromDxgiSurface(&backbuffer, Some(&props))
            .map_err(|e| format!("wallpaper CreateBitmapFromDxgiSurface: {e}"))?;
        d2d_ctx.SetTarget(&bmp);
        Ok(())
    }
}

unsafe extern "system" fn wallpaper_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn gif_streaming_decoder_handles_encoded_frames() {
        let mut bytes = Vec::new();
        {
            let palette = [0x10, 0x20, 0x30, 0x40, 0x80, 0xC0];
            let mut enc = gif::Encoder::new(&mut bytes, 2, 2, &palette).expect("gif enc");
            enc.set_repeat(gif::Repeat::Infinite).expect("repeat");
            let mut f1 = gif::Frame::default();
            f1.width = 2;
            f1.height = 2;
            f1.delay = 4;
            f1.buffer = std::borrow::Cow::Borrowed(&[0, 1, 1, 0]);
            enc.write_frame(&f1).expect("frame 1");
            let mut f2 = gif::Frame::default();
            f2.width = 2;
            f2.height = 2;
            f2.delay = 6;
            f2.buffer = std::borrow::Cow::Borrowed(&[1, 0, 0, 1]);
            enc.write_frame(&f2).expect("frame 2");
        }
        let mut opts = DecodeOptions::new();
        opts.set_color_output(ColorOutput::RGBA);
        let mut dec = opts.read_info(Cursor::new(bytes)).expect("decode info");
        assert_eq!((dec.width(), dec.height()), (2, 2));
        let f1 = dec.read_next_frame().expect("read f1").expect("some f1");
        assert_eq!(f1.delay, 4);
        assert_eq!(f1.buffer.len(), 16);
        let f2 = dec.read_next_frame().expect("read f2").expect("some f2");
        assert_eq!(f2.delay, 6);
        assert!(dec.read_next_frame().expect("eof").is_none());
    }

    #[test]
    fn webp_decoder_handles_rgb_image_roundtrip() {
        let rgb = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let mut out = Vec::new();
        let enc = image_webp::WebPEncoder::new(&mut out);
        enc.encode(&rgb, 2, 2, image_webp::ColorType::Rgb8)
            .expect("encode webp");

        let mut dec = WebPDecoder::new(Cursor::new(out)).expect("webp decode");
        assert_eq!(dec.dimensions(), (2, 2));
        assert!(!dec.is_animated());
        let mut buf = vec![0u8; dec.output_buffer_size().expect("buf size")];
        dec.read_image(&mut buf).expect("read webp");
        let mut bgra = vec![0u8; 2 * 2 * 4];
        pack_rgb_to_bgra(&buf, &mut bgra);
        assert_eq!(bgra.len(), 16);
        assert_eq!(bgra[3], 255);
    }

    #[test]
    fn pack_rgba_inplace_premultiplies_cleanly() {
        let mut px = [200u8, 100u8, 50u8, 128u8];
        pack_rgba_to_bgra_inplace(&mut px);
        assert_eq!(px[3], 255);
        assert!(px[0] <= 26);
        assert!(px[2] >= 99 && px[2] <= 101);
    }
}
