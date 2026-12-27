#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

mod audio_watch;
mod config;
mod desktop;
mod glass;

use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_WRITE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW,
    RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics,
    GetWindowRect, HICON, HMENU, HTCAPTION, HTCLIENT, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED,
    LoadImageW, MB_ICONINFORMATION, MB_OK, MessageBoxW, PostQuitMessage, RegisterClassExW,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SW_SHOWNORMAL, SWP_NOZORDER, SetForegroundWindow,
    SetWindowPos, ShowWindow, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::config::{Config, apply_autostart_for_exe};
use crate::glass::{
    GlassGpu, GlassSurface, TextAlign, UiFonts, apply_window_backdrop, draw_glass_card,
    draw_text, draw_toggle_switch, pt_in_rect, rect, rgba_color,
};

static PAYLOAD_EXE: &[u8] = include_bytes!("../target/release/glassdesk.exe");
static SAMPLE_GIF: &[u8] = include_bytes!("../samples/aurora_wave.gif");
static SAMPLE_WEBP: &[u8] = include_bytes!("../samples/neon_pulse.webp");

const WIZ_W: f32 = 520.0;
const WIZ_H: f32 = 468.0;

#[derive(Default)]
struct WizHits {
    close_btn: D2D_RECT_F,
    browse_btn: D2D_RECT_F,
    cb_start_menu: D2D_RECT_F,
    cb_desktop: D2D_RECT_F,
    cb_startup: D2D_RECT_F,
    cb_launch_after: D2D_RECT_F,
    install_btn: D2D_RECT_F,
    uninstall_btn: Option<D2D_RECT_F>,
}

struct WizardState {
    hwnd: HWND,
    fonts: UiFonts,
    surface: GlassSurface,
    selected_wallpaper: Option<String>,
    create_start_menu_shortcut: bool,
    create_desktop_shortcut: bool,
    start_with_windows: bool,
    launch_after_install: bool,
    status_msg: String,
    is_error: bool,
    already_installed: bool,
    hover_pt: Option<(f32, f32)>,
    hits: WizHits,
}

static mut WIZ_PTR: *mut WizardState = std::ptr::null_mut();

