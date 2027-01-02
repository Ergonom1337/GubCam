//! Stage 5 Windows host support for Mode 3 (`scrcpy`):
//! - Key/modifier mapping (`winit` / `egui` -> Android `KEYCODE_*` / `META_*`).
//! - Symmetric virtual second-finger calculation for `Ctrl + drag` pinch-to-zoom.
//! - Clean Feed letterbox inverse mapping so clicks hit exact Android pixels.
//! - Win32 clipboard read/write (`CF_UNICODETEXT`) via `windows-rs`.
//! - `AdbScrcpySession` launcher (`adb push gubcam-agent.jar` + `app_process` + `adb forward`).
//! - ADB Drag-and-Drop executor (`adb install -r` for `.apk`, `adb push` + MediaScanner for files).
//! - Built-in `spawn_scrcpy_loopback_sender` for portable QA without a physical phone.

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytes::Bytes;
use core_proto::{
    contains_idr_nal, extract_sps_pps, read_frame, write_frame, AuthMode, ChannelId, ClientAuth,
    ClientHello, ClipboardOrigin, ClipboardSet, ColorSpace, Frame, FrameFlags, HandshakeStatus,
    OperatingMode, ServerAuthAck, ServerHello, SystemControlEvent, TextInjectEvent, TouchAction,
    TouchPointerEvent, TransportKind, VideoCodec, VideoConfigPayload, VideoFeedbackPayload,
    VideoFramePayload, MSG_CLIENT_AUTH, MSG_CLIENT_HELLO, MSG_CLIPBOARD_SET, MSG_KEY_CODE,
    MSG_SCROLL, MSG_SYSTEM_CONTROL, MSG_TEXT_INJECT, MSG_TOUCH_POINTER, MSG_VIDEO_CONFIG,
    MSG_VIDEO_FEEDBACK, MSG_VIDEO_FRAME, POINTER_ID_VIRTUAL_FINGER, PROTOCOL_VERSION,
    VIDEO_FRAME_FLAG_IDR,
};
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, SpsPpsStrategy,
    UsageType, VuiConfig,
};
use openh264::formats::YUVBuffer;
use openh264::OpenH264API;
use tokio::net::TcpStream;
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

use crate::net::{resolve_adb_path, AppEvent};

pub const DEFAULT_SCRCPY_FORWARD_PORT: u16 = 51742;
#[allow(dead_code)]
pub const ANDROID_KEYCODE_HOME: u32 = 3;
#[allow(dead_code)]
pub const ANDROID_KEYCODE_BACK: u32 = 4;
pub const ANDROID_KEYCODE_DPAD_UP: u32 = 19;
pub const ANDROID_KEYCODE_DPAD_DOWN: u32 = 20;
pub const ANDROID_KEYCODE_DPAD_LEFT: u32 = 21;
pub const ANDROID_KEYCODE_DPAD_RIGHT: u32 = 22;
pub const ANDROID_KEYCODE_VOLUME_UP: u32 = 24;
pub const ANDROID_KEYCODE_VOLUME_DOWN: u32 = 25;
#[allow(dead_code)]
pub const ANDROID_KEYCODE_POWER: u32 = 26;
pub const ANDROID_KEYCODE_TAB: u32 = 61;
pub const ANDROID_KEYCODE_SPACE: u32 = 62;
pub const ANDROID_KEYCODE_ENTER: u32 = 66;
pub const ANDROID_KEYCODE_DEL: u32 = 67;
pub const ANDROID_KEYCODE_ESCAPE: u32 = 111;
pub const ANDROID_KEYCODE_FORWARD_DEL: u32 = 112;
pub const ANDROID_KEYCODE_MOVE_HOME: u32 = 122;
pub const ANDROID_KEYCODE_MOVE_END: u32 = 123;
pub const ANDROID_KEYCODE_PAGE_UP: u32 = 92;
pub const ANDROID_KEYCODE_PAGE_DOWN: u32 = 93;
#[allow(dead_code)]
pub const ANDROID_KEYCODE_APP_SWITCH: u32 = 187;

pub const ANDROID_META_SHIFT_ON: u32 = 0x01;
pub const ANDROID_META_ALT_ON: u32 = 0x02;
pub const ANDROID_META_CTRL_ON: u32 = 0x1000;

