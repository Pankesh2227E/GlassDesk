use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{Interface, PWSTR};

/// Monitors Windows WASAPI render sessions so wallpaper audio automatically pauses
/// when other apps (Chrome/YouTube, games, media players) produce sound, without pausing
/// for silent desktop apps like Notepad.
pub struct AudioMonitor {
    enumerator: Option<IMMDeviceEnumerator>,
    last_other_audio_at: Option<Instant>,
    holdoff: Duration,
}

pub struct AudioPollResult {
    pub other_app_playing: bool,
    pub active_pids: Vec<u32>,
}

impl AudioMonitor {
    pub fn new() -> Self {
        Self {
            enumerator: None,
            last_other_audio_at: None,
            holdoff: Duration::from_millis(1500),
        }
    }

    pub fn poll(&mut self, self_pid: u32) -> AudioPollResult {
        let now = Instant::now();
        let active_pids = self.scan_active_pids(self_pid);
        if !active_pids.is_empty() {
            self.last_other_audio_at = Some(now);
            return AudioPollResult {
                other_app_playing: true,
                active_pids,
            };
        }
        let still_held = self
            .last_other_audio_at
            .map(|t| now.duration_since(t) < self.holdoff)
            .unwrap_or(false);
        AudioPollResult {
            other_app_playing: still_held,
            active_pids,
        }
    }

    fn ensure_enumerator(&mut self) -> Option<&IMMDeviceEnumerator> {
        if self.enumerator.is_none() {
            self.enumerator =
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() };
        }
        self.enumerator.as_ref()
    }

    fn scan_active_pids(&mut self, self_pid: u32) -> Vec<u32> {
        let mut active_pids = Vec::new();
        let Some(enumr) = self.ensure_enumerator() else {
            return active_pids;
        };

        unsafe {
            let device = match enumr.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                Ok(d) => d,
                Err(_) => {
                    self.enumerator = None;
                    return active_pids;
                }
            };
            let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                return active_pids;
            };
            let Ok(sessions) = mgr.GetSessionEnumerator() else {
                return active_pids;
            };
            let count = sessions.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(ctrl) = sessions.GetSession(i) else {
                    continue;
                };
                let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if ctrl2.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let pid = ctrl2.GetProcessId().unwrap_or(0);
                if pid == 0 || pid == self_pid {
                    continue;
                }
                let Ok(state) = ctrl.GetState() else {
                    continue;
                };
                if state != AudioSessionStateActive {
                    continue;
                }
                let emitting_sound = ctrl
                    .cast::<IAudioMeterInformation>()
                    .ok()
                    .and_then(|m| m.GetPeakValue().ok())
                    .map(|peak| peak > 0.0005)
                    .unwrap_or(true);
                if emitting_sound {
                    active_pids.push(pid);
                }
            }
        }
        active_pids
    }
}

pub fn process_basename(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let path_str = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&path_str)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
    }
}
