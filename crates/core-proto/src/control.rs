//! Control-plane commands for Channel 1 per PROTOCOL.md §4.

use serde::{Deserialize, Serialize};

pub const MSG_SET_OPERATING_MODE_REQ: u16 = 0x0101;
pub const MSG_SET_OPERATING_MODE_ACK: u16 = 0x0102;
pub const MSG_CAMERA_CAPABILITIES_REPORT: u16 = 0x0110;
pub const MSG_CAMERA_CONTROL_CMD: u16 = 0x0111;
pub const MSG_CAMERA_STATE_SYNC: u16 = 0x0112;
pub const MSG_AUDIO_CONTROL_CMD: u16 = 0x0140;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum OperatingMode {
    CameraAudio = 1,
    AudioOnly = 2,
    ScreenMirror = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum VideoCodec {
    H264 = 1,
    Hevc = 2,
}

impl TryFrom<u8> for VideoCodec {
    type Error = crate::ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::H264),
            2 => Ok(Self::Hevc),
            _ => Err(crate::ProtoError::InvalidEnumValue {
                field: "VideoCodec",
                value,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum AudioCodec {
    PcmS16Le = 1,
    Opus = 2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoProfileSpec {
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub codec: VideoCodec,
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioProfileSpec {
    pub codec: AudioCodec,
    pub channels: u8,
    pub sample_rate_hz: u32,
    pub frame_samples: u16,
    pub bitrate_bps: u32,
}

impl Default for AudioProfileSpec {
    fn default() -> Self {
        Self {
            codec: AudioCodec::Opus,
            channels: 1,
            sample_rate_hz: 48_000,
            frame_samples: 480,
            bitrate_bps: 64_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOperatingModeReq {
    pub request_id: u32,
    pub target_mode: OperatingMode,
    pub audio_enabled: bool,
    pub video_profile: Option<VideoProfileSpec>,
    pub audio_profile: AudioProfileSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOperatingModeAck {
    pub request_id: u32,
    pub active_mode: OperatingMode,
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FocusMode {
    AutoContinuous,
    ManualDiopters(f32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ExposureMode {
    Auto { ev_comp: f32 },
    Manual { iso: u32, shutter_ns: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhiteBalanceMode {
    Auto,
    Daylight,
    Cloudy,
    Incandescent,
    Fluorescent,
    Shade,
    ManualKelvin(u16),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CameraControlCmd {
    SelectLens {
        camera_id: String,
    },
    SetStreamFormat {
        width: u16,
        height: u16,
        fps: u16,
        codec: VideoCodec,
        bitrate_kbps: u32,
    },
    TapToFocus {
        norm_x: f32,
        norm_y: f32,
        lock_ae_af: bool,
    },
    SetFocus {
        mode: FocusMode,
    },
    SetExposure {
        mode: ExposureMode,
    },
    SetWhiteBalance {
        mode: WhiteBalanceMode,
    },
    SetZoom {
        ratio: f32,
    },
    SetTorch {
        enabled: bool,
        strength: Option<u8>,
    },
    SetOrientationMirror {
        rotation_deg: u16,
        lock_auto_rotate: bool,
        mirror_x: bool,
        mirror_y: bool,
    },
    SetOledBlackout {
        enabled: bool,
    },
    SetPrivacyShield {
        enabled: bool,
    },
    SetScreenFps {
        fps: u16,
    },
}

/// Capabilities of one physical/logical Android camera lens (`MSG_CAMERA_CAPABILITIES_REPORT`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraLensInfo {
    pub camera_id: String,
    pub label: String,
    /// `0 = back`, `1 = front`, `2 = external`.
    pub facing: u8,
    pub has_flash: bool,
    pub min_zoom: f32,
    pub max_zoom: f32,
    pub resolutions: Vec<(u16, u16)>,
    pub fps_options: Vec<u16>,
}

/// Full camera/encoder capability report sent by Android after connecting (`0x0110`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraCapabilitiesReport {
    pub lenses: Vec<CameraLensInfo>,
    pub supported_codecs: Vec<VideoCodec>,
}

/// Current active camera/stream configuration synchronized Android -> PC (`0x0112`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraStateSync {
    pub active_camera_id: String,
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub codec: VideoCodec,
    pub bitrate_kbps: u32,
    pub rotation_deg: u16,
    pub mirror_x: bool,
    pub mirror_y: bool,
    pub zoom_ratio: f32,
    pub torch_enabled: bool,
    pub sensor_rot_deg: u16,
    pub is_front: bool,
    pub privacy_shield: bool,
}