impl WizardState {
    fn render(&mut self) {
        let (lw, lh) = self.surface.logical_size();
        self.surface.begin_draw();
        let ctx = &self.surface.d2d_ctx;
        let f = &self.fonts;

        draw_glass_card(
            ctx,
            rect(0.5, 0.5, lw - 0.5, lh - 0.5),
            12.0,
            rgba_color(17, 20, 27, 0.64),
            rgba_color(255, 255, 255, 0.11),
            1.0,
        );

        let mut hits = WizHits::default();

        draw_text(
            ctx,
            if self.already_installed {
                "Update GlassDesk"
            } else {
                "Install GlassDesk"
            },
            &f.font_title,
            rect(22.0, 16.0, lw - 68.0, 40.0),
            rgba_color(246, 248, 252, 0.98),
            TextAlign::Left,
            false,
        );
        draw_text(
            ctx,
            "Live wallpaper for Windows (MP4 / GIF / WebP)",
            &f.font_small,
            rect(22.0, 38.0, lw - 68.0, 56.0),
            rgba_color(170, 180, 196, 0.88),
            TextAlign::Left,
            false,
        );

        let close_r = rect(lw - 48.0, 16.0, lw - 20.0, 44.0);
        draw_glass_card(
            ctx,
            close_r,
            8.0,
            rgba_color(255, 255, 255, if self.hov(close_r) { 0.16 } else { 0.05 }),
            rgba_color(255, 255, 255, if self.hov(close_r) { 0.16 } else { 0.0 }),
            1.0,
        );
        draw_text(
            ctx,
            "×",
            &f.font_medium,
            close_r,
            rgba_color(235, 240, 248, 0.95),
            TextAlign::Center,
            false,
        );
        hits.close_btn = close_r;

        // Install Folder + Wallpaper Picker Card
        let card1 = rect(20.0, 66.0, lw - 20.0, 168.0);
        draw_glass_card(
            ctx,
            card1,
            12.0,
            rgba_color(255, 255, 255, 0.045),
            rgba_color(255, 255, 255, 0.09),
            1.0,
        );
        let dir = install_dir();
        draw_text(
            ctx,
            &format!("Location: {}", dir.display()),
            &f.font_small,
            rect(32.0, 76.0, lw - 32.0, 96.0),
            rgba_color(172, 184, 202, 0.90),
            TextAlign::Left,
            false,
        );

        let wp_label = self
            .selected_wallpaper
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("Sample Aurora GIF (you can change anytime)");
        draw_text(
            ctx,
            &format!("Starting wallpaper: {wp_label}"),
            &f.font_small,
            rect(32.0, 97.0, lw - 32.0, 117.0),
            rgba_color(125, 211, 252, 0.96),
            TextAlign::Left,
            false,
        );

        let browse_r = rect(32.0, 123.0, lw - 32.0, 157.0);
        draw_glass_card(
            ctx,
            browse_r,
            8.0,
            rgba_color(255, 255, 255, if self.hov(browse_r) { 0.14 } else { 0.07 }),
            rgba_color(255, 255, 255, 0.14),
            1.0,
        );
        draw_text(
            ctx,
            "Choose a video or GIF file (optional)...",
            &f.font_medium,
            browse_r,
            rgba_color(240, 246, 255, 0.98),
            TextAlign::Center,
            false,
        );
        hits.browse_btn = browse_r;

        // Options Card
        let card2 = rect(20.0, 180.0, lw - 20.0, 368.0);
        draw_glass_card(
            ctx,
            card2,
            12.0,
            rgba_color(255, 255, 255, 0.045),
            rgba_color(255, 255, 255, 0.09),
            1.0,
        );

        let rh = 47.0;
        let r1 = rect(20.0, 180.0, lw - 20.0, 180.0 + rh);
        let r2 = rect(20.0, r1.bottom, lw - 20.0, r1.bottom + rh);
        let r3 = rect(20.0, r2.bottom, lw - 20.0, r2.bottom + rh);
        let r4 = rect(20.0, r3.bottom, lw - 20.0, r3.bottom + rh);

        hits.cb_start_menu = self.draw_opt(
            r1,
            "Add to Start Menu",
            "Search \"GlassDesk\" in Start anytime to switch wallpapers",
            self.create_start_menu_shortcut,
            true,
        );
        hits.cb_desktop = self.draw_opt(
            r2,
            "Create Desktop shortcut",
            "Quick icon on your desktop to open GlassDesk",
            self.create_desktop_shortcut,
            true,
        );
        hits.cb_startup = self.draw_opt(
            r3,
            "Start with Windows",
            "Restore your live wallpaper quickly when signing in",
            self.start_with_windows,
            true,
        );
        hits.cb_launch_after = self.draw_opt(
            r4,
            "Launch after setup",
            "Apply the wallpaper right away when setup finishes",
            self.launch_after_install,
            false,
        );

        // Status line
        draw_text(
            ctx,
            &self.status_msg,
            &f.font_small,
            rect(22.0, 378.0, lw - 22.0, 400.0),
            if self.is_error {
                rgba_color(252, 165, 165, 0.96)
            } else {
                rgba_color(172, 206, 236, 0.92)
            },
            TextAlign::Left,
            false,
        );

        // Bottom Buttons
        if self.already_installed {
            let un_r = rect(20.0, lh - 56.0, 152.0, lh - 18.0);
            draw_glass_card(
                ctx,
                un_r,
                9.0,
                rgba_color(220, 60, 75, if self.hov(un_r) { 0.34 } else { 0.18 }),
                rgba_color(252, 165, 165, 0.36),
                1.0,
            );
            draw_text(
                ctx,
                "Uninstall",
                &f.font_semibold,
                un_r,
                rgba_color(255, 234, 236, 0.96),
                TextAlign::Center,
                false,
            );
            hits.uninstall_btn = Some(un_r);

            let inst_r = rect(164.0, lh - 56.0, lw - 20.0, lh - 18.0);
            draw_glass_card(
                ctx,
                inst_r,
                9.0,
                rgba_color(72, 180, 238, if self.hov(inst_r) { 0.38 } else { 0.26 }),
                rgba_color(125, 211, 252, 0.56),
                1.2,
            );
            draw_text(
                ctx,
                "Update & Launch",
                &f.font_semibold,
                inst_r,
                rgba_color(242, 250, 255, 0.98),
                TextAlign::Center,
                false,
            );
            hits.install_btn = inst_r;
        } else {
            let inst_r = rect(20.0, lh - 56.0, lw - 20.0, lh - 18.0);
            draw_glass_card(
                ctx,
                inst_r,
                9.0,
                rgba_color(72, 180, 238, if self.hov(inst_r) { 0.38 } else { 0.26 }),
                rgba_color(125, 211, 252, 0.56),
                1.2,
            );
            draw_text(
                ctx,
                "Install GlassDesk",
                &f.font_semibold,
                inst_r,
                rgba_color(242, 250, 255, 0.98),
                TextAlign::Center,
                false,
            );
            hits.install_btn = inst_r;
        }

        self.surface.end_draw();
        self.hits = hits;
    }