/// Maps a `winit` `PhysicalKey` to an Android `KEYCODE_*`.
pub fn winit_key_to_android_keycode(key: &PhysicalKey) -> Option<u32> {
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    Some(match code {
        KeyCode::Enter | KeyCode::NumpadEnter => ANDROID_KEYCODE_ENTER,
        KeyCode::Backspace => ANDROID_KEYCODE_DEL,
        KeyCode::Delete => ANDROID_KEYCODE_FORWARD_DEL,
        KeyCode::Tab => ANDROID_KEYCODE_TAB,
        KeyCode::Escape => ANDROID_KEYCODE_ESCAPE,
        KeyCode::Space => ANDROID_KEYCODE_SPACE,
        KeyCode::ArrowUp => ANDROID_KEYCODE_DPAD_UP,
        KeyCode::ArrowDown => ANDROID_KEYCODE_DPAD_DOWN,
        KeyCode::ArrowLeft => ANDROID_KEYCODE_DPAD_LEFT,
        KeyCode::ArrowRight => ANDROID_KEYCODE_DPAD_RIGHT,
        KeyCode::Home => ANDROID_KEYCODE_MOVE_HOME,
        KeyCode::End => ANDROID_KEYCODE_MOVE_END,
        KeyCode::PageUp => ANDROID_KEYCODE_PAGE_UP,
        KeyCode::PageDown => ANDROID_KEYCODE_PAGE_DOWN,
        KeyCode::AudioVolumeUp => ANDROID_KEYCODE_VOLUME_UP,
        KeyCode::AudioVolumeDown => ANDROID_KEYCODE_VOLUME_DOWN,
        KeyCode::KeyA => 29,
        KeyCode::KeyB => 30,
        KeyCode::KeyC => 31,
        KeyCode::KeyD => 32,
        KeyCode::KeyE => 33,
        KeyCode::KeyF => 34,
        KeyCode::KeyG => 35,
        KeyCode::KeyH => 36,
        KeyCode::KeyI => 37,
        KeyCode::KeyJ => 38,
        KeyCode::KeyK => 39,
        KeyCode::KeyL => 40,
        KeyCode::KeyM => 41,
        KeyCode::KeyN => 42,
        KeyCode::KeyO => 43,
        KeyCode::KeyP => 44,
        KeyCode::KeyQ => 45,
        KeyCode::KeyR => 46,
        KeyCode::KeyS => 47,
        KeyCode::KeyT => 48,
        KeyCode::KeyU => 49,
        KeyCode::KeyV => 50,
        KeyCode::KeyW => 51,
        KeyCode::KeyX => 52,
        KeyCode::KeyY => 53,
        KeyCode::KeyZ => 54,
        KeyCode::Digit0 => 7,
        KeyCode::Digit1 => 8,
        KeyCode::Digit2 => 9,
        KeyCode::Digit3 => 10,
        KeyCode::Digit4 => 11,
        KeyCode::Digit5 => 12,
        KeyCode::Digit6 => 13,
        KeyCode::Digit7 => 14,
        KeyCode::Digit8 => 15,
        KeyCode::Digit9 => 16,
        KeyCode::Minus => 69,
        KeyCode::Equal => 70,
        KeyCode::BracketLeft => 71,
        KeyCode::BracketRight => 72,
        KeyCode::Backslash => 73,
        KeyCode::Semicolon => 74,
        KeyCode::Quote => 75,
        KeyCode::Backquote => 68,
        KeyCode::Comma => 55,
        KeyCode::Period => 56,
        KeyCode::Slash => 76,
        KeyCode::Insert => 124,
        KeyCode::CapsLock => 115,
        KeyCode::ControlLeft => 113,
        KeyCode::ControlRight => 114,
        KeyCode::ShiftLeft => 59,
        KeyCode::ShiftRight => 60,
        KeyCode::AltLeft => 57,
        KeyCode::AltRight => 58,
        KeyCode::SuperLeft => 117,
        KeyCode::SuperRight => 118,
        KeyCode::F1 => 131,
        KeyCode::F2 => 132,
        KeyCode::F3 => 133,
        KeyCode::F4 => 134,
        KeyCode::F5 => 135,
        KeyCode::F6 => 136,
        KeyCode::F7 => 137,
        KeyCode::F8 => 138,
        KeyCode::F9 => 139,
        KeyCode::F10 => 140,
        KeyCode::F11 => 141,
        KeyCode::F12 => 142,
        _ => return None,
    })
}

/// Maps an `egui::Key` to an Android `KEYCODE_*`.
pub fn egui_key_to_android_keycode(key: egui::Key) -> Option<u32> {
    Some(match key {
        egui::Key::Enter => ANDROID_KEYCODE_ENTER,
        egui::Key::Backspace => ANDROID_KEYCODE_DEL,
        egui::Key::Delete => ANDROID_KEYCODE_FORWARD_DEL,
        egui::Key::Tab => ANDROID_KEYCODE_TAB,
        egui::Key::Escape => ANDROID_KEYCODE_ESCAPE,
        egui::Key::Space => ANDROID_KEYCODE_SPACE,
        egui::Key::ArrowUp => ANDROID_KEYCODE_DPAD_UP,
        egui::Key::ArrowDown => ANDROID_KEYCODE_DPAD_DOWN,
        egui::Key::ArrowLeft => ANDROID_KEYCODE_DPAD_LEFT,
        egui::Key::ArrowRight => ANDROID_KEYCODE_DPAD_RIGHT,
        egui::Key::Home => ANDROID_KEYCODE_MOVE_HOME,
        egui::Key::End => ANDROID_KEYCODE_MOVE_END,
        egui::Key::PageUp => ANDROID_KEYCODE_PAGE_UP,
        egui::Key::PageDown => ANDROID_KEYCODE_PAGE_DOWN,
        egui::Key::A => 29,
        egui::Key::B => 30,
        egui::Key::C => 31,
        egui::Key::D => 32,
        egui::Key::E => 33,
        egui::Key::F => 34,
        egui::Key::G => 35,
        egui::Key::H => 36,
        egui::Key::I => 37,
        egui::Key::J => 38,
        egui::Key::K => 39,
        egui::Key::L => 40,
        egui::Key::M => 41,
        egui::Key::N => 42,
        egui::Key::O => 43,
        egui::Key::P => 44,
        egui::Key::Q => 45,
        egui::Key::R => 46,
        egui::Key::S => 47,
        egui::Key::T => 48,
        egui::Key::U => 49,
        egui::Key::V => 50,
        egui::Key::W => 51,
        egui::Key::X => 52,
        egui::Key::Y => 53,
        egui::Key::Z => 54,
        _ => return None,
    })
}

pub fn winit_modifiers_to_android_meta(mods: ModifiersState) -> u32 {
    let mut meta = 0u32;
    if mods.shift_key() {
        meta |= ANDROID_META_SHIFT_ON;
    }
    if mods.alt_key() {
        meta |= ANDROID_META_ALT_ON;
    }
    if mods.control_key() {
        meta |= ANDROID_META_CTRL_ON;
    }
    meta
}

