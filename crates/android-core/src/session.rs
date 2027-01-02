//! Streaming TCP / Android abstract-socket session speaking `core-proto` v1.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
#[cfg(not(target_os = "android"))]
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use core_audio::{
    compute_pcm_peak_dbfs_x100, AudioCodecKind, AudioEncoder, AudioError, RNNOISE_FRAME_SAMPLES,
    SAMPLE_RATE_HZ,
};
use core_proto::{
    clipboard_text_hash, random_nonce16, read_frame, write_frame, AudioCodec, AudioConfigPayload,
    AudioControlCmd, AudioProfileSpec, CameraCapabilitiesReport, CameraControlCmd, CameraLensInfo,
    CameraStateSync, ChannelId, ClientAuth, ClientHello, ClipboardOrigin, ClipboardSet,
    ClockSyncPing, ClockSyncPong, ColorSpace, DeviceHealthReport, EphemeralKeypair, ExposureMode,
    FocusMode, Frame, FrameFlags, FrameHeader, HandshakeStatus, OperatingMode, ProtoError,
    RxCipher, ServerAuthAck, ServerHello, SessionRole, SetOperatingModeAck, SetOperatingModeReq,
    TransportKind, TxCipher, VideoCodec, VideoConfigPayload, VideoFeedbackPayload,
    WhiteBalanceMode, AUDIO_FLAG_MUTED, AUDIO_FRAME_HEADER_LEN, HEADER_LEN, MAX_PAYLOAD_LEN,
    MSG_AUDIO_CONFIG, MSG_AUDIO_CONTROL_CMD, MSG_AUDIO_FRAME, MSG_CAMERA_CAPABILITIES_REPORT,
    MSG_CAMERA_CONTROL_CMD, MSG_CAMERA_STATE_SYNC, MSG_CLIENT_AUTH, MSG_CLIENT_HELLO,
    MSG_CLIPBOARD_SET, MSG_CLOCK_SYNC_PING, MSG_CLOCK_SYNC_PONG, MSG_DEVICE_HEALTH_REPORT,
    MSG_SERVER_AUTH_ACK, MSG_SERVER_HELLO, MSG_SET_OPERATING_MODE_ACK, MSG_SET_OPERATING_MODE_REQ,
    MSG_VIDEO_CONFIG, MSG_VIDEO_FEEDBACK, MSG_VIDEO_FRAME, PROTOCOL_VERSION,
    VIDEO_FRAME_FLAG_FRONT_CAM, VIDEO_FRAME_FLAG_IDR, VIDEO_FRAME_HEADER_LEN,
};
use thiserror::Error;

