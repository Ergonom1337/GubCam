//! Multi-window winit 0.30 application hosting the frameless Material 3 Expressive Main Window
//! (with AccessKit), Stage 3 Audio Studio (48 kHz DSP + WASAPI), Stage 4 Virtual
//! Camera IPC host, Stage 5 Screen Mirror (scrcpy), Stage 6 QR Pairing & native System Tray,
//! and an independent zero-HUD Clean Feed SwapChain window.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use core_audio::DspConfig;
use core_proto::{
    clipboard_text_hash, AudioConfigPayload, CameraCapabilitiesReport, CameraControlCmd,
    ClipboardOrigin, ClipboardSet, ExposureMode, KeyAction, KeyCodeEvent, OperatingMode,
    ScrollEvent, SystemControlEvent, TextInjectEvent, TouchAction, TouchPointerEvent, VideoCodec,
    POINTER_ID_MOUSE, POINTER_ID_VIRTUAL_FINGER,
};
use egui::{
    Align2, CentralPanel, Color32, ComboBox, Context, CornerRadius, CursorIcon, FontId, Frame,
    Image, Key, KeyboardShortcut, Margin, Modifiers, Panel, Pos2, Rect, RichText, Role, Sense,
    Slider, Stroke, Vec2, ViewportId, WidgetInfo,
};
use egui_wgpu::{Renderer as EguiRenderer, RendererOptions, ScreenDescriptor};
use egui_winit::accesskit_winit::WindowEvent as AccessKitWindowEvent;
use egui_winit::State as EguiWinitState;
use tokio::sync::mpsc;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{ResizeDirection, Window, WindowId, WindowLevel};

use crate::audio_wasapi::{
    enumerate_render_endpoints, AudioEndpointInfo, EndpointKind, WasapiAudioOutput,
};
use crate::hotkeys::{GlobalHotkeys, HotkeyAction};
use crate::lut::{load_cube_file, scan_luts_dir, Lut3D, LutPreset};
use crate::m3e_ui::{
    apply_m3e_visuals, draw_bottom_dock, draw_debug_fog_overlay, draw_empty_state_card,
    draw_expressive_vu_meter, draw_focus_reticle, draw_frameless_titlebar, draw_m3e_switch,
    draw_qr_pairing_modal, draw_settings_drawer, draw_toast_pill, draw_vad_badge,
    draw_vcam_install_modal, strings, with_alpha, DebugOverlayActions, DebugOverlayInput,
    EmptyStateActions, FloatingToolbarActions, M3ColorScheme, M3EState, QrModalActions,
    SettingsDrawerActions, SettingsDrawerInput, Strings, TitlebarActions, VCamInstallModalActions,
};
use crate::multi_device::DeviceRegistry;
use crate::net::{
    spawn_audio_loopback_sender, spawn_loopback_sender, spawn_network_runtime, AppEvent,
    AtomicVuMeter, ConnectionState, LatestFrameSlot, NetCommand, SharedDspState, TrayCommand,
    VCamInstallOutcome, VCamOpKind,
};
use crate::renderer::{
    choose_preferred_alpha_mode, choose_preferred_surface_format,
    map_preview_uv_to_canonical_camera_uv, ColorGradeParams, VideoRenderer,
};
use crate::scrcpy_host::{
    compute_virtual_finger, egui_key_to_android_keycode, read_clipboard_text,
    spawn_scrcpy_loopback_sender, window_pos_to_norm_uv, window_pos_to_norm_uv_clamped,
    winit_key_to_android_keycode, winit_modifiers_to_android_meta, write_clipboard_text,
};
use crate::settings::AppSettings;
use crate::telemetry::{TelemetrySnapshot, ThermalGuard, ThrottleLevel};
use crate::tray::SystemTray;
use crate::vcam_host::VCamHostBridge;

const MUTE_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::CTRL, Key::M);
const DEV_DIAG_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(
    Modifiers::CTRL.plus(Modifiers::SHIFT).plus(Modifiers::ALT),
    Key::D,
);
const RESIZE_BORDER_LOGICAL_PX: f32 = 6.0;
const CONTROL_THROTTLE_MS: u64 = 25;

fn effective_grade_for_mode(mode: OperatingMode, mut g: ColorGradeParams) -> ColorGradeParams {
    if mode == OperatingMode::ScreenMirror {
        g.aspect_mode = 0;
        g.rotation_steps = 0;
        g.mirror_x = false;
        g.mirror_y = false;
    }
    g
}

fn is_non_printable_control_key(key: Key) -> bool {
    matches!(
        key,
        Key::Enter
            | Key::Backspace
            | Key::Delete
            | Key::Tab
            | Key::Escape
            | Key::Insert
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12
            | Key::Copy
            | Key::Cut
            | Key::Paste
    )
}

fn is_winit_control_key(key: &winit::keyboard::Key) -> bool {
    use winit::keyboard::NamedKey;
    matches!(
        key,
        winit::keyboard::Key::Named(
            NamedKey::Enter
                | NamedKey::Backspace
                | NamedKey::Delete
                | NamedKey::Tab
                | NamedKey::Escape
                | NamedKey::Insert
                | NamedKey::Home
                | NamedKey::End
                | NamedKey::PageUp
                | NamedKey::PageDown
                | NamedKey::ArrowUp
                | NamedKey::ArrowDown
                | NamedKey::ArrowLeft
                | NamedKey::ArrowRight
                | NamedKey::F1
                | NamedKey::F2
                | NamedKey::F3
                | NamedKey::F4
                | NamedKey::F5
                | NamedKey::F6
                | NamedKey::F7
                | NamedKey::F8
                | NamedKey::F9
                | NamedKey::F10
                | NamedKey::F11
                | NamedKey::F12
                | NamedKey::Copy
                | NamedKey::Cut
                | NamedKey::Paste
        )
    )
}

fn choose_present_mode(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
    _is_clean_feed: bool,
) -> wgpu::PresentMode {
    let caps = surface.get_capabilities(adapter);
    // Prefer VSync Fifo / AutoVsync on the Main Window (DirectComposition visual swapchain)
    // so presents pace cleanly to the display without Mailbox burst spins or high 3D GPU load.
    let preferred: &[wgpu::PresentMode] = &[
        wgpu::PresentMode::Fifo,
        wgpu::PresentMode::AutoVsync,
        wgpu::PresentMode::Mailbox,
        wgpu::PresentMode::AutoNoVsync,
    ];
    preferred
        .iter()
        .copied()
        .find(|m| caps.present_modes.contains(m))
        .unwrap_or(wgpu::PresentMode::AutoVsync)
}
#[cfg(target_os = "windows")]
fn refresh_frameless_window_frame(window: &Window) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_FRAME, RDW_INVALIDATE};
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(wh) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(h) = wh.as_raw() else {
        return;
    };
    let hwnd = HWND(h.hwnd.get() as *mut core::ffi::c_void);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_FRAME);
    }
}

#[cfg(not(target_os = "windows"))]
fn refresh_frameless_window_frame(_window: &Window) {}

#[cfg(target_os = "windows")]
struct HighResTimerGuard {
    active: bool,
}

#[cfg(target_os = "windows")]
impl HighResTimerGuard {
    fn new() -> Self {
        #[link(name = "winmm")]
        extern "system" {
            fn timeBeginPeriod(uPeriod: u32) -> u32;
        }
        let ok = unsafe { timeBeginPeriod(1) == 0 };
        Self { active: ok }
    }
}

#[cfg(target_os = "windows")]
impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        if self.active {
            #[link(name = "winmm")]
            extern "system" {
                fn timeEndPeriod(uPeriod: u32) -> u32;
            }
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
struct HighResTimerGuard;

#[cfg(not(target_os = "windows"))]
impl HighResTimerGuard {
    fn new() -> Self {
        Self
    }
}

const TOOLBAR_AUTOHIDE_MS: u64 = 3500;
const CAMERA_JITTER_CUSHION_USB_MS: f32 = 16.0;
const CAMERA_JITTER_CUSHION_WIFI_INIT_MS: f32 = 85.0;

/// Parsed CLI options for the GubCam Windows host.
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub portable: bool,
    pub start_in_tray: bool,
    pub auto_loopback: bool,
    pub auto_clean_feed: bool,
    pub auto_audio_only: bool,
    pub auto_audio_loopback: bool,
    pub auto_vcam: bool,
    pub auto_scrcpy: bool,
    pub data_dir: PathBuf,
    pub log_file_path: PathBuf,
    pub listen_port: u16,
}

struct MainWindowState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    egui_ctx: Context,
    egui_state: EguiWinitState,
    egui_renderer: EguiRenderer,
    preview_tex_id: egui::TextureId,
    registered_master_gen: u64,
    brand_logo_tex_id: Option<egui::TextureId>,
    minimized: bool,
}

struct CleanFeedState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    minimized: bool,
}

/// Top-level `winit 0.30` application state.
pub struct GubCamApp {
    config: AppConfig,
    proxy: EventLoopProxy<AppEvent>,
    frame_slot: LatestFrameSlot,
    audio_out: Arc<WasapiAudioOutput>,
    audio_meter: AtomicVuMeter,
    dsp_state: SharedDspState,
    net_tx: mpsc::Sender<NetCommand>,

    renderer: Option<VideoRenderer>,
    main_win: Option<MainWindowState>,
    clean_feed: Option<CleanFeedState>,
    tray: Option<SystemTray>,

    // Stage 6 Material 3 Expressive state & frameless window tracking
    m3e: M3EState,
    applied_scheme: M3ColorScheme,
    last_frame_time: Instant,
    last_moved_at: Instant,
    last_theme_poll: Instant,
    last_cf_aspect: (u32, u32),
    cf_focused: bool,
    egui_repaint_at: Option<Instant>,
    last_main_redraw: Instant,
    main_force_redraw: bool,
    pending_video_present: bool,
    pace_anchor_pts_us: Option<u64>,
    pace_anchor_wall: Instant,
    pace_cushion_ms: f32,
    next_video_present_at: Option<Instant>,
    _high_res_timer: HighResTimerGuard,
    last_activity_at: Instant,
    usb_hint_banner: Option<String>,
    host_supports_hevc: bool,
    main_window_hidden: bool,
    main_cursor_pos: Option<(f32, f32)>,
    last_resize_dir: Option<ResizeDirection>,
    last_preview_rect: Option<Rect>,

    // 1-second diagnostic performance telemetry (active stream only)
    diag_window_start: Instant,
    diag_camera_frames: u32,
    diag_render_presents: u32,
    diag_upload_count: u32,
    diag_vcam_dispatches: u32,
    diag_cf_presents: u32,
    diag_last_upload_at: Option<Instant>,
    diag_up_max_us: u32,
    diag_last_present_at: Option<Instant>,
    diag_pres_max_us: u32,
    diag_pres_hitches: u32,
    diag_ren_max_us: u32,
    diag_pacer_reanchors: u32,
    diag_pacer_catchups: u32,

    screen_audio_to_speakers: bool,

    // Loopback H.264 self-test sender state
    loopback_stop: Option<Arc<AtomicBool>>,
    loopback_thread: Option<std::thread::JoinHandle<()>>,

    // Loopback Audio-Only self-test sender state
    audio_loopback_stop: Option<Arc<AtomicBool>>,
    audio_loopback_thread: Option<std::thread::JoinHandle<()>>,

    // Loopback Scrcpy self-test sender state
    scrcpy_loopback_stop: Option<Arc<AtomicBool>>,
    scrcpy_loopback_thread: Option<std::thread::JoinHandle<()>>,
    auto_started: bool,

    // Mode 3 (scrcpy) interactive state
    listen_port_input: String,
    listen_port_error: Option<String>,
    scrcpy_text_input: String,
    scrcpy_screen_off: bool,
    scrcpy_stay_awake: bool,
    scrcpy_input_sent: u64,
    scrcpy_last_event: String,
    last_clipboard_hash: u64,
    clipboard_seq: u64,
    last_clipboard_poll_at: Instant,
    preview_pointer_down: bool,
    preview_pinch_center: Option<(f32, f32)>,
    preview_pinch_active: bool,
    last_preview_touch_uv: Option<(f32, f32)>,

    // Clean Feed interactive input state
    cf_accept_input: bool,
    cf_cursor_pos: Option<(f32, f32)>,
    cf_mouse_down: bool,
    cf_mods: ModifiersState,
    main_mods: ModifiersState,
    cf_pinch_center: Option<(f32, f32)>,
    cf_pinch_active: bool,
    last_cf_touch_uv: Option<(f32, f32)>,

    // Operating mode & Audio Studio state
    operating_mode: OperatingMode,
    awaiting_mode_frame: bool,
    waiting_for_mode_video_config_until: Option<Instant>,
    usb_mode_sticky: bool,
    dsp_cfg: DspConfig,
    use_opus_loopback: bool,
    self_monitor_enabled: bool,
    selected_endpoint_id: Option<String>,
    endpoints: Vec<AudioEndpointInfo>,
    active_audio_cfg: Option<AudioConfigPayload>,

    // Stage 4 Virtual Camera IPC bridge
    vcam: VCamHostBridge,
    vcam_dispatch_needed: bool,
    vcam_install_prompt_open: bool,
    vcam_prompt_dont_show_again: bool,
    vcam_op_in_progress: Option<VCamOpKind>,

    // Stage 7 Camera, Color Grading, LUT, Telemetry, Hotkeys & Multi-device state
    grade: ColorGradeParams,
    selected_lut_preset: LutPreset,
    custom_luts: Vec<(String, PathBuf)>,
    selected_custom_lut: Option<PathBuf>,
    selected_lens: usize,
    torch_enabled: bool,
    zoom_ratio: f32,
    ev_comp: f32,
    telemetry: TelemetrySnapshot,
    thermal_guard: ThermalGuard,
    show_telemetry_hud: bool,
    hotkeys: Option<GlobalHotkeys>,
    devices: DeviceRegistry,
    focus_reticle: Option<(Pos2, Instant)>,
    toast: Option<(String, Instant)>,

    // Clean Feed window preferences
    cf_always_on_top: bool,
    last_cf_redraw: Instant,
    restore_settle_at: Option<Instant>,
    restore_settle_remaining: u8,

    // Device-reported capabilities, persisted format/folder & throttled slider state
    settings: AppSettings,
    camera_caps: Option<CameraCapabilitiesReport>,
    active_camera_id: String,
    video_width: u16,
    video_height: u16,
    video_fps: u16,
    preferred_video_width: u16,
    preferred_video_height: u16,
    preferred_video_fps: u16,
    pending_lens_switch: bool,
    camera_synced_in_session: bool,
    video_bitrate_kbps: u32,
    video_codec: VideoCodec,
    active_stream_codec: VideoCodec,
    pending_zoom: Option<f32>,
    last_zoom_sent_at: Instant,
    pending_ev: Option<f32>,
    last_ev_sent_at: Instant,

    // Telemetry / UI state
    conn_state: ConnectionState,
    device_name: String,
    transport_label: String,
    decoder_backend: String,
    status_detail: String,
    frame_count: u64,
    fps_window_start: Instant,
    fps_window_frames: u64,
    measured_fps: f32,
    rx_bitrate_kbps: u32,
    shown_a11y_hint_for_session: bool,
}