    fn draw_opt(
        &self,
        r: D2D_RECT_F,
        title: &str,
        subtitle: &str,
        on: bool,
        divider: bool,
    ) -> D2D_RECT_F {
        let ctx = &self.surface.d2d_ctx;
        let f = &self.fonts;
        let hovered = self.hov(r);

        if hovered {
            draw_glass_card(
                ctx,
                rect(r.left + 4.0, r.top + 3.0, r.right - 4.0, r.bottom - 3.0),
                8.0,
                rgba_color(255, 255, 255, 0.055),
                rgba_color(0, 0, 0, 0.0),
                0.0,
            );
        }
        draw_text(
            ctx,
            title,
            &f.font_medium,
            rect(r.left + 14.0, r.top + 6.0, r.right - 72.0, r.top + 24.0),
            rgba_color(240, 244, 250, 0.96),
            TextAlign::Left,
            false,
        );
        draw_text(
            ctx,
            subtitle,
            &f.font_small,
            rect(r.left + 14.0, r.top + 24.0, r.right - 72.0, r.bottom - 4.0),
            rgba_color(156, 168, 186, 0.85),
            TextAlign::Left,
            false,
        );
        let sw_r = rect(r.right - 56.0, r.top + 13.0, r.right - 14.0, r.top + 33.0);
        draw_toggle_switch(ctx, sw_r, on, hovered);

        if divider {
            draw_glass_card(
                ctx,
                rect(r.left + 14.0, r.bottom - 0.8, r.right - 14.0, r.bottom),
                0.0,
                rgba_color(255, 255, 255, 0.06),
                rgba_color(0, 0, 0, 0.0),
                0.0,
            );
        }
        r
    }

    fn hov(&self, r: D2D_RECT_F) -> bool {
        self.hover_pt.map(|(x, y)| pt_in_rect(x, y, r)).unwrap_or(false)
    }

