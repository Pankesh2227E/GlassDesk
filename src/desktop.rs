use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::Shell::{
    QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GW_HWNDNEXT, GWL_STYLE, GetClassNameW, GetClientRect,
    GetForegroundWindow, GetParent, GetSystemMetrics, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SM_CXSCREEN, SM_CYSCREEN,
    SMTO_NORMAL, SW_SHOWNA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW, SendMessageTimeoutW,
    SetParent, SetWindowLongW, SetWindowPos, ShowWindow, WS_CHILD, WS_CLIPSIBLINGS, WS_POPUP,
    WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::{BOOL, w};

use crate::audio_watch::process_basename;

#[derive(Debug, Clone, Copy)]
pub struct PowerState {
    pub on_battery: bool,
    pub battery_saver: bool,
    pub percent: Option<u8>,
    pub charging: bool,
}

pub fn query_power_state() -> PowerState {
    let mut sps = SYSTEM_POWER_STATUS::default();
    let ok = unsafe { GetSystemPowerStatus(&mut sps).is_ok() };
    if !ok {
        return PowerState {
            on_battery: false,
            battery_saver: false,
            percent: None,
            charging: false,
        };
    }
    let on_battery = sps.ACLineStatus == 0;
    let charging = (sps.BatteryFlag & 8) != 0;
    let battery_saver = sps.SystemStatusFlag == 1;
    let percent = if sps.BatteryLifePercent <= 100 {
        Some(sps.BatteryLifePercent)
    } else {
        None
    };
    PowerState {
        on_battery,
        battery_saver,
        percent,
        charging,
    }
}

pub fn primary_screen_size() -> (i32, i32) {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let h = GetSystemMetrics(SM_CYSCREEN).max(480);
        (w, h)
    }
}

pub fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len as usize])
}

/// Attaches `wallpaper_hwnd` behind desktop icons on both:
/// - Windows 11 24H2 / 25H2 / 26H2 raised `Progman` (`WS_EX_NOREDIRECTIONBITMAP` with child `SHELLDLL_DefView` + child `WorkerW`)
/// - Legacy Windows 10 / pre-24H2 sibling `WorkerW` behind `SHELLDLL_DefView`
pub fn attach_to_desktop(wallpaper_hwnd: HWND) -> Result<(i32, i32, HWND), String> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None)
            .map_err(|e| format!("Progman not found: {e}"))?;

        let mut res = 0usize;
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0x0D),
            LPARAM(0x01),
            SMTO_NORMAL,
            1000,
            Some(&mut res),
        );

        let defview = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None)
            .unwrap_or_default();
        let child_worker =
            FindWindowExW(Some(progman), None, w!("WorkerW"), None).unwrap_or_default();

        if !defview.is_invalid() && !child_worker.is_invalid() {
            let mut rc = RECT::default();
            let _ = GetClientRect(progman, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);

            let _ = SetParent(wallpaper_hwnd, Some(progman));
            let old_style = GetWindowLongW(wallpaper_hwnd, GWL_STYLE) as u32;
            let new_style = (old_style & !WS_POPUP.0) | WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0;
            SetWindowLongW(wallpaper_hwnd, GWL_STYLE, new_style as i32);

            let _ = SetWindowPos(
                wallpaper_hwnd,
                Some(defview),
                0,
                0,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            return Ok((w, h, progman));
        }

        // Fallback: pre-24H2 top-level WorkerW search
        struct SearchState {
            worker: HWND,
        }
        unsafe extern "system" fn find_worker_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let state = unsafe { &mut *(lparam.0 as *mut SearchState) };
            let defview = unsafe {
                FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None).unwrap_or_default()
            };
            if !defview.is_invalid() {
                state.worker = unsafe {
                    FindWindowExW(None, Some(hwnd), w!("WorkerW"), None).unwrap_or_default()
                };
                if !state.worker.is_invalid() {
                    return BOOL(0);
                }
            }
            BOOL(1)
        }

        let mut state = SearchState {
            worker: HWND::default(),
        };
        let _ = EnumWindows(Some(find_worker_cb), LPARAM(&mut state as *mut _ as isize));

        let host = if !state.worker.is_invalid() {
            state.worker
        } else {
            progman
        };
        let mut rc = RECT::default();
        let _ = GetClientRect(host, &mut rc);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);

        let _ = SetParent(wallpaper_hwnd, Some(host));
        let old_style = GetWindowLongW(wallpaper_hwnd, GWL_STYLE) as u32;
        let new_style = (old_style & !WS_POPUP.0) | WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0;
        SetWindowLongW(wallpaper_hwnd, GWL_STYLE, new_style as i32);
        let _ = SetWindowPos(
            wallpaper_hwnd,
            None,
            0,
            0,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
        Ok((w, h, host))
    }
}