/// Symmetric second virtual finger around `center` for `Ctrl + drag` pinch-to-zoom.
pub fn compute_virtual_finger(norm_x: f32, norm_y: f32, center: (f32, f32)) -> (f32, f32) {
    let vx = (2.0 * center.0 - norm_x).clamp(0.0, 1.0);
    let vy = (2.0 * center.1 - norm_y).clamp(0.0, 1.0);
    (vx, vy)
}

/// Inverse of `CLEAN_FEED_WGSL` letterbox transform: maps window pixel coords to
/// normalized video UV `[0.0, 1.0]`, returning `None` inside black letterbox bars.
pub fn window_pos_to_norm_uv(
    pos_x: f32,
    pos_y: f32,
    win_w: u32,
    win_h: u32,
    vid_w: u32,
    vid_h: u32,
) -> Option<(f32, f32)> {
    if win_w == 0 || win_h == 0 || vid_w == 0 || vid_h == 0 {
        return None;
    }
    let src_aspect = vid_w as f32 / vid_h as f32;
    let dst_aspect = win_w as f32 / win_h as f32;
    let (scale_x, scale_y) = if dst_aspect > src_aspect {
        (src_aspect / dst_aspect, 1.0_f32)
    } else {
        (1.0_f32, dst_aspect / src_aspect)
    };
    let uv_x = pos_x / win_w as f32;
    let uv_y = pos_y / win_h as f32;
    let cx = (uv_x - 0.5) / scale_x + 0.5;
    let cy = (uv_y - 0.5) / scale_y + 0.5;
    if (0.0..=1.0).contains(&cx) && (0.0..=1.0).contains(&cy) {
        Some((cx, cy))
    } else {
        None
    }
}

pub fn window_pos_to_norm_uv_clamped(
    pos_x: f32,
    pos_y: f32,
    win_w: u32,
    win_h: u32,
    vid_w: u32,
    vid_h: u32,
) -> Option<(f32, f32)> {
    if win_w == 0 || win_h == 0 || vid_w == 0 || vid_h == 0 {
        return None;
    }
    let src_aspect = vid_w as f32 / vid_h as f32;
    let dst_aspect = win_w as f32 / win_h as f32;
    let (scale_x, scale_y) = if dst_aspect > src_aspect {
        (src_aspect / dst_aspect, 1.0_f32)
    } else {
        (1.0_f32, dst_aspect / src_aspect)
    };
    let uv_x = pos_x / win_w as f32;
    let uv_y = pos_y / win_h as f32;
    let cx = (uv_x - 0.5) / scale_x + 0.5;
    let cy = (uv_y - 0.5) / scale_y + 0.5;
    Some((cx.clamp(0.0, 1.0), cy.clamp(0.0, 1.0)))
}

/// Read-only Win32 clipboard text reader (`CF_UNICODETEXT`).
pub fn read_clipboard_text() -> Option<String> {
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;

    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let handle = match GetClipboardData(CF_UNICODETEXT) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseClipboard();
                return None;
            }
        };
        let hmem = windows::Win32::Foundation::HGLOBAL(handle.0);
        let ptr = GlobalLock(hmem) as *const u16;
        let result = if ptr.is_null() {
            None
        } else {
            // Allow scanning up to MAX_CLIPBOARD_BYTES + 1 UTF-16 code units so full 256 KiB
            // ASCII payloads pass intact while oversized payloads still trigger the sender's
            // size check instead of silently truncating at 131,072 code units.
            let max_scan = core_proto::MAX_CLIPBOARD_BYTES + 1;
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < max_scan {
                len += 1;
            }
            let truncated = len == max_scan && *ptr.add(len) != 0;
            let slice = core::slice::from_raw_parts(ptr, len);
            let s = decode_clipboard_utf16_bounded(slice, truncated);
            let _ = GlobalUnlock(hmem);
            Some(s)
        };
        let _ = CloseClipboard();
        result
    }
}

pub(crate) fn decode_clipboard_utf16_bounded(units: &[u16], truncated_at_cap: bool) -> String {
    let mut end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    // Never leave a dangling UTF-16 high surrogate when truncated at the scan boundary.
    if truncated_at_cap && end == units.len() && end > 0 && (0xD800..=0xDBFF).contains(&units[end - 1])
    {
        end -= 1;
    }
    String::from_utf16_lossy(&units[..end])
}

/// Writes UTF-8 text into the Windows clipboard as `CF_UNICODETEXT`.
pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::GlobalFree;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_UNICODETEXT: u32 = 13;

    let wide: Vec<u16> = text.encode_utf16().chain(core::iter::once(0)).collect();
    let byte_len = wide.len() * 2;

    unsafe {
        OpenClipboard(None).map_err(|e| format!("OpenClipboard failed: {e}"))?;
        if let Err(e) = EmptyClipboard() {
            let _ = CloseClipboard();
            return Err(format!("EmptyClipboard failed: {e}"));
        }
        let hmem = match GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            Ok(h) => h,
            Err(e) => {
                let _ = CloseClipboard();
                return Err(format!("GlobalAlloc failed: {e}"));
            }
        };
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = GlobalFree(Some(hmem));
            let _ = CloseClipboard();
            return Err("GlobalLock returned null".to_string());
        }
        core::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);

        let handle = windows::Win32::Foundation::HANDLE(hmem.0);
        if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(handle)) {
            let _ = GlobalFree(Some(hmem));
            let _ = CloseClipboard();
            return Err(format!("SetClipboardData failed: {e}"));
        }
        let _ = CloseClipboard();
    }
    Ok(())
}

