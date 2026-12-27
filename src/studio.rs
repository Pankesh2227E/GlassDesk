use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowRect, HMENU,
    HTCAPTION, HTCLIENT, IMAGE_ICON, IsWindowVisible, LR_DEFAULTSIZE, LR_SHARED, LoadImageW,
    RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SWP_NOZORDER, SetWindowPos, ShowWindow,
    WM_CLOSE, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WNDCLASSEXW,
    WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::apps::{extract_wallpaper_thumbnail, force_foreground};
use crate::glass::{
    GlassGpu, GlassSurface, TextAlign, UiFonts, apply_window_backdrop, draw_glass_card,
    draw_rounded_bitmap, draw_text, draw_toggle_switch, pt_in_rect, rect, rgba_color,
};

const STUDIO_W: f32 = 540.0;
const STUDIO_H: f32 = 642.0;

#[derive(Debug, Clone)]
pub enum StudioAction {
    OpenStudio,
    HideStudio,
    PickWallpaper,
    LoadWallpaperPath(String),
    TogglePause,
    ToggleMute,
    ToggleAutoMuteOtherAudio,
    ToggleAutoPauseFullscreen,
    ToggleAutoPauseBattery,
    ToggleAutostart,
    ExitApp,
}

thread_local! {
    static ACTION_QUEUE: RefCell<Vec<StudioAction>> = const { RefCell::new(Vec::new()) };
}

pub fn push_action(a: StudioAction) {
    ACTION_QUEUE.with(|q| q.borrow_mut().push(a));
}