impl GubCamApp {
    pub fn new(config: AppConfig, proxy: EventLoopProxy<AppEvent>) -> Self {
        let frame_slot = LatestFrameSlot::new();
        let audio_out = Arc::new(WasapiAudioOutput::new());
        let audio_meter = AtomicVuMeter::new();
        let settings = AppSettings::load(&config.data_dir);
        let initial_dsp = DspConfig {
            rnnoise_enabled: settings.audio_rnnoise,
            noise_gate_enabled: settings.audio_noise_gate,
            limiter_enabled: settings.audio_limiter,
            gain_db: settings.audio_gain_db,
            vad_threshold: settings.audio_vad_threshold,
            ..DspConfig::default()
        };
        let dsp_state = SharedDspState::new(initial_dsp);
        let initial_mode = if config.auto_scrcpy {
            OperatingMode::ScreenMirror
        } else if config.auto_audio_only {
            OperatingMode::AudioOnly
        } else {
            OperatingMode::CameraAudio
        };
        dsp_state.set_audio_only(initial_mode == OperatingMode::AudioOnly);
        dsp_state.set_screen_mirror(initial_mode == OperatingMode::ScreenMirror);

        audio_out.set_screen_mirror_active(initial_mode == OperatingMode::ScreenMirror);
        audio_out.set_screen_audio_to_speakers(settings.screen_audio_to_speakers);
        let listen_port = config.listen_port;
        let mut m3e = M3EState::new(initial_mode, listen_port);
        m3e.lang_pref = settings.lang_pref;
        m3e.lang = settings.lang_pref.resolve();
        m3e.close_to_tray = settings.close_to_tray;
        m3e.reduced_motion = settings.reduced_motion;
        m3e.set_theme_mode(settings.theme_mode);
        let applied_scheme = m3e.scheme;

        let net_tx = spawn_network_runtime(
            config.listen_port,
            frame_slot.clone(),
            audio_out.clone(),
            audio_meter.clone(),
            dsp_state.clone(),
            proxy.clone(),
        );
        let _ = net_tx.try_send(NetCommand::SetQrToken(m3e.pairing_token.clone()));
        if settings.audio_self_monitor {
            let _ = net_tx.try_send(NetCommand::SetSelfMonitor(true));
        }
        if settings.audio_endpoint_id.is_some() {
            let _ = net_tx.try_send(NetCommand::SelectAudioEndpoint(
                settings.audio_endpoint_id.clone(),
            ));
        }
        let endpoints = enumerate_render_endpoints();
        let mut vcam = VCamHostBridge::new(config.portable, &config.data_dir);
        // Start in Standby (camera-off placeholder) until the first live video frame arrives.
        vcam.set_video_source_active(false);
        if (settings.vcam_enabled || config.auto_vcam)
            && vcam.os_supported
            && vcam.clsid_registered
        {
            vcam.set_enabled(true);
        }
        let vcam_install_prompt_open = vcam.os_supported
            && !vcam.clsid_registered
            && !settings.vcam_install_prompt_dismissed
            && !config.start_in_tray
            && !config.auto_loopback
            && !config.auto_audio_loopback
            && !config.auto_scrcpy;

        let mut lut_dirs = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                lut_dirs.push(dir.join("luts"));
            }
        }
        if !config.portable {
            lut_dirs.push(config.data_dir.join("luts"));
        }
        lut_dirs.push(PathBuf::from("luts"));
        let mut custom_luts: Vec<(String, PathBuf)> = Vec::new();
        let mut seen_lut_names = std::collections::HashSet::new();
        for dir in lut_dirs {
            for (name, path) in scan_luts_dir(&dir) {
                if seen_lut_names.insert(name.to_lowercase()) {
                    custom_luts.push((name, path));
                }
            }
        }

        let (_host_h264, host_supports_hevc) = crate::decoder::probe_supported_video_codecs();
        let start_in_tray = config.start_in_tray;
        Self {
            config,
            proxy,
            frame_slot,
            audio_out,
            audio_meter,
            dsp_state,
            net_tx,
            renderer: None,
            main_win: None,
            clean_feed: None,
            tray: None,
            m3e,
            applied_scheme,
            last_frame_time: Instant::now(),
            last_moved_at: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            last_theme_poll: Instant::now(),
            last_cf_aspect: (0, 0),
            cf_focused: false,
            egui_repaint_at: None,
            last_main_redraw: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            main_force_redraw: true,
            pending_video_present: false,
            pace_anchor_pts_us: None,
            pace_anchor_wall: Instant::now(),
            pace_cushion_ms: CAMERA_JITTER_CUSHION_USB_MS,
            next_video_present_at: None,
            _high_res_timer: HighResTimerGuard::new(),
            last_activity_at: Instant::now(),
            usb_hint_banner: None,
            host_supports_hevc,
            main_window_hidden: start_in_tray,
            main_cursor_pos: None,
            last_resize_dir: None,
            last_preview_rect: None,
            diag_window_start: Instant::now(),
            diag_camera_frames: 0,
            diag_render_presents: 0,
            diag_upload_count: 0,
            diag_vcam_dispatches: 0,
            diag_cf_presents: 0,
            diag_last_upload_at: None,
            diag_up_max_us: 0,
            diag_last_present_at: None,
            diag_pres_max_us: 0,
            diag_pres_hitches: 0,
            diag_ren_max_us: 0,
            diag_pacer_reanchors: 0,
            diag_pacer_catchups: 0,
            screen_audio_to_speakers: settings.screen_audio_to_speakers,
            loopback_stop: None,
            loopback_thread: None,
            audio_loopback_stop: None,
            audio_loopback_thread: None,
            scrcpy_loopback_stop: None,
            scrcpy_loopback_thread: None,
            auto_started: false,
            listen_port_input: listen_port.to_string(),
            listen_port_error: None,
            scrcpy_text_input: String::new(),
            scrcpy_screen_off: false,
            scrcpy_stay_awake: false,
            scrcpy_input_sent: 0,
            scrcpy_last_event: "None".to_string(),
            last_clipboard_hash: 0,
            clipboard_seq: 1,
            last_clipboard_poll_at: Instant::now(),
            preview_pointer_down: false,
            preview_pinch_center: None,
            preview_pinch_active: false,
            last_preview_touch_uv: None,
            cf_accept_input: settings.cf_accept_input,
            cf_cursor_pos: None,
            cf_mouse_down: false,
            cf_mods: ModifiersState::empty(),
            main_mods: ModifiersState::empty(),
            cf_pinch_center: None,
            cf_pinch_active: false,
            last_cf_touch_uv: None,
            operating_mode: initial_mode,
            awaiting_mode_frame: false,
            waiting_for_mode_video_config_until: None,
            usb_mode_sticky: false,
            dsp_cfg: initial_dsp,
            use_opus_loopback: true,
            self_monitor_enabled: settings.audio_self_monitor,
            selected_endpoint_id: settings.audio_endpoint_id.clone(),
            endpoints,
            active_audio_cfg: None,
            vcam,
            vcam_dispatch_needed: false,
            vcam_install_prompt_open,
            vcam_prompt_dont_show_again: false,
            vcam_op_in_progress: None,
            grade: ColorGradeParams {
                crop_offset: settings.crop_offset,
                ..ColorGradeParams::default()
            },
            selected_lut_preset: LutPreset::None,
            custom_luts,
            selected_custom_lut: None,
            selected_lens: 0,
            torch_enabled: false,
            zoom_ratio: 1.0,
            ev_comp: 0.0,
            telemetry: TelemetrySnapshot::default(),
            thermal_guard: ThermalGuard::new(
                settings.video_width,
                settings.video_height,
                settings.video_fps,
                settings.video_bitrate_kbps,
                if host_supports_hevc {
                    settings.video_codec
                } else {
                    VideoCodec::H264
                },
                settings.thermal_guard_enabled,
            ),
            show_telemetry_hud: settings.show_telemetry_hud,
            hotkeys: None,
            devices: DeviceRegistry::new(),
            focus_reticle: None,
            toast: None,
            cf_always_on_top: settings.cf_always_on_top,
            last_cf_redraw: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            restore_settle_at: None,
            restore_settle_remaining: 0,
            video_width: settings.video_width,
            video_height: settings.video_height,
            video_fps: settings.video_fps,
            preferred_video_width: settings.video_width,
            preferred_video_height: settings.video_height,
            preferred_video_fps: settings.video_fps,
            pending_lens_switch: false,
            camera_synced_in_session: false,
            video_bitrate_kbps: settings.video_bitrate_kbps,
            video_codec: if host_supports_hevc {
                settings.video_codec
            } else {
                VideoCodec::H264
            },
            active_stream_codec: if host_supports_hevc {
                settings.video_codec
            } else {
                VideoCodec::H264
            },
            camera_caps: None,
            active_camera_id: "0".to_string(),
            pending_zoom: None,
            last_zoom_sent_at: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            pending_ev: None,
            last_ev_sent_at: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            settings,
            conn_state: ConnectionState::Listening,
            device_name: "None".to_string(),
            transport_label: format!("TCP :{listen_port}"),
            decoder_backend: "OpenH264 (CPU)".to_string(),
            status_detail: format!("Listening on 0.0.0.0:{listen_port}"),
            frame_count: 0,
            fps_window_start: Instant::now(),
            fps_window_frames: 0,
            measured_fps: 0.0,
            rx_bitrate_kbps: 0,
            shown_a11y_hint_for_session: false,
        }
    }

    fn compute_resize_direction(
        pos: (f32, f32),
        width: f32,
        height: f32,
        margin: f32,
    ) -> Option<ResizeDirection> {
        if width <= margin * 2.0 || height <= margin * 2.0 {
            return None;
        }
        let (x, y) = pos;
        let left = x < margin;
        let right = x >= width - margin;
        let top = y < margin;
        let bottom = y >= height - margin;

        match (left, right, top, bottom) {
            (true, false, true, false) => Some(ResizeDirection::NorthWest),
            (false, true, true, false) => Some(ResizeDirection::NorthEast),
            (true, false, false, true) => Some(ResizeDirection::SouthWest),
            (false, true, false, true) => Some(ResizeDirection::SouthEast),
            (true, false, false, false) => Some(ResizeDirection::West),
            (false, true, false, false) => Some(ResizeDirection::East),
            (false, false, true, false) => Some(ResizeDirection::North),
            (false, false, false, true) => Some(ResizeDirection::South),
            _ => None,
        }
    }

    fn resize_cursor_icon(dir: ResizeDirection) -> CursorIcon {
        match dir {
            ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
            ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
            ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
            ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        }
    }

    fn init_main_window(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let attrs = Window::default_attributes()
            .with_title("GubCam")
            .with_window_icon(crate::m3e_ui::icon::winit_window_icon())
            .with_decorations(false)
            .with_transparent(true)
            .with_inner_size(LogicalSize::new(1240.0, 800.0))
            .with_min_inner_size(LogicalSize::new(820.0, 540.0))
            .with_visible(false);
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| format!("Failed to create Main Window: {e}"))?,
        );

        let renderer = VideoRenderer::new(None)?;
        let surface = renderer
            .instance
            .create_surface(window.clone())
            .map_err(|e| format!("Failed to create Main Window surface: {e}"))?;
        let surface_format = choose_preferred_surface_format(&surface, &renderer.adapter);
        let alpha_mode = choose_preferred_alpha_mode(&surface, &renderer.adapter);
        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: choose_present_mode(&surface, &renderer.adapter, false),
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&renderer.device, &surface_config);
        tracing::info!(
            presentation = %renderer.presentation_system,
            ?surface_format,
            ?alpha_mode,
            present_mode = ?surface_config.present_mode,
            "Configured Main Window wgpu surface"
        );

        let egui_ctx = Context::default();
        apply_m3e_visuals(&egui_ctx, &self.m3e.scheme);
        self.applied_scheme = self.m3e.scheme;

        let max_tex_side = renderer.device.limits().max_texture_dimension_2d as usize;
        let mut egui_state = EguiWinitState::new(
            egui_ctx.clone(),
            ViewportId::ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(max_tex_side),
        );
        egui_state.init_accesskit(event_loop, window.as_ref(), self.proxy.clone());
        if !self.config.start_in_tray {
            window.set_visible(true);
        }

        let mut egui_renderer =
            EguiRenderer::new(&renderer.device, surface_format, RendererOptions::default());
        let preview_tex_id = egui_renderer.register_native_texture(
            &renderer.device,
            renderer.master_view(),
            wgpu::FilterMode::Linear,
        );

        self.tray = match SystemTray::new(self.proxy.clone(), self.m3e.accent_seed) {
            Ok(tray) => {
                tracing::info!("Native Win32 System Tray initialized");
                Some(tray)
            }
            Err(err) => {
                tracing::warn!(error = %err, "System Tray unavailable; continuing without tray icon");
                None
            }
        };

        self.hotkeys = match GlobalHotkeys::start(self.proxy.clone()) {
            Ok(hk) => Some(hk),
            Err(err) => {
                tracing::warn!(error = %err, "Global hotkeys unavailable; continuing without hotkeys");
                None
            }
        };

        tracing::info!(
            adapter = %renderer.adapter_info.name,
            backend = ?renderer.adapter_info.backend,
            surface_format = ?surface_format,
            portable = self.config.portable,
            data_dir = %self.config.data_dir.display(),
            listen_addr = %format!("0.0.0.0:{}", self.config.listen_port),
            initial_mode = ?self.operating_mode,
            theme_mode = ?self.m3e.theme_mode,
            accent = %self.m3e.accent_source_label,
            endpoints = self.endpoints.len(),
            "Frameless Material 3 Expressive Main Window initialized"
        );

        let _ = renderer.has_live_frame();

        let brand_logo_handle = egui_ctx.load_texture(
            "gubcam_brand_logo",
            crate::m3e_ui::icon::egui_logo_image(),
            egui::TextureOptions::LINEAR,
        );
        let brand_logo_tex_id = Some(brand_logo_handle.id());
        // Keep the texture handle alive for the lifetime of the app via forget (static icon).
        std::mem::forget(brand_logo_handle);

        let initial_master_gen = renderer.master_generation();
        self.renderer = Some(renderer);
        let start_hidden = self.config.start_in_tray;
        self.main_win = Some(MainWindowState {
            window,
            surface,
            surface_config,
            egui_ctx,
            egui_state,
            egui_renderer,
            preview_tex_id,
            registered_master_gen: initial_master_gen,
            brand_logo_tex_id,
            minimized: start_hidden,
        });
        self.main_window_hidden = start_hidden;
        Ok(())
    }

    fn hide_main_to_tray(&mut self) {
        if let Some(main) = &mut self.main_win {
            main.window.set_visible(false);
            main.minimized = true;
            self.main_window_hidden = true;
            tracing::info!("Main Window hidden to System Tray (Clean Feed/VCam/Audio stay active)");
        }
    }

    fn show_main_from_tray(&mut self) {
        if let Some(main) = &mut self.main_win {
            main.window.set_visible(true);
            main.window.set_minimized(false);
            main.minimized = false;
            self.main_window_hidden = false;
            main.window.focus_window();
            main.window.request_redraw();
            tracing::info!("Main Window restored from System Tray");
        }
    }

    fn toggle_main_window_visibility(&mut self) {
        let should_show = self.main_window_hidden
            || self.main_win.as_ref().is_some_and(|m| m.minimized);
        if should_show {
            self.show_main_from_tray();
        } else {
            self.hide_main_to_tray();
        }
    }

    fn clean_feed_title(&self) -> String {
        let name = if self.device_name == "None" || self.device_name.trim().is_empty() {
            "No Source"
        } else {
            self.device_name.as_str()
        };
        format!("GubCam Clean Feed - {name}")
    }

    fn maybe_log_perf_telemetry(&mut self) {
        if self.conn_state != ConnectionState::Streaming {
            return;
        }
        if self.diag_window_start.elapsed() < Duration::from_secs(1) {
            return;
        }
        let pipe = self.frame_slot.take_diag_snapshot();
        // Adapt jitter cushion dynamically to measured true transport jitter (rx_dt - pts_dt):
        // USB stays ultra-low-latency (~16..32 ms), Wi-Fi Camera absorbs 48..105 ms bursts,
        // and Wi-Fi Screen Mirror absorbs 38..75 ms bursts without being skewed by static-screen pauses.
        if matches!(
            self.operating_mode,
            OperatingMode::CameraAudio | OperatingMode::ScreenMirror
        ) && (self.operating_mode == OperatingMode::CameraAudio || self.diag_camera_frames >= 20)
            && pipe.rx_max_ms > 0.5
        {
            let is_wifi = self.transport_label.contains("TCP")
                && !self.transport_label.contains("USB")
                && !self.transport_label.contains("ADB");
            let target = if !is_wifi {
                (pipe.jit_max_ms * 1.1 + 12.0).clamp(CAMERA_JITTER_CUSHION_USB_MS, 32.0)
            } else if self.operating_mode == OperatingMode::ScreenMirror {
                (pipe.jit_max_ms * 1.2 + 22.0).clamp(38.0, 75.0)
            } else {
                (pipe.jit_max_ms * 1.25 + 24.0).clamp(48.0, 105.0)
            };
            let alpha = if target > self.pace_cushion_ms { 0.30 } else { 0.08 };
            self.pace_cushion_ms = self.pace_cushion_ms * (1.0 - alpha) + target * alpha;
        }
        tracing::debug!(
            camera_fps = self.diag_camera_frames,
            render_fps = self.diag_render_presents,
            upload_count = self.diag_upload_count,
            rx_max_ms = format_args!("{:.1}", pipe.rx_max_ms),
            jit_max_ms = format_args!("{:.1}", pipe.jit_max_ms),
            rx_hitches = pipe.rx_hitches,
            cushion_ms = self.pace_cushion_ms.round() as u32,
            dec_max_ms = format_args!("{:.1}", pipe.dec_max_ms),
            up_max_ms = format_args!("{:.1}", self.diag_up_max_us as f32 / 1000.0),
            pres_max_ms = format_args!("{:.1}", self.diag_pres_max_us as f32 / 1000.0),
            pres_hitches = self.diag_pres_hitches,
            ren_max_ms = format_args!("{:.1}", self.diag_ren_max_us as f32 / 1000.0),
            slot_evicts = pipe.slot_evicts,
            q_max = pipe.slot_q_max,
            reanchors = self.diag_pacer_reanchors,
            catchups = self.diag_pacer_catchups,
            vcam_dispatches = self.diag_vcam_dispatches,
            cf_presents = self.diag_cf_presents,
            "Perf telemetry (1s)"
        );
        self.diag_window_start = Instant::now();
        self.diag_camera_frames = 0;
        self.diag_render_presents = 0;
        self.diag_upload_count = 0;
        self.diag_vcam_dispatches = 0;
        self.diag_cf_presents = 0;
        self.diag_up_max_us = 0;
        self.diag_pres_max_us = 0;
        self.diag_pres_hitches = 0;
        self.diag_ren_max_us = 0;
        self.diag_pacer_reanchors = 0;
        self.diag_pacer_catchups = 0;
    }

    fn reset_perf_telemetry(&mut self) {
        let _ = self.frame_slot.take_diag_snapshot();
        self.diag_window_start = Instant::now();
        self.diag_camera_frames = 0;
        self.diag_render_presents = 0;
        self.diag_upload_count = 0;
        self.diag_vcam_dispatches = 0;
        self.diag_cf_presents = 0;
        self.diag_last_upload_at = None;
        self.diag_up_max_us = 0;
        self.diag_last_present_at = None;
        self.diag_pres_max_us = 0;
        self.diag_pres_hitches = 0;
        self.diag_ren_max_us = 0;
        self.diag_pacer_reanchors = 0;
        self.diag_pacer_catchups = 0;
    }

    fn is_live_video_streaming(&self) -> bool {
        self.operating_mode != OperatingMode::AudioOnly
            && self.conn_state == ConnectionState::Streaming
            && self.renderer.as_ref().is_some_and(|r| r.has_live_frame())
    }

    fn reset_video_pacer(&mut self) {
        self.pace_anchor_pts_us = None;
        self.next_video_present_at = None;
        self.pending_video_present = false;
    }

    fn request_main_redraw_paced(&mut self) {
        let Some(main) = &self.main_win else {
            return;
        };
        if main.minimized || self.main_window_hidden {
            return;
        }
        let elapsed = self.last_main_redraw.elapsed();
        if elapsed >= Duration::from_millis(16) {
            main.window.request_redraw();
        } else {
            let due = self.last_main_redraw + Duration::from_millis(16);
            self.egui_repaint_at = Some(self.egui_repaint_at.map_or(due, |cur| cur.min(due)));
        }
    }

    fn request_main_redraw_for_video(&mut self) {
        let Some(main) = &self.main_win else {
            return;
        };
        if main.minimized || self.main_window_hidden {
            self.pending_video_present = false;
            return;
        }
        self.pending_video_present = true;
        main.window.request_redraw();
    }

    fn request_clean_feed_redraw_paced(&mut self) {
        let Some(cf) = &self.clean_feed else {
            return;
        };
        if cf.minimized || cf.surface_config.width == 0 || cf.surface_config.height == 0 {
            return;
        }
        self.last_cf_redraw = Instant::now();
        cf.window.request_redraw();
    }

    fn open_clean_feed(&mut self, event_loop: &ActiveEventLoop) {
        if self.clean_feed.is_some() {
            if let Some(cf) = &self.clean_feed {
                cf.window.focus_window();
            }
            return;
        }
        let Some(renderer) = &self.renderer else {
            return;
        };

        let (init_w, init_h) = match renderer.video_dimensions() {
            (vw, vh) if vw > 0 && vh > 0 => {
                if vw >= vh {
                    (960.0, (960.0 * vh as f64 / vw as f64).round().max(240.0))
                } else {
                    ((720.0 * vw as f64 / vh as f64).round().max(240.0), 720.0)
                }
            }
            _ => (960.0, 540.0),
        };
        let attrs = Window::default_attributes()
            .with_title(self.clean_feed_title())
            .with_window_icon(crate::m3e_ui::icon::winit_window_icon())
            .with_transparent(true)
            .with_inner_size(LogicalSize::new(init_w, init_h))
            .with_decorations(true);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                tracing::error!(error = %err, "Failed to create Clean Feed window");
                return;
            }
        };
        window.set_window_level(if self.cf_always_on_top {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        });

        let surface = match renderer.instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(err) => {
                tracing::error!(error = %err, "Failed to create Clean Feed wgpu surface");
                return;
            }
        };
        let size = window.inner_size();
        let format = choose_preferred_surface_format(&surface, &renderer.adapter);
        let alpha_mode = choose_preferred_alpha_mode(&surface, &renderer.adapter);
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&renderer.device, &surface_config);

        tracing::info!(
            title = %self.clean_feed_title(),
            always_on_top = self.cf_always_on_top,
            presentation = %renderer.presentation_system,
            surface_format = ?format,
            alpha_mode = ?alpha_mode,
            present_mode = ?surface_config.present_mode,
            "Opened independent Clean Feed window (zero UI/HUD, DirectComposition GPU)"
        );

        self.last_cf_aspect = renderer.video_dimensions();
        self.last_cf_redraw = Instant::now();
        window.request_redraw();
        self.clean_feed = Some(CleanFeedState {
            window,
            surface,
            surface_config,
            minimized: false,
        });
    }

    fn any_modal_open(&self) -> bool {
        self.m3e.qr_modal_open
            || self.m3e.settings_drawer_open
            || self.m3e.debug_overlay_open
            || self.vcam_install_prompt_open
    }

    fn release_active_screen_inputs(&mut self) {
        if self.preview_pointer_down {
            self.send_touch_event(TouchAction::Cancel, POINTER_ID_MOUSE, 0.5, 0.5);
            if self.preview_pinch_active {
                self.send_touch_event(TouchAction::Cancel, POINTER_ID_VIRTUAL_FINGER, 0.5, 0.5);
                self.preview_pinch_active = false;
                self.preview_pinch_center = None;
            }
            self.preview_pointer_down = false;
        }
        self.last_preview_touch_uv = None;
        if self.cf_mouse_down {
            self.send_touch_event(TouchAction::Cancel, POINTER_ID_MOUSE, 0.5, 0.5);
            if self.cf_pinch_active {
                self.send_touch_event(TouchAction::Cancel, POINTER_ID_VIRTUAL_FINGER, 0.5, 0.5);
                self.cf_pinch_active = false;
                self.cf_pinch_center = None;
            }
            self.cf_mouse_down = false;
        }
        self.last_cf_touch_uv = None;
        let had_mods = self.main_mods != ModifiersState::empty()
            || self.cf_mods != ModifiersState::empty();
        self.main_mods = ModifiersState::empty();
        self.cf_mods = ModifiersState::empty();
        if had_mods && self.transport_label.contains("scrcpy") {
            for kc in [113u32, 114, 57, 58, 59, 60] {
                let _ = self.net_tx.try_send(NetCommand::SendScrcpyKey(KeyCodeEvent {
                    action: KeyAction::Up,
                    flags: 0,
                    repeat: 0,
                    android_keycode: kc,
                    meta_state: 0,
                }));
            }
        }
    }

    fn reset_session_state(&mut self) {
        self.waiting_for_mode_video_config_until = None;
        self.thermal_guard.reset();
        self.telemetry.throttle_level = ThrottleLevel::Normal;
        self.ev_comp = 0.0;
        self.torch_enabled = false;
        self.camera_caps = None;
        self.camera_synced_in_session = false;
        self.pending_lens_switch = false;
        self.zoom_ratio = 1.0;
        self.active_stream_codec = self.video_codec;
        self.scrcpy_screen_off = false;
        self.shown_a11y_hint_for_session = false;
        self.release_active_screen_inputs();
        self.reset_perf_telemetry();
        self.clear_live_preview();
    }

    fn close_clean_feed(&mut self) {
        self.release_active_screen_inputs();
        if self.clean_feed.take().is_some() {
            tracing::info!("Closed Clean Feed window");
        }
    }

    fn apply_clean_feed_flags(&mut self) {
        if let Some(cf) = &self.clean_feed {
            cf.window.set_window_level(if self.cf_always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        }
    }

    fn resize_clean_feed_preset(&mut self, width: u32, height: u32) {
        if let Some(cf) = &self.clean_feed {
            let (vw, vh) = self
                .renderer
                .as_ref()
                .map(|r| r.video_dimensions())
                .unwrap_or((width, height));
            let (tw, th) = if vw > 0 && vh > 0 {
                self.last_cf_aspect = (vw, vh);
                let (box_w, box_h) = if width == height {
                    // "1:1" preset uses exact native camera resolution (up to 4K)
                    (vw.min(3840), vh.min(2160))
                } else {
                    (width.max(160), height.max(120))
                };
                let scale = (box_w as f64 / vw as f64).min(box_h as f64 / vh as f64);
                (
                    ((vw as f64 * scale).round() as u32).max(160),
                    ((vh as f64 * scale).round() as u32).max(120),
                )
            } else {
                (width.max(160), height.max(120))
            };
            let _ = cf.window.request_inner_size(PhysicalSize::new(tw, th));
        }
    }

    fn clear_live_preview(&mut self) {
        self.frame_slot.discard();
        self.reset_video_pacer();
        if self.grade.freeze_frame || self.vcam.freeze_frame {
            self.sync_privacy_and_freeze(self.vcam.privacy_shield, false);
        }
        self.vcam.set_video_source_active(false);
        if let Some(renderer) = &mut self.renderer {
            renderer.clear_frame();
        }
        if let Some(cf) = &self.clean_feed {
            cf.window.request_redraw();
        }
        self.awaiting_mode_frame = false;
        self.measured_fps = 0.0;
        self.rx_bitrate_kbps = 0;
        self.last_cf_aspect = (0, 0);
    }

    fn disconnect_active_session(&mut self) {
        self.stop_loopback_sender_only();
        self.stop_audio_loopback_sender_only();
        self.stop_scrcpy_loopback_sender_only();
        self.usb_mode_sticky = false;
        let _ = self.net_tx.try_send(NetCommand::DisconnectActive);
        self.reset_session_state();
        self.conn_state = ConnectionState::Listening;
        self.device_name = "None".to_string();
        self.transport_label = format!("TCP :{}", self.config.listen_port);
        self.devices.remove_disconnected_real();
    }

    fn is_loopback_running(&self) -> bool {
        self.loopback_stop
            .as_ref()
            .is_some_and(|flag| !flag.load(Ordering::Relaxed))
    }

    fn is_audio_loopback_running(&self) -> bool {
        self.audio_loopback_stop
            .as_ref()
            .is_some_and(|flag| !flag.load(Ordering::Relaxed))
    }

    fn is_scrcpy_loopback_running(&self) -> bool {
        self.scrcpy_loopback_stop
            .as_ref()
            .is_some_and(|flag| !flag.load(Ordering::Relaxed))
    }

    fn start_loopback(&mut self) {
        if self.is_loopback_running() {
            return;
        }
        self.stop_audio_loopback_sender_only();
        self.stop_scrcpy_loopback_sender_only();
        self.usb_mode_sticky = false;
        let stop = Arc::new(AtomicBool::new(false));
        let addr = SocketAddr::from(([127, 0, 0, 1], self.config.listen_port));
        tracing::info!(%addr, "Starting built-in H.264 loopback self-test sender");
        let handle = spawn_loopback_sender(addr, stop.clone(), self.proxy.clone());
        self.loopback_stop = Some(stop);
        self.loopback_thread = Some(handle);
    }

    fn stop_loopback_sender_only(&mut self) {
        if let Some(stop) = self.loopback_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.loopback_thread.take() {
            std::thread::spawn(move || {
                let _ = handle.join();
            });
        }
    }

    fn stop_loopback(&mut self) {
        self.stop_loopback_sender_only();
        let _ = self.net_tx.try_send(NetCommand::DisconnectActive);
        tracing::info!("Requested stop for H.264 loopback self-test sender");
    }

    fn start_audio_loopback(&mut self) {
        if self.is_audio_loopback_running() {
            return;
        }
        self.stop_loopback_sender_only();
        self.stop_scrcpy_loopback_sender_only();
        self.usb_mode_sticky = false;
        let stop = Arc::new(AtomicBool::new(false));
        let addr = SocketAddr::from(([127, 0, 0, 1], self.config.listen_port));
        tracing::info!(%addr, use_opus = self.use_opus_loopback, "Starting built-in Audio loopback self-test sender");
        let handle = spawn_audio_loopback_sender(
            addr,
            self.use_opus_loopback,
            stop.clone(),
            self.proxy.clone(),
        );
        self.audio_loopback_stop = Some(stop);
        self.audio_loopback_thread = Some(handle);
    }

    fn stop_audio_loopback_sender_only(&mut self) {
        if let Some(stop) = self.audio_loopback_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.audio_loopback_thread.take() {
            std::thread::spawn(move || {
                let _ = handle.join();
            });
        }
    }

    fn stop_audio_loopback(&mut self) {
        self.stop_audio_loopback_sender_only();
        let _ = self.net_tx.try_send(NetCommand::DisconnectActive);
        self.audio_meter.reset();
        tracing::info!("Requested stop for audio loopback self-test sender");
    }

    fn start_scrcpy_loopback(&mut self) {
        if self.is_scrcpy_loopback_running() {
            return;
        }
        self.stop_loopback_sender_only();
        self.stop_audio_loopback_sender_only();
        self.usb_mode_sticky = false;
        self.operating_mode = OperatingMode::ScreenMirror;
        self.m3e.on_mode_changed(OperatingMode::ScreenMirror);
        self.dsp_state.set_audio_only(false);
        self.dsp_state.set_screen_mirror(true);
        self.audio_out.set_screen_mirror_active(true);
        let stop = Arc::new(AtomicBool::new(false));
        let addr = SocketAddr::from(([127, 0, 0, 1], self.config.listen_port));
        tracing::info!(%addr, "Starting built-in Scrcpy loopback self-test sender");
        let handle = spawn_scrcpy_loopback_sender(addr, stop.clone(), self.proxy.clone());
        self.scrcpy_loopback_stop = Some(stop);
        self.scrcpy_loopback_thread = Some(handle);
    }

    fn stop_scrcpy_loopback_sender_only(&mut self) {
        if let Some(stop) = self.scrcpy_loopback_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.scrcpy_loopback_thread.take() {
            std::thread::spawn(move || {
                let _ = handle.join();
            });
        }
    }

    fn stop_scrcpy_loopback(&mut self) {
        self.stop_scrcpy_loopback_sender_only();
        let _ = self.net_tx.try_send(NetCommand::DisconnectActive);
        self.scrcpy_screen_off = false;
        self.preview_pointer_down = false;
        self.preview_pinch_active = false;
        self.cf_mouse_down = false;
        self.cf_pinch_active = false;
        tracing::info!("Requested stop for scrcpy loopback self-test sender");
    }

    fn send_touch_event(&mut self, action: TouchAction, pointer_id: i64, norm_x: f32, norm_y: f32) {
        let ev = TouchPointerEvent {
            action,
            buttons: if matches!(action, TouchAction::Up | TouchAction::Cancel) {
                0
            } else {
                1
            },
            pressure_q16: if matches!(action, TouchAction::Up | TouchAction::Cancel) {
                0
            } else {
                65_535
            },
            pointer_id,
            norm_x: norm_x.clamp(0.0, 1.0),
            norm_y: norm_y.clamp(0.0, 1.0),
            display_id: 0,
        };
        let _ = self.net_tx.try_send(NetCommand::SendScrcpyTouch(ev));
        self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
    }

    fn send_system_control(&mut self, ev: SystemControlEvent) {
        match ev {
            SystemControlEvent::SetScreenPowerMode { off } => self.scrcpy_screen_off = off,
            SystemControlEvent::SetStayAwake { enabled } => self.scrcpy_stay_awake = enabled,
            _ => {}
        }
        self.scrcpy_last_event = format!("{ev:?}");
        self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
        let _ = self.net_tx.try_send(NetCommand::SendScrcpySystem(ev));
    }

    fn send_clipboard_from_pc(&mut self, auto_paste: bool) -> bool {
        let Some(text) = read_clipboard_text() else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        if text.len() > core_proto::MAX_CLIPBOARD_BYTES {
            self.scrcpy_last_event = format!(
                "Clipboard too large ({} B > {} B)",
                text.len(),
                core_proto::MAX_CLIPBOARD_BYTES
            );
            return false;
        }
        let h = clipboard_text_hash(&text);
        if !auto_paste && h == self.last_clipboard_hash {
            return false;
        }
        let seq = self.clipboard_seq;
        let clip_sent = self
            .net_tx
            .try_send(NetCommand::SendClipboard(ClipboardSet {
                sequence_id: seq,
                origin: ClipboardOrigin::Pc,
                auto_paste,
                text,
            }))
            .is_ok();
        if !clip_sent {
            self.scrcpy_last_event = "Clipboard queue full (retry)".to_string();
            return false;
        }
        self.clipboard_seq = self.clipboard_seq.wrapping_add(1);
        self.last_clipboard_hash = h;
        self.scrcpy_last_event = if auto_paste {
            "Clipboard paste queued -> Android".to_string()
        } else {
            "Clipboard sync queued -> Android".to_string()
        };
        true
    }

    fn switch_operating_mode(&mut self, mode: OperatingMode) {
        if self.operating_mode == mode {
            return;
        }
        let prev_mode = self.operating_mode;
        let was_adb_scrcpy = self.transport_label.contains("scrcpy");
        let is_usb_conn = self.transport_label.contains("USB")
            || self.transport_label.contains("ADB")
            || self.usb_mode_sticky;
        let is_live = matches!(
            self.conn_state,
            ConnectionState::Connected | ConnectionState::Streaming
        );
        tracing::info!(
            ?prev_mode,
            ?mode,
            transport = %self.transport_label,
            conn_state = ?self.conn_state,
            "Switching operating mode"
        );
        self.operating_mode = mode;
        self.m3e.on_mode_changed(mode);
        let is_scr = mode == OperatingMode::ScreenMirror;
        self.dsp_state.set_audio_only(mode == OperatingMode::AudioOnly);
        self.dsp_state.set_screen_mirror(is_scr);
        self.audio_out.set_screen_mirror_active(is_scr);
        if mode == OperatingMode::AudioOnly {
            self.vcam.set_video_source_active(false);
        }
        self.shown_a11y_hint_for_session = false;

        // Preserve last camera frame as a smooth freeze-frame across Camera <-> Audio switches!
        let cam_audio_swap = matches!(
            (prev_mode, mode),
            (OperatingMode::CameraAudio, OperatingMode::AudioOnly)
                | (OperatingMode::AudioOnly, OperatingMode::CameraAudio)
        );
        if mode == OperatingMode::ScreenMirror {
            self.clear_live_preview();
            if is_live {
                self.awaiting_mode_frame = true;
                self.waiting_for_mode_video_config_until = if prev_mode == OperatingMode::CameraAudio {
                    Some(Instant::now() + Duration::from_millis(2500))
                } else {
                    None
                };
            }
        } else if cam_audio_swap && is_live {
            self.frame_slot.discard();
            self.awaiting_mode_frame = mode == OperatingMode::CameraAudio;
            self.waiting_for_mode_video_config_until = None;
        } else {
            self.clear_live_preview();
            self.waiting_for_mode_video_config_until =
                if is_live && prev_mode == OperatingMode::ScreenMirror && mode == OperatingMode::CameraAudio {
                    Some(Instant::now() + Duration::from_millis(2500))
                } else {
                    None
                };
        }

        if mode == OperatingMode::ScreenMirror {
            if let Some(renderer) = &mut self.renderer {
                renderer.set_sensor_rotation_steps(0);
                renderer.set_front_camera(false);
            }
            self.release_active_screen_inputs();
            self.apply_grade_and_rerender();
        } else if prev_mode == OperatingMode::ScreenMirror {
            self.release_active_screen_inputs();
            self.apply_grade_and_rerender();
        }

        let scrcpy_hevc =
            self.video_codec == core_proto::VideoCodec::Hevc && self.host_supports_hevc;
        if is_live && mode == OperatingMode::ScreenMirror && is_usb_conn && !was_adb_scrcpy {
            // Never launch MediaProjection in USB mode; always use native ADB scrcpy agent!
            self.conn_state = ConnectionState::Connecting;
            self.usb_mode_sticky = true;
            self.awaiting_mode_frame = true;
            self.waiting_for_mode_video_config_until =
                Some(Instant::now() + Duration::from_millis(2500));
            let _ = self.net_tx.try_send(NetCommand::ConnectScrcpyAdb {
                max_size: 1920,
                fps: 60,
                audio: true,
                use_hevc: scrcpy_hevc,
            });
        } else if is_live && prev_mode == OperatingMode::ScreenMirror && was_adb_scrcpy {
            // Leaving ADB scrcpy back to Camera/Audio -> reconnect app over USB ADB with target mode.
            // Do NOT send DisconnectActive first: ConnectUsbAdb aborts the active scrcpy socket
            // immediately without waiting 260 ms, preventing a spurious Listening flash.
            self.clear_live_preview();
            self.conn_state = ConnectionState::Connecting;
            self.usb_mode_sticky = true;
            self.awaiting_mode_frame = mode != OperatingMode::AudioOnly;
            self.waiting_for_mode_video_config_until = if mode == OperatingMode::CameraAudio {
                Some(Instant::now() + Duration::from_millis(2500))
            } else {
                None
            };
            let _ = self.net_tx.try_send(NetCommand::ConnectUsbAdb { mode });
        } else if is_live {
            let _ = self.net_tx.try_send(NetCommand::SetOperatingMode {
                mode,
                use_opus: self.use_opus_loopback,
            });
        }

        if mode == OperatingMode::AudioOnly {
            self.frame_slot.discard();
        } else if self.vcam.vcam_enabled {
            self.vcam_dispatch_needed = true;
        }
        if let Some(main) = &self.main_win {
            if !main.minimized {
                main.window.request_redraw();
            }
        }
    }

    fn process_pending_frame(&mut self) {
        if let Some(until) = self.waiting_for_mode_video_config_until {
            if Instant::now() >= until {
                tracing::debug!("waiting_for_mode_video_config timed out; resuming video frames");
                self.waiting_for_mode_video_config_until = None;
            }
        }
        if self.operating_mode == OperatingMode::AudioOnly
            || !matches!(
                self.conn_state,
                ConnectionState::Connected | ConnectionState::Streaming
            )
            || self.waiting_for_mode_video_config_until.is_some()
        {
            self.frame_slot.discard();
            self.reset_video_pacer();
            return;
        }

        let qlen = self.frame_slot.len();
        if qlen == 0 {
            self.next_video_present_at = None;
            return;
        }

        let now = Instant::now();
        let is_wifi_transport = self.transport_label.contains("TCP")
            && !self.transport_label.contains("USB")
            && !self.transport_label.contains("ADB");
        let use_pts_pacer = !self.is_loopback_running()
            && (self.operating_mode == OperatingMode::CameraAudio
                || (self.operating_mode == OperatingMode::ScreenMirror && is_wifi_transport));
        let effective_fps = if self.operating_mode == OperatingMode::ScreenMirror {
            60
        } else {
            self.video_fps
        };
        let frame = if use_pts_pacer {
            let Some(pts_us) = self.frame_slot.peek_pts_us() else {
                self.next_video_present_at = None;
                return;
            };
            if pts_us == 0 {
                self.next_video_present_at = None;
                self.frame_slot.take()
            } else {
                let reanchor = match self.pace_anchor_pts_us {
                    None => true,
                    Some(a) => pts_us < a || pts_us.saturating_sub(a) > 250_000,
                };
                if reanchor {
                    let is_screen_wake = self.operating_mode == OperatingMode::ScreenMirror
                        && self.pace_anchor_pts_us.is_some();
                    self.diag_pacer_reanchors = self.diag_pacer_reanchors.saturating_add(1);
                    if is_screen_wake {
                        // Static-screen wake in Wi-Fi Screen Mirror: present the first interactive
                        // frame immediately with zero artificial 90ms freeze, then rebuild a small
                        // ~24ms cushion smoothly for the following scroll frames.
                        self.pace_anchor_pts_us = Some(pts_us);
                        self.pace_anchor_wall = now + Duration::from_millis(24);
                        self.next_video_present_at = None;
                        self.frame_slot.take()
                    } else {
                        let cushion = self.pace_cushion_ms.round().max(16.0) as u64;
                        let due = now + Duration::from_millis(cushion);
                        self.pace_anchor_pts_us = Some(pts_us);
                        self.pace_anchor_wall = due;
                        self.next_video_present_at = Some(due);
                        return;
                    }
                } else {
                let anchor_pts = self.pace_anchor_pts_us.unwrap();
                let target = self.pace_anchor_wall
                    + Duration::from_micros(pts_us.saturating_sub(anchor_pts));
                let frame_ms = if effective_fps >= 50 { 16.67 } else { 33.33 };
                let target_q = ((self.pace_cushion_ms / frame_ms).ceil() as usize).clamp(2, 7);
                if qlen >= target_q + 3 {
                    // Gently catch up (~10% faster) only when buffer exceeds target cushion + 3 frames.
                    let min_step = if effective_fps >= 50 {
                        Duration::from_millis(15)
                    } else {
                        Duration::from_millis(30)
                    };
                    let catchup_due = self.pace_anchor_wall + min_step;
                    if now + Duration::from_micros(500) >= catchup_due {
                        self.diag_pacer_catchups = self.diag_pacer_catchups.saturating_add(1);
                        self.pace_anchor_pts_us = Some(pts_us);
                        self.pace_anchor_wall = now;
                        self.frame_slot.take()
                    } else {
                        self.next_video_present_at = Some(catchup_due);
                        return;
                    }
                } else if now + Duration::from_micros(500) >= target {
                    let mut next_wall = target;
                    if let Some(late) = now.checked_duration_since(target) {
                        if late > Duration::from_millis(24) {
                            // After a severe transport stall, rebuild cushion smoothly instead of burst-dumping.
                            next_wall = now + Duration::from_millis(12);
                        }
                    }
                    self.pace_anchor_pts_us = Some(pts_us);
                    self.pace_anchor_wall = next_wall;
                    self.frame_slot.take()
                } else {
                    self.next_video_present_at = Some(target);
                    return;
                }
                }
            }
        } else {
            self.next_video_present_at = None;
            self.frame_slot.take_latest()
        };

        let Some(frame) = frame else {
            return;
        };
        let Some(renderer) = &mut self.renderer else {
            self.frame_slot.recycle(frame);
            return;
        };

        // Apply per-frame camera orientation atomically with the exact decoded frame so
        // switching Front <-> Back lenses never flips buffered frames from the previous lens.
        if self.operating_mode == OperatingMode::CameraAudio
            && frame.has_frame_orient
            && !self.grade.freeze_frame
        {
            renderer.set_sensor_rotation_steps(((frame.sensor_rot_deg % 360) / 90) as u32);
            renderer.set_front_camera(frame.is_front);
        }

        // Upload Y/UV textures now, and defer the YUV->RGBA pass so the next consumer
        // (Main Window egui pass, Clean Feed blit, or VCam NV12 compute) encodes it in ONE
        // CommandEncoder and ONE queue.submit().
        let recreated = renderer.upload_frame_deferred(&frame, false);
        let has_live_frame = renderer.has_live_frame();
        let backend_name = frame.backend;
        // wgpu::Queue::write_texture copies CPU data synchronously, so `frame` can be recycled immediately.
        self.frame_slot.recycle(frame);

        // Schedule exact wakeup for the next buffered frame if one is already waiting.
        if use_pts_pacer {
            if let (Some(next_pts), Some(anchor_pts)) =
                (self.frame_slot.peek_pts_us(), self.pace_anchor_pts_us)
            {
                if next_pts >= anchor_pts && next_pts.saturating_sub(anchor_pts) <= 250_000 {
                    let next_due = self.pace_anchor_wall
                        + Duration::from_micros(next_pts.saturating_sub(anchor_pts));
                    self.next_video_present_at = Some(next_due);
                } else {
                    self.next_video_present_at = Some(now);
                }
            } else {
                self.next_video_present_at = None;
            }
        }

        let up_now = Instant::now();
        if let Some(prev_up) = self.diag_last_upload_at {
            let up_us = up_now.duration_since(prev_up).as_micros().min(u32::MAX as u128) as u32;
            self.diag_up_max_us = self.diag_up_max_us.max(up_us);
        }
        self.diag_last_upload_at = Some(up_now);
        self.diag_camera_frames = self.diag_camera_frames.saturating_add(1);
        self.diag_upload_count = self.diag_upload_count.saturating_add(1);
        self.last_activity_at = Instant::now();
        self.awaiting_mode_frame = false;
        self.decoder_backend = backend_name.to_string();
        self.frame_count = self.frame_count.wrapping_add(1);
        self.fps_window_frames = self.fps_window_frames.wrapping_add(1);
        self.vcam_dispatch_needed = has_live_frame;
        if has_live_frame {
            self.vcam.set_video_source_active(true);
        }
        let elapsed = self.fps_window_start.elapsed();
        if elapsed >= Duration::from_millis(500) {
            let instant_fps = self.fps_window_frames as f32 / elapsed.as_secs_f32();
            self.measured_fps = if self.measured_fps <= 0.1 {
                instant_fps
            } else {
                self.measured_fps * 0.5 + instant_fps * 0.5
            };
            self.fps_window_frames = 0;
            self.fps_window_start = Instant::now();
        }

        if self.vcam.should_publish_frames() {
            let vcam = &mut self.vcam;
            renderer.poll_and_consume_nv12(|nv12| {
                vcam.write_nv12_frame(
                    nv12.width,
                    nv12.height,
                    nv12.y_plane,
                    nv12.y_stride,
                    nv12.uv_plane,
                    nv12.uv_stride,
                    nv12.timestamp_100ns,
                );
            });
            let ts = self.vcam.timestamp_100ns();
            if renderer.dispatch_nv12_readback(ts) {
                self.diag_vcam_dispatches = self.diag_vcam_dispatches.saturating_add(1);
                self.vcam_dispatch_needed = false;
            }
        } else {
            if renderer.has_in_flight_nv12() {
                renderer.poll_and_consume_nv12(|_| {});
            }
            self.vcam.tick_heartbeat();
        }

        if let Some(main) = &mut self.main_win {
            let cur_gen = renderer.master_generation();
            if recreated || main.registered_master_gen != cur_gen {
                main.egui_renderer.update_egui_texture_from_wgpu_texture(
                    &renderer.device,
                    renderer.master_view(),
                    wgpu::FilterMode::Linear,
                    main.preview_tex_id,
                );
                main.registered_master_gen = cur_gen;
            }
        }
        if self.clean_feed.is_some() {
            let (vw, vh) = renderer.video_dimensions();
            if vw > 0 && vh > 0 {
                let (old_w, old_h) = self.last_cf_aspect;
                let aspect_changed = old_w == 0
                    || old_h == 0
                    || (vw as u64) * (old_h as u64) != (old_w as u64) * (vh as u64);
                if aspect_changed {
                    self.last_cf_aspect = (vw, vh);
                    if let Some(cf) = &self.clean_feed {
                        let (tw, th) = if vw >= vh {
                            let cur_w = cf.window.inner_size().width.clamp(360, 3840) as f64;
                            let nh = (cur_w * vh as f64 / vw as f64).round().max(200.0) as u32;
                            (cur_w as u32, nh)
                        } else {
                            let cur_h = cf.window.inner_size().height.clamp(360, 3840) as f64;
                            let nw = (cur_h * vw as f64 / vh as f64).round().max(200.0) as u32;
                            (nw, cur_h as u32)
                        };
                        let _ = cf.window.request_inner_size(PhysicalSize::new(tw, th));
                    }
                }
            }
            self.request_clean_feed_redraw_paced();
        }
        self.request_main_redraw_for_video();
        self.maybe_log_perf_telemetry();
    }

    fn endpoint_badge_color(kind: EndpointKind, scheme: &M3ColorScheme) -> Color32 {
        match kind {
            EndpointKind::VirtualCable => scheme.success(),
            EndpointKind::Speakers => scheme.info(),
        }
    }

    fn endpoint_kind_label(kind: EndpointKind, s: &Strings) -> &'static str {
        match kind {
            EndpointKind::VirtualCable => s.endpoint_virtual_cable,
            EndpointKind::Speakers => s.endpoint_speakers,
        }
    }

    fn db_to_norm(db: f32) -> f32 {
        ((db + 60.0) / 60.0).clamp(0.0, 1.0)
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
        if let Some(main) = &self.main_win {
            if !main.minimized {
                main.window.request_redraw();
            }
        }
    }

    fn effective_grade(&self) -> ColorGradeParams {
        effective_grade_for_mode(self.operating_mode, self.grade)
    }

    fn apply_grade_and_rerender(&mut self) {
        let effective = self.effective_grade();
        if let Some(renderer) = &mut self.renderer {
            renderer.set_color_grade(effective);
            let recreated = renderer.rerender_master();
            let cur_gen = renderer.master_generation();
            if recreated {
                if let Some(main) = &mut self.main_win {
                    main.egui_renderer.update_egui_texture_from_wgpu_texture(
                        &renderer.device,
                        renderer.master_view(),
                        wgpu::FilterMode::Linear,
                        main.preview_tex_id,
                    );
                    main.registered_master_gen = cur_gen;
                }
            }
            if self.vcam.should_publish_frames() {
                self.vcam_dispatch_needed = true;
            }
        }
        if let Some(cf) = &self.clean_feed {
            cf.window.request_redraw();
        }
        self.request_main_redraw_paced();
        if let Some(cf) = &self.clean_feed {
            let (vw, vh) = self
                .renderer
                .as_ref()
                .map(|r| r.video_dimensions())
                .unwrap_or((0, 0));
            if vw > 0 && vh > 0 {
                let aspect_changed = if self.last_cf_aspect.0 == 0 || self.last_cf_aspect.1 == 0 {
                    true
                } else {
                    let cur_a = vw as f64 / vh as f64;
                    let prev_a = self.last_cf_aspect.0 as f64 / self.last_cf_aspect.1 as f64;
                    (cur_a - prev_a).abs() > 0.01
                };
                if aspect_changed {
                    self.last_cf_aspect = (vw, vh);
                    let (tw, th) = if vw >= vh {
                        let cur_w = cf.window.inner_size().width.clamp(360, 3840) as f64;
                        let nh = (cur_w * vh as f64 / vw as f64).round().max(200.0) as u32;
                        (cur_w as u32, nh)
                    } else {
                        let cur_h = cf.window.inner_size().height.clamp(360, 2160) as f64;
                        let nw = (cur_h * vw as f64 / vh as f64).round().max(200.0) as u32;
                        (nw, cur_h as u32)
                    };
                    let _ = cf.window.request_inner_size(PhysicalSize::new(tw, th));
                }
            }
        }
    }

    fn apply_lut_preset(&mut self, preset: LutPreset) {
        self.selected_lut_preset = preset;
        self.selected_custom_lut = None;
        let lut = Lut3D::from_preset(preset);
        if preset == LutPreset::None {
            self.grade.lut_strength = 0.0;
        } else if self.grade.lut_strength < 0.01 {
            self.grade.lut_strength = 1.0;
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.set_lut_3d(&lut);
        }
        self.apply_grade_and_rerender();
    }

    fn apply_custom_lut(&mut self, path: PathBuf) {
        match load_cube_file(&path) {
            Ok(lut) => {
                self.selected_custom_lut = Some(path);
                if self.grade.lut_strength < 0.01 {
                    self.grade.lut_strength = 1.0;
                }
                if let Some(renderer) = &mut self.renderer {
                    renderer.set_lut_3d(&lut);
                }
                self.apply_grade_and_rerender();
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to load .cube LUT");
                self.show_toast(err);
            }
        }
    }

    fn sync_privacy_and_freeze(&mut self, privacy: bool, freeze: bool) {
        self.vcam.set_privacy_shield(privacy);
        self.vcam.set_freeze_frame(freeze);
        self.grade.privacy_shield = privacy;
        self.grade.freeze_frame = freeze;
        self.apply_grade_and_rerender();
    }

    fn service_vcam_pipeline(&mut self) {
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        if self.vcam.should_publish_frames() {
            let vcam = &mut self.vcam;
            renderer.poll_and_consume_nv12(|nv12| {
                vcam.write_nv12_frame(
                    nv12.width,
                    nv12.height,
                    nv12.y_plane,
                    nv12.y_stride,
                    nv12.uv_plane,
                    nv12.uv_stride,
                    nv12.timestamp_100ns,
                );
            });
            if self.vcam_dispatch_needed
                && self.operating_mode != OperatingMode::AudioOnly
                && renderer.has_live_frame()
            {
                let ts = self.vcam.timestamp_100ns();
                if renderer.dispatch_nv12_readback(ts) {
                    self.diag_vcam_dispatches = self.diag_vcam_dispatches.saturating_add(1);
                    self.vcam_dispatch_needed = false;
                }
            }
            self.vcam.tick_heartbeat();
        } else {
            if renderer.has_in_flight_nv12() {
                renderer.poll_and_consume_nv12(|_| {});
            }
            self.vcam.tick_heartbeat();
        }
    }

    fn render_main_window(&mut self, event_loop: &ActiveEventLoop) {
        let render_start = Instant::now();
        self.service_vcam_pipeline();

        let loopback_running = self.is_loopback_running();
        let audio_lb_running = self.is_audio_loopback_running();
        let scrcpy_lb_running = self.is_scrcpy_loopback_running();
        let cf_open = self.clean_feed.is_some();
        let audio_status = self.audio_out.status();
        let meter = self.audio_meter.load();
        let vcam_enabled = self.vcam.vcam_enabled;
        let vcam_status_badge = self
            .vcam
            .status_badge_for_mode(self.operating_mode == OperatingMode::AudioOnly);
        let vcam_consumers = self.vcam.active_consumers();
        let vcam_frames = self.vcam.published_frames();
        let vcam_os_supported = self.vcam.os_supported;
        let vcam_install_prompt_open = self.vcam_install_prompt_open;
        let mut vcam_prompt_dont_show_again = self.vcam_prompt_dont_show_again;
        let vcam_installing = self.vcam_op_in_progress == Some(VCamOpKind::Install);
        let vcam_uninstalling = self.vcam_op_in_progress == Some(VCamOpKind::Uninstall);
        let vcam_clsid_registered = self.vcam.clsid_registered;
        let vcam_last_error = self.vcam.last_error.clone();
        let vcam_sim_consumer = self.vcam.simulate_consumer;
        let vcam_freeze = self.vcam.freeze_frame;
        let vcam_privacy = self.vcam.privacy_shield;
        let cf_accept_input = self.cf_accept_input;
        let mut listen_port_input = self.listen_port_input.clone();
        let listen_port_error = self.listen_port_error.clone();
        let mut scrcpy_text_input = self.scrcpy_text_input.clone();
        let scrcpy_screen_off = self.scrcpy_screen_off;
        let scrcpy_stay_awake = self.scrcpy_stay_awake;
        let scrcpy_input_sent = self.scrcpy_input_sent;
        let scrcpy_last_event = self.scrcpy_last_event.clone();
        let mut preview_pointer_down = self.preview_pointer_down;
        let mut preview_pinch_center = self.preview_pinch_center;
        let mut preview_pinch_active = self.preview_pinch_active;
        let mut last_preview_touch_uv = self.last_preview_touch_uv;
        let any_modal_open = self.any_modal_open();
        let active_stream_codec = self.active_stream_codec;

        let has_live_frame_now = self.renderer.as_ref().is_some_and(|r| r.has_live_frame());
        let awaiting_mode_frame = self.awaiting_mode_frame;
        let mode_slide_x = self.m3e.mode_slide_offset_px();
        let conn_state_now = self.conn_state;
        let dt = self.last_frame_time.elapsed().as_secs_f32().clamp(0.0, 0.05);
        self.last_frame_time = Instant::now();

        // Update spring targets from live application state before advancing physics.
        self.m3e
            .mute_morph
            .set_target(if self.dsp_cfg.muted { 1.0 } else { 0.0 });
        self.m3e
            .vcam_morph
            .set_target(if vcam_enabled { 1.0 } else { 0.0 });
        self.m3e
            .cf_morph
            .set_target(if cf_open { 1.0 } else { 0.0 });
        self.m3e.brand_morph.set_target(
            if self.conn_state == ConnectionState::Streaming {
                1.0
            } else {
                0.0
            },
        );
        if self.operating_mode == OperatingMode::AudioOnly {
            self.m3e
                .vu_rms_spring
                .set_target(Self::db_to_norm(meter.rms_dbfs));
            self.m3e
                .vu_peak_spring
                .set_target(Self::db_to_norm(meter.peak_dbfs));
        } else {
            self.m3e.vu_rms_spring.snap(0.0);
            self.m3e.vu_peak_spring.snap(0.0);
        }

        let live_video = has_live_frame_now
            && self.operating_mode != OperatingMode::AudioOnly
            && self.conn_state == ConnectionState::Streaming;
        let toolbar_should_show = !live_video
            || self.m3e.toolbar_pinned
            || self.m3e.toolbar_hovered
            || self.m3e.last_pointer_activity.elapsed()
                < Duration::from_millis(TOOLBAR_AUTOHIDE_MS);
        self.m3e
            .toolbar_reveal
            .set_target(if toolbar_should_show { 1.0 } else { 0.0 });

        let springs_active = self.m3e.advance_springs(dt);

        let (Some(main), Some(renderer)) = (&mut self.main_win, &mut self.renderer) else {
            return;
        };
        if main.minimized || main.surface_config.width == 0 || main.surface_config.height == 0 {
            return;
        }

        if self.applied_scheme != self.m3e.scheme {
            apply_m3e_visuals(&main.egui_ctx, &self.m3e.scheme);
            self.applied_scheme = self.m3e.scheme;
        }

        // Always keep egui's registered preview texture in sync with VideoRenderer::master_view()
        // even if set_sensor_rotation_steps() or another pass recreated master_tex earlier.
        let cur_master_gen = renderer.master_generation();
        if main.registered_master_gen != cur_master_gen {
            main.egui_renderer.update_egui_texture_from_wgpu_texture(
                &renderer.device,
                renderer.master_view(),
                wgpu::FilterMode::Linear,
                main.preview_tex_id,
            );
            main.registered_master_gen = cur_master_gen;
        }

        // Schedule next frame only when UI motion or AudioOnly VU meter requires it.
        // VCam polling runs inside about_to_wait() via service_vcam_pipeline() and must not wake UI repaints.
        if springs_active {
            main.egui_ctx.request_repaint_after(Duration::from_millis(16));
        } else if self.operating_mode == OperatingMode::AudioOnly || audio_lb_running {
            main.egui_ctx.request_repaint_after(Duration::from_millis(33));
        }

        let (vid_w, vid_h) = renderer.video_dimensions();
        let has_live_frame = renderer.has_live_frame();
        let adapter_name = renderer.adapter_info.name.clone();
        let adapter_backend = format!("{:?}", renderer.adapter_info.backend);
        let presentation_system = renderer.presentation_system;
        let portable = self.config.portable;
        let conn_state = self.conn_state;
        let device_name = self.device_name.clone();
        let transport_label = self.transport_label.clone();
        let decoder_backend = self.decoder_backend.clone();
        let status_detail = crate::m3e_ui::localize_detail(self.m3e.lang, &self.status_detail);
        let frame_count = self.frame_count;
        let measured_fps = self.measured_fps;
        let rx_bitrate_kbps = self.rx_bitrate_kbps;
        let listen_port = self.config.listen_port;
        let preview_tex_id = main.preview_tex_id;
        let brand_logo_tex_id = main.brand_logo_tex_id;
        let current_mode = self.operating_mode;
        let active_audio_cfg = self.active_audio_cfg;
        let endpoints = self.endpoints.clone();
        let is_maximized = main.window.is_maximized();
        let scheme = self.m3e.scheme;
        let m3e_ref = &self.m3e;

        let cf_always_on_top = self.cf_always_on_top;
        let mut dsp_cfg = self.dsp_cfg;
        let use_opus_loopback = self.use_opus_loopback;
        let mut self_monitor_enabled = self.self_monitor_enabled;
        let mut selected_endpoint_id = self.selected_endpoint_id.clone();
        let devices_snap = self.devices.devices().to_vec();
        let active_device_id = self.devices.active_id();
        let demo_device_active = devices_snap.iter().any(|d| d.is_simulated);
        let grade = self.grade;
        let selected_lut_preset = self.selected_lut_preset;
        let custom_luts = self.custom_luts.clone();
        let selected_custom_lut = self.selected_custom_lut.clone();
        let selected_lens = self.selected_lens;
        let torch_enabled = self.torch_enabled;
        let zoom_ratio = self.zoom_ratio;
        let ev_comp = self.ev_comp;
        let show_telemetry_hud = self.show_telemetry_hud;
        let telemetry = self.telemetry.clone();
        let thermal_guard_enabled = self.thermal_guard.enabled;
        let focus_reticle = self.focus_reticle;
        let toast_active = self.toast.clone();

        // UI actions collected during immediate-mode pass
        let mut titlebar_actions = TitlebarActions::default();
        let mut empty_actions = EmptyStateActions::default();
        let mut toolbar_actions = FloatingToolbarActions::default();
        let mut drawer_actions = SettingsDrawerActions::default();
        let mut qr_actions = QrModalActions::default();
        let mut vcam_modal_actions = VCamInstallModalActions::default();
        let mut debug_actions = DebugOverlayActions::default();
        let mut mute_toggled = false;
        let mut toggle_dev_mode = false;
        let mut dsp_changed = false;
        let mut endpoint_changed = false;
        let mut self_monitor_changed = false;
        let mut refresh_devices = false;
        let codec_changed = false;
        let mut focus_tap: Option<(f32, f32)> = None;
        let mut focus_reticle_expired = false;
        let mut toast_expired = false;
        enum PendingInputAction {
            Key(KeyCodeEvent),
            Text(String),
        }
        let mut sys_ctrl_actions: Vec<SystemControlEvent> = Vec::new();
        let mut touch_actions: Vec<(TouchAction, i64, f32, f32)> = Vec::new();
        let mut scroll_actions: Vec<ScrollEvent> = Vec::new();
        let mut input_actions: Vec<PendingInputAction> = Vec::new();
        let mut preview_canvas_rect: Option<Rect> = None;

        let camera_caps_ref = self.camera_caps.as_ref();
        let active_camera_id = self.active_camera_id.clone();
        let video_width = self.video_width;
        let video_height = self.video_height;
        let video_fps = self.video_fps;
        let video_bitrate_kbps = self.video_bitrate_kbps;
        let video_codec = self.video_codec;
        let host_supports_hevc = self.host_supports_hevc;
        let usb_hint_banner = self.usb_hint_banner.clone();
        let is_local_loopback = loopback_running || audio_lb_running || scrcpy_lb_running;
        let lost_silence = if conn_state == ConnectionState::Streaming
            && !vcam_freeze
            && !is_local_loopback
        {
            self.last_activity_at.elapsed()
        } else {
            Duration::ZERO
        };
        let conn_lost_remaining_secs: Option<u64> = if lost_silence >= Duration::from_secs(2) {
            Some(5u64.saturating_sub(lost_silence.as_secs().saturating_sub(2)).max(1))
        } else {
            None
        };
        let mut disconnect_now = false;

        let selected_endpoint_id_snap = selected_endpoint_id.clone();
        let drawer_input = SettingsDrawerInput {
            current_mode,
            vid_w,
            vid_h,
            vcam_enabled,
            vcam_freeze,
            vcam_privacy,
            vcam_sim_consumer,
            vcam_status_badge,
            vcam_consumers,
            vcam_frames,
            vcam_os_supported,
            vcam_clsid_registered,
            vcam_installing,
            vcam_uninstalling,
            vcam_last_error: vcam_last_error.as_deref(),
            cf_open,
            cf_always_on_top,
            cf_accept_input,
            scrcpy_stay_awake,
            scrcpy_screen_off,
            scrcpy_input_sent,
            scrcpy_last_event: &scrcpy_last_event,
            loopback_running,
            audio_lb_running,
            scrcpy_lb_running,
            adapter_name: &adapter_name,
            adapter_backend: &adapter_backend,
            decoder_backend: &decoder_backend,
            measured_fps,
            frame_count,
            listen_port,
            listen_port_error: listen_port_error.as_deref(),
            portable,
            transport_label: &transport_label,
            status_detail: &status_detail,
            audio_status: &audio_status,
            active_audio_cfg,
            grade,
            selected_lut_preset,
            custom_luts: &custom_luts,
            selected_custom_lut: selected_custom_lut.as_ref(),
            selected_lens,
            torch_enabled,
            zoom_ratio,
            ev_comp,
            show_telemetry_hud,
            telemetry: &telemetry,
            thermal_guard_enabled,
            demo_device_active,
            camera_caps: camera_caps_ref,
            active_camera_id: &active_camera_id,
            video_width,
            video_height,
            video_fps,
            video_bitrate_kbps,
            video_codec,
            host_supports_hevc,
            dsp_cfg,
            self_monitor_enabled,
            screen_audio_to_speakers: self.screen_audio_to_speakers,
            endpoints: &endpoints,
            selected_endpoint_id: selected_endpoint_id_snap.as_deref(),
        };

        let raw_input = main.egui_state.take_egui_input(main.window.as_ref());
        let full_output = main.egui_ctx.run_ui(raw_input, |ui| {
            let root_rect = ui.max_rect();
            let s = strings(m3e_ref.lang);

            // Update cursor icon when hovering the 6px frameless resize border.
            if !is_maximized {
                if let Some(hover_pos) = ui.ctx().input(|i| i.pointer.hover_pos()) {
                    if let Some(dir) = Self::compute_resize_direction(
                        (hover_pos.x - root_rect.min.x, hover_pos.y - root_rect.min.y),
                        root_rect.width(),
                        root_rect.height(),
                        RESIZE_BORDER_LOGICAL_PX,
                    ) {
                        ui.ctx().set_cursor_icon(Self::resize_cursor_icon(dir));
                    }
                }
            }

            // Global shortcuts: Ctrl+M toggles Mute Mic, Ctrl+Shift+Alt+D toggles Diagnostics, Escape closes overlays.
            if ui.ctx().input_mut(|i| i.consume_shortcut(&MUTE_SHORTCUT)) {
                dsp_cfg.muted = !dsp_cfg.muted;
                mute_toggled = true;
            }
            if ui.ctx().input_mut(|i| i.consume_shortcut(&DEV_DIAG_SHORTCUT)) {
                toggle_dev_mode = true;
            }
            if ui.ctx().input(|i| i.key_pressed(Key::Escape)) {
                if m3e_ref.debug_overlay_open {
                    debug_actions.close = true;
                } else if vcam_install_prompt_open && !vcam_installing && !vcam_uninstalling {
                    vcam_modal_actions.dismiss = true;
                } else if m3e_ref.qr_modal_open {
                    qr_actions.close = true;
                } else if m3e_ref.settings_drawer_open {
                    drawer_actions.close = true;
                }
            }

            // 1. SINGLE Unified Frameless Material 3 Expressive Top Bar (fixed 52 px)
            Panel::top("gubcam_titlebar")
                .exact_size(52.0)
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(scheme.surface_container_low)
                        .inner_margin(Margin::symmetric(14, 9))
                        .stroke(Stroke::NONE),
                )
                .show(ui, |ui| {
                    titlebar_actions = draw_frameless_titlebar(
                        ui,
                        m3e_ref,
                        current_mode,
                        conn_state,
                        &device_name,
                        &devices_snap,
                        active_device_id,
                        is_maximized,
                        brand_logo_tex_id,
                    );
                });

            // 2. Central Stage (NO second top bar, NO permanent bottom slab)
            if current_mode == OperatingMode::AudioOnly {
                let is_audio_connected = matches!(
                    conn_state_now,
                    ConnectionState::Connected | ConnectionState::Streaming
                );
                let is_audio_connecting = conn_state_now == ConnectionState::Connecting;

                CentralPanel::default()
                    .frame(
                        Frame::new()
                            .fill(scheme.surface_container_lowest)
                            .inner_margin(Margin::symmetric(24, 20)),
                    )
                    .show(ui, |ui| {
                        if !is_audio_connected && !is_audio_connecting {
                            empty_actions = draw_empty_state_card(
                                ui,
                                m3e_ref,
                                brand_logo_tex_id,
                                usb_hint_banner.as_deref(),
                            );
                        } else if is_audio_connecting {
                            let avail_rect = ui.available_rect_before_wrap();
                            let card_size = Vec2::new(360.0, 190.0);
                            let card_rect = Rect::from_center_size(
                                avail_rect.center() + Vec2::new(mode_slide_x, 0.0),
                                card_size,
                            );
                            ui.painter().rect(
                                card_rect,
                                CornerRadius::same(26),
                                scheme.surface_container_low,
                                Stroke::NONE,
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().text(
                                card_rect.center() + Vec2::new(0.0, -14.0),
                                Align2::CENTER_CENTER,
                                s.switching_audio,
                                FontId::proportional(17.0),
                                scheme.on_surface,
                            );
                            let t = ui.ctx().input(|i| i.time) as f32;
                            ui.ctx().request_repaint_after(Duration::from_millis(16));
                            let cx = card_rect.center().x;
                            let cy = card_rect.center().y + 24.0;
                            for i in 0..3 {
                                let phase = ((t * 5.0) - i as f32 * 0.85).sin() * 0.5 + 0.5;
                                let r = 4.0 + phase * 3.0;
                                ui.painter().circle_filled(
                                    Pos2::new(cx + (i as f32 - 1.0) * 18.0, cy),
                                    r,
                                    with_alpha(scheme.primary, 0.30 + 0.70 * phase),
                                );
                            }
                        } else {
                        egui::ScrollArea::vertical()
                            .id_salt("gubcam_audio_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let avail_w = ui.available_width();
                                let col_w = 660.0_f32.min(avail_w.max(300.0));
                                let pad_x = ((avail_w - col_w) * 0.5 + mode_slide_x).max(0.0);

                                ui.horizontal(|ui| {
                                    ui.add_space(pad_x);
                                    ui.vertical(|ui| {
                                        ui.set_width(col_w);
                                        ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);

                                        let card_frame = Frame::new()
                                            .fill(scheme.surface_container_low)
                                            .corner_radius(CornerRadius::same(22))
                                            .inner_margin(Margin::symmetric(20, 14))
                                            .stroke(Stroke::NONE);

                                        // ── Card 1: Hero Mic Card ──
                                        card_frame.show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(s.audio_mic_title)
                                                        .size(18.0)
                                                        .strong()
                                                        .color(scheme.on_surface),
                                                );

                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        let badge_col = Self::endpoint_badge_color(
                                                            audio_status.endpoint_kind,
                                                            &scheme,
                                                        );
                                                        let ep_raw = if audio_status
                                                            .endpoint_name
                                                            .is_empty()
                                                            || audio_status.endpoint_name
                                                                == "Initializing..."
                                                        {
                                                            Self::endpoint_kind_label(
                                                                audio_status.endpoint_kind,
                                                                s,
                                                            )
                                                            .to_string()
                                                        } else if audio_status
                                                            .endpoint_name
                                                            .chars()
                                                            .count()
                                                            <= 34
                                                        {
                                                            audio_status.endpoint_name.clone()
                                                        } else {
                                                            let prefix: String = audio_status
                                                                .endpoint_name
                                                                .chars()
                                                                .take(33)
                                                                .collect();
                                                            format!(
                                                                "{}…",
                                                                prefix.trim_end_matches([' ', '('])
                                                            )
                                                        };
                                                        let pill_txt = format!(
                                                            "{} • {:.0} {}",
                                                            ep_raw,
                                                            audio_status.latency_ms,
                                                            s.audio_ms_unit
                                                        );
                                                        Frame::new()
                                                            .fill(scheme.surface_container_high)
                                                            .corner_radius(CornerRadius::same(13))
                                                            .inner_margin(Margin::symmetric(10, 4))
                                                            .show(ui, |ui| {
                                                                ui.horizontal(|ui| {
                                                                    ui.spacing_mut().item_spacing.x =
                                                                        6.0;
                                                                    let (dot_r, _) =
                                                                        ui.allocate_exact_size(
                                                                            Vec2::splat(7.0),
                                                                            Sense::hover(),
                                                                        );
                                                                    ui.painter().circle_filled(
                                                                        dot_r.center(),
                                                                        3.4,
                                                                        badge_col,
                                                                    );
                                                                    ui.label(
                                                                        RichText::new(pill_txt)
                                                                            .size(12.0)
                                                                            .color(
                                                                                scheme.on_surface_variant,
                                                                            ),
                                                                    );
                                                                });
                                                            });
                                                    },
                                                );
                                            });

                                            ui.add_space(10.0);

                                            ui.horizontal(|ui| {
                                                let vad_voice = !dsp_cfg.muted
                                                    && (meter.gate_open
                                                        || meter.vad_prob >= dsp_cfg.vad_threshold);
                                                draw_vad_badge(ui, vad_voice, &scheme, s);

                                                if dsp_cfg.muted {
                                                    Frame::new()
                                                        .fill(scheme.error_container)
                                                        .corner_radius(CornerRadius::same(14))
                                                        .inner_margin(Margin::symmetric(10, 4))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                RichText::new(
                                                                    s.audio_mic_muted_badge,
                                                                )
                                                                .size(12.0)
                                                                .strong()
                                                                .color(scheme.on_error_container),
                                                            );
                                                        });
                                                }

                                                if meter.clipped {
                                                    Frame::new()
                                                        .fill(scheme.error)
                                                        .corner_radius(CornerRadius::same(12))
                                                        .inner_margin(Margin::symmetric(8, 3))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                RichText::new(s.vu_clip)
                                                                    .strong()
                                                                    .size(11.0)
                                                                    .color(scheme.on_error),
                                                            );
                                                        });
                                                }
                                            });

                                            ui.add_space(10.0);
                                            draw_expressive_vu_meter(
                                                ui,
                                                &meter,
                                                m3e_ref.vu_rms_spring.position,
                                                m3e_ref.vu_peak_spring.position,
                                                &scheme,
                                                24.0,
                                                true,
                                            );

                                            ui.add_space(14.0);
                                            ui.horizontal(|ui| {
                                                let btn_text = if dsp_cfg.muted {
                                                    s.audio_unmute_btn
                                                } else {
                                                    s.audio_mute_btn
                                                };
                                                let (btn_bg, btn_fg) = if dsp_cfg.muted {
                                                    (
                                                        scheme.error_container,
                                                        scheme.on_error_container,
                                                    )
                                                } else {
                                                    (scheme.primary, scheme.on_primary)
                                                };
                                                let mute_r = ui.add(
                                                    egui::Button::new(
                                                        RichText::new(btn_text)
                                                            .size(13.5)
                                                            .strong()
                                                            .color(btn_fg),
                                                    )
                                                    .fill(btn_bg)
                                                    .stroke(Stroke::NONE)
                                                    .corner_radius(CornerRadius::same(21))
                                                    .min_size(Vec2::new(210.0, 42.0)),
                                                );
                                                mute_r.widget_info(|| {
                                                    WidgetInfo::selected(
                                                        Role::Button,
                                                        true,
                                                        dsp_cfg.muted,
                                                        btn_text,
                                                    )
                                                });
                                                if mute_r.clicked() {
                                                    dsp_cfg.muted = !dsp_cfg.muted;
                                                    mute_toggled = true;
                                                }

                                                ui.add_space(8.0);
                                                ui.label(
                                                    RichText::new(s.audio_shortcut_hint)
                                                        .size(12.0)
                                                        .color(scheme.on_surface_variant),
                                                );
                                            });
                                        });

                                        // ── Card 2: Обработка звука ──
                                        card_frame.show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            ui.label(
                                                RichText::new(s.audio_processing_title)
                                                    .size(15.0)
                                                    .strong()
                                                    .color(scheme.on_surface),
                                            );
                                            ui.add_space(6.0);

                                            if draw_m3e_switch(
                                                ui,
                                                &scheme,
                                                &mut dsp_cfg.rnnoise_enabled,
                                                s.audio_rnnoise,
                                                s.audio_rnnoise,
                                            ) {
                                                dsp_changed = true;
                                            }
                                            if draw_m3e_switch(
                                                ui,
                                                &scheme,
                                                &mut dsp_cfg.noise_gate_enabled,
                                                s.audio_noise_gate,
                                                s.audio_noise_gate,
                                            ) {
                                                dsp_changed = true;
                                            }
                                            if draw_m3e_switch(
                                                ui,
                                                &scheme,
                                                &mut dsp_cfg.limiter_enabled,
                                                s.audio_limiter,
                                                s.audio_limiter,
                                            ) {
                                                dsp_changed = true;
                                            }
                                            if draw_m3e_switch(
                                                ui,
                                                &scheme,
                                                &mut self_monitor_enabled,
                                                s.audio_self_monitor,
                                                s.audio_self_monitor,
                                            ) {
                                                self_monitor_changed = true;
                                            }

                                            ui.add_space(6.0);
                                            ui.separator();
                                            ui.add_space(8.0);

                                            let slider_w = (ui.available_width() - 210.0).max(160.0);
                                            ui.spacing_mut().slider_width = slider_w;

                                            ui.horizontal(|ui| {
                                                ui.add_sized(
                                                    Vec2::new(145.0, 22.0),
                                                    egui::Label::new(
                                                        RichText::new(s.audio_gain)
                                                            .size(13.0)
                                                            .color(scheme.on_surface),
                                                    ),
                                                );
                                                let gain_resp = ui.add(
                                                    Slider::new(&mut dsp_cfg.gain_db, -20.0..=24.0)
                                                        .suffix(format!(" {}", s.audio_db_unit))
                                                        .fixed_decimals(1),
                                                );
                                                gain_resp.widget_info(|| {
                                                    WidgetInfo::slider(
                                                        true,
                                                        dsp_cfg.gain_db as f64,
                                                        s.audio_gain,
                                                    )
                                                });
                                                if gain_resp.changed() {
                                                    dsp_changed = true;
                                                }
                                            });

                                            ui.add_space(6.0);
                                            ui.horizontal(|ui| {
                                                ui.add_sized(
                                                    Vec2::new(145.0, 22.0),
                                                    egui::Label::new(
                                                        RichText::new(s.audio_vad_threshold)
                                                            .size(13.0)
                                                            .color(scheme.on_surface),
                                                    ),
                                                );
                                                let vad_resp = ui.add(
                                                    Slider::new(
                                                        &mut dsp_cfg.vad_threshold,
                                                        0.0..=0.95,
                                                    )
                                                    .fixed_decimals(2),
                                                );
                                                vad_resp.widget_info(|| {
                                                    WidgetInfo::slider(
                                                        true,
                                                        dsp_cfg.vad_threshold as f64,
                                                        s.audio_vad_threshold,
                                                    )
                                                });
                                                if vad_resp.changed() {
                                                    dsp_changed = true;
                                                }
                                            });
                                        });

                                        // ── Card 3: Вывод и кодек ──
                                        card_frame.show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            ui.label(
                                                RichText::new(s.audio_output_codec_title)
                                                    .size(15.0)
                                                    .strong()
                                                    .color(scheme.on_surface),
                                            );
                                            ui.add_space(8.0);

                                            ui.label(
                                                RichText::new(s.audio_output_device)
                                                    .size(12.0)
                                                    .color(scheme.on_surface_variant),
                                            );
                                            ui.add_space(4.0);

                                            ui.horizontal(|ui| {
                                                let selected_label = match &selected_endpoint_id {
                                                    None => s.audio_output_auto.to_string(),
                                                    Some(id) => endpoints
                                                        .iter()
                                                        .find(|e| &e.id == id)
                                                        .map(|e| {
                                                            format!(
                                                                "[{}] {}",
                                                                Self::endpoint_kind_label(
                                                                    e.kind, s
                                                                ),
                                                                e.name
                                                            )
                                                        })
                                                        .unwrap_or_else(|| {
                                                            s.audio_output_offline.to_string()
                                                        }),
                                                };

                                                let combo_w =
                                                    (ui.available_width() - 122.0).clamp(180.0, 460.0);
                                                let combo_resp =
                                                    ComboBox::from_id_salt("audio_endpoint_combo")
                                                        .width(combo_w)
                                                        .selected_text(selected_label)
                                                        .show_ui(ui, |ui| {
                                                            let auto_resp = ui.selectable_value(
                                                                &mut selected_endpoint_id,
                                                                None,
                                                                s.audio_output_auto,
                                                            );
                                                            if auto_resp.changed() {
                                                                endpoint_changed = true;
                                                            }
                                                            for ep in &endpoints {
                                                                let suffix = if ep.is_default {
                                                                    format!(
                                                                        " {}",
                                                                        s.audio_default_suffix
                                                                    )
                                                                } else {
                                                                    String::new()
                                                                };
                                                                let text = format!(
                                                                    "[{}] {}{}",
                                                                    Self::endpoint_kind_label(
                                                                        ep.kind, s
                                                                    ),
                                                                    ep.name,
                                                                    suffix
                                                                );
                                                                let r = ui.selectable_value(
                                                                    &mut selected_endpoint_id,
                                                                    Some(ep.id.clone()),
                                                                    text,
                                                                );
                                                                if r.changed() {
                                                                    endpoint_changed = true;
                                                                }
                                                            }
                                                        });
                                                combo_resp.response.widget_info(|| {
                                                    WidgetInfo::labeled(
                                                        Role::ComboBox,
                                                        true,
                                                        s.audio_output_device,
                                                    )
                                                });

                                                let ref_resp = ui.add(
                                                    egui::Button::new(
                                                        RichText::new(s.audio_refresh)
                                                            .size(12.5)
                                                            .color(scheme.on_secondary_container),
                                                    )
                                                    .fill(scheme.secondary_container)
                                                    .stroke(Stroke::NONE)
                                                    .corner_radius(CornerRadius::same(14))
                                                    .min_size(Vec2::new(108.0, 28.0)),
                                                );
                                                ref_resp.widget_info(|| {
                                                    WidgetInfo::labeled(
                                                        Role::Button,
                                                        true,
                                                        s.audio_refresh,
                                                    )
                                                });
                                                if ref_resp.clicked() {
                                                    refresh_devices = true;
                                                }
                                            });
                                            if !endpoints
                                                .iter()
                                                .any(|e| e.kind == EndpointKind::VirtualCable)
                                            {
                                                ui.add_space(6.0);
                                                ui.label(
                                                    RichText::new(s.tip_vac_install)
                                                        .size(11.0)
                                                        .color(scheme.on_surface_variant),
                                                );
                                            }

                                            ui.add_space(12.0);
                                            let is_usb_audio = transport_label.contains("USB")
                                                || transport_label.contains("ADB");
                                            let auto_codec_lbl = if is_usb_audio {
                                                s.audio_codec_auto_pcm
                                            } else {
                                                s.audio_codec_auto_opus
                                            };
                                            let _ = codec_changed;
                                            let _ = use_opus_loopback;
                                            Frame::new()
                                                .fill(scheme.surface_container_high)
                                                .corner_radius(CornerRadius::same(14))
                                                .inner_margin(Margin::symmetric(12, 6))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(auto_codec_lbl)
                                                            .size(12.0)
                                                            .color(scheme.on_surface_variant),
                                                    );
                                                });
                                        });
                                    });
                                });
                            });
                        }
                    });
            } else {
                // Always-visible, non-overlapping bottom dock panel (only when a live frame is active)
                if has_live_frame {
                    Panel::bottom("gubcam_bottom_dock")
                        .frame(
                            Frame::new()
                                .fill(scheme.surface_container_lowest)
                                .inner_margin(Margin::symmetric(14, 10))
                                .stroke(Stroke::NONE),
                        )
                        .show(ui, |ui| {
                            toolbar_actions = draw_bottom_dock(
                                ui,
                                m3e_ref,
                                current_mode,
                                dsp_cfg.muted,
                                vcam_privacy,
                                cf_open,
                                scrcpy_stay_awake,
                                camera_caps_ref,
                                &active_camera_id,
                                video_width,
                                video_height,
                                video_fps,
                                video_bitrate_kbps,
                                video_codec,
                            );
                        });
                }

                CentralPanel::default()
                    .frame(
                        Frame::new()
                            .fill(scheme.surface_container_lowest)
                            .inner_margin(Margin::same(20)),
                    )
                    .show(ui, |ui| {
                        let is_busy_transition = matches!(
                            conn_state_now,
                            ConnectionState::Connecting
                                | ConnectionState::Connected
                                | ConnectionState::Streaming
                        );
                        if !has_live_frame && is_busy_transition {
                            let avail_rect = ui.available_rect_before_wrap();
                            let card_size = Vec2::new(360.0, 190.0);
                            let card_rect = Rect::from_center_size(
                                avail_rect.center() + Vec2::new(mode_slide_x, 0.0),
                                card_size,
                            );
                            ui.painter().rect(
                                card_rect,
                                CornerRadius::same(26),
                                scheme.surface_container_low,
                                Stroke::NONE,
                                egui::StrokeKind::Inside,
                            );
                            let label = if current_mode == OperatingMode::ScreenMirror {
                                s.switching_screen
                            } else {
                                s.switching_camera
                            };
                            ui.painter().text(
                                card_rect.center() + Vec2::new(0.0, -14.0),
                                Align2::CENTER_CENTER,
                                label,
                                FontId::proportional(17.0),
                                scheme.on_surface,
                            );
                            let t = ui.ctx().input(|i| i.time) as f32;
                            ui.ctx().request_repaint_after(Duration::from_millis(16));
                            let cx = card_rect.center().x;
                            let cy = card_rect.center().y + 24.0;
                            for i in 0..3 {
                                let phase = ((t * 5.0) - i as f32 * 0.85).sin() * 0.5 + 0.5;
                                let r = 4.0 + phase * 3.0;
                                ui.painter().circle_filled(
                                    Pos2::new(cx + (i as f32 - 1.0) * 18.0, cy),
                                    r,
                                    with_alpha(scheme.primary, 0.30 + 0.70 * phase),
                                );
                            }
                        } else if !has_live_frame {
                            empty_actions = draw_empty_state_card(
                                ui,
                                m3e_ref,
                                brand_logo_tex_id,
                                usb_hint_banner.as_deref(),
                            );
                        } else {
                            preview_canvas_rect = Some(ui.max_rect());
                            let avail = ui.available_size();
                            let src_aspect = (vid_w.max(1) as f32) / (vid_h.max(1) as f32);
                            let mut draw_w = avail.x.max(1.0);
                            let mut draw_h = draw_w / src_aspect;
                            if draw_h > avail.y.max(1.0) {
                                draw_h = avail.y.max(1.0);
                                draw_w = draw_h * src_aspect;
                            }
                            let draw_size = Vec2::new(draw_w, draw_h);
                            let avail_rect = ui.available_rect_before_wrap();
                            let video_rect = Rect::from_center_size(
                                avail_rect.center() + Vec2::new(mode_slide_x, 0.0),
                                draw_size,
                            );

                            {
                                let img = Image::new(egui::load::SizedTexture::new(
                                    preview_tex_id,
                                    draw_size,
                                ))
                                .fit_to_exact_size(draw_size)
                                .corner_radius(CornerRadius::same(20))
                                .sense(if current_mode == OperatingMode::ScreenMirror {
                                    Sense::click_and_drag()
                                } else {
                                    Sense::click()
                                });
                                let resp = ui.put(video_rect, img);
                                if awaiting_mode_frame && current_mode == OperatingMode::CameraAudio
                                {
                                    ui.painter().rect_filled(
                                        resp.rect,
                                        CornerRadius::same(20),
                                        with_alpha(Color32::BLACK, 0.28),
                                    );
                                    let g = ui.painter().layout_no_wrap(
                                        s.switching_camera.to_string(),
                                        FontId::proportional(13.5),
                                        scheme.on_surface,
                                    );
                                    let pill = Rect::from_center_size(
                                        resp.rect.center(),
                                        Vec2::new(g.size().x + 28.0, 32.0),
                                    );
                                    ui.painter().rect_filled(
                                        pill,
                                        CornerRadius::same(16),
                                        with_alpha(scheme.surface_container_high, 0.90),
                                    );
                                    ui.painter().text(
                                        pill.center(),
                                        Align2::CENTER_CENTER,
                                        s.switching_camera,
                                        FontId::proportional(13.5),
                                        scheme.on_surface,
                                    );
                                }
                                resp.widget_info(|| {
                                    WidgetInfo::labeled(
                                        Role::Image,
                                        true,
                                        format!("{} {vid_w}×{vid_h}", s.preview_live_a11y),
                                    )
                                });

                                // Click-to-focus in CameraAudio mode
                                if current_mode == OperatingMode::CameraAudio
                                    && !any_modal_open
                                    && resp.clicked()
                                {
                                    if let Some(pos) = resp.interact_pointer_pos() {
                                        let nx = ((pos.x - resp.rect.min.x)
                                            / resp.rect.width().max(1.0))
                                        .clamp(0.0, 1.0);
                                        let ny = ((pos.y - resp.rect.min.y)
                                            / resp.rect.height().max(1.0))
                                        .clamp(0.0, 1.0);
                                        focus_tap = Some((nx, ny));
                                    }
                                }

                                // Draw brief fading click-to-focus reticle
                                if let Some((norm_uv, clicked_at)) = focus_reticle {
                                    if !draw_focus_reticle(
                                        ui.painter(),
                                        resp.rect,
                                        norm_uv,
                                        clicked_at,
                                        &scheme,
                                    ) {
                                        focus_reticle_expired = true;
                                    } else {
                                        ui.ctx().request_repaint_after(Duration::from_millis(16));
                                    }
                                }

                                // Unified top-left telemetry HUD pill (completely hidden when disabled in Settings)
                                let mut next_pill_x = resp.rect.min.x + 14.0;
                                if show_telemetry_hud {
                                    let eff_kbps = if rx_bitrate_kbps > 0 {
                                        rx_bitrate_kbps
                                    } else {
                                        telemetry.bitrate_kbps
                                    };
                                    let codec_tag = match active_stream_codec {
                                        VideoCodec::Hevc => "HEVC",
                                        _ => "H.264",
                                    };
                                    let mut badge_text = format!(
                                        "{vid_w}×{vid_h} · {:.0} FPS · {codec_tag}",
                                        measured_fps
                                    );
                                    if eff_kbps > 0 {
                                        if eff_kbps >= 1000 {
                                            badge_text.push_str(&format!(
                                                " · {:.1} Mbps",
                                                eff_kbps as f32 / 1000.0
                                            ));
                                        } else {
                                            badge_text.push_str(&format!(" · {eff_kbps} kbps"));
                                        }
                                    }
                                    badge_text.push_str(&format!(
                                        " · RTT {:.0} {}",
                                        telemetry.rtt_ms, s.audio_ms_unit
                                    ));
                                    if let Some(bat) = telemetry.battery_pct {
                                        badge_text.push_str(&format!(" · {bat}%"));
                                    }
                                    if let Some(temp) = telemetry.phone_temp_c {
                                        badge_text.push_str(&format!(" · {temp:.1}°C"));
                                    }
                                    let galley = ui.painter().layout_no_wrap(
                                        badge_text.clone(),
                                        FontId::proportional(11.5),
                                        scheme.on_surface,
                                    );
                                    let pill_rect = Rect::from_min_size(
                                        Pos2::new(avail_rect.min.x + 14.0, avail_rect.min.y + 14.0),
                                        Vec2::new(galley.size().x + 18.0, 24.0),
                                    );
                                    ui.painter().rect_filled(
                                        pill_rect,
                                        CornerRadius::same(12),
                                        with_alpha(scheme.surface_container_high, 0.80),
                                    );
                                    ui.painter().text(
                                        pill_rect.center(),
                                        Align2::CENTER_CENTER,
                                        badge_text,
                                        FontId::proportional(11.5),
                                        scheme.on_surface,
                                    );
                                    next_pill_x = pill_rect.max.x + 8.0;
                                }

                                // Optional amber thermal throttle badge when HUD is active
                                if show_telemetry_hud
                                    && telemetry.throttle_level != ThrottleLevel::Normal
                                {
                                    let th_text = match telemetry.throttle_level {
                                        ThrottleLevel::Moderate => s.thermal_moderate,
                                        ThrottleLevel::Severe => s.thermal_severe,
                                        ThrottleLevel::Normal => s.thermal_normal,
                                    };
                                    let th_col = match telemetry.throttle_level {
                                        ThrottleLevel::Severe => scheme.error,
                                        _ => scheme.warning(),
                                    };
                                    let th_g = ui.painter().layout_no_wrap(
                                        th_text.to_string(),
                                        FontId::proportional(11.0),
                                        th_col,
                                    );
                                    let th_rect = Rect::from_min_size(
                                        Pos2::new(next_pill_x, resp.rect.min.y + 14.0),
                                        Vec2::new(th_g.size().x + 16.0, 24.0),
                                    );
                                    ui.painter().rect_filled(
                                        th_rect,
                                        CornerRadius::same(12),
                                        with_alpha(scheme.chip_fill(th_col), 0.90),
                                    );
                                    ui.painter().text(
                                        th_rect.center(),
                                        Align2::CENTER_CENTER,
                                        th_text,
                                        FontId::proportional(11.0),
                                        th_col,
                                    );
                                    next_pill_x = th_rect.max.x + 8.0;
                                }
                                let _ = next_pill_x;

                                // Preserve full ScreenMirror touch / pinch / scroll / key / text forwarding
                                if current_mode == OperatingMode::ScreenMirror
                                    && !any_modal_open
                                {
                                    let rect = resp.rect;
                                    let map_pos = |pos: egui::Pos2| -> (f32, f32) {
                                        let nx = ((pos.x - rect.min.x) / rect.width().max(1.0))
                                            .clamp(0.0, 1.0);
                                        let ny = ((pos.y - rect.min.y) / rect.height().max(1.0))
                                            .clamp(0.0, 1.0);
                                        (nx, ny)
                                    };
                                    let ctrl_held = ui.input(|i| i.modifiers.ctrl);
                                    let primary_down = ui.input(|i| i.pointer.primary_down());

                                    if resp.is_pointer_button_down_on() && primary_down {
                                        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                                            let (nx, ny) = map_pos(pos);
                                            if !preview_pointer_down {
                                                preview_pointer_down = true;
                                                last_preview_touch_uv = Some((nx, ny));
                                                touch_actions.push((
                                                    TouchAction::Down,
                                                    POINTER_ID_MOUSE,
                                                    nx,
                                                    ny,
                                                ));
                                                if ctrl_held {
                                                    let center = (0.5, 0.5);
                                                    let (vx, vy) =
                                                        compute_virtual_finger(nx, ny, center);
                                                    preview_pinch_center = Some(center);
                                                    preview_pinch_active = true;
                                                    touch_actions.push((
                                                        TouchAction::Down,
                                                        POINTER_ID_VIRTUAL_FINGER,
                                                        vx,
                                                        vy,
                                                    ));
                                                }
                                            } else {
                                                let moved = last_preview_touch_uv.is_none_or(
                                                    |(lx, ly)| {
                                                        (nx - lx).abs() > 1e-4
                                                            || (ny - ly).abs() > 1e-4
                                                    },
                                                );
                                                if moved {
                                                    last_preview_touch_uv = Some((nx, ny));
                                                    touch_actions.push((
                                                        TouchAction::Move,
                                                        POINTER_ID_MOUSE,
                                                        nx,
                                                        ny,
                                                    ));
                                                    if preview_pinch_active {
                                                        let center =
                                                            preview_pinch_center.unwrap_or((0.5, 0.5));
                                                        let (vx, vy) =
                                                            compute_virtual_finger(nx, ny, center);
                                                        touch_actions.push((
                                                            TouchAction::Move,
                                                            POINTER_ID_VIRTUAL_FINGER,
                                                            vx,
                                                            vy,
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    } else if preview_pointer_down {
                                        preview_pointer_down = false;
                                        let (nx, ny) = ui
                                            .input(|i| i.pointer.interact_pos())
                                            .map(map_pos)
                                            .or(last_preview_touch_uv)
                                            .unwrap_or((0.5, 0.5));
                                        last_preview_touch_uv = None;
                                        touch_actions.push((
                                            TouchAction::Up,
                                            POINTER_ID_MOUSE,
                                            nx,
                                            ny,
                                        ));
                                        if preview_pinch_active {
                                            let center =
                                                preview_pinch_center.unwrap_or((0.5, 0.5));
                                            let (vx, vy) = compute_virtual_finger(nx, ny, center);
                                            touch_actions.push((
                                                TouchAction::Up,
                                                POINTER_ID_VIRTUAL_FINGER,
                                                vx,
                                                vy,
                                            ));
                                            preview_pinch_active = false;
                                            preview_pinch_center = None;
                                        }
                                    } else if resp.clicked() {
                                        if let Some(pos) = resp.interact_pointer_pos() {
                                            let (nx, ny) = map_pos(pos);
                                            touch_actions.push((
                                                TouchAction::Down,
                                                POINTER_ID_MOUSE,
                                                nx,
                                                ny,
                                            ));
                                            touch_actions.push((
                                                TouchAction::Up,
                                                POINTER_ID_MOUSE,
                                                nx,
                                                ny,
                                            ));
                                        }
                                    }

                                    if resp.hovered() {
                                        let scroll = ui.input(|i| {
                                            let mut acc = Vec2::ZERO;
                                            for ev in &i.raw.events {
                                                if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                                                    let scale = match unit {
                                                        egui::MouseWheelUnit::Point => 1.0 / 24.0,
                                                        egui::MouseWheelUnit::Line => 1.0,
                                                        egui::MouseWheelUnit::Page => 3.0,
                                                    };
                                                    acc += *delta * scale;
                                                }
                                            }
                                            acc
                                        });
                                        if scroll.x.abs() > 0.05 || scroll.y.abs() > 0.05 {
                                            let (nx, ny) = ui
                                                .input(|i| i.pointer.hover_pos())
                                                .map(map_pos)
                                                .unwrap_or((0.5, 0.5));
                                            scroll_actions.push(ScrollEvent {
                                                norm_x: nx,
                                                norm_y: ny,
                                                hscroll: scroll.x,
                                                vscroll: scroll.y,
                                                buttons: 0,
                                            });
                                        }
                                    }

                                    if !transport_label.contains("scrcpy")
                                        && !ui.ctx().egui_wants_keyboard_input()
                                    {
                                        ui.input(|i| {
                                            let shortcut_mod =
                                                i.modifiers.ctrl || i.modifiers.alt;
                                            for ev in &i.events {
                                                match ev {
                                                    egui::Event::Paste(_)
                                                    | egui::Event::Copy
                                                    | egui::Event::Cut => {
                                                        // Handled layout-independently in WindowEvent::KeyboardInput.
                                                    }
                                                    egui::Event::Text(t)
                                                        if !t.is_empty()
                                                            && !shortcut_mod
                                                            && !t.contains('\r')
                                                            && !t.contains('\n') =>
                                                    {
                                                        input_actions
                                                            .push(PendingInputAction::Text(t.clone()));
                                                    }
                                                    egui::Event::Key {
                                                        key,
                                                        pressed,
                                                        repeat,
                                                        modifiers,
                                                        ..
                                                    } => {
                                                        if modifiers.ctrl
                                                            && !modifiers.alt
                                                            && matches!(
                                                                *key,
                                                                Key::A
                                                                    | Key::C
                                                                    | Key::X
                                                                    | Key::V
                                                            )
                                                        {
                                                            // Handled layout-independently via physical key in KeyboardInput.
                                                            continue;
                                                        }
                                                        let send_as_key = modifiers.ctrl
                                                            || modifiers.alt
                                                            || is_non_printable_control_key(*key);
                                                        if send_as_key {
                                                            if let Some(kc) =
                                                                egui_key_to_android_keycode(*key)
                                                            {
                                                                let mut meta = 0u32;
                                                                if modifiers.shift {
                                                                    meta |= 0x01;
                                                                }
                                                                if modifiers.alt {
                                                                    meta |= 0x02;
                                                                }
                                                                if modifiers.ctrl {
                                                                    meta |= 0x1000;
                                                                }
                                                                input_actions.push(
                                                                    PendingInputAction::Key(
                                                                        KeyCodeEvent {
                                                                            action: if *pressed {
                                                                                KeyAction::Down
                                                                            } else {
                                                                                KeyAction::Up
                                                                            },
                                                                            flags: 0,
                                                                            repeat: u16::from(
                                                                                *repeat,
                                                                            ),
                                                                            android_keycode: kc,
                                                                            meta_state: meta,
                                                                        },
                                                                    ),
                                                                );
                                                            }
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        });
                                    }
                                }
                            }
                        }
                    });
            }

            // 4. Spring-Animated Right Slide-Over Settings Drawer
            let d_res = draw_settings_drawer(
                ui.ctx(),
                root_rect,
                m3e_ref,
                &drawer_input,
                &mut listen_port_input,
                &mut scrcpy_text_input,
            );
            drawer_actions.close |= d_res.close;
            drawer_actions.apply_listen_port |= d_res.apply_listen_port;
            drawer_actions.reset_listen_port |= d_res.reset_listen_port;
            if d_res.set_lang.is_some() {
                drawer_actions.set_lang = d_res.set_lang;
            }
            if d_res.set_theme.is_some() {
                drawer_actions.set_theme = d_res.set_theme;
            }
            if d_res.set_reduced_motion.is_some() {
                drawer_actions.set_reduced_motion = d_res.set_reduced_motion;
            }
            if d_res.set_close_to_tray.is_some() {
                drawer_actions.set_close_to_tray = d_res.set_close_to_tray;
            }
            drawer_actions.toggle_vcam |= d_res.toggle_vcam;
            if d_res.set_vcam_freeze.is_some() {
                drawer_actions.set_vcam_freeze = d_res.set_vcam_freeze;
            }
            if d_res.set_vcam_privacy.is_some() {
                drawer_actions.set_vcam_privacy = d_res.set_vcam_privacy;
            }
            if d_res.set_vcam_sim.is_some() {
                drawer_actions.set_vcam_sim = d_res.set_vcam_sim;
            }
            if d_res.set_cf_always_on_top.is_some() {
                drawer_actions.set_cf_always_on_top = d_res.set_cf_always_on_top;
            }
            if d_res.set_cf_accept_input.is_some() {
                drawer_actions.set_cf_accept_input = d_res.set_cf_accept_input;
            }
            if d_res.preset_resize.is_some() {
                drawer_actions.preset_resize = d_res.preset_resize;
            }
            drawer_actions.toggle_clean_feed |= d_res.toggle_clean_feed;
            drawer_actions.connect_scrcpy_adb |= d_res.connect_scrcpy_adb;
            drawer_actions.sync_clipboard |= d_res.sync_clipboard;
            drawer_actions.send_text_input |= d_res.send_text_input;
            drawer_actions.sys_ctrl.extend(d_res.sys_ctrl);
            drawer_actions.toggle_hotkeys_section |= d_res.toggle_hotkeys_section;
            drawer_actions.toggle_dev_section |= d_res.toggle_dev_section;
            drawer_actions.toggle_loopback |= d_res.toggle_loopback;
            drawer_actions.toggle_audio_loopback |= d_res.toggle_audio_loopback;
            drawer_actions.toggle_scrcpy_loopback |= d_res.toggle_scrcpy_loopback;
            drawer_actions.request_keyframe |= d_res.request_keyframe;
            if d_res.grade_changed.is_some() {
                drawer_actions.grade_changed = d_res.grade_changed;
            }
            drawer_actions.reset_color |= d_res.reset_color;
            if d_res.select_lut_preset.is_some() {
                drawer_actions.select_lut_preset = d_res.select_lut_preset;
            }
            if d_res.select_custom_lut.is_some() {
                drawer_actions.select_custom_lut = d_res.select_custom_lut;
            }
            if d_res.select_lens.is_some() {
                drawer_actions.select_lens = d_res.select_lens;
            }
            if d_res.select_camera_id.is_some() {
                drawer_actions.select_camera_id = d_res.select_camera_id;
            }
            if d_res.set_stream_format.is_some() {
                drawer_actions.set_stream_format = d_res.set_stream_format;
            }
            if d_res.set_torch.is_some() {
                drawer_actions.set_torch = d_res.set_torch;
            }
            if d_res.set_zoom.is_some() {
                drawer_actions.set_zoom = d_res.set_zoom;
            }
            if d_res.set_ev.is_some() {
                drawer_actions.set_ev = d_res.set_ev;
            }
            if d_res.set_show_telemetry_hud.is_some() {
                drawer_actions.set_show_telemetry_hud = d_res.set_show_telemetry_hud;
            }
            if d_res.set_thermal_guard.is_some() {
                drawer_actions.set_thermal_guard = d_res.set_thermal_guard;
            }
            drawer_actions.toggle_demo_device |= d_res.toggle_demo_device;
            if d_res.dsp_changed.is_some() {
                drawer_actions.dsp_changed = d_res.dsp_changed;
            }
            drawer_actions.toggle_mute |= d_res.toggle_mute;
            if d_res.set_self_monitor.is_some() {
                drawer_actions.set_self_monitor = d_res.set_self_monitor;
            }
            if d_res.set_screen_audio_to_speakers.is_some() {
                drawer_actions.set_screen_audio_to_speakers = d_res.set_screen_audio_to_speakers;
            }
            if d_res.select_audio_endpoint.is_some() {
                drawer_actions.select_audio_endpoint = d_res.select_audio_endpoint;
            }
            drawer_actions.refresh_audio_endpoints |= d_res.refresh_audio_endpoints;
            drawer_actions.open_log_file |= d_res.open_log_file;
            drawer_actions.copy_log_file |= d_res.copy_log_file;
            drawer_actions.install_vcam |= d_res.install_vcam;
            drawer_actions.uninstall_vcam |= d_res.uninstall_vcam;

            // 5. Unified Connect / QR Pairing Modal overlay
            let modal_res = draw_qr_pairing_modal(ui.ctx(), root_rect, m3e_ref);
            qr_actions.copy_uri |= modal_res.copy_uri;
            qr_actions.regenerate |= modal_res.regenerate;
            qr_actions.connect_usb |= modal_res.connect_usb;
            qr_actions.close |= modal_res.close;

            // 5.5 Virtual Camera Install Prompt Modal (when skipped in installer)
            if vcam_install_prompt_open {
                let vm_res = draw_vcam_install_modal(
                    ui.ctx(),
                    root_rect,
                    m3e_ref,
                    vcam_installing,
                    &mut vcam_prompt_dont_show_again,
                );
                vcam_modal_actions.install |= vm_res.install;
                vcam_modal_actions.dismiss |= vm_res.dismiss;
            }

            // 6. Connection-lost countdown overlay (5..1 s) with manual "Disconnect now"
            if let Some(secs_left) = conn_lost_remaining_secs {
                ui.ctx().request_repaint_after(Duration::from_millis(120));
                egui::Area::new(egui::Id::unique("gubcam_conn_lost_overlay"))
                    .order(egui::Order::Foreground)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ui.ctx(), |ui| {
                        Frame::new()
                            .fill(with_alpha(scheme.surface_container_highest, 0.96))
                            .stroke(Stroke::new(1.0, with_alpha(scheme.outline_variant, 0.65)))
                            .corner_radius(CornerRadius::same(24))
                            .inner_margin(Margin::symmetric(26, 20))
                            .show(ui, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(s.conn_lost_title)
                                            .size(15.5)
                                            .strong()
                                            .color(scheme.on_surface),
                                    );
                                    ui.add_space(6.0);
                                    let countdown_txt = s
                                        .conn_lost_countdown_fmt
                                        .replace("{}", &secs_left.to_string());
                                    ui.label(
                                        RichText::new(countdown_txt)
                                            .size(13.0)
                                            .color(scheme.on_surface_variant),
                                    );
                                    ui.add_space(12.0);
                                    let btn = ui.add(
                                        egui::Button::new(
                                            RichText::new(s.btn_disconnect_now)
                                                .size(12.5)
                                                .strong()
                                                .color(scheme.on_error),
                                        )
                                        .fill(scheme.error)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(16))
                                        .min_size(Vec2::new(150.0, 34.0)),
                                    );
                                    if btn.clicked() {
                                        disconnect_now = true;
                                    }
                                });
                            });
                    });
            }

            // 6.5 Creeping-fog Debug & Diagnostics overlay (Ctrl+Shift+Alt+D)
            let dbg_input = DebugOverlayInput {
                conn_state,
                operating_mode: current_mode,
                device_name: &device_name,
                transport_label: &transport_label,
                decoder_backend: &decoder_backend,
                adapter_name: &adapter_name,
                adapter_backend: &adapter_backend,
                presentation_system,
                vid_w,
                vid_h,
                measured_fps,
                rx_bitrate_kbps,
                frame_count,
                audio_status: &audio_status,
                vcam_status: &vcam_status_badge,
                vcam_frames,
                vcam_consumers,
                vcam_sim_consumer,
                demo_device_active,
                loopback_running,
                audio_lb_running,
                scrcpy_lb_running,
                cf_open,
                host_supports_hevc: self.host_supports_hevc,
                scrcpy_input_sent,
                scrcpy_last_event: &scrcpy_last_event,
                status_detail: &status_detail,
            };
            debug_actions = draw_debug_fog_overlay(ui.ctx(), root_rect, m3e_ref, &dbg_input);

            // 7. Subtle bottom-center toast pill (2.5s)
            if let Some((ref msg, shown_at)) = toast_active {
                let bottom_offset = if has_live_frame && m3e_ref.toolbar_reveal.position > 0.2 {
                    78.0
                } else {
                    26.0
                };
                if !draw_toast_pill(ui.ctx(), root_rect, msg, shown_at, bottom_offset, &scheme) {
                    toast_expired = true;
                } else {
                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                }
            }
        });

        let mut textures_delta = full_output.textures_delta;
        // Propagate egui's requested repaint delay into winit's about_to_wait loop
        // so loading dots, hover fades, and toasts animate smoothly at 60 FPS.
        self.egui_repaint_at = full_output
            .viewport_output
            .get(&ViewportId::ROOT)
            .and_then(|v| {
                if v.repaint_delay < Duration::from_secs(60) {
                    Some(Instant::now() + v.repaint_delay.max(Duration::from_millis(16)))
                } else {
                    None
                }
            });
        self.last_main_redraw = Instant::now();
        self.pending_video_present = false;
        self.last_preview_rect = preview_canvas_rect;
        main.egui_state.handle_platform_output_with_event_loop(
            main.window.as_ref(),
            event_loop,
            full_output.platform_output,
        );
        let clipped_primitives = main
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        for (id, image_deltas) in &textures_delta.set {
            for image_delta in image_deltas {
                main.egui_renderer
                    .update_texture(&renderer.device, &renderer.queue, *id, image_delta);
            }
        }

        let screen_descriptor = ScreenDescriptor {
            size_in_pixels: [main.surface_config.width, main.surface_config.height],
            pixels_per_point: full_output.pixels_per_point,
        };

        let frame = match main.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => Some(tex),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                main.surface
                    .configure(&renderer.device, &main.surface_config);
                main.window.request_redraw();
                None
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => None,
        };

        if let Some(surface_tex) = frame {
            let view = surface_tex
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder =
                renderer
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("gubcam_main_ui_encoder"),
                    });

            // Encode pending YUV->RGBA video conversion into the same CommandEncoder as egui
            // so video + UI execute in ONE DX12 submit with automatic pass barrier.
            renderer.record_yuv_pass_if_dirty(&mut encoder);

            let mut cmd_bufs = main.egui_renderer.update_buffers(
                &renderer.device,
                &renderer.queue,
                &mut encoder,
                &clipped_primitives,
                &screen_descriptor,
            );

            let clear_color = if main.surface_config.format.is_srgb() {
                scheme.surface_clear_color()
            } else {
                let c = scheme.surface_container_lowest;
                wgpu::Color {
                    r: c.r() as f64 / 255.0,
                    g: c.g() as f64 / 255.0,
                    b: c.b() as f64 / 255.0,
                    a: 1.0,
                }
            };
            {
                let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("gubcam_main_ui_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(clear_color),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                main.egui_renderer.render(
                    &mut pass.forget_lifetime(),
                    &clipped_primitives,
                    &screen_descriptor,
                );
            }

            cmd_bufs.push(encoder.finish());
            renderer.queue.submit(cmd_bufs);
            renderer.queue.present(surface_tex);
            let pres_now = Instant::now();
            let ren_us = pres_now.duration_since(render_start).as_micros().min(u32::MAX as u128) as u32;
            self.diag_ren_max_us = self.diag_ren_max_us.max(ren_us);
            if let Some(prev_pres) = self.diag_last_present_at {
                let pres_us = pres_now.duration_since(prev_pres).as_micros().min(u32::MAX as u128) as u32;
                self.diag_pres_max_us = self.diag_pres_max_us.max(pres_us);
                let hitch_thresh = if self.video_fps >= 50 { 25_000 } else { 45_000 };
                if pres_us > hitch_thresh
                    && has_live_frame_now
                    && self.conn_state == ConnectionState::Streaming
                    && self.operating_mode != OperatingMode::AudioOnly
                {
                    self.diag_pres_hitches = self.diag_pres_hitches.saturating_add(1);
                }
            }
            self.diag_last_present_at = Some(pres_now);
            self.diag_render_presents = self.diag_render_presents.saturating_add(1);
        }

        for id in &textures_delta.free {
            main.egui_renderer.free_texture(id);
        }
        textures_delta.clear();

        // Dispatch UI actions after releasing borrows on `main` / `renderer`.
        let mut request_ui_redraw = false;
        if toggle_dev_mode {
            self.m3e
                .set_debug_overlay_open(!self.m3e.debug_overlay_open);
            request_ui_redraw = true;
        }
        if debug_actions.close {
            self.m3e.set_debug_overlay_open(false);
            request_ui_redraw = true;
        }
        drawer_actions.toggle_loopback |= debug_actions.toggle_loopback;
        drawer_actions.toggle_audio_loopback |= debug_actions.toggle_audio_loopback;
        drawer_actions.toggle_scrcpy_loopback |= debug_actions.toggle_scrcpy_loopback;
        drawer_actions.request_keyframe |= debug_actions.request_keyframe;
        if debug_actions.set_vcam_sim.is_some() {
            drawer_actions.set_vcam_sim = debug_actions.set_vcam_sim;
        }
        drawer_actions.toggle_demo_device |= debug_actions.toggle_demo_device;
        let toggle_vcam = drawer_actions.toggle_vcam;
        let mut toggle_clean_feed = drawer_actions.toggle_clean_feed;
        let mut connect_usb_generic = false;

        self.m3e.toolbar_hovered = toolbar_actions.hovered;
        if let Some(cid) = toolbar_actions.select_camera_id {
            drawer_actions.select_camera_id = Some(cid);
        }
        if let Some(fmt) = toolbar_actions.set_stream_format {
            drawer_actions.set_stream_format = Some(fmt);
        }
        if toolbar_actions.toggle_mute {
            dsp_cfg.muted = !dsp_cfg.muted;
            mute_toggled = true;
        }
        if toolbar_actions.toggle_privacy {
            let next = !self.vcam.privacy_shield;
            self.sync_privacy_and_freeze(next, self.vcam.freeze_frame);
            let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                CameraControlCmd::SetPrivacyShield { enabled: next },
            ));
            request_ui_redraw = true;
        }
        if toolbar_actions.toggle_rotate {
            if self.operating_mode == OperatingMode::ScreenMirror {
                // Rotate the Android device screen orientation itself instead of local preview pixels.
                self.send_system_control(SystemControlEvent::RotateDevice);
            } else {
                // Rotate CCW (+270° = +3 steps mod 4) and sync bidirectionally with Android!
                self.grade.rotation_steps = (self.grade.rotation_steps + 3) & 3;
                self.apply_grade_and_rerender();
                let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                    CameraControlCmd::SetOrientationMirror {
                        rotation_deg: (self.grade.rotation_steps * 90) as u16,
                        lock_auto_rotate: true,
                        mirror_x: self.grade.mirror_x,
                        mirror_y: self.grade.mirror_y,
                    },
                ));
            }
            request_ui_redraw = true;
        }
        if focus_reticle_expired {
            self.focus_reticle = None;
        }
        if toast_expired {
            self.toast = None;
        }
        if let Some((nx, ny)) = focus_tap {
            self.focus_reticle = Some((Pos2::new(nx, ny), Instant::now()));
            let (cam_x, cam_y) = if let Some(renderer) = &self.renderer {
                let (sw, sh) = renderer.source_dimensions();
                map_preview_uv_to_canonical_camera_uv(
                    nx,
                    ny,
                    sw,
                    sh,
                    renderer.sensor_rotation_steps(),
                    renderer.is_front_camera(),
                    self.effective_grade(),
                )
            } else {
                (nx, ny)
            };
            let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                CameraControlCmd::TapToFocus {
                    norm_x: cam_x,
                    norm_y: cam_y,
                    lock_ae_af: false,
                },
            ));
            request_ui_redraw = true;
        }

        if toolbar_actions.toggle_clean_feed {
            toggle_clean_feed = true;
        }
        if toolbar_actions.toggle_pin {
            self.m3e.toolbar_pinned = !self.m3e.toolbar_pinned;
            self.m3e.record_pointer_activity();
            request_ui_redraw = true;
        }
        if toolbar_actions.open_settings {
            self.m3e.set_settings_drawer_open(true);
            request_ui_redraw = true;
        }
        if toolbar_actions.toggle_screen_off {
            sys_ctrl_actions.push(SystemControlEvent::SetScreenPowerMode {
                off: !self.scrcpy_screen_off,
            });
        }
        if let Some(ev) = toolbar_actions.sys_ctrl {
            sys_ctrl_actions.push(ev);
        }

        if empty_actions.open_qr {
            self.m3e.set_qr_modal_open(true);
            request_ui_redraw = true;
        }
        if empty_actions.connect_usb {
            self.usb_hint_banner = None;
            connect_usb_generic = true;
        }
        if empty_actions.dismiss_hint {
            self.usb_hint_banner = None;
            request_ui_redraw = true;
        }
        if disconnect_now {
            self.disconnect_active_session();
            request_ui_redraw = true;
        }

        if titlebar_actions.start_drag {
            if let Some(main) = &self.main_win {
                let _ = main.window.drag_window();
            }
        }
        if let Some(mode) = titlebar_actions.switch_mode {
            self.switch_operating_mode(mode);
            request_ui_redraw = true;
        }
        if let Some(slot_id) = titlebar_actions.select_device {
            if self.devices.select_active(slot_id) {
                if let Some(slot) = self.devices.active() {
                    self.device_name = slot.name.clone();
                }
                request_ui_redraw = true;
            }
        }
        if titlebar_actions.toggle_qr_modal {
            self.m3e.set_qr_modal_open(!self.m3e.qr_modal_open);
            request_ui_redraw = true;
        }
        if titlebar_actions.disconnect {
            self.disconnect_active_session();
            request_ui_redraw = true;
        }
        if titlebar_actions.toggle_settings_drawer {
            self.m3e
                .set_settings_drawer_open(!self.m3e.settings_drawer_open);
            request_ui_redraw = true;
        }
        if titlebar_actions.minimize_window {
            if let Some(main) = &mut self.main_win {
                main.minimized = true;
                main.window.set_minimized(true);
            }
        }
        if titlebar_actions.toggle_maximize {
            if let Some(main) = &self.main_win {
                let next = !main.window.is_maximized();
                main.window.set_maximized(next);
                request_ui_redraw = true;
            }
        }
        if titlebar_actions.close_window {
            if self.m3e.close_to_tray && self.tray.is_some() {
                self.hide_main_to_tray();
            } else {
                self.shutdown();
                event_loop.exit();
            }
            return;
        }

        if drawer_actions.close {
            self.m3e.set_settings_drawer_open(false);
            request_ui_redraw = true;
        }
        if let Some(lang_pref) = drawer_actions.set_lang {
            self.m3e.lang_pref = lang_pref;
            self.m3e.lang = lang_pref.resolve();
            self.settings.lang_pref = lang_pref;
            self.settings.save(&self.config.data_dir);
            request_ui_redraw = true;
        }
        if let Some(theme) = drawer_actions.set_theme {
            self.m3e.set_theme_mode(theme);
            self.settings.theme_mode = theme;
            self.settings.save(&self.config.data_dir);
            request_ui_redraw = true;
        }
        if let Some(rm) = drawer_actions.set_reduced_motion {
            self.m3e.reduced_motion = rm;
            self.settings.reduced_motion = rm;
            self.settings.save(&self.config.data_dir);
            request_ui_redraw = true;
        }
        if let Some(ctt) = drawer_actions.set_close_to_tray {
            self.m3e.close_to_tray = ctt;
            self.settings.close_to_tray = ctt;
            self.settings.save(&self.config.data_dir);
            request_ui_redraw = true;
        }
        if drawer_actions.toggle_hotkeys_section {
            self.m3e.hotkeys_section_open = !self.m3e.hotkeys_section_open;
            request_ui_redraw = true;
        }
        if drawer_actions.toggle_dev_section {
            self.m3e.dev_section_open = !self.m3e.dev_section_open;
            request_ui_redraw = true;
        }
        if drawer_actions.toggle_demo_device {
            let _added = self.devices.toggle_demo_second_device();
            self.device_name = self
                .devices
                .active()
                .map(|slot| slot.name.clone())
                .unwrap_or_else(|| "None".to_string());
            request_ui_redraw = true;
        }
        if let Some(next_grade) = drawer_actions.grade_changed {
            let orient_changed = next_grade.rotation_steps != self.grade.rotation_steps
                || next_grade.mirror_x != self.grade.mirror_x
                || next_grade.mirror_y != self.grade.mirror_y;
            let crop_changed = (next_grade.crop_offset - self.grade.crop_offset).abs() > 1e-4;
            self.grade = ColorGradeParams {
                privacy_shield: self.grade.privacy_shield,
                freeze_frame: self.grade.freeze_frame,
                ..next_grade
            };
            if crop_changed {
                self.settings.crop_offset = self.grade.crop_offset;
                self.settings.save(&self.config.data_dir);
            }
            self.apply_grade_and_rerender();
            if orient_changed {
                let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                    CameraControlCmd::SetOrientationMirror {
                        rotation_deg: ((self.grade.rotation_steps % 4) * 90) as u16,
                        lock_auto_rotate: true,
                        mirror_x: self.grade.mirror_x,
                        mirror_y: self.grade.mirror_y,
                    },
                ));
            }
            request_ui_redraw = true;
        }
        if drawer_actions.reset_color {
            self.grade = ColorGradeParams {
                rotation_steps: self.grade.rotation_steps,
                mirror_x: self.grade.mirror_x,
                mirror_y: self.grade.mirror_y,
                privacy_shield: self.grade.privacy_shield,
                freeze_frame: self.grade.freeze_frame,
                aspect_mode: self.grade.aspect_mode,
                crop_offset: self.grade.crop_offset,
                ..ColorGradeParams::default()
            };
            self.selected_lut_preset = LutPreset::None;
            self.selected_custom_lut = None;
            if let Some(renderer) = &mut self.renderer {
                renderer.set_lut_3d(&Lut3D::from_preset(LutPreset::None));
            }
            self.apply_grade_and_rerender();
            request_ui_redraw = true;
        }
        if let Some(preset) = drawer_actions.select_lut_preset {
            self.apply_lut_preset(preset);
            request_ui_redraw = true;
        }
        if let Some(path) = drawer_actions.select_custom_lut {
            self.apply_custom_lut(path);
            request_ui_redraw = true;
        }
        if let Some(lens) = drawer_actions.select_lens {
            self.selected_lens = lens;
            self.pending_lens_switch = true;
            let camera_id = match lens {
                1 => "front",
                2 => "wide",
                3 => "tele",
                _ => "back",
            };
            let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                CameraControlCmd::SelectLens {
                    camera_id: camera_id.to_string(),
                },
            ));
            request_ui_redraw = true;
        }
        if let Some(camera_id) = drawer_actions.select_camera_id {
            self.active_camera_id = camera_id.clone();
            self.pending_lens_switch = true;
            if let Some(lens) = self
                .camera_caps
                .as_ref()
                .and_then(|c| c.lenses.iter().find(|l| l.camera_id == camera_id))
            {
                let pref_w = self.preferred_video_width;
                let pref_h = self.preferred_video_height;
                let pref_fps = self.preferred_video_fps;
                if !lens.resolutions.is_empty() {
                    if lens.resolutions.contains(&(pref_w, pref_h)) {
                        self.video_width = pref_w;
                        self.video_height = pref_h;
                    } else {
                        let req_area = u64::from(pref_w) * u64::from(pref_h);
                        if let Some(&(cw, ch)) = lens
                            .resolutions
                            .iter()
                            .filter(|&&(w, h)| u64::from(w) * u64::from(h) <= req_area)
                            .max_by_key(|&&(w, h)| u64::from(w) * u64::from(h))
                            .or_else(|| {
                                lens.resolutions
                                    .iter()
                                    .min_by_key(|&&(w, h)| u64::from(w) * u64::from(h))
                            })
                        {
                            self.video_width = cw;
                            self.video_height = ch;
                        }
                    }
                }
                if !lens.fps_options.is_empty() {
                    if lens.fps_options.contains(&pref_fps) {
                        self.video_fps = pref_fps;
                    } else if let Some(&cfps) = lens
                        .fps_options
                        .iter()
                        .filter(|&&f| f <= pref_fps)
                        .max()
                        .or_else(|| lens.fps_options.iter().min())
                    {
                        self.video_fps = cfps;
                    }
                }
            }
            let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                CameraControlCmd::SelectLens { camera_id },
            ));
            request_ui_redraw = true;
        }
        if let Some((w, h, fps, br, codec)) = drawer_actions.set_stream_format {
            let codec_changed = codec != self.video_codec;
            let res_changed = w != self.video_width || h != self.video_height;
            let fps_changed = fps != self.video_fps;
            if res_changed {
                self.preferred_video_width = w;
                self.preferred_video_height = h;
            }
            if fps_changed {
                self.preferred_video_fps = fps;
            }
            self.video_width = w;
            self.video_height = h;
            self.video_fps = fps;
            self.video_bitrate_kbps = br;
            self.video_codec = codec;
            self.settings.video_width = self.preferred_video_width;
            self.settings.video_height = self.preferred_video_height;
            self.settings.video_fps = self.preferred_video_fps;
            self.settings.video_bitrate_kbps = br;
            self.settings.video_codec = codec;
            self.settings.save(&self.config.data_dir);
            self.thermal_guard
                .set_target_profile(w, h, fps, br, codec);
            let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                CameraControlCmd::SetStreamFormat {
                    width: w,
                    height: h,
                    fps,
                    codec,
                    bitrate_kbps: br,
                },
            ));
            if codec_changed
                && self.operating_mode == OperatingMode::ScreenMirror
                && self.transport_label.contains("scrcpy")
                && matches!(
                    self.conn_state,
                    ConnectionState::Connected | ConnectionState::Streaming
                )
            {
                let scrcpy_hevc = codec == VideoCodec::Hevc && self.host_supports_hevc;
                self.waiting_for_mode_video_config_until =
                    Some(Instant::now() + Duration::from_millis(2500));
                self.awaiting_mode_frame = true;
                let _ = self.net_tx.try_send(NetCommand::ConnectScrcpyAdb {
                    max_size: 1920,
                    fps: 60,
                    audio: true,
                    use_hevc: scrcpy_hevc,
                });
            }
            request_ui_redraw = true;
        }
        if let Some(torch) = drawer_actions.set_torch {
            self.torch_enabled = torch;
            let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                CameraControlCmd::SetTorch {
                    enabled: torch,
                    strength: None,
                },
            ));
            request_ui_redraw = true;
        }
        if let Some(zoom) = drawer_actions.set_zoom {
            self.zoom_ratio = zoom;
            if self.last_zoom_sent_at.elapsed() >= Duration::from_millis(CONTROL_THROTTLE_MS) {
                self.last_zoom_sent_at = Instant::now();
                self.pending_zoom = None;
                let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                    CameraControlCmd::SetZoom { ratio: zoom },
                ));
            } else {
                self.pending_zoom = Some(zoom);
            }
        }
        if let Some(ev) = drawer_actions.set_ev {
            self.ev_comp = ev;
            if self.last_ev_sent_at.elapsed() >= Duration::from_millis(CONTROL_THROTTLE_MS) {
                self.last_ev_sent_at = Instant::now();
                self.pending_ev = None;
                let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                    CameraControlCmd::SetExposure {
                        mode: ExposureMode::Auto { ev_comp: ev },
                    },
                ));
            } else {
                self.pending_ev = Some(ev);
            }
        }
        if let Some(hud) = drawer_actions.set_show_telemetry_hud {
            self.show_telemetry_hud = hud;
            self.settings.show_telemetry_hud = hud;
            self.settings.save(&self.config.data_dir);
            request_ui_redraw = true;
        }
        if let Some(guard) = drawer_actions.set_thermal_guard {
            if let Some(restore_cmds) = self.thermal_guard.set_enabled(guard) {
                for cmd in restore_cmds {
                    let _ = self.net_tx.try_send(NetCommand::SendCameraControl(cmd));
                }
            }
            if !guard {
                self.telemetry.throttle_level = ThrottleLevel::Normal;
            }
            self.settings.thermal_guard_enabled = guard;
            self.settings.save(&self.config.data_dir);
            request_ui_redraw = true;
        }
        if let Some(on_top) = drawer_actions.set_cf_always_on_top {
            self.cf_always_on_top = on_top;
            self.settings.cf_always_on_top = on_top;
            self.settings.save(&self.config.data_dir);
            self.apply_clean_feed_flags();
            request_ui_redraw = true;
        }
        if let Some(accept_in) = drawer_actions.set_cf_accept_input {
            self.cf_accept_input = accept_in;
            self.settings.cf_accept_input = accept_in;
            self.settings.save(&self.config.data_dir);
            request_ui_redraw = true;
        }
        if let Some(freeze) = drawer_actions.set_vcam_freeze {
            self.sync_privacy_and_freeze(self.vcam.privacy_shield, freeze);
            request_ui_redraw = true;
        }
        if let Some(privacy) = drawer_actions.set_vcam_privacy {
            self.sync_privacy_and_freeze(privacy, self.vcam.freeze_frame);
            let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                CameraControlCmd::SetPrivacyShield { enabled: privacy },
            ));
            request_ui_redraw = true;
        }
        if let Some(sim) = drawer_actions.set_vcam_sim {
            self.vcam.set_simulate_consumer(sim);
            if sim {
                self.vcam_dispatch_needed = true;
            }
            request_ui_redraw = true;
        }
        if let Some((w, h)) = drawer_actions.preset_resize {
            if self.clean_feed.is_none() {
                self.open_clean_feed(event_loop);
            }
            self.resize_clean_feed_preset(w, h);
        }
        if drawer_actions.toggle_loopback {
            if self.is_loopback_running() {
                self.stop_loopback();
            } else {
                self.start_loopback();
            }
            request_ui_redraw = true;
        }
        if drawer_actions.toggle_audio_loopback {
            if self.is_audio_loopback_running() {
                self.stop_audio_loopback();
            } else {
                self.start_audio_loopback();
            }
            request_ui_redraw = true;
        }
        if drawer_actions.toggle_scrcpy_loopback {
            if self.is_scrcpy_loopback_running() {
                self.stop_scrcpy_loopback();
            } else {
                self.start_scrcpy_loopback();
            }
            request_ui_redraw = true;
        }
        if drawer_actions.request_keyframe {
            let _ = self.net_tx.try_send(NetCommand::RequestKeyframe);
        }
        sys_ctrl_actions.extend(drawer_actions.sys_ctrl);

        if qr_actions.copy_uri {
            let _ = write_clipboard_text(&self.m3e.pairing_uri);
            self.m3e.qr_copied_until = Some(Instant::now() + Duration::from_secs(2));
            request_ui_redraw = true;
        }
        if qr_actions.regenerate {
            self.m3e.regenerate_pairing(self.config.listen_port);
            let _ = self
                .net_tx
                .try_send(NetCommand::SetQrToken(self.m3e.pairing_token.clone()));
            request_ui_redraw = true;
        }
        if qr_actions.connect_usb {
            self.m3e.set_qr_modal_open(false);
            connect_usb_generic = true;
            request_ui_redraw = true;
        }
        if qr_actions.close {
            self.m3e.set_qr_modal_open(false);
            request_ui_redraw = true;
        }

        if codec_changed {
            self.use_opus_loopback = use_opus_loopback;
            let _ = self.net_tx.try_send(NetCommand::SetAudioCodec {
                use_opus: use_opus_loopback,
            });
            if self.is_audio_loopback_running() {
                self.stop_audio_loopback();
                self.start_audio_loopback();
            }
        }
        if let Some(d_dsp) = drawer_actions.dsp_changed {
            dsp_cfg = d_dsp;
            dsp_changed = true;
        }
        if drawer_actions.toggle_mute {
            dsp_cfg.muted = !dsp_cfg.muted;
            mute_toggled = true;
        }
        if let Some(mon) = drawer_actions.set_self_monitor {
            self_monitor_enabled = mon;
            self_monitor_changed = true;
        }
        if let Some(scr_spk) = drawer_actions.set_screen_audio_to_speakers {
            self.screen_audio_to_speakers = scr_spk;
            self.settings.screen_audio_to_speakers = scr_spk;
            self.settings.save(&self.config.data_dir);
            let _ = self
                .net_tx
                .try_send(NetCommand::SetScreenAudioToSpeakers(scr_spk));
            request_ui_redraw = true;
        }
        if let Some(ep) = drawer_actions.select_audio_endpoint {
            selected_endpoint_id = ep;
            endpoint_changed = true;
        }
        if drawer_actions.refresh_audio_endpoints {
            refresh_devices = true;
        }
        if mute_toggled {
            self.dsp_cfg.muted = dsp_cfg.muted;
            let _ = self.net_tx.try_send(NetCommand::SendMute(self.dsp_cfg.muted));
            request_ui_redraw = true;
        }
        if dsp_changed {
            self.dsp_cfg = dsp_cfg;
            self.settings.audio_rnnoise = dsp_cfg.rnnoise_enabled;
            self.settings.audio_noise_gate = dsp_cfg.noise_gate_enabled;
            self.settings.audio_limiter = dsp_cfg.limiter_enabled;
            self.settings.audio_gain_db = dsp_cfg.gain_db;
            self.settings.audio_vad_threshold = dsp_cfg.vad_threshold;
            self.settings.save(&self.config.data_dir);
            let _ = self
                .net_tx
                .try_send(NetCommand::UpdateDspConfig(self.dsp_cfg));
        }
        if endpoint_changed {
            self.selected_endpoint_id = selected_endpoint_id.clone();
            self.settings.audio_endpoint_id = selected_endpoint_id.clone();
            self.settings.save(&self.config.data_dir);
            let _ = self
                .net_tx
                .try_send(NetCommand::SelectAudioEndpoint(selected_endpoint_id));
        }
        if self_monitor_changed {
            self.self_monitor_enabled = self_monitor_enabled;
            self.settings.audio_self_monitor = self_monitor_enabled;
            self.settings.save(&self.config.data_dir);
            let _ = self
                .net_tx
                .try_send(NetCommand::SetSelfMonitor(self_monitor_enabled));
        }
        if refresh_devices {
            let _ = self.net_tx.try_send(NetCommand::RefreshAudioEndpoints);
        }
        if drawer_actions.open_log_file {
            let path = self.config.log_file_path.clone();
            if path.exists() {
                let res = std::process::Command::new("explorer.exe")
                    .arg(format!("/select,{}", path.display()))
                    .spawn();
                if res.is_err() {
                    let _ = std::process::Command::new("notepad.exe").arg(&path).spawn();
                }
            } else if let Some(parent) = path.parent() {
                let _ = std::process::Command::new("explorer.exe").arg(parent).spawn();
            }
        }
        if drawer_actions.copy_log_file {
            let tail = std::fs::read_to_string(&self.config.log_file_path)
                .unwrap_or_else(|e| format!("(failed to read log file: {e})"));
            let mut lines: Vec<&str> = tail.lines().collect();
            if lines.len() > 220 {
                lines = lines.split_off(lines.len() - 220);
            }
            let mut body = lines.join("\n");
            if body.len() > 32_768 {
                let mut start = body.len() - 32_768;
                while !body.is_char_boundary(start) && start < body.len() {
                    start += 1;
                }
                body = body[start..].to_string();
            }
            let codec_label = match self.video_codec {
                core_proto::VideoCodec::Hevc => "HEVC",
                _ => "H.264",
            };
            let report = format!(
                "=== GubCam v{} Windows Log ===\nLog file: {}\nDecoder: {}\nStream codec: {}\nVCam: {} (OS supported={}, CLSID reg={})\n---\n{}\n",
                env!("CARGO_PKG_VERSION"),
                self.config.log_file_path.display(),
                self.decoder_backend,
                codec_label,
                self.vcam.status_badge(),
                self.vcam.os_supported,
                self.vcam.clsid_registered,
                body,
            );
            if let Some(main) = &self.main_win {
                main.egui_ctx.copy_text(report);
            }
            self.show_toast(crate::m3e_ui::i18n::strings(self.m3e.lang).toast_log_copied);
            request_ui_redraw = true;
        }
        if toggle_clean_feed {
            if self.clean_feed.is_some() {
                self.close_clean_feed();
            } else {
                self.open_clean_feed(event_loop);
            }
            request_ui_redraw = true;
        }
        if toggle_vcam {
            if !self.vcam.os_supported {
                self.show_toast(strings(self.m3e.lang).tip_vcam_win11_only);
            } else if !self.vcam.vcam_enabled && !self.vcam.clsid_registered {
                self.vcam_install_prompt_open = true;
            } else {
                let next = !self.vcam.vcam_enabled;
                self.vcam.set_enabled(next);
                self.settings.vcam_enabled = self.vcam.vcam_enabled;
                self.settings.save(&self.config.data_dir);
                if next {
                    self.vcam_dispatch_needed = true;
                }
            }
            request_ui_redraw = true;
        }
        if drawer_actions.install_vcam || vcam_modal_actions.install {
            if self.vcam_op_in_progress.is_none() {
                self.vcam_op_in_progress = Some(VCamOpKind::Install);
                crate::vcam_host::spawn_vcam_installer(self.proxy.clone());
                request_ui_redraw = true;
            }
        }
        if drawer_actions.uninstall_vcam && self.vcam_op_in_progress.is_none() {
            self.vcam_op_in_progress = Some(VCamOpKind::Uninstall);
            self.vcam.prepare_for_uninstall();
            self.settings.vcam_enabled = false;
            self.settings.save(&self.config.data_dir);
            crate::vcam_host::spawn_vcam_uninstaller(self.proxy.clone());
            request_ui_redraw = true;
        }
        if vcam_modal_actions.dismiss && self.vcam_op_in_progress.is_none() {
            self.vcam_install_prompt_open = false;
            if vcam_prompt_dont_show_again {
                self.settings.vcam_install_prompt_dismissed = true;
                self.settings.save(&self.config.data_dir);
            }
            request_ui_redraw = true;
        }

        self.vcam_prompt_dont_show_again = vcam_prompt_dont_show_again;
        self.listen_port_input = listen_port_input;
        self.scrcpy_text_input = scrcpy_text_input;
        self.preview_pointer_down = preview_pointer_down;
        self.preview_pinch_center = preview_pinch_center;
        self.preview_pinch_active = preview_pinch_active;
        self.last_preview_touch_uv = last_preview_touch_uv;

        if drawer_actions.reset_listen_port {
            self.listen_port_input = crate::net::DEFAULT_LISTEN_PORT.to_string();
            self.listen_port_error = None;
            let _ = self
                .net_tx
                .try_send(NetCommand::ChangeListenPort(crate::net::DEFAULT_LISTEN_PORT));
            request_ui_redraw = true;
        } else if drawer_actions.apply_listen_port {
            match self.listen_port_input.trim().parse::<u16>() {
                Ok(p) if p > 0 => {
                    self.listen_port_error = None;
                    let _ = self.net_tx.try_send(NetCommand::ChangeListenPort(p));
                }
                _ => {
                    self.listen_port_error =
                        Some(strings(self.m3e.lang).err_invalid_port.to_string());
                }
            }
            request_ui_redraw = true;
        }

        if connect_usb_generic {
            let scrcpy_hevc =
                self.video_codec == core_proto::VideoCodec::Hevc && self.host_supports_hevc;
            if self.operating_mode == OperatingMode::ScreenMirror {
                self.usb_mode_sticky = true;
                self.awaiting_mode_frame = true;
                self.waiting_for_mode_video_config_until =
                    Some(Instant::now() + Duration::from_millis(2500));
                let _ = self.net_tx.try_send(NetCommand::ConnectScrcpyAdb {
                    max_size: 1920,
                    fps: 60,
                    audio: true,
                    use_hevc: scrcpy_hevc,
                });
            } else {
                self.usb_mode_sticky = true;
                let _ = self.net_tx.try_send(NetCommand::ConnectUsbAdb {
                    mode: self.operating_mode,
                });
            }
        }
        if drawer_actions.connect_scrcpy_adb {
            let scrcpy_hevc =
                self.video_codec == core_proto::VideoCodec::Hevc && self.host_supports_hevc;
            let _ = self.net_tx.try_send(NetCommand::ConnectScrcpyAdb {
                max_size: 1920,
                fps: 60,
                audio: true,
                use_hevc: scrcpy_hevc,
            });
        }
        if drawer_actions.sync_clipboard {
            self.send_clipboard_from_pc(false);
        }
        if drawer_actions.send_text_input && !self.scrcpy_text_input.is_empty() {
            let text = std::mem::take(&mut self.scrcpy_text_input);
            self.scrcpy_last_event = format!("Text: {text}");
            self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
            let _ = self
                .net_tx
                .try_send(NetCommand::SendScrcpyText(TextInjectEvent { text }));
        }
        for ev in sys_ctrl_actions {
            self.send_system_control(ev);
        }
        if !touch_actions.is_empty()
            && self.operating_mode == OperatingMode::ScreenMirror
            && !self.transport_label.contains("scrcpy")
            && !self.shown_a11y_hint_for_session
        {
            self.shown_a11y_hint_for_session = true;
            let msg = strings(self.m3e.lang).screen_a11y_hint;
            self.show_toast(msg);
        }
        for (action, ptr_id, nx, ny) in touch_actions {
            self.send_touch_event(action, ptr_id, nx, ny);
        }
        for sc in scroll_actions {
            self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
            let _ = self.net_tx.try_send(NetCommand::SendScrcpyScroll(sc));
        }
        for action in input_actions {
            match action {
                PendingInputAction::Key(kc) => {
                    self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
                    let _ = self.net_tx.try_send(NetCommand::SendScrcpyKey(kc));
                }
                PendingInputAction::Text(text) => {
                    self.scrcpy_last_event = format!("Text: {text}");
                    self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
                    let _ = self
                        .net_tx
                        .try_send(NetCommand::SendScrcpyText(TextInjectEvent { text }));
                }
            }
        }

        if request_ui_redraw {
            if let Some(main) = &self.main_win {
                if !main.minimized {
                    main.window.request_redraw();
                }
            }
        }
        self.maybe_log_perf_telemetry();
    }

    fn render_clean_feed(&mut self) {
        if let (Some(cf), Some(renderer)) = (&self.clean_feed, &mut self.renderer) {
            if cf.minimized || cf.surface_config.width == 0 || cf.surface_config.height == 0 {
                return;
            }
            if renderer.render_clean_feed_surface(&cf.surface, &cf.surface_config) {
                self.diag_cf_presents = self.diag_cf_presents.saturating_add(1);
            }
        }
    }

    fn shutdown(&mut self) {
        self.hotkeys = None;
        self.tray = None;
        self.vcam.shutdown();
        self.stop_loopback_sender_only();
        self.stop_audio_loopback_sender_only();
        self.stop_scrcpy_loopback_sender_only();
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
        if self.net_tx.blocking_send(NetCommand::Shutdown(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
        }
        crate::net::stop_bundled_adb_server_if_used();
        self.close_clean_feed();
        self.main_win = None;
        self.renderer = None;
    }
}

