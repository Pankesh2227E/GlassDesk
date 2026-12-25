# GlassDesk

A lightweight, open-source live wallpaper engine for Windows 10 and Windows 11 written in **Rust**.

No Electron, no Chromium, and no background browser runtime—GlassDesk renders directly with **Direct3D 11**, **DirectComposition**, **Direct2D**, and **Windows Media Foundation** DXGI hardware video decoding.

## Features

- **Video & Animated Wallpapers**: Supports hardware-accelerated **MP4 / MOV / MKV**, streaming **GIF**, and **WebP** files.
- **Persistent Across Restarts**: Saves your active wallpaper and settings automatically in `%APPDATA%\GlassDesk\config.json` and launches cleanly at Windows sign-in.
- **Fast Sign-In Startup**: Registers an instant `ONLOGON` Windows Scheduled Task (with `HKCU\...\Run` fallback), skips creating heavy UI windows during `--background` startup, and attaches behind desktop icons with rapid early-boot polling (`45 ms` intervals until `Progman` is ready).
- **One-Click Wallpaper Switcher**: Opens from the **Start Menu**, **Desktop**, or **System Tray** with a 16:9 live preview thumbnail, recent wallpaper library strip, and built-in samples (`aurora_wave.gif` & `neon_pulse.webp`).
- **Laptop Friendly**: Automatically pauses playback when a fullscreen app or game is active, or when Windows **Battery Saver** turns on.
- **Clean Windows Installer**: Ships as a single self-contained `GlassDesk-Setup.exe` (~1.84 MB) with Start Menu & Desktop shortcuts, app icon, and standard **Windows Installed Apps** uninstall support.

## Install from Releases (Recommended)

1. Go to the [**Latest Release**](https://github.com/Pankesh2227E/GlassDesk/releases/latest) page.
2. Download **`GlassDesk-Setup.exe`** (or `GlassDesk-Portable.exe` if you prefer running it without installing).
3. Double-click **`GlassDesk-Setup.exe`**:
   - *(If Windows SmartScreen appears because the binary is community-built and unsigned, click **More info** -> **Run anyway**.)*
   - Optionally pick your `.mp4`, `.gif`, or `.webp` file right inside setup, or start with the included Aurora sample.
   - Click **Install GlassDesk**.

### Daily Usage & Shortcuts

- **Switch wallpapers**: Open **GlassDesk** from the **Start Menu**, **Desktop**, or **System Tray** icon and click any recent wallpaper tile or **Choose file...**.
- **Pause / Resume**: Right-click the tray icon -> **Pause Wallpaper**, or press **`Ctrl + Alt + P`**.
- **Mute / Unmute video audio**: Right-click the tray icon -> **Mute Video Audio**, or toggle **Sound / Muted** in the GlassDesk window.
- **Quit**: Right-click the tray icon -> **Quit GlassDesk**, or press **`Ctrl + Alt + Q`** (or `Ctrl + Shift + F12`).
- **Uninstall**: Open **Windows Settings -> Apps -> Installed apps -> GlassDesk -> Uninstall**, or run `GlassDesk-Setup.exe`.

## Measured Smoke-Test Baseline

Tested locally on Windows 11 (`1920×1080`, release build):

| Metric | Value |
| --- | --- |
| Cold background startup | `78 ms` |
| Active working set (`idle_mb`) | `~30.2 MB` |
| With control window open (`open_mb`) | `~55.2 MB` |
| Trimmed idle working set | `~0.08 MB` |
| Desktop icon z-order & Media Foundation DXGI probe | Verified (`attached_z_ok=true`, `mf_gpu_ok=true`) |

## Build from Source

### Prerequisites

- Windows 10 or Windows 11 (`x86_64`)
- [Rust toolchain](https://rustup.rs/) (`stable-x86_64-pc-windows-msvc` or `stable-x86_64-pc-windows-gnu` with MinGW-w64)

### Commands

```powershell
git clone https://github.com/Pankesh2227E/GlassDesk.git
cd GlassDesk

# Run unit tests
cargo test --locked --bin glassdesk

# Build release runtime + sample assets + GlassDesk-Setup.exe installer
.\build.cmd
```

This produces:
- `target\release\glassdesk.exe` — standalone wallpaper engine (~1.0 MB)
- `GlassDesk-Setup.exe` — bundled installer wizard (~1.8 MB)

### Automated Releases

Pushing a semantic version tag (for example `v1.0.0`) triggers [`.github/workflows/release.yml`](.github/workflows/release.yml) on `windows-latest` to compile tests, package `GlassDesk-Setup.exe` and `GlassDesk-Portable.exe`, and attach both directly to the GitHub Release.

## Project Structure

- `src/main.rs` — single-instance tray host, fast `--background` startup path, hotkeys, and event loop
- `src/wallpaper.rs` — DirectComposition renderer for DXGI Media Foundation video, GIF, and WebP
- `src/desktop.rs` — Windows 11 (`24H2+`/`26H2`) raised `Progman` & legacy `WorkerW` attachment, fullscreen/power checks
- `src/studio.rs` — lazy-loaded Acrylic wallpaper library window and settings UI
- `src/setup_wizard.rs` — bundled installer, shortcut creator, Scheduled Task registration, and uninstaller
- `src/config.rs` — `%APPDATA%\GlassDesk\config.json` persistence, recent wallpaper history, and `ONLOGON` startup task
- `src/glass.rs` & `src/apps.rs` — D3D11/D2D1/DirectWrite helpers and Shell thumbnail extractor
- `assets/` & `build.rs` — multi-resolution app icon, Windows DPI/UAC manifest, and version metadata

## License

Licensed under the [MIT License](LICENSE).