pub fn drain_actions() -> Vec<StudioAction> {
    ACTION_QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

#[derive(Clone, Default)]
pub struct StudioSnapshot {
    pub wallpaper_path: Option<String>,
    pub wallpaper_name: String,
    pub wallpaper_format: String,
    pub wallpaper_error: Option<String>,
    pub resolution: String,
    pub paused: bool,
    pub auto_paused: bool,
    pub frozen: bool,
    pub muted: bool,
    pub auto_muted: bool,
    pub auto_mute_other_audio: bool,
    pub auto_pause_fullscreen: bool,
    pub auto_pause_battery: bool,
    pub start_with_windows: bool,
    pub recent_wallpapers: Vec<String>,
}

#[derive(Clone)]
enum TileTarget {
    Wallpaper(String),
    PickNew,
}

#[derive(Default)]
struct StudioHits {
    close_btn: D2D_RECT_F,
    browse_btn: D2D_RECT_F,
    pause_btn: D2D_RECT_F,
    mute_btn: D2D_RECT_F,
    tiles: Vec<(D2D_RECT_F, TileTarget)>,
    startup_btn: D2D_RECT_F,
    auto_mute_btn: D2D_RECT_F,
    auto_fs_btn: D2D_RECT_F,
    auto_bat_btn: D2D_RECT_F,
    done_btn: D2D_RECT_F,
    exit_btn: D2D_RECT_F,
}

pub struct StudioWindow {
    pub hwnd: HWND,
    fonts: UiFonts,
    surface: GlassSurface,
    thumbs: HashMap<String, Option<ID2D1Bitmap1>>,
    hover_pt: Option<(f32, f32)>,
    hits: StudioHits,
    pub snapshot: StudioSnapshot,
}

impl Drop for StudioWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

impl StudioWindow {
    pub fn create(
        gpu: &GlassGpu,
        snap: StudioSnapshot,
        show_window: bool,
    ) -> Result<Self, String> {
        let fonts = UiFonts::new()?;
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let cls = w!("GlassDeskStudioClass");
            let app_icon = LoadImageW(
                Some(hinst.into()),
                PCWSTR(1usize as *const u16),
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE | LR_SHARED,
            )
            .ok()
            .map(|h| windows::Win32::UI::WindowsAndMessaging::HICON(h.0))
            .unwrap_or_default();

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(studio_wndproc),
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
                w!("GlassDesk"),
                WS_POPUP,
                100,
                100,
                STUDIO_W as i32,
                STUDIO_H as i32,
                None,
                None::<HMENU>,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("CreateWindowExW studio: {e}"))?;

            apply_window_backdrop(hwnd, false);
            let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
            let (pw, ph) = center_window(hwnd, dpi);
            let surface = GlassSurface::create(gpu, hwnd, pw, ph, dpi)?;

            let mut win = Self {
                hwnd,
                fonts,
                surface,
                thumbs: HashMap::new(),
                hover_pt: None,
                hits: StudioHits::default(),
                snapshot: snap,
            };
            win.refresh_thumbs();

            if show_window {
                let _ = ShowWindow(hwnd, SW_SHOW);
                force_foreground(hwnd);
            }
            win.render();
            Ok(win)
        }
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    pub fn focus_and_refresh(&mut self, snap: StudioSnapshot) {
        self.snapshot = snap;
        self.refresh_thumbs();
        unsafe {
            let dpi = (GetDpiForWindow(self.hwnd) as f32).max(96.0);
            let (pw, ph) = center_window(self.hwnd, dpi);
            let _ = self.surface.resize(pw, ph, dpi);
            apply_window_backdrop(self.hwnd, false);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            force_foreground(self.hwnd);
        }
        self.render();
    }

    pub fn update_snapshot(&mut self, snap: StudioSnapshot) {
        self.snapshot = snap;
        self.refresh_thumbs();
        self.render();
    }

    fn refresh_thumbs(&mut self) {
        let mut paths = Vec::new();
        if let Some(p) = &self.snapshot.wallpaper_path {
            paths.push(p.clone());
        }
        for item in self.library_items() {
            paths.push(item);
        }
        for p in paths {
            let key = p.to_lowercase();
            if !self.thumbs.contains_key(&key) && Path::new(&p).exists() {
                let bmp = extract_wallpaper_thumbnail(&self.surface.d2d_ctx, &p, 360, 204);
                self.thumbs.insert(key, bmp);
            }
        }
    }

    fn library_items(&self) -> Vec<String> {
        let mut seen = Vec::<String>::new();
        let mut push_unique = |p: String| {
            if !Path::new(&p).exists() {
                return;
            }
            let lower = p.to_lowercase();
            if !seen.iter().any(|s| s.to_lowercase() == lower) {
                seen.push(p);
            }
        };

        if let Some(cur) = &self.snapshot.wallpaper_path {
            push_unique(cur.clone());
        }
        for p in &self.snapshot.recent_wallpapers {
            push_unique(p.clone());
        }
        let (gif_sample, webp_sample) = find_sample_wallpapers();
        if let Some(g) = gif_sample {
            push_unique(g);
        }
        if let Some(w) = webp_sample {
            push_unique(w);
        }
        seen.truncate(4);
        seen
    }

    fn hov(&self, r: D2D_RECT_F) -> bool {
        self.hover_pt
            .map(|(x, y)| pt_in_rect(x, y, r))
            .unwrap_or(false)
    }

    pub fn render(&mut self) {
        let (lw, lh) = self.surface.logical_size();
        self.surface.begin_draw();
        let ctx = &self.surface.d2d_ctx;
        let f = &self.fonts;

        // Soft tinted base behind DWM Acrylic
        draw_glass_card(
            ctx,
            rect(0.5, 0.5, lw - 0.5, lh - 0.5),
            12.0,
            rgba_color(17, 20, 27, 0.62),
            rgba_color(255, 255, 255, 0.10),
            1.0,
        );

        let mut hits = StudioHits::default();

        // Header bar (draggable)
        draw_text(
            ctx,
            "GlassDesk",
            &f.font_title,
            rect(22.0, 14.0, lw - 70.0, 38.0),
            rgba_color(246, 248, 252, 0.98),
            TextAlign::Left,
            false,
        );
        draw_text(
            ctx,
            "Live wallpaper for Windows",
            &f.font_small,
            rect(22.0, 36.0, lw - 70.0, 54.0),
            rgba_color(172, 182, 198, 0.85),
            TextAlign::Left,
            false,
        );

        let close_r = rect(lw - 50.0, 16.0, lw - 20.0, 44.0);
        draw_glass_card(
            ctx,
            close_r,
            8.0,
            rgba_color(255, 255, 255, if self.hov(close_r) { 0.16 } else { 0.05 }),
            rgba_color(255, 255, 255, if self.hov(close_r) { 0.18 } else { 0.0 }),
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

        // Active Wallpaper Hero Card
        let hero_card = rect(20.0, 62.0, lw - 20.0, 244.0);
        draw_glass_card(
            ctx,
            hero_card,
            12.0,
            rgba_color(255, 255, 255, 0.045),
            rgba_color(255, 255, 255, 0.09),
            1.0,
        );

        let preview_r = rect(30.0, 72.0, 326.0, 234.0);
        let active_bmp = self
            .snapshot
            .wallpaper_path
            .as_ref()
            .and_then(|p| self.thumbs.get(&p.to_lowercase()))
            .and_then(|b| b.as_ref());

        if let Some(bmp) = active_bmp {
            draw_rounded_bitmap(ctx, bmp, preview_r, 8.0);
            draw_glass_card(
                ctx,
                preview_r,
                8.0,
                rgba_color(0, 0, 0, 0.0),
                rgba_color(255, 255, 255, 0.14),
                1.0,
            );
        } else {
            draw_glass_card(
                ctx,
                preview_r,
                8.0,
                rgba_color(26, 40, 62, 0.92),
                rgba_color(120, 195, 255, 0.25),
                1.0,
            );
            draw_text(
                ctx,
                "Ambient Backdrop",
                &f.font_medium,
                preview_r,
                rgba_color(210, 228, 248, 0.90),
                TextAlign::Center,
                false,
            );
        }

        // Format badge pill on preview corner
        let badge_text = if self.snapshot.paused {
            "Paused".to_string()
        } else if self.snapshot.frozen {
            "Frozen JPEG".to_string()
        } else if self.snapshot.auto_paused {
            "Auto-paused".to_string()
        } else if self.snapshot.auto_muted && !self.snapshot.muted {
            "Audio paused".to_string()
        } else {
            short_format_badge(&self.snapshot.wallpaper_format)
        };
        let pill_w = (badge_text.len() as f32 * 6.8 + 18.0).clamp(46.0, 110.0);
        let pill_r = rect(
            preview_r.left + 8.0,
            preview_r.top + 8.0,
            preview_r.left + 8.0 + pill_w,
            preview_r.top + 28.0,
        );
        draw_glass_card(
            ctx,
            pill_r,
            6.0,
            rgba_color(12, 16, 22, 0.72),
            rgba_color(255, 255, 255, 0.16),
            0.8,
        );
        draw_text(
            ctx,
            &badge_text,
            &f.font_small,
            pill_r,
            rgba_color(238, 244, 252, 0.95),
            TextAlign::Center,
            false,
        );

        // Right column details + primary actions
        let rx1 = 340.0;
        let rx2 = lw - 32.0;
        let display_name = truncate_middle(&self.snapshot.wallpaper_name, 24);
        draw_text(
            ctx,
            &display_name,
            &f.font_semibold,
            rect(rx1, 76.0, rx2, 100.0),
            rgba_color(246, 249, 255, 0.98),
            TextAlign::Left,
            false,
        );

        let sub = if let Some(err) = &self.snapshot.wallpaper_error {
            truncate_middle(err, 28)
        } else if self.snapshot.paused {
            format!("Paused • {}", self.snapshot.resolution)
        } else if self.snapshot.frozen {
            "Paused for game / fullscreen".to_string()
        } else if self.snapshot.auto_paused {
            "Paused while fullscreen".to_string()
        } else if self.snapshot.auto_muted && !self.snapshot.muted {
            "Playing • audio paused".to_string()
        } else {
            format!("Playing • {}", self.snapshot.resolution)
        };
        draw_text(
            ctx,
            &sub,
            &f.font_small,
            rect(rx1, 100.0, rx2, 120.0),
            if self.snapshot.wallpaper_error.is_some() {
                rgba_color(252, 165, 165, 0.96)
            } else {
                rgba_color(168, 180, 198, 0.90)
            },
            TextAlign::Left,
            false,
        );

        let browse_r = rect(rx1, 134.0, rx2, 170.0);
        draw_glass_card(
            ctx,
            browse_r,
            8.0,
            rgba_color(72, 180, 238, if self.hov(browse_r) { 0.34 } else { 0.24 }),
            rgba_color(130, 215, 255, 0.55),
            1.0,
        );
        draw_text(
            ctx,
            "Choose file...",
            &f.font_semibold,
            browse_r,
            rgba_color(240, 248, 255, 0.98),
            TextAlign::Center,
            false,
        );
        hits.browse_btn = browse_r;

        let half_btn = (rx2 - rx1 - 8.0) * 0.5;
        let pause_r = rect(rx1, 180.0, rx1 + half_btn, 212.0);
        draw_pill_button(
            ctx,
            f,
            pause_r,
            if self.snapshot.paused { "Resume" } else { "Pause" },
            self.snapshot.paused,
            self.hov(pause_r),
        );
        hits.pause_btn = pause_r;

        let mute_r = rect(rx1 + half_btn + 8.0, 180.0, rx2, 212.0);
        let mute_label = if self.snapshot.muted {
            "Muted"
        } else if self.snapshot.auto_muted {
            "Auto-muted"
        } else {
            "Sound on"
        };
        draw_pill_button(
            ctx,
            f,
            mute_r,
            mute_label,
            !self.snapshot.muted && !self.snapshot.auto_muted,
            self.hov(mute_r),
        );
        hits.mute_btn = mute_r;

        draw_text(
            ctx,
            "Supports MP4, GIF, WebP",
            &f.font_small,
            rect(rx1, 216.0, rx2, 236.0),
            rgba_color(142, 152, 170, 0.80),
            TextAlign::Left,
            false,
        );

        // Wallpaper library strip
        draw_text(
            ctx,
            "Your wallpapers",
            &f.font_semibold,
            rect(22.0, 258.0, 280.0, 280.0),
            rgba_color(238, 242, 248, 0.96),
            TextAlign::Left,
            false,
        );
        draw_text(
            ctx,
            "Click to switch",
            &f.font_small,
            rect(300.0, 258.0, lw - 22.0, 280.0),
            rgba_color(152, 164, 182, 0.82),
            TextAlign::Right,
            false,
        );

        let items = self.library_items();
        let tile_gap = 12.0;
        let tile_w = (lw - 40.0 - tile_gap * 3.0) / 4.0;
        let tile_y1 = 286.0;
        let tile_y2 = 382.0;
        let active_lower = self
            .snapshot
            .wallpaper_path
            .as_ref()
            .map(|p| p.to_lowercase());

        for slot in 0..4usize {
            let tx1 = 20.0 + slot as f32 * (tile_w + tile_gap);
            let tile_r = rect(tx1, tile_y1, tx1 + tile_w, tile_y2);

            if let Some(path) = items.get(slot) {
                let is_active = active_lower.as_deref() == Some(&path.to_lowercase());
                let hovered = self.hov(tile_r);
                draw_glass_card(
                    ctx,
                    tile_r,
                    10.0,
                    rgba_color(255, 255, 255, if hovered { 0.11 } else { 0.05 }),
                    if is_active {
                        rgba_color(96, 200, 255, 0.85)
                    } else {
                        rgba_color(255, 255, 255, if hovered { 0.20 } else { 0.09 })
                    },
                    if is_active { 1.6 } else { 1.0 },
                );

                let thumb_r = rect(tx1 + 5.0, tile_y1 + 5.0, tx1 + tile_w - 5.0, tile_y1 + 67.0);
                if let Some(Some(bmp)) = self.thumbs.get(&path.to_lowercase()) {
                    draw_rounded_bitmap(ctx, bmp, thumb_r, 6.0);
                } else {
                    draw_glass_card(
                        ctx,
                        thumb_r,
                        6.0,
                        rgba_color(32, 46, 68, 0.88),
                        rgba_color(255, 255, 255, 0.08),
                        0.8,
                    );
                }

                let friendly = friendly_file_stem(path);
                draw_text(
                    ctx,
                    &friendly,
                    &f.font_small,
                    rect(tx1 + 6.0, tile_y1 + 71.0, tx1 + tile_w - 6.0, tile_y2 - 4.0),
                    if is_active {
                        rgba_color(210, 240, 255, 0.98)
                    } else {
                        rgba_color(216, 224, 236, 0.90)
                    },
                    TextAlign::Center,
                    false,
                );
                hits.tiles.push((tile_r, TileTarget::Wallpaper(path.clone())));
            } else {
                let hovered = self.hov(tile_r);
                draw_glass_card(
                    ctx,
                    tile_r,
                    10.0,
                    rgba_color(255, 255, 255, if hovered { 0.09 } else { 0.03 }),
                    rgba_color(255, 255, 255, if hovered { 0.20 } else { 0.08 }),
                    1.0,
                );
                draw_text(
                    ctx,
                    "+ Add file",
                    &f.font_small,
                    tile_r,
                    rgba_color(178, 190, 208, 0.92),
                    TextAlign::Center,
                    false,
                );
                hits.tiles.push((tile_r, TileTarget::PickNew));
            }
        }

        // Settings group card
        let settings_card = rect(20.0, 398.0, lw - 20.0, 582.0);
        draw_glass_card(
            ctx,
            settings_card,
            12.0,
            rgba_color(255, 255, 255, 0.045),
            rgba_color(255, 255, 255, 0.09),
            1.0,
        );

        let row_h = 46.0;
        let r1 = rect(20.0, 398.0, lw - 20.0, 398.0 + row_h);
        let r2 = rect(20.0, r1.bottom, lw - 20.0, r1.bottom + row_h);
        let r3 = rect(20.0, r2.bottom, lw - 20.0, r2.bottom + row_h);
        let r4 = rect(20.0, r3.bottom, lw - 20.0, r3.bottom + row_h);

        draw_setting_row(
            ctx,
            f,
            r1,
            "Start with Windows",
            "Keep your live wallpaper after restart or shutdown",
            self.snapshot.start_with_windows,
            self.hov(r1),
            true,
        );
        draw_setting_row(
            ctx,
            f,
            r2,
            "Auto-pause audio for other apps",
            "Mute wallpaper when Chrome, YouTube, or games play sound",
            self.snapshot.auto_mute_other_audio,
            self.hov(r2),
            true,
        );
        draw_setting_row(
            ctx,
            f,
            r3,
            "Freeze wallpaper in fullscreen games",
            "Show static JPEG & free RAM until you exit the game",
            self.snapshot.auto_pause_fullscreen,
            self.hov(r3),
            true,
        );
        draw_setting_row(
            ctx,
            f,
            r4,
            "Pause on Battery Saver",
            "Save laptop battery automatically",
            self.snapshot.auto_pause_battery,
            self.hov(r4),
            false,
        );
        hits.startup_btn = r1;
        hits.auto_mute_btn = r2;
        hits.auto_fs_btn = r3;
        hits.auto_bat_btn = r4;

        // Footer
        let exit_r = rect(20.0, lh - 48.0, 146.0, lh - 14.0);
        draw_glass_card(
            ctx,
            exit_r,
            8.0,
            rgba_color(220, 65, 80, if self.hov(exit_r) { 0.30 } else { 0.14 }),
            rgba_color(252, 165, 165, 0.32),
            1.0,
        );
        draw_text(
            ctx,
            "Quit GlassDesk",
            &f.font_small,
            exit_r,
            rgba_color(255, 228, 230, 0.96),
            TextAlign::Center,
            false,
        );
        hits.exit_btn = exit_r;

        let done_r = rect(lw - 172.0, lh - 48.0, lw - 20.0, lh - 14.0);
        draw_glass_card(
            ctx,
            done_r,
            8.0,
            rgba_color(255, 255, 255, if self.hov(done_r) { 0.14 } else { 0.08 }),
            rgba_color(255, 255, 255, 0.14),
            1.0,
        );
        draw_text(
            ctx,
            "Keep running in tray",
            &f.font_small,
            done_r,
            rgba_color(236, 242, 250, 0.96),
            TextAlign::Center,
            false,
        );
        hits.done_btn = done_r;

        self.surface.end_draw();
        self.hits = hits;
    }

    pub fn handle_message(
        &mut self,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        let scale = (unsafe { GetDpiForWindow(self.hwnd) } as f32 / 96.0).max(1.0);
        match msg {
            WM_CLOSE => {
                push_action(StudioAction::HideStudio);
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                if wparam.0 == 0x1B {
                    push_action(StudioAction::HideStudio);
                }
                Some(LRESULT(0))
            }
            WM_NCHITTEST => {
                let pt_x = (lparam.0 & 0xFFFF) as i16 as i32;
                let pt_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut rc = RECT::default();
                unsafe {
                    let _ = GetWindowRect(self.hwnd, &mut rc);
                }
                let lx = (pt_x - rc.left) as f32 / scale;
                let ly = (pt_y - rc.top) as f32 / scale;
                if ly < 58.0 && lx < STUDIO_W - 56.0 {
                    return Some(LRESULT(HTCAPTION as isize));
                }
                Some(LRESULT(HTCLIENT as isize))
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                self.hover_pt = Some((x, y));
                self.render();
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.hover_pt = None;
                self.render();
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                if pt_in_rect(x, y, self.hits.close_btn) || pt_in_rect(x, y, self.hits.done_btn) {
                    push_action(StudioAction::HideStudio);
                } else if pt_in_rect(x, y, self.hits.browse_btn) {
                    push_action(StudioAction::PickWallpaper);
                } else if pt_in_rect(x, y, self.hits.pause_btn) {
                    push_action(StudioAction::TogglePause);
                } else if pt_in_rect(x, y, self.hits.mute_btn) {
                    push_action(StudioAction::ToggleMute);
                } else if pt_in_rect(x, y, self.hits.startup_btn) {
                    push_action(StudioAction::ToggleAutostart);
                } else if pt_in_rect(x, y, self.hits.auto_mute_btn) {
                    push_action(StudioAction::ToggleAutoMuteOtherAudio);
                } else if pt_in_rect(x, y, self.hits.auto_fs_btn) {
                    push_action(StudioAction::ToggleAutoPauseFullscreen);
                } else if pt_in_rect(x, y, self.hits.auto_bat_btn) {
                    push_action(StudioAction::ToggleAutoPauseBattery);
                } else if pt_in_rect(x, y, self.hits.exit_btn) {
                    push_action(StudioAction::ExitApp);
                } else {
                    for (r, target) in &self.hits.tiles {
                        if pt_in_rect(x, y, *r) {
                            match target {
                                TileTarget::Wallpaper(p) => {
                                    push_action(StudioAction::LoadWallpaperPath(p.clone()));
                                }
                                TileTarget::PickNew => {
                                    push_action(StudioAction::PickWallpaper);
                                }
                            }
                            break;
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_PAINT => {
                self.render();
                None
            }
            _ => None,
        }
    }
}

pub fn find_sample_wallpapers() -> (Option<String>, Option<String>) {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.join("samples"));
            if let Some(p2) = p.parent().and_then(|x| x.parent()) {
                dirs.push(p2.join("samples"));
            }
        }
    }
    if let Some(ad) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(ad).join("GlassDesk\\samples"));
    }
    dirs.push(PathBuf::from("samples"));

    let mut gif = None;
    let mut webp = None;
    for d in dirs {
        let g = d.join("aurora_wave.gif");
        if gif.is_none() && g.exists() {
            gif = Some(g.to_string_lossy().to_string());
        }
        let w = d.join("neon_pulse.webp");
        if webp.is_none() && w.exists() {
            webp = Some(w.to_string_lossy().to_string());
        }
    }
    (gif, webp)
}

