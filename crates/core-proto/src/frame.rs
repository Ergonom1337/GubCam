//! 16-byte Little-Endian frame header and framing I/O per PROTOCOL.md §3.

use std::io::{Read, Write};

use bytes::Bytes;
use thiserror::Error;

pub const FRAME_MAGIC: u16 = 0x4743; // ASCII "CG" in LE (bytes [0x43, 0x47])
pub const PROTOCOL_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 16;
pub const MAX_PAYLOAD_LEN: u32 = 16 * 1024 * 1024; // 16 MiB OOM guard

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ChannelId {
    Handshake = 0x0,
    Control = 0x1,
    Video = 0x2,
    Audio = 0x3,
    ScrcpyInput = 0x4,
    Telemetry = 0x5,
    ClipboardFile = 0x6,
}

impl TryFrom<u8> for ChannelId {
    type Error = ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x0 => Ok(Self::Handshake),
            0x1 => Ok(Self::Control),
            0x2 => Ok(Self::Video),
            0x3 => Ok(Self::Audio),
            0x4 => Ok(Self::ScrcpyInput),
            0x5 => Ok(Self::Telemetry),
            0x6 => Ok(Self::ClipboardFile),
            other => Err(ProtoError::InvalidChannel(other)),
        }
    }
}

/// Bitmask flags inside `FrameHeader.flags`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameFlags(pub u8);

impl FrameFlags {
    pub const NONE: Self = Self(0);
    pub const ENCRYPTED: u8 = 0x01;
    pub const KEYFRAME: u8 = 0x02;
    pub const CONFIG: u8 = 0x04;
    pub const FRAG_MORE: u8 = 0x08;
    pub const ACK_REQ: u8 = 0x10;

    #[inline]
    pub const fn contains(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }

    #[inline]
    pub const fn with(self, bit: u8) -> Self {
        Self(self.0 | bit)
    }

    #[inline]
    pub const fn is_encrypted(self) -> bool {
        self.contains(Self::ENCRYPTED)
    }

    #[inline]
    pub const fn is_keyframe(self) -> bool {
        self.contains(Self::KEYFRAME)
    }

    #[inline]
    pub const fn is_config(self) -> bool {
        self.contains(Self::CONFIG)
    }
}

/// Fixed 16-byte Little-Endian frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub version: u8,
    pub channel: ChannelId,
    pub flags: FrameFlags,
    pub msg_type: u16,
    pub device_slot: u16,
    pub seq: u32,
    pub payload_len: u32,
}