/// Resolves the built `gubcam-agent.jar` DEX path inside the workspace or next to the exe.
pub fn resolve_agent_jar_path() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join("gubcam-agent.jar");
            if beside.is_file() {
                return Some(beside);
            }
            let mut cur = dir;
            for _ in 0..5 {
                let candidate = cur
                    .join("android-scrcpy-agent")
                    .join("build")
                    .join("gubcam-agent.jar");
                if candidate.is_file() {
                    return Some(candidate);
                }
                if let Some(parent) = cur.parent() {
                    cur = parent;
                } else {
                    break;
                }
            }
        }
    }
    if let Ok(root) = std::env::var("GUBCAM_ROOT") {
        let candidate = PathBuf::from(root)
            .join("android-scrcpy-agent")
            .join("build")
            .join("gubcam-agent.jar");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Monotonic generation counter so a stale `AdbScrcpyGuard::drop` from an old session
/// never kills a newly started `gubcam-agent` or sends a trailing `active=false` broadcast.
static SCRCPY_SESSION_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Owns the spawned `adb shell app_process` agent and its `adb forward` tunnel.
pub struct AdbScrcpyGuard {
    adb_path: PathBuf,
    serial: String,
    local_port: u16,
    gen: u64,
    child: Option<Child>,
}

impl AdbScrcpyGuard {
    #[allow(dead_code)]
    pub fn serial(&self) -> &str {
        &self.serial
    }
}

impl Drop for AdbScrcpyGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        // Offload blocking adb subprocesses so Drop never stalls a Tokio worker thread.
        // Always remove our own `adb forward` port even if a newer session superseded us.
        let adb_path = self.adb_path.clone();
        let serial = self.serial.clone();
        let local_port = self.local_port;
        let gen = self.gen;
        let _ = std::thread::Builder::new()
            .name("gubcam-scrcpy-cleanup".to_string())
            .spawn(move || {
                let _ = Command::new(&adb_path)
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "-s",
                        &serial,
                        "forward",
                        "--remove",
                        &format!("tcp:{local_port}"),
                    ])
                    .output();
                if SCRCPY_SESSION_GEN.load(Ordering::Acquire) != gen {
                    return;
                }
                let _ = Command::new(&adb_path)
                    .creation_flags(CREATE_NO_WINDOW)
                    .args(["-s", &serial, "shell", "pkill -f '[c]om.gubcam.agent.Main'"])
                    .output();
                if SCRCPY_SESSION_GEN.load(Ordering::Acquire) != gen {
                    return;
                }
                let _ = Command::new(&adb_path)
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "-s",
                        &serial,
                        "shell",
                        "am",
                        "broadcast",
                        "-a",
                        "com.gubcam.app.USB_SCRCPY_STATE",
                        "-p",
                        "com.gubcam.app",
                        "--ez",
                        "active",
                        "false",
                    ])
                    .output();
            });
    }
}