pub const DEFAULT_USB_SOCKET_NAME: &[u8] = b"gubcam_stream";
pub const DEFAULT_USB_FALLBACK_ADDR: &str = "127.0.0.1:51740";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const SILENCE_DBFS_X100: i32 = -9600;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("not connected")]
    NotConnected,
    #[error("invalid host or port: {0}")]
    InvalidAddress(String),
    #[error("unexpected handshake message: channel={channel:?} msg_type=0x{msg_type:04X}")]
    UnexpectedHandshakeMessage { channel: ChannelId, msg_type: u16 },
    #[error("handshake rejected by host: {0:?}")]
    HandshakeRejected(HandshakeStatus),
    #[error("payload exceeds maximum allowed size ({0} bytes)")]
    PayloadTooLarge(usize),
    #[error("audio encoder not configured")]
    AudioNotConfigured,
    #[error("invalid audio configuration: {0}")]
    InvalidAudioConfig(String),
    #[error("invalid operating mode: {0}")]
    InvalidOperatingMode(u8),
    #[error("audio error: {0}")]
    Audio(#[from] AudioError),
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

enum StreamShutdown {
    Tcp(TcpStream),
    #[cfg(target_os = "android")]
    Unix(std::os::unix::net::UnixStream),
}

impl StreamShutdown {
    fn shutdown_both(&self) {
        match self {
            Self::Tcp(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            #[cfg(target_os = "android")]
            Self::Unix(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
}

struct ActiveWriter {
    stream: Box<dyn Write + Send>,
    tx_cipher: Option<TxCipher>,
    /// Reusable buffer for wire frames `[FrameHeader (16B) | ... ]`.
    frame_scratch: Vec<u8>,
    /// Reusable buffer for plaintext media payload when AEAD encryption is active.
    plain_scratch: Vec<u8>,
}

impl ActiveWriter {
    fn from_tcp(stream: TcpStream, tx_cipher: Option<TxCipher>) -> io::Result<(Self, StreamShutdown)> {
        let shutdown = StreamShutdown::Tcp(stream.try_clone()?);
        Ok((
            Self {
                stream: Box::new(stream),
                tx_cipher,
                frame_scratch: Vec::with_capacity(64 * 1024),
                plain_scratch: Vec::with_capacity(64 * 1024),
            },
            shutdown,
        ))
    }

    #[cfg(target_os = "android")]
    fn from_unix(stream: std::os::unix::net::UnixStream, tx_cipher: Option<TxCipher>) -> io::Result<(Self, StreamShutdown)> {
        let shutdown = StreamShutdown::Unix(stream.try_clone()?);
        Ok((
            Self {
                stream: Box::new(stream),
                tx_cipher,
                frame_scratch: Vec::with_capacity(64 * 1024),
                plain_scratch: Vec::with_capacity(64 * 1024),
            },
            shutdown,
        ))
    }

    fn write_frame_maybe_encrypted(&mut self, frame: &Frame) -> Result<(), ProtoError> {
        if let Some(tx) = self.tx_cipher.as_mut() {
            let enc = tx.encrypt_frame(frame)?;
            write_frame(&mut self.stream, &enc)
        } else {
            write_frame(&mut self.stream, frame)
        }
    }
}

struct AudioEncoderState {
    encoder: AudioEncoder,
    codec: AudioCodec,
    channels: u8,
    frame_samples: u16,
    opus_bitrate_bps: u32,
    pcm_scratch: Vec<i16>,
    silence_scratch: Vec<i16>,
}

const MAX_SCRCPY_EVENT_QUEUE: usize = 256;
const MAX_CAMERA_CMD_QUEUE: usize = 64;

fn is_touch_move_event(msg_type: u16, payload: &[u8]) -> bool {
    msg_type == core_proto::MSG_TOUCH_POINTER
        && payload.first().copied() == Some(core_proto::TouchAction::Move as u8)
}

fn is_touch_end_event(msg_type: u16, payload: &[u8]) -> bool {
    msg_type == core_proto::MSG_TOUCH_POINTER
        && matches!(payload.first().copied(), Some(1 | 3)) // Up or Cancel
}

/// Enqueues a scrcpy input event into the bounded Android-side queue while:
/// 1) coalescing consecutive `TouchAction::Move` updates for the same pointer;
/// 2) evicting stale `Move`/`Scroll` events (or non-Up/non-Cancel events) first on overflow so
///    `TouchAction::Up` / `Cancel` is never silently dropped under burst load.
fn enqueue_scrcpy_event(
    q: &mut VecDeque<(u16, Vec<u8>)>,
    msg_type: u16,
    payload: Vec<u8>,
    max_len: usize,
) {
    if max_len == 0 {
        return;
    }
    if is_touch_move_event(msg_type, &payload) {
        if let Some((last_mt, last_payload)) = q.back_mut() {
            if is_touch_move_event(*last_mt, last_payload)
                && payload.get(4..12) == last_payload.get(4..12)
            {
                *last_payload = payload;
                return;
            }
        }
    }
    while q.len() >= max_len {
        if let Some(idx) = q.iter().position(|(mt, p)| {
            is_touch_move_event(*mt, p) || *mt == core_proto::MSG_SCROLL
        }) {
            q.remove(idx);
        } else if let Some(idx) = q.iter().position(|(mt, p)| !is_touch_end_event(*mt, p)) {
            q.remove(idx);
        } else {
            q.pop_front();
        }
    }
    q.push_back((msg_type, payload));
}

fn monotonic_now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn parse_camera_capabilities_spec(spec: &str) -> CameraCapabilitiesReport {
    let mut lenses = Vec::new();
    let mut supported_codecs = Vec::new();
    for line in spec.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("CODECS:") {
            for tok in rest.split(',') {
                match tok.trim() {
                    "1" => supported_codecs.push(VideoCodec::H264),
                    "2" => supported_codecs.push(VideoCodec::Hevc),
                    _ => {}
                }
            }
        } else if let Some(rest) = line.strip_prefix("LENS|") {
            let parts: Vec<&str> = rest.split('|').collect();
            if parts.len() >= 8 {
                let camera_id = parts[0].to_string();
                let label = parts[1].to_string();
                let facing = parts[2].parse::<u8>().unwrap_or(0);
                let has_flash = parts[3] == "1";
                let min_zoom = parts[4].parse::<f32>().unwrap_or(1.0);
                let max_zoom = parts[5].parse::<f32>().unwrap_or(1.0).max(min_zoom);
                let resolutions = parts[6]
                    .split(',')
                    .filter_map(|r| {
                        let (w, h) = r.split_once('x')?;
                        Some((w.trim().parse::<u16>().ok()?, h.trim().parse::<u16>().ok()?))
                    })
                    .collect();
                let fps_options = parts[7]
                    .split(',')
                    .filter_map(|f| f.trim().parse::<u16>().ok())
                    .collect();
                lenses.push(CameraLensInfo {
                    camera_id,
                    label,
                    facing,
                    has_flash,
                    min_zoom,
                    max_zoom,
                    resolutions,
                    fps_options,
                });
            }
        }
    }
    if supported_codecs.is_empty() {
        supported_codecs.push(VideoCodec::H264);
    }
    CameraCapabilitiesReport {
        lenses,
        supported_codecs,
    }
}

fn format_camera_control_cmd(cmd: CameraControlCmd) -> Option<String> {
    match cmd {
        CameraControlCmd::SelectLens { camera_id } => Some(format!("LENS:{camera_id}")),
        CameraControlCmd::SetZoom { ratio } => Some(format!("ZOOM:{ratio:.2}")),
        CameraControlCmd::SetTorch { enabled, strength } => Some(format!(
            "TORCH:{}:{}",
            if enabled { 1 } else { 0 },
            strength.unwrap_or(0)
        )),
        CameraControlCmd::TapToFocus {
            norm_x,
            norm_y,
            lock_ae_af,
        } => Some(format!(
            "FOCUS_TAP:{norm_x:.3}:{norm_y:.3}:{}",
            if lock_ae_af { 1 } else { 0 }
        )),
        CameraControlCmd::SetFocus {
            mode: FocusMode::AutoContinuous,
        } => Some("FOCUS_AUTO".to_string()),
        CameraControlCmd::SetFocus {
            mode: FocusMode::ManualDiopters(d),
        } => Some(format!("FOCUS_MANUAL:{d:.2}")),
        CameraControlCmd::SetExposure {
            mode: ExposureMode::Auto { ev_comp },
        } => Some(format!("EV:{ev_comp:.2}")),
        CameraControlCmd::SetExposure {
            mode: ExposureMode::Manual { .. },
        } => None,
        CameraControlCmd::SetWhiteBalance { mode } => {
            let s = match mode {
                WhiteBalanceMode::Auto => "WB:auto".to_string(),
                WhiteBalanceMode::Daylight => "WB:daylight".to_string(),
                WhiteBalanceMode::Cloudy => "WB:cloudy".to_string(),
                WhiteBalanceMode::Incandescent => "WB:incandescent".to_string(),
                WhiteBalanceMode::Fluorescent => "WB:fluorescent".to_string(),
                WhiteBalanceMode::Shade => "WB:shade".to_string(),
                WhiteBalanceMode::ManualKelvin(k) => format!("WB:kelvin:{k}"),
            };
            Some(s)
        }
        CameraControlCmd::SetOrientationMirror {
            rotation_deg,
            lock_auto_rotate,
            mirror_x,
            mirror_y,
        } => Some(format!(
            "ROT:{rotation_deg}:{}:{}:{}",
            if lock_auto_rotate { 1 } else { 0 },
            if mirror_x { 1 } else { 0 },
            if mirror_y { 1 } else { 0 }
        )),
        CameraControlCmd::SetOledBlackout { enabled } => {
            Some(format!("OLED:{}", if enabled { 1 } else { 0 }))
        }
        CameraControlCmd::SetPrivacyShield { enabled } => {
            Some(format!("PRIVACY:{}", if enabled { 1 } else { 0 }))
        }
        CameraControlCmd::SetStreamFormat {
            width,
            height,
            fps,
            codec,
            bitrate_kbps,
        } => Some(format!(
            "FORMAT:{width}:{height}:{fps}:{bitrate_kbps}:{}",
            codec as u8
        )),
        CameraControlCmd::SetScreenFps { fps } => Some(format!("SCREEN_FPS:{fps}")),
    }
}

struct UsbListenerGuard {
    active: Arc<AtomicBool>,
    listener_gen: Arc<AtomicU64>,
    my_gen: u64,
}

impl Drop for UsbListenerGuard {
    fn drop(&mut self) {
        if self.listener_gen.load(Ordering::Acquire) == self.my_gen {
            self.active.store(false, Ordering::Release);
        }
    }
}

#[derive(Clone)]
struct SharedRxState {
    generation: Arc<AtomicU64>,
    conn_gen: Arc<AtomicU64>,
    writer: Arc<Mutex<Option<(u64, ActiveWriter)>>>,
    writer_shutdown: Arc<Mutex<Option<(u64, StreamShutdown)>>>,
    audio_encoder: Arc<Mutex<Option<AudioEncoderState>>>,
    connected: Arc<AtomicBool>,
    keyframe_requested: Arc<AtomicBool>,
    remote_muted: Arc<AtomicBool>,
    requested_mode: Arc<AtomicU8>,
    pending_mode_requests: Arc<Mutex<VecDeque<(u32, u8)>>>,
    requested_audio_codec: Arc<AtomicU8>,
    remote_disconnect_requested: Arc<AtomicBool>,
    last_mic_peak_dbfs_x100: Arc<AtomicI32>,
    control_seq: Arc<AtomicU32>,
    telemetry_seq: Arc<AtomicU32>,
    pending_scrcpy_events: Arc<Mutex<VecDeque<(u16, Vec<u8>)>>>,
    camera_cmd_queue: Arc<Mutex<VecDeque<String>>>,
    pending_clipboard_rx: Arc<Mutex<Option<String>>>,
    last_clipboard_hash: Arc<AtomicU64>,
}

fn reset_per_connection_state(rx_state: &SharedRxState) {
    rx_state.keyframe_requested.store(false, Ordering::Release);
    rx_state.remote_muted.store(false, Ordering::Release);
    rx_state.requested_mode.store(0, Ordering::Release);
    rx_state.requested_audio_codec.store(0, Ordering::Release);
    rx_state
        .remote_disconnect_requested
        .store(false, Ordering::Release);
    rx_state
        .last_mic_peak_dbfs_x100
        .store(SILENCE_DBFS_X100, Ordering::Release);
    rx_state.last_clipboard_hash.store(0, Ordering::Release);
    if let Ok(mut q) = rx_state.pending_mode_requests.lock() {
        q.clear();
    }
    if let Ok(mut q) = rx_state.pending_scrcpy_events.lock() {
        q.clear();
    }
    if let Ok(mut q) = rx_state.camera_cmd_queue.lock() {
        q.clear();
    }
    if let Ok(mut c) = rx_state.pending_clipboard_rx.lock() {
        *c = None;
    }
    if let Ok(mut enc_guard) = rx_state.audio_encoder.lock() {
        *enc_guard = None;
    }
}

/// Thread-safe streaming session managing handshake, video/audio config/frame TX,
/// control commands, and background RX for host feedback, scrcpy input, and clipboard.
pub struct CoreSession {
    writer: Arc<Mutex<Option<(u64, ActiveWriter)>>>,
    writer_shutdown: Arc<Mutex<Option<(u64, StreamShutdown)>>>,
    connected: Arc<AtomicBool>,
    keyframe_requested: Arc<AtomicBool>,
    handshake_seq: Arc<AtomicU32>,
    video_seq: Arc<AtomicU32>,
    audio_seq: Arc<AtomicU32>,
    control_seq: Arc<AtomicU32>,
    telemetry_seq: Arc<AtomicU32>,
    clipboard_seq: Arc<AtomicU64>,
    audio_encoder: Arc<Mutex<Option<AudioEncoderState>>>,
    muted: Arc<AtomicBool>,
    remote_muted: Arc<AtomicBool>,
    last_mic_peak_dbfs_x100: Arc<AtomicI32>,
    /// `0 = none`, `1 = CameraAudio`, `2 = AudioOnly`, `3 = ScreenMirror`.
    requested_mode: Arc<AtomicU8>,
    /// Queued `(request_id, target_mode)` requests awaiting Android-side permission check & ack.
    pending_mode_requests: Arc<Mutex<VecDeque<(u32, u8)>>>,
    /// `0 = none`, `1 = PCM`, `2 = Opus`.
    requested_audio_codec: Arc<AtomicU8>,
    remote_disconnect_requested: Arc<AtomicBool>,
    pending_scrcpy_events: Arc<Mutex<VecDeque<(u16, Vec<u8>)>>>,
    camera_cmd_queue: Arc<Mutex<VecDeque<String>>>,
    pending_clipboard_rx: Arc<Mutex<Option<String>>>,
    last_clipboard_hash: Arc<AtomicU64>,
    /// Incremented on every connect / listen / disconnect (listener & session epoch).
    generation: Arc<AtomicU64>,
    /// Incremented on every accepted/connected peer so stale RX threads never kill
    /// a newly accepted USB connection sharing the same listener generation.
    conn_gen: Arc<AtomicU64>,
    usb_listener_active: Arc<AtomicBool>,
    usb_listener_gen: Arc<AtomicU64>,
    usb_device_name: Arc<Mutex<String>>,
}

impl Default for CoreSession {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreSession {
    pub fn new() -> Self {
        Self {
            writer: Arc::new(Mutex::new(None)),
            writer_shutdown: Arc::new(Mutex::new(None)),
            connected: Arc::new(AtomicBool::new(false)),
            keyframe_requested: Arc::new(AtomicBool::new(false)),
            handshake_seq: Arc::new(AtomicU32::new(1)),
            video_seq: Arc::new(AtomicU32::new(1)),
            audio_seq: Arc::new(AtomicU32::new(1)),
            control_seq: Arc::new(AtomicU32::new(1)),
            telemetry_seq: Arc::new(AtomicU32::new(1)),
            clipboard_seq: Arc::new(AtomicU64::new(1)),
            audio_encoder: Arc::new(Mutex::new(None)),
            muted: Arc::new(AtomicBool::new(false)),
            remote_muted: Arc::new(AtomicBool::new(false)),
            last_mic_peak_dbfs_x100: Arc::new(AtomicI32::new(SILENCE_DBFS_X100)),
            requested_mode: Arc::new(AtomicU8::new(0)),
            pending_mode_requests: Arc::new(Mutex::new(VecDeque::new())),
            requested_audio_codec: Arc::new(AtomicU8::new(0)),
            remote_disconnect_requested: Arc::new(AtomicBool::new(false)),
            pending_scrcpy_events: Arc::new(Mutex::new(VecDeque::new())),
            camera_cmd_queue: Arc::new(Mutex::new(VecDeque::new())),
            pending_clipboard_rx: Arc::new(Mutex::new(None)),
            last_clipboard_hash: Arc::new(AtomicU64::new(0)),
            generation: Arc::new(AtomicU64::new(0)),
            conn_gen: Arc::new(AtomicU64::new(0)),
            usb_listener_active: Arc::new(AtomicBool::new(false)),
            usb_listener_gen: Arc::new(AtomicU64::new(0)),
            usb_device_name: Arc::new(Mutex::new(String::new())),
        }
    }

    /// Pops the next queued `Channel 4` scrcpy input event as `(msg_type, raw_payload)`.
    pub fn poll_scrcpy_event(&self) -> Option<(u16, Vec<u8>)> {
        self.pending_scrcpy_events
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
    }

    /// Pops the next queued `Channel 1` camera control command formatted for Android JNI.
    pub fn poll_camera_command(&self) -> Option<String> {
        self.camera_cmd_queue
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
    }

    /// Sends a `DeviceHealthReport` on `Channel 5` (`MSG_DEVICE_HEALTH_REPORT`).
    pub fn send_device_health(&self, report: DeviceHealthReport) -> Result<(), SessionError> {
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }
        let seq = self.telemetry_seq.fetch_add(1, Ordering::Relaxed);
        let frame = Frame::from_postcard(
            ChannelId::Telemetry,
            FrameFlags::NONE,
            MSG_DEVICE_HEALTH_REPORT,
            0,
            seq,
            &report,
        )?;
        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active.write_frame_maybe_encrypted(&frame).and_then(|_| {
            active.stream.flush()?;
            Ok(())
        }) {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    /// Sends a `CameraCapabilitiesReport` on `Channel 1` (`MSG_CAMERA_CAPABILITIES_REPORT`).
    pub fn send_camera_capabilities(
        &self,
        report: &CameraCapabilitiesReport,
    ) -> Result<(), SessionError> {
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }
        let seq = self.control_seq.fetch_add(1, Ordering::Relaxed);
        let frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_CAMERA_CAPABILITIES_REPORT,
            0,
            seq,
            report,
        )?;
        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active.write_frame_maybe_encrypted(&frame).and_then(|_| {
            active.stream.flush()?;
            Ok(())
        }) {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    /// Parses a compact line-delimited capability spec from Kotlin and sends it on `Channel 1`.
    pub fn send_camera_capabilities_spec(&self, spec: &str) -> Result<(), SessionError> {
        let report = parse_camera_capabilities_spec(spec);
        self.send_camera_capabilities(&report)
    }

    /// Sends a `CameraStateSync` update on `Channel 1` (`MSG_CAMERA_STATE_SYNC`).
    pub fn send_camera_state_sync(&self, state: &CameraStateSync) -> Result<(), SessionError> {
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }
        let seq = self.control_seq.fetch_add(1, Ordering::Relaxed);
        let frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_CAMERA_STATE_SYNC,
            0,
            seq,
            state,
        )?;
        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active.write_frame_maybe_encrypted(&frame).and_then(|_| {
            active.stream.flush()?;
            Ok(())
        }) {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    /// Takes the latest clipboard text received from the Windows host (if any).
    pub fn take_remote_clipboard_text(&self) -> Option<String> {
        self.pending_clipboard_rx
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Sends Android clipboard text to the Windows host on `Channel 6` (`MSG_CLIPBOARD_SET`).
    pub fn send_clipboard_text(&self, text: &str, auto_paste: bool) -> Result<(), SessionError> {
        let hash = clipboard_text_hash(text);
        self.last_clipboard_hash.store(hash, Ordering::Release);
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }
        let seq_u64 = self.clipboard_seq.fetch_add(1, Ordering::Relaxed);
        let msg = ClipboardSet {
            sequence_id: seq_u64,
            origin: ClipboardOrigin::Android,
            auto_paste,
            text: text.to_string(),
        };
        let payload = msg.encode()?;
        let frame = Frame::new(
            ChannelId::ClipboardFile,
            FrameFlags::NONE,
            MSG_CLIPBOARD_SET,
            0,
            seq_u64 as u32,
            payload,
        )?;
        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active.write_frame_maybe_encrypted(&frame).and_then(|_| {
            active.stream.flush()?;
            Ok(())
        }) {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Monotonically incremented on every established connection (including USB reconnects
    /// on the same abstract listener) and disconnect so streamers always resend Video/AudioConfig.
    pub fn session_generation(&self) -> u64 {
        self.conn_gen.load(Ordering::Acquire)
    }

    /// Atomically reads and clears any pending keyframe request from the host.
    pub fn take_keyframe_request(&self) -> bool {
        self.keyframe_requested.swap(false, Ordering::AcqRel)
    }

    /// Returns true when the host requested mute via `AudioControlCmd::SetMuted`.
    pub fn is_remote_muted(&self) -> bool {
        self.remote_muted.load(Ordering::Acquire)
    }

    /// Atomically reads and clears any pending operating mode requested by the host.
    /// Returns `0` for none, `1` for `CameraAudio`, `2` for `AudioOnly`, `3` for `ScreenMirror`.
    pub fn take_requested_mode(&self) -> u8 {
        self.requested_mode.swap(0, Ordering::AcqRel)
    }

    /// Pops the next pending `(request_id, target_mode)` host mode-switch request so Android
    /// can validate permissions before acknowledging via `send_operating_mode_ack()`.
    pub fn poll_mode_request(&self) -> Option<(u32, u8)> {
        self.pending_mode_requests
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
    }

    /// Sends `SetOperatingModeAck` on Channel 1 after Android validates and applies (or rejects)
    /// a host `SetOperatingModeReq`.
    pub fn send_operating_mode_ack(
        &self,
        request_id: u32,
        active_mode: u8,
        ok: bool,
        error: Option<&str>,
    ) -> Result<(), SessionError> {
        let active = match active_mode {
            1 => OperatingMode::CameraAudio,
            2 => OperatingMode::AudioOnly,
            3 => OperatingMode::ScreenMirror,
            other => return Err(SessionError::InvalidOperatingMode(other)),
        };
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }
        let ack = SetOperatingModeAck {
            request_id,
            active_mode: active,
            ok,
            error: error
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        };
        let seq = self.control_seq.fetch_add(1, Ordering::Relaxed);
        let frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_SET_OPERATING_MODE_ACK,
            0,
            seq,
            &ack,
        )?;
        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active_writer)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active_writer
            .write_frame_maybe_encrypted(&frame)
            .and_then(|_| {
                active_writer.stream.flush()?;
                Ok(())
            })
        {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    /// Atomically reads and clears any pending audio codec requested by the host (`0=none, 1=PCM, 2=Opus`).
    pub fn take_requested_audio_codec(&self) -> u8 {
        self.requested_audio_codec.swap(0, Ordering::AcqRel)
    }

    /// Atomically reads and clears a remote disconnect request from the PC host.
    pub fn take_remote_disconnect(&self) -> bool {
        self.remote_disconnect_requested.swap(false, Ordering::AcqRel)
    }

    /// Returns the most recently measured microphone peak level in centi-dBFS (`-9600..=0`).
    pub fn last_mic_peak_dbfs_x100(&self) -> i16 {
        self.last_mic_peak_dbfs_x100
            .load(Ordering::Acquire)
            .clamp(i16::MIN as i32, i16::MAX as i32) as i16
    }

    /// Disconnects any active session and stops any active USB accept loop.
    pub fn disconnect(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.conn_gen.fetch_add(1, Ordering::AcqRel);
        self.usb_listener_active.store(false, Ordering::Release);
        self.connected.store(false, Ordering::Release);
        reset_per_connection_state(&self.shared_rx_state());
        // Shut down the socket FIRST outside `self.writer` mutex so any blocked write_all()
        // aborts immediately without deadlocking disconnect()!
        if let Ok(mut sh) = self.writer_shutdown.lock() {
            if let Some((_, s)) = sh.take() {
                s.shutdown_both();
            }
        }
        if let Ok(mut guard) = self.writer.lock() {
            guard.take();
        }
    }

    /// Connects to a Wi-Fi host over TCP (`TCP_NODELAY = true`) and completes the
    /// `core-proto` v1 handshake synchronously.
    pub fn connect_wifi(&self, host: &str, port: u16, device_name: &str) -> Result<(), SessionError> {
        self.connect_wifi_with_token(host, port, device_name, "")
    }

    /// Connects to a Wi-Fi host over TCP with an optional QR pairing token for `auth_proof`.
    pub fn connect_wifi_with_token(
        &self,
        host: &str,
        port: u16,
        device_name: &str,
        auth_token: &str,
    ) -> Result<(), SessionError> {
        let host = host.trim();
        if host.is_empty() || port == 0 {
            return Err(SessionError::InvalidAddress(format!("{host}:{port}")));
        }

        // Invalidate any previous session/listener first.
        let gen = self.reset_for_new_session();

        let addrs: Vec<_> = (host, port)
            .to_socket_addrs()
            .map_err(|e| SessionError::InvalidAddress(format!("{host}:{port}: {e}")))?
            .collect();
        if addrs.is_empty() {
            return Err(SessionError::InvalidAddress(format!("{host}:{port}")));
        }

        let mut last_err = None;
        let mut connected_stream = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(s) => {
                    connected_stream = Some(s);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }

        let stream = match connected_stream {
            Some(s) => s,
            None => {
                return Err(SessionError::Io(last_err.unwrap_or_else(|| {
                    io::Error::new(io::ErrorKind::ConnectionRefused, "no reachable address")
                })));
            }
        };

        stream.set_nodelay(true)?;
        configure_wifi_video_socket(&stream);
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;

        let mut reader = stream.try_clone()?;
        let mut writer = stream.try_clone()?;

        let (tx_cipher, rx_cipher) = match perform_handshake_with_seq(
            &mut reader,
            &mut writer,
            &self.handshake_seq,
            TransportKind::WifiTcp,
            device_name,
            auth_token,
        )? {
            Some((tx, rx)) => (Some(tx), Some(rx)),
            None => (None, None),
        };

        stream.set_read_timeout(None)?;
        // Finite write timeout prevents permanent TX deadlock / ANR on stalled Wi-Fi links.
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;

        if self.generation.load(Ordering::Acquire) != gen {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(SessionError::NotConnected);
        }

        let (active, shutdown) = ActiveWriter::from_tcp(stream, tx_cipher)?;
        self.install_active_stream(gen, active, shutdown, Box::new(reader), rx_cipher);
        Ok(())
    }

    /// Binds the USB ADB tunnel listener immediately and accepts incoming host
    /// connections on a background thread.
    ///
    /// On Android this listens on abstract Unix socket `\0gubcam_stream` (matching
    /// `adb forward tcp:<port> localabstract:gubcam_stream`).
    /// On non-Android targets this falls back to a local TCP listener on
    /// `127.0.0.1:51740` for unit testing.
    pub fn start_usb_listener(&self, device_name: &str) -> Result<(), SessionError> {
        if let Ok(mut name_g) = self.usb_device_name.lock() {
            *name_g = device_name.to_string();
        }
        // Idempotent: if the USB listener thread is already bound and waiting, do NOT tear it
        // down or abort an in-progress `adb forward` handshake.
        if self.usb_listener_active.load(Ordering::Acquire) && !self.is_connected() {
            return Ok(());
        }

        let gen = self.reset_for_new_session();
        let dev_name_arc = Arc::clone(&self.usb_device_name);
        let listener_active = Arc::clone(&self.usb_listener_active);
        let listener_gen = Arc::clone(&self.usb_listener_gen);

        #[cfg(target_os = "android")]
        {
            use std::os::android::net::SocketAddrExt;
            use std::os::unix::net::{SocketAddr as UnixSocketAddr, UnixListener};

            let addr = UnixSocketAddr::from_abstract_name(DEFAULT_USB_SOCKET_NAME)?;
            // Retry briefly if the previous accept thread is still waking from ACCEPT_POLL_INTERVAL.
            let listener = {
                let mut bound = None;
                for attempt in 0..8 {
                    match UnixListener::bind_addr(&addr) {
                        Ok(l) => {
                            bound = Some(l);
                            break;
                        }
                        Err(e) if e.kind() == io::ErrorKind::AddrInUse && attempt < 7 => {
                            thread::sleep(Duration::from_millis(30));
                        }
                        Err(e) => return Err(SessionError::Io(e)),
                    }
                }
                match bound {
                    Some(l) => l,
                    None => {
                        return Err(SessionError::Io(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "gubcam_stream socket already in use",
                        )));
                    }
                }
            };
            listener.set_nonblocking(true)?;
            listener_gen.store(gen, Ordering::Release);
            listener_active.store(true, Ordering::Release);

            let rx_state = self.shared_rx_state();
            let handshake_seq = Arc::clone(&self.handshake_seq);
            let video_seq = Arc::clone(&self.video_seq);
            let audio_seq = Arc::clone(&self.audio_seq);

            thread::Builder::new()
                .name("gubcam-usb-accept".into())
                .spawn(move || {
                    let _guard = UsbListenerGuard {
                        active: listener_active,
                        listener_gen,
                        my_gen: gen,
                    };
                    while rx_state.generation.load(Ordering::Acquire) == gen {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
                                let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
                                let (mut reader, mut writer, hs_shutdown) = match (
                                    stream.try_clone(),
                                    stream.try_clone(),
                                    stream.try_clone(),
                                ) {
                                    (Ok(r), Ok(w), Ok(sh)) => (r, w, StreamShutdown::Unix(sh)),
                                    _ => continue,
                                };
                                // Register pre-handshake shutdown handle so disconnect() can
                                // immediately interrupt a blocked handshake read.
                                if let Ok(mut sh) = rx_state.writer_shutdown.lock() {
                                    if let Some((_, prev)) = sh.replace((0, hs_shutdown)) {
                                        prev.shutdown_both();
                                    }
                                }
                                let dev_name = dev_name_arc
                                    .lock()
                                    .map(|g| g.clone())
                                    .unwrap_or_default();

                                if perform_handshake_with_seq(
                                    &mut reader,
                                    &mut writer,
                                    &handshake_seq,
                                    TransportKind::UsbAdb,
                                    &dev_name,
                                    "",
                                )
                                .is_err()
                                {
                                    let _ = stream.shutdown(Shutdown::Both);
                                    continue;
                                }

                                let _ = stream.set_read_timeout(None);
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                                video_seq.store(1, Ordering::Release);
                                audio_seq.store(1, Ordering::Release);
                                rx_state.control_seq.store(1, Ordering::Release);
                                rx_state.telemetry_seq.store(1, Ordering::Release);
                                reset_per_connection_state(&rx_state);

                                if rx_state.generation.load(Ordering::Acquire) != gen {
                                    let _ = stream.shutdown(Shutdown::Both);
                                    break;
                                }

                                let (active, shutdown) = match ActiveWriter::from_unix(stream, None) {
                                    Ok(a) => a,
                                    Err(_) => continue,
                                };

                                let my_conn_gen = install_stream_shared(&rx_state, gen, active, shutdown, Box::new(reader), None);
                                // Wait until this connection drops before accepting the next one.
                                while rx_state.generation.load(Ordering::Acquire) == gen
                                    && rx_state.conn_gen.load(Ordering::Acquire) == my_conn_gen
                                    && rx_state.connected.load(Ordering::Acquire)
                                {
                                    thread::sleep(ACCEPT_POLL_INTERVAL);
                                }
                            }
                            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(ACCEPT_POLL_INTERVAL);
                            }
                            Err(_) => {
                                thread::sleep(ACCEPT_POLL_INTERVAL);
                            }
                        }
                    }
                })?;
            Ok(())
        }

        #[cfg(not(target_os = "android"))]
        {
            let bind_addr = if cfg!(test) {
                "127.0.0.1:0"
            } else {
                DEFAULT_USB_FALLBACK_ADDR
            };
            let listener = {
                let mut bound = None;
                for attempt in 0..8 {
                    match TcpListener::bind(bind_addr) {
                        Ok(l) => {
                            bound = Some(l);
                            break;
                        }
                        Err(e) if e.kind() == io::ErrorKind::AddrInUse && attempt < 7 => {
                            thread::sleep(Duration::from_millis(30));
                        }
                        Err(e) => return Err(SessionError::Io(e)),
                    }
                }
                match bound {
                    Some(l) => l,
                    None => {
                        return Err(SessionError::Io(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "USB fallback listener already in use",
                        )));
                    }
                }
            };
            listener.set_nonblocking(true)?;
            listener_gen.store(gen, Ordering::Release);
            listener_active.store(true, Ordering::Release);

            let rx_state = self.shared_rx_state();
            let handshake_seq = Arc::clone(&self.handshake_seq);
            let video_seq = Arc::clone(&self.video_seq);
            let audio_seq = Arc::clone(&self.audio_seq);

            thread::Builder::new()
                .name("gubcam-usb-accept".into())
                .spawn(move || {
                    let _guard = UsbListenerGuard {
                        active: listener_active,
                        listener_gen,
                        my_gen: gen,
                    };
                    while rx_state.generation.load(Ordering::Acquire) == gen {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_nodelay(true);
                                let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
                                let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
                                let (mut reader, mut writer, hs_shutdown) = match (
                                    stream.try_clone(),
                                    stream.try_clone(),
                                    stream.try_clone(),
                                ) {
                                    (Ok(r), Ok(w), Ok(sh)) => (r, w, StreamShutdown::Tcp(sh)),
                                    _ => continue,
                                };
                                if let Ok(mut sh) = rx_state.writer_shutdown.lock() {
                                    if let Some((_, prev)) = sh.replace((0, hs_shutdown)) {
                                        prev.shutdown_both();
                                    }
                                }
                                let dev_name = dev_name_arc
                                    .lock()
                                    .map(|g| g.clone())
                                    .unwrap_or_default();

                                if perform_handshake_with_seq(
                                    &mut reader,
                                    &mut writer,
                                    &handshake_seq,
                                    TransportKind::UsbAdb,
                                    &dev_name,
                                    "",
                                )
                                .is_err()
                                {
                                    let _ = stream.shutdown(Shutdown::Both);
                                    continue;
                                }

                                let _ = stream.set_read_timeout(None);
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                                video_seq.store(1, Ordering::Release);
                                audio_seq.store(1, Ordering::Release);
                                rx_state.control_seq.store(1, Ordering::Release);
                                rx_state.telemetry_seq.store(1, Ordering::Release);
                                reset_per_connection_state(&rx_state);

                                if rx_state.generation.load(Ordering::Acquire) != gen {
                                    let _ = stream.shutdown(Shutdown::Both);
                                    break;
                                }

                                let (active, shutdown) = match ActiveWriter::from_tcp(stream, None) {
                                    Ok(a) => a,
                                    Err(_) => continue,
                                };

                                let my_conn_gen = install_stream_shared(&rx_state, gen, active, shutdown, Box::new(reader), None);
                                while rx_state.generation.load(Ordering::Acquire) == gen
                                    && rx_state.conn_gen.load(Ordering::Acquire) == my_conn_gen
                                    && rx_state.connected.load(Ordering::Acquire)
                                {
                                    thread::sleep(ACCEPT_POLL_INTERVAL);
                                }
                            }
                            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(ACCEPT_POLL_INTERVAL);
                            }
                            Err(_) => {
                                thread::sleep(ACCEPT_POLL_INTERVAL);
                            }
                        }
                    }
                })?;
            Ok(())
        }
    }

    /// Sends H.264 codec configuration (`VideoConfigPayload` / `MSG_VIDEO_CONFIG`).
    pub fn send_video_config(
        &self,
        width: u16,
        height: u16,
        fps_x100: u16,
        rot_deg: u16,
        csd_bytes: &[u8],
    ) -> Result<(), SessionError> {
        self.send_video_config_with_codec(width, height, fps_x100, rot_deg, false, csd_bytes)
    }

    /// Sends H.264 or HEVC codec configuration (`VideoConfigPayload` / `MSG_VIDEO_CONFIG`).
    pub fn send_video_config_with_codec(
        &self,
        width: u16,
        height: u16,
        fps_x100: u16,
        rot_deg: u16,
        use_hevc: bool,
        csd_bytes: &[u8],
    ) -> Result<(), SessionError> {
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }
        let cfg = VideoConfigPayload {
            codec: if use_hevc {
                VideoCodec::Hevc
            } else {
                VideoCodec::H264
            },
            color_space: ColorSpace::Bt709Limited,
            width,
            height,
            fps_x100,
            sensor_rot_deg: rot_deg,
            csd_bytes: Bytes::copy_from_slice(csd_bytes),
        };
        let encoded = cfg.encode()?;
        let seq = self.video_seq.fetch_add(1, Ordering::Relaxed);
        let frame = Frame::new(
            ChannelId::Video,
            FrameFlags(FrameFlags::CONFIG),
            MSG_VIDEO_CONFIG,
            0,
            seq,
            encoded,
        )?;

        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active.write_frame_maybe_encrypted(&frame).and_then(|_| {
            active.stream.flush()?;
            Ok(())
        }) {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    /// Sends an encoded H.264 Annex-B Access Unit (`VideoFramePayload` / `MSG_VIDEO_FRAME`)
    /// using a reusable scratch buffer to avoid per-frame heap allocation and issue a single write.
    pub fn send_video_frame(
        &self,
        pts_us: u64,
        capture_mono_us: u64,
        encode_us: u32,
        rot_deg: u16,
        is_idr: bool,
        raw_au: &[u8],
    ) -> Result<(), SessionError> {
        self.send_video_frame_with_front(
            pts_us,
            capture_mono_us,
            encode_us,
            rot_deg,
            is_idr,
            false,
            raw_au,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_video_frame_with_front(
        &self,
        pts_us: u64,
        capture_mono_us: u64,
        encode_us: u32,
        rot_deg: u16,
        is_idr: bool,
        is_front: bool,
        raw_au: &[u8],
    ) -> Result<(), SessionError> {
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }
        let payload_len = VIDEO_FRAME_HEADER_LEN
            .checked_add(raw_au.len())
            .ok_or(SessionError::PayloadTooLarge(usize::MAX))?;
        if payload_len > MAX_PAYLOAD_LEN as usize {
            return Err(SessionError::PayloadTooLarge(payload_len));
        }
        let total_len = HEADER_LEN + payload_len;
        let seq = self.video_seq.fetch_add(1, Ordering::Relaxed);
        let hdr_flags = if is_idr {
            FrameFlags(FrameFlags::KEYFRAME)
        } else {
            FrameFlags::NONE
        };
        let mut video_flags = if is_idr { VIDEO_FRAME_FLAG_IDR } else { 0u16 };
        if is_front {
            video_flags |= VIDEO_FRAME_FLAG_FRONT_CAM;
        }
        let header = FrameHeader::new(
            ChannelId::Video,
            hdr_flags,
            MSG_VIDEO_FRAME,
            0,
            seq,
            payload_len as u32,
        );

        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };

        if let Some(tx) = active.tx_cipher.as_mut() {
            active.plain_scratch.clear();
            active.plain_scratch.reserve(payload_len);
            active.plain_scratch.extend_from_slice(&pts_us.to_le_bytes());
            active
                .plain_scratch
                .extend_from_slice(&capture_mono_us.to_le_bytes());
            active
                .plain_scratch
                .extend_from_slice(&encode_us.to_le_bytes());
            active.plain_scratch.extend_from_slice(&rot_deg.to_le_bytes());
            active
                .plain_scratch
                .extend_from_slice(&video_flags.to_le_bytes());
            active.plain_scratch.extend_from_slice(raw_au);
            if let Err(e) =
                tx.encrypt_into_wire(&header, &active.plain_scratch, &mut active.frame_scratch)
            {
                self.mark_disconnected_locked(&mut guard);
                return Err(e.into());
            }
        } else {
            active.frame_scratch.clear();
            active.frame_scratch.reserve(total_len);
            let mut hdr_bytes = [0u8; HEADER_LEN];
            header.encode_into(&mut hdr_bytes);
            active.frame_scratch.extend_from_slice(&hdr_bytes);
            active.frame_scratch.extend_from_slice(&pts_us.to_le_bytes());
            active
                .frame_scratch
                .extend_from_slice(&capture_mono_us.to_le_bytes());
            active
                .frame_scratch
                .extend_from_slice(&encode_us.to_le_bytes());
            active.frame_scratch.extend_from_slice(&rot_deg.to_le_bytes());
            active
                .frame_scratch
                .extend_from_slice(&video_flags.to_le_bytes());
            active.frame_scratch.extend_from_slice(raw_au);
        }

        if let Err(e) = active.stream.write_all(&active.frame_scratch) {
            self.mark_disconnected_locked(&mut guard);
            return Err(SessionError::Io(e));
        }
        Ok(())
    }

    /// Initializes the audio encoder (`core-audio`) and sends `MSG_AUDIO_CONFIG` on Channel 3.
    pub fn send_audio_config(
        &self,
        use_opus: bool,
        channels: u8,
        frame_samples: u16,
        opus_bitrate_bps: u32,
    ) -> Result<(), SessionError> {
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }
        if channels != 1 && channels != 2 {
            return Err(SessionError::InvalidAudioConfig(format!(
                "unsupported channel count: {channels}"
            )));
        }
        if frame_samples == 0 {
            return Err(SessionError::InvalidAudioConfig(
                "frame_samples must be > 0".into(),
            ));
        }

        let (proto_codec, codec_kind, cfg_bitrate) = if use_opus {
            let bitrate = if opus_bitrate_bps == 0 {
                64_000
            } else {
                opus_bitrate_bps
            };
            (
                AudioCodec::Opus,
                AudioCodecKind::Opus {
                    bitrate_bps: bitrate,
                },
                bitrate,
            )
        } else {
            (AudioCodec::PcmS16Le, AudioCodecKind::PcmS16Le, 0)
        };

        let encoder = AudioEncoder::new(codec_kind, channels, frame_samples as usize)?;
        let expected_samples = (frame_samples as usize) * (channels as usize);
        {
            let mut enc_guard = self
                .audio_encoder
                .lock()
                .map_err(|_| SessionError::AudioNotConfigured)?;
            *enc_guard = Some(AudioEncoderState {
                encoder,
                codec: proto_codec,
                channels,
                frame_samples,
                opus_bitrate_bps: cfg_bitrate,
                pcm_scratch: Vec::with_capacity(expected_samples.max(RNNOISE_FRAME_SAMPLES)),
                silence_scratch: vec![0i16; expected_samples],
            });
        }

        let cfg = AudioConfigPayload {
            codec: proto_codec,
            channels,
            frame_samples,
            sample_rate_hz: SAMPLE_RATE_HZ,
            opus_bitrate_bps: cfg_bitrate,
        };
        let seq = self.audio_seq.fetch_add(1, Ordering::Relaxed);
        let frame = Frame::new(
            ChannelId::Audio,
            FrameFlags(FrameFlags::CONFIG),
            MSG_AUDIO_CONFIG,
            0,
            seq,
            cfg.encode(),
        )?;

        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active.write_frame_maybe_encrypted(&frame).and_then(|_| {
            active.stream.flush()?;
            Ok(())
        }) {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    /// Interprets little-endian PCM `i16` samples, computes peak dBFS, encodes via `AudioEncoder`,
    /// and transmits `MSG_AUDIO_FRAME` on Channel 3 in a single write.
    pub fn send_audio_pcm_s16(
        &self,
        pcm_bytes_le: &[u8],
        pts_us: u64,
        muted: bool,
    ) -> Result<(), SessionError> {
        self.send_audio_pcm_inner(pcm_bytes_le, pts_us, true, muted)
    }

    /// Transmits Screen Mirror internal system audio PCM on Channel 3 without applying
    /// microphone mute (`self.muted` / `self.remote_muted`) and without altering mic VU peak.
    pub fn send_system_audio_pcm_s16(
        &self,
        pcm_bytes_le: &[u8],
        pts_us: u64,
    ) -> Result<(), SessionError> {
        self.send_audio_pcm_inner(pcm_bytes_le, pts_us, false, false)
    }

    fn send_audio_pcm_inner(
        &self,
        pcm_bytes_le: &[u8],
        pts_us: u64,
        apply_mic_mute: bool,
        explicit_muted: bool,
    ) -> Result<(), SessionError> {
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }

        let sample_count = pcm_bytes_le.len() / 2;
        if sample_count == 0 {
            return Err(SessionError::InvalidAudioConfig("empty PCM frame".into()));
        }

        let effective_muted = apply_mic_mute
            && (explicit_muted
                || self.muted.load(Ordering::Acquire)
                || self.remote_muted.load(Ordering::Acquire));

        let (encoded, wire_peak_dbfs_x100, audio_flags) = {
            let mut enc_guard = self
                .audio_encoder
                .lock()
                .map_err(|_| SessionError::AudioNotConfigured)?;
            let Some(state) = enc_guard.as_mut() else {
                return Err(SessionError::AudioNotConfigured);
            };

            state.pcm_scratch.clear();
            state.pcm_scratch.reserve(sample_count);
            for chunk in pcm_bytes_le.chunks_exact(2) {
                state
                    .pcm_scratch
                    .push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }

            let raw_peak = compute_pcm_peak_dbfs_x100(&state.pcm_scratch);
            if apply_mic_mute {
                self.last_mic_peak_dbfs_x100
                    .store(i32::from(raw_peak), Ordering::Release);
            }

            if effective_muted {
                if state.silence_scratch.len() != sample_count {
                    state.silence_scratch.resize(sample_count, 0);
                }
                let data = state.encoder.encode_i16(&state.silence_scratch)?;
                (data, SILENCE_DBFS_X100 as i16, AUDIO_FLAG_MUTED)
            } else {
                let data = state.encoder.encode_i16(&state.pcm_scratch)?;
                (data, raw_peak, 0u8)
            }
        };

        let payload_len = AUDIO_FRAME_HEADER_LEN
            .checked_add(encoded.len())
            .ok_or(SessionError::PayloadTooLarge(usize::MAX))?;
        if payload_len > MAX_PAYLOAD_LEN as usize {
            return Err(SessionError::PayloadTooLarge(payload_len));
        }

        let total_len = HEADER_LEN + payload_len;
        let seq = self.audio_seq.fetch_add(1, Ordering::Relaxed);
        let header = FrameHeader::new(
            ChannelId::Audio,
            FrameFlags::NONE,
            MSG_AUDIO_FRAME,
            0,
            seq,
            payload_len as u32,
        );

        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };

        if let Some(tx) = active.tx_cipher.as_mut() {
            active.plain_scratch.clear();
            active.plain_scratch.reserve(payload_len);
            active.plain_scratch.extend_from_slice(&pts_us.to_le_bytes());
            active
                .plain_scratch
                .extend_from_slice(&[audio_flags, 0u8]); // sender_vad_q8 = 0 (PC runs RNNoise VAD)
            active
                .plain_scratch
                .extend_from_slice(&wire_peak_dbfs_x100.to_le_bytes());
            active.plain_scratch.extend_from_slice(&encoded);
            if let Err(e) =
                tx.encrypt_into_wire(&header, &active.plain_scratch, &mut active.frame_scratch)
            {
                self.mark_disconnected_locked(&mut guard);
                return Err(e.into());
            }
        } else {
            active.frame_scratch.clear();
            active.frame_scratch.reserve(total_len);
            let mut hdr_bytes = [0u8; HEADER_LEN];
            header.encode_into(&mut hdr_bytes);
            active.frame_scratch.extend_from_slice(&hdr_bytes);
            active.frame_scratch.extend_from_slice(&pts_us.to_le_bytes());
            active
                .frame_scratch
                .extend_from_slice(&[audio_flags, 0u8]); // sender_vad_q8 = 0 (PC runs RNNoise VAD)
            active
                .frame_scratch
                .extend_from_slice(&wire_peak_dbfs_x100.to_le_bytes());
            active.frame_scratch.extend_from_slice(&encoded);
        }

        if let Err(e) = active.stream.write_all(&active.frame_scratch) {
            self.mark_disconnected_locked(&mut guard);
            return Err(SessionError::Io(e));
        }
        Ok(())
    }

    /// Sends `MSG_SET_OPERATING_MODE_REQ` on Channel 1 to synchronize mode switches with the host.
    pub fn send_operating_mode(&self, mode: u8, audio_enabled: bool) -> Result<(), SessionError> {
        let target_mode = match mode {
            1 => OperatingMode::CameraAudio,
            2 => OperatingMode::AudioOnly,
            3 => OperatingMode::ScreenMirror,
            other => return Err(SessionError::InvalidOperatingMode(other)),
        };
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }

        let audio_profile = if let Ok(enc_guard) = self.audio_encoder.lock() {
            if let Some(state) = enc_guard.as_ref() {
                AudioProfileSpec {
                    codec: state.codec,
                    channels: state.channels,
                    sample_rate_hz: SAMPLE_RATE_HZ,
                    frame_samples: state.frame_samples,
                    bitrate_bps: state.opus_bitrate_bps,
                }
            } else {
                AudioProfileSpec::default()
            }
        } else {
            AudioProfileSpec::default()
        };

        let seq = self.control_seq.fetch_add(1, Ordering::Relaxed);
        let req = SetOperatingModeReq {
            request_id: seq,
            target_mode,
            audio_enabled,
            video_profile: None,
            audio_profile,
        };
        let frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_SET_OPERATING_MODE_REQ,
            0,
            seq,
            &req,
        )?;

        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active.write_frame_maybe_encrypted(&frame).and_then(|_| {
            active.stream.flush()?;
            Ok(())
        }) {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    /// Updates local mute state and sends `AudioControlCmd::SetMuted` on Channel 1.
    pub fn send_mute_state(&self, muted: bool) -> Result<(), SessionError> {
        self.muted.store(muted, Ordering::Release);
        if !self.is_connected() {
            return Err(SessionError::NotConnected);
        }

        let seq = self.control_seq.fetch_add(1, Ordering::Relaxed);
        let cmd = AudioControlCmd::SetMuted { muted };
        let frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_AUDIO_CONTROL_CMD,
            0,
            seq,
            &cmd,
        )?;

        let mut guard = self.writer.lock().map_err(|_| SessionError::NotConnected)?;
        let Some((_, active)) = guard.as_mut() else {
            return Err(SessionError::NotConnected);
        };
        if let Err(e) = active.write_frame_maybe_encrypted(&frame).and_then(|_| {
            active.stream.flush()?;
            Ok(())
        }) {
            self.mark_disconnected_locked(&mut guard);
            return Err(e.into());
        }
        Ok(())
    }

    fn shared_rx_state(&self) -> SharedRxState {
        SharedRxState {
            generation: Arc::clone(&self.generation),
            conn_gen: Arc::clone(&self.conn_gen),
            writer: Arc::clone(&self.writer),
            writer_shutdown: Arc::clone(&self.writer_shutdown),
            audio_encoder: Arc::clone(&self.audio_encoder),
            connected: Arc::clone(&self.connected),
            keyframe_requested: Arc::clone(&self.keyframe_requested),
            remote_muted: Arc::clone(&self.remote_muted),
            requested_mode: Arc::clone(&self.requested_mode),
            pending_mode_requests: Arc::clone(&self.pending_mode_requests),
            requested_audio_codec: Arc::clone(&self.requested_audio_codec),
            remote_disconnect_requested: Arc::clone(&self.remote_disconnect_requested),
            last_mic_peak_dbfs_x100: Arc::clone(&self.last_mic_peak_dbfs_x100),
            control_seq: Arc::clone(&self.control_seq),
            telemetry_seq: Arc::clone(&self.telemetry_seq),
            pending_scrcpy_events: Arc::clone(&self.pending_scrcpy_events),
            camera_cmd_queue: Arc::clone(&self.camera_cmd_queue),
            pending_clipboard_rx: Arc::clone(&self.pending_clipboard_rx),
            last_clipboard_hash: Arc::clone(&self.last_clipboard_hash),
        }
    }

    fn reset_for_new_session(&self) -> u64 {
        let gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.conn_gen.fetch_add(1, Ordering::AcqRel);
        self.usb_listener_active.store(false, Ordering::Release);
        self.connected.store(false, Ordering::Release);
        self.handshake_seq.store(1, Ordering::Release);
        self.video_seq.store(1, Ordering::Release);
        self.audio_seq.store(1, Ordering::Release);
        self.control_seq.store(1, Ordering::Release);
        self.telemetry_seq.store(1, Ordering::Release);
        reset_per_connection_state(&self.shared_rx_state());
        // Shut down socket outside `self.writer` mutex first to unblock stalled write_all().
        if let Ok(mut sh) = self.writer_shutdown.lock() {
            if let Some((_, s)) = sh.take() {
                s.shutdown_both();
            }
        }
        if let Ok(mut guard) = self.writer.lock() {
            guard.take();
        }
        gen
    }

    fn mark_disconnected_locked(&self, guard: &mut Option<(u64, ActiveWriter)>) {
        let Some((failed_conn_gen, _)) = guard.take() else {
            return;
        };
        if self.conn_gen.load(Ordering::Acquire) == failed_conn_gen {
            self.connected.store(false, Ordering::Release);
        }
        // Consistent lock order: `writer` (already held by caller) -> `writer_shutdown`.
        if let Ok(mut sh) = self.writer_shutdown.lock() {
            if sh.as_ref().is_some_and(|(cg, _)| *cg == failed_conn_gen) {
                if let Some((_, s)) = sh.take() {
                    s.shutdown_both();
                }
            }
        }
    }

    #[allow(dead_code)]
    fn perform_handshake<R: Read, W: Write>(
        &self,
        reader: &mut R,
        writer: &mut W,
        transport_kind: TransportKind,
        device_name: &str,
    ) -> Result<Option<(TxCipher, RxCipher)>, SessionError> {
        perform_handshake_with_seq(
            reader,
            writer,
            &self.handshake_seq,
            transport_kind,
            device_name,
            "",
        )
    }

    fn install_active_stream(
        &self,
        gen: u64,
        active: ActiveWriter,
        shutdown: StreamShutdown,
        reader: Box<dyn Read + Send>,
        rx_cipher: Option<RxCipher>,
    ) {
        let rx_state = self.shared_rx_state();
        let _ = install_stream_shared(&rx_state, gen, active, shutdown, reader, rx_cipher);
    }
}

