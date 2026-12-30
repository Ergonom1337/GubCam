//! Binary video payloads (Channel 2) and Annex-B NAL helpers per PROTOCOL.md §5.

use bytes::{Bytes, BytesMut};
use serde::{Deserialize, Serialize};

use crate::{ProtoError, VideoCodec};

pub const MSG_VIDEO_CONFIG: u16 = 0x0201;
pub const MSG_VIDEO_FRAME: u16 = 0x0202;
pub const MSG_VIDEO_FEEDBACK: u16 = 0x0210;

pub const VIDEO_FRAME_FLAG_IDR: u16 = 0x0001;
pub const VIDEO_FRAME_FLAG_MIRROR_X: u16 = 0x0002;
pub const VIDEO_FRAME_FLAG_MIRROR_Y: u16 = 0x0004;
pub const VIDEO_FRAME_FLAG_FRONT_CAM: u16 = 0x0008;

pub const VIDEO_CONFIG_HEADER_LEN: usize = 12;
pub const VIDEO_FRAME_HEADER_LEN: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum ColorSpace {
    Bt709Limited = 1,
    Bt709Full = 2,
    Bt601Limited = 3,
    Bt601Full = 4,
}

impl TryFrom<u8> for ColorSpace {
    type Error = ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Bt709Limited),
            2 => Ok(Self::Bt709Full),
            3 => Ok(Self::Bt601Limited),
            4 => Ok(Self::Bt601Full),
            _ => Err(ProtoError::InvalidEnumValue {
                field: "ColorSpace",
                value,
            }),
        }
    }
}

/// Binary layout matching PROTOCOL.md §5.1 (12-byte header + CSD Annex-B bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoConfigPayload {
    pub codec: VideoCodec,
    pub color_space: ColorSpace,
    pub width: u16,
    pub height: u16,
    pub fps_x100: u16,
    pub sensor_rot_deg: u16,
    pub csd_bytes: Bytes,
}

impl VideoConfigPayload {
    pub fn encode(&self) -> Result<Bytes, ProtoError> {
        let csd_len: u16 = self
            .csd_bytes
            .len()
            .try_into()
            .map_err(|_| ProtoError::PayloadTooLarge(self.csd_bytes.len() as u32))?;
        let mut buf = BytesMut::with_capacity(VIDEO_CONFIG_HEADER_LEN + self.csd_bytes.len());
        buf.extend_from_slice(&[self.codec as u8, self.color_space as u8]);
        buf.extend_from_slice(&self.width.to_le_bytes());
        buf.extend_from_slice(&self.height.to_le_bytes());
        buf.extend_from_slice(&self.fps_x100.to_le_bytes());
        buf.extend_from_slice(&self.sensor_rot_deg.to_le_bytes());
        buf.extend_from_slice(&csd_len.to_le_bytes());
        buf.extend_from_slice(&self.csd_bytes);
        Ok(buf.freeze())
    }

    pub fn decode(data: &Bytes) -> Result<Self, ProtoError> {
        if data.len() < VIDEO_CONFIG_HEADER_LEN {
            return Err(ProtoError::Truncated {
                expected: VIDEO_CONFIG_HEADER_LEN,
                actual: data.len(),
            });
        }
        let codec = VideoCodec::try_from(data[0])?;
        let color_space = ColorSpace::try_from(data[1])?;
        let width = u16::from_le_bytes([data[2], data[3]]);
        let height = u16::from_le_bytes([data[4], data[5]]);
        let fps_x100 = u16::from_le_bytes([data[6], data[7]]);
        let sensor_rot_deg = u16::from_le_bytes([data[8], data[9]]);
        let csd_len = u16::from_le_bytes([data[10], data[11]]) as usize;
        let expected = VIDEO_CONFIG_HEADER_LEN + csd_len;
        if data.len() < expected {
            return Err(ProtoError::Truncated {
                expected,
                actual: data.len(),
            });
        }
        let csd_bytes = data.slice(VIDEO_CONFIG_HEADER_LEN..expected);
        Ok(Self {
            codec,
            color_space,
            width,
            height,
            fps_x100,
            sensor_rot_deg,
            csd_bytes,
        })
    }
}