    fn perform_install(&mut self) {
        self.is_error = false;
        self.status_msg = "Installing GlassDesk...".into();
        self.render();

        stop_running_glassdesk();

        let dir = install_dir();
        let samples_dir = dir.join("samples");
        if let Err(e) = fs::create_dir_all(&samples_dir) {
            self.set_err(format!("Failed to create folder: {e}"));
            return;
        }

        let exe_dst = dir.join("glassdesk.exe");
        if let Err(e) = fs::write(&exe_dst, PAYLOAD_EXE) {
            self.set_err(format!("Failed to write glassdesk.exe: {e}"));
            return;
        }
        let sample_gif_dst = samples_dir.join("aurora_wave.gif");
        let _ = fs::write(&sample_gif_dst, SAMPLE_GIF);
        let sample_webp_dst = samples_dir.join("neon_pulse.webp");
        let _ = fs::write(&sample_webp_dst, SAMPLE_WEBP);

        let setup_dst = dir.join("GlassDesk-Setup.exe");
        if let Ok(cur) = std::env::current_exe() {
            if cur != setup_dst {
                let _ = fs::copy(&cur, &setup_dst);
            }
        }

        let mut cfg = Config::load();
        cfg.start_with_windows = self.start_with_windows;
        if let Some(wp) = &self.selected_wallpaper {
            cfg.record_wallpaper(wp);
        } else if cfg.wallpaper_path.is_none() {
            cfg.record_wallpaper(&sample_gif_dst.to_string_lossy());
        }
        if let Err(e) = cfg.save() {
            self.set_err(format!("Failed to save config: {e}"));
            return;
        }

        let _ = apply_autostart_for_exe(&exe_dst, self.start_with_windows);
        let _ = register_uninstall_entry(&dir, &setup_dst);

        if let Some(up) = std::env::var_os("USERPROFILE") {
            let old_lnk = PathBuf::from(&up).join("Desktop\\GlassDesk Wallpaper.lnk");
            let new_lnk = PathBuf::from(&up).join("Desktop\\GlassDesk.lnk");
            let _ = fs::remove_file(&old_lnk);
            if self.create_desktop_shortcut {
                let _ = create_shortcut(
                    &new_lnk,
                    &exe_dst,
                    "--wizard",
                    &dir,
                    "Open GlassDesk Live Wallpaper",
                );
            } else {
                let _ = fs::remove_file(&new_lnk);
            }
        }
        if let Some(ad) = std::env::var_os("APPDATA") {
            let progs = PathBuf::from(&ad).join("Microsoft\\Windows\\Start Menu\\Programs");
            let old_dir = progs.join("GlassDesk");
            let _ = fs::remove_dir_all(&old_dir);
            let root_lnk = progs.join("GlassDesk.lnk");
            if self.create_start_menu_shortcut {
                let _ = create_shortcut(
                    &root_lnk,
                    &exe_dst,
                    "--wizard",
                    &dir,
                    "Open GlassDesk Live Wallpaper",
                );
            } else {
                let _ = fs::remove_file(&root_lnk);
            }
        }

        self.already_installed = true;
        self.status_msg = format!("Installed cleanly to {}", dir.display());
        self.render();

        if self.launch_after_install {
            let _ = std::process::Command::new(&exe_dst).arg("--wizard").spawn();
            unsafe { PostQuitMessage(0) };
        }
    }

    fn perform_uninstall(&mut self) {
        uninstall_everything();
        self.already_installed = false;
        self.status_msg = "GlassDesk uninstalled cleanly.".into();
        self.is_error = false;
        self.render();
    }

    fn set_err(&mut self, msg: String) {
        self.is_error = true;
        self.status_msg = msg;
        self.render();
    }
}

fn install_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\ProgramData"));
    base.join("GlassDesk")
}

fn stop_running_glassdesk() {
    let _ = std::process::Command::new("taskkill")
        .args(["/IM", "glassdesk.exe", "/F"])
        .output();
}

