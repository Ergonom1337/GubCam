<p align="center">
  <img src="assets/gubcam-icon.svg" width="96" alt="GubCam Logo">
</p>

<h1 align="center">GubCam</h1>

<p align="center">
  Turn your Android phone into a low-latency webcam, microphone, and interactive second screen for Windows — over USB or Wi-Fi.
</p>

<p align="center">
  <img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%2F11%20%7C%20Android%2010%2B-4caf50?style=flat-square">
  <img alt="License" src="https://img.shields.io/badge/license-MIT-blue?style=flat-square">
</p>

<p align="center">
  <a href="README.md">Русский</a> · <strong>English</strong>
</p>

---

## Features

### Camera + Audio
- Phone camera streaming in **H.264** or **H.265 (HEVC)**, from **480p to 4K**, at **24 / 30 / 60 FPS** (depending on device support).
- Automatic and manual bitrate control, with synced codec selection between PC and phone.
- Lens switching (main, front, ultra-wide, telephoto), tap-to-focus on preview, zoom, torch, exposure, and white balance.
- Rotation `0° / 90° / 180° / 270°`, aspect ratio presets (`Auto / 16:9 / 4:3 / 1:1`), and X/Y mirroring.
- Color grading, `.cube` 3D LUT filters, **Freeze Frame**, and **Privacy Shield**.

### Audio Only
- Disables the video pipeline completely to save battery and system resources.
- Automatic codec selection: **PCM 48 kHz** over USB (lowest latency) and **Opus 10 ms** over Wi-Fi.
- Built-in noise suppression (RNNoise), Noise Gate / VAD, gain (`-20..+24 dB`), limiter, and self-monitoring.
- Automatic virtual audio cable detection (**VB-Cable**, **VAC**, **VoiceMeeter**, **Steam Streaming**) with fallback to standard output devices when none is installed.
- Audio settings are available both on the Audio tab and inside the Settings drawer while streaming camera or screen.

### Screen Mirror & Control
- Over USB, uses a lightweight agent (`gubcam-agent.jar`) with no root and no system confirmation dialogs.
- Over Wi-Fi, uses Android screen capture (`MediaProjection`) and an optional Accessibility service for remote input.
- Control your phone from PC with mouse (clicks, swipes, scroll, `Ctrl+drag` pinch-to-zoom) and keyboard (including Cyrillic layouts), `Back / Home / Recents` buttons, screen rotation, and a **Stay awake** toggle.
- Drag-and-drop file transfer to `Downloads` and `.apk` installation from PC.
- Routes Android 11+ system audio directly to PC speakers (separate toggle in audio settings).

### Virtual Camera & Capture Window
- **Windows 11 Virtual Camera** for Discord, Telegram, OBS, Zoom, Teams, and browsers (installed via installer checkbox or in one click straight from app settings).
- **Capture Window (Clean Feed)** — standalone frameless/clean window with no UI overlays; works on Windows 10 and 11 without Administrator privileges. In OBS Studio, select capture method `Windows 10/11 (WGC)`.

### More
- Zero-reencode `.mkv` recording (with separate recording codec choice) and `.png` screenshots to a folder of your choice.
- Toggleable on-screen telemetry strip (resolution, FPS, codec, bitrate, latency, battery, and phone temperature).
- Automatic system language (`Russian` / `English`) and theme detection.
- End-to-end Wi-Fi traffic encryption (**X25519 + HKDF-SHA256 + ChaCha20-Poly1305**).
- System tray support and portable mode (`portable.flag` or `--portable`).
- Built-in logs under **Settings → Logs & diagnostics** on both Windows and Android (copy and share without ADB).

---

## Download & Install

Prebuilt releases are available on the [**Releases**](../../releases) page:

| File | Description |
|---|---|
| `GubCam-*-Setup.exe` | Windows 10/11 (x64) installer with component selection and clean uninstaller |
| `GubCam-*-portable-win64.zip` | Portable Windows archive (automatically stores data in `.\data\` via `portable.flag`; `--portable` is also supported) |
| `GubCam-*-release.apk` | Signed release APK for Android 10+ |

### System Requirements
- **PC:** Windows 10 (1903+) or Windows 11 (x64). Built-in Windows Virtual Camera requires **Windows 11**.
- **Phone:** Android 10+ (Android 11+ for system audio capture in Screen mode).

### Connecting
- **Over Wi-Fi:** open GubCam on PC and Android on the same network — your PC appears automatically. You can also click **Connect** on PC and scan the QR code from the Android app (or enter `IP:port` manually).
- **Over USB:** enable *USB debugging* in Developer Options on your phone and plug in the cable.

### Virtual Microphone (optional)
To expose phone audio as a microphone in Discord, Telegram, or OBS, install **VB-Cable** (`https://vb-audio.com/Cable/`), **Virtual Audio Cable (VAC)**, or **VoiceMeeter** — GubCam picks it up automatically.

---

## Hotkeys (Windows)

| Shortcut | Scope | Action |
|---|---|---|
| `Ctrl+M` | In window | Mute / unmute microphone |
| `Ctrl+Alt+M` | Global | Mute / unmute microphone |
| `Ctrl+Alt+F` | Global | Freeze / Privacy Shield |
| `Ctrl+Alt+C` | Global | Open / close Capture Window |
| `Ctrl+Alt+R` | Global | Start / stop `.mkv` recording |
| `Ctrl+Alt+S` | Global | Take `.png` screenshot |
| `Ctrl+Alt+T` | Global | Toggle torch |
| `Ctrl+Alt+1 / 2 / 3` | Global | Mode: Camera / Audio / Screen |

---

## Repository Structure

- `crates/core-proto` — binary protocol and framing.
- `crates/core-audio` — audio DSP (PCM / Opus, RNNoise, Noise Gate, Gain, limiter).
- `crates/windows-vcam` — Windows 11 Virtual Camera COM DLL (`MFCreateVirtualCamera`).
- `crates/windows-app` — Windows desktop application.
- `crates/android-core` — shared Rust native library for Android (JNI/UniFFI).
- `android-app` — Android client (Kotlin + Jetpack Compose).
- `android-scrcpy-agent` — compact agent for USB ADB screen mirror and input injection.
- `installer` — NSIS 3 installer script.
- `scripts` — Virtual Camera registration and removal scripts.
- `assets` — icons and logo.
- `docs` — technical documentation: [ARCHITECTURE.md](docs/ARCHITECTURE.md), [PROTOCOL.md](docs/PROTOCOL.md).

---

## License

Released under the **MIT** License — see [LICENSE](LICENSE). Third-party licenses are listed in [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt).