/// Pushes `gubcam-agent.jar` to `/data/local/tmp/`, launches it via `app_process`,
/// forwards TCP, and connects.
pub async fn connect_scrcpy_adb(
    max_size: u16,
    fps: u16,
    audio: bool,
    use_hevc: bool,
) -> Result<(TcpStream, String, AdbScrcpyGuard), String> {
    let session_gen = SCRCPY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let adb_path = resolve_adb_path();
    let jar_path = resolve_agent_jar_path().ok_or_else(|| {
        "gubcam-agent.jar not found. Build it first with scripts/build_scrcpy_agent.ps1".to_string()
    })?;
    let adb_clone = adb_path.clone();

    let (serial, local_port, child, agent_ready) = tokio::task::spawn_blocking(move || -> Result<(String, u16, Child, Arc<AtomicBool>), String> {
        let dev_out = Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .arg("devices")
            .output()
            .map_err(|e| format!("adb devices failed: {e}"))?;
        let stdout = String::from_utf8_lossy(&dev_out.stdout);
        let serial = stdout
            .lines()
            .skip(1)
            .find_map(|line| {
                let mut parts = line.split_whitespace();
                let id = parts.next()?;
                let st = parts.next()?;
                if st == "device" {
                    Some(id.to_string())
                } else {
                    None
                }
            })
            .ok_or_else(|| "No authorized Android device found via adb devices".to_string())?;

        let push = Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-s",
                &serial,
                "push",
                &jar_path.to_string_lossy(),
                "/data/local/tmp/gubcam-agent.jar",
            ])
            .output()
            .map_err(|e| format!("adb push gubcam-agent.jar failed: {e}"))?;
        if !push.status.success() {
            return Err(format!(
                "adb push failed: {}",
                String::from_utf8_lossy(&push.stderr).trim()
            ));
        }

        // Use dynamic tcp:0 forwarding to avoid Hyper-V excluded port ranges.
        let fwd = Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-s",
                &serial,
                "forward",
                "tcp:0",
                "localabstract:gubcam_scrcpy",
            ])
            .output()
            .map_err(|e| format!("adb forward failed: {e}"))?;
        if !fwd.status.success() {
            return Err(format!(
                "adb forward failed: {}",
                String::from_utf8_lossy(&fwd.stderr).trim()
            ));
        }
        let local_port: u16 = String::from_utf8_lossy(&fwd.stdout)
            .trim()
            .parse()
            .unwrap_or(DEFAULT_SCRCPY_FORWARD_PORT);

        let _ = Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-s", &serial, "shell", "pkill -f '[c]om.gubcam.agent.Main'"])
            .output();

        let codec_flag = if use_hevc { " --codec=hevc" } else { "" };
        let cmd_str = format!(
            "CLASSPATH=/data/local/tmp/gubcam-agent.jar app_process / com.gubcam.agent.Main --max-size={max_size} --fps={fps} --audio={}{codec_flag} --socket=gubcam_scrcpy",
            u8::from(audio)
        );
        let mut child = match Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-s", &serial, "shell", &cmd_str])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                // Clean up forward rule if spawning app_process fails.
                let _ = Command::new(&adb_clone)
                    .creation_flags(CREATE_NO_WINDOW)
                    .args(["-s", &serial, "forward", "--remove", &format!("tcp:{local_port}")])
                    .output();
                return Err(format!("Failed to spawn app_process agent: {e}"));
            }
        };

        let agent_ready = Arc::new(AtomicBool::new(false));
        if let Some(stdout) = child.stdout.take() {
            let ready_flag = agent_ready.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if line.contains("Listening on localabstract:") {
                        ready_flag.store(true, Ordering::Release);
                    }
                    tracing::info!(target: "gubcam_agent", "{line}");
                }
            });
        }
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    tracing::warn!(target: "gubcam_agent", "{line}");
                }
            });
        }

        Ok((serial, local_port, child, agent_ready))
    })
    .await
    .map_err(|e| format!("ADB scrcpy task join error: {e}"))??;

    let mut guard = AdbScrcpyGuard {
        adb_path,
        serial: serial.clone(),
        local_port,
        gen: session_gen,
        child: Some(child),
    };

    // Wait until app_process finishes ART startup and binds localabstract:gubcam_scrcpy.
    let ready_deadline = Instant::now() + Duration::from_millis(4000);
    while !agent_ready.load(Ordering::Acquire) {
        if let Some(c) = guard.child.as_mut() {
            if let Ok(Some(status)) = c.try_wait() {
                return Err(format!("android-scrcpy-agent exited early: {status}"));
            }
        }
        if Instant::now() >= ready_deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let addr = SocketAddr::from(([127, 0, 0, 1], local_port));
    let mut last_err = String::new();
    for _ in 0..15 {
        match TcpStream::connect(addr).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                let mut probe = [0u8; 2];
                match tokio::time::timeout(Duration::from_millis(1200), stream.peek(&mut probe)).await {
                    Ok(Ok(n)) if n >= 1 => {
                        let adb_bcast = guard.adb_path.clone();
                        let ser_bcast = serial.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            if SCRCPY_SESSION_GEN.load(Ordering::Acquire) != session_gen {
                                return;
                            }
                            let _ = Command::new(&adb_bcast)
                                .creation_flags(CREATE_NO_WINDOW)
                                .args([
                                    "-s",
                                    &ser_bcast,
                                    "shell",
                                    "am",
                                    "broadcast",
                                    "-a",
                                    "com.gubcam.app.USB_SCRCPY_STATE",
                                    "-p",
                                    "com.gubcam.app",
                                    "--ez",
                                    "active",
                                    "true",
                                    "--ei",
                                    "screen_fps",
                                    &fps.to_string(),
                                ])
                                .output();
                        })
                        .await;
                        return Ok((stream, serial, guard));
                    }
                    Ok(Ok(0)) => {
                        last_err = "adb forward closed immediately (EOF before ClientHello)".to_string();
                    }
                    Ok(Ok(n)) => {
                        last_err = format!("incomplete probe ({n} byte)");
                    }
                    Ok(Err(e)) => {
                        last_err = format!("peek error: {e}");
                    }
                    Err(_) => {
                        last_err = "timed out waiting for agent ClientHello".to_string();
                    }
                }
                drop(stream);
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Err(format!(
        "Timed out connecting to android-scrcpy-agent on {addr}: {last_err}"
    ))
}

/// Shared state rendered into the built-in portrait `540x960` Scrcpy loopback phone frames.
#[derive(Default)]
struct LoopbackPhoneState {
    touch_primary: Option<(f32, f32)>,
    touch_virtual: Option<(f32, f32)>,
    screen_off: bool,
    stay_awake: bool,
    events_received: u64,
    last_label: String,
    keyframe_requested: bool,
}

