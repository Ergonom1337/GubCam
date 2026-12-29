//! Async TCP server, USB ADB forward client, live audio DSP/WASAPI dispatch,
//! and built-in H.264 / Audio loopback self-test senders.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use core_audio::{
    compute_pcm_peak_dbfs_x100, AudioCodecKind, AudioDecoder, AudioDspChain, AudioEncoder,
    DspConfig, VuMeterSnapshot, RNNOISE_FRAME_SAMPLES, SAMPLE_RATE_HZ,
};
use core_proto::{
    compute_rtt_and_offset_us, contains_idr_nal, extract_sps_pps, random_nonce16, AudioCodec,
    AudioConfigPayload, AudioControlCmd, AudioFramePayload, AudioProfileSpec, AuthMode,
    CameraCapabilitiesReport, CameraControlCmd, CameraStateSync, ChannelId, ClientAuth,
    ClientHello, ClipboardOrigin, ClipboardSet, ClockSyncPing, ClockSyncPong, ColorSpace,
    DeviceHealthReport, DspConfigPayload, EphemeralKeypair, FileChunkPayload, FileFinishPayload,
    FileStartPayload, FileTransferKind, Frame, FrameFlags, FrameHeader, HandshakeStatus,
    KeyCodeEvent, KeyframeReason, OperatingMode, RxCipher, ScrollEvent, ServerAuthAck, ServerHello,
    SessionRole, SetOperatingModeAck, SetOperatingModeReq, SystemControlEvent, TextInjectEvent,
    TouchPointerEvent, TransportKind, TxCipher, VideoCodec, VideoConfigPayload,
    VideoFeedbackPayload, VideoFramePayload, FILE_CHUNK_SIZE, HEADER_LEN, MSG_AUDIO_CONFIG,
    MSG_AUDIO_CONTROL_CMD, MSG_AUDIO_FRAME, MSG_CAMERA_CAPABILITIES_REPORT, MSG_CAMERA_CONTROL_CMD,
    MSG_CAMERA_STATE_SYNC, MSG_CLIENT_AUTH, MSG_CLIENT_HELLO, MSG_CLIPBOARD_SET,
    MSG_CLOCK_SYNC_PING, MSG_CLOCK_SYNC_PONG, MSG_DEVICE_HEALTH_REPORT, MSG_FILE_CHUNK,
    MSG_FILE_FINISH, MSG_FILE_START, MSG_KEY_CODE, MSG_PING, MSG_PONG, MSG_SCROLL,
    MSG_SERVER_AUTH_ACK, MSG_SERVER_HELLO, MSG_SET_OPERATING_MODE_ACK, MSG_SET_OPERATING_MODE_REQ,
    MSG_SYSTEM_CONTROL, MSG_TEXT_INJECT, MSG_TOUCH_POINTER, MSG_VIDEO_CONFIG, MSG_VIDEO_FEEDBACK,
    MSG_VIDEO_FRAME, PROTOCOL_VERSION, VIDEO_FRAME_FLAG_IDR,
};
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, SpsPpsStrategy,
    UsageType, VuiConfig,
};
use openh264::formats::YUVBuffer;
use openh264::OpenH264API;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use winit::event_loop::EventLoopProxy;

use crate::audio_wasapi::{enumerate_render_endpoints, AudioEndpointInfo, WasapiAudioOutput};
use crate::decoder::{create_best_decoder, DecodedFrame, FramePool};
use crate::recorder::{MediaRecorder, VideoConfigOutcome};

pub const DEFAULT_LISTEN_PORT: u16 = 51740;
pub const DEFAULT_ADB_FORWARD_PORT: u16 = 51741;
pub const DEFAULT_DISCOVERY_PORT: u16 = 51742;
pub const DEFAULT_OPUS_BITRATE_BPS: u32 = 64_000;

/// Kind of elevated Virtual Camera COM operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VCamOpKind {
    Install,
    Uninstall,
}

/// Outcome reported after attempting elevated registration/unregistration of `windows_vcam.dll`.
#[derive(Debug, Clone)]
pub enum VCamInstallOutcome {
    Success,
    Cancelled,
    Failed(String),
}

/// Commands triggered from the native Windows System Tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleWindow,
    ToggleMute,
    ToggleCleanFeed,
    ToggleVCam,
    Quit,
}

/// Events delivered from the tokio networking runtime to the winit UI event loop.
#[derive(Debug)]
pub enum AppEvent {
    NewFrameReady,
    StatusChanged(StreamStatusUpdate),
    OperatingModeChanged(OperatingMode),
    AudioConfigChanged(AudioConfigPayload),
    VideoConfigChanged {
        codec: VideoCodec,
        width: u16,
        height: u16,
        fps_x100: u16,
        sensor_rot_deg: u16,
    },
    /// Throttled (~500ms) heartbeat emitted whenever any valid frame arrives from the phone.
    SessionActivity,
    AudioMeterUpdated,
    AudioEndpointsRefreshed(Vec<AudioEndpointInfo>),
    LoopbackStopped,
    AudioLoopbackStopped,
    ScrcpyLoopbackStopped,
    ClipboardFromRemote(String),
    FileTransferStatus(String),
    TrayCommand(TrayCommand),
    Hotkey(crate::hotkeys::HotkeyAction),
    DeviceHealthUpdated(DeviceHealthReport),
    CameraCapabilitiesReceived(CameraCapabilitiesReport),
    CameraStateSynced(CameraStateSync),
    CapturesDirPicked(PathBuf),
    VCamOpFinished {
        op: VCamOpKind,
        outcome: VCamInstallOutcome,
    },
    #[allow(dead_code)]
    ClockSyncUpdated { rtt_ms: f32, offset_us: i64 },
    RxBitrateUpdated(u32),
    RecordingStatusChanged {
        active: bool,
        duration_secs: u64,
        bytes: u64,
        path: Option<PathBuf>,
        error: Option<String>,
    },
    AccessKit(egui_winit::accesskit_winit::Event),
}

impl From<egui_winit::accesskit_winit::Event> for AppEvent {
    fn from(event: egui_winit::accesskit_winit::Event) -> Self {
        Self::AccessKit(event)
    }
}

/// Connection/telemetry state snapshot sent to the UI.
#[derive(Debug, Clone)]
pub struct StreamStatusUpdate {
    pub state: ConnectionState,
    pub device_name: String,
    pub transport: String,
    pub decoder_backend: String,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Listening,
    Connecting,
    Connected,
    Streaming,
    Disconnected,
    Error,
}

impl ConnectionState {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Listening => "Listening",
            Self::Connecting => "Connecting",
            Self::Connected => "Connected",
            Self::Streaming => "Streaming",
            Self::Disconnected => "Disconnected",
            Self::Error => "Error",
        }
    }
}

/// Lock-free atomic mailbox for live 48 kHz VU-meter snapshots polled by the UI thread.
#[derive(Clone)]
pub struct AtomicVuMeter {
    inner: Arc<AtomicVuMeterInner>,
}

struct AtomicVuMeterInner {
    peak_dbfs_bits: AtomicU32,
    rms_dbfs_bits: AtomicU32,
    vad_prob_bits: AtomicU32,
    gate_open: AtomicBool,
    clipped: AtomicBool,
}

impl Default for AtomicVuMeter {
    fn default() -> Self {
        let initial = VuMeterSnapshot::default();
        Self {
            inner: Arc::new(AtomicVuMeterInner {
                peak_dbfs_bits: AtomicU32::new(initial.peak_dbfs.to_bits()),
                rms_dbfs_bits: AtomicU32::new(initial.rms_dbfs.to_bits()),
                vad_prob_bits: AtomicU32::new(initial.vad_prob.to_bits()),
                gate_open: AtomicBool::new(initial.gate_open),
                clipped: AtomicBool::new(initial.clipped),
            }),
        }
    }
}

impl AtomicVuMeter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn store(&self, snap: VuMeterSnapshot) {
        self.inner
            .peak_dbfs_bits
            .store(snap.peak_dbfs.to_bits(), Ordering::Relaxed);
        self.inner
            .rms_dbfs_bits
            .store(snap.rms_dbfs.to_bits(), Ordering::Relaxed);
        self.inner
            .vad_prob_bits
            .store(snap.vad_prob.to_bits(), Ordering::Relaxed);
        self.inner
            .gate_open
            .store(snap.gate_open, Ordering::Relaxed);
        self.inner.clipped.store(snap.clipped, Ordering::Relaxed);
    }

    pub fn load(&self) -> VuMeterSnapshot {
        VuMeterSnapshot {
            peak_dbfs: f32::from_bits(self.inner.peak_dbfs_bits.load(Ordering::Relaxed)),
            rms_dbfs: f32::from_bits(self.inner.rms_dbfs_bits.load(Ordering::Relaxed)),
            vad_prob: f32::from_bits(self.inner.vad_prob_bits.load(Ordering::Relaxed)),
            gate_open: self.inner.gate_open.load(Ordering::Relaxed),
            clipped: self.inner.clipped.load(Ordering::Relaxed),
        }
    }

    pub fn reset(&self) {
        self.store(VuMeterSnapshot::default());
    }
}

/// Latest-frame-wins mailbox paired with a 3-slot `FramePool` so slow UI/present never builds a
/// backlog of stale frames and steady-state decoding performs zero per-frame buffer allocations.
#[derive(Clone, Default)]
pub struct LatestFrameSlot {
    inner: Arc<Mutex<Option<DecodedFrame>>>,
    pool: FramePool,
}

impl LatestFrameSlot {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(None)),
            pool: FramePool::new(),
        }
    }

    pub fn pool(&self) -> FramePool {
        self.pool.clone()
    }

    pub fn store(&self, frame: DecodedFrame) {
        let displaced = if let Ok(mut guard) = self.inner.lock() {
            guard.replace(frame)
        } else {
            None
        };
        if let Some(old) = displaced {
            self.pool.recycle(old);
        }
    }

    pub fn take(&self) -> Option<DecodedFrame> {
        self.inner.lock().ok().and_then(|mut g| g.take())
    }

    pub fn recycle(&self, frame: DecodedFrame) {
        self.pool.recycle(frame);
    }

    pub fn discard(&self) {
        if let Some(old) = self.take() {
            self.pool.recycle(old);
        }
    }
}

/// Shared audio pipeline configuration synced between UI and the networking/DSP worker.
#[derive(Clone)]
pub struct SharedDspState {
    config: Arc<Mutex<DspConfig>>,
    dirty: Arc<AtomicBool>,
    audio_only: Arc<AtomicBool>,
    screen_mirror: Arc<AtomicBool>,
}