fn install_stream_shared(
    rx_state: &SharedRxState,
    gen: u64,
    active: ActiveWriter,
    shutdown: StreamShutdown,
    mut reader: Box<dyn Read + Send>,
    mut rx_cipher: Option<RxCipher>,
) -> u64 {
    let my_conn_gen = rx_state.conn_gen.fetch_add(1, Ordering::AcqRel) + 1;
    // Acquire `writer` then `writer_shutdown` in strict lock order (matching `mark_disconnected_locked`)
    // so concurrent teardown/reconnect can never deadlock or close a newer session's socket.
    if let Ok(mut guard) = rx_state.writer.lock() {
        if rx_state.generation.load(Ordering::Acquire) != gen {
            shutdown.shutdown_both();
            return my_conn_gen;
        }
        if let Ok(mut sh) = rx_state.writer_shutdown.lock() {
            if rx_state.generation.load(Ordering::Acquire) != gen {
                shutdown.shutdown_both();
                return my_conn_gen;
            }
            if let Some((_, prev_sh)) = sh.replace((my_conn_gen, shutdown)) {
                prev_sh.shutdown_both();
            }
            guard.replace((my_conn_gen, active));
            rx_state.connected.store(true, Ordering::Release);
        } else {
            shutdown.shutdown_both();
            return my_conn_gen;
        }
    } else {
        shutdown.shutdown_both();
        return my_conn_gen;
    }

    let bg = rx_state.clone();

    let _ = thread::Builder::new()
        .name("gubcam-rx".into())
        .spawn(move || {
            loop {
                if bg.generation.load(Ordering::Acquire) != gen
                    || bg.conn_gen.load(Ordering::Acquire) != my_conn_gen
                {
                    break;
                }
                let raw_res = read_frame(&mut reader).and_then(|f| {
                    if let Some(rx) = rx_cipher.as_mut() {
                        rx.decrypt_frame(f)
                    } else {
                        Ok(f)
                    }
                });
                match raw_res {
                    Ok(frame) => {
                        if bg.generation.load(Ordering::Acquire) != gen {
                            break;
                        }
                        match (frame.header.channel, frame.header.msg_type) {
                        (ChannelId::Video, MSG_VIDEO_FEEDBACK) => {
                            if let Ok(VideoFeedbackPayload::RequestKeyframe { .. }) =
                                frame.decode_postcard::<VideoFeedbackPayload>()
                            {
                                bg.keyframe_requested.store(true, Ordering::Release);
                            }
                        }
                        (ChannelId::ScrcpyInput, msg_type) => {
                            let mut handled_via_cam_q = false;
                            if msg_type == core_proto::MSG_SYSTEM_CONTROL {
                                if let Ok(sys) = core_proto::SystemControlEvent::decode(&frame.payload) {
                                    match sys {
                                        core_proto::SystemControlEvent::SetScreenPowerMode { off } => {
                                            if let Ok(mut q) = bg.camera_cmd_queue.lock() {
                                                if q.len() >= MAX_CAMERA_CMD_QUEUE {
                                                    q.pop_front();
                                                }
                                                q.push_back(if off { "OLED:1" } else { "OLED:0" }.to_string());
                                            }
                                            handled_via_cam_q = true;
                                        }
                                        core_proto::SystemControlEvent::RemoteDisconnect => {
                                            bg.remote_disconnect_requested.store(true, Ordering::Release);
                                            if let Ok(mut q) = bg.camera_cmd_queue.lock() {
                                                if q.len() >= MAX_CAMERA_CMD_QUEUE {
                                                    q.pop_front();
                                                }
                                                q.push_back("DISCONNECT".to_string());
                                            }
                                            handled_via_cam_q = true;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            if !handled_via_cam_q {
                                if let Ok(mut q) = bg.pending_scrcpy_events.lock() {
                                    enqueue_scrcpy_event(
                                        &mut q,
                                        msg_type,
                                        frame.payload.to_vec(),
                                        MAX_SCRCPY_EVENT_QUEUE,
                                    );
                                }
                            }
                        }
                        (ChannelId::ClipboardFile, MSG_CLIPBOARD_SET) => {
                            if let Ok(msg) = ClipboardSet::decode(&frame.payload) {
                                if msg.origin == ClipboardOrigin::Pc {
                                    if msg.auto_paste {
                                        // Unified FIFO queue with touch/key/text so rapid A + B
                                        // pastes execute strictly in order without overwriting A.
                                        if let Ok(mut q) = bg.pending_scrcpy_events.lock() {
                                            enqueue_scrcpy_event(
                                                &mut q,
                                                core_proto::MSG_CLIPBOARD_SET,
                                                frame.payload.to_vec(),
                                                MAX_SCRCPY_EVENT_QUEUE,
                                            );
                                        }
                                    } else if let Ok(mut slot) = bg.pending_clipboard_rx.lock() {
                                        *slot = Some(msg.text);
                                    }
                                }
                            }
                        }
                        (ChannelId::Control, MSG_CAMERA_CONTROL_CMD) => {
                            if let Ok(cmd) = frame.decode_postcard::<CameraControlCmd>() {
                                if let Some(formatted) = format_camera_control_cmd(cmd) {
                                    if let Ok(mut q) = bg.camera_cmd_queue.lock() {
                                        if q.len() >= MAX_CAMERA_CMD_QUEUE {
                                            q.pop_front();
                                        }
                                        q.push_back(formatted);
                                    }
                                }
                            }
                        }
                        (ChannelId::Telemetry, MSG_CLOCK_SYNC_PING) => {
                            let t2_phone_recv_us = monotonic_now_us();
                            if let Ok(ping) = frame.decode_postcard::<ClockSyncPing>() {
                                let pong = ClockSyncPong {
                                    seq: ping.seq,
                                    t1_pc_send_us: ping.t1_pc_send_us,
                                    t2_phone_recv_us,
                                    t3_phone_send_us: monotonic_now_us(),
                                };
                                let tele_seq = bg.telemetry_seq.fetch_add(1, Ordering::Relaxed);
                                if let Ok(pong_frame) = Frame::from_postcard(
                                    ChannelId::Telemetry,
                                    FrameFlags::NONE,
                                    MSG_CLOCK_SYNC_PONG,
                                    0,
                                    tele_seq,
                                    &pong,
                                ) {
                                    if let Ok(mut guard) = bg.writer.lock() {
                                        if let Some((cg, active)) = guard.as_mut() {
                                            if *cg != my_conn_gen {
                                                break;
                                            }
                                            if active
                                                .write_frame_maybe_encrypted(&pong_frame)
                                                .and_then(|_| {
                                                    active
                                                        .stream
                                                        .flush()
                                                        .map_err(core_proto::ProtoError::from)
                                                })
                                                .is_err()
                                            {
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        (ChannelId::Control, MSG_AUDIO_CONTROL_CMD) => {
                            if let Ok(cmd) = frame.decode_postcard::<AudioControlCmd>() {
                                match cmd {
                                    AudioControlCmd::SetMuted { muted } => {
                                        bg.remote_muted.store(muted, Ordering::Release);
                                    }
                                    AudioControlCmd::SetAudioOnlyMode { enabled } => {
                                        let mode = if enabled {
                                            OperatingMode::AudioOnly as u8
                                        } else {
                                            OperatingMode::CameraAudio as u8
                                        };
                                        bg.requested_mode.store(mode, Ordering::Release);
                                    }
                                    AudioControlCmd::SetCodec { codec } => {
                                        bg.requested_audio_codec
                                            .store(codec as u8, Ordering::Release);
                                    }
                                    _ => {}
                                }
                            }
                        }
                        (ChannelId::Control, MSG_SET_OPERATING_MODE_REQ) => {
                            if let Ok(req) = frame.decode_postcard::<SetOperatingModeReq>() {
                                // Queue for Android to validate permissions before acknowledging.
                                // Any older unpolled requests are explicitly cancelled (`superseded`).
                                let mut superseded_ids: Vec<u32> = Vec::new();
                                if let Ok(mut q) = bg.pending_mode_requests.lock() {
                                    while let Some((old_id, _)) = q.pop_front() {
                                        superseded_ids.push(old_id);
                                    }
                                    q.push_back((req.request_id, req.target_mode as u8));
                                }
                                bg.requested_mode
                                    .store(req.target_mode as u8, Ordering::Release);
                                for old_id in superseded_ids {
                                    let cancel_ack = SetOperatingModeAck {
                                        request_id: old_id,
                                        active_mode: req.target_mode,
                                        ok: false,
                                        error: Some("superseded".to_string()),
                                    };
                                    let ack_seq = bg.control_seq.fetch_add(1, Ordering::Relaxed);
                                    if let Ok(ack_frame) = Frame::from_postcard(
                                        ChannelId::Control,
                                        FrameFlags::NONE,
                                        MSG_SET_OPERATING_MODE_ACK,
                                        0,
                                        ack_seq,
                                        &cancel_ack,
                                    ) {
                                        if let Ok(mut guard) = bg.writer.lock() {
                                            if let Some((cg, active)) = guard.as_mut() {
                                                if *cg != my_conn_gen {
                                                    break;
                                                }
                                                let _ = active
                                                    .write_frame_maybe_encrypted(&ack_frame)
                                                    .and_then(|_| {
                                                        active
                                                            .stream
                                                            .flush()
                                                            .map_err(core_proto::ProtoError::from)
                                                    });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    }
                    Err(_) => {
                        break;
                    }
                }
            }

            // Acquire `writer` then `writer_shutdown` in strict lock order and verify `conn_gen`
            // inside the locks so an exiting RX thread can NEVER tear down a newer session.
            if let Ok(mut guard) = bg.writer.lock() {
                if guard.as_ref().is_some_and(|(cg, _)| *cg == my_conn_gen) {
                    guard.take();
                    if bg.conn_gen.load(Ordering::Acquire) == my_conn_gen {
                        bg.connected.store(false, Ordering::Release);
                    }
                    if let Ok(mut sh) = bg.writer_shutdown.lock() {
                        if sh.as_ref().is_some_and(|(cg, _)| *cg == my_conn_gen) {
                            if let Some((_, s)) = sh.take() {
                                s.shutdown_both();
                            }
                        }
                    }
                }
            }
        });
    my_conn_gen
}

#[cfg(target_os = "android")]
fn configure_wifi_video_socket(stream: &TcpStream) {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn setsockopt(
            socket: i32,
            level: i32,
            name: i32,
            value: *const core::ffi::c_void,
            option_len: u32,
        ) -> i32;
    }
    const IPPROTO_IP: i32 = 0;
    const IP_TOS: i32 = 1;
    const IPPROTO_IPV6: i32 = 41;
    const IPV6_TCLASS: i32 = 67;
    // DSCP CS4 (0x80) maps to 802.11e WMM AC_VI (Video) priority, cutting Wi-Fi
    // arrival jitter without locking SO_SNDBUF (setting SO_SNDBUF disables Linux
    // kernel TCP send-buffer autotuning and causes 150-260 ms write_all stalls!).
    let tos: i32 = 0x80;
    let fd = stream.as_raw_fd();
    unsafe {
        let _ = setsockopt(
            fd,
            IPPROTO_IP,
            IP_TOS,
            (&tos as *const i32).cast(),
            core::mem::size_of::<i32>() as u32,
        );
        let _ = setsockopt(
            fd,
            IPPROTO_IPV6,
            IPV6_TCLASS,
            (&tos as *const i32).cast(),
            core::mem::size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(target_os = "android"))]
fn configure_wifi_video_socket(_stream: &TcpStream) {}

fn stable_device_uuid() -> String {
    static DEVICE_UUID: OnceLock<String> = OnceLock::new();
    DEVICE_UUID
        .get_or_init(|| {
            let seed = random_nonce16().unwrap_or_else(|_| make_nonce16());
            make_device_uuid(&seed)
        })
        .clone()
}

fn perform_handshake_with_seq<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    seq_counter: &AtomicU32,
    transport_kind: TransportKind,
    device_name: &str,
    auth_token: &str,
) -> Result<Option<(TxCipher, RxCipher)>, SessionError> {
    let use_aead = transport_kind == TransportKind::WifiTcp;
    let (nonce_c, eph_kp) = if use_aead {
        (random_nonce16()?, Some(EphemeralKeypair::generate()?))
    } else {
        (make_nonce16(), None)
    };
    let device_uuid = stable_device_uuid();

    let hello = ClientHello {
        proto_ver: u16::from(PROTOCOL_VERSION),
        device_uuid,
        device_name: device_name.to_string(),
        transport_kind,
        client_eph_x25519_pk: eph_kp.as_ref().map(|k| k.public_bytes()).unwrap_or([0u8; 32]),
        nonce_c,
    };
    let hello_frame = Frame::from_postcard(
        ChannelId::Handshake,
        FrameFlags::NONE,
        MSG_CLIENT_HELLO,
        0,
        seq_counter.fetch_add(1, Ordering::Relaxed),
        &hello,
    )?;
    write_frame(writer, &hello_frame)?;
    writer.flush()?;

    let sh_frame = read_frame(reader)?;
    if sh_frame.header.channel != ChannelId::Handshake
        || sh_frame.header.msg_type != MSG_SERVER_HELLO
    {
        return Err(SessionError::UnexpectedHandshakeMessage {
            channel: sh_frame.header.channel,
            msg_type: sh_frame.header.msg_type,
        });
    }
    let server_hello: ServerHello = sh_frame.decode_postcard()?;

    let mut ciphers = if let Some(kp) = eph_kp {
        let (tx, rx) = kp
            .derive_session_cipher(
                &server_hello.host_eph_x25519_pk,
                &nonce_c,
                &server_hello.nonce_s,
                SessionRole::Client,
            )?
            .split();
        Some((tx, rx))
    } else {
        None
    };

    let auth_proof = if !auth_token.is_empty() {
        core_proto::compute_auth_proof(auth_token.as_bytes(), &nonce_c, &server_hello.nonce_s).to_vec()
    } else {
        Vec::new()
    };
    let auth = ClientAuth {
        auth_proof,
        initial_mode: 0, // Unspecified: Android sends the real mode via MSG_SET_OPERATING_MODE_REQ.
        capabilities_summary: "h264;camera2".to_string(),
    };
    let auth_frame = Frame::from_postcard(
        ChannelId::Handshake,
        FrameFlags::NONE,
        MSG_CLIENT_AUTH,
        0,
        seq_counter.fetch_add(1, Ordering::Relaxed),
        &auth,
    )?;
    if let Some((tx, _)) = ciphers.as_mut() {
        let enc_auth = tx.encrypt_frame(&auth_frame)?;
        write_frame(writer, &enc_auth)?;
    } else {
        write_frame(writer, &auth_frame)?;
    }
    writer.flush()?;

    let raw_ack = read_frame(reader)?;
    let ack_frame = if let Some((_, rx)) = ciphers.as_mut() {
        rx.decrypt_frame(raw_ack)?
    } else {
        raw_ack
    };
    if ack_frame.header.channel != ChannelId::Handshake
        || ack_frame.header.msg_type != MSG_SERVER_AUTH_ACK
    {
        return Err(SessionError::UnexpectedHandshakeMessage {
            channel: ack_frame.header.channel,
            msg_type: ack_frame.header.msg_type,
        });
    }
    let ack: ServerAuthAck = ack_frame.decode_postcard()?;
    if ack.status != HandshakeStatus::Ok {
        return Err(SessionError::HandshakeRejected(ack.status));
    }
    Ok(ciphers)
}

fn make_nonce16() -> [u8; 16] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut out = [0u8; 16];
    let hi = (nanos >> 64) as u64 ^ u64::from(std::process::id());
    let lo = nanos as u64;
    out[0..8].copy_from_slice(&lo.to_le_bytes());
    out[8..16].copy_from_slice(&hi.to_le_bytes());
    out
}

fn make_device_uuid(nonce: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        nonce[0],
        nonce[1],
        nonce[2],
        nonce[3],
        nonce[4],
        nonce[5],
        nonce[6],
        nonce[7],
        nonce[8],
        nonce[9],
        nonce[10],
        nonce[11],
        nonce[12],
        nonce[13],
        nonce[14],
        nonce[15]
    )
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;
    use core_proto::{AuthMode, KeyframeReason, VideoFramePayload};

    fn mock_server_handshake(
        sock: &mut TcpStream,
        host_uuid: &str,
        host_name: &str,
    ) -> (ClientHello, TxCipher, RxCipher) {
        let f1 = read_frame(sock).expect("read ClientHello");
        assert_eq!(f1.header.channel, ChannelId::Handshake);
        assert_eq!(f1.header.msg_type, MSG_CLIENT_HELLO);
        let ch: ClientHello = f1.decode_postcard().expect("decode ClientHello");
        assert_eq!(ch.transport_kind, TransportKind::WifiTcp);
        assert!(!ch.client_eph_x25519_pk.iter().all(|&b| b == 0));

        let kp = EphemeralKeypair::generate().expect("server X25519");
        let nonce_s = random_nonce16().expect("nonce_s");
        let (mut tx, mut rx) = kp
            .derive_session_cipher(&ch.client_eph_x25519_pk, &ch.nonce_c, &nonce_s, SessionRole::Server)
            .expect("derive server cipher")
            .split();

        let sh = ServerHello {
            host_uuid: host_uuid.into(),
            host_name: host_name.into(),
            auth_mode: AuthMode::QrToken,
            host_eph_x25519_pk: kp.public_bytes(),
            nonce_s,
        };
        let sh_frame = Frame::from_postcard(
            ChannelId::Handshake,
            FrameFlags::NONE,
            MSG_SERVER_HELLO,
            0,
            1,
            &sh,
        )
        .expect("build ServerHello");
        write_frame(sock, &sh_frame).expect("write ServerHello");

        let f3 = read_enc(sock, &mut rx);
        assert_eq!(f3.header.channel, ChannelId::Handshake);
        assert_eq!(f3.header.msg_type, MSG_CLIENT_AUTH);
        let ca: ClientAuth = f3.decode_postcard().expect("decode ClientAuth");
        assert_eq!(ca.initial_mode, 0, "android-core sends initial_mode=0 until explicit mode req");

        let ack = ServerAuthAck {
            status: HandshakeStatus::Ok,
            issued_long_term_pair_token: None,
            max_bitrate_kbps: 8000,
        };
        let ack_frame = Frame::from_postcard(
            ChannelId::Handshake,
            FrameFlags::NONE,
            MSG_SERVER_AUTH_ACK,
            0,
            2,
            &ack,
        )
        .expect("build ServerAuthAck");
        write_enc(sock, &mut tx, &ack_frame);

        (ch, tx, rx)
    }

    fn read_enc(sock: &mut TcpStream, rx: &mut RxCipher) -> Frame {
        let raw = read_frame(sock).expect("read encrypted frame");
        assert!(raw.header.flags.is_encrypted(), "expected ENCRYPTED flag on Wi-Fi TCP frame");
        rx.decrypt_frame(raw).expect("decrypt frame")
    }

    fn write_enc(sock: &mut TcpStream, tx: &mut TxCipher, frame: &Frame) {
        let enc = tx.encrypt_frame(frame).expect("encrypt frame");
        write_frame(sock, &enc).expect("write encrypted frame");
    }

    #[test]
    fn loopback_tcp_handshake_video_and_keyframe_feedback() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        let expected_csd = vec![
            0, 0, 0, 1, 0x67, 0x42, 0xC0, 0x1E, 0, 0, 0, 1, 0x68, 0xCE, 0x38, 0x80,
        ];
        let expected_au = vec![0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, 0x99];
        let srv_csd = expected_csd.clone();
        let srv_au = expected_au.clone();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept client");
            sock.set_nodelay(true).expect("nodelay");

            let (ch, mut tx, mut rx) =
                mock_server_handshake(&mut sock, "00000000-0000-0000-0000-000000000001", "TestPC");
            assert_eq!(ch.proto_ver, u16::from(PROTOCOL_VERSION));
            assert_eq!(ch.device_name, "TestPhone");

            // 5. VideoConfig
            let cfg_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(cfg_frame.header.channel, ChannelId::Video);
            assert_eq!(cfg_frame.header.msg_type, MSG_VIDEO_CONFIG);
            assert!(cfg_frame.header.flags.is_config());
            let cfg = VideoConfigPayload::decode(&cfg_frame.payload).expect("decode VideoConfig");
            assert_eq!(cfg.width, 1280);
            assert_eq!(cfg.height, 720);
            assert_eq!(cfg.fps_x100, 3000);
            assert_eq!(cfg.sensor_rot_deg, 90);
            assert_eq!(cfg.csd_bytes.as_ref(), srv_csd.as_slice());

            // 6. VideoFrame
            let vf_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(vf_frame.header.channel, ChannelId::Video);
            assert_eq!(vf_frame.header.msg_type, MSG_VIDEO_FRAME);
            assert!(vf_frame.header.flags.is_keyframe());
            let vf = VideoFramePayload::decode(&vf_frame.payload).expect("decode VideoFrame");
            assert_eq!(vf.pts_us, 33_333);
            assert_eq!(vf.capture_mono_us, 1_000_000);
            assert_eq!(vf.encode_duration_us, 2_100);
            assert_eq!(vf.rotation_deg, 90);
            assert!(vf.is_idr());
            assert_eq!(vf.annexb_au_bytes.as_ref(), srv_au.as_slice());

            // 7. Send RequestKeyframe feedback back to client
            let fb = VideoFeedbackPayload::RequestKeyframe {
                reason: KeyframeReason::LossDetected,
            };
            let fb_frame = Frame::from_postcard(
                ChannelId::Video,
                FrameFlags::NONE,
                MSG_VIDEO_FEEDBACK,
                0,
                1,
                &fb,
            )
            .expect("build feedback");
            write_enc(&mut sock, &mut tx, &fb_frame);
            sock.flush().expect("flush feedback");

            // Keep socket open briefly while client reads feedback.
            thread::sleep(Duration::from_millis(150));
        });

        let session = CoreSession::new();
        assert!(!session.is_connected());
        session
            .connect_wifi("127.0.0.1", port, "TestPhone")
            .expect("connect_wifi");
        assert!(session.is_connected());

        session
            .send_video_config(1280, 720, 3000, 90, &expected_csd)
            .expect("send_video_config");
        session
            .send_video_frame(33_333, 1_000_000, 2_100, 90, true, &expected_au)
            .expect("send_video_frame");

        let mut got_pli = false;
        for _ in 0..40 {
            if session.take_keyframe_request() {
                got_pli = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(got_pli, "expected RequestKeyframe flag to be set");
        assert!(!session.take_keyframe_request(), "flag should clear on read");

        session.disconnect();
        assert!(!session.is_connected());
        server.join().expect("server thread finished cleanly");
    }

    #[test]
    fn loopback_tcp_handshake_audio_pcm_opus_and_control() {
        use core_proto::AudioFramePayload;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        // Build a 10ms (480-sample) 440 Hz sine wave at ~-6 dBFS in LE PCM s16.
        let mut pcm_bytes = Vec::with_capacity(RNNOISE_FRAME_SAMPLES * 2);
        for i in 0..RNNOISE_FRAME_SAMPLES {
            let t = i as f32 / SAMPLE_RATE_HZ as f32;
            let sample = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 16_000.0) as i16;
            pcm_bytes.extend_from_slice(&sample.to_le_bytes());
        }

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept client");
            sock.set_nodelay(true).expect("nodelay");

            let (_ch, mut tx, mut rx) = mock_server_handshake(
                &mut sock,
                "00000000-0000-0000-0000-000000000002",
                "TestPC-Audio",
            );

            // 1. PCM config + frame
            let pcm_cfg_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(pcm_cfg_frame.header.channel, ChannelId::Audio);
            assert_eq!(pcm_cfg_frame.header.msg_type, MSG_AUDIO_CONFIG);
            assert!(pcm_cfg_frame.header.flags.is_config());
            let pcm_cfg =
                AudioConfigPayload::decode(&pcm_cfg_frame.payload).expect("decode PCM cfg");
            assert_eq!(pcm_cfg.codec, AudioCodec::PcmS16Le);
            assert_eq!(pcm_cfg.channels, 1);
            assert_eq!(pcm_cfg.frame_samples, 480);
            assert_eq!(pcm_cfg.sample_rate_hz, SAMPLE_RATE_HZ);

            let pcm_af_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(pcm_af_frame.header.channel, ChannelId::Audio);
            assert_eq!(pcm_af_frame.header.msg_type, MSG_AUDIO_FRAME);
            let pcm_af = AudioFramePayload::decode(&pcm_af_frame.payload).expect("decode PCM af");
            assert_eq!(pcm_af.pts_us, 10_000);
            assert!(!pcm_af.is_muted());
            assert_eq!(pcm_af.audio_data.len(), RNNOISE_FRAME_SAMPLES * 2);
            assert!(pcm_af.peak_dbfs_x100 > -1500);

            // 2. Opus config + frame
            let opus_cfg_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(opus_cfg_frame.header.channel, ChannelId::Audio);
            assert_eq!(opus_cfg_frame.header.msg_type, MSG_AUDIO_CONFIG);
            assert!(opus_cfg_frame.header.flags.is_config());
            let opus_cfg =
                AudioConfigPayload::decode(&opus_cfg_frame.payload).expect("decode Opus cfg");
            assert_eq!(opus_cfg.codec, AudioCodec::Opus);
            assert_eq!(opus_cfg.opus_bitrate_bps, 64_000);

            let opus_af_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(opus_af_frame.header.channel, ChannelId::Audio);
            assert_eq!(opus_af_frame.header.msg_type, MSG_AUDIO_FRAME);
            let opus_af =
                AudioFramePayload::decode(&opus_af_frame.payload).expect("decode Opus af");
            assert_eq!(opus_af.pts_us, 20_000);
            assert!(!opus_af.is_muted());
            assert!(!opus_af.audio_data.is_empty());
            assert!(opus_af.audio_data.len() < RNNOISE_FRAME_SAMPLES * 2);

            // 3. Control mute + muted audio frame
            let mute_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(mute_frame.header.channel, ChannelId::Control);
            assert_eq!(mute_frame.header.msg_type, MSG_AUDIO_CONTROL_CMD);
            let mute_cmd: AudioControlCmd =
                mute_frame.decode_postcard().expect("decode SetMuted cmd");
            assert_eq!(mute_cmd, AudioControlCmd::SetMuted { muted: true });

            let muted_af_frame = read_enc(&mut sock, &mut rx);
            let muted_af =
                AudioFramePayload::decode(&muted_af_frame.payload).expect("decode muted af");
            assert!(muted_af.is_muted());
            assert_eq!(muted_af.peak_dbfs_x100, SILENCE_DBFS_X100 as i16);

            // 4. Operating mode request from client
            let mode_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(mode_frame.header.channel, ChannelId::Control);
            assert_eq!(mode_frame.header.msg_type, MSG_SET_OPERATING_MODE_REQ);
            let mode_req: SetOperatingModeReq = mode_frame
                .decode_postcard()
                .expect("decode SetOperatingModeReq");
            assert_eq!(mode_req.target_mode, OperatingMode::AudioOnly);
            assert!(mode_req.audio_enabled);

            // 5. Host pushes remote mute + mode switch back to client
            let remote_mute = Frame::from_postcard(
                ChannelId::Control,
                FrameFlags::NONE,
                MSG_AUDIO_CONTROL_CMD,
                0,
                10,
                &AudioControlCmd::SetMuted { muted: true },
            )
            .expect("build remote mute");
            write_enc(&mut sock, &mut tx, &remote_mute);

            let host_mode_req = SetOperatingModeReq {
                request_id: 77,
                target_mode: OperatingMode::CameraAudio,
                audio_enabled: true,
                video_profile: None,
                audio_profile: AudioProfileSpec::default(),
            };
            let host_mode_frame = Frame::from_postcard(
                ChannelId::Control,
                FrameFlags::NONE,
                MSG_SET_OPERATING_MODE_REQ,
                0,
                11,
                &host_mode_req,
            )
            .expect("build host mode req");
            write_enc(&mut sock, &mut tx, &host_mode_frame);
            sock.flush().expect("flush host control");

            let ack_mode = read_enc(&mut sock, &mut rx);
            assert_eq!(ack_mode.header.channel, ChannelId::Control);
            assert_eq!(ack_mode.header.msg_type, MSG_SET_OPERATING_MODE_ACK);
            let decoded_ack: SetOperatingModeAck = ack_mode
                .decode_postcard()
                .expect("decode SetOperatingModeAck");
            assert_eq!(decoded_ack.request_id, 77);
            assert_eq!(decoded_ack.active_mode, OperatingMode::CameraAudio);
            assert!(decoded_ack.ok);

            thread::sleep(Duration::from_millis(100));
        });

        let session = CoreSession::new();
        session
            .connect_wifi("127.0.0.1", port, "AudioPhone")
            .expect("connect_wifi");

        session
            .send_audio_config(false, 1, 480, 0)
            .expect("send_audio_config PCM");
        session
            .send_audio_pcm_s16(&pcm_bytes, 10_000, false)
            .expect("send_audio_pcm_s16 PCM");
        assert!(session.last_mic_peak_dbfs_x100() > -1500);

        session
            .send_audio_config(true, 1, 480, 64_000)
            .expect("send_audio_config Opus");
        session
            .send_audio_pcm_s16(&pcm_bytes, 20_000, false)
            .expect("send_audio_pcm_s16 Opus");

        session.send_mute_state(true).expect("send_mute_state");
        session
            .send_audio_pcm_s16(&pcm_bytes, 30_000, false)
            .expect("send muted audio frame");

        session
            .send_operating_mode(OperatingMode::AudioOnly as u8, true)
            .expect("send_operating_mode");

        let mut got_remote_mute = false;
        let mut got_mode_req: Option<(u32, u8)> = None;
        for _ in 0..50 {
            if session.is_remote_muted() {
                got_remote_mute = true;
            }
            if got_mode_req.is_none() {
                got_mode_req = session.poll_mode_request();
            }
            if got_remote_mute && got_mode_req.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(got_remote_mute, "expected remote_muted to be set");
        let (req_id, target_mode) = got_mode_req.expect("expected queued mode request");
        assert_eq!(req_id, 77);
        assert_eq!(target_mode, OperatingMode::CameraAudio as u8);
        assert_eq!(session.take_requested_mode(), OperatingMode::CameraAudio as u8);
        assert_eq!(session.take_requested_mode(), 0);
        session
            .send_operating_mode_ack(req_id, target_mode, true, None)
            .expect("send_operating_mode_ack");

        session.disconnect();
        server.join().expect("server thread finished cleanly");
    }

    #[test]
    fn mode_request_waits_for_app_ack_and_cancels_superseded_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let (_ch, mut tx, mut rx) = mock_server_handshake(
                &mut sock,
                "00000000-0000-0000-0000-000000000009",
                "TestPC-D2",
            );

            // Rapidly send req 11 (CameraAudio) and req 12 (AudioOnly) before app polls.
            for (req_id, target) in [(11u32, OperatingMode::CameraAudio), (12u32, OperatingMode::AudioOnly)] {
                let req = SetOperatingModeReq {
                    request_id: req_id,
                    target_mode: target,
                    audio_enabled: true,
                    video_profile: None,
                    audio_profile: AudioProfileSpec::default(),
                };
                let f = Frame::from_postcard(
                    ChannelId::Control,
                    FrameFlags::NONE,
                    MSG_SET_OPERATING_MODE_REQ,
                    0,
                    req_id,
                    &req,
                )
                .unwrap();
                write_enc(&mut sock, &mut tx, &f);
            }
            sock.flush().unwrap();

            // Req 11 must receive an explicit superseded cancellation ack.
            let ack11: SetOperatingModeAck = read_enc(&mut sock, &mut rx).decode_postcard().unwrap();
            assert_eq!(ack11.request_id, 11);
            assert!(!ack11.ok);
            assert_eq!(ack11.error.as_deref(), Some("superseded"));

            // Req 12 receives app's real rejection (e.g. camera permission denied).
            let ack12: SetOperatingModeAck = read_enc(&mut sock, &mut rx).decode_postcard().unwrap();
            assert_eq!(ack12.request_id, 12);
            assert!(!ack12.ok);
            assert_eq!(ack12.active_mode, OperatingMode::AudioOnly);
            assert_eq!(ack12.error.as_deref(), Some("Camera permission denied"));
        });

        let session = CoreSession::new();
        session
            .connect_wifi("127.0.0.1", port, "ModePhone")
            .expect("connect");

        let mut polled = None;
        for _ in 0..80 {
            // Wait slightly so both req 11 and req 12 arrive before polling.
            thread::sleep(Duration::from_millis(15));
            if let Some((id, m)) = session.poll_mode_request() {
                if id == 12 {
                    polled = Some((id, m));
                    break;
                }
            }
        }
        let (req_id, target_mode) = polled.expect("expected req 12");
        assert_eq!(req_id, 12);
        assert_eq!(target_mode, OperatingMode::AudioOnly as u8);
        session
            .send_operating_mode_ack(
                req_id,
                OperatingMode::AudioOnly as u8,
                false,
                Some("Camera permission denied"),
            )
            .expect("send rejection ack");

        thread::sleep(Duration::from_millis(60));
        session.disconnect();
        server.join().unwrap();
    }

    #[test]
    fn loopback_tcp_scrcpy_input_and_clipboard() {
        use core_proto::{
            SystemControlEvent, TextInjectEvent, MSG_SYSTEM_CONTROL, MSG_TEXT_INJECT,
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let (_ch, mut tx, mut rx) = mock_server_handshake(
                &mut sock,
                "00000000-0000-0000-0000-000000000003",
                "TestPC-Scrcpy",
            );

            // Send scrcpy TextInject (Cyrillic) & SystemControl(Home)
            let txt = TextInjectEvent {
                text: "Привет".into(),
            };
            write_enc(
                &mut sock,
                &mut tx,
                &Frame::new(ChannelId::ScrcpyInput, FrameFlags::NONE, MSG_TEXT_INJECT, 0, 1, txt.encode().unwrap())
                    .unwrap(),
            );
            write_enc(
                &mut sock,
                &mut tx,
                &Frame::new(
                    ChannelId::ScrcpyInput,
                    FrameFlags::NONE,
                    MSG_SYSTEM_CONTROL,
                    0,
                    2,
                    SystemControlEvent::Home.encode(),
                )
                .unwrap(),
            );

            // Send clipboard from PC
            let clip = ClipboardSet {
                sequence_id: 1,
                origin: ClipboardOrigin::Pc,
                auto_paste: false,
                text: "PC-Clipboard-Text".into(),
            };
            write_enc(
                &mut sock,
                &mut tx,
                &Frame::new(
                    ChannelId::ClipboardFile,
                    FrameFlags::NONE,
                    MSG_CLIPBOARD_SET,
                    0,
                    1,
                    clip.encode().unwrap(),
                )
                .unwrap(),
            );
            sock.flush().unwrap();

            // Read Android clipboard reply
            let reply = read_enc(&mut sock, &mut rx);
            assert_eq!(reply.header.channel, ChannelId::ClipboardFile);
            assert_eq!(reply.header.msg_type, MSG_CLIPBOARD_SET);
            let rclip = ClipboardSet::decode(&reply.payload).unwrap();
            assert_eq!(rclip.origin, ClipboardOrigin::Android);
            assert_eq!(rclip.text, "Android-Reply");

            thread::sleep(Duration::from_millis(80));
        });

        let session = CoreSession::new();
        session
            .connect_wifi("127.0.0.1", port, "ScrcpyPhone")
            .expect("connect");

        let mut events = Vec::new();
        let mut clip_rx = None;
        for _ in 0..80 {
            while let Some(ev) = session.poll_scrcpy_event() {
                events.push(ev);
            }
            if clip_rx.is_none() {
                clip_rx = session.take_remote_clipboard_text();
            }
            if events.len() >= 2 && clip_rx.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, core_proto::MSG_TEXT_INJECT);
        assert_eq!(events[1].0, core_proto::MSG_SYSTEM_CONTROL);
        assert_eq!(clip_rx.as_deref(), Some("PC-Clipboard-Text"));

        session
            .send_clipboard_text("Android-Reply", false)
            .expect("send clipboard");
        session.disconnect();
        server.join().unwrap();
    }

    #[test]
    fn loopback_tcp_camera_controls_clock_sync_and_device_health() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            sock.set_nodelay(true).expect("nodelay");

            // Handshake
            let (_ch, mut tx, mut rx) = mock_server_handshake(
                &mut sock,
                "00000000-0000-0000-0000-000000000004",
                "TestPC-Stage7",
            );

            // Send CameraControlCmd messages
            let cmds = vec![
                CameraControlCmd::SelectLens {
                    camera_id: "wide".into(),
                },
                CameraControlCmd::SetZoom { ratio: 2.5 },
                CameraControlCmd::SetTorch {
                    enabled: true,
                    strength: Some(80),
                },
                CameraControlCmd::TapToFocus {
                    norm_x: 0.25,
                    norm_y: 0.75,
                    lock_ae_af: true,
                },
                CameraControlCmd::SetFocus {
                    mode: FocusMode::AutoContinuous,
                },
                CameraControlCmd::SetFocus {
                    mode: FocusMode::ManualDiopters(3.25),
                },
                CameraControlCmd::SetExposure {
                    mode: ExposureMode::Auto { ev_comp: -1.5 },
                },
                CameraControlCmd::SetWhiteBalance {
                    mode: WhiteBalanceMode::ManualKelvin(5600),
                },
                CameraControlCmd::SetOrientationMirror {
                    rotation_deg: 90,
                    lock_auto_rotate: true,
                    mirror_x: true,
                    mirror_y: false,
                },
                CameraControlCmd::SetOledBlackout { enabled: true },
                CameraControlCmd::SetStreamFormat {
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    codec: VideoCodec::H264,
                    bitrate_kbps: 8000,
                },
            ];
            for (idx, cmd) in cmds.iter().enumerate() {
                let frame = Frame::from_postcard(
                    ChannelId::Control,
                    FrameFlags::NONE,
                    MSG_CAMERA_CONTROL_CMD,
                    0,
                    (idx + 1) as u32,
                    cmd,
                )
                .unwrap();
                write_enc(&mut sock, &mut tx, &frame);
            }

            // Send ClockSyncPing and expect immediate ClockSyncPong
            let ping = ClockSyncPing {
                seq: 42,
                t1_pc_send_us: 123_456,
            };
            write_enc(
                &mut sock,
                &mut tx,
                &Frame::from_postcard(
                    ChannelId::Telemetry,
                    FrameFlags::NONE,
                    MSG_CLOCK_SYNC_PING,
                    0,
                    1,
                    &ping,
                )
                .unwrap(),
            );
            sock.flush().unwrap();

            let pong_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(pong_frame.header.channel, ChannelId::Telemetry);
            assert_eq!(pong_frame.header.msg_type, MSG_CLOCK_SYNC_PONG);
            let pong: ClockSyncPong = pong_frame.decode_postcard().expect("decode ClockSyncPong");
            assert_eq!(pong.seq, 42);
            assert_eq!(pong.t1_pc_send_us, 123_456);
            assert!(pong.t3_phone_send_us >= pong.t2_phone_recv_us);

            // Read DeviceHealthReport sent by client
            let health_frame = read_enc(&mut sock, &mut rx);
            assert_eq!(health_frame.header.channel, ChannelId::Telemetry);
            assert_eq!(health_frame.header.msg_type, MSG_DEVICE_HEALTH_REPORT);
            let health: DeviceHealthReport = health_frame
                .decode_postcard()
                .expect("decode DeviceHealthReport");
            assert_eq!(health.battery_percent, 87);
            assert_eq!(health.charging_state, 2);
            assert_eq!(health.battery_temp_decideg_c, 345);
            assert_eq!(health.android_thermal_status, 1);
            assert_eq!(health.cpu_usage_pct, 24);
            assert_eq!(health.tx_video_fps_x10, 300);
            assert_eq!(health.tx_bitrate_kbps, 4120);
            assert_eq!(health.encoder_dropped_frames, 3);

            thread::sleep(Duration::from_millis(80));
        });

        let session = CoreSession::new();
        session
            .connect_wifi("127.0.0.1", port, "Stage7Phone")
            .expect("connect");

        let mut cmds = Vec::new();
        for _ in 0..80 {
            while let Some(c) = session.poll_camera_command() {
                cmds.push(c);
            }
            if cmds.len() >= 11 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(
            cmds,
            vec![
                "LENS:wide",
                "ZOOM:2.50",
                "TORCH:1:80",
                "FOCUS_TAP:0.250:0.750:1",
                "FOCUS_AUTO",
                "FOCUS_MANUAL:3.25",
                "EV:-1.50",
                "WB:kelvin:5600",
                "ROT:90:1:1:0",
                "OLED:1",
                "FORMAT:1920:1080:60:8000:1",
            ]
        );
        assert_eq!(session.poll_camera_command(), None);

        session
            .send_device_health(DeviceHealthReport {
                battery_percent: 87,
                charging_state: 2,
                battery_temp_decideg_c: 345,
                android_thermal_status: 1,
                cpu_usage_pct: 24,
                tx_video_fps_x10: 300,
                tx_bitrate_kbps: 4120,
                encoder_dropped_frames: 3,
            })
            .expect("send_device_health");

        session.disconnect();
        server.join().unwrap();
    }

    #[test]
    fn system_audio_ignores_mic_mute_and_recovers_after_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            // Session 1: verify system audio is NOT muted despite remote mic mute.
            let (mut sock1, _) = listener.accept().expect("accept 1");
            let (_ch1, mut tx1, mut rx1) =
                mock_server_handshake(&mut sock1, "host-uuid-1", "Test Host");
            write_enc(
                &mut sock1,
                &mut tx1,
                &Frame::from_postcard(
                    ChannelId::Control,
                    FrameFlags::NONE,
                    MSG_AUDIO_CONTROL_CMD,
                    0,
                    1,
                    &AudioControlCmd::SetMuted { muted: true },
                )
                .unwrap(),
            );
            sock1.flush().unwrap();

            let cfg1 = read_enc(&mut sock1, &mut rx1);
            assert_eq!(cfg1.header.msg_type, MSG_AUDIO_CONFIG);
            let af1 = read_enc(&mut sock1, &mut rx1);
            assert_eq!(af1.header.msg_type, MSG_AUDIO_FRAME);
            let payload1 =
                core_proto::AudioFramePayload::decode(&af1.payload).expect("decode audio 1");
            assert_eq!(
                payload1.audio_flags & AUDIO_FLAG_MUTED,
                0,
                "system audio must not be muted by mic mute"
            );
            drop(sock1);

            // Session 2: reconnect and verify audio config + system audio work again.
            let (mut sock2, _) = listener.accept().expect("accept 2");
            let (_ch2, _tx2, mut rx2) =
                mock_server_handshake(&mut sock2, "host-uuid-2", "Test Host");
            let cfg2 = read_enc(&mut sock2, &mut rx2);
            assert_eq!(cfg2.header.msg_type, MSG_AUDIO_CONFIG);
            let af2 = read_enc(&mut sock2, &mut rx2);
            assert_eq!(af2.header.msg_type, MSG_AUDIO_FRAME);
            let payload2 =
                core_proto::AudioFramePayload::decode(&af2.payload).expect("decode audio 2");
            assert_eq!(payload2.audio_flags & AUDIO_FLAG_MUTED, 0);
        });

        let session = CoreSession::new();
        let gen0 = session.session_generation();
        session
            .connect_wifi("127.0.0.1", port, "SysAudioPhone")
            .expect("connect 1");
        let gen1 = session.session_generation();
        assert!(gen1 > gen0);

        for _ in 0..40 {
            if session.is_remote_muted() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(session.is_remote_muted());

        session
            .send_audio_config(false, 1, 480, 0)
            .expect("cfg 1");
        let pcm = vec![0x12u8; 960];
        session
            .send_system_audio_pcm_s16(&pcm, 10_000)
            .expect("sys audio 1");

        thread::sleep(Duration::from_millis(30));
        session
            .connect_wifi("127.0.0.1", port, "SysAudioPhone")
            .expect("connect 2");
        let gen2 = session.session_generation();
        assert!(gen2 > gen1);

        // Encoder must be reconfigured after reconnect (AudioNotConfigured until resent).
        assert!(matches!(
            session.send_system_audio_pcm_s16(&pcm, 20_000),
            Err(SessionError::AudioNotConfigured)
        ));
        session
            .send_audio_config(false, 1, 480, 0)
            .expect("cfg 2");
        session
            .send_system_audio_pcm_s16(&pcm, 20_000)
            .expect("sys audio 2");

        thread::sleep(Duration::from_millis(50));
        session.disconnect();
        server.join().unwrap();
    }

    #[test]
    fn scrcpy_queue_overflow_preserves_touch_up_and_coalesces_moves() {
        let mut q: VecDeque<(u16, Vec<u8>)> = VecDeque::new();
        let up = core_proto::TouchPointerEvent {
            action: core_proto::TouchAction::Up,
            buttons: 0,
            pressure_q16: 0,
            pointer_id: -1,
            norm_x: 0.5,
            norm_y: 0.5,
            display_id: 0,
        };
        enqueue_scrcpy_event(
            &mut q,
            core_proto::MSG_TOUCH_POINTER,
            up.encode().to_vec(),
            MAX_SCRCPY_EVENT_QUEUE,
        );
        for i in 0..300u32 {
            let key = core_proto::KeyCodeEvent {
                action: core_proto::KeyAction::Down,
                flags: 0,
                repeat: 0,
                android_keycode: 22,
                meta_state: i % 2,
            };
            enqueue_scrcpy_event(
                &mut q,
                core_proto::MSG_KEY_CODE,
                key.encode().to_vec(),
                MAX_SCRCPY_EVENT_QUEUE,
            );
        }
        assert_eq!(q.len(), MAX_SCRCPY_EVENT_QUEUE);
        assert!(
            q.iter().any(|(mt, p)| is_touch_end_event(*mt, p)),
            "TouchAction::Up must survive burst key overflow"
        );

        // Consecutive Move events for the same pointer coalesce to the latest coordinate.
        let mut mq: VecDeque<(u16, Vec<u8>)> = VecDeque::new();
        for step in 0..20 {
            let mv = core_proto::TouchPointerEvent {
                action: core_proto::TouchAction::Move,
                buttons: 1,
                pressure_q16: 65535,
                pointer_id: -1,
                norm_x: 0.1 + step as f32 * 0.01,
                norm_y: 0.5,
                display_id: 0,
            };
            enqueue_scrcpy_event(
                &mut mq,
                core_proto::MSG_TOUCH_POINTER,
                mv.encode().to_vec(),
                8,
            );
        }
        assert_eq!(mq.len(), 1);
    }

    #[test]
    fn clipboard_auto_paste_fifo_preserves_rapid_pastes_across_64k_boundary() {
        let mut q: VecDeque<(u16, Vec<u8>)> = VecDeque::new();
        let make_msg = |seq: u64, fill: char, len: usize| {
            let text: String = std::iter::repeat_n(fill, len).collect();
            ClipboardSet {
                sequence_id: seq,
                origin: ClipboardOrigin::Pc,
                auto_paste: true,
                text,
            }
        };

        for (seq, (len_a, len_b)) in [(65_535usize, 65_536usize), (65_536usize, 65_535usize)]
            .into_iter()
            .enumerate()
        {
            q.clear();
            let a = make_msg(seq as u64 * 2 + 1, 'A', len_a);
            let b = make_msg(seq as u64 * 2 + 2, 'B', len_b);
            enqueue_scrcpy_event(
                &mut q,
                core_proto::MSG_CLIPBOARD_SET,
                a.encode().unwrap().to_vec(),
                MAX_SCRCPY_EVENT_QUEUE,
            );
            enqueue_scrcpy_event(
                &mut q,
                core_proto::MSG_CLIPBOARD_SET,
                b.encode().unwrap().to_vec(),
                MAX_SCRCPY_EVENT_QUEUE,
            );
            assert_eq!(q.len(), 2);
            let (t1, p1) = q.pop_front().unwrap();
            let (t2, p2) = q.pop_front().unwrap();
            assert_eq!(t1, core_proto::MSG_CLIPBOARD_SET);
            assert_eq!(t2, core_proto::MSG_CLIPBOARD_SET);
            let d1 = ClipboardSet::decode(&p1).unwrap();
            let d2 = ClipboardSet::decode(&p2).unwrap();
            assert!(d1.auto_paste && d2.auto_paste);
            assert_eq!(d1.text.len(), len_a);
            assert_eq!(d2.text.len(), len_b);
            assert!(d1.text.bytes().all(|c| c == b'A'));
            assert!(d2.text.bytes().all(|c| c == b'B'));
        }
    }

    #[test]
    fn reconnect_increments_conn_gen_and_isolates_stale_session_teardown() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        let (s1_done_tx, s1_done_rx) = std::sync::mpsc::channel::<()>();
        let (s2_ready_tx, s2_ready_rx) = std::sync::mpsc::channel::<()>();

        let server = thread::spawn(move || {
            let (mut sock1, _) = listener.accept().expect("accept 1");
            let (_ch1, _tx1, _rx1) =
                mock_server_handshake(&mut sock1, "00000000-0000-0000-0000-0000000000a1", "Host1");

            // Wait until session 2 is established before tearing down sock1.
            s2_ready_rx.recv().expect("s2 ready");
            let _ = sock1.shutdown(Shutdown::Both);
            drop(sock1);
            let _ = s1_done_tx.send(());

            let (mut sock2, _) = listener.accept().expect("accept 2");
            let (_ch2, _tx2, mut rx2) =
                mock_server_handshake(&mut sock2, "00000000-0000-0000-0000-0000000000a2", "Host2");
            let cfg_frame = read_enc(&mut sock2, &mut rx2);
            assert_eq!(cfg_frame.header.channel, ChannelId::Video);
            assert_eq!(cfg_frame.header.msg_type, MSG_VIDEO_CONFIG);
        });

        let session = CoreSession::new();
        let gen0 = session.session_generation();
        session
            .connect_wifi("127.0.0.1", port, "ReconnectPhone")
            .expect("connect 1");
        let gen1 = session.session_generation();
        assert!(gen1 > gen0);
        assert!(session.is_connected());

        // Trigger reconnect while server thread is ready to accept conn 2 AFTER we signal.
        let _ = s2_ready_tx.send(());
        s1_done_rx.recv().expect("s1 closed");
        // Small delay so conn 1's RX thread wakes and executes its teardown block.
        thread::sleep(Duration::from_millis(60));

        session
            .connect_wifi("127.0.0.1", port, "ReconnectPhone")
            .expect("connect 2");
        let gen2 = session.session_generation();
        assert!(gen2 > gen1, "conn_gen must advance on reconnect");
        assert!(session.is_connected());

        // Simulate a stale RX teardown attempt matching gen1: must not affect gen2.
        {
            let guard = session.writer.lock().unwrap();
            assert_eq!(guard.as_ref().map(|(cg, _)| *cg), Some(gen2));
            assert_ne!(gen1, gen2);
        }

        // Session 2 must remain fully usable.
        let csd = [0u8, 0, 0, 1, 0x67, 0x42, 0xC0, 0x1E];
        session
            .send_video_config(640, 360, 3000, 0, &csd)
            .expect("session 2 video config");

        thread::sleep(Duration::from_millis(60));
        session.disconnect();
        server.join().unwrap();
    }

    #[test]
    fn interleaved_text_keys_and_clipboard_auto_paste_preserve_strict_fifo() {
        use core_proto::{KeyAction, KeyCodeEvent, TextInjectEvent, MSG_KEY_CODE, MSG_TEXT_INJECT};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        let text_a: String = std::iter::repeat_n('A', 65_535).collect();
        let text_b: String = std::iter::repeat_n('B', 65_536).collect();
        let server_a = text_a.clone();
        let server_b = text_b.clone();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let (_ch, mut tx, _rx) = mock_server_handshake(
                &mut sock,
                "00000000-0000-0000-0000-0000000000f0",
                "TestPC-FIFO",
            );

            let ev1 = TextInjectEvent { text: "pre".into() };
            write_enc(
                &mut sock,
                &mut tx,
                &Frame::new(
                    ChannelId::ScrcpyInput,
                    FrameFlags::NONE,
                    MSG_TEXT_INJECT,
                    0,
                    1,
                    ev1.encode().unwrap(),
                )
                .unwrap(),
            );

            let ev2 = ClipboardSet {
                sequence_id: 1,
                origin: ClipboardOrigin::Pc,
                auto_paste: true,
                text: server_a,
            };
            write_enc(
                &mut sock,
                &mut tx,
                &Frame::new(
                    ChannelId::ClipboardFile,
                    FrameFlags::NONE,
                    MSG_CLIPBOARD_SET,
                    0,
                    2,
                    ev2.encode().unwrap(),
                )
                .unwrap(),
            );

            let ev3 = KeyCodeEvent {
                action: KeyAction::Down,
                flags: 0,
                repeat: 0,
                android_keycode: 66,
                meta_state: 0,
            };
            write_enc(
                &mut sock,
                &mut tx,
                &Frame::new(
                    ChannelId::ScrcpyInput,
                    FrameFlags::NONE,
                    MSG_KEY_CODE,
                    0,
                    3,
                    ev3.encode().to_vec(),
                )
                .unwrap(),
            );

            let ev4 = ClipboardSet {
                sequence_id: 2,
                origin: ClipboardOrigin::Pc,
                auto_paste: true,
                text: server_b,
            };
            write_enc(
                &mut sock,
                &mut tx,
                &Frame::new(
                    ChannelId::ClipboardFile,
                    FrameFlags::NONE,
                    MSG_CLIPBOARD_SET,
                    0,
                    4,
                    ev4.encode().unwrap(),
                )
                .unwrap(),
            );
            sock.flush().unwrap();
            thread::sleep(Duration::from_millis(120));
        });

        let session = CoreSession::new();
        session
            .connect_wifi("127.0.0.1", port, "FifoPhone")
            .expect("connect");

        let mut received = Vec::new();
        for _ in 0..100 {
            while let Some(ev) = session.poll_scrcpy_event() {
                received.push(ev);
            }
            if received.len() >= 4 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(received.len(), 4, "expected all 4 interleaved events");
        assert_eq!(
            session.take_remote_clipboard_text(),
            None,
            "auto_paste clipboard items must stay in unified FIFO queue"
        );

        assert_eq!(received[0].0, MSG_TEXT_INJECT);
        assert_eq!(TextInjectEvent::decode(&received[0].1).unwrap().text, "pre");

        assert_eq!(received[1].0, MSG_CLIPBOARD_SET);
        let c1 = ClipboardSet::decode(&received[1].1).unwrap();
        assert!(c1.auto_paste);
        assert_eq!(c1.text.len(), 65_535);
        assert_eq!(c1.text, text_a);

        assert_eq!(received[2].0, MSG_KEY_CODE);
        let k = KeyCodeEvent::decode(&received[2].1).unwrap();
        assert_eq!(k.android_keycode, 66);

        assert_eq!(received[3].0, MSG_CLIPBOARD_SET);
        let c2 = ClipboardSet::decode(&received[3].1).unwrap();
        assert!(c2.auto_paste);
        assert_eq!(c2.text.len(), 65_536);
        assert_eq!(c2.text, text_b);

        session.disconnect();
        server.join().unwrap();
    }

    #[test]
    fn usb_listener_start_is_idempotent() {
        let session = CoreSession::new();
        session
            .start_usb_listener("UsbIdemPhone")
            .expect("first start_usb_listener");
        let gen1 = session.generation.load(Ordering::Acquire);
        let lgen1 = session.usb_listener_gen.load(Ordering::Acquire);
        assert!(session.usb_listener_active.load(Ordering::Acquire));

        session
            .start_usb_listener("UsbIdemPhone")
            .expect("second start_usb_listener must be idempotent");
        let gen2 = session.generation.load(Ordering::Acquire);
        let lgen2 = session.usb_listener_gen.load(Ordering::Acquire);

        assert_eq!(gen1, gen2, "idempotent call must not reset session generation");
        assert_eq!(lgen1, lgen2, "idempotent call must keep existing listener thread");
        assert!(session.usb_listener_active.load(Ordering::Acquire));

        session.disconnect();
        thread::sleep(Duration::from_millis(80));
        assert!(!session.usb_listener_active.load(Ordering::Acquire));
    }
}
