use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_SET_VALUE, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegSetValueExW,
};
use windows::core::w;

const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub wallpaper_path: Option<String>,
    pub recent_wallpapers: Vec<String>,
    pub wallpaper_paused: bool,
    pub wallpaper_muted: bool,
    pub wallpaper_volume: f32,
    pub auto_mute_other_audio: bool,
    pub auto_pause_fullscreen: bool,
    pub auto_pause_battery: bool,
    pub start_with_windows: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            wallpaper_path: None,
            recent_wallpapers: Vec::new(),
            wallpaper_paused: false,
            wallpaper_muted: false,
            wallpaper_volume: 0.35,
            auto_mute_other_audio: true,
            auto_pause_fullscreen: true,
            auto_pause_battery: true,
            start_with_windows: true,
        }
    }
}

pub fn frozen_frame_path() -> PathBuf {
    config_dir().join("frozen_wallpaper.jpg")
}

pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("GlassDesk")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<Config>(&raw) {
                return cfg;
            }
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = config_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("create config dir: {e}"))?;
        let data = serde_json::to_string_pretty(self).map_err(|e| format!("serialize config: {e}"))?;
        fs::write(config_path(), data).map_err(|e| format!("write config: {e}"))?;
        Ok(())
    }

    pub fn record_wallpaper(&mut self, path: &str) {
        self.wallpaper_path = Some(path.to_string());
        self.recent_wallpapers
            .retain(|p| !p.eq_ignore_ascii_case(path));
        self.recent_wallpapers.insert(0, path.to_string());
        self.recent_wallpapers.truncate(6);
    }
}

/// Registers an instant user-logon Scheduled Task (`ONLOGON`) so Windows 11 doesn't apply the
/// 5–15s `Run` registry startup delay on boot, while also supporting laptops on battery.
/// Falls back to `HKCU\...\Run` if `schtasks` fails.
pub fn apply_autostart_for_exe(exe: &Path, enabled: bool) -> Result<(), String> {
    if enabled {
        if register_logon_task(exe).is_ok() {
            let _ = set_run_registry(exe, false);
            return Ok(());
        }
        set_run_registry(exe, true)
    } else {
        let _ = std::process::Command::new("schtasks")
            .args(["/Delete", "/TN", "GlassDesk", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        set_run_registry(exe, false)
    }
}

fn register_logon_task(exe: &Path) -> Result<(), String> {
    let exe_escaped = xml_escape(&exe.to_string_lossy());
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe_escaped}</Command>
      <Arguments>--background</Arguments>
    </Exec>
  </Actions>
</Task>"#
    );

    let xml_path = std::env::temp_dir().join("glassdesk_task.xml");
    let mut utf16_bytes = vec![0xFFu8, 0xFEu8]; // UTF-16LE BOM for schtasks /XML
    for u in xml.encode_utf16() {
        utf16_bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&xml_path, utf16_bytes).map_err(|e| format!("write task xml: {e}"))?;

    let out = std::process::Command::new("schtasks")
        .args(["/Create", "/TN", "GlassDesk", "/XML"])
        .arg(&xml_path)
        .arg("/F")
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = fs::remove_file(&xml_path);

    match out {
        Ok(res) if res.status.success() => Ok(()),
        Ok(res) => Err(String::from_utf8_lossy(&res.stderr).to_string()),
        Err(e) => Err(format!("schtasks: {e}")),
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn set_run_registry(exe: &Path, enabled: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = Default::default();
        let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey,
            Some(0),
            KEY_WRITE | KEY_SET_VALUE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("RegOpenKeyExW failed: {e}"))?;

        let value_name = w!("GlassDesk");
        let res = if enabled {
            let quoted = format!("\"{}\" --background", exe.display());
            let wide: Vec<u16> = quoted.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(hkey, value_name, Some(0), REG_SZ, Some(bytes))
        } else {
            let _ = RegDeleteValueW(hkey, value_name);
            windows::Win32::Foundation::ERROR_SUCCESS
        };

        let _ = RegCloseKey(hkey);
        if res.is_err() {
            return Err(format!("registry update failed: {:?}", res));
        }
        Ok(())
    }
}

pub fn apply_autostart(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    apply_autostart_for_exe(&exe, enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_preserves_fields() {
        let mut cfg = Config::default();
        cfg.record_wallpaper("C:\\Videos\\loop.mp4");
        cfg.record_wallpaper("C:\\Videos\\ocean.mp4");
        cfg.wallpaper_muted = false;
        cfg.wallpaper_volume = 0.7;
        cfg.auto_pause_fullscreen = true;
        cfg.start_with_windows = true;
        let json = serde_json::to_string(&cfg).expect("serialize");
        let parsed: Config = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed.wallpaper_path.as_deref(), Some("C:\\Videos\\ocean.mp4"));
        assert_eq!(parsed.recent_wallpapers.len(), 2);
        assert!(!parsed.wallpaper_muted);
        assert!((parsed.wallpaper_volume - 0.7).abs() < 1e-6);
        assert!(parsed.start_with_windows);
    }
}