fn uninstall_everything() {
    stop_running_glassdesk();

    let dir = install_dir();
    let _ = apply_autostart_for_exe(&dir.join("glassdesk.exe"), false);

    unsafe {
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            Some(0),
            KEY_WRITE,
            &mut hkey,
        )
        .is_ok()
        {
            let _ = RegDeleteValueW(hkey, w!("GlassDesk"));
            let _ = RegCloseKey(hkey);
        }
        let _ = RegDeleteTreeW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\GlassDesk"),
        );
    }

    if let Some(up) = std::env::var_os("USERPROFILE") {
        let _ = fs::remove_file(PathBuf::from(&up).join("Desktop\\GlassDesk.lnk"));
        let _ = fs::remove_file(PathBuf::from(&up).join("Desktop\\GlassDesk Wallpaper.lnk"));
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        let progs = PathBuf::from(ad).join("Microsoft\\Windows\\Start Menu\\Programs");
        let _ = fs::remove_file(progs.join("GlassDesk.lnk"));
        let _ = fs::remove_dir_all(progs.join("GlassDesk"));
    }

    let _ = fs::remove_file(dir.join("glassdesk.exe"));
    let _ = fs::remove_dir_all(dir.join("samples"));
    if let Ok(cur) = std::env::current_exe() {
        if cur.starts_with(&dir) {
            let cmd = format!("timeout /t 2 /nobreak >nul & rmdir /s /q \"{}\"", dir.display());
            let _ = std::process::Command::new("cmd").args(["/C", &cmd]).spawn();
        } else {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

fn register_uninstall_entry(dir: &Path, setup_exe: &Path) -> Result<(), String> {
    unsafe {
        let mut hkey = Default::default();
        let mut disp = Default::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\GlassDesk"),
            Some(0),
            None,
            Default::default(),
            KEY_WRITE,
            None,
            &mut hkey,
            Some(&mut disp),
        )
        .ok()
        .map_err(|e| format!("RegCreateKeyExW: {e}"))?;

        let set_sz = |name: PCWSTR, val: &str| {
            let wide: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let _ = RegSetValueExW(hkey, name, Some(0), REG_SZ, Some(bytes));
        };

        set_sz(w!("DisplayName"), "GlassDesk");
        set_sz(w!("DisplayVersion"), "1.0.0");
        set_sz(w!("Publisher"), "GlassDesk");
        set_sz(w!("InstallLocation"), &dir.to_string_lossy());
        let uninst = format!("\"{}\" --uninstall", setup_exe.display());
        set_sz(w!("UninstallString"), &uninst);
        let exe_path = dir.join("glassdesk.exe");
        set_sz(w!("DisplayIcon"), &exe_path.to_string_lossy());

        let _ = RegCloseKey(hkey);
        Ok(())
    }
}

fn create_shortcut(
    lnk_path: &Path,
    target: &Path,
    args: &str,
    work_dir: &Path,
    desc: &str,
) -> Result<(), String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance ShellLink: {e}"))?;
        let t = HSTRING::from(target.to_string_lossy().as_ref());
        let a = HSTRING::from(args);
        let wd = HSTRING::from(work_dir.to_string_lossy().as_ref());
        let d = HSTRING::from(desc);

        let _ = link.SetPath(PCWSTR(t.as_ptr()));
        if !args.is_empty() {
            let _ = link.SetArguments(PCWSTR(a.as_ptr()));
        }
        let _ = link.SetWorkingDirectory(PCWSTR(wd.as_ptr()));
        let _ = link.SetDescription(PCWSTR(d.as_ptr()));
        let _ = link.SetShowCmd(SW_SHOWNORMAL);

        let pf: IPersistFile = link.cast().map_err(|e| format!("IPersistFile: {e}"))?;
        let lp = HSTRING::from(lnk_path.to_string_lossy().as_ref());
        pf.Save(PCWSTR(lp.as_ptr()), true)
            .map_err(|e| format!("IPersistFile::Save: {e}"))?;
        Ok(())
    }
}

fn pick_wallpaper(owner: HWND) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 512];
        let filter: Vec<u16> = "Live Wallpapers (*.mp4;*.gif;*.webp;*.mov;*.mkv)\0*.mp4;*.gif;*.webp;*.mov;*.mkv\0All Files (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "Select Live Wallpaper (MP4 / GIF / WebP)\0"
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