impl SharedDspState {
    pub fn new(initial: DspConfig) -> Self {
        Self {
            config: Arc::new(Mutex::new(initial)),
            dirty: Arc::new(AtomicBool::new(false)),
            audio_only: Arc::new(AtomicBool::new(false)),
            screen_mirror: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn update(&self, cfg: DspConfig) {
        if let Ok(mut guard) = self.config.lock() {
            *guard = cfg;
        }
        self.dirty.store(true, Ordering::Release);
    }

    pub fn set_muted(&self, muted: bool) {
        if let Ok(mut guard) = self.config.lock() {
            guard.muted = muted;
        }
        self.dirty.store(true, Ordering::Release);
    }

    pub fn take_if_dirty(&self) -> Option<DspConfig> {
        if self.dirty.swap(false, Ordering::AcqRel) {
            self.config.lock().ok().map(|g| g.clone())
        } else {
            None
        }
    }

    pub fn current(&self) -> DspConfig {
        self.config
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_audio_only(&self, enabled: bool) {
        self.audio_only.store(enabled, Ordering::Release);
    }

    pub fn is_audio_only(&self) -> bool {
        self.audio_only.load(Ordering::Acquire)
    }

    pub fn set_screen_mirror(&self, enabled: bool) {
        self.screen_mirror.store(enabled, Ordering::Release);
    }

    pub fn is_screen_mirror(&self) -> bool {
        self.screen_mirror.load(Ordering::Acquire)
    }
}

/// Commands sent from the UI thread to the networking runtime.
pub enum NetCommand {
    ConnectUsbAdb {
        mode: OperatingMode,
    },
    ConnectScrcpyAdb {
        wireless_addr: Option<String>,
        max_size: u16,
        fps: u16,
        audio: bool,
        use_hevc: bool,
    },
    RequestKeyframe,
    DisconnectActive,
    SetOperatingMode {
        mode: OperatingMode,
        use_opus: bool,
    },
    SetAudioCodec {
        use_opus: bool,
    },
    UpdateDspConfig(DspConfig),
    SendMute(bool),
    SelectAudioEndpoint(Option<String>),
    SetSelfMonitor(bool),
    SetScreenAudioToSpeakers(bool),
    RefreshAudioEndpoints,
    SendScrcpyTouch(TouchPointerEvent),
    SendScrcpyScroll(ScrollEvent),
    SendScrcpyKey(KeyCodeEvent),
    SendScrcpyText(TextInjectEvent),
    SendScrcpySystem(SystemControlEvent),
    SendClipboard(ClipboardSet),
    SendDroppedFiles(Vec<PathBuf>),
    SendCameraControl(CameraControlCmd),
    StartRecording {
        dir: PathBuf,
        stem: String,
        width: u16,
        height: u16,
        fps: u16,
        expected_codec: Option<VideoCodec>,
    },
    StopRecording,
    Shutdown(std::sync::mpsc::SyncSender<()>),
}

enum SessionControlMsg {
    RequestKeyframe,
    SetOperatingMode { mode: OperatingMode, use_opus: bool },
    AudioControl(AudioControlCmd),
    CameraControl(CameraControlCmd),
    StartRecording {
        dir: PathBuf,
        stem: String,
        width: u16,
        height: u16,
        fps: u16,
        expected_codec: Option<VideoCodec>,
    },
    StopRecording,
    ScrcpyTouch(TouchPointerEvent),
    ScrcpyScroll(ScrollEvent),
    ScrcpyKey(KeyCodeEvent),
    ScrcpyText(TextInjectEvent),
    ScrcpySystem(SystemControlEvent),
    Clipboard(ClipboardSet),
    SendFile(PathBuf),
}

fn to_dsp_payload(cfg: &DspConfig) -> DspConfigPayload {
    DspConfigPayload {
        rnnoise_enabled: cfg.rnnoise_enabled,
        noise_gate_enabled: cfg.noise_gate_enabled,
        vad_threshold: cfg.vad_threshold,
        gain_db: cfg.gain_db,
        limiter_enabled: cfg.limiter_enabled,
        aec_enabled: cfg.aec_enabled,
    }
}

fn make_audio_profile(use_opus: bool) -> AudioProfileSpec {
    AudioProfileSpec {
        codec: if use_opus {
            AudioCodec::Opus
        } else {
            AudioCodec::PcmS16Le
        },
        channels: 1,
        sample_rate_hz: SAMPLE_RATE_HZ,
        frame_samples: RNNOISE_FRAME_SAMPLES as u16,
        bitrate_bps: if use_opus {
            DEFAULT_OPUS_BITRATE_BPS
        } else {
            0
        },
    }
}

fn codec_kind_from_proto(codec: AudioCodec, bitrate_bps: u32) -> AudioCodecKind {
    match codec {
        AudioCodec::PcmS16Le => AudioCodecKind::PcmS16Le,
        AudioCodec::Opus => AudioCodecKind::Opus {
            bitrate_bps: bitrate_bps.max(16_000),
        },
    }
}

/// Async read of a single `core-proto` v1 frame.
async fn read_frame_async(stream: &mut OwnedReadHalf) -> Result<Frame, String> {
    let mut header_bytes = [0u8; HEADER_LEN];
    stream
        .read_exact(&mut header_bytes)
        .await
        .map_err(|e| format!("header read error: {e}"))?;
    let header = FrameHeader::decode_from(&header_bytes)
        .map_err(|e| format!("invalid frame header: {e}"))?;
    let mut payload = vec![0u8; header.payload_len as usize];
    if !payload.is_empty() {
        stream
            .read_exact(&mut payload)
            .await
            .map_err(|e| format!("payload read error: {e}"))?;
    }
    Ok(Frame {
        header,
        payload: Bytes::from(payload),
    })
}

/// Async write of a single `core-proto` v1 frame.
async fn write_frame_async(stream: &mut OwnedWriteHalf, frame: &Frame) -> Result<(), String> {
    let hdr = frame.header.encode();
    stream
        .write_all(&hdr)
        .await
        .map_err(|e| format!("header write error: {e}"))?;
    if !frame.payload.is_empty() {
        stream
            .write_all(&frame.payload)
            .await
            .map_err(|e| format!("payload write error: {e}"))?;
    }
    stream
        .flush()
        .await
        .map_err(|e| format!("socket flush error: {e}"))?;
    Ok(())
}

/// Async read of a single `core-proto` v1 frame, optionally decrypting via `rx_cipher`.
async fn read_frame_enc_async(
    stream: &mut OwnedReadHalf,
    rx_cipher: &mut Option<RxCipher>,
) -> Result<Frame, String> {
    let raw = read_frame_async(stream).await?;
    if let Some(rx) = rx_cipher.as_mut() {
        rx.decrypt_frame(raw)
            .map_err(|e| format!("frame decrypt error: {e}"))
    } else {
        Ok(raw)
    }
}

/// Async write of a single `core-proto` v1 frame, optionally encrypting via `tx_cipher`.
async fn write_frame_enc_async(
    stream: &mut OwnedWriteHalf,
    frame: &Frame,
    tx_cipher: &mut Option<TxCipher>,
) -> Result<(), String> {
    if let Some(tx) = tx_cipher.as_mut() {
        let enc = tx
            .encrypt_frame(frame)
            .map_err(|e| format!("frame encrypt error: {e}"))?;
        write_frame_async(stream, &enc).await
    } else {
        write_frame_async(stream, frame).await
    }
}

/// Sends a `VideoFeedbackPayload::RequestKeyframe` message on Channel 2.
async fn send_keyframe_request(
    writer: &mut OwnedWriteHalf,
    tx_cipher: &mut Option<TxCipher>,
    seq: &mut u32,
    reason: KeyframeReason,
) -> Result<(), String> {
    let fb = VideoFeedbackPayload::RequestKeyframe { reason };
    let frame = Frame::from_postcard(
        ChannelId::Video,
        FrameFlags::NONE,
        MSG_VIDEO_FEEDBACK,
        0,
        *seq,
        &fb,
    )
    .map_err(|e| format!("encode VideoFeedback error: {e}"))?;
    *seq = seq.wrapping_add(1);
    write_frame_enc_async(writer, &frame, tx_cipher).await
}

async fn send_control_postcard<T: serde::Serialize>(
    writer: &mut OwnedWriteHalf,
    tx_cipher: &mut Option<TxCipher>,
    seq: &mut u32,
    msg_type: u16,
    flags: FrameFlags,
    msg: &T,
) -> Result<(), String> {
    let frame = Frame::from_postcard(ChannelId::Control, flags, msg_type, 0, *seq, msg)
        .map_err(|e| format!("encode control 0x{msg_type:04X} error: {e}"))?;
    *seq = seq.wrapping_add(1);
    write_frame_enc_async(writer, &frame, tx_cipher).await
}

fn push_status(proxy: &EventLoopProxy<AppEvent>, update: StreamStatusUpdate) {
    let _ = proxy.send_event(AppEvent::StatusChanged(update));
}

struct HandshakedSession {
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    peer: SocketAddr,
    client_hello: ClientHello,
    client_auth: ClientAuth,
    tx_cipher: Option<TxCipher>,
    rx_cipher: Option<RxCipher>,
    encrypted: bool,
}

/// Completes the server-side `core-proto` v1 handshake without disturbing any active session.
async fn perform_server_handshake(
    stream: TcpStream,
    peer: SocketAddr,
) -> Result<HandshakedSession, String> {
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.into_split();

    // 1. Read ClientHello
    let hello_frame = read_frame_async(&mut reader).await?;
    if hello_frame.header.channel != ChannelId::Handshake
        || hello_frame.header.msg_type != MSG_CLIENT_HELLO
    {
        return Err(format!(
            "Expected ClientHello, got {:?} 0x{:04X}",
            hello_frame.header.channel, hello_frame.header.msg_type
        ));
    }
    let client_hello: ClientHello = hello_frame
        .decode_postcard()
        .map_err(|e| format!("ClientHello decode failed: {e}"))?;

    tracing::info!(
        device = %client_hello.device_name,
        transport = ?client_hello.transport_kind,
        %peer,
        "Received ClientHello"
    );

    // 2. Reply ServerHello (negotiate X25519 + ChaCha20-Poly1305 AEAD on Wi-Fi TCP)
    let use_aead = client_hello.transport_kind == TransportKind::WifiTcp;
    let (server_hello, mut tx_cipher, mut rx_cipher) = if use_aead {
        if client_hello.client_eph_x25519_pk.iter().all(|&b| b == 0) {
            return Err("Wi-Fi client sent empty X25519 public key".to_string());
        }
        let kp = EphemeralKeypair::generate().map_err(|e| format!("X25519 keygen failed: {e}"))?;
        let nonce_s = random_nonce16().map_err(|e| format!("nonce gen failed: {e}"))?;
        let (tx, rx) = kp
            .derive_session_cipher(
                &client_hello.client_eph_x25519_pk,
                &client_hello.nonce_c,
                &nonce_s,
                SessionRole::Server,
            )
            .map_err(|e| format!("AEAD key derivation failed: {e}"))?
            .split();
        let sh = ServerHello {
            host_uuid: "00000000-0000-4000-8000-67756263616d".to_string(),
            host_name: "GubCam Windows Host".to_string(),
            auth_mode: AuthMode::QrToken,
            host_eph_x25519_pk: kp.public_bytes(),
            nonce_s,
        };
        (sh, Some(tx), Some(rx))
    } else {
        let sh = ServerHello {
            host_uuid: "00000000-0000-4000-8000-67756263616d".to_string(),
            host_name: "GubCam Windows Host".to_string(),
            auth_mode: AuthMode::UsbTrusted,
            host_eph_x25519_pk: [0u8; 32],
            nonce_s: [0x5A; 16],
        };
        (sh, None, None)
    };
    let mut hs_seq = 1u32;
    let sh_frame = Frame::from_postcard(
        ChannelId::Handshake,
        FrameFlags::NONE,
        MSG_SERVER_HELLO,
        0,
        hs_seq,
        &server_hello,
    )
    .map_err(|e| format!("ServerHello encode failed: {e}"))?;
    hs_seq = hs_seq.wrapping_add(1);
    write_frame_async(&mut writer, &sh_frame).await?;

    // 3. Read ClientAuth (encrypted when AEAD is active)
    let auth_frame = read_frame_enc_async(&mut reader, &mut rx_cipher).await?;
    if auth_frame.header.channel != ChannelId::Handshake
        || auth_frame.header.msg_type != MSG_CLIENT_AUTH
    {
        return Err(format!(
            "Expected ClientAuth, got {:?} 0x{:04X}",
            auth_frame.header.channel, auth_frame.header.msg_type
        ));
    }
    let client_auth: ClientAuth = auth_frame
        .decode_postcard()
        .map_err(|e| format!("ClientAuth decode failed: {e}"))?;

    // 4. Reply ServerAuthAck (encrypted when AEAD is active)
    let ack = ServerAuthAck {
        status: HandshakeStatus::Ok,
        issued_long_term_pair_token: None,
        max_bitrate_kbps: 12_000,
    };
    let ack_frame = Frame::from_postcard(
        ChannelId::Handshake,
        FrameFlags::NONE,
        MSG_SERVER_AUTH_ACK,
        0,
        hs_seq,
        &ack,
    )
    .map_err(|e| format!("ServerAuthAck encode failed: {e}"))?;
    write_frame_enc_async(&mut writer, &ack_frame, &mut tx_cipher).await?;

    Ok(HandshakedSession {
        reader,
        writer,
        peer,
        client_hello,
        client_auth,
        tx_cipher,
        rx_cipher,
        encrypted: use_aead,
    })
}

/// Runs the server-side `core-proto` v1 handshake and media receive loop.
#[allow(clippy::too_many_arguments)]
async fn handle_client_session(
    stream: TcpStream,
    peer: SocketAddr,
    transport_label: &str,
    frame_slot: LatestFrameSlot,
    audio_out: Arc<WasapiAudioOutput>,
    audio_meter: AtomicVuMeter,
    dsp_state: SharedDspState,
    proxy: EventLoopProxy<AppEvent>,
    ctrl_rx: mpsc::Receiver<SessionControlMsg>,
    disconnect_flag: Arc<AtomicBool>,
) -> Result<(), String> {
    let hs = tokio::time::timeout(Duration::from_secs(5), perform_server_handshake(stream, peer))
        .await
        .map_err(|_| "Handshake timed out".to_string())??;
    run_handshaked_session(
        hs,
        transport_label,
        frame_slot,
        audio_out,
        audio_meter,
        dsp_state,
        proxy,
        ctrl_rx,
        disconnect_flag,
    )
    .await
}

/// Runs the media receive/TX loops on an already handshaked session.
///
/// Uses a dedicated TX task and a dedicated RX loop so `read_frame_async` is NEVER
/// cancelled mid-frame by `tokio::select!`, eliminating random disconnects and zoom-drag kills.
/// H.264 decoding runs on a dedicated worker thread fed via a bounded `sync_channel(4)`.
#[allow(clippy::too_many_arguments)]
async fn run_handshaked_session(
    hs: HandshakedSession,
    transport_label: &str,
    frame_slot: LatestFrameSlot,
    audio_out: Arc<WasapiAudioOutput>,
    audio_meter: AtomicVuMeter,
    dsp_state: SharedDspState,
    proxy: EventLoopProxy<AppEvent>,
    mut ctrl_rx: mpsc::Receiver<SessionControlMsg>,
    disconnect_flag: Arc<AtomicBool>,
) -> Result<(), String> {
    let HandshakedSession {
        mut reader,
        mut writer,
        peer,
        client_hello,
        client_auth,
        mut tx_cipher,
        mut rx_cipher,
        encrypted,
    } = hs;

    tracing::info!(
        device = %client_hello.device_name,
        %peer,
        encrypted,
        "Handshake completed"
    );

    let backend_name = "OpenH264 (CPU)".to_string();
    let device_name = if client_hello.device_name.trim().is_empty() {
        format!("Device {peer}")
    } else {
        client_hello.device_name.clone()
    };

    push_status(
        &proxy,
        StreamStatusUpdate {
            state: ConnectionState::Connected,
            device_name: device_name.clone(),
            transport: transport_label.to_string(),
            decoder_backend: backend_name.clone(),
            detail: format!("Handshake OK ({peer})"),
        },
    );

    // Note: `android-core` hardcodes `initial_mode = 0` and sends the real operating mode
    // via `MSG_SET_OPERATING_MODE_REQ` right after handshake, so only emit AudioOnly/ScreenMirror here.
    let initial_op_mode = match client_auth.initial_mode {
        x if x == OperatingMode::AudioOnly as u8 => Some(OperatingMode::AudioOnly),
        x if x == OperatingMode::ScreenMirror as u8 => Some(OperatingMode::ScreenMirror),
        _ => None,
    };
    if let Some(im) = initial_op_mode {
        let is_scr = im == OperatingMode::ScreenMirror;
        dsp_state.set_audio_only(im == OperatingMode::AudioOnly);
        dsp_state.set_screen_mirror(is_scr);
        audio_out.set_screen_mirror_active(is_scr);
        let _ = proxy.send_event(AppEvent::OperatingModeChanged(im));
    }

    let session_start = Instant::now();
    let active_recorder: Arc<Mutex<Option<MediaRecorder>>> = Arc::new(Mutex::new(None));
    let active_rec_meta: Arc<Mutex<Option<(PathBuf, String)>>> = Arc::new(Mutex::new(None));
    let cached_csd: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let cached_video_codec: Arc<Mutex<VideoCodec>> = Arc::new(Mutex::new(VideoCodec::H264));
    let last_audio_codec: Arc<Mutex<Option<AudioCodec>>> = Arc::new(Mutex::new(None));

    // Shared internal channel allowing the RX loop and decode thread to emit TX messages
    // without touching `writer` directly or cancelling `read_frame_async`.
    enum TxReply {
        RawFrame(Frame),
        RequestKeyframe(KeyframeReason),
        Shutdown,
    }
    let (tx_reply_tx, mut tx_reply_rx) = mpsc::channel::<TxReply>(64);

    // Spawn dedicated video decode worker thread (keeps Tokio I/O workers completely non-blocking).
    enum DecodeJob {
        Config {
            codec: VideoCodec,
            width: u16,
            height: u16,
            csd: Vec<u8>,
        },
        Frame {
            au: Bytes,
            pts_us: u64,
            is_idr: bool,
        },
    }
    let (decode_tx, decode_rx) = std::sync::mpsc::sync_channel::<DecodeJob>(4);
    let dec_slot = frame_slot.clone();
    let dec_proxy = proxy.clone();
    let dec_dev = device_name.clone();
    let dec_transport = transport_label.to_string();
    let dec_reply_tx = tx_reply_tx.clone();
    let dec_dsp_state = dsp_state.clone();
    let decode_thread = std::thread::Builder::new()
        .name("gubcam-video-dec".to_string())
        .spawn(move || {
            let mut local_codec = VideoCodec::H264;
            let mut decoder = create_best_decoder(local_codec, 640, 360);
            decoder.set_frame_pool(dec_slot.pool());
            let mut local_w: u16 = 0;
            let mut local_h: u16 = 0;
            let mut local_csd: Vec<u8> = Vec::new();
            let mut last_config_at = Instant::now() - Duration::from_secs(10);
            let mut first_video_reported = false;
            let mut waiting_for_idr = false;
            let mut consecutive_errors: u32 = 0;
            while let Ok(job) = decode_rx.recv() {
                match job {
                    DecodeJob::Config { codec, width, height, csd } => {
                        // Dedup identical twin configs arriving within 250 ms, but ALWAYS reset
                        // the decoder after mode switches or stream restarts (fixes 0 FPS stale MF decoder!).
                        if codec == local_codec
                            && width == local_w
                            && height == local_h
                            && csd == local_csd
                            && last_config_at.elapsed() < Duration::from_millis(250)
                        {
                            continue;
                        }
                        last_config_at = Instant::now();
                        local_codec = codec;
                        local_w = width;
                        local_h = height;
                        decoder = create_best_decoder(codec, width, height);
                        decoder.set_frame_pool(dec_slot.pool());
                        local_csd = csd;
                        if !local_csd.is_empty() {
                            decoder.set_csd(&local_csd);
                        }
                        first_video_reported = false;
                        waiting_for_idr = false;
                        consecutive_errors = 0;
                    }
                    DecodeJob::Frame { au, pts_us, is_idr } => {
                        if dec_dsp_state.is_audio_only() {
                            continue;
                        }
                        if waiting_for_idr && !is_idr {
                            continue;
                        }
                        if is_idr {
                            waiting_for_idr = false;
                        }
                        match decoder.decode(&au, pts_us, is_idr) {
                            Ok(Some(decoded)) => {
                                if !first_video_reported {
                                    first_video_reported = true;
                                    push_status(
                                        &dec_proxy,
                                        StreamStatusUpdate {
                                            state: ConnectionState::Streaming,
                                            device_name: dec_dev.clone(),
                                            transport: dec_transport.clone(),
                                            decoder_backend: decoded.backend.to_string(),
                                            detail: format!("{}x{} live", decoded.width, decoded.height),
                                        },
                                    );
                                }
                                dec_slot.store(decoded);
                                consecutive_errors = 0;
                                let _ = dec_proxy.send_event(AppEvent::NewFrameReady);
                            }
                            Ok(None) => {}
                            Err(err) => {
                                consecutive_errors = consecutive_errors.saturating_add(1);
                                tracing::warn!(error = %err, consecutive_errors, "Decoder error; requesting keyframe");
                                if consecutive_errors >= 3
                                    && local_codec == VideoCodec::H264
                                    && decoder.backend_name() != "OpenH264 (CPU)"
                                {
                                    tracing::warn!("Falling back from Media Foundation to OpenH264 (CPU) for H.264");
                                    if let Ok(sw) = crate::decoder::OpenH264Decoder::new() {
                                        decoder = Box::new(sw);
                                        decoder.set_frame_pool(dec_slot.pool());
                                        first_video_reported = false;
                                        consecutive_errors = 0;
                                    }
                                }
                                waiting_for_idr = true;
                                if !local_csd.is_empty() {
                                    decoder.set_csd(&local_csd);
                                }
                                let _ = dec_reply_tx.try_send(TxReply::RequestKeyframe(
                                    KeyframeReason::DecoderReset,
                                ));
                            }
                        }
                    }
                }
            }
        })
        .ok();

    // Dedicated TX task owning `OwnedWriteHalf` exclusively.
    let tx_disc = disconnect_flag.clone();
    let tx_proxy = proxy.clone();
    let tx_recorder = active_recorder.clone();
    let tx_rec_meta = active_rec_meta.clone();
    let tx_csd = cached_csd.clone();
    let tx_video_codec = cached_video_codec.clone();
    let tx_audio_codec = last_audio_codec.clone();
    let tx_dsp_state = dsp_state.clone();
    let tx_task = tokio::spawn(async move {
        let mut video_fb_seq = 1u32;
        let mut ctrl_seq = 1u32;
        let mut telemetry_seq = 1u32;
        let mut mode_req_id = 1u32;
        let mut clock_sync_tick = tokio::time::interval(Duration::from_secs(2));
        clock_sync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            if tx_disc.load(Ordering::Relaxed) {
                break;
            }

            tokio::select! {
                biased;
                _ = clock_sync_tick.tick() => {
                    let ping = ClockSyncPing {
                        seq: telemetry_seq,
                        t1_pc_send_us: session_start.elapsed().as_micros() as u64,
                    };
                    if let Ok(f) = Frame::from_postcard(
                        ChannelId::Telemetry,
                        FrameFlags::NONE,
                        MSG_CLOCK_SYNC_PING,
                        0,
                        telemetry_seq,
                        &ping,
                    ) {
                        telemetry_seq = telemetry_seq.wrapping_add(1);
                        if write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await.is_err() {
                            break;
                        }
                    }
                    if let Ok(guard) = tx_recorder.lock() {
                        if let Some(rec) = guard.as_ref() {
                            let _ = tx_proxy.send_event(AppEvent::RecordingStatusChanged {
                                active: true,
                                duration_secs: rec.duration_secs(),
                                bytes: rec.bytes_written(),
                                path: Some(rec.path().to_path_buf()),
                                error: None,
                            });
                        }
                    }
                }
                maybe_reply = tx_reply_rx.recv() => {
                    match maybe_reply {
                        Some(TxReply::Shutdown) | None => break,
                        Some(TxReply::RequestKeyframe(reason)) => {
                            if send_keyframe_request(&mut writer, &mut tx_cipher, &mut video_fb_seq, reason).await.is_err() {
                                break;
                            }
                        }
                        Some(TxReply::RawFrame(mut f)) => {
                            if f.header.channel == ChannelId::Telemetry {
                                f.header.seq = telemetry_seq;
                                telemetry_seq = telemetry_seq.wrapping_add(1);
                            } else if f.header.channel == ChannelId::Control {
                                f.header.seq = ctrl_seq;
                                ctrl_seq = ctrl_seq.wrapping_add(1);
                            }
                            if write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                maybe_ctrl = ctrl_rx.recv() => {
                    let Some(ctrl) = maybe_ctrl else {
                        break;
                    };
                    let send_res: Result<(), String> = match ctrl {
                        SessionControlMsg::RequestKeyframe => {
                            send_keyframe_request(&mut writer, &mut tx_cipher, &mut video_fb_seq, KeyframeReason::NewConsumer).await
                        }
                        SessionControlMsg::CameraControl(cmd) => {
                            send_control_postcard(
                                &mut writer,
                                &mut tx_cipher,
                                &mut ctrl_seq,
                                MSG_CAMERA_CONTROL_CMD,
                                FrameFlags::NONE,
                                &cmd,
                            )
                            .await
                        }
                        SessionControlMsg::StartRecording {
                            dir,
                            stem,
                            width,
                            height,
                            fps,
                            expected_codec,
                        } => {
                            let video_codec = tx_video_codec.lock().map(|g| *g).unwrap_or(VideoCodec::H264);
                            let audio_codec = tx_audio_codec.lock().ok().and_then(|g| *g);
                            if let Ok(mut guard) = tx_recorder.lock() {
                                if let Some(prev) = guard.take() {
                                    let _ = prev.finish();
                                }
                                match MediaRecorder::start_unique(
                                    &dir,
                                    &stem,
                                    width,
                                    height,
                                    fps,
                                    video_codec,
                                    expected_codec,
                                    audio_codec,
                                ) {
                                    Ok(mut rec) => {
                                        if rec.codec_confirmed() {
                                            if let Ok(csd_g) = tx_csd.lock() {
                                                if !csd_g.is_empty() {
                                                    rec.prime_csd_annexb(&csd_g);
                                                }
                                            }
                                        }
                                        let rec_path = rec.path().to_path_buf();
                                        if let Ok(mut mg) = tx_rec_meta.lock() {
                                            *mg = Some((dir, stem));
                                        }
                                        *guard = Some(rec);
                                        let _ = tx_proxy.send_event(AppEvent::RecordingStatusChanged {
                                            active: true,
                                            duration_secs: 0,
                                            bytes: 0,
                                            path: Some(rec_path),
                                            error: None,
                                        });
                                    }
                                    Err(err) => {
                                        tracing::warn!(error = %err, "Failed to start recording");
                                        if let Ok(mut mg) = tx_rec_meta.lock() {
                                            *mg = None;
                                        }
                                        let _ = tx_proxy.send_event(AppEvent::RecordingStatusChanged {
                                            active: false,
                                            duration_secs: 0,
                                            bytes: 0,
                                            path: None,
                                            error: Some(err),
                                        });
                                    }
                                }
                            }
                            send_keyframe_request(
                                &mut writer,
                                &mut tx_cipher,
                                &mut video_fb_seq,
                                KeyframeReason::NewConsumer,
                            )
                            .await
                        }
                        SessionControlMsg::StopRecording => {
                            if let Ok(mut mg) = tx_rec_meta.lock() {
                                *mg = None;
                            }
                            let prev = tx_recorder.lock().ok().and_then(|mut g| g.take());
                            if let Some(rec) = prev {
                                match rec.finish() {
                                    Ok(summary) => {
                                        let _ = tx_proxy.send_event(AppEvent::RecordingStatusChanged {
                                            active: false,
                                            duration_secs: summary.duration_secs,
                                            bytes: summary.bytes,
                                            path: Some(summary.path),
                                            error: None,
                                        });
                                    }
                                    Err(err) => {
                                        tracing::warn!(error = %err, "Failed to finish recording");
                                        let _ = tx_proxy.send_event(AppEvent::RecordingStatusChanged {
                                            active: false,
                                            duration_secs: 0,
                                            bytes: 0,
                                            path: None,
                                            error: Some(err),
                                        });
                                    }
                                }
                            }
                            Ok(())
                        }
                        SessionControlMsg::SetOperatingMode { mode, use_opus } => {
                            tx_dsp_state.set_audio_only(mode == OperatingMode::AudioOnly);
                            let req = SetOperatingModeReq {
                                request_id: mode_req_id,
                                target_mode: mode,
                                audio_enabled: true,
                                video_profile: None,
                                audio_profile: make_audio_profile(use_opus),
                            };
                            mode_req_id = mode_req_id.wrapping_add(1);
                            send_control_postcard(
                                &mut writer,
                                &mut tx_cipher,
                                &mut ctrl_seq,
                                MSG_SET_OPERATING_MODE_REQ,
                                FrameFlags::NONE.with(FrameFlags::ACK_REQ),
                                &req,
                            )
                            .await
                        }
                        SessionControlMsg::AudioControl(cmd) => {
                            send_control_postcard(
                                &mut writer,
                                &mut tx_cipher,
                                &mut ctrl_seq,
                                MSG_AUDIO_CONTROL_CMD,
                                FrameFlags::NONE,
                                &cmd,
                            )
                            .await
                        }
                        SessionControlMsg::ScrcpyTouch(ev) => {
                            if let Ok(f) = Frame::new(
                                ChannelId::ScrcpyInput,
                                FrameFlags::NONE,
                                MSG_TOUCH_POINTER,
                                0,
                                ctrl_seq,
                                ev.encode(),
                            ) {
                                ctrl_seq = ctrl_seq.wrapping_add(1);
                                write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await
                            } else {
                                Ok(())
                            }
                        }
                        SessionControlMsg::ScrcpyScroll(ev) => {
                            if let Ok(f) = Frame::new(
                                ChannelId::ScrcpyInput,
                                FrameFlags::NONE,
                                MSG_SCROLL,
                                0,
                                ctrl_seq,
                                ev.encode(),
                            ) {
                                ctrl_seq = ctrl_seq.wrapping_add(1);
                                write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await
                            } else {
                                Ok(())
                            }
                        }
                        SessionControlMsg::ScrcpyKey(ev) => {
                            if let Ok(f) = Frame::new(
                                ChannelId::ScrcpyInput,
                                FrameFlags::NONE,
                                MSG_KEY_CODE,
                                0,
                                ctrl_seq,
                                ev.encode(),
                            ) {
                                ctrl_seq = ctrl_seq.wrapping_add(1);
                                write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await
                            } else {
                                Ok(())
                            }
                        }
                        SessionControlMsg::ScrcpyText(ev) => {
                            if let Ok(payload) = ev.encode() {
                                if let Ok(f) = Frame::new(
                                    ChannelId::ScrcpyInput,
                                    FrameFlags::NONE,
                                    MSG_TEXT_INJECT,
                                    0,
                                    ctrl_seq,
                                    payload,
                                ) {
                                    ctrl_seq = ctrl_seq.wrapping_add(1);
                                    write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await
                                } else {
                                    Ok(())
                                }
                            } else {
                                Ok(())
                            }
                        }
                        SessionControlMsg::ScrcpySystem(ev) => {
                            if let Ok(f) = Frame::new(
                                ChannelId::ScrcpyInput,
                                FrameFlags::NONE,
                                MSG_SYSTEM_CONTROL,
                                0,
                                ctrl_seq,
                                ev.encode(),
                            ) {
                                ctrl_seq = ctrl_seq.wrapping_add(1);
                                write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await
                            } else {
                                Ok(())
                            }
                        }
                        SessionControlMsg::Clipboard(clip) => {
                            if let Ok(payload) = clip.encode() {
                                if let Ok(f) = Frame::new(
                                    ChannelId::ClipboardFile,
                                    FrameFlags::NONE,
                                    MSG_CLIPBOARD_SET,
                                    0,
                                    ctrl_seq,
                                    payload,
                                ) {
                                    ctrl_seq = ctrl_seq.wrapping_add(1);
                                    write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await
                                } else {
                                    Ok(())
                                }
                            } else {
                                Ok(())
                            }
                        }
                        SessionControlMsg::SendFile(path) => {
                            let filename = path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("file.bin")
                                .to_string();
                            let is_apk = path
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case("apk"));
                            let kind = if is_apk {
                                FileTransferKind::ApkInstall
                            } else {
                                FileTransferKind::Download
                            };
                            let open_path = path.clone();
                            let open_res = tokio::task::spawn_blocking(move || {
                                let file = std::fs::File::open(&open_path)?;
                                let meta = file.metadata()?;
                                Ok::<_, std::io::Error>((file, meta.len()))
                            })
                            .await
                            .map_err(|e| std::io::Error::other(e.to_string()))
                            .and_then(|r| r);
                            match open_res {
                                Ok((file, total_size)) => {
                                    let transfer_id = ctrl_seq;
                                    ctrl_seq = ctrl_seq.wrapping_add(1);
                                    let start = FileStartPayload {
                                        transfer_id,
                                        kind,
                                        total_size,
                                        sha256: [0u8; 32],
                                        filename: filename.clone(),
                                    };
                                    let mut ok = false;
                                    if let Ok(payload) = start.encode() {
                                        if let Ok(f) = Frame::new(
                                            ChannelId::ClipboardFile,
                                            FrameFlags::NONE,
                                            MSG_FILE_START,
                                            0,
                                            ctrl_seq,
                                            payload,
                                        ) {
                                            ctrl_seq = ctrl_seq.wrapping_add(1);
                                            ok = write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await.is_ok();
                                        }
                                    }
                                    let mut offset = 0u64;
                                    if ok {
                                        let mut file_opt = Some(file);
                                        let mut buf_opt = Some(vec![0u8; FILE_CHUNK_SIZE]);
                                        loop {
                                            let Some(mut f_handle) = file_opt.take() else {
                                                ok = false;
                                                break;
                                            };
                                            let Some(mut chunk_buf) = buf_opt.take() else {
                                                ok = false;
                                                break;
                                            };
                                            let read_step = tokio::task::spawn_blocking(move || {
                                                use std::io::Read;
                                                let res = f_handle.read(&mut chunk_buf);
                                                (f_handle, chunk_buf, res)
                                            })
                                            .await;
                                            let (f_handle, chunk_buf, res) = match read_step {
                                                Ok(v) => v,
                                                Err(_) => {
                                                    ok = false;
                                                    break;
                                                }
                                            };
                                            match res {
                                                Ok(0) => break,
                                                Ok(n) => {
                                                    let cp = FileChunkPayload {
                                                        transfer_id,
                                                        offset,
                                                        data: Bytes::copy_from_slice(&chunk_buf[..n]),
                                                    };
                                                    if let Ok(f) = Frame::new(
                                                        ChannelId::ClipboardFile,
                                                        FrameFlags::NONE,
                                                        MSG_FILE_CHUNK,
                                                        0,
                                                        ctrl_seq,
                                                        cp.encode(),
                                                    ) {
                                                        ctrl_seq = ctrl_seq.wrapping_add(1);
                                                        if write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await.is_err() {
                                                            ok = false;
                                                            break;
                                                        }
                                                    } else {
                                                        ok = false;
                                                        break;
                                                    }
                                                    offset = offset.saturating_add(n as u64);
                                                    file_opt = Some(f_handle);
                                                    buf_opt = Some(chunk_buf);
                                                }
                                                Err(_) => {
                                                    ok = false;
                                                    break;
                                                }
                                            }
                                        }
                                        if offset != total_size {
                                            ok = false;
                                        }
                                    }
                                    let fin = FileFinishPayload { transfer_id, ok };
                                    if let Ok(f) = Frame::new(
                                        ChannelId::ClipboardFile,
                                        FrameFlags::NONE,
                                        MSG_FILE_FINISH,
                                        0,
                                        ctrl_seq,
                                        fin.encode(),
                                    ) {
                                        ctrl_seq = ctrl_seq.wrapping_add(1);
                                        let _ = write_frame_enc_async(&mut writer, &f, &mut tx_cipher).await;
                                    }
                                    let status = if ok {
                                        format!("Sent via Wi-Fi: {filename} ({offset} B)")
                                    } else {
                                        format!("Failed to send: {filename}")
                                    };
                                    let _ = tx_proxy.send_event(AppEvent::FileTransferStatus(status));
                                }
                                Err(err) => {
                                    let _ = tx_proxy.send_event(AppEvent::FileTransferStatus(
                                        format!("Read error ({filename}): {err}"),
                                    ));
                                }
                            }
                            Ok(())
                        }
                    };
                    if send_res.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = writer.shutdown().await;
    });

    // Dedicated uninterrupted RX loop: `read_frame_async` is NEVER cancelled mid-frame!
    let mut audio_dsp = AudioDspChain::new(dsp_state.current());
    let mut audio_decoder: Option<AudioDecoder> = None;
    let mut audio_decode_buf: Vec<f32> = Vec::with_capacity(RNNOISE_FRAME_SAMPLES * 2);
    let mut audio_dsp_buf: Vec<f32> = Vec::with_capacity(RNNOISE_FRAME_SAMPLES * 2);
    let mut last_meter_notify = Instant::now() - Duration::from_secs(1);
    let mut first_audio_reported = false;
    let mut rx_err: Option<String> = None;
    let mut rx_video_bytes: u64 = 0;
    let mut rx_bitrate_window_start = Instant::now();
    let mut last_activity_notify = Instant::now() - Duration::from_secs(1);

    loop {
        if disconnect_flag.load(Ordering::Relaxed) {
            tracing::info!(device = %device_name, "Disconnect requested for active session");
            break;
        }
        let frame = match tokio::time::timeout(
            Duration::from_secs(10),
            read_frame_enc_async(&mut reader, &mut rx_cipher),
        )
        .await
        {
            Ok(Ok(f)) => {
                if last_activity_notify.elapsed() >= Duration::from_millis(500) {
                    last_activity_notify = Instant::now();
                    let _ = proxy.send_event(AppEvent::SessionActivity);
                }
                f
            }
            Ok(Err(err)) => {
                if !disconnect_flag.load(Ordering::Relaxed) {
                    rx_err = Some(err);
                }
                break;
            }
            Err(_) => {
                if !disconnect_flag.load(Ordering::Relaxed) {
                    rx_err = Some("connection timed out (no data for 10s)".to_string());
                }
                break;
            }
        };
        match (frame.header.channel, frame.header.msg_type) {
            (ChannelId::Handshake, MSG_PING) => {
                if let Ok(pong) = Frame::new(
                    ChannelId::Handshake,
                    FrameFlags::NONE,
                    MSG_PONG,
                    frame.header.device_slot,
                    frame.header.seq,
                    frame.payload,
                ) {
                    let _ = tx_reply_tx.try_send(TxReply::RawFrame(pong));
                }
            }
            (ChannelId::Control, MSG_SET_OPERATING_MODE_REQ) => {
                match frame.decode_postcard::<SetOperatingModeReq>() {
                    Ok(req) => {
                        let is_audio_only = req.target_mode == OperatingMode::AudioOnly;
                        let is_scr = req.target_mode == OperatingMode::ScreenMirror;
                        dsp_state.set_audio_only(is_audio_only);
                        dsp_state.set_screen_mirror(is_scr);
                        audio_out.set_screen_mirror_active(is_scr);
                        let _ = proxy.send_event(AppEvent::OperatingModeChanged(req.target_mode));
                        let ack = SetOperatingModeAck {
                            request_id: req.request_id,
                            active_mode: req.target_mode,
                            ok: true,
                            error: None,
                        };
                        if let Ok(ack_frame) = Frame::from_postcard(
                            ChannelId::Control,
                            FrameFlags::NONE,
                            MSG_SET_OPERATING_MODE_ACK,
                            0,
                            0,
                            &ack,
                        ) {
                            let _ = tx_reply_tx.try_send(TxReply::RawFrame(ack_frame));
                        }
                        tracing::info!(mode = ?req.target_mode, "Switched operating mode via control req");
                    }
                    Err(err) => tracing::warn!(error = %err, "Failed to decode SetOperatingModeReq"),
                }
            }
            (ChannelId::Control, MSG_SET_OPERATING_MODE_ACK) => {
                match frame.decode_postcard::<SetOperatingModeAck>() {
                    Ok(ack) => {
                        if ack.ok {
                            let is_scr = ack.active_mode == OperatingMode::ScreenMirror;
                            dsp_state.set_audio_only(ack.active_mode == OperatingMode::AudioOnly);
                            dsp_state.set_screen_mirror(is_scr);
                            audio_out.set_screen_mirror_active(is_scr);
                            let _ = proxy.send_event(AppEvent::OperatingModeChanged(ack.active_mode));
                        } else {
                            tracing::warn!(error = ?ack.error, "Peer rejected operating mode switch");
                        }
                    }
                    Err(err) => tracing::warn!(error = %err, "Failed to decode SetOperatingModeAck"),
                }
            }
            (ChannelId::Control, MSG_CAMERA_CAPABILITIES_REPORT) => {
                match frame.decode_postcard::<CameraCapabilitiesReport>() {
                    Ok(caps) => {
                        tracing::info!(lenses = caps.lenses.len(), "Received CameraCapabilitiesReport");
                        let _ = proxy.send_event(AppEvent::CameraCapabilitiesReceived(caps));
                    }
                    Err(err) => tracing::warn!(error = %err, "Failed to decode CameraCapabilitiesReport"),
                }
            }
            (ChannelId::Control, MSG_CAMERA_STATE_SYNC) => {
                match frame.decode_postcard::<CameraStateSync>() {
                    Ok(sync) => {
                        let _ = proxy.send_event(AppEvent::CameraStateSynced(sync));
                    }
                    Err(err) => tracing::warn!(error = %err, "Failed to decode CameraStateSync"),
                }
            }
            (ChannelId::Control, MSG_AUDIO_CONTROL_CMD) => {
                match frame.decode_postcard::<AudioControlCmd>() {
                    Ok(cmd) => match cmd {
                        AudioControlCmd::SetMuted { muted } => {
                            dsp_state.set_muted(muted);
                            audio_dsp.set_config(dsp_state.current());
                        }
                        AudioControlCmd::UpdateDspConfig { config } => {
                            let mut cur = dsp_state.current();
                            cur.rnnoise_enabled = config.rnnoise_enabled;
                            cur.noise_gate_enabled = config.noise_gate_enabled;
                            cur.vad_threshold = config.vad_threshold;
                            cur.gain_db = config.gain_db;
                            cur.limiter_enabled = config.limiter_enabled;
                            cur.aec_enabled = config.aec_enabled;
                            dsp_state.update(cur.clone());
                            audio_dsp.set_config(cur);
                        }
                        AudioControlCmd::SetAudioOnlyMode { enabled } => {
                            dsp_state.set_audio_only(enabled);
                            dsp_state.set_screen_mirror(false);
                            audio_out.set_screen_mirror_active(false);
                            let target = if enabled {
                                OperatingMode::AudioOnly
                            } else {
                                OperatingMode::CameraAudio
                            };
                            let _ = proxy.send_event(AppEvent::OperatingModeChanged(target));
                        }
                        AudioControlCmd::SelectAndroidMicSource { source } => {
                            tracing::debug!(?source, "Peer reported Android mic source selection");
                        }
                        AudioControlCmd::SetCodec { codec } => {
                            tracing::debug!(?codec, "Peer reported audio codec switch");
                        }
                    },
                    Err(err) => tracing::warn!(error = %err, "Failed to decode AudioControlCmd"),
                }
            }
            (ChannelId::Audio, MSG_AUDIO_CONFIG) => {
                match AudioConfigPayload::decode(&frame.payload) {
                    Ok(cfg) => {
                        tracing::info!(
                            codec = ?cfg.codec,
                            channels = cfg.channels,
                            frame_samples = cfg.frame_samples,
                            sample_rate_hz = cfg.sample_rate_hz,
                            opus_bitrate_bps = cfg.opus_bitrate_bps,
                            "Received AudioConfig"
                        );
                        let kind = codec_kind_from_proto(cfg.codec, cfg.opus_bitrate_bps);
                        match AudioDecoder::new(kind, cfg.channels, cfg.frame_samples as usize) {
                            Ok(dec) => {
                                audio_decoder = Some(dec);
                                if let Ok(mut g) = last_audio_codec.lock() {
                                    *g = Some(cfg.codec);
                                }
                                if let Ok(mut rec_g) = active_recorder.lock() {
                                    if let Some(rec) = rec_g.as_mut() {
                                        rec.set_audio_codec_if_unwritten(Some(cfg.codec));
                                    }
                                }
                                audio_out.clear_buffers();
                                let _ = proxy.send_event(AppEvent::AudioConfigChanged(cfg));
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "Failed to initialize AudioDecoder");
                            }
                        }
                    }
                    Err(err) => tracing::warn!(error = %err, "AudioConfig decode failed"),
                }
            }
            (ChannelId::Audio, MSG_AUDIO_FRAME) => {
                match AudioFramePayload::decode(&frame.payload) {
                    Ok(af) => {
                        if let Ok(mut rec_g) = active_recorder.lock() {
                            if let Some(rec) = rec_g.as_mut() {
                                rec.push_audio(&af.audio_data, af.pts_us);
                            }
                        }
                        if let Some(updated_cfg) = dsp_state.take_if_dirty() {
                            audio_dsp.set_config(updated_cfg);
                        }
                        if audio_decoder.is_none() {
                            if let Ok(dec) = AudioDecoder::new(
                                AudioCodecKind::PcmS16Le,
                                1,
                                RNNOISE_FRAME_SAMPLES,
                            ) {
                                audio_decoder = Some(dec);
                            }
                        }
                        if let Some(dec) = &mut audio_decoder {
                            let decoded_res = if af.audio_data.is_empty() && af.is_discontinuity() {
                                dec.decode_plc_to_f32_unit(&mut audio_decode_buf)
                            } else {
                                dec.decode_to_f32_unit(&af.audio_data, &mut audio_decode_buf)
                            };
                            match decoded_res {
                                Ok(n) if n > 0 => {
                                    if dsp_state.is_screen_mirror() {
                                        // Screen Mirror internal system audio: bypass voice RNNoise / Noise Gate
                                        // and PC mic mute so muting the microphone never silences phone audio.
                                        if af.is_muted() {
                                            audio_meter.reset();
                                        } else {
                                            audio_out.push_screen_audio_mono_unit(
                                                &audio_decode_buf[..n],
                                            );
                                        }
                                    } else if af.is_muted() {
                                        audio_dsp_buf.clear();
                                        audio_dsp_buf.resize(n, 0.0);
                                        audio_meter.reset();
                                        audio_out.push_mono_unit(&audio_dsp_buf);
                                    } else {
                                        let meter = audio_dsp.process_mono_unit_into(
                                            &audio_decode_buf[..n],
                                            &mut audio_dsp_buf,
                                        );
                                        audio_meter.store(meter);
                                        audio_out.push_mono_unit(&audio_dsp_buf);
                                    }

                                    if !first_audio_reported {
                                        first_audio_reported = true;
                                        let mode_detail = if dsp_state.is_audio_only() {
                                            "Audio Only 48 kHz live"
                                        } else {
                                            "Audio 48 kHz live"
                                        };
                                        push_status(
                                            &proxy,
                                            StreamStatusUpdate {
                                                state: ConnectionState::Streaming,
                                                device_name: device_name.clone(),
                                                transport: transport_label.to_string(),
                                                decoder_backend: backend_name.clone(),
                                                detail: mode_detail.to_string(),
                                            },
                                        );
                                    }
                                    if last_meter_notify.elapsed() >= Duration::from_millis(33) {
                                        last_meter_notify = Instant::now();
                                        let _ = proxy.send_event(AppEvent::AudioMeterUpdated);
                                    }
                                }
                                Ok(_) => {}
                                Err(err) => {
                                    tracing::debug!(error = %err, "Audio decode error");
                                }
                            }
                        }
                    }
                    Err(err) => tracing::warn!(error = %err, "AudioFrame decode failed"),
                }
            }
            (ChannelId::Video, MSG_VIDEO_CONFIG) => {
                let cfg = VideoConfigPayload::decode(&frame.payload)
                    .map_err(|e| format!("VideoConfig decode failed: {e}"))?;
                tracing::info!(
                    codec = ?cfg.codec,
                    width = cfg.width,
                    height = cfg.height,
                    fps = cfg.fps_x100 as f32 / 100.0,
                    sensor_rot_deg = cfg.sensor_rot_deg,
                    csd_len = cfg.csd_bytes.len(),
                    "Received VideoConfig"
                );
                let _ = proxy.send_event(AppEvent::VideoConfigChanged {
                    codec: cfg.codec,
                    width: cfg.width,
                    height: cfg.height,
                    fps_x100: cfg.fps_x100,
                    sensor_rot_deg: cfg.sensor_rot_deg,
                });
                let csd_vec = cfg.csd_bytes.to_vec();
                if let Ok(mut cg) = cached_video_codec.lock() {
                    *cg = cfg.codec;
                }
                if let Ok(mut g) = cached_csd.lock() {
                    *g = csd_vec.clone();
                }
                if let Ok(mut rec_g) = active_recorder.lock() {
                    let mut split_needed = false;
                    if let Some(rec) = rec_g.as_mut() {
                        let fps_u16 = (cfg.fps_x100 / 100).max(1);
                        match rec.on_video_config(cfg.codec, cfg.width, cfg.height, fps_u16, &csd_vec) {
                            VideoConfigOutcome::Accepted => {}
                            VideoConfigOutcome::IgnoredWaitingExpected => {
                                tracing::debug!(
                                    got_codec = ?cfg.codec,
                                    "Recorder waiting for expected codec config"
                                );
                            }
                            VideoConfigOutcome::CodecChangedNeedsSplit => {
                                split_needed = true;
                            }
                        }
                    }
                    if split_needed {
                        if let Some(prev) = rec_g.take() {
                            match prev.finish() {
                                Ok(summary) => {
                                    let _ = proxy.send_event(AppEvent::RecordingStatusChanged {
                                        active: false,
                                        duration_secs: summary.duration_secs,
                                        bytes: summary.bytes,
                                        path: Some(summary.path),
                                        error: None,
                                    });
                                }
                                Err(err) => {
                                    let _ = proxy.send_event(AppEvent::RecordingStatusChanged {
                                        active: false,
                                        duration_secs: 0,
                                        bytes: 0,
                                        path: None,
                                        error: Some(err),
                                    });
                                }
                            }
                        }
                        if let Some((dir, stem)) =
                            active_rec_meta.lock().ok().and_then(|g| g.clone())
                        {
                            let split_stem = format!("{stem}_part");
                            let audio_codec = last_audio_codec.lock().ok().and_then(|g| *g);
                            let fps_u16 = (cfg.fps_x100 / 100).max(1);
                            match MediaRecorder::start_unique(
                                &dir,
                                &split_stem,
                                cfg.width,
                                cfg.height,
                                fps_u16,
                                cfg.codec,
                                Some(cfg.codec),
                                audio_codec,
                            ) {
                                Ok(mut next_rec) => {
                                    next_rec.prime_csd_annexb(&csd_vec);
                                    let rec_path = next_rec.path().to_path_buf();
                                    *rec_g = Some(next_rec);
                                    let _ = proxy.send_event(AppEvent::RecordingStatusChanged {
                                        active: true,
                                        duration_secs: 0,
                                        bytes: 0,
                                        path: Some(rec_path),
                                        error: None,
                                    });
                                }
                                Err(err) => {
                                    tracing::warn!(error = %err, "Failed to split MKV recording on codec change");
                                    let _ = proxy.send_event(AppEvent::RecordingStatusChanged {
                                        active: false,
                                        duration_secs: 0,
                                        bytes: 0,
                                        path: None,
                                        error: Some(err),
                                    });
                                }
                            }
                        }
                    }
                }
                let _ = decode_tx.send(DecodeJob::Config {
                    codec: cfg.codec,
                    width: cfg.width,
                    height: cfg.height,
                    csd: csd_vec,
                });
            }
            (ChannelId::Video, MSG_VIDEO_FRAME) => {
                let vf = VideoFramePayload::decode(&frame.payload)
                    .map_err(|e| format!("VideoFrame decode failed: {e}"))?;
                rx_video_bytes = rx_video_bytes.saturating_add(vf.annexb_au_bytes.len() as u64);
                let elapsed = rx_bitrate_window_start.elapsed();
                if elapsed >= Duration::from_millis(500) {
                    let kbps = ((rx_video_bytes as f64 * 8.0) / elapsed.as_secs_f64() / 1000.0)
                        .round() as u32;
                    let _ = proxy.send_event(AppEvent::RxBitrateUpdated(kbps));
                    rx_video_bytes = 0;
                    rx_bitrate_window_start = Instant::now();
                }
                let is_idr = vf.is_idr() || frame.header.flags.is_keyframe();
                if let Ok(mut rec_g) = active_recorder.lock() {
                    if let Some(rec) = rec_g.as_mut() {
                        rec.push_video_annexb(&vf.annexb_au_bytes, is_idr, vf.pts_us);
                    }
                }
                if !dsp_state.is_audio_only() {
                    match decode_tx.try_send(DecodeJob::Frame {
                        au: vf.annexb_au_bytes,
                        pts_us: vf.pts_us,
                        is_idr,
                    }) {
                        Ok(()) => {}
                        Err(std::sync::mpsc::TrySendError::Full(_)) => {
                            let _ = tx_reply_tx.try_send(TxReply::RequestKeyframe(
                                KeyframeReason::LossDetected,
                            ));
                        }
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {}
                    }
                }
            }
            (ChannelId::Telemetry, MSG_CLOCK_SYNC_PONG) => {
                if let Ok(pong) = frame.decode_postcard::<ClockSyncPong>() {
                    let t4 = session_start.elapsed().as_micros() as u64;
                    let (rtt_us, offset_us) = compute_rtt_and_offset_us(
                        pong.t1_pc_send_us,
                        pong.t2_phone_recv_us,
                        pong.t3_phone_send_us,
                        t4,
                    );
                    let _ = proxy.send_event(AppEvent::ClockSyncUpdated {
                        rtt_ms: (rtt_us.max(0) as f32) / 1000.0,
                        offset_us,
                    });
                }
            }
            (ChannelId::Telemetry, MSG_DEVICE_HEALTH_REPORT) => {
                if let Ok(report) = frame.decode_postcard::<DeviceHealthReport>() {
                    let _ = proxy.send_event(AppEvent::DeviceHealthUpdated(report));
                }
            }
            (ChannelId::ClipboardFile, MSG_CLIPBOARD_SET) => {
                if let Ok(clip) = ClipboardSet::decode(&frame.payload) {
                    if clip.origin == ClipboardOrigin::Android {
                        let _ = proxy.send_event(AppEvent::ClipboardFromRemote(clip.text));
                    }
                }
            }
            _ => {
                tracing::trace!(
                    channel = ?frame.header.channel,
                    msg_type = frame.header.msg_type,
                    len = frame.payload.len(),
                    "Ignoring unhandled frame"
                );
            }
        }
    }

    let _ = tx_reply_tx.try_send(TxReply::Shutdown);
    drop(decode_tx);
    let _ = tx_task.await;
    if let Some(handle) = decode_thread {
        let _ = handle.join();
    }

    let finished_rec = active_recorder.lock().ok().and_then(|mut g| g.take());
    if let Ok(mut mg) = active_rec_meta.lock() {
        *mg = None;
    }
    if let Some(rec) = finished_rec {
        match rec.finish() {
            Ok(summary) => {
                let _ = proxy.send_event(AppEvent::RecordingStatusChanged {
                    active: false,
                    duration_secs: summary.duration_secs,
                    bytes: summary.bytes,
                    path: Some(summary.path),
                    error: None,
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to finalize recording on disconnect");
                let _ = proxy.send_event(AppEvent::RecordingStatusChanged {
                    active: false,
                    duration_secs: 0,
                    bytes: 0,
                    path: None,
                    error: Some(err),
                });
            }
        }
    }
    audio_meter.reset();
    audio_out.clear_buffers();
    match rx_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Spawns the background tokio networking runtime owning the TCP server on `0.0.0.0:51740`,
/// audio DSP/WASAPI forwarding, and UI command dispatch.
pub fn spawn_network_runtime(
    listen_port: u16,
    frame_slot: LatestFrameSlot,
    audio_out: Arc<WasapiAudioOutput>,
    audio_meter: AtomicVuMeter,
    dsp_state: SharedDspState,
    proxy: EventLoopProxy<AppEvent>,
) -> mpsc::Sender<NetCommand> {
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<NetCommand>(32);

    std::thread::Builder::new()
        .name("gubcam-net-rt".to_string())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("Failed to create tokio runtime");

            rt.block_on(async move {
                let bind_addr = SocketAddr::from(([0, 0, 0, 0], listen_port));
                let listener = match TcpListener::bind(bind_addr).await {
                    Ok(l) => {
                        tracing::info!(%bind_addr, "GubCam TCP server listening");
                        push_status(
                            &proxy,
                            StreamStatusUpdate {
                                state: ConnectionState::Listening,
                                device_name: "None".to_string(),
                                transport: format!("TCP :{listen_port}"),
                                decoder_backend: "OpenH264 (CPU)".to_string(),
                                detail: format!("Listening on {bind_addr}"),
                            },
                        );
                        Some(l)
                    }
                    Err(err) => {
                        tracing::error!(%bind_addr, error = %err, "Failed to bind TCP listener");
                        push_status(
                            &proxy,
                            StreamStatusUpdate {
                                state: ConnectionState::Error,
                                device_name: "None".to_string(),
                                transport: format!("TCP :{listen_port}"),
                                decoder_backend: "OpenH264 (CPU)".to_string(),
                                detail: format!("Bind failed: {err}"),
                            },
                        );
                        None
                    }
                };

                let mut active_ctrl_tx: Option<mpsc::Sender<SessionControlMsg>> = None;
                let mut active_disconnect = Arc::new(AtomicBool::new(false));
                let mut active_session_handle: Option<tokio::task::JoinHandle<()>> = None;
                let mut active_adb_serial: Option<String> = None;
                let scrcpy_active = Arc::new(AtomicBool::new(false));
                let mut usb_connect_satisfied: Option<Arc<AtomicBool>> = None;
                let (hs_tx, mut hs_rx) = mpsc::channel::<HandshakedSession>(8);

                // Spawn UDP LAN auto-discovery responder/beacon on port 51742.
                tokio::spawn(run_lan_discovery_beacon(listen_port));

                // Spawn background USB `adb reverse` watcher so tapping Start on the phone
                // connects over USB immediately without clicking Connect on PC first.
                let usb_watcher = tokio::spawn(run_usb_reverse_watcher(listen_port));

                loop {
                    tokio::select! {
                        Some(cmd) = cmd_rx.recv() => {
                            match cmd {
                                NetCommand::RequestKeyframe => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::RequestKeyframe);
                                    }
                                }
                                NetCommand::DisconnectActive => {
                                    let prev_tx = active_ctrl_tx.take();
                                    let prev_disc = active_disconnect.clone();
                                    active_disconnect = Arc::new(AtomicBool::new(false));
                                    active_adb_serial = None;
                                    scrcpy_active.store(false, Ordering::Release);
                                    audio_meter.reset();
                                    audio_out.clear_buffers();
                                    let _ = proxy.send_event(AppEvent::RxBitrateUpdated(0));
                                    if let Some(tx) = prev_tx {
                                        let _ = tx.try_send(SessionControlMsg::ScrcpySystem(
                                            SystemControlEvent::RemoteDisconnect,
                                        ));
                                        tokio::spawn(async move {
                                            tokio::time::sleep(Duration::from_millis(260)).await;
                                            prev_disc.store(true, Ordering::Relaxed);
                                        });
                                    } else {
                                        prev_disc.store(true, Ordering::Relaxed);
                                    }
                                }
                                NetCommand::SendScrcpyTouch(ev) => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::ScrcpyTouch(ev));
                                    }
                                }
                                NetCommand::SendScrcpyScroll(ev) => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::ScrcpyScroll(ev));
                                    }
                                }
                                NetCommand::SendScrcpyKey(ev) => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::ScrcpyKey(ev));
                                    }
                                }
                                NetCommand::SendScrcpyText(ev) => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::ScrcpyText(ev));
                                    }
                                }
                                NetCommand::SendScrcpySystem(ev) => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::ScrcpySystem(ev));
                                    }
                                }
                                NetCommand::SendClipboard(clip) => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::Clipboard(clip));
                                    }
                                }
                                NetCommand::SendCameraControl(ctrl_cmd) => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::CameraControl(ctrl_cmd));
                                    }
                                }
                                NetCommand::StartRecording {
                                    dir,
                                    stem,
                                    width,
                                    height,
                                    fps,
                                    expected_codec,
                                } => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::StartRecording {
                                            dir,
                                            stem,
                                            width,
                                            height,
                                            fps,
                                            expected_codec,
                                        });
                                    } else {
                                        let _ = proxy.send_event(AppEvent::RecordingStatusChanged {
                                            active: false,
                                            duration_secs: 0,
                                            bytes: 0,
                                            path: None,
                                            error: Some("No active device for recording".to_string()),
                                        });
                                    }
                                }
                                NetCommand::StopRecording => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::StopRecording);
                                    } else {
                                        let _ = proxy.send_event(AppEvent::RecordingStatusChanged {
                                            active: false,
                                            duration_secs: 0,
                                            bytes: 0,
                                            path: None,
                                            error: None,
                                        });
                                    }
                                }
                                NetCommand::Shutdown(done_tx) => {
                                    ADB_SHUTTING_DOWN.store(true, Ordering::Release);
                                    usb_watcher.abort();
                                    if let Some(tx) = active_ctrl_tx.take() {
                                        let _ = tx.try_send(SessionControlMsg::StopRecording);
                                        let _ = tx.try_send(SessionControlMsg::ScrcpySystem(
                                            SystemControlEvent::RemoteDisconnect,
                                        ));
                                    }
                                    active_disconnect.store(true, Ordering::Release);
                                    if let Some(handle) = active_session_handle.take() {
                                        let _ = tokio::time::timeout(
                                            Duration::from_secs(2),
                                            handle,
                                        )
                                        .await;
                                    }
                                    let _ = done_tx.send(());
                                    break;
                                }
                                NetCommand::SendDroppedFiles(paths) => {
                                    if let Some(serial) = active_adb_serial.clone() {
                                        for path in paths {
                                            let pxy = proxy.clone();
                                            let ser = serial.clone();
                                            tokio::spawn(async move {
                                                let msg = match crate::scrcpy_host::push_or_install_via_adb(ser, path).await {
                                                    Ok(ok) => ok,
                                                    Err(err) => err,
                                                };
                                                let _ = pxy.send_event(AppEvent::FileTransferStatus(msg));
                                            });
                                        }
                                    } else if let Some(tx) = &active_ctrl_tx {
                                        for path in paths {
                                            let _ = tx.try_send(SessionControlMsg::SendFile(path));
                                        }
                                    } else {
                                        let _ = proxy.send_event(AppEvent::FileTransferStatus(
                                            "No active device for file transfer".to_string(),
                                        ));
                                    }
                                }
                                NetCommand::ConnectScrcpyAdb {
                                    wireless_addr,
                                    max_size,
                                    fps,
                                    audio,
                                    use_hevc,
                                } => {
                                    push_status(
                                        &proxy,
                                        StreamStatusUpdate {
                                            state: ConnectionState::Connecting,
                                            device_name: "scrcpy (ADB)".to_string(),
                                            transport: "ADB app_process".to_string(),
                                            decoder_backend: "OpenH264 (CPU)".to_string(),
                                            detail: "Pushing gubcam-agent.jar & launching app_process...".to_string(),
                                        },
                                    );
                                    dsp_state.set_audio_only(false);
                                    dsp_state.set_screen_mirror(true);
                                    audio_out.set_screen_mirror_active(true);
                                    let _ = proxy.send_event(AppEvent::OperatingModeChanged(OperatingMode::ScreenMirror));

                                    if let Some(prev_tx) = active_ctrl_tx.take() {
                                        let _ = prev_tx.try_send(SessionControlMsg::ScrcpySystem(
                                            SystemControlEvent::RemoteDisconnect,
                                        ));
                                    }
                                    let prev_disc = active_disconnect.clone();
                                    // Abort old socket immediately so upgrade stays smoothly on "Connecting screen…"
                                    prev_disc.store(true, Ordering::Relaxed);
                                    let disc = Arc::new(AtomicBool::new(false));
                                    active_disconnect = disc.clone();
                                    let (ctrl_tx, ctrl_rx) = mpsc::channel::<SessionControlMsg>(64);
                                    active_ctrl_tx = Some(ctrl_tx);

                                    let slot = frame_slot.clone();
                                    let out = audio_out.clone();
                                    let meter = audio_meter.clone();
                                    let dsp = dsp_state.clone();
                                    let pxy = proxy.clone();
                                    match crate::scrcpy_host::connect_scrcpy_adb(wireless_addr, max_size, fps, audio, use_hevc).await {
                                        Ok((stream, serial, adb_guard)) => {
                                            active_adb_serial = Some(serial.clone());
                                            scrcpy_active.store(true, Ordering::Release);
                                            let scrcpy_flag = scrcpy_active.clone();
                                            let disc_check = disc.clone();
                                            active_session_handle = Some(tokio::spawn(async move {
                                                let _guard = adb_guard;
                                                let peer = stream.peer_addr().unwrap_or_else(|_| {
                                                    SocketAddr::from(([127, 0, 0, 1], crate::scrcpy_host::DEFAULT_SCRCPY_FORWARD_PORT))
                                                });
                                                let label = format!("ADB scrcpy ({serial})");
                                                let res = handle_client_session(
                                                    stream,
                                                    peer,
                                                    &label,
                                                    slot,
                                                    out,
                                                    meter,
                                                    dsp,
                                                    pxy.clone(),
                                                    ctrl_rx,
                                                    disc,
                                                )
                                                .await;
                                                scrcpy_flag.store(false, Ordering::Release);
                                                if !disc_check.load(Ordering::Relaxed) {
                                                    push_status(
                                                        &pxy,
                                                        StreamStatusUpdate {
                                                            state: ConnectionState::Listening,
                                                            device_name: "None".to_string(),
                                                            transport: format!("TCP :{listen_port}"),
                                                            decoder_backend: "OpenH264 (CPU)".to_string(),
                                                            detail: match res {
                                                                Ok(()) => "scrcpy closed".to_string(),
                                                                Err(err) => format!("scrcpy closed: {err}"),
                                                            },
                                                        },
                                                    );
                                                }
                                            }));
                                        }
                                        Err(err) => {
                                            active_adb_serial = None;
                                            scrcpy_active.store(false, Ordering::Release);
                                            tracing::warn!(error = %err, "ADB scrcpy launch failed");
                                            push_status(
                                                &pxy,
                                                StreamStatusUpdate {
                                                    state: ConnectionState::Error,
                                                    device_name: "None".to_string(),
                                                    transport: "ADB scrcpy".to_string(),
                                                    decoder_backend: "OpenH264 (CPU)".to_string(),
                                                    detail: err,
                                                },
                                            );
                                        }
                                    }
                                }
                                NetCommand::SetOperatingMode { mode, use_opus } => {
                                    let is_scr = mode == OperatingMode::ScreenMirror;
                                    dsp_state.set_audio_only(mode == OperatingMode::AudioOnly);
                                    dsp_state.set_screen_mirror(is_scr);
                                    audio_out.set_screen_mirror_active(is_scr);
                                    let _ = proxy.send_event(AppEvent::OperatingModeChanged(mode));
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::SetOperatingMode {
                                            mode,
                                            use_opus,
                                        });
                                    }
                                }
                                NetCommand::SetAudioCodec { use_opus } => {
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::AudioControl(
                                            AudioControlCmd::SetCodec {
                                                codec: if use_opus {
                                                    AudioCodec::Opus
                                                } else {
                                                    AudioCodec::PcmS16Le
                                                },
                                            },
                                        ));
                                    }
                                }
                                NetCommand::UpdateDspConfig(cfg) => {
                                    dsp_state.update(cfg.clone());
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::AudioControl(
                                            AudioControlCmd::UpdateDspConfig {
                                                config: to_dsp_payload(&cfg),
                                            },
                                        ));
                                    }
                                }
                                NetCommand::SendMute(muted) => {
                                    dsp_state.set_muted(muted);
                                    if muted {
                                        audio_meter.reset();
                                    }
                                    if let Some(tx) = &active_ctrl_tx {
                                        let _ = tx.try_send(SessionControlMsg::AudioControl(
                                            AudioControlCmd::SetMuted { muted },
                                        ));
                                    }
                                }
                                NetCommand::SelectAudioEndpoint(endpoint_id) => {
                                    audio_out.set_endpoint(endpoint_id);
                                }
                                NetCommand::SetSelfMonitor(enabled) => {
                                    audio_out.set_self_monitor(enabled);
                                }
                                NetCommand::SetScreenAudioToSpeakers(enabled) => {
                                    audio_out.set_screen_audio_to_speakers(enabled);
                                }
                                NetCommand::RefreshAudioEndpoints => {
                                    let out = audio_out.clone();
                                    let pxy = proxy.clone();
                                    tokio::task::spawn_blocking(move || {
                                        let endpoints = enumerate_render_endpoints();
                                        out.request_refresh();
                                        let _ = pxy.send_event(AppEvent::AudioEndpointsRefreshed(endpoints));
                                    });
                                }
                                NetCommand::ConnectUsbAdb { mode } => {
                                    let is_scr = mode == OperatingMode::ScreenMirror;
                                    dsp_state.set_audio_only(mode == OperatingMode::AudioOnly);
                                    dsp_state.set_screen_mirror(is_scr);
                                    audio_out.set_screen_mirror_active(is_scr);
                                    push_status(
                                        &proxy,
                                        StreamStatusUpdate {
                                            state: ConnectionState::Connecting,
                                            device_name: "USB ADB".to_string(),
                                            transport: "USB ADB".to_string(),
                                            decoder_backend: "OpenH264 (CPU)".to_string(),
                                            detail: "Probing adb devices...".to_string(),
                                        },
                                    );
                                    let slot = frame_slot.clone();
                                    let out = audio_out.clone();
                                    let meter = audio_meter.clone();
                                    let dsp = dsp_state.clone();
                                    let pxy = proxy.clone();
                                    let prev_disc = active_disconnect.clone();
                                    prev_disc.store(true, Ordering::Relaxed);
                                    let disc = Arc::new(AtomicBool::new(false));
                                    active_disconnect = disc.clone();
                                    let (ctrl_tx, ctrl_rx) = mpsc::channel::<SessionControlMsg>(64);
                                    active_ctrl_tx = Some(ctrl_tx);
                                    active_adb_serial = None;
                                    scrcpy_active.store(false, Ordering::Release);

                                    let satisfied = Arc::new(AtomicBool::new(false));
                                    usb_connect_satisfied = Some(satisfied.clone());

                                    active_session_handle = Some(tokio::spawn(async move {
                                        match connect_usb_adb(
                                            DEFAULT_ADB_FORWARD_PORT,
                                            listen_port,
                                            mode,
                                            satisfied,
                                        )
                                        .await
                                        {
                                            Ok(UsbConnectOutcome::ReverseAccepted(serial)) => {
                                                tracing::info!(%serial, "USB ADB auto-started via adb reverse");
                                            }
                                            Ok(UsbConnectOutcome::ForwardStream(stream, serial)) => {
                                                let peer = stream
                                                    .peer_addr()
                                                    .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], DEFAULT_ADB_FORWARD_PORT)));
                                                let label = format!("USB ADB ({serial})");
                                                let disc_check = disc.clone();
                                                let res = handle_client_session(
                                                    stream,
                                                    peer,
                                                    &label,
                                                    slot,
                                                    out,
                                                    meter,
                                                    dsp,
                                                    pxy.clone(),
                                                    ctrl_rx,
                                                    disc,
                                                )
                                                .await;
                                                let was_aborted = disc_check.load(Ordering::Relaxed);
                                                if let Err(err) = res {
                                                    if !was_aborted {
                                                        tracing::warn!(error = %err, "USB ADB session ended");
                                                        push_status(
                                                            &pxy,
                                                            StreamStatusUpdate {
                                                                state: ConnectionState::Disconnected,
                                                                device_name: "None".to_string(),
                                                                transport: "USB ADB".to_string(),
                                                                decoder_backend: "OpenH264 (CPU)".to_string(),
                                                                detail: format!("USB ADB closed: {err}"),
                                                            },
                                                        );
                                                    }
                                                }
                                            }
                                            Err(err) => {
                                                tracing::warn!(error = %err, "USB ADB connect failed");
                                                push_status(
                                                    &pxy,
                                                    StreamStatusUpdate {
                                                        state: ConnectionState::Error,
                                                        device_name: "None".to_string(),
                                                        transport: "USB ADB".to_string(),
                                                        decoder_backend: "OpenH264 (CPU)".to_string(),
                                                        detail: err,
                                                    },
                                                );
                                            }
                                        }
                                    }));
                                }
                            }
                        }
                        Some(hs) = hs_rx.recv() => {
                            if scrcpy_active.load(Ordering::Acquire) {
                                tracing::info!(peer = %hs.peer, "Ignoring completed app handshake while ADB scrcpy is active");
                                continue;
                            }
                            if let Some(flag) = &usb_connect_satisfied {
                                flag.store(true, Ordering::Release);
                            }
                            // Only replace the existing session AFTER the new peer completes handshake.
                            // Never send RemoteDisconnect on reconnect; just abort the stale socket!
                            active_disconnect.store(true, Ordering::Relaxed);
                            let disc = Arc::new(AtomicBool::new(false));
                            active_disconnect = disc.clone();
                            let (ctrl_tx, ctrl_rx) = mpsc::channel::<SessionControlMsg>(64);
                            active_ctrl_tx = Some(ctrl_tx);
                            active_adb_serial = None;
                            scrcpy_active.store(false, Ordering::Release);

                            let peer = hs.peer;
                            let slot = frame_slot.clone();
                            let out = audio_out.clone();
                            let meter = audio_meter.clone();
                            let dsp = dsp_state.clone();
                            let pxy = proxy.clone();
                            let transport_lbl = if peer.ip().is_loopback() {
                                "USB ADB"
                            } else {
                                "TCP"
                            };
                            let disc_check = disc.clone();
                            active_session_handle = Some(tokio::spawn(async move {
                                let res = run_handshaked_session(
                                    hs,
                                    transport_lbl,
                                    slot,
                                    out,
                                    meter,
                                    dsp,
                                    pxy.clone(),
                                    ctrl_rx,
                                    disc,
                                )
                                .await;
                                if disc_check.load(Ordering::Relaxed) {
                                    return;
                                }
                                match res {
                                    Ok(()) => {
                                        push_status(
                                            &pxy,
                                            StreamStatusUpdate {
                                                state: ConnectionState::Listening,
                                                device_name: "None".to_string(),
                                                transport: format!("TCP :{listen_port}"),
                                                decoder_backend: "OpenH264 (CPU)".to_string(),
                                                detail: format!("Session closed; listening on :{listen_port}"),
                                            },
                                        );
                                    }
                                    Err(err) => {
                                        tracing::warn!(%peer, error = %err, "TCP session ended with error");
                                        push_status(
                                            &pxy,
                                            StreamStatusUpdate {
                                                state: ConnectionState::Listening,
                                                device_name: "None".to_string(),
                                                transport: format!("TCP :{listen_port}"),
                                                decoder_backend: "OpenH264 (CPU)".to_string(),
                                                detail: format!("Waiting (last error: {err})"),
                                            },
                                        );
                                    }
                                }
                            }));
                        }
                        accept_res = async {
                            match &listener {
                                Some(l) => l.accept().await,
                                None => std::future::pending().await,
                            }
                        } => {
                            match accept_res {
                                Ok((stream, peer)) => {
                                    if scrcpy_active.load(Ordering::Acquire) {
                                        tracing::info!(%peer, "Ignoring stray app reconnect while ADB scrcpy is active");
                                        drop(stream);
                                        continue;
                                    }
                                    tracing::info!(%peer, "Accepted incoming TCP connection");
                                    let tx_hs = hs_tx.clone();
                                    tokio::spawn(async move {
                                        match tokio::time::timeout(
                                            Duration::from_secs(5),
                                            perform_server_handshake(stream, peer),
                                        )
                                        .await
                                        {
                                            Ok(Ok(hs)) => {
                                                let _ = tx_hs.send(hs).await;
                                            }
                                            Ok(Err(err)) => {
                                                tracing::warn!(%peer, error = %err, "Incoming handshake failed; keeping existing session");
                                            }
                                            Err(_) => {
                                                tracing::warn!(%peer, "Incoming handshake timed out; keeping existing session");
                                            }
                                        }
                                    });
                                }
                                Err(err) => {
                                    tracing::warn!(error = %err, "TCP accept error");
                                    tokio::time::sleep(Duration::from_millis(100)).await;
                                }
                            }
                        }
                    }
                }
            });
        })
        .expect("Failed to spawn gubcam-net-rt thread");

    cmd_tx
}