impl FrameHeader {
    pub fn new(
        channel: ChannelId,
        flags: FrameFlags,
        msg_type: u16,
        device_slot: u16,
        seq: u32,
        payload_len: u32,
    ) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            channel,
            flags,
            msg_type,
            device_slot,
            seq,
            payload_len,
        }
    }

    pub fn encode_into(&self, dst: &mut [u8; HEADER_LEN]) {
        dst[0..2].copy_from_slice(&FRAME_MAGIC.to_le_bytes());
        dst[2] = ((self.version & 0x0F) << 4) | ((self.channel as u8) & 0x0F);
        dst[3] = self.flags.0;
        dst[4..6].copy_from_slice(&self.msg_type.to_le_bytes());
        dst[6..8].copy_from_slice(&self.device_slot.to_le_bytes());
        dst[8..12].copy_from_slice(&self.seq.to_le_bytes());
        dst[12..16].copy_from_slice(&self.payload_len.to_le_bytes());
    }

    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut buf = [0u8; HEADER_LEN];
        self.encode_into(&mut buf);
        buf
    }

    pub fn decode_from(src: &[u8; HEADER_LEN]) -> Result<Self, ProtoError> {
        let magic = u16::from_le_bytes([src[0], src[1]]);
        if magic != FRAME_MAGIC {
            return Err(ProtoError::InvalidMagic(magic));
        }

        let ver_chan = src[2];
        let version = ver_chan >> 4;
        if version != PROTOCOL_VERSION {
            return Err(ProtoError::UnsupportedVersion(version));
        }

        let channel = ChannelId::try_from(ver_chan & 0x0F)?;
        let flags = FrameFlags(src[3]);
        let msg_type = u16::from_le_bytes([src[4], src[5]]);
        let device_slot = u16::from_le_bytes([src[6], src[7]]);
        let seq = u32::from_le_bytes([src[8], src[9], src[10], src[11]]);
        let payload_len = u32::from_le_bytes([src[12], src[13], src[14], src[15]]);

        if payload_len > MAX_PAYLOAD_LEN {
            return Err(ProtoError::PayloadTooLarge(payload_len));
        }

        Ok(Self {
            version,
            channel,
            flags,
            msg_type,
            device_slot,
            seq,
            payload_len,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub header: FrameHeader,
    pub payload: Bytes,
}

impl Frame {
    pub fn new(
        channel: ChannelId,
        flags: FrameFlags,
        msg_type: u16,
        device_slot: u16,
        seq: u32,
        payload: impl Into<Bytes>,
    ) -> Result<Self, ProtoError> {
        let payload: Bytes = payload.into();
        let len: u32 = payload
            .len()
            .try_into()
            .map_err(|_| ProtoError::PayloadTooLarge(u32::MAX))?;
        if len > MAX_PAYLOAD_LEN {
            return Err(ProtoError::PayloadTooLarge(len));
        }
        Ok(Self {
            header: FrameHeader::new(channel, flags, msg_type, device_slot, seq, len),
            payload,
        })
    }

    pub fn from_postcard<T: serde::Serialize>(
        channel: ChannelId,
        flags: FrameFlags,
        msg_type: u16,
        device_slot: u16,
        seq: u32,
        value: &T,
    ) -> Result<Self, ProtoError> {
        let bytes = postcard::to_allocvec(value)?;
        Self::new(channel, flags, msg_type, device_slot, seq, bytes)
    }

    pub fn decode_postcard<T: serde::de::DeserializeOwned>(&self) -> Result<T, ProtoError> {
        Ok(postcard::from_bytes(&self.payload)?)
    }
}

/// Write a single framed packet synchronously.
pub fn write_frame<W: Write>(writer: &mut W, frame: &Frame) -> Result<(), ProtoError> {
    if frame.payload.len() != frame.header.payload_len as usize {
        return Err(ProtoError::LengthMismatch {
            header: frame.header.payload_len,
            actual: frame.payload.len(),
        });
    }
    if frame.header.payload_len > MAX_PAYLOAD_LEN {
        return Err(ProtoError::PayloadTooLarge(frame.header.payload_len));
    }
    let header_bytes = frame.header.encode();
    writer.write_all(&header_bytes)?;
    if !frame.payload.is_empty() {
        writer.write_all(&frame.payload)?;
    }
    Ok(())
}

/// Read a single framed packet synchronously.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Frame, ProtoError> {
    let mut header_bytes = [0u8; HEADER_LEN];
    reader.read_exact(&mut header_bytes)?;
    let header = FrameHeader::decode_from(&header_bytes)?;
    let mut payload = vec![0u8; header.payload_len as usize];
    if !payload.is_empty() {
        reader.read_exact(&mut payload)?;
    }
    Ok(Frame {
        header,
        payload: Bytes::from(payload),
    })
}

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("invalid frame magic: 0x{0:04X}")]
    InvalidMagic(u16),
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(u8),
    #[error("invalid channel id: {0}")]
    InvalidChannel(u8),
    #[error("payload exceeds maximum allowed size ({0} bytes > {MAX_PAYLOAD_LEN})")]
    PayloadTooLarge(u32),
    #[error("header payload_len ({header}) does not match actual bytes ({actual})")]
    LengthMismatch { header: u32, actual: usize },
    #[error("truncated binary payload: expected at least {expected} bytes, got {actual}")]
    Truncated { expected: usize, actual: usize },
    #[error("invalid enum value {value} for {field}")]
    InvalidEnumValue { field: &'static str, value: u8 },
    #[error("serialization error: {0}")]
    Postcard(#[from] postcard::Error),
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