unsafe extern "system" fn wiz_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { WIZ_PTR };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };
    let scale = (unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).max(1.0);

    match msg {
        WM_CLOSE | WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x1B {
                unsafe { PostQuitMessage(0) };
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let pt_x = (lparam.0 & 0xFFFF) as i16 as i32;
            let pt_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            unsafe {
                let _ = GetWindowRect(hwnd, &mut rc);
            }
            let lx = (pt_x - rc.left) as f32 / scale;
            let ly = (pt_y - rc.top) as f32 / scale;
            if ly < 58.0 && lx < WIZ_W - 56.0 {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            st.hover_pt = Some((x, y));
            st.render();
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            st.hover_pt = None;
            st.render();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            if pt_in_rect(x, y, st.hits.close_btn) {
                unsafe { PostQuitMessage(0) };
            } else if pt_in_rect(x, y, st.hits.browse_btn) {
                if let Some(p) = pick_wallpaper(hwnd) {
                    st.selected_wallpaper = Some(p);
                    st.status_msg = "Wallpaper chosen — click Install to apply.".into();
                    st.is_error = false;
                    st.render();
                }
            } else if pt_in_rect(x, y, st.hits.cb_start_menu) {
                st.create_start_menu_shortcut = !st.create_start_menu_shortcut;
                st.render();
            } else if pt_in_rect(x, y, st.hits.cb_desktop) {
                st.create_desktop_shortcut = !st.create_desktop_shortcut;
                st.render();
            } else if pt_in_rect(x, y, st.hits.cb_startup) {
                st.start_with_windows = !st.start_with_windows;
                st.render();
            } else if pt_in_rect(x, y, st.hits.cb_launch_after) {
                st.launch_after_install = !st.launch_after_install;
                st.render();
            } else if pt_in_rect(x, y, st.hits.install_btn) {
                st.perform_install();
            } else if let Some(ur) = st.hits.uninstall_btn {
                if pt_in_rect(x, y, ur) {
                    st.perform_uninstall();
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            st.render();
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let args: Vec<String> = std::env::args().collect();
    let smoke_test = args.iter().any(|a| a == "--smoke-test");
    if args.iter().any(|a| a == "--uninstall") {
        uninstall_everything();
        unsafe {
            let _ = MessageBoxW(
                None,
                w!("GlassDesk has been uninstalled."),
                w!("GlassDesk Uninstall"),
                MB_OK | MB_ICONINFORMATION,
            );
            CoUninitialize();
        }
        return;
    }

    let gpu = match GlassGpu::new() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("GPU init failed: {e}");
            unsafe { CoUninitialize() };
            return;
        }
    };
    let fonts = match UiFonts::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Font init failed: {e}");
            unsafe { CoUninitialize() };
            return;
        }
    };

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = w!("GlassDeskSetupWizardClass");
        let app_icon = LoadImageW(
            Some(hinst.into()),
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE | LR_SHARED,
        )
        .ok()
        .map(|h| HICON(h.0))
        .unwrap_or_default();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wiz_wndproc),
            hInstance: hinst.into(),
            hIcon: app_icon,
            hIconSm: app_icon,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            w!("GlassDesk Setup"),
            WS_POPUP,
            100,
            100,
            WIZ_W as i32,
            WIZ_H as i32,
            None,
            None::<HMENU>,
            Some(hinst.into()),
            None,
        )
        .expect("CreateWindowExW setup");

        apply_window_backdrop(hwnd, false);
        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let scale = dpi / 96.0;
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let pw = (WIZ_W * scale).round() as i32;
        let ph = (WIZ_H * scale).round() as i32;
        let _ = SetWindowPos(
            hwnd,
            None,
            ((sw - pw) / 2).max(8),
            ((sh - ph) / 2).max(8),
            pw,
            ph,
            SWP_NOZORDER,
        );
        let surface = GlassSurface::create(&gpu, hwnd, pw as u32, ph as u32, dpi)
            .expect("GlassSurface setup");

        let already_installed = install_dir().join("glassdesk.exe").exists();
        let mut state = Box::new(WizardState {
            hwnd,
            fonts,
            surface,
            selected_wallpaper: None,
            create_start_menu_shortcut: true,
            create_desktop_shortcut: true,
            start_with_windows: true,
            launch_after_install: true,
            status_msg: if already_installed {
                "GlassDesk is already installed. Ready to update.".into()
            } else {
                "Ready to install. Includes built-in samples.".into()
            },
            is_error: false,
            already_installed,
            hover_pt: None,
            hits: WizHits::default(),
        });

        WIZ_PTR = &mut *state;
        if smoke_test {
            state.render();
            println!(
                "WIZARD_SMOKE_OK payload_bytes={} gif_bytes={} webp_bytes={}",
                PAYLOAD_EXE.len(),
                SAMPLE_GIF.len(),
                SAMPLE_WEBP.len()
            );
            WIZ_PTR = std::ptr::null_mut();
            drop(state);
            CoUninitialize();
            return;
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        state.render();

        let mut msg = Default::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }

        WIZ_PTR = std::ptr::null_mut();
        drop(state);
        CoUninitialize();
    }
}