impl ApplicationHandler<AppEvent> for GubCamApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.main_win.is_none() {
            if let Err(err) = self.init_main_window(event_loop) {
                tracing::error!(error = %err, "Startup failed");
                event_loop.exit();
                return;
            }
        }

        if !self.auto_started {
            self.auto_started = true;
            if self.config.auto_clean_feed && self.operating_mode != OperatingMode::AudioOnly {
                self.open_clean_feed(event_loop);
            }
            if self.config.auto_vcam {
                self.vcam.set_enabled(true);
                self.vcam_dispatch_needed = true;
            }
            if self.config.auto_scrcpy {
                self.start_scrcpy_loopback();
            } else if self.config.auto_audio_loopback {
                self.operating_mode = OperatingMode::AudioOnly;
                self.m3e.on_mode_changed(OperatingMode::AudioOnly);
                self.dsp_state.set_audio_only(true);
                self.dsp_state.set_screen_mirror(false);
                self.audio_out.set_screen_mirror_active(false);
                self.vcam.set_video_source_active(false);
                self.start_audio_loopback();
            } else if self.config.auto_loopback {
                self.start_loopback();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::NewFrameReady => {
                self.process_pending_frame();
            }
            AppEvent::StatusChanged(update) => {
                self.conn_state = update.state;
                self.device_name = update.device_name.clone();
                self.transport_label = update.transport.clone();
                if matches!(
                    update.state,
                    ConnectionState::Connected | ConnectionState::Streaming
                ) {
                    self.last_activity_at = Instant::now();
                    self.usb_hint_banner = None;
                    if update.transport.contains("USB") || update.transport.contains("ADB") {
                        self.usb_mode_sticky = true;
                        // Auto audio codec: USB -> PCM 48 kHz
                        self.use_opus_loopback = false;
                        self.pace_cushion_ms = CAMERA_JITTER_CUSHION_USB_MS;
                    } else if update.transport.contains("TCP") {
                        self.usb_mode_sticky = false;
                        // Auto audio codec: Wi-Fi -> Opus 10 ms
                        self.use_opus_loopback = true;
                        if self.pace_cushion_ms < 60.0 {
                            self.pace_cushion_ms = CAMERA_JITTER_CUSHION_WIFI_INIT_MS;
                        }
                    } else if update.transport.contains("Loopback") {
                        self.usb_mode_sticky = false;
                    }
                } else if update.state == ConnectionState::Error
                    && update.transport.contains("USB")
                {
                    let s = strings(self.m3e.lang);
                    let detail_lc = update.detail.to_lowercase();
                    let friendly = if detail_lc.contains("unauthorized") {
                        s.usb_err_unauthorized
                    } else if detail_lc.contains("offline") {
                        s.usb_err_offline
                    } else {
                        s.usb_err_no_device
                    };
                    self.usb_hint_banner = Some(friendly.to_string());
                    self.show_toast(friendly);
                }
                self.decoder_backend = update.decoder_backend;
                self.status_detail = update.detail;
                match update.state {
                    ConnectionState::Connected | ConnectionState::Streaming => {
                        if self.m3e.qr_modal_open {
                            self.m3e.set_qr_modal_open(false);
                        }
                        if !update.device_name.is_empty() && update.device_name != "None" {
                            self.devices
                                .upsert_device(&update.device_name, &update.transport, true);
                        }
                    }
                    ConnectionState::Disconnected
                    | ConnectionState::Listening
                    | ConnectionState::Error => {
                        if !update.device_name.is_empty() && update.device_name != "None" {
                            self.devices
                                .upsert_device(&update.device_name, &update.transport, false);
                        }
                        self.devices.remove_disconnected_real();
                        self.reset_session_state();
                    }
                    _ => {}
                }
                if let Some(cf) = &self.clean_feed {
                    cf.window.set_title(&self.clean_feed_title());
                }
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::OperatingModeChanged(mode) => {
                let prev = self.operating_mode;
                let was_adb_scrcpy = self.transport_label.contains("scrcpy");
                let is_usb_conn = self.transport_label.contains("USB")
                    || self.transport_label.contains("ADB")
                    || self.usb_mode_sticky;
                let is_live_non_scrcpy = matches!(
                    self.conn_state,
                    ConnectionState::Connected | ConnectionState::Streaming
                ) && !was_adb_scrcpy;
                if mode == OperatingMode::ScreenMirror && is_usb_conn && is_live_non_scrcpy {
                    tracing::info!(?prev, ?mode, "Upgrading USB session to native ADB scrcpy");
                    let scrcpy_hevc = self.video_codec == core_proto::VideoCodec::Hevc
                        && self.host_supports_hevc;
                    self.operating_mode = mode;
                    self.m3e.on_mode_changed(mode);
                    self.clear_live_preview();
                    self.awaiting_mode_frame = true;
                    self.waiting_for_mode_video_config_until =
                        Some(Instant::now() + Duration::from_millis(2500));
                    let _ = self.net_tx.try_send(NetCommand::ConnectScrcpyAdb {
                        max_size: 1920,
                        fps: 60,
                        audio: true,
                        use_hevc: scrcpy_hevc,
                    });
                } else if prev != mode {
                    tracing::info!(?prev, ?mode, was_adb_scrcpy, is_usb_conn, "Remote OperatingModeChanged");
                    if was_adb_scrcpy && mode != OperatingMode::ScreenMirror {
                        self.operating_mode = mode;
                        self.m3e.on_mode_changed(mode);
                        self.dsp_state.set_audio_only(mode == OperatingMode::AudioOnly);
                        self.clear_live_preview();
                        self.awaiting_mode_frame = mode != OperatingMode::AudioOnly;
                        self.waiting_for_mode_video_config_until =
                            if mode == OperatingMode::CameraAudio {
                                Some(Instant::now() + Duration::from_millis(2500))
                            } else {
                                None
                            };
                        let _ = self.net_tx.try_send(NetCommand::ConnectUsbAdb { mode });
                    } else {
                        let cam_audio_swap = matches!(
                            (prev, mode),
                            (OperatingMode::CameraAudio, OperatingMode::AudioOnly)
                                | (OperatingMode::AudioOnly, OperatingMode::CameraAudio)
                        );
                        if mode == OperatingMode::ScreenMirror || !cam_audio_swap {
                            self.clear_live_preview();
                        } else if mode == OperatingMode::CameraAudio {
                            self.awaiting_mode_frame = true;
                        }
                        self.operating_mode = mode;
                        self.m3e.on_mode_changed(mode);
                    }
                } else {
                    self.operating_mode = mode;
                    self.m3e.on_mode_changed(mode);
                }
                self.dsp_state.set_audio_only(mode == OperatingMode::AudioOnly);
                let is_scr = mode == OperatingMode::ScreenMirror;
                self.dsp_state.set_screen_mirror(is_scr);
                self.audio_out.set_screen_mirror_active(is_scr);
                if prev != mode {
                    if mode == OperatingMode::ScreenMirror {
                        if let Some(renderer) = &mut self.renderer {
                            renderer.set_sensor_rotation_steps(0);
                            renderer.set_front_camera(false);
                        }
                    }
                    self.apply_grade_and_rerender();
                }
                if mode == OperatingMode::AudioOnly {
                    self.vcam.set_video_source_active(false);
                    self.frame_slot.discard();
                } else if self.vcam.vcam_enabled {
                    self.vcam_dispatch_needed = true;
                }
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::ModeSwitchRejected { active_mode, error } => {
                self.operating_mode = active_mode;
                self.m3e.on_mode_changed(active_mode);
                self.awaiting_mode_frame = false;
                self.waiting_for_mode_video_config_until = None;
                let is_scr = active_mode == OperatingMode::ScreenMirror;
                self.dsp_state.set_audio_only(active_mode == OperatingMode::AudioOnly);
                self.dsp_state.set_screen_mirror(is_scr);
                self.audio_out.set_screen_mirror_active(is_scr);
                if active_mode == OperatingMode::AudioOnly {
                    self.vcam.set_video_source_active(false);
                    self.frame_slot.discard();
                }
                let msg = error.unwrap_or_else(|| "Mode switch rejected by phone".to_string());
                self.show_toast(msg);
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::AudioConfigChanged(cfg) => {
                self.use_opus_loopback = cfg.codec == core_proto::AudioCodec::Opus;
                self.active_audio_cfg = Some(cfg);
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::VideoConfigChanged {
                codec,
                width,
                height,
                fps_x100,
                sensor_rot_deg,
            } => {
                self.last_activity_at = Instant::now();
                self.waiting_for_mode_video_config_until = None;
                self.reset_video_pacer();
                self.active_stream_codec = codec;
                if self.operating_mode == OperatingMode::CameraAudio && width >= 320 && height >= 240
                {
                    self.video_codec = codec;
                    self.video_width = width;
                    self.video_height = height;
                    let fps = (fps_x100 / 100).max(15);
                    self.video_fps = fps;
                }
                if let Some(renderer) = &mut self.renderer {
                    if !self.grade.freeze_frame
                        && (!renderer.has_live_frame()
                            || self.operating_mode == OperatingMode::ScreenMirror)
                    {
                        renderer.set_sensor_rotation_steps(((sensor_rot_deg % 360) / 90) as u32);
                    }
                }
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::SessionActivity => {
                self.last_activity_at = Instant::now();
            }
            AppEvent::AudioMeterUpdated => {
                self.last_activity_at = Instant::now();
                if self.operating_mode == OperatingMode::AudioOnly {
                    self.request_main_redraw_paced();
                }
            }
            AppEvent::RemoteMuteChanged(muted) => {
                self.dsp_cfg.muted = muted;
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::RxBitrateUpdated(kbps) => {
                self.rx_bitrate_kbps = kbps;
                if !self.is_live_video_streaming() && self.show_telemetry_hud {
                    self.request_main_redraw_paced();
                }
            }
            AppEvent::AudioEndpointsRefreshed(endpoints) => {
                self.endpoints = endpoints;
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::LoopbackStopped => {
                self.loopback_stop = None;
                self.loopback_thread = None;
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::AudioLoopbackStopped => {
                self.audio_loopback_stop = None;
                self.audio_loopback_thread = None;
                self.audio_meter.reset();
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::ScrcpyLoopbackStopped => {
                self.scrcpy_loopback_stop = None;
                self.scrcpy_loopback_thread = None;
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::ClipboardFromRemote(text) => {
                let h = clipboard_text_hash(&text);
                if h != self.last_clipboard_hash {
                    self.last_clipboard_hash = h;
                    if write_clipboard_text(&text).is_ok() {
                        self.scrcpy_last_event = "Clipboard synced <- Android".to_string();
                    }
                }
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::TrayCommand(cmd) => match cmd {
                TrayCommand::ToggleWindow => {
                    self.toggle_main_window_visibility();
                }
                TrayCommand::ToggleMute => {
                    self.dsp_cfg.muted = !self.dsp_cfg.muted;
                    let _ = self.net_tx.try_send(NetCommand::SendMute(self.dsp_cfg.muted));
                    if let Some(main) = &self.main_win {
                        if !main.minimized {
                            main.window.request_redraw();
                        }
                    }
                }
                TrayCommand::ToggleCleanFeed => {
                    if self.clean_feed.is_some() {
                        self.close_clean_feed();
                    } else {
                        self.open_clean_feed(event_loop);
                    }
                    if let Some(main) = &self.main_win {
                        if !main.minimized {
                            main.window.request_redraw();
                        }
                    }
                }
                TrayCommand::ToggleVCam => {
                    if !self.vcam.vcam_enabled
                        && self.vcam.os_supported
                        && !self.vcam.clsid_registered
                    {
                        self.show_main_from_tray();
                        self.vcam_install_prompt_open = true;
                    } else if !self.vcam.os_supported {
                        self.show_toast(strings(self.m3e.lang).tip_vcam_win11_only);
                    } else {
                        let next = !self.vcam.vcam_enabled;
                        self.vcam.set_enabled(next);
                        self.settings.vcam_enabled = self.vcam.vcam_enabled;
                        self.settings.save(&self.config.data_dir);
                        if next {
                            self.vcam_dispatch_needed = true;
                        }
                    }
                    if let Some(main) = &self.main_win {
                        if !main.minimized {
                            main.window.request_redraw();
                        }
                    }
                }
                TrayCommand::Quit => {
                    tracing::info!("Quit requested from System Tray; shutting down cleanly");
                    self.shutdown();
                    event_loop.exit();
                }
            },
            AppEvent::Hotkey(action) => match action {
                HotkeyAction::ToggleMute => {
                    self.dsp_cfg.muted = !self.dsp_cfg.muted;
                    let _ = self.net_tx.try_send(NetCommand::SendMute(self.dsp_cfg.muted));
                    let s = strings(self.m3e.lang);
                    let msg = if self.dsp_cfg.muted {
                        s.audio_mic_muted_badge
                    } else {
                        s.audio_mic_title
                    };
                    self.show_toast(msg);
                }
                HotkeyAction::ToggleFreezePrivacy => {
                    let next = !(self.grade.privacy_shield || self.grade.freeze_frame);
                    self.sync_privacy_and_freeze(next, next);
                    let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                        CameraControlCmd::SetPrivacyShield { enabled: next },
                    ));
                    let s = strings(self.m3e.lang);
                    self.show_toast(if next {
                        s.lbl_vcam_privacy
                    } else {
                        s.status_streaming
                    });
                }
                HotkeyAction::ToggleCleanFeed => {
                    if self.clean_feed.is_some() {
                        self.close_clean_feed();
                    } else {
                        self.open_clean_feed(event_loop);
                    }
                    if let Some(main) = &self.main_win {
                        if !main.minimized {
                            main.window.request_redraw();
                        }
                    }
                }
                HotkeyAction::ToggleTorch => {
                    self.torch_enabled = !self.torch_enabled;
                    let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                        CameraControlCmd::SetTorch {
                            enabled: self.torch_enabled,
                            strength: None,
                        },
                    ));
                    if let Some(main) = &self.main_win {
                        if !main.minimized {
                            main.window.request_redraw();
                        }
                    }
                }
                HotkeyAction::ModeCamera => {
                    self.switch_operating_mode(OperatingMode::CameraAudio);
                }
                HotkeyAction::ModeAudio => {
                    self.switch_operating_mode(OperatingMode::AudioOnly);
                }
                HotkeyAction::ModeScreen => {
                    self.switch_operating_mode(OperatingMode::ScreenMirror);
                }
            },
            AppEvent::CameraCapabilitiesReceived(caps) => {
                if let Some(first) = caps.lenses.first() {
                    if !caps.lenses.iter().any(|l| l.camera_id == self.active_camera_id) {
                        self.active_camera_id = first.camera_id.clone();
                    }
                }
                self.camera_caps = Some(caps);
                self.camera_synced_in_session = false;
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::CameraStateSynced(sync) => {
                let first_sync = !self.camera_synced_in_session;
                self.camera_synced_in_session = true;
                let same_lens = self.active_camera_id == sync.active_camera_id;
                let was_lens_switch = !first_sync && (self.pending_lens_switch || !same_lens);
                self.pending_lens_switch = false;
                if first_sync
                    || (!was_lens_switch
                        && (sync.width != self.video_width || sync.height != self.video_height))
                {
                    self.preferred_video_width = sync.width;
                    self.preferred_video_height = sync.height;
                }
                if first_sync || (!was_lens_switch && sync.fps != self.video_fps) {
                    self.preferred_video_fps = sync.fps;
                }
                self.active_camera_id = sync.active_camera_id;
                self.video_width = sync.width;
                self.video_height = sync.height;
                self.video_fps = sync.fps;
                self.video_bitrate_kbps = sync.bitrate_kbps;
                self.video_codec = sync.codec;
                self.zoom_ratio = sync.zoom_ratio;
                self.torch_enabled = sync.torch_enabled;
                if self.thermal_guard.level() == ThrottleLevel::Normal {
                    self.thermal_guard.set_target_profile(
                        sync.width,
                        sync.height,
                        sync.fps,
                        sync.bitrate_kbps,
                        sync.codec,
                    );
                }
                if let Some(renderer) = &mut self.renderer {
                    let is_screen = self.operating_mode == OperatingMode::ScreenMirror;
                    if is_screen || !renderer.has_live_frame() {
                        renderer.set_sensor_rotation_steps(if is_screen {
                            0
                        } else {
                            ((sync.sensor_rot_deg % 360) / 90) as u32
                        });
                        renderer.set_front_camera(sync.is_front && !is_screen);
                    }
                }
                let rot_steps = ((sync.rotation_deg % 360) / 90) as u32;
                if self.grade.rotation_steps != rot_steps
                    || self.grade.mirror_x != sync.mirror_x
                    || self.grade.mirror_y != sync.mirror_y
                    || self.grade.privacy_shield != sync.privacy_shield
                {
                    self.vcam.set_privacy_shield(sync.privacy_shield);
                    self.grade.privacy_shield = sync.privacy_shield;
                    self.grade.rotation_steps = rot_steps;
                    self.grade.mirror_x = sync.mirror_x;
                    self.grade.mirror_y = sync.mirror_y;
                    self.apply_grade_and_rerender();
                }
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::VCamOpFinished { op, outcome } => {
                self.vcam_op_in_progress = None;
                let s = strings(self.m3e.lang);
                match (op, outcome) {
                    (VCamOpKind::Install, VCamInstallOutcome::Success) => {
                        self.vcam_install_prompt_open = false;
                        self.settings.vcam_install_prompt_dismissed = true;
                        self.vcam
                            .refresh_registration(self.config.portable, &self.config.data_dir);
                        self.vcam.set_enabled(true);
                        self.settings.vcam_enabled = self.vcam.vcam_enabled;
                        self.settings.save(&self.config.data_dir);
                        self.vcam_dispatch_needed = true;
                        self.show_toast(s.toast_vcam_installed);
                    }
                    (VCamOpKind::Install, VCamInstallOutcome::Cancelled) => {
                        self.show_toast(s.toast_vcam_install_cancelled);
                    }
                    (VCamOpKind::Install, VCamInstallOutcome::Failed(err)) => {
                        tracing::error!(error = %err, "Elevated VCam registration failed");
                        self.show_toast(format!("{}: {err}", s.toast_vcam_install_failed));
                    }
                    (VCamOpKind::Uninstall, VCamInstallOutcome::Success) => {
                        self.vcam
                            .refresh_registration(self.config.portable, &self.config.data_dir);
                        self.settings.vcam_enabled = false;
                        self.settings.vcam_install_prompt_dismissed = true;
                        self.settings.save(&self.config.data_dir);
                        self.show_toast(s.toast_vcam_uninstalled);
                    }
                    (VCamOpKind::Uninstall, VCamInstallOutcome::Cancelled) => {
                        self.vcam
                            .refresh_registration(self.config.portable, &self.config.data_dir);
                        self.show_toast(s.toast_vcam_uninstall_cancelled);
                    }
                    (VCamOpKind::Uninstall, VCamInstallOutcome::Failed(err)) => {
                        self.vcam
                            .refresh_registration(self.config.portable, &self.config.data_dir);
                        tracing::error!(error = %err, "Elevated VCam unregistration failed");
                        self.show_toast(format!("{}: {err}", s.toast_vcam_uninstall_failed));
                    }
                }
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::DeviceHealthUpdated(report) => {
                let temp_c = report.battery_temp_decideg_c as f32 / 10.0;
                self.telemetry.battery_pct = Some(report.battery_percent);
                self.telemetry.charging = report.charging_state != 0;
                self.telemetry.phone_temp_c = Some(temp_c);
                self.telemetry.thermal_status = report.android_thermal_status;
                self.telemetry.dropped_frames = report.encoder_dropped_frames;
                self.telemetry.bitrate_kbps = report.tx_bitrate_kbps;
                if let Some(active_id) = self.devices.active_id() {
                    self.devices.set_health(active_id, report.clone());
                }
                if let Some(cmds) = self
                    .thermal_guard
                    .evaluate(temp_c, report.android_thermal_status)
                {
                    let level = self.thermal_guard.level();
                    self.telemetry.throttle_level = level;
                    for cmd in cmds {
                        if matches!(cmd, CameraControlCmd::SetTorch { enabled: false, .. }) {
                            self.torch_enabled = false;
                        }
                        let _ = self.net_tx.try_send(NetCommand::SendCameraControl(cmd));
                    }
                    if level != ThrottleLevel::Normal {
                        let msg = strings(self.m3e.lang).toast_thermal_guard;
                        self.show_toast(msg);
                    }
                }
                if !self.is_live_video_streaming() && self.show_telemetry_hud {
                    self.request_main_redraw_paced();
                }
            }
            AppEvent::ListenPortChanged { port, error } => {
                let s = strings(self.m3e.lang);
                match error {
                    None => {
                        self.config.listen_port = port;
                        self.listen_port_input = port.to_string();
                        self.listen_port_error = None;
                        self.settings.listen_port = if port == crate::net::DEFAULT_LISTEN_PORT {
                            None
                        } else {
                            Some(port)
                        };
                        self.settings.save(&self.config.data_dir);
                        self.m3e.regenerate_pairing(port);
                        let _ = self
                            .net_tx
                            .try_send(NetCommand::SetQrToken(self.m3e.pairing_token.clone()));
                        if !matches!(
                            self.conn_state,
                            ConnectionState::Connected | ConnectionState::Streaming
                        ) {
                            self.transport_label = format!("TCP :{port}");
                            self.status_detail = format!("Listening on 0.0.0.0:{port}");
                        }
                        self.show_toast(format!("{} {port}", s.toast_port_updated));
                    }
                    Some(err) => {
                        self.listen_port_error = Some(format!("{} {err}", s.err_port_bind));
                    }
                }
                if let Some(main) = &self.main_win {
                    if !main.minimized {
                        main.window.request_redraw();
                    }
                }
            }
            AppEvent::ClockSyncUpdated { rtt_ms, offset_us: _ } => {
                self.telemetry.rtt_ms = rtt_ms.max(0.0);
                if !self.is_live_video_streaming() && self.show_telemetry_hud {
                    self.request_main_redraw_paced();
                }
            }
            AppEvent::AccessKit(ak_event) => {
                if let Some(main) = &mut self.main_win {
                    if main.window.id() == ak_event.window_id {
                        match ak_event.window_event {
                            AccessKitWindowEvent::InitialTreeRequested => {
                                main.egui_ctx.enable_accesskit();
                                main.window.request_redraw();
                            }
                            AccessKitWindowEvent::ActionRequested(request) => {
                                main.egui_state.on_accesskit_action_request(request);
                                main.window.request_redraw();
                            }
                            AccessKitWindowEvent::AccessibilityDeactivated => {
                                main.egui_ctx.disable_accesskit();
                            }
                        }
                    }
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let is_main = self
            .main_win
            .as_ref()
            .is_some_and(|m| m.window.id() == window_id);
        let is_cf = self
            .clean_feed
            .as_ref()
            .is_some_and(|c| c.window.id() == window_id);

        if is_main {
            // Track pointer activity for floating toolbar reveal & frameless 8-way resize.
            let mut suppress_cursor_repaint = false;
            match &event {
                WindowEvent::CursorMoved { position, .. } => {
                    let px = position.x as f32;
                    let py = position.y as f32;
                    self.main_cursor_pos = Some((px, py));
                    let was_hidden = self.m3e.toolbar_reveal.target < 0.5;
                    self.m3e.record_pointer_activity();

                    let (cur_resize, logical_pos) = if let Some(main) = &self.main_win {
                        let scale = main.window.scale_factor() as f32;
                        let sz = main.window.inner_size();
                        let dir = if !main.window.is_maximized() {
                            Self::compute_resize_direction(
                                (px, py),
                                sz.width as f32,
                                sz.height as f32,
                                RESIZE_BORDER_LOGICAL_PX * scale,
                            )
                        } else {
                            None
                        };
                        (dir, Pos2::new(px / scale.max(0.5), py / scale.max(0.5)))
                    } else {
                        (None, Pos2::ZERO)
                    };
                    let resize_changed = cur_resize != self.last_resize_dir;
                    self.last_resize_dir = cur_resize;

                    if self.operating_mode == OperatingMode::ScreenMirror && !self.any_modal_open() {
                        if let Some(main) = &self.main_win {
                            let is_tab_or_nav = matches!(
                                &event,
                                WindowEvent::KeyboardInput { event: ke, .. }
                                    if matches!(
                                        ke.physical_key,
                                        winit::keyboard::PhysicalKey::Code(
                                            winit::keyboard::KeyCode::Tab
                                                | winit::keyboard::KeyCode::Enter
                                                | winit::keyboard::KeyCode::Space
                                                | winit::keyboard::KeyCode::ArrowUp
                                                | winit::keyboard::KeyCode::ArrowDown
                                                | winit::keyboard::KeyCode::ArrowLeft
                                                | winit::keyboard::KeyCode::ArrowRight
                                        )
                                    )
                            );
                            if is_tab_or_nav && !main.egui_ctx.text_edit_focused() {
                                // Handled below as Android ScreenMirror input; never let Tab move egui focus.
                            }
                        }
                    }
                    if was_hidden {
                        if let Some(main) = &self.main_win {
                            if !main.minimized {
                                main.window.request_redraw();
                            }
                        }
                    } else if self.is_live_video_streaming()
                        && !self.any_modal_open()
                        && !resize_changed
                        && !self.preview_pointer_down
                    {
                        if let Some(prev_rect) = self.last_preview_rect {
                            // Inside the live video canvas (away from titlebar, dock & edges):
                            // do not drive render_fps above camera_fps just from mouse hover.
                            if prev_rect.shrink(4.0).contains(logical_pos) {
                                suppress_cursor_repaint = true;
                            }
                        }
                    }
                }
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } => {
                    if let (Some(main), Some(pos)) = (&self.main_win, self.main_cursor_pos) {
                        if !main.window.is_maximized() {
                            let margin =
                                RESIZE_BORDER_LOGICAL_PX * (main.window.scale_factor() as f32);
                            let sz = main.window.inner_size();
                            if let Some(dir) = Self::compute_resize_direction(
                                pos,
                                sz.width as f32,
                                sz.height as f32,
                                margin,
                            ) {
                                let _ = main.window.drag_resize_window(dir);
                                return;
                            }
                        }
                    }
                }
                _ => {}
            }

            let any_modal = self.any_modal_open();
            let is_screen_mode = self.operating_mode == OperatingMode::ScreenMirror;
            if let Some(main) = &mut self.main_win {
                let is_redraw = matches!(event, WindowEvent::RedrawRequested);
                // Do not forward minimized 0x0 / iconic resize events into egui so cached
                // panel heights (such as Panel::top) never shrink during taskbar minimize.
                // Also avoid forwarding Tab/Enter/Space/arrows into egui in ScreenMirror
                // without an open modal or focused TextEdit so focus never leaves video.
                let skip_egui = match &event {
                    WindowEvent::Resized(sz) => {
                        sz.width == 0
                            || sz.height == 0
                            || main.window.is_minimized() == Some(true)
                    }
                    WindowEvent::KeyboardInput { event: ke, .. }
                        if is_screen_mode && !any_modal && !main.egui_ctx.text_edit_focused() =>
                    {
                        matches!(
                            ke.physical_key,
                            winit::keyboard::PhysicalKey::Code(
                                winit::keyboard::KeyCode::Tab
                                    | winit::keyboard::KeyCode::Enter
                                    | winit::keyboard::KeyCode::Space
                                    | winit::keyboard::KeyCode::ArrowUp
                                    | winit::keyboard::KeyCode::ArrowDown
                                    | winit::keyboard::KeyCode::ArrowLeft
                                    | winit::keyboard::KeyCode::ArrowRight
                            )
                        )
                    }
                    _ => false,
                };
                if !skip_egui {
                    let resp = main.egui_state.on_window_event(main.window.as_ref(), &event);
                    if resp.repaint && !is_redraw && !main.minimized && !suppress_cursor_repaint {
                        // Pace input-driven redraws to ~60 FPS so mouse movement never spins the GPU.
                        let elapsed = self.last_main_redraw.elapsed();
                        if elapsed >= Duration::from_millis(16) {
                            main.window.request_redraw();
                        } else {
                            let due = Instant::now() + (Duration::from_millis(16) - elapsed);
                            self.egui_repaint_at =
                                Some(self.egui_repaint_at.map_or(due, |cur| cur.min(due)));
                        }
                    }
                }
            }

            match event {
                WindowEvent::CloseRequested => {
                    if self.m3e.close_to_tray && self.tray.is_some() {
                        tracing::info!("Main Window close requested; minimizing to tray");
                        self.hide_main_to_tray();
                    } else {
                        tracing::info!("Main Window close requested; shutting down cleanly");
                        self.shutdown();
                        event_loop.exit();
                    }
                }
                WindowEvent::Resized(new_size) => {
                    if let (Some(main), Some(renderer)) = (&mut self.main_win, &self.renderer) {
                        if new_size.width == 0
                            || new_size.height == 0
                            || main.window.is_minimized() == Some(true)
                        {
                            main.minimized = true;
                        } else {
                            let was_minimized = main.minimized || self.main_window_hidden;
                            main.minimized = false;
                            self.main_window_hidden = false;
                            main.surface_config.width = new_size.width;
                            main.surface_config.height = new_size.height;
                            if was_minimized {
                                refresh_frameless_window_frame(&main.window);
                                self.restore_settle_remaining = 2;
                                self.restore_settle_at =
                                    Some(Instant::now() + Duration::from_millis(60));
                            }
                            main.surface
                                .configure(&renderer.device, &main.surface_config);
                            self.main_force_redraw = true;
                            main.window.request_redraw();
                        }
                    }
                }
                WindowEvent::Focused(false) => {
                    self.release_active_screen_inputs();
                }
                WindowEvent::Focused(true) | WindowEvent::Occluded(false) => {
                    if let (Some(main), Some(renderer)) = (&mut self.main_win, &self.renderer) {
                        let sz = main.window.inner_size();
                        if sz.width > 0
                            && sz.height > 0
                            && (main.minimized
                                || self.main_window_hidden
                                || self.restore_settle_remaining > 0)
                        {
                            main.minimized = false;
                            self.main_window_hidden = false;
                            main.surface_config.width = sz.width;
                            main.surface_config.height = sz.height;
                            refresh_frameless_window_frame(&main.window);
                            main.surface
                                .configure(&renderer.device, &main.surface_config);
                            self.main_force_redraw = true;
                            main.window.request_redraw();
                        }
                    }
                }
                WindowEvent::ModifiersChanged(mods) => {
                    self.main_mods = mods.state();
                }
                WindowEvent::KeyboardInput { event, .. } => {
                    let main_text_edit_focused = self
                        .main_win
                        .as_ref()
                        .is_some_and(|m| m.egui_ctx.text_edit_focused());
                    if self.operating_mode == OperatingMode::ScreenMirror
                        && !self.any_modal_open()
                        && !main_text_edit_focused
                    {
                        if let Some(kc) = winit_key_to_android_keycode(&event.physical_key) {
                            let is_ctrl_only = self.main_mods.control_key()
                                && !self.main_mods.alt_key();
                            let is_local_mute = kc == 41
                                && is_ctrl_only
                                && !self.main_mods.shift_key();
                            if is_local_mute {
                                // Handled locally by MUTE_SHORTCUT; never forward Ctrl+M to Android.
                            } else if kc == 50 && is_ctrl_only {
                                // Ctrl+V (layout-independent): push PC clipboard to Android and paste.
                                if event.state == ElementState::Pressed && !event.repeat {
                                    self.send_clipboard_from_pc(true);
                                }
                            } else if self.transport_label.contains("scrcpy") {
                                let is_app_shortcut = self.main_mods.control_key()
                                    && self.main_mods.alt_key();
                                if !is_app_shortcut {
                                    let ev = KeyCodeEvent {
                                        action: if event.state == ElementState::Pressed {
                                            KeyAction::Down
                                        } else {
                                            KeyAction::Up
                                        },
                                        flags: 0,
                                        repeat: u16::from(event.repeat),
                                        android_keycode: kc,
                                        meta_state: winit_modifiers_to_android_meta(self.main_mods),
                                    };
                                    self.scrcpy_input_sent =
                                        self.scrcpy_input_sent.wrapping_add(1);
                                    let _ = self.net_tx.try_send(NetCommand::SendScrcpyKey(ev));
                                }
                            } else if is_ctrl_only && matches!(kc, 29 | 31 | 52) {
                                // Wi-Fi Screen Mirror: layout-independent Ctrl+A / Ctrl+C / Ctrl+X.
                                if event.state == ElementState::Pressed && !event.repeat {
                                    let ev = KeyCodeEvent {
                                        action: KeyAction::Down,
                                        flags: 0,
                                        repeat: 0,
                                        android_keycode: kc,
                                        meta_state: winit_modifiers_to_android_meta(self.main_mods),
                                    };
                                    self.scrcpy_input_sent =
                                        self.scrcpy_input_sent.wrapping_add(1);
                                    let _ = self.net_tx.try_send(NetCommand::SendScrcpyKey(ev));
                                }
                            } else if event.state == ElementState::Pressed
                                && !self.main_mods.control_key()
                                && !self.main_mods.alt_key()
                                && matches!(kc, 19 | 20 | 21 | 22 | 61 | 62 | 66)
                            {
                                // Forward Tab/Enter/Space/arrows directly in Wi-Fi Screen Mirror when
                                // egui skipped them to prevent focus hijacking.
                                let ev = KeyCodeEvent {
                                    action: KeyAction::Down,
                                    flags: 0,
                                    repeat: u16::from(event.repeat),
                                    android_keycode: kc,
                                    meta_state: winit_modifiers_to_android_meta(self.main_mods),
                                };
                                self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
                                let _ = self.net_tx.try_send(NetCommand::SendScrcpyKey(ev));
                            }
                        }
                    }
                }
                WindowEvent::Moved(_) => {
                    self.last_moved_at = Instant::now();
                }
                WindowEvent::ThemeChanged(_) => {
                    if self.m3e.refresh_system_theme() {
                        if let Some(main) = &self.main_win {
                            if !main.minimized {
                                main.window.request_redraw();
                            }
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    // M12: Recover from tray-hidden/minimized state if Windows restored the window
                    // while blocking SetForegroundWindow so RedrawRequested never returns blank.
                    if let (Some(main), Some(renderer)) = (&mut self.main_win, &self.renderer) {
                        if main.minimized
                            && main.window.is_visible() == Some(true)
                            && main.window.is_minimized() != Some(true)
                        {
                            let sz = main.window.inner_size();
                            if sz.width > 0 && sz.height > 0 {
                                main.minimized = false;
                                self.main_window_hidden = false;
                                main.surface_config.width = sz.width;
                                main.surface_config.height = sz.height;
                                refresh_frameless_window_frame(&main.window);
                                main.surface
                                    .configure(&renderer.device, &main.surface_config);
                                self.main_force_redraw = true;
                            }
                        }
                    }
                    // During active window dragging or rapid UI events without a fresh video frame,
                    // pace UI-only redraws to ~60 FPS; never throttle freshly paced video frames.
                    let now_tick = Instant::now();
                    if self
                        .next_video_present_at
                        .is_some_and(|due| now_tick + Duration::from_micros(500) >= due)
                    {
                        self.process_pending_frame();
                    }
                    let elapsed = self.last_main_redraw.elapsed();
                    if !self.main_force_redraw
                        && !self.pending_video_present
                        && elapsed < Duration::from_millis(14)
                    {
                        let due = self.last_main_redraw + Duration::from_millis(16);
                        self.egui_repaint_at =
                            Some(self.egui_repaint_at.map_or(due, |cur| cur.min(due)));
                        return;
                    }
                    let dragging = self.last_moved_at.elapsed() < Duration::from_millis(120);
                    if !dragging
                        || self.main_force_redraw
                        || self.pending_video_present
                        || elapsed >= Duration::from_millis(33)
                    {
                        self.main_force_redraw = false;
                        self.render_main_window(event_loop);
                    }
                }
                _ => {}
            }
        } else if is_cf {
            match event {
                WindowEvent::CloseRequested => {
                    self.close_clean_feed();
                    if let Some(main) = &self.main_win {
                        if !main.minimized {
                            main.window.request_redraw();
                        }
                    }
                }
                WindowEvent::Focused(focused) => {
                    self.cf_focused = focused;
                    if !focused {
                        self.release_active_screen_inputs();
                    }
                }
                WindowEvent::Resized(new_size) => {
                    if let (Some(cf), Some(renderer)) = (&mut self.clean_feed, &self.renderer) {
                        if new_size.width == 0
                            || new_size.height == 0
                            || cf.window.is_minimized() == Some(true)
                        {
                            cf.minimized = true;
                        } else {
                            cf.minimized = false;
                            cf.surface_config.width = new_size.width;
                            cf.surface_config.height = new_size.height;
                            cf.surface.configure(&renderer.device, &cf.surface_config);
                            cf.window.request_redraw();
                        }
                    }
                }
                WindowEvent::ModifiersChanged(mods) => {
                    self.cf_mods = mods.state();
                }
                WindowEvent::CursorMoved { position, .. } => {
                    self.cf_cursor_pos = Some((position.x as f32, position.y as f32));
                    if self.cf_accept_input
                        && self.operating_mode == OperatingMode::ScreenMirror
                        && self.cf_mouse_down
                    {
                        if let (Some(cf), Some(r)) = (&self.clean_feed, &self.renderer) {
                            let (vw, vh) = r.video_dimensions();
                            if let Some((nx, ny)) = window_pos_to_norm_uv_clamped(
                                position.x as f32,
                                position.y as f32,
                                cf.surface_config.width,
                                cf.surface_config.height,
                                vw,
                                vh,
                            ) {
                                let moved = self.last_cf_touch_uv.is_none_or(|(lx, ly)| {
                                    (nx - lx).abs() > 1e-4 || (ny - ly).abs() > 1e-4
                                });
                                if moved {
                                    self.last_cf_touch_uv = Some((nx, ny));
                                    self.send_touch_event(
                                        TouchAction::Move,
                                        POINTER_ID_MOUSE,
                                        nx,
                                        ny,
                                    );
                                    if self.cf_pinch_active {
                                        let c = self.cf_pinch_center.unwrap_or((0.5, 0.5));
                                        let (vx, vy) = compute_virtual_finger(nx, ny, c);
                                        self.send_touch_event(
                                            TouchAction::Move,
                                            POINTER_ID_VIRTUAL_FINGER,
                                            vx,
                                            vy,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                WindowEvent::Moved(_) => {
                    self.last_moved_at = Instant::now();
                }
                WindowEvent::MouseInput {
                    state,
                    button: MouseButton::Left,
                    ..
                } => {
                    if state == ElementState::Pressed
                        && !(self.cf_accept_input && self.operating_mode == OperatingMode::ScreenMirror)
                    {
                        if let Some(cf) = &self.clean_feed {
                            let _ = cf.window.drag_window();
                        }
                        return;
                    }
                    if self.cf_accept_input && self.operating_mode == OperatingMode::ScreenMirror {
                        let mapped_strict = match (&self.clean_feed, &self.renderer, self.cf_cursor_pos) {
                            (Some(cf), Some(r), Some((px, py))) => {
                                let (vw, vh) = r.video_dimensions();
                                window_pos_to_norm_uv(
                                    px,
                                    py,
                                    cf.surface_config.width,
                                    cf.surface_config.height,
                                    vw,
                                    vh,
                                )
                            }
                            _ => None,
                        };
                        let mapped_clamped = match (&self.clean_feed, &self.renderer, self.cf_cursor_pos) {
                            (Some(cf), Some(r), Some((px, py))) => {
                                let (vw, vh) = r.video_dimensions();
                                window_pos_to_norm_uv_clamped(
                                    px,
                                    py,
                                    cf.surface_config.width,
                                    cf.surface_config.height,
                                    vw,
                                    vh,
                                )
                            }
                            _ => None,
                        };
                        match state {
                            ElementState::Pressed => {
                                if let Some((nx, ny)) = mapped_strict {
                                    self.cf_mouse_down = true;
                                    self.last_cf_touch_uv = Some((nx, ny));
                                    self.send_touch_event(
                                        TouchAction::Down,
                                        POINTER_ID_MOUSE,
                                        nx,
                                        ny,
                                    );
                                    if self.cf_mods.control_key() {
                                        let c = (0.5, 0.5);
                                        let (vx, vy) = compute_virtual_finger(nx, ny, c);
                                        self.cf_pinch_center = Some(c);
                                        self.cf_pinch_active = true;
                                        self.send_touch_event(
                                            TouchAction::Down,
                                            POINTER_ID_VIRTUAL_FINGER,
                                            vx,
                                            vy,
                                        );
                                    }
                                }
                            }
                            ElementState::Released => {
                                if self.cf_mouse_down {
                                    self.cf_mouse_down = false;
                                    let (nx, ny) = mapped_clamped
                                        .or(self.last_cf_touch_uv)
                                        .unwrap_or((0.5, 0.5));
                                    self.last_cf_touch_uv = None;
                                    self.send_touch_event(
                                        TouchAction::Up,
                                        POINTER_ID_MOUSE,
                                        nx,
                                        ny,
                                    );
                                    if self.cf_pinch_active {
                                        let c = self.cf_pinch_center.unwrap_or((0.5, 0.5));
                                        let (vx, vy) = compute_virtual_finger(nx, ny, c);
                                        self.send_touch_event(
                                            TouchAction::Up,
                                            POINTER_ID_VIRTUAL_FINGER,
                                            vx,
                                            vy,
                                        );
                                        self.cf_pinch_active = false;
                                        self.cf_pinch_center = None;
                                    }
                                }
                            }
                        }
                    }
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    if self.cf_accept_input && self.operating_mode == OperatingMode::ScreenMirror {
                        let (hs, vs) = match delta {
                            MouseScrollDelta::LineDelta(x, y) => (x, y),
                            MouseScrollDelta::PixelDelta(p) => (p.x as f32 / 24.0, p.y as f32 / 24.0),
                        };
                        let Some((nx, ny)) =
                            (match (&self.clean_feed, &self.renderer, self.cf_cursor_pos) {
                                (Some(cf), Some(r), Some((px, py))) => {
                                    let (vw, vh) = r.video_dimensions();
                                    window_pos_to_norm_uv(
                                        px,
                                        py,
                                        cf.surface_config.width,
                                        cf.surface_config.height,
                                        vw,
                                        vh,
                                    )
                                }
                                _ => None,
                            })
                        else {
                            return;
                        };
                        self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
                        let _ = self.net_tx.try_send(NetCommand::SendScrcpyScroll(ScrollEvent {
                            norm_x: nx,
                            norm_y: ny,
                            hscroll: hs,
                            vscroll: vs,
                            buttons: 0,
                        }));
                    }
                }
                WindowEvent::KeyboardInput { event, .. } => {
                    if self.cf_accept_input && self.operating_mode == OperatingMode::ScreenMirror {
                        if self.cf_mods.control_key()
                            && !self.cf_mods.alt_key()
                            && winit_key_to_android_keycode(&event.physical_key) == Some(50)
                        {
                            if event.state == ElementState::Pressed && !event.repeat {
                                self.send_clipboard_from_pc(true);
                            }
                            return;
                        }
                        if self.transport_label.contains("scrcpy") {
                            if let Some(kc) = winit_key_to_android_keycode(&event.physical_key) {
                                let ev = KeyCodeEvent {
                                    action: if event.state == ElementState::Pressed {
                                        KeyAction::Down
                                    } else {
                                        KeyAction::Up
                                    },
                                    flags: 0,
                                    repeat: u16::from(event.repeat),
                                    android_keycode: kc,
                                    meta_state: winit_modifiers_to_android_meta(self.cf_mods),
                                };
                                self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
                                let _ = self.net_tx.try_send(NetCommand::SendScrcpyKey(ev));
                            }
                            return;
                        }
                        let shortcut_mod = self.cf_mods.control_key() || self.cf_mods.alt_key();
                        let txt = event.text.as_deref().filter(|t| !t.is_empty());
                        let is_ctrl_key = is_winit_control_key(&event.logical_key);
                        if event.state == ElementState::Pressed && !shortcut_mod && !is_ctrl_key {
                            if let Some(t) = txt {
                                self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
                                self.scrcpy_last_event = format!("Text: {t}");
                                let _ = self.net_tx.try_send(NetCommand::SendScrcpyText(
                                    TextInjectEvent {
                                        text: t.to_string(),
                                    },
                                ));
                                return;
                            }
                        }
                        if shortcut_mod || is_ctrl_key {
                            if let Some(kc) = winit_key_to_android_keycode(&event.physical_key) {
                                let ev = KeyCodeEvent {
                                    action: if event.state == ElementState::Pressed {
                                        KeyAction::Down
                                    } else {
                                        KeyAction::Up
                                    },
                                    flags: 0,
                                    repeat: u16::from(event.repeat),
                                    android_keycode: kc,
                                    meta_state: winit_modifiers_to_android_meta(self.cf_mods),
                                };
                                self.scrcpy_input_sent = self.scrcpy_input_sent.wrapping_add(1);
                                let _ = self.net_tx.try_send(NetCommand::SendScrcpyKey(ev));
                            }
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    self.render_clean_feed();
                }
                _ => {}
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if self
            .next_video_present_at
            .is_some_and(|due| now + Duration::from_micros(500) >= due)
            || (self.next_video_present_at.is_none() && self.frame_slot.len() > 0)
        {
            self.process_pending_frame();
        }

        let main_visible = self
            .main_win
            .as_ref()
            .is_some_and(|m| !m.minimized && !self.main_window_hidden);
        if !main_visible {
            self.pending_video_present = false;
        }
        let has_in_flight = self
            .renderer
            .as_ref()
            .is_some_and(|r| r.has_in_flight_nv12());
        let has_live_frame = self
            .renderer
            .as_ref()
            .is_some_and(|r| r.has_live_frame());

        if self.vcam.vcam_enabled || has_in_flight {
            self.service_vcam_pipeline();
        }
        self.maybe_log_perf_telemetry();

        let mut next_wakeup: Option<Instant> = None;
        let mut request_main_redraw = false;

        // Refresh Windows system accent & dark/light preference every ~3 seconds cleanly (read-only).
        if self.last_theme_poll.elapsed() >= Duration::from_secs(3) {
            self.last_theme_poll = now;
            if self.m3e.refresh_system_theme() {
                request_main_redraw = true;
            }
        }

        // Flush throttled Zoom / EV camera commands so final slider position always lands.
        if let Some(z) = self.pending_zoom {
            let due = self.last_zoom_sent_at + Duration::from_millis(CONTROL_THROTTLE_MS);
            if now >= due {
                self.pending_zoom = None;
                self.last_zoom_sent_at = now;
                let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                    CameraControlCmd::SetZoom { ratio: z },
                ));
            } else {
                next_wakeup = Some(next_wakeup.map_or(due, |cur| cur.min(due)));
            }
        }
        if let Some(ev) = self.pending_ev {
            let due = self.last_ev_sent_at + Duration::from_millis(CONTROL_THROTTLE_MS);
            if now >= due {
                self.pending_ev = None;
                self.last_ev_sent_at = now;
                let _ = self.net_tx.try_send(NetCommand::SendCameraControl(
                    CameraControlCmd::SetExposure {
                        mode: ExposureMode::Auto { ev_comp: ev },
                    },
                ));
            } else {
                next_wakeup = Some(next_wakeup.map_or(due, |cur| cur.min(due)));
            }
        }

        if main_visible && self.m3e.has_active_springs() {
            let due = self.last_main_redraw + Duration::from_millis(16);
            if now >= due {
                request_main_redraw = true;
            } else {
                next_wakeup = Some(next_wakeup.map_or(due, |cur| cur.min(due)));
            }
        }

        // Honor egui's repaint_delay (smooth loading dots, hover fades, animations).
        if main_visible {
            if let Some(due) = self.egui_repaint_at {
                if now >= due {
                    self.egui_repaint_at = None;
                    request_main_redraw = true;
                } else {
                    next_wakeup = Some(next_wakeup.map_or(due, |cur| cur.min(due)));
                }
            }
        }

        // Settle frameless DWM non-client frame and swapchain after taskbar un-minimize.
        if let Some(due) = self.restore_settle_at {
            if now >= due {
                if let (Some(main), Some(renderer)) = (&mut self.main_win, &self.renderer) {
                    let sz = main.window.inner_size();
                    if sz.width > 0 && sz.height > 0 {
                        main.minimized = false;
                        if self.restore_settle_remaining == 2 {
                            refresh_frameless_window_frame(&main.window);
                            main.surface_config.width = sz.width;
                            main.surface_config.height = sz.height;
                            main.surface
                                .configure(&renderer.device, &main.surface_config);
                        }
                        self.main_force_redraw = true;
                        request_main_redraw = true;
                    }
                }
                if self.restore_settle_remaining > 1 {
                    self.restore_settle_remaining -= 1;
                    let next_due = now + Duration::from_millis(120);
                    self.restore_settle_at = Some(next_due);
                    next_wakeup = Some(next_wakeup.map_or(next_due, |cur| cur.min(next_due)));
                } else {
                    self.restore_settle_remaining = 0;
                    self.restore_settle_at = None;
                }
            } else {
                next_wakeup = Some(next_wakeup.map_or(due, |cur| cur.min(due)));
            }
        }

        // Connection-lost silence watchdog (2s warning + 5s countdown = 7s auto-disconnect).
        let is_local_lb = self.is_loopback_running()
            || self.is_audio_loopback_running()
            || self.is_scrcpy_loopback_running();
        if self.conn_state == ConnectionState::Streaming && !self.vcam.freeze_frame && !is_local_lb {
            let silence = self.last_activity_at.elapsed();
            if silence >= Duration::from_secs(7) {
                tracing::warn!("Connection lost for 7s; disconnecting cleanly");
                self.disconnect_active_session();
                if main_visible {
                    request_main_redraw = true;
                }
            } else {
                let due = if silence >= Duration::from_secs(2) {
                    if main_visible {
                        request_main_redraw = true;
                    }
                    now + Duration::from_millis(250)
                } else {
                    self.last_activity_at + Duration::from_secs(2)
                };
                next_wakeup = Some(next_wakeup.map_or(due, |cur| cur.min(due)));
            }
        }

        if has_in_flight {
            let t = now + Duration::from_millis(16);
            next_wakeup = Some(next_wakeup.map_or(t, |cur| cur.min(t)));
        } else if self.vcam.vcam_enabled {
            let t = now + Duration::from_millis(200);
            next_wakeup = Some(next_wakeup.map_or(t, |cur| cur.min(t)));
        }

        // Schedule exact wakeups for QR "Copied!" feedback, toast, focus reticle, REC pulse, and 3.5s toolbar auto-hide.
        if main_visible {
            if let Some((_, clicked_at)) = self.focus_reticle {
                let end_at = clicked_at + Duration::from_millis(1150);
                if now >= end_at {
                    self.focus_reticle = None;
                    request_main_redraw = true;
                } else {
                    let t = now + Duration::from_millis(16);
                    next_wakeup = Some(next_wakeup.map_or(t, |cur| cur.min(t)));
                }
            }
            if let Some((_, shown_at)) = &self.toast {
                let end_at = *shown_at + Duration::from_millis(2550);
                if now >= end_at {
                    self.toast = None;
                    request_main_redraw = true;
                } else {
                    let t = now + Duration::from_millis(40);
                    next_wakeup = Some(next_wakeup.map_or(t, |cur| cur.min(t)));
                }
            }
            if let Some(until) = self.m3e.qr_copied_until {
                if now >= until {
                    self.m3e.qr_copied_until = None;
                    request_main_redraw = true;
                } else {
                    next_wakeup = Some(next_wakeup.map_or(until, |cur| cur.min(until)));
                }
            }

            let live_video = has_live_frame
                && self.operating_mode != OperatingMode::AudioOnly
                && self.conn_state == ConnectionState::Streaming;
            if live_video && !self.m3e.toolbar_pinned && !self.m3e.toolbar_hovered {
                let hide_at =
                    self.m3e.last_pointer_activity + Duration::from_millis(TOOLBAR_AUTOHIDE_MS);
                if now >= hide_at {
                    if self.m3e.toolbar_reveal.target > 0.5 {
                        request_main_redraw = true;
                    }
                } else if self.m3e.toolbar_reveal.target > 0.5 {
                    next_wakeup = Some(next_wakeup.map_or(hide_at, |cur| cur.min(hide_at)));
                }
            }
        }

        // Poll PC clipboard continuously even when Main Window is minimized to tray (e.g. Clean Feed active).
        if self.operating_mode == OperatingMode::ScreenMirror
            && matches!(
                self.conn_state,
                ConnectionState::Connected | ConnectionState::Streaming
            )
            && !self.is_loopback_running()
        {
            let poll_due = self.last_clipboard_poll_at + Duration::from_millis(600);
            if now >= poll_due {
                self.last_clipboard_poll_at = now;
                self.send_clipboard_from_pc(false);
                let next_poll = now + Duration::from_millis(600);
                next_wakeup = Some(next_wakeup.map_or(next_poll, |cur| cur.min(next_poll)));
            } else {
                next_wakeup = Some(next_wakeup.map_or(poll_due, |cur| cur.min(poll_due)));
            }
        }

        if let Some(due) = self.next_video_present_at {
            next_wakeup = Some(next_wakeup.map_or(due, |cur| cur.min(due)));
        }

        if self.pending_video_present && main_visible {
            if let Some(main) = &self.main_win {
                main.window.request_redraw();
            }
        } else if request_main_redraw {
            let min_due = self.last_main_redraw + Duration::from_millis(15);
            if now >= min_due {
                if let Some(main) = &self.main_win {
                    main.window.request_redraw();
                }
            } else {
                next_wakeup = Some(next_wakeup.map_or(min_due, |cur| cur.min(min_due)));
            }
        }

        if let Some(deadline) = next_wakeup {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_grade_strips_rotation_mirror_and_aspect_in_screen_mirror() {
        let cam_grade = ColorGradeParams {
            rotation_steps: 2,
            mirror_x: true,
            mirror_y: true,
            aspect_mode: 2,
            crop_offset: 0.4,
            brightness: 0.15,
            ..ColorGradeParams::default()
        };
        let scr = effective_grade_for_mode(OperatingMode::ScreenMirror, cam_grade);
        assert_eq!(scr.rotation_steps, 0);
        assert!(!scr.mirror_x);
        assert!(!scr.mirror_y);
        assert_eq!(scr.aspect_mode, 0);
        assert!((scr.brightness - 0.15).abs() < 1e-6);

        let restored = effective_grade_for_mode(OperatingMode::CameraAudio, cam_grade);
        assert_eq!(restored.rotation_steps, 2);
        assert!(restored.mirror_x);
        assert!(restored.mirror_y);
        assert_eq!(restored.aspect_mode, 2);
    }
}
