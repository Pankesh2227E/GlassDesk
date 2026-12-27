#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

mod apps;
mod audio_watch;
mod config;
mod desktop;
mod glass;
mod studio;
mod wallpaper;

use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, HGDIOBJ,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, FindWindowW, GetCursorPos, GetSystemMetrics,
    HICON, HMENU, ICONINFO, IMAGE_ICON, LoadImageW, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW,
    PostQuitMessage, QS_ALLINPUT, RegisterClassExW, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TrackPopupMenu, TranslateMessage, WM_APP,
    WM_HOTKEY, WM_LBUTTONUP, WM_QUIT, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::apps::{force_foreground, get_process_ram_mb, pick_wallpaper_file, trim_working_set};
use crate::audio_watch::AudioMonitor;
use crate::config::{Config, apply_autostart, frozen_frame_path};
use crate::desktop::{
    is_attached_valid, is_game_or_media_fullscreen, query_power_state, restore_stock_taskbar,
};
use crate::glass::GlassGpu;
use crate::studio::{StudioAction, StudioSnapshot, StudioWindow, drain_actions, push_action};
use crate::wallpaper::WallpaperEngine;

const WM_TRAY_CALLBACK: u32 = WM_APP + 101;
const WM_WAKE_STUDIO: u32 = WM_APP + 102;
const HK_PAUSE: i32 = 1;
const HK_EXIT_Q: i32 = 2;
const HK_EXIT_F12: i32 = 3;

struct TrayHost {
    hwnd: HWND,
    icon: HICON,
}

impl TrayHost {
    fn create() -> Result<Self, String> {
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let cls = w!("GlassDeskTrayHost");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(tray_wndproc),
                hInstance: hinst.into(),
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                cls,
                w!("GlassDeskTray"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None::<HMENU>,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("CreateWindowExW tray: {e}"))?;

            let sm_cx = GetSystemMetrics(SM_CXSMICON).max(16);
            let sm_cy = GetSystemMetrics(SM_CYSMICON).max(16);
            let icon = LoadImageW(
                Some(hinst.into()),
                PCWSTR(1usize as *const u16),
                IMAGE_ICON,
                sm_cx,
                sm_cy,
                Default::default(),
            )
            .ok()
            .map(|h| HICON(h.0))
            .filter(|i| !i.is_invalid())
            .unwrap_or_else(create_glass_tray_hicon);

            let mut tip = [0u16; 128];
            let text = "GlassDesk — Click to switch wallpaper";
            for (i, ch) in text.encode_utf16().take(127).enumerate() {
                tip[i] = ch;
            }
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY_CALLBACK,
                hIcon: icon,
                szTip: tip,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_ADD, &mut nid);
            Ok(Self { hwnd, icon })
        }
    }
}