/// Returns true when `wallpaper_hwnd` is still attached to a valid desktop host and positioned cleanly.
pub fn is_attached_valid(wallpaper_hwnd: HWND, expected_host: HWND) -> bool {
    unsafe {
        if expected_host.is_invalid() || !IsWindow(Some(expected_host)).as_bool() {
            return false;
        }
        let Ok(parent) = GetParent(wallpaper_hwnd) else {
            return false;
        };
        if parent != expected_host {
            return false;
        }
        // Check if SHELLDLL_DefView is directly above wallpaper_hwnd when hosted inside Progman
        if let Ok(defview) = FindWindowExW(Some(expected_host), None, w!("SHELLDLL_DefView"), None) {
            if !defview.is_invalid() {
                if let Ok(next) = GetWindow(defview, GW_HWNDNEXT) {
                    return next == wallpaper_hwnd;
                }
            }
        }
        true
    }
}

pub fn restore_stock_taskbar() {
    unsafe {
        if let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !tray.is_invalid() {
                let _ = ShowWindow(tray, SW_SHOWNA);
            }
        }
        let mut sec = HWND::default();
        loop {
            sec = FindWindowExW(None, Some(sec), w!("Shell_SecondaryTrayWnd"), None)
                .unwrap_or_default();
            if sec.is_invalid() {
                break;
            }
            let _ = ShowWindow(sec, SW_SHOWNA);
        }
    }
}

/// Returns true when a fullscreen game (Direct3D/Vulkan/borderless) or fullscreen video
/// player (e.g. YouTube in F11/fullscreen) covers its monitor, while ignoring normal maximized
/// productivity windows such as Notepad or idle browser windows.
pub fn is_game_or_media_fullscreen(own_hwnds: &[HWND], active_audio_pids: &[u32]) -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
                return true;
            }
        }

        let fg = GetForegroundWindow();
        if fg.is_invalid() || own_hwnds.contains(&fg) {
            return false;
        }
        if !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return false;
        }
        let cls = window_class_name(fg);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "SearchHost"
                | "StartMenuExperienceHost"
        ) {
            return false;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            fg,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }

        let mut frame = RECT::default();
        if DwmGetWindowAttribute(
            fg,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut frame as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
            && GetWindowRect(fg, &mut frame).is_err()
        {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        let w = mi.rcWork;
        let covers_monitor = frame.left <= m.left + 1
            && frame.top <= m.top + 1
            && frame.right >= m.right - 1
            && frame.bottom >= m.bottom - 1;
        if !covers_monitor {
            return false;
        }

        let mut fg_pid = 0u32;
        let _ = GetWindowThreadProcessId(fg, Some(&mut fg_pid));
        let fg_exe = process_basename(fg_pid).unwrap_or_default();

        let is_plain_desktop_utility = matches!(
            fg_exe.as_str(),
            "notepad.exe"
                | "explorer.exe"
                | "code.exe"
                | "devenv.exe"
                | "windowsterminal.exe"
                | "cmd.exe"
                | "powershell.exe"
                | "pwsh.exe"
                | "taskmgr.exe"
                | "wordpad.exe"
        );
        if is_plain_desktop_utility {
            return false;
        }

        let fg_has_audio = active_audio_pids.contains(&fg_pid)
            || (!fg_exe.is_empty()
                && active_audio_pids
                    .iter()
                    .any(|&apid| process_basename(apid).as_deref() == Some(fg_exe.as_str())));

        let taskbar_visible_on_mon =
            w.left > m.left || w.top > m.top || w.right < m.right || w.bottom < m.bottom;

        if taskbar_visible_on_mon {
            // Covering the taskbar too -> game or fullscreen browser/media player
            return true;
        }

        // Auto-hide taskbar (`rcWork == rcMonitor`): only treat borderless or audio-playing
        // fullscreen windows as games/videos, not ordinary maximized desktop apps.
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        let has_thick_frame = (style & WS_THICKFRAME.0) != 0;
        !has_thick_frame || fg_has_audio
    }
}