/// Binary layout matching PROTOCOL.md §5.2 (24-byte header + Annex-B Access Unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFramePayload {
    pub pts_us: u64,
    pub capture_mono_us: u64,
    pub encode_duration_us: u32,
    pub rotation_deg: u16,
    pub frame_flags: u16,
    pub annexb_au_bytes: Bytes,
}

impl VideoFramePayload {
    #[inline]
    pub const fn is_idr(&self) -> bool {
        (self.frame_flags & VIDEO_FRAME_FLAG_IDR) != 0
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(VIDEO_FRAME_HEADER_LEN + self.annexb_au_bytes.len());
        buf.extend_from_slice(&self.pts_us.to_le_bytes());
        buf.extend_from_slice(&self.capture_mono_us.to_le_bytes());
        buf.extend_from_slice(&self.encode_duration_us.to_le_bytes());
        buf.extend_from_slice(&self.rotation_deg.to_le_bytes());
        buf.extend_from_slice(&self.frame_flags.to_le_bytes());
        buf.extend_from_slice(&self.annexb_au_bytes);
        buf.freeze()
    }

    pub fn encode_from_slice(&self, raw_au: &[u8]) -> Bytes {
        let mut buf = BytesMut::with_capacity(VIDEO_FRAME_HEADER_LEN + raw_au.len());
        buf.extend_from_slice(&self.pts_us.to_le_bytes());
        buf.extend_from_slice(&self.capture_mono_us.to_le_bytes());
        buf.extend_from_slice(&self.encode_duration_us.to_le_bytes());
        buf.extend_from_slice(&self.rotation_deg.to_le_bytes());
        buf.extend_from_slice(&self.frame_flags.to_le_bytes());
        buf.extend_from_slice(raw_au);
        buf.freeze()
    }

    pub fn decode(data: &Bytes) -> Result<Self, ProtoError> {
        if data.len() < VIDEO_FRAME_HEADER_LEN {
            return Err(ProtoError::Truncated {
                expected: VIDEO_FRAME_HEADER_LEN,
                actual: data.len(),
            });
        }
        let pts_us = u64::from_le_bytes(data[0..8].try_into().unwrap());
        let capture_mono_us = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let encode_duration_us = u32::from_le_bytes(data[16..20].try_into().unwrap());
        let rotation_deg = u16::from_le_bytes([data[20], data[21]]);
        let frame_flags = u16::from_le_bytes([data[22], data[23]]);
        let annexb_au_bytes = data.slice(VIDEO_FRAME_HEADER_LEN..);
        Ok(Self {
            pts_us,
            capture_mono_us,
            encode_duration_us,
            rotation_deg,
            frame_flags,
            annexb_au_bytes,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyframeReason {
    LossDetected,
    DecoderReset,
    RecordingStarted,
    NewConsumer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoFeedbackPayload {
    RequestKeyframe { reason: KeyframeReason },
    SetTargetBitrate { bitrate_kbps: u32 },
}

/// Iterator yielding `(nal_type_byte_offset, end_offset)` for Annex-B NAL units.
pub fn split_annexb_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    let len = data.len();
    while i + 3 <= len {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 4 <= len && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }

    let mut nals = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let nal_start = starts[idx].1;
        let nal_end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            len
        };
        if nal_start < nal_end {
            nals.push(&data[nal_start..nal_end]);
        }
    }
    nals
}

/// Returns `true` if the Annex-B buffer contains an H.264 IDR slice (NAL type 5).
pub fn contains_idr_nal(data: &[u8]) -> bool {
    split_annexb_nals(data)
        .iter()
        .any(|nal| !nal.is_empty() && (nal[0] & 0x1F) == 5)
}

/// Extracts concatenated SPS (NAL type 7) and PPS (NAL type 8) with 4-byte Annex-B start codes.
pub fn extract_sps_pps(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in split_annexb_nals(data) {
        if let Some(&hdr) = nal.first() {
            let nal_type = hdr & 0x1F;
            if nal_type == 7 || nal_type == 8 {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(nal);
            }
        }
    }
    out
}