impl Drop for TrayHost {
    fn drop(&mut self) {
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

struct AppState {
    cfg: Config,
    gpu: GlassGpu,
    wallpaper: WallpaperEngine,
    tray: TrayHost,
    studio: Option<StudioWindow>,
    audio_monitor: AudioMonitor,
    running: bool,
}

thread_local! {
    static APP_PTR: RefCell<*mut AppState> = const { RefCell::new(std::ptr::null_mut()) };
}

fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    APP_PTR.with(|cell| {
        let ptr = *cell.borrow();
        if ptr.is_null() {
            None
        } else {
            Some(f(unsafe { &mut *ptr }))
        }
    })
}

pub fn dispatch_studio_msg(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    with_app(|app| {
        if let Some(studio) = &mut app.studio {
            if hwnd == studio.hwnd {
                return studio.handle_message(msg, wparam, lparam);
            }
        }
        None
    })
    .flatten()
}

fn show_tray_menu(hwnd: HWND, cfg: &Config) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("Open GlassDesk..."));
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("Choose Wallpaper File..."));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.wallpaper_paused { MF_CHECKED } else { MF_UNCHECKED },
            3,
            w!("Pause Wallpaper"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.wallpaper_muted { MF_CHECKED } else { MF_UNCHECKED },
            4,
            w!("Mute Video Audio"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.auto_mute_other_audio { MF_CHECKED } else { MF_UNCHECKED },
            7,
            w!("Auto-Pause Audio for Other Apps"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.auto_pause_fullscreen { MF_CHECKED } else { MF_UNCHECKED },
            5,
            w!("Freeze in Fullscreen Games"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.start_with_windows { MF_CHECKED } else { MF_UNCHECKED },
            6,
            w!("Start with Windows"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, 99, w!("Quit GlassDesk"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        )
        .0 as u32;
        let _ = DestroyMenu(menu);

        match cmd {
            1 => push_action(StudioAction::OpenStudio),
            2 => push_action(StudioAction::PickWallpaper),
            3 => push_action(StudioAction::TogglePause),
            4 => push_action(StudioAction::ToggleMute),
            5 => push_action(StudioAction::ToggleAutoPauseFullscreen),
            6 => push_action(StudioAction::ToggleAutostart),
            7 => push_action(StudioAction::ToggleAutoMuteOtherAudio),
            99 => push_action(StudioAction::ExitApp),
            _ => {}
        }
    }
}

fn build_studio_snapshot(app: &AppState) -> StudioSnapshot {
    let name = app
        .cfg
        .wallpaper_path
        .as_deref()
        .and_then(|p| Path::new(p).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("Ambient Backdrop")
        .to_string();
    StudioSnapshot {
        wallpaper_path: app.cfg.wallpaper_path.clone(),
        wallpaper_name: name,
        wallpaper_format: app.wallpaper.format_label().to_string(),
        wallpaper_error: app.wallpaper.last_error.clone(),
        resolution: format!("{}×{}", app.wallpaper.width, app.wallpaper.height),
        paused: app.cfg.wallpaper_paused,
        auto_paused: app.wallpaper.is_auto_paused(),
        frozen: app.wallpaper.is_frozen(),
        muted: app.cfg.wallpaper_muted,
        auto_muted: app.wallpaper.is_auto_muted(),
        auto_mute_other_audio: app.cfg.auto_mute_other_audio,
        auto_pause_fullscreen: app.cfg.auto_pause_fullscreen,
        auto_pause_battery: app.cfg.auto_pause_battery,
        start_with_windows: app.cfg.start_with_windows,
        recent_wallpapers: app.cfg.recent_wallpapers.clone(),
    }
}

fn open_or_focus_studio(app: &mut AppState) {
    let snap = build_studio_snapshot(app);
    if let Some(studio) = &mut app.studio {
        studio.focus_and_refresh(snap);
    } else if let Ok(studio) = StudioWindow::create(&app.gpu, snap, true) {
        app.studio = Some(studio);
    }
}

fn sync_studio(app: &mut AppState) {
    let has_visible = app
        .studio
        .as_ref()
        .map(|s| s.is_visible())
        .unwrap_or(false);
    if has_visible {
        let snap = build_studio_snapshot(app);
        if let Some(studio) = &mut app.studio {
            studio.update_snapshot(snap);
        }
    }
}

fn handle_actions(app: &mut AppState) {
    for action in drain_actions() {
        match action {
            StudioAction::OpenStudio => open_or_focus_studio(app),
            StudioAction::HideStudio => {
                app.studio = None;
                trim_working_set();
            }
            StudioAction::PickWallpaper => {
                let owner = app
                    .studio
                    .as_ref()
                    .map(|s| s.hwnd)
                    .unwrap_or(app.tray.hwnd);
                if app.studio.is_some() {
                    force_foreground(owner);
                }
                if let Some(path) = pick_wallpaper_file(owner) {
                    if app.wallpaper.load(&app.gpu, &path).is_ok() {
                        app.cfg.record_wallpaper(&path);
                        let _ = app.cfg.save();
                        if app.cfg.start_with_windows {
                            let _ = apply_autostart(true);
                        }
                    }
                    sync_studio(app);
                }
            }
            StudioAction::LoadWallpaperPath(path) => {
                if app.wallpaper.load(&app.gpu, &path).is_ok() {
                    app.cfg.record_wallpaper(&path);
                    let _ = app.cfg.save();
                    if app.cfg.start_with_windows {
                        let _ = apply_autostart(true);
                    }
                }
                sync_studio(app);
            }
            StudioAction::TogglePause => {
                app.cfg.wallpaper_paused = !app.cfg.wallpaper_paused;
                app.wallpaper.set_user_paused(app.cfg.wallpaper_paused);
                let _ = app.cfg.save();
                sync_studio(app);
            }
            StudioAction::ToggleMute => {
                app.cfg.wallpaper_muted = !app.cfg.wallpaper_muted;
                app.wallpaper
                    .set_user_audio(app.cfg.wallpaper_muted, app.cfg.wallpaper_volume);
                let _ = app.cfg.save();
                sync_studio(app);
            }
            StudioAction::ToggleAutoMuteOtherAudio => {
                app.cfg.auto_mute_other_audio = !app.cfg.auto_mute_other_audio;
                if !app.cfg.auto_mute_other_audio {
                    app.wallpaper.set_auto_muted(false);
                }
                let _ = app.cfg.save();
                sync_studio(app);
            }
            StudioAction::ToggleAutoPauseFullscreen => {
                app.cfg.auto_pause_fullscreen = !app.cfg.auto_pause_fullscreen;
                let _ = app.cfg.save();
                sync_studio(app);
            }
            StudioAction::ToggleAutoPauseBattery => {
                app.cfg.auto_pause_battery = !app.cfg.auto_pause_battery;
                let _ = app.cfg.save();
                sync_studio(app);
            }
            StudioAction::ToggleAutostart => {
                let next = !app.cfg.start_with_windows;
                if apply_autostart(next).is_ok() {
                    app.cfg.start_with_windows = next;
                    let _ = app.cfg.save();
                }
                sync_studio(app);
            }
            StudioAction::ExitApp => {
                app.running = false;
                unsafe { PostQuitMessage(0) };
            }
        }
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TRAY_CALLBACK {
        let ev = (lparam.0 & 0xFFFF) as u32;
        if ev == WM_RBUTTONUP {
            with_app(|app| show_tray_menu(hwnd, &app.cfg));
        } else if ev == WM_LBUTTONUP {
            push_action(StudioAction::OpenStudio);
        }
        return LRESULT(0);
    }
    if msg == WM_WAKE_STUDIO {
        push_action(StudioAction::OpenStudio);
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_glass_tray_hicon() -> HICON {
    unsafe {
        let size = 32i32;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hdc = CreateCompatibleDC(None);
        let hbm_color = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .unwrap_or_default();
        if !bits.is_null() {
            let slice = std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize);
            for y in 0..size {
                for x in 0..size {
                    let i = ((y * size + x) * 4) as usize;
                    let dx = (x as f32 - 15.5).abs();
                    let dy = (y as f32 - 15.5).abs();
                    let inside = dx <= 13.5
                        && dy <= 13.5
                        && (dx < 10.0 || dy < 10.0 || ((dx - 10.0).hypot(dy - 10.0) <= 3.5));
                    if inside {
                        let t = (x + y) as f32 / 62.0;
                        slice[i] = (245.0 - t * 35.0) as u8;
                        slice[i + 1] = (195.0 - t * 55.0) as u8;
                        slice[i + 2] = (55.0 + t * 50.0) as u8;
                        slice[i + 3] = 255;
                    } else {
                        slice[i..i + 4].fill(0);
                    }
                }
            }
        }
        let hbm_mask = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .unwrap_or_default();
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteDC(hdc);
        if !hbm_color.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        }
        if !hbm_mask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
        }
        icon
    }
}

unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> BOOL {
    push_action(StudioAction::ExitApp);
    BOOL(1)
}

fn generate_sample_wallpapers(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("mkdir samples: {e}"))?;

    let (w, h) = (160u16, 90u16);
    let mut palette = Vec::with_capacity(64 * 3);
    for i in 0..64 {
        let t = i as f32 / 63.0;
        let r = (12.0 + 48.0 * (t * std::f32::consts::PI).powf(1.4)) as u8;
        let g = (24.0 + 175.0 * t) as u8;
        let b = (48.0 + 195.0 * (0.4 + 0.6 * t)) as u8;
        palette.extend_from_slice(&[r, g, b]);
    }
    let mut gif_bytes = Vec::new();
    {
        let mut enc = gif::Encoder::new(&mut gif_bytes, w, h, &palette)
            .map_err(|e| format!("gif encoder: {e}"))?;
        enc.set_repeat(gif::Repeat::Infinite)
            .map_err(|e| format!("gif repeat: {e}"))?;
        let mut indices = vec![0u8; (w as usize) * (h as usize)];
        for frame_idx in 0..24u32 {
            let phase = frame_idx as f32 * (std::f32::consts::TAU / 24.0);
            for y in 0..h {
                let ny = y as f32 / h as f32;
                for x in 0..w {
                    let nx = x as f32 / w as f32;
                    let wave = ((nx * 4.5 + phase).sin() * 0.5
                        + (ny * 3.2 - phase * 0.8).cos() * 0.5)
                        * 0.5
                        + 0.5;
                    let glow = (wave * 0.75 + (1.0 - ny) * 0.25).clamp(0.0, 1.0);
                    indices[(y as usize) * (w as usize) + (x as usize)] =
                        (glow * 63.0).round() as u8;
                }
            }
            let mut f = gif::Frame::default();
            f.width = w;
            f.height = h;
            f.delay = 6;
            f.buffer = std::borrow::Cow::Borrowed(&indices);
            enc.write_frame(&f).map_err(|e| format!("gif frame: {e}"))?;
        }
    }
    std::fs::write(dir.join("aurora_wave.gif"), gif_bytes)
        .map_err(|e| format!("write aurora_wave.gif: {e}"))?;

    let (ww, wh) = (320u32, 180u32);
    let mut rgb = vec![0u8; (ww * wh * 3) as usize];
    for y in 0..wh {
        let ny = y as f32 / wh as f32;
        for x in 0..ww {
            let nx = x as f32 / ww as f32;
            let d1 = ((nx - 0.28).powi(2) + (ny - 0.35).powi(2)).sqrt();
            let d2 = ((nx - 0.76).powi(2) + (ny - 0.70).powi(2)).sqrt();
            let g1 = (1.0 - (d1 * 2.1).min(1.0)).powf(2.0);
            let g2 = (1.0 - (d2 * 2.3).min(1.0)).powf(2.0);
            let i = ((y * ww + x) * 3) as usize;
            rgb[i] = (14.0 + 36.0 * g1 + 88.0 * g2).min(255.0) as u8;
            rgb[i + 1] = (20.0 + 135.0 * g1 + 52.0 * g2).min(255.0) as u8;
            rgb[i + 2] = (36.0 + 195.0 * g1 + 165.0 * g2).min(255.0) as u8;
        }
    }
    let mut webp_bytes = Vec::new();
    image_webp::WebPEncoder::new(&mut webp_bytes)
        .encode(&rgb, ww, wh, image_webp::ColorType::Rgb8)
        .map_err(|e| format!("encode webp: {e}"))?;
    std::fs::write(dir.join("neon_pulse.webp"), webp_bytes)
        .map_err(|e| format!("write neon_pulse.webp: {e}"))?;
    Ok(())
}

fn main() {
    let start_instant = Instant::now();
    let args: Vec<String> = std::env::args().collect();

    if let Some(dir) = args.windows(2).find(|w| w[0] == "--gen-samples").map(|w| &w[1]) {
        if let Err(e) = generate_sample_wallpapers(Path::new(dir)) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--restore-taskbar") {
        restore_stock_taskbar();
        return;
    }

    let smoke_test = args.iter().any(|a| a == "--smoke-test");
    let background_boot = args.iter().any(|a| a == "--background");
    let open_wizard = args.iter().any(|a| a == "--wizard");
    let cli_wallpaper = args
        .windows(2)
        .find(|w| w[0] == "--wallpaper")
        .map(|w| w[1].clone());

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let _mutex = if !smoke_test {
        unsafe {
            let m = CreateMutexW(None, false, w!("Local\\GlassDeskSingleInstance")).ok();
            if GetLastError() == ERROR_ALREADY_EXISTS {
                if !background_boot {
                    if let Ok(existing) = FindWindowW(w!("GlassDeskTrayHost"), w!("GlassDeskTray")) {
                        if !existing.is_invalid() {
                            let _ =
                                PostMessageW(Some(existing), WM_WAKE_STUDIO, WPARAM(0), LPARAM(0));
                        }
                    }
                }
                CoUninitialize();
                return;
            }
            m
        }
    } else {
        None
    };

    unsafe {
        let _ = windows::Win32::System::Console::SetConsoleCtrlHandler(Some(ctrl_handler), true);
    }

    let mut cfg = Config::load();
    if let Some(wp) = cli_wallpaper {
        cfg.record_wallpaper(&wp);
        let _ = cfg.save();
    }
    if !smoke_test && !background_boot && cfg.start_with_windows {
        let _ = apply_autostart(true);
    }

    let gpu = match GlassGpu::new() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("GlassDesk GPU init error: {e}");
            unsafe { CoUninitialize() };
            return;
        }
    };

    // Initialize and attach wallpaper engine before tray/UI so desktop wallpaper renders immediately
    let wallpaper = match WallpaperEngine::create(
        &gpu,
        cfg.wallpaper_path.as_deref(),
        cfg.wallpaper_paused,
        cfg.wallpaper_muted,
        cfg.wallpaper_volume,
    ) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("GlassDesk wallpaper init error: {e}");
            unsafe { CoUninitialize() };
            return;
        }
    };

    let tray = match TrayHost::create() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("GlassDesk tray init error: {e}");
            unsafe { CoUninitialize() };
            return;
        }
    };

    let mut app = Box::new(AppState {
        cfg,
        gpu,
        wallpaper,
        tray,
        studio: None,
        audio_monitor: AudioMonitor::new(),
        running: true,
    });

    if smoke_test {
        let self_pid = unsafe { GetCurrentProcessId() };
        let startup_ms = start_instant.elapsed().as_millis();
        app.wallpaper.tick(&app.gpu);
        let attached_z_ok = is_attached_valid(app.wallpaper.hwnd, app.wallpaper.host_hwnd);
        let idle_ram_mb = get_process_ram_mb();

        let _audio_probe = app.audio_monitor.poll(self_pid);

        let tmp = std::env::temp_dir();
        let gif_path = tmp.join("glassdesk_smoke.gif");
        let webp_path = tmp.join("glassdesk_smoke.webp");
        let (gif_ok, freeze_ok, resume_ok, frozen_mb) = {
            let mut bytes = Vec::new();
            let palette = [16, 32, 64, 180, 210, 240];
            if let Ok(mut enc) = gif::Encoder::new(&mut bytes, 2, 2, &palette) {
                let mut f = gif::Frame::default();
                f.width = 2;
                f.height = 2;
                f.delay = 5;
                f.buffer = std::borrow::Cow::Borrowed(&[0, 1, 1, 0]);
                let _ = enc.write_frame(&f);
            }
            let _ = std::fs::write(&gif_path, bytes);
            let ok = app
                .wallpaper
                .load(&app.gpu, &gif_path.to_string_lossy())
                .is_ok();
            app.wallpaper.set_auto_paused(&app.gpu, true);
            let f_ok = app.wallpaper.is_frozen() && frozen_frame_path().exists();
            let f_mb = get_process_ram_mb();
            app.wallpaper.set_auto_paused(&app.gpu, false);
            let r_ok = !app.wallpaper.is_frozen() && app.wallpaper.last_error.is_none();
            let _ = std::fs::remove_file(&gif_path);
            (ok, f_ok, r_ok, f_mb)
        };

        let webp_ok = {
            let mut out = Vec::new();
            let rgb = [40u8, 120, 220, 60, 180, 240, 20, 40, 80, 240, 240, 255];
            let _ = image_webp::WebPEncoder::new(&mut out).encode(
                &rgb,
                2,
                2,
                image_webp::ColorType::Rgb8,
            );
            let _ = std::fs::write(&webp_path, out);
            let ok = app
                .wallpaper
                .load(&app.gpu, &webp_path.to_string_lossy())
                .is_ok();
            let _ = std::fs::remove_file(&webp_path);
            ok
        };
        let mf_gpu_ok = WallpaperEngine::probe_mp4_pipeline(&app.gpu).is_ok();

        open_or_focus_studio(&mut app);
        let ui_open_ok = app.studio.is_some();
        let open_ram_mb = get_process_ram_mb();
        app.studio = None;
        trim_working_set();
        let trimmed_idle_mb = get_process_ram_mb();
        println!(
            "SMOKE_TEST_OK startup_ms={} ui_open_ok={} attached_z_ok={} gif_ok={} freeze_ok={} resume_ok={} webp_ok={} mf_gpu_ok={} idle_mb={:.2} frozen_mb={:.2} open_mb={:.2} trimmed_idle_mb={:.2}",
            startup_ms,
            ui_open_ok,
            attached_z_ok,
            gif_ok,
            freeze_ok,
            resume_ok,
            webp_ok,
            mf_gpu_ok,
            idle_ram_mb,
            frozen_mb,
            open_ram_mb,
            trimmed_idle_mb
        );
        drop(app);
        unsafe { CoUninitialize() };
        return;
    }

    // Open UI only when launched manually (never during silent --background login boot)
    if open_wizard || !background_boot || app.cfg.wallpaper_path.is_none() {
        open_or_focus_studio(&mut app);
    }

    unsafe {
        let _ = RegisterHotKey(None, HK_PAUSE, MOD_CONTROL | MOD_ALT, 0x50); // Ctrl+Alt+P
        let _ = RegisterHotKey(None, HK_EXIT_Q, MOD_CONTROL | MOD_ALT, 0x51); // Ctrl+Alt+Q
        let _ = RegisterHotKey(None, HK_EXIT_F12, MOD_CONTROL | MOD_SHIFT, 0x7B); // Ctrl+Shift+F12
    }

    let raw_ptr: *mut AppState = &mut *app;
    APP_PTR.with(|cell| *cell.borrow_mut() = raw_ptr);

    let self_pid = unsafe { GetCurrentProcessId() };
    let mut attached = is_attached_valid(app.wallpaper.hwnd, app.wallpaper.host_hwnd);
    let mut last_poll = Instant::now();
    let mut last_audio_poll = Instant::now();
    let mut last_ram_trim = Instant::now();
    let mut active_audio_pids: Vec<u32> = Vec::new();
    let mut msg = MSG::default();

    while app.running {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    app.running = false;
                    break;
                }
                if msg.message == WM_HOTKEY {
                    match msg.wParam.0 as i32 {
                        HK_PAUSE => push_action(StudioAction::TogglePause),
                        HK_EXIT_Q | HK_EXIT_F12 => push_action(StudioAction::ExitApp),
                        _ => {}
                    }
                }
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
                handle_actions(&mut app);
            }
        }

        if !app.running {
            break;
        }

        handle_actions(&mut app);
        app.wallpaper.tick(&app.gpu);
        app.wallpaper.maybe_trim_cold_pages();

        let prev_auto_muted = app.wallpaper.is_auto_muted();
        let prev_frozen = app.wallpaper.is_frozen();

        if last_audio_poll.elapsed() >= Duration::from_millis(380) {
            last_audio_poll = Instant::now();
            if app.cfg.auto_mute_other_audio || app.cfg.auto_pause_fullscreen {
                let res = app.audio_monitor.poll(self_pid);
                active_audio_pids = res.active_pids;
                app.wallpaper
                    .set_auto_muted(app.cfg.auto_mute_other_audio && res.other_app_playing);
            } else {
                active_audio_pids.clear();
                app.wallpaper.set_auto_muted(false);
            }
        }

        if !attached && start_instant.elapsed() < Duration::from_secs(12) {
            if last_poll.elapsed() >= Duration::from_millis(45) {
                last_poll = Instant::now();
                attached = app.wallpaper.ensure_attached(&app.gpu);
            }
        } else if last_poll.elapsed() >= Duration::from_millis(550) {
            last_poll = Instant::now();
            attached = app.wallpaper.ensure_attached(&app.gpu);

            let studio_hwnd = app.studio.as_ref().map(|s| s.hwnd).unwrap_or_default();
            let own = [app.wallpaper.hwnd, app.tray.hwnd, studio_hwnd];
            let pwr = query_power_state();
            let auto_fs = app.cfg.auto_pause_fullscreen
                && is_game_or_media_fullscreen(&own, &active_audio_pids);
            let auto_bat = app.cfg.auto_pause_battery && pwr.battery_saver;
            app.wallpaper.set_auto_paused(&app.gpu, auto_fs || auto_bat);
        }

        if prev_auto_muted != app.wallpaper.is_auto_muted()
            || prev_frozen != app.wallpaper.is_frozen()
        {
            sync_studio(&mut app);
        }

        if last_ram_trim.elapsed() >= Duration::from_secs(15) {
            last_ram_trim = Instant::now();
            if app.studio.is_none() && get_process_ram_mb() > 58.0 {
                trim_working_set();
            }
        }

        let mut wait_ms = app.wallpaper.next_wait_ms();
        if app.cfg.auto_mute_other_audio && !app.cfg.wallpaper_muted {
            wait_ms = wait_ms.min(350);
        }
        if !attached && start_instant.elapsed() < Duration::from_secs(12) {
            wait_ms = wait_ms.min(45);
        }
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT);
        }
    }

    APP_PTR.with(|cell| *cell.borrow_mut() = std::ptr::null_mut());
    unsafe {
        let _ = UnregisterHotKey(None, HK_PAUSE);
        let _ = UnregisterHotKey(None, HK_EXIT_Q);
        let _ = UnregisterHotKey(None, HK_EXIT_F12);
    }
    drop(app);
    unsafe { CoUninitialize() };
}