fn short_format_badge(fmt: &str) -> String {
    if fmt.contains("MP4") || fmt.contains("Video") {
        "MP4".into()
    } else if fmt.contains("GIF") {
        "GIF".into()
    } else if fmt.contains("WebP") {
        "WebP".into()
    } else {
        "Ambient".into()
    }
}

fn friendly_file_stem(path: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Wallpaper")
        .replace(['_', '-'], " ");
    truncate_middle(&stem, 15)
}

fn truncate_middle(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars || max_chars < 6 {
        return s.to_string();
    }
    let head = (max_chars - 1) / 2;
    let tail = max_chars - 1 - head;
    let left: String = chars[..head].iter().collect();
    let right: String = chars[chars.len() - tail..].iter().collect();
    format!("{left}…{right}")
}

fn center_window(hwnd: HWND, dpi: f32) -> (u32, u32) {
    unsafe {
        let scale = (dpi / 96.0).max(1.0);
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let pw = (STUDIO_W * scale).round() as i32;
        let ph = (STUDIO_H * scale).round() as i32;
        let x = ((sw - pw) / 2).max(8);
        let y = ((sh - ph) / 2).max(8);
        let _ = SetWindowPos(hwnd, None, x, y, pw, ph, SWP_NOZORDER);
        (pw.max(1) as u32, ph.max(1) as u32)
    }
}

