//! Binary audio payloads (Channel 3) and audio control commands per PROTOCOL.md §4.3 & §6.

use bytes::{Bytes, BytesMut};
use serde::{Deserialize, Serialize};

use crate::{AudioCodec, ProtoError};

pub const MSG_AUDIO_CONFIG: u16 = 0x0301;
pub const MSG_AUDIO_FRAME: u16 = 0x0302;

pub const AUDIO_FLAG_MUTED: u8 = 0x01;
pub const AUDIO_FLAG_DISCONTINUITY: u8 = 0x02;

pub const AUDIO_CONFIG_LEN: usize = 12;
pub const AUDIO_FRAME_HEADER_LEN: usize = 12;

impl TryFrom<u8> for AudioCodec {
    type Error = ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::PcmS16Le),
            2 => Ok(Self::Opus),
            _ => Err(ProtoError::InvalidEnumValue {
                field: "AudioCodec",
                value,
            }),
        }
    }
}

/// Binary layout matching PROTOCOL.md §6.1 (12 bytes fixed LE).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioConfigPayload {
    pub codec: AudioCodec,
    pub channels: u8,
    pub frame_samples: u16,
    pub sample_rate_hz: u32,
    pub opus_bitrate_bps: u32,
}

impl AudioConfigPayload {
    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(AUDIO_CONFIG_LEN);
        buf.extend_from_slice(&[self.codec as u8, self.channels]);
        buf.extend_from_slice(&self.frame_samples.to_le_bytes());
        buf.extend_from_slice(&self.sample_rate_hz.to_le_bytes());
        buf.extend_from_slice(&self.opus_bitrate_bps.to_le_bytes());
        buf.freeze()
    }

    pub fn decode(data: &Bytes) -> Result<Self, ProtoError> {
        if data.len() < AUDIO_CONFIG_LEN {
            return Err(ProtoError::Truncated {
                expected: AUDIO_CONFIG_LEN,
                actual: data.len(),
            });
        }
        let codec = AudioCodec::try_from(data[0])?;
        let channels = data[1];
        let frame_samples = u16::from_le_bytes([data[2], data[3]]);
        let sample_rate_hz = u32::from_le_bytes(data[4..8].try_into().unwrap());
        let opus_bitrate_bps = u32::from_le_bytes(data[8..12].try_into().unwrap());
        Ok(Self {
            codec,
            channels,
            frame_samples,
            sample_rate_hz,
            opus_bitrate_bps,
        })
    }
}

/// Binary layout matching PROTOCOL.md §6.2 (12-byte header + Opus packet or PCM s16le bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFramePayload {
    pub pts_us: u64,
    pub audio_flags: u8,
    pub sender_vad_q8: u8,
    pub peak_dbfs_x100: i16,
    pub audio_data: Bytes,
}

impl AudioFramePayload {
    #[inline]
    pub const fn is_muted(&self) -> bool {
        (self.audio_flags & AUDIO_FLAG_MUTED) != 0
    }

    #[inline]
    pub const fn is_discontinuity(&self) -> bool {
        (self.audio_flags & AUDIO_FLAG_DISCONTINUITY) != 0
    }

    pub fn encode(&self) -> Bytes {
        self.encode_from_slice(&self.audio_data)
    }

    pub fn encode_from_slice(&self, raw_audio: &[u8]) -> Bytes {
        let mut buf = BytesMut::with_capacity(AUDIO_FRAME_HEADER_LEN + raw_audio.len());
        buf.extend_from_slice(&self.pts_us.to_le_bytes());
        buf.extend_from_slice(&[self.audio_flags, self.sender_vad_q8]);
        buf.extend_from_slice(&self.peak_dbfs_x100.to_le_bytes());
        buf.extend_from_slice(raw_audio);
        buf.freeze()
    }

    pub fn decode(data: &Bytes) -> Result<Self, ProtoError> {
        if data.len() < AUDIO_FRAME_HEADER_LEN {
            return Err(ProtoError::Truncated {
                expected: AUDIO_FRAME_HEADER_LEN,
                actual: data.len(),
            });
        }
        let pts_us = u64::from_le_bytes(data[0..8].try_into().unwrap());
        let audio_flags = data[8];
        let sender_vad_q8 = data[9];
        let peak_dbfs_x100 = i16::from_le_bytes([data[10], data[11]]);
        let audio_data = data.slice(AUDIO_FRAME_HEADER_LEN..);
        Ok(Self {
            pts_us,
            audio_flags,
            sender_vad_q8,
            peak_dbfs_x100,
            audio_data,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum AndroidMicSource {
    Unprocessed = 0,
    VoiceRecognition = 1,
    MicDefault = 2,
    Camcorder = 3,
    VoiceCommunication = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DspConfigPayload {
    pub rnnoise_enabled: bool,
    pub noise_gate_enabled: bool,
    pub vad_threshold: f32,
    pub gain_db: f32,
    pub limiter_enabled: bool,
    pub aec_enabled: bool,
}

impl Default for DspConfigPayload {
    fn default() -> Self {
        Self {
            rnnoise_enabled: true,
            noise_gate_enabled: true,
            vad_threshold: 0.35,
            gain_db: 0.0,
            limiter_enabled: true,
            aec_enabled: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AudioControlCmd {
    SetMuted { muted: bool },
    SelectAndroidMicSource { source: AndroidMicSource },
    UpdateDspConfig { config: DspConfigPayload },
    SetAudioOnlyMode { enabled: bool },
    SetCodec { codec: AudioCodec },
}
