# GlassDesk

A lightweight, open-source live wallpaper engine for Windows 10 and Windows 11 written in **Rust**.

No Electron, no Chromium, and no background browser runtime—GlassDesk renders directly with **Direct3D 11**, **DirectComposition**, **Direct2D**, **Windows Imaging Component (WIC)**, **WASAPI**, and **Windows Media Foundation** DXGI hardware video decoding.

## Features

- **Video, Animated & Static Wallpapers**: Supports hardware-accelerated **MP4 / MOV / MKV**, streaming **GIF**, **WebP**, and static **JPG / PNG / BMP** images.
- **Smart Auto-Pause for External Audio**: Uses Windows WASAPI per-session audio meters (`IAudioMeterInformation`) to pause wallpaper audio automatically whenever another app plays sound (such as YouTube in Chrome, Spotify, Roblox, or any game), while leaving wallpaper audio playing when silent apps like Notepad are open.
- **Fullscreen Game & Video Freeze-to-JPEG**: Detects fullscreen games (Direct3D/borderless/exclusive) and fullscreen browser video (e.g. YouTube fullscreen) while ignoring normal maximized desktop apps—saves the current frame to a JPEG (`frozen_wallpaper.jpg`), displays that frozen static frame behind desktop icons, and **unloads the video/GIF/WebP decoder from RAM** until you close or leave the game.
- **Low Memory Footprint**: Uses lazy Direct2D context & UI window teardown, single-buffer animated RGBA WebP decoding, downscaled preview thumbnails, real-time Media Engine mode, and post-load working-set trimming.
- **Persistent Across Restarts**: Saves your active wallpaper and settings in `%APPDATA%\GlassDesk\config.json` and restores automatically at Windows sign-in via an instant `ONLOGON` Windows Scheduled Task (`HKCU\...\Run` fallback).
- **One-Click Wallpaper Switcher**: Open **GlassDesk** from the **Start Menu**, **Desktop**, or **System Tray** icon to switch between recent wallpapers or built-in samples (`aurora_wave.gif`, `neon_pulse.webp`) without hunting in File Explorer.
- **Clean Windows Installer**: Single self-contained `GlassDesk-Setup.exe` (~1.8 MB) with app icon, Start Menu & Desktop shortcuts, and **Windows Settings → Installed apps** uninstall support.

## Install from Releases (Recommended)

1. Go to the [**Latest Release**](https://github.com/Pankesh2227E/GlassDesk/releases/latest) page.
2. Download **`GlassDesk-Setup.exe`** (or `GlassDesk-Portable.exe` if you prefer running it without installing).
3. Double-click **`GlassDesk-Setup.exe`**:
   - *(If Windows SmartScreen appears because the binary is community-built and unsigned, click **More info** → **Run anyway**.)*
   - Optionally pick your `.mp4`, `.gif`, `.webp`, `.jpg`, or `.png` file right inside setup, or start with the included Aurora sample.
   - Click **Install GlassDesk**.

### Daily Usage & Shortcuts

- **Switch wallpapers**: Open **GlassDesk** from the **Start Menu**, **Desktop**, or **System Tray** icon and click any recent wallpaper tile or **Choose file...**.
- **Pause / Resume**: Right-click the tray icon → **Pause Wallpaper**, or press **`Ctrl + Alt + P`**.
- **Audio controls**: Toggle manual **Mute / Sound on** or **Auto-pause audio for other apps** in the GlassDesk window or tray menu.
- **Quit**: Right-click the tray icon → **Quit GlassDesk**, or press **`Ctrl + Alt + Q`** (or `Ctrl + Shift + F12`).
- **Uninstall**: Open **Windows Settings → Apps → Installed apps → GlassDesk → Uninstall**, or run `GlassDesk-Setup.exe`.

## Measured Smoke-Test Baseline

Tested on Windows 11 (`1920×1080`, release build):

| Metric | Value |
| --- | --- |
| Cold background startup | `109 ms` |
| Active working set (`idle_mb`) | `~32.9 MB` |
| During fullscreen game freeze (`frozen_mb`) | `~1.0 MB` |
| With control window open (`open_mb`) | `~35.6 MB` |
| Trimmed idle working set | `~0.19 MB` |
| Desktop icon z-order, freeze-to-JPEG & Media Foundation DXGI probe | Verified (`attached_z_ok=true`, `freeze_ok=true`, `resume_ok=true`, `mf_gpu_ok=true`) |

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

Pushing a semantic version tag triggers [`.github/workflows/release.yml`](.github/workflows/release.yml) on `windows-latest` to run tests, package `GlassDesk-Setup.exe` and `GlassDesk-Portable.exe`, and attach both directly to the GitHub Release.

## Project Structure

- `src/main.rs` — single-instance tray host, fast `--background` startup path, hotkeys, and event loop
- `src/wallpaper.rs` — DirectComposition renderer for DXGI Media Foundation video, GIF, WebP, and frozen JPEG backdrops
- `src/audio_watch.rs` — WASAPI audio session & peak-meter monitor for smart audio auto-pause
- `src/desktop.rs` — Windows 11 (`24H2+`/`26H2`) raised `Progman` & legacy `WorkerW` attachment, fullscreen game/media detection
- `src/studio.rs` — lazy-loaded Acrylic wallpaper library window and settings UI
- `src/setup_wizard.rs` — bundled installer, shortcut creator, Scheduled Task registration, and uninstaller
- `src/config.rs` — `%APPDATA%\GlassDesk\config.json` persistence, recent wallpaper history, and `ONLOGON` startup task
- `src/glass.rs` & `src/apps.rs` — D3D11/D2D1/DirectWrite helpers, WIC JPEG capture/decode, working-set trim, and thumbnail extractor
- `assets/` & `build.rs` — multi-resolution app icon, Windows DPI/UAC manifest, and version metadata

## License

Licensed under the [MIT License](LICENSE).