fn draw_pill_button(
    ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    f: &UiFonts,
    r: D2D_RECT_F,
    label: &str,
    active: bool,
    hovered: bool,
) {
    draw_glass_card(
        ctx,
        r,
        8.0,
        if active {
            rgba_color(72, 180, 238, if hovered { 0.24 } else { 0.14 })
        } else {
            rgba_color(255, 255, 255, if hovered { 0.13 } else { 0.06 })
        },
        if active {
            rgba_color(115, 205, 255, 0.42)
        } else {
            rgba_color(255, 255, 255, 0.11)
        },
        1.0,
    );
    draw_text(
        ctx,
        label,
        &f.font_small,
        r,
        rgba_color(238, 244, 252, 0.96),
        TextAlign::Center,
        false,
    );
}

fn draw_setting_row(
    ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    f: &UiFonts,
    r: D2D_RECT_F,
    title: &str,
    subtitle: &str,
    on: bool,
    hovered: bool,
    divider: bool,
) {
    if hovered {
        draw_glass_card(
            ctx,
            rect(r.left + 4.0, r.top + 3.0, r.right - 4.0, r.bottom - 3.0),
            8.0,
            rgba_color(255, 255, 255, 0.055),
            rgba_color(255, 255, 255, 0.0),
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
        let div_r = rect(r.left + 14.0, r.bottom - 0.8, r.right - 14.0, r.bottom);
        draw_glass_card(
            ctx,
            div_r,
            0.0,
            rgba_color(255, 255, 255, 0.06),
            rgba_color(0, 0, 0, 0.0),
            0.0,
        );
    }
}

unsafe extern "system" fn studio_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(res) = crate::dispatch_studio_msg(hwnd, msg, wparam, lparam) {
        return res;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