fn generate_phone_pattern_i420(
    width: usize,
    height: usize,
    frame_idx: u64,
    st: &LoopbackPhoneState,
) -> YUVBuffer {
    let y_size = width * height;
    let uv_w = width / 2;
    let uv_h = height / 2;
    let mut data = vec![0u8; y_size + uv_w * uv_h * 2];
    let (y_plane, uv_rest) = data.split_at_mut(y_size);
    let (u_plane, v_plane) = uv_rest.split_at_mut(uv_w * uv_h);

    if st.screen_off {
        // Dim dark screen when Turn Screen Off is active while mirroring keeps streaming.
        y_plane.fill(24);
        u_plane.fill(130);
        v_plane.fill(128);
        let box_h = 40;
        let cy0 = height / 2 - box_h / 2;
        for y in cy0..cy0 + box_h {
            for x in width / 4..(width * 3 / 4) {
                y_plane[y * width + x] = 96;
            }
        }
    } else {
        let sweep_y = ((frame_idx as usize * 6) % height) as isize;
        for y in 0..height {
            let is_status = y < 44;
            let is_nav = y >= height - 64;
            let is_sweep = (y as isize - sweep_y).abs() < 6;
            let band = (y / 140) % 4;
            for x in 0..width {
                let (luma, cb, cr) = if is_status {
                    (40u8, 144u8, 124u8)
                } else if is_nav {
                    (36u8, 136u8, 128u8)
                } else if is_sweep {
                    (220u8, 128u8, 128u8)
                } else if (28..width - 28).contains(&x) && (90..210).contains(&y) {
                    // Top M3 Expressive hero card
                    (66, 168, 114)
                } else if (28..width - 28).contains(&x) && (240..360).contains(&y) {
                    (58, 138, 152)
                } else if (28..width - 28).contains(&x) && (390..510).contains(&y) {
                    (62, 118, 142)
                } else {
                    match band {
                        0 => (48, 134, 126),
                        1 => (44, 138, 124),
                        2 => (40, 134, 128),
                        _ => (36, 132, 128),
                    }
                };
                y_plane[y * width + x] = luma;
                if y.is_multiple_of(2) && x.is_multiple_of(2) {
                    let uv_idx = (y / 2) * uv_w + (x / 2);
                    u_plane[uv_idx] = cb;
                    v_plane[uv_idx] = cr;
                }
            }
        }

        // Draw primary touch marker (cyan) and virtual pinch marker (coral).
        let draw_dot = |y_plane: &mut [u8],
                        u_plane: &mut [u8],
                        v_plane: &mut [u8],
                        pt: (f32, f32),
                        col: (u8, u8, u8)| {
            let cx = (pt.0.clamp(0.0, 1.0) * (width - 1) as f32) as isize;
            let cy = (pt.1.clamp(0.0, 1.0) * (height - 1) as f32) as isize;
            let r = 18isize;
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx * dx + dy * dy <= r * r {
                        let px = cx + dx;
                        let py = cy + dy;
                        if px >= 0 && px < width as isize && py >= 0 && py < height as isize {
                            let ux = px as usize;
                            let uy = py as usize;
                            y_plane[uy * width + ux] = col.0;
                            let uv_idx = (uy / 2) * uv_w + (ux / 2);
                            u_plane[uv_idx] = col.1;
                            v_plane[uv_idx] = col.2;
                        }
                    }
                }
            }
        };
        if let Some(p) = st.touch_primary {
            draw_dot(y_plane, u_plane, v_plane, p, (210, 165, 65));
        }
        if let Some(vp) = st.touch_virtual {
            draw_dot(y_plane, u_plane, v_plane, vp, (185, 110, 200));
        }
    }

    YUVBuffer::from_vec(data, width, height)
}