static BUNDLED_ADB_USED: AtomicBool = AtomicBool::new(false);
static ADB_SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

/// Resolves the isolated ADB binary path without relying on global system installation.
pub fn resolve_adb_path() -> PathBuf {
    if let Ok(root) = std::env::var("GUBCAM_ROOT") {
        let candidate = PathBuf::from(root)
            .join(".local_env")
            .join("android")
            .join("platform-tools")
            .join("adb.exe");
        if candidate.exists() {
            return candidate;
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("adb.exe");
            if bundled.exists() {
                BUNDLED_ADB_USED.store(true, Ordering::Release);
                return bundled;
            }
            let mut cur = dir;
            for _ in 0..4 {
                let candidate = cur
                    .join(".local_env")
                    .join("android")
                    .join("platform-tools")
                    .join("adb.exe");
                if candidate.exists() {
                    return candidate;
                }
                if let Some(parent) = cur.parent() {
                    cur = parent;
                } else {
                    break;
                }
            }
        }
    }

    PathBuf::from("adb")
}

/// Stops the bundled `adb.exe` background daemon on exit so portable folders can be moved or
/// deleted immediately without `adb.exe` / `AdbWinApi.dll` remaining locked.
pub fn stop_bundled_adb_server_if_used() {
    ADB_SHUTTING_DOWN.store(true, Ordering::Release);
    if !BUNDLED_ADB_USED.swap(false, Ordering::AcqRel) {
        return;
    }
    let Some(bundled) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("adb.exe")))
        .filter(|p| p.is_file())
    else {
        return;
    };

    let mut cmd = std::process::Command::new(&bundled);
    cmd.arg("kill-server")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    if let Ok(mut child) = cmd.spawn() {
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Periodically broadcasts `GUBCAM_DISC_V1|<host>|<port>|<ips>` on UDP 51742 and
/// responds immediately to `GUBCAM_PROBE_V1` packets from Android devices on the LAN.
async fn run_lan_discovery_beacon(listen_port: u16) {
    use tokio::net::UdpSocket;

    let bind = SocketAddr::from(([0, 0, 0, 0], DEFAULT_DISCOVERY_PORT));
    let Ok(sock) = UdpSocket::bind(bind).await else {
        tracing::warn!(%bind, "LAN discovery UDP socket bind failed (port in use?)");
        return;
    };
    let _ = sock.set_broadcast(true);
    tracing::info!(%bind, "LAN discovery beacon active");

    let build_beacon = move || -> Vec<u8> {
        let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "GubCam-PC".to_string());
        let ips = crate::m3e_ui::qr::detect_local_ipv4_list().join(",");
        format!("GUBCAM_DISC_V1|{host}|{listen_port}|{ips}").into_bytes()
    };

    let broadcast_addr = SocketAddr::from(([255, 255, 255, 255], DEFAULT_DISCOVERY_PORT));
    let mut tick = tokio::time::interval(Duration::from_millis(2500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = [0u8; 256];

    loop {
        tokio::select! {
            _ = tick.tick() => {
                let pkt = build_beacon();
                let _ = sock.send_to(&pkt, broadcast_addr).await;
            }
            recv = sock.recv_from(&mut buf) => {
                if let Ok((n, src)) = recv {
                    if &buf[..n.min(15)] == b"GUBCAM_PROBE_V1" {
                        let pkt = build_beacon();
                        let _ = sock.send_to(&pkt, src).await;
                    }
                }
            }
        }
    }
}

/// Silently runs `adb -s <serial> reverse tcp:<listen_port> tcp:<listen_port>` for the
/// first authorized device, if any. Errors are ignored (no popup/spam when unplugged).
async fn run_usb_reverse_watcher(listen_port: u16) {
    use std::collections::HashSet;
    let mut reversed_serials: HashSet<String> = HashSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tick.tick().await;
        if ADB_SHUTTING_DOWN.load(Ordering::Acquire) {
            break;
        }
        let prev = reversed_serials.clone();
        if let Ok(updated) = tokio::task::spawn_blocking(move || {
            sync_adb_reverse_for_online_devices(listen_port, prev)
        })
        .await
        {
            reversed_serials = updated;
        }
    }
}

fn sync_adb_reverse_for_online_devices(
    listen_port: u16,
    mut reversed: std::collections::HashSet<String>,
) -> std::collections::HashSet<String> {
    if ADB_SHUTTING_DOWN.load(Ordering::Acquire) {
        return reversed;
    }
    use std::collections::HashSet;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let adb_path = resolve_adb_path();
    let Ok(output) = std::process::Command::new(&adb_path)
        .creation_flags(CREATE_NO_WINDOW)
        .arg("devices")
        .output()
    else {
        return reversed;
    };
    if !output.status.success() {
        return reversed;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let online: HashSet<String> = stdout
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let id = parts.next()?;
            let state = parts.next()?;
            if state == "device" {
                Some(id.to_string())
            } else {
                None
            }
        })
        .collect();

    reversed.retain(|s| online.contains(s));
    for serial in online {
        if reversed.contains(&serial) {
            continue;
        }
        if let Ok(rev) = std::process::Command::new(&adb_path)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-s",
                &serial,
                "reverse",
                &format!("tcp:{DEFAULT_LISTEN_PORT}"),
                &format!("tcp:{listen_port}"),
            ])
            .output()
        {
            if rev.status.success() {
                if listen_port != DEFAULT_LISTEN_PORT {
                    let _ = std::process::Command::new(&adb_path)
                        .creation_flags(CREATE_NO_WINDOW)
                        .args([
                            "-s",
                            &serial,
                            "reverse",
                            &format!("tcp:{listen_port}"),
                            &format!("tcp:{listen_port}"),
                        ])
                        .output();
                }
                tracing::info!(
                    %serial,
                    device_port = DEFAULT_LISTEN_PORT,
                    host_port = listen_port,
                    "Background adb reverse configured"
                );
                reversed.insert(serial);
            }
        }
    }
    reversed
}

