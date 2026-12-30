#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! GubCam Windows desktop host (Stages 2–8: Video, Audio/WO Mic, VCam, scrcpy, M3E RU/EN, Pro Tools).

mod app;
mod audio_wasapi;
mod decoder;
mod hotkeys;
mod lut;
mod m3e_ui;
mod multi_device;
mod net;
mod recorder;
mod renderer;
mod scrcpy_host;
mod settings;
mod telemetry;
mod tray;
mod vcam_host;

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use winit::event_loop::EventLoop;

use crate::app::{AppConfig, GubCamApp};
use crate::net::{AppEvent, DEFAULT_LISTEN_PORT};

const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;

struct CappedLogFile {
    file: std::fs::File,
    written: usize,
}

#[derive(Clone)]
struct FlushedFileWriter(Arc<Mutex<CappedLogFile>>);

impl Write for FlushedFileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if st.written >= MAX_LOG_BYTES {
            return Ok(buf.len());
        }
        let n = st.file.write(buf)?;
        st.written = st.written.saturating_add(n);
        let _ = st.file.flush();
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        st.file.flush()
    }
}

fn resolve_data_dir(portable: bool) -> PathBuf {
    if portable {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let data = dir.join("data");
                let _ = std::fs::create_dir_all(&data);
                return data;
            }
        }
        let fallback = PathBuf::from("data");
        let _ = std::fs::create_dir_all(&fallback);
        return fallback;
    }

    let dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("GubCam");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn has_portable_marker() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("portable.flag").is_file()))
        .unwrap_or(false)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let portable = args.iter().any(|a| a == "--portable") || has_portable_marker();
    let start_in_tray = args.iter().any(|a| a == "--tray" || a == "--minimized");
    let auto_loopback = args.iter().any(|a| a == "--auto-loopback");
    let auto_clean_feed = args.iter().any(|a| a == "--auto-clean-feed");
    let auto_audio_only = args.iter().any(|a| a == "--auto-audio-only");
    let auto_audio_loopback = args.iter().any(|a| a == "--auto-audio-loopback");
    let auto_vcam = args.iter().any(|a| a == "--auto-vcam");
    let auto_scrcpy = args.iter().any(|a| a == "--auto-scrcpy");
    let allow_multi = args.iter().any(|a| a == "--allow-multi");
    let port_arg: Option<u16> = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0);
    let log_file_path: Option<PathBuf> = args
        .iter()
        .position(|a| a == "--log-file")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    // Single-instance guard so two GubCam.exe windows never fight over port 51740 / hotkeys.
    let _single_instance_guard = if !allow_multi {
        use windows::core::w;
        use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
        };
        unsafe {
            let mutex = CreateMutexW(None, false, w!("Local\\GubCam_Host_SingleInstance_v1"));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                if let Ok(hwnd) = FindWindowW(None, w!("GubCam")) {
                    if !hwnd.0.is_null() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
                return;
            }
            mutex.ok()
        }
    } else {
        None
    };

    let data_dir = resolve_data_dir(portable);
    let custom_log = log_file_path.is_some();
    let active_log_path = log_file_path.unwrap_or_else(|| data_dir.join("gubcam.log"));
    if let Some(parent) = active_log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if !custom_log && active_log_path.exists() {
        let prev = data_dir.join("gubcam.prev.log");
        let _ = std::fs::remove_file(&prev);
        let _ = std::fs::rename(&active_log_path, &prev);
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&active_log_path)
    {
        Ok(file) => {
            let shared = Arc::new(Mutex::new(CappedLogFile { file, written: 0 }));
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_target(true)
                .with_ansi(false)
                .with_writer(move || FlushedFileWriter(shared.clone()))
                .init();
        }
        Err(_) => {
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_target(false)
                .init();
        }
    }

    let saved_settings = settings::AppSettings::load(&data_dir);
    let listen_port = if let Some(p) = port_arg {
        p
    } else if let Some(saved_p) = saved_settings.listen_port {
        if std::net::TcpListener::bind(("0.0.0.0", saved_p)).is_ok() {
            saved_p
        } else {
            tracing::warn!(
                saved_port = saved_p,
                "Saved TCP port unavailable; falling back to default port probe"
            );
            let mut chosen = DEFAULT_LISTEN_PORT;
            if std::net::TcpListener::bind(("0.0.0.0", DEFAULT_LISTEN_PORT)).is_err() {
                for candidate in [48740u16, 48741, 41740, 0] {
                    if let Ok(probe) = std::net::TcpListener::bind(("0.0.0.0", candidate)) {
                        if let Ok(addr) = probe.local_addr() {
                            chosen = addr.port();
                            tracing::warn!(
                                default_port = DEFAULT_LISTEN_PORT,
                                fallback_port = chosen,
                                "Default TCP port unavailable (e.g. Hyper-V excluded range); using fallback port"
                            );
                            break;
                        }
                    }
                }
            }
            chosen
        }
    } else {
        let mut chosen = DEFAULT_LISTEN_PORT;
        if std::net::TcpListener::bind(("0.0.0.0", DEFAULT_LISTEN_PORT)).is_err() {
            for candidate in [48740u16, 48741, 41740, 0] {
                if let Ok(probe) = std::net::TcpListener::bind(("0.0.0.0", candidate)) {
                    if let Ok(addr) = probe.local_addr() {
                        chosen = addr.port();
                        tracing::warn!(
                            default_port = DEFAULT_LISTEN_PORT,
                            fallback_port = chosen,
                            "Default TCP port unavailable (e.g. Hyper-V excluded range); using fallback port"
                        );
                        break;
                    }
                }
            }
        }
        chosen
    };

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        portable,
        auto_loopback,
        auto_clean_feed,
        auto_audio_only,
        auto_audio_loopback,
        auto_vcam,
        auto_scrcpy,
        data_dir = %data_dir.display(),
        log_file = %active_log_path.display(),
        listen_addr = %format!("0.0.0.0:{listen_port}"),
        proto = core_proto::protocol_banner(),
        audio_hz = core_audio::SAMPLE_RATE_HZ,
        "Starting GubCam Windows Host (Stage 6 Material 3 Expressive)"
    );

    let config = AppConfig {
        portable,
        start_in_tray,
        auto_loopback,
        auto_clean_feed,
        auto_audio_only,
        auto_audio_loopback,
        auto_vcam,
        auto_scrcpy,
        data_dir,
        log_file_path: active_log_path,
        listen_port,
    };

    let event_loop = EventLoop::<AppEvent>::with_user_event()
        .build()
        .expect("Failed to create winit EventLoop");
    let proxy = event_loop.create_proxy();

    let mut app = GubCamApp::new(config, proxy);
    if let Err(err) = event_loop.run_app(&mut app) {
        tracing::error!(error = %err, "winit event loop terminated with error");
        std::process::exit(1);
    }
}