/// Built-in Mode 3 (`scrcpy`) loopback sender emulating a portrait Android phone (`540x960@30`)
/// receiving live touch, pinch, scroll, key, Cyrillic text, system control & clipboard packets.
pub fn spawn_scrcpy_loopback_sender(
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    proxy: EventLoopProxy<AppEvent>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("gubcam-scrcpy-loopback".to_string())
        .spawn(move || {
            let mut stream = None;
            for _ in 0..20 {
                if stop.load(Ordering::Relaxed) {
                    let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                    return;
                }
                match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
                    Ok(s) => {
                        stream = Some(s);
                        break;
                    }
                    Err(_) => thread::sleep(Duration::from_millis(100)),
                }
            }
            let Some(mut sock) = stream else {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            };
            let _ = sock.set_nodelay(true);

            // Handshake as ScreenMirror loopback phone
            let hello = ClientHello {
                proto_ver: u16::from(PROTOCOL_VERSION),
                device_uuid: "00000000-0000-0000-0000-000000000501".into(),
                device_name: "Scrcpy Loopback Phone".into(),
                transport_kind: TransportKind::LoopbackTest,
                client_eph_x25519_pk: [0x55; 32],
                nonce_c: [0x33; 16],
            };
            let Ok(h_frame) = Frame::from_postcard(
                ChannelId::Handshake,
                FrameFlags::NONE,
                MSG_CLIENT_HELLO,
                0,
                1,
                &hello,
            ) else {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            };
            if write_frame(&mut sock, &h_frame).is_err() {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            }
            let Ok(sh_f) = read_frame(&mut sock) else {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            };
            if sh_f.decode_postcard::<ServerHello>().is_err() {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            }
            let auth = ClientAuth {
                auth_proof: vec![],
                initial_mode: OperatingMode::ScreenMirror as u8,
                capabilities_summary: "screen,input,clipboard,loopback".into(),
            };
            let Ok(a_frame) = Frame::from_postcard(
                ChannelId::Handshake,
                FrameFlags::NONE,
                MSG_CLIENT_AUTH,
                0,
                2,
                &auth,
            ) else {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            };
            if write_frame(&mut sock, &a_frame).is_err() {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            }
            let Ok(ack_f) = read_frame(&mut sock) else {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            };
            if !matches!(
                ack_f.decode_postcard::<ServerAuthAck>(),
                Ok(ServerAuthAck {
                    status: HandshakeStatus::Ok,
                    ..
                })
            ) {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            }

            let state = Arc::new(std::sync::Mutex::new(LoopbackPhoneState::default()));
            let rx_state = Arc::clone(&state);
            let rx_stop = Arc::clone(&stop);
            if let Ok(mut rx_sock) = sock.try_clone() {
                let _ = rx_sock.set_read_timeout(Some(Duration::from_millis(100)));
                let _ = thread::Builder::new()
                    .name("gubcam-scrcpy-lb-rx".to_string())
                    .spawn(move || {
                        while !rx_stop.load(Ordering::Relaxed) {
                            match read_frame(&mut rx_sock) {
                                Ok(frame) => {
                                    let Ok(mut st) = rx_state.lock() else { break };
                                    match (frame.header.channel, frame.header.msg_type) {
                                        (ChannelId::Video, MSG_VIDEO_FEEDBACK) => {
                                            if matches!(
                                                frame.decode_postcard::<VideoFeedbackPayload>(),
                                                Ok(VideoFeedbackPayload::RequestKeyframe { .. })
                                            ) {
                                                st.keyframe_requested = true;
                                            }
                                        }
                                        (ChannelId::ScrcpyInput, MSG_TOUCH_POINTER) => {
                                            if let Ok(ev) = TouchPointerEvent::decode(&frame.payload) {
                                                st.events_received += 1;
                                                let target = if ev.pointer_id == POINTER_ID_VIRTUAL_FINGER {
                                                    &mut st.touch_virtual
                                                } else {
                                                    &mut st.touch_primary
                                                };
                                                match ev.action {
                                                    TouchAction::Up | TouchAction::Cancel => {
                                                        *target = None;
                                                    }
                                                    _ => {
                                                        *target = Some((ev.norm_x, ev.norm_y));
                                                    }
                                                }
                                            }
                                        }
                                        (ChannelId::ScrcpyInput, MSG_SCROLL) => {
                                            st.events_received += 1;
                                            st.last_label = "Scroll".into();
                                        }
                                        (ChannelId::ScrcpyInput, MSG_KEY_CODE) => {
                                            st.events_received += 1;
                                            st.last_label = "KeyCode".into();
                                        }
                                        (ChannelId::ScrcpyInput, MSG_TEXT_INJECT) => {
                                            if let Ok(t) = TextInjectEvent::decode(&frame.payload) {
                                                st.events_received += 1;
                                                st.last_label = format!("Text: {}", t.text);
                                                tracing::info!(text = %t.text, "Scrcpy loopback received TextInject");
                                            }
                                        }
                                        (ChannelId::ScrcpyInput, MSG_SYSTEM_CONTROL) => {
                                            if let Ok(sys) = SystemControlEvent::decode(&frame.payload) {
                                                st.events_received += 1;
                                                match sys {
                                                    SystemControlEvent::SetScreenPowerMode { off } => {
                                                        st.screen_off = off;
                                                    }
                                                    SystemControlEvent::SetStayAwake { enabled } => {
                                                        st.stay_awake = enabled;
                                                    }
                                                    other => {
                                                        st.last_label = format!("{other:?}");
                                                    }
                                                }
                                                tracing::info!(?sys, "Scrcpy loopback received SystemControl");
                                            }
                                        }
                                        (ChannelId::ClipboardFile, MSG_CLIPBOARD_SET) => {
                                            if let Ok(clip) = ClipboardSet::decode(&frame.payload) {
                                                st.events_received += 1;
                                                tracing::info!(len = clip.text.len(), "Scrcpy loopback received ClipboardSet");
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                Err(core_proto::ProtoError::Io(ref e))
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) => {}
                                Err(_) => break,
                            }
                        }
                    });
            }

            let width = 540usize;
            let height = 960usize;
            let fps = 30.0f32;
            let enc_cfg = EncoderConfig::new()
                .bitrate(BitRate::from_bps(1_800_000))
                .max_frame_rate(FrameRate::from_hz(fps))
                .rate_control_mode(RateControlMode::Bitrate)
                .usage_type(UsageType::ScreenContentRealTime)
                .intra_frame_period(IntraFramePeriod::from_num_frames(60))
                .sps_pps_strategy(SpsPpsStrategy::ConstantId)
                .vui(VuiConfig::default());
            let Ok(mut encoder) = Encoder::with_api_config(OpenH264API::from_source(), enc_cfg)
            else {
                let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
                return;
            };

            let mut video_seq = 1u32;
            let mut csd_sent = false;
            let mut frame_idx = 0u64;
            let start = Instant::now();
            let frame_interval = Duration::from_nanos(33_333_333);

            while !stop.load(Ordering::Relaxed) {
                let snap = if let Ok(mut st) = state.lock() {
                    if st.keyframe_requested {
                        st.keyframe_requested = false;
                        encoder.force_intra_frame();
                    }
                    LoopbackPhoneState {
                        touch_primary: st.touch_primary,
                        touch_virtual: st.touch_virtual,
                        screen_off: st.screen_off,
                        stay_awake: st.stay_awake,
                        events_received: st.events_received,
                        last_label: st.last_label.clone(),
                        keyframe_requested: false,
                    }
                } else {
                    break;
                };

                let yuv = generate_phone_pattern_i420(width, height, frame_idx, &snap);
                if let Ok(bs) = encoder.encode(&yuv) {
                    let au = bs.to_vec();
                    if !csd_sent {
                        let csd = extract_sps_pps(&au);
                        if !csd.is_empty() {
                            let cfg = VideoConfigPayload {
                                codec: VideoCodec::H264,
                                color_space: ColorSpace::Bt709Limited,
                                width: width as u16,
                                height: height as u16,
                                fps_x100: 3000,
                                sensor_rot_deg: 0,
                                csd_bytes: Bytes::from(csd),
                            };
                            if let Ok(enc) = cfg.encode() {
                                if let Ok(f) = Frame::new(
                                    ChannelId::Video,
                                    FrameFlags(FrameFlags::CONFIG),
                                    MSG_VIDEO_CONFIG,
                                    0,
                                    video_seq,
                                    enc,
                                ) {
                                    video_seq = video_seq.wrapping_add(1);
                                    if write_frame(&mut sock, &f).is_err() {
                                        break;
                                    }
                                    csd_sent = true;
                                }
                            }
                        }
                    }

                    let is_idr = contains_idr_nal(&au);
                    let pts_us = start.elapsed().as_micros() as u64;
                    let vf = VideoFramePayload {
                        pts_us,
                        capture_mono_us: pts_us,
                        encode_duration_us: 1500,
                        rotation_deg: 0,
                        frame_flags: if is_idr { VIDEO_FRAME_FLAG_IDR } else { 0 },
                        annexb_au_bytes: Bytes::from(au),
                    };
                    if let Ok(f) = Frame::new(
                        ChannelId::Video,
                        if is_idr {
                            FrameFlags(FrameFlags::KEYFRAME)
                        } else {
                            FrameFlags::NONE
                        },
                        MSG_VIDEO_FRAME,
                        0,
                        video_seq,
                        vf.encode(),
                    ) {
                        video_seq = video_seq.wrapping_add(1);
                        if write_frame(&mut sock, &f).is_err() {
                            break;
                        }
                    }
                }

                frame_idx = frame_idx.wrapping_add(1);
                let target = start + frame_interval * (frame_idx as u32);
                let now = Instant::now();
                if target > now {
                    thread::sleep(target - now);
                }
            }

            let _ = proxy.send_event(AppEvent::ScrcpyLoopbackStopped);
        })
        .expect("Failed to spawn gubcam-scrcpy-loopback thread")
}

#[allow(dead_code)]
fn _unused_auth_mode_keep(_: AuthMode, _: ClipboardOrigin) {}

#[cfg(test)]
mod tests {
    use super::*;
    use core_proto::{clipboard_text_hash, POINTER_ID_MOUSE};

    #[test]
    fn pinch_virtual_finger_is_symmetric_and_clamped() {
        assert_eq!(
            compute_virtual_finger(0.7, 0.4, (0.5, 0.5)),
            (0.3, 0.6)
        );
        assert_eq!(
            compute_virtual_finger(0.95, 0.9, (0.2, 0.2)),
            (0.0, 0.0)
        );
    }

    #[test]
    fn clean_feed_letterbox_inverse_maps_video_and_rejects_bars() {
        // 1920x1080 window displaying 540x960 portrait video -> pillarboxed horizontally.
        assert_eq!(window_pos_to_norm_uv(10.0, 540.0, 1920, 1080, 540, 960), None);
        let center = window_pos_to_norm_uv(960.0, 540.0, 1920, 1080, 540, 960).unwrap();
        assert!((center.0 - 0.5).abs() < 0.001);
        assert!((center.1 - 0.5).abs() < 0.001);
    }

    #[test]
    fn clean_feed_letterbox_clamped_keeps_edge_coords_in_bars() {
        let left_bar =
            window_pos_to_norm_uv_clamped(10.0, 270.0, 1920, 1080, 540, 960).unwrap();
        assert_eq!(left_bar.0, 0.0);
        assert!((left_bar.1 - 0.25).abs() < 0.001);
        let right_bar =
            window_pos_to_norm_uv_clamped(1910.0, 810.0, 1920, 1080, 540, 960).unwrap();
        assert_eq!(right_bar.0, 1.0);
        assert!((right_bar.1 - 0.75).abs() < 0.001);
        assert_eq!(window_pos_to_norm_uv_clamped(10.0, 10.0, 0, 1080, 540, 960), None);
    }

    #[test]
    fn key_and_modifier_mapping_covers_core_keys() {
        assert_eq!(
            winit_key_to_android_keycode(&PhysicalKey::Code(KeyCode::Enter)),
            Some(ANDROID_KEYCODE_ENTER)
        );
        assert_eq!(
            winit_key_to_android_keycode(&PhysicalKey::Code(KeyCode::Backspace)),
            Some(ANDROID_KEYCODE_DEL)
        );
        assert_eq!(
            winit_key_to_android_keycode(&PhysicalKey::Code(KeyCode::KeyA)),
            Some(29)
        );
        assert_eq!(
            egui_key_to_android_keycode(egui::Key::Escape),
            Some(ANDROID_KEYCODE_ESCAPE)
        );
        assert_eq!(clipboard_text_hash("abc"), clipboard_text_hash("abc"));
        assert_ne!(clipboard_text_hash("abc"), clipboard_text_hash("def"));
    }

    #[test]
    fn touch_pointer_constants_match_protocol() {
        assert_eq!(POINTER_ID_MOUSE, -1);
        assert_eq!(POINTER_ID_VIRTUAL_FINGER, -2);
    }

    #[test]
    fn clipboard_utf16_reader_handles_256k_and_surrogate_boundaries() {
        let ascii_200k = vec![b'a' as u16; 200_000];
        let s200 = decode_clipboard_utf16_bounded(&ascii_200k, false);
        assert_eq!(s200.len(), 200_000);

        let ascii_256k = vec![b'z' as u16; core_proto::MAX_CLIPBOARD_BYTES];
        let s256 = decode_clipboard_utf16_bounded(&ascii_256k, false);
        assert_eq!(s256.len(), core_proto::MAX_CLIPBOARD_BYTES);

        // Emoji straddling old 131,072 boundary must decode cleanly with zero U+FFFD.
        let mut with_emoji = vec![b'x' as u16; 131_071];
        let emoji_u16: Vec<u16> = "🌍".encode_utf16().collect();
        with_emoji.extend_from_slice(&emoji_u16);
        let decoded = decode_clipboard_utf16_bounded(&with_emoji, false);
        assert!(decoded.ends_with('🌍'));
        assert!(!decoded.contains('\u{FFFD}'));

        // Dangling high surrogate at truncation cap must be dropped cleanly instead of U+FFFD.
        let mut truncated = vec![b'y' as u16; 16];
        truncated.push(emoji_u16[0]);
        let safe = decode_clipboard_utf16_bounded(&truncated, true);
        assert_eq!(safe.len(), 16);
        assert!(!safe.contains('\u{FFFD}'));
    }
}