/// Outcome of a one-click USB ADB connect attempt.
pub enum UsbConnectOutcome {
    /// Android dialed back into our TCP listener via `adb reverse` and was accepted.
    ReverseAccepted(String),
    /// Connected directly to Android's `localabstract:gubcam_stream` via `adb forward`.
    ForwardStream(TcpStream, String),
}

/// Finds the first online `adb devices` serial, sets up BOTH `adb reverse` (so Android can
/// dial `127.0.0.1:<listen_port>`) and `adb forward` (`localabstract:gubcam_stream`), launches
/// GubCam on the phone with `ACTION_USB_CONNECT` (`auto_start=true`), and waits for either
/// the reverse TCP connection or a live forward stream.
pub async fn connect_usb_adb(
    local_port: u16,
    listen_port: u16,
    mode: OperatingMode,
    reverse_satisfied: Arc<AtomicBool>,
) -> Result<UsbConnectOutcome, String> {
    let adb_path = resolve_adb_path();
    let adb_clone = adb_path.clone();
    let mode_arg = match mode {
        OperatingMode::AudioOnly => "audio",
        _ => "camera",
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let serial = tokio::task::spawn_blocking(move || -> Result<String, String> {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .arg("devices")
            .output()
            .map_err(|e| format!("Failed to invoke {}: {e}", adb_clone.display()))?;
        if !output.status.success() {
            return Err(format!(
                "adb devices exited with status {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut saw_unauthorized = false;
        let serial = stdout
            .lines()
            .skip(1)
            .find_map(|line| {
                let mut parts = line.split_whitespace();
                let id = parts.next()?;
                let state = parts.next()?;
                if state == "device" {
                    Some(id.to_string())
                } else {
                    if state == "unauthorized" {
                        saw_unauthorized = true;
                    }
                    None
                }
            })
            .ok_or_else(|| {
                if saw_unauthorized {
                    "USB-устройство не авторизовано — подтвердите отладку по USB на смартфоне".to_string()
                } else {
                    "Android-устройство не найдено через ADB. Проверьте кабель и отладку по USB".to_string()
                }
            })?;

        let _ = std::process::Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-s",
                &serial,
                "reverse",
                &format!("tcp:{DEFAULT_LISTEN_PORT}"),
                &format!("tcp:{listen_port}"),
            ])
            .output();
        if listen_port != DEFAULT_LISTEN_PORT {
            let _ = std::process::Command::new(&adb_clone)
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "-s",
                    &serial,
                    "reverse",
                    &format!("tcp:{listen_port}"),
                    &format!("tcp:{listen_port}"),
                ])
                .output();
        }

        let fwd = std::process::Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-s",
                &serial,
                "forward",
                &format!("tcp:{local_port}"),
                "localabstract:gubcam_stream",
            ])
            .output()
            .map_err(|e| format!("Failed to run adb forward: {e}"))?;
        if !fwd.status.success() {
            return Err(format!(
                "adb forward failed: {}",
                String::from_utf8_lossy(&fwd.stderr).trim()
            ));
        }

        tracing::info!(%serial, mode = mode_arg, "Launching GubCam Android via USB ADB intent");
        let start = std::process::Command::new(&adb_clone)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-s",
                &serial,
                "shell",
                "am",
                "start",
                "-a",
                "com.gubcam.app.ACTION_USB_CONNECT",
                "-n",
                "com.gubcam.app/.MainActivity",
                "--ez",
                "auto_start",
                "true",
                "--es",
                "mode",
                mode_arg,
            ])
            .output()
            .map_err(|e| format!("Failed to run adb am start: {e}"))?;
        let start_out = format!(
            "{} {}",
            String::from_utf8_lossy(&start.stdout),
            String::from_utf8_lossy(&start.stderr)
        );
        if start_out.contains("Error: Activity class") && start_out.contains("does not exist") {
            return Err("На смартфоне не установлено приложение GubCam".to_string());
        }
        tracing::info!(%serial, out = %start_out.trim(), "adb am start result");

        Ok(serial)
    })
    .await
    .map_err(|e| format!("ADB task join error: {e}"))??;

    let addr = SocketAddr::from(([127, 0, 0, 1], local_port));
    for attempt in 0..30 {
        if reverse_satisfied.load(Ordering::Acquire) {
            return Ok(UsbConnectOutcome::ReverseAccepted(serial));
        }
        if let Ok(stream) = TcpStream::connect(addr).await {
            let _ = stream.set_nodelay(true);
            let mut probe = [0u8; 2];
            if matches!(
                tokio::time::timeout(Duration::from_millis(150), stream.peek(&mut probe)).await,
                Ok(Ok(n)) if n >= 2
            ) {
                tracing::info!(%serial, %addr, attempt, "Connected to Android over USB ADB forward");
                return Ok(UsbConnectOutcome::ForwardStream(stream, serial));
            }
            drop(stream);
        }
        if reverse_satisfied.load(Ordering::Acquire) {
            return Ok(UsbConnectOutcome::ReverseAccepted(serial));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    if reverse_satisfied.load(Ordering::Acquire) {
        return Ok(UsbConnectOutcome::ReverseAccepted(serial));
    }

    Err(format!(
        "GubCam запущен на смартфоне ({serial}), но подключение не завершилось — проверьте разрешения камеры/микрофона на телефоне"
    ))
}

/// Generates an animated 640x360 BT.709 limited-range I420 SMPTE color-bar frame
/// with a moving sweep bar and pulsing corner indicator.
fn generate_test_pattern_i420(width: usize, height: usize, frame_idx: u64) -> YUVBuffer {
    const BARS: [(u8, u8, u8); 7] = [
        (235, 235, 235),
        (235, 235, 16),
        (16, 235, 235),
        (16, 235, 16),
        (235, 16, 235),
        (235, 16, 16),
        (16, 16, 235),
    ];

    let mut yuv = vec![0u8; (3 * width * height) / 2];
    let y_size = width * height;
    let uv_size = y_size / 4;
    let (y_plane, uv_planes) = yuv.split_at_mut(y_size);
    let (u_plane, v_plane) = uv_planes.split_at_mut(uv_size);

    let sweep_x = ((frame_idx * 9) as usize) % width;
    let sweep_w = 24usize;
    let pulse = (frame_idx as f32 * 0.2).sin() * 0.5 + 0.5;
    let corner_val = (40.0 + pulse * 200.0) as u8;

    let rgb_to_ycbcr_bt709 = |r: u8, g: u8, b: u8| -> (u8, u8, u8) {
        let rf = r as f32;
        let gf = g as f32;
        let bf = b as f32;
        let y = 16.0 + 0.1826 * rf + 0.6142 * gf + 0.0620 * bf;
        let u = 128.0 - 0.1006 * rf - 0.3386 * gf + 0.4392 * bf;
        let v = 128.0 + 0.4392 * rf - 0.3989 * gf - 0.0403 * bf;
        (
            y.clamp(16.0, 235.0) as u8,
            u.clamp(16.0, 240.0) as u8,
            v.clamp(16.0, 240.0) as u8,
        )
    };

    let sample_rgb = |x: usize, y: usize| -> (u8, u8, u8) {
        if x >= 20 && x < 76 && y >= 20 && y < 76 {
            return (corner_val, 220, 120);
        }
        let dist = if x >= sweep_x {
            x - sweep_x
        } else {
            x + width - sweep_x
        };
        if dist < sweep_w {
            return (245, 245, 255);
        }
        if y >= (height * 3) / 4 {
            let luma = ((x * 220) / width) as u8;
            let checker = (((x + (frame_idx as usize * 4)) / 24) + (y / 24)) % 2 == 0;
            if y >= (height * 7) / 8 {
                let c = if checker { 225 } else { 32 };
                return (c, c, c);
            }
            return (luma, luma, luma);
        }
        let bar_idx = ((x * BARS.len()) / width).min(BARS.len() - 1);
        BARS[bar_idx]
    };

    for y in 0..height {
        for x in 0..width {
            let (r, g, b) = sample_rgb(x, y);
            let (yv, _, _) = rgb_to_ycbcr_bt709(r, g, b);
            y_plane[y * width + x] = yv;
        }
    }

    let uv_w = width / 2;
    let uv_h = height / 2;
    for uy in 0..uv_h {
        let py = uy * 2;
        for ux in 0..uv_w {
            let px = ux * 2;
            let (r, g, b) = sample_rgb(px, py);
            let (_, uv, vv) = rgb_to_ycbcr_bt709(r, g, b);
            let idx = uy * uv_w + ux;
            u_plane[idx] = uv;
            v_plane[idx] = vv;
        }
    }

    YUVBuffer::from_vec(yuv, width, height)
}

/// Shared blocking client handshake helper for built-in loopback senders.
fn run_loopback_handshake(
    stream: &mut std::net::TcpStream,
    device_uuid: &str,
    device_name: &str,
    initial_mode: u8,
    capabilities_summary: &str,
) -> Result<(), String> {
    use core_proto::{read_frame, write_frame};

    let hello = ClientHello {
        proto_ver: PROTOCOL_VERSION as u16,
        device_uuid: device_uuid.to_string(),
        device_name: device_name.to_string(),
        transport_kind: TransportKind::LoopbackTest,
        client_eph_x25519_pk: [0u8; 32],
        nonce_c: [0xA5; 16],
    };
    let hello_frame = Frame::from_postcard(
        ChannelId::Handshake,
        FrameFlags::NONE,
        MSG_CLIENT_HELLO,
        0,
        1,
        &hello,
    )
    .map_err(|e| format!("ClientHello encode error: {e}"))?;
    write_frame(stream, &hello_frame).map_err(|e| format!("ClientHello write error: {e}"))?;

    let sh = read_frame(stream).map_err(|e| format!("ServerHello read error: {e}"))?;
    let _server_hello: ServerHello = sh
        .decode_postcard()
        .map_err(|e| format!("ServerHello decode error: {e}"))?;

    let auth = ClientAuth {
        auth_proof: Vec::new(),
        initial_mode,
        capabilities_summary: capabilities_summary.to_string(),
    };
    let auth_frame = Frame::from_postcard(
        ChannelId::Handshake,
        FrameFlags::NONE,
        MSG_CLIENT_AUTH,
        0,
        2,
        &auth,
    )
    .map_err(|e| format!("ClientAuth encode error: {e}"))?;
    write_frame(stream, &auth_frame).map_err(|e| format!("ClientAuth write error: {e}"))?;

    let ack_frame = read_frame(stream).map_err(|e| format!("ServerAuthAck read error: {e}"))?;
    let ack: ServerAuthAck = ack_frame
        .decode_postcard()
        .map_err(|e| format!("ServerAuthAck decode error: {e}"))?;
    if ack.status != HandshakeStatus::Ok {
        return Err(format!("Loopback handshake rejected: {:?}", ack.status));
    }
    Ok(())
}

/// Spawns the built-in real-TCP H.264 loopback self-test sender using `openh264::encoder::Encoder`.
pub fn spawn_loopback_sender(
    addr: SocketAddr,
    stop_flag: Arc<AtomicBool>,
    proxy: EventLoopProxy<AppEvent>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("gubcam-loopback-tx".to_string())
        .spawn(move || {
            let res = run_loopback_sender_blocking(addr, &stop_flag);
            if let Err(err) = res {
                tracing::warn!(%addr, error = %err, "Loopback sender stopped with error");
            } else {
                tracing::info!(%addr, "Loopback sender stopped cleanly");
            }
            stop_flag.store(true, Ordering::Relaxed);
            let _ = proxy.send_event(AppEvent::LoopbackStopped);
        })
        .expect("Failed to spawn loopback sender thread")
}

fn run_loopback_sender_blocking(addr: SocketAddr, stop_flag: &AtomicBool) -> Result<(), String> {
    use core_proto::write_frame;
    use std::net::TcpStream as StdTcpStream;

    const WIDTH: usize = 640;
    const HEIGHT: usize = 360;
    const FPS: u32 = 30;

    let mut stream = StdTcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("Loopback TCP connect to {addr} failed: {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));

    run_loopback_handshake(
        &mut stream,
        "00000000-0000-4000-8000-6c6f6f70626b",
        "Loopback H.264 Test",
        OperatingMode::CameraAudio as u8,
        "loopback:h264:640x360@30",
    )?;

    let api = OpenH264API::from_source();
    let cfg = EncoderConfig::new()
        .bitrate(BitRate::from_bps(1_600_000))
        .max_frame_rate(FrameRate::from_hz(FPS as f32))
        .rate_control_mode(RateControlMode::Bitrate)
        .usage_type(UsageType::CameraVideoRealTime)
        .sps_pps_strategy(SpsPpsStrategy::ConstantId)
        .intra_frame_period(IntraFramePeriod::from_num_frames(FPS))
        .skip_frames(false)
        .vui(VuiConfig::bt709());
    let mut encoder = Encoder::with_api_config(api, cfg)
        .map_err(|e| format!("OpenH264 encoder init failed: {e}"))?;

    let start = Instant::now();
    let frame_interval = Duration::from_micros(1_000_000 / FPS as u64);
    let mut seq = 1u32;
    let mut telemetry_seq = 1u32;
    let mut frame_idx = 0u64;
    let mut config_sent = false;
    let mut last_health_sent = Instant::now() - Duration::from_secs(2);

    // Optional background reader on cloned socket to answer ClockSyncPing with ClockSyncPong.
    let (pong_tx, pong_rx) = std::sync::mpsc::channel::<ClockSyncPing>();
    let ping_stop = Arc::new(AtomicBool::new(false));
    if let Ok(mut rx_stream) = stream.try_clone() {
        let _ = rx_stream.set_read_timeout(Some(Duration::from_millis(200)));
        let p_stop = ping_stop.clone();
        std::thread::Builder::new()
            .name("gubcam-loopback-rx".to_string())
            .spawn(move || {
                while !p_stop.load(Ordering::Relaxed) {
                    match core_proto::read_frame(&mut rx_stream) {
                        Ok(frame) => {
                            if frame.header.channel == ChannelId::Telemetry
                                && frame.header.msg_type == MSG_CLOCK_SYNC_PING
                            {
                                if let Ok(ping) = frame.decode_postcard::<ClockSyncPing>() {
                                    let _ = pong_tx.send(ping);
                                }
                            }
                        }
                        Err(core_proto::ProtoError::Io(ref e))
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::TimedOut =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
            })
            .ok();
    }

    while !stop_flag.load(Ordering::Relaxed) {
        let tick_start = Instant::now();

        // Respond to any pending NTP-style clock sync pings from the host.
        while let Ok(ping) = pong_rx.try_recv() {
            let now_us = start.elapsed().as_micros() as u64;
            let pong = ClockSyncPong {
                seq: ping.seq,
                t1_pc_send_us: ping.t1_pc_send_us,
                t2_phone_recv_us: now_us,
                t3_phone_send_us: start.elapsed().as_micros() as u64,
            };
            if let Ok(f) = Frame::from_postcard(
                ChannelId::Telemetry,
                FrameFlags::NONE,
                MSG_CLOCK_SYNC_PONG,
                0,
                telemetry_seq,
                &pong,
            ) {
                telemetry_seq = telemetry_seq.wrapping_add(1);
                let _ = write_frame(&mut stream, &f);
            }
        }

        // Send realistic periodic DeviceHealthReport once per second.
        if last_health_sent.elapsed() >= Duration::from_secs(1) {
            last_health_sent = Instant::now();
            let health = DeviceHealthReport {
                battery_percent: 82,
                charging_state: 1,
                battery_temp_decideg_c: 354,
                android_thermal_status: 0,
                cpu_usage_pct: 24,
                tx_video_fps_x10: 300,
                tx_bitrate_kbps: 1500,
                encoder_dropped_frames: 0,
            };
            if let Ok(f) = Frame::from_postcard(
                ChannelId::Telemetry,
                FrameFlags::NONE,
                MSG_DEVICE_HEALTH_REPORT,
                0,
                telemetry_seq,
                &health,
            ) {
                telemetry_seq = telemetry_seq.wrapping_add(1);
                let _ = write_frame(&mut stream, &f);
            }
        }
        let yuv = generate_test_pattern_i420(WIDTH, HEIGHT, frame_idx);
        let encode_start = Instant::now();
        let bitstream = encoder
            .encode(&yuv)
            .map_err(|e| format!("OpenH264 encode failed: {e}"))?;
        let encode_duration_us = encode_start.elapsed().as_micros() as u32;
        let au = bitstream.to_vec();

        if !au.is_empty() {
            if !config_sent {
                let csd = extract_sps_pps(&au);
                if !csd.is_empty() {
                    let vcfg = VideoConfigPayload {
                        codec: VideoCodec::H264,
                        color_space: ColorSpace::Bt709Limited,
                        width: WIDTH as u16,
                        height: HEIGHT as u16,
                        fps_x100: (FPS * 100) as u16,
                        sensor_rot_deg: 0,
                        csd_bytes: Bytes::from(csd),
                    };
                    let cfg_bytes = vcfg
                        .encode()
                        .map_err(|e| format!("VideoConfig encode error: {e}"))?;
                    let cfg_frame = Frame::new(
                        ChannelId::Video,
                        FrameFlags::NONE.with(FrameFlags::CONFIG),
                        MSG_VIDEO_CONFIG,
                        0,
                        seq,
                        cfg_bytes,
                    )
                    .map_err(|e| format!("VideoConfig frame error: {e}"))?;
                    seq = seq.wrapping_add(1);
                    write_frame(&mut stream, &cfg_frame)
                        .map_err(|e| format!("VideoConfig write error: {e}"))?;
                    config_sent = true;
                }
            }

            let is_idr = contains_idr_nal(&au);
            let now_us = start.elapsed().as_micros() as u64;
            let vf = VideoFramePayload {
                pts_us: now_us,
                capture_mono_us: now_us,
                encode_duration_us,
                rotation_deg: 0,
                frame_flags: if is_idr { VIDEO_FRAME_FLAG_IDR } else { 0 },
                annexb_au_bytes: Bytes::from(au),
            };
            let vf_bytes = vf.encode();
            let mut flags = FrameFlags::NONE;
            if is_idr {
                flags = flags.with(FrameFlags::KEYFRAME);
            }
            let frame = Frame::new(ChannelId::Video, flags, MSG_VIDEO_FRAME, 0, seq, vf_bytes)
                .map_err(|e| format!("VideoFrame build error: {e}"))?;
            seq = seq.wrapping_add(1);
            write_frame(&mut stream, &frame).map_err(|e| format!("VideoFrame write error: {e}"))?;
        }

        frame_idx = frame_idx.wrapping_add(1);
        let elapsed = tick_start.elapsed();
        if elapsed < frame_interval {
            std::thread::sleep(frame_interval - elapsed);
        }
    }

    ping_stop.store(true, Ordering::Relaxed);
    Ok(())
}

/// Spawns the built-in real-TCP Audio-Only loopback self-test sender encoding a live 48 kHz
/// synthetic voice-like signal (speech bursts + quiet silence pauses + subtle noise floor)
/// using `core_audio::AudioEncoder` (`Opus 10ms @ 64kbps` or `PCM s16le 48kHz 10ms`).
pub fn spawn_audio_loopback_sender(
    addr: SocketAddr,
    use_opus: bool,
    stop_flag: Arc<AtomicBool>,
    proxy: EventLoopProxy<AppEvent>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("gubcam-audio-lb-tx".to_string())
        .spawn(move || {
            let res = run_audio_loopback_sender_blocking(addr, use_opus, &stop_flag);
            if let Err(err) = res {
                tracing::warn!(%addr, use_opus, error = %err, "Audio loopback sender stopped with error");
            } else {
                tracing::info!(%addr, use_opus, "Audio loopback sender stopped cleanly");
            }
            stop_flag.store(true, Ordering::Relaxed);
            let _ = proxy.send_event(AppEvent::AudioLoopbackStopped);
        })
        .expect("Failed to spawn audio loopback sender thread")
}

fn run_audio_loopback_sender_blocking(
    addr: SocketAddr,
    use_opus: bool,
    stop_flag: &AtomicBool,
) -> Result<(), String> {
    use core_proto::write_frame;
    use std::net::TcpStream as StdTcpStream;

    let mut stream = StdTcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("Audio loopback TCP connect to {addr} failed: {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));

    let codec_proto = if use_opus {
        AudioCodec::Opus
    } else {
        AudioCodec::PcmS16Le
    };
    let bitrate_bps = if use_opus {
        DEFAULT_OPUS_BITRATE_BPS
    } else {
        0
    };
    let codec_kind = codec_kind_from_proto(codec_proto, bitrate_bps);
    let caps = if use_opus {
        "loopback:opus:48000:10ms@64kbps"
    } else {
        "loopback:pcm_s16le:48000:10ms"
    };

    run_loopback_handshake(
        &mut stream,
        "00000000-0000-4000-8000-617564696f6c",
        "Loopback Audio Test",
        OperatingMode::AudioOnly as u8,
        caps,
    )?;

    // Send AudioConfig header frame.
    let cfg = AudioConfigPayload {
        codec: codec_proto,
        channels: 1,
        frame_samples: RNNOISE_FRAME_SAMPLES as u16,
        sample_rate_hz: SAMPLE_RATE_HZ,
        opus_bitrate_bps: bitrate_bps,
    };
    let cfg_frame = Frame::new(
        ChannelId::Audio,
        FrameFlags::NONE.with(FrameFlags::CONFIG),
        MSG_AUDIO_CONFIG,
        0,
        1,
        cfg.encode(),
    )
    .map_err(|e| format!("AudioConfig frame error: {e}"))?;
    write_frame(&mut stream, &cfg_frame).map_err(|e| format!("AudioConfig write error: {e}"))?;

    let mut encoder = AudioEncoder::new(codec_kind, 1, RNNOISE_FRAME_SAMPLES)
        .map_err(|e| format!("AudioEncoder init failed: {e}"))?;

    let start = Instant::now();
    let frame_interval = Duration::from_millis(10); // 480 samples @ 48 kHz
    let mut next_tick = Instant::now();
    let mut seq = 2u32;
    let mut sample_idx = 0u64;
    let mut rng_state: u32 = 0x1357_9BDF;
    let mut pcm_i16 = vec![0i16; RNNOISE_FRAME_SAMPLES];

    while !stop_flag.load(Ordering::Relaxed) {
        // Generate synthetic voice-like speech bursts (1.8 s voiced, 1.2 s quiet pause)
        // with subtle noise floor so RNNoise, Noise Gate, VAD, and VU-meter clearly react.
        let mut active_burst = false;
        for out in pcm_i16.iter_mut() {
            let t = sample_idx as f64 / SAMPLE_RATE_HZ as f64;
            let cycle_t = t % 3.0;
            let is_voiced = cycle_t < 1.8;

            // Deterministic xorshift32 noise floor (~ -46 dBFS)
            rng_state ^= rng_state << 13;
            rng_state ^= rng_state >> 17;
            rng_state ^= rng_state << 5;
            let noise = ((rng_state as i32 as f64) / (i32::MAX as f64)) * 0.005;

            let sample_unit = if is_voiced {
                active_burst = true;
                // Smooth fade-in/out at burst edges to prevent clicks.
                let edge_env = if cycle_t < 0.06 {
                    cycle_t / 0.06
                } else if cycle_t > 1.74 {
                    (1.8 - cycle_t) / 0.06
                } else {
                    1.0
                };
                // Syllabic modulation (~3 Hz)
                let syllable = 0.55 + 0.45 * (2.0 * std::f64::consts::PI * 3.0 * cycle_t).sin().abs();
                let f0 = (2.0 * std::f64::consts::PI * 220.0 * t).sin();
                let f1 = (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.42;
                let f2 = (2.0 * std::f64::consts::PI * 660.0 * t).sin() * 0.16;
                (f0 + f1 + f2) * 0.28 * edge_env * syllable + noise
            } else {
                noise
            };

            *out = (sample_unit.clamp(-1.0, 1.0) * 32767.0) as i16;
            sample_idx = sample_idx.wrapping_add(1);
        }

        let encoded = encoder
            .encode_i16(&pcm_i16)
            .map_err(|e| format!("AudioEncoder encode failed: {e}"))?;
        let peak_dbfs_x100 = compute_pcm_peak_dbfs_x100(&pcm_i16);
        let af = AudioFramePayload {
            pts_us: start.elapsed().as_micros() as u64,
            audio_flags: 0,
            sender_vad_q8: if active_burst { 220 } else { 10 },
            peak_dbfs_x100,
            audio_data: Bytes::from(encoded),
        };
        let frame = Frame::new(
            ChannelId::Audio,
            FrameFlags::NONE,
            MSG_AUDIO_FRAME,
            0,
            seq,
            af.encode(),
        )
        .map_err(|e| format!("AudioFrame build error: {e}"))?;
        seq = seq.wrapping_add(1);
        write_frame(&mut stream, &frame).map_err(|e| format!("AudioFrame write error: {e}"))?;

        next_tick += frame_interval;
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        } else if now.duration_since(next_tick) > Duration::from_millis(50) {
            next_tick = now;
        }
    }

    Ok(())
}
