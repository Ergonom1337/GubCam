//! Fixed Little-Endian binary messages for `Channel 4` (`ScrcpyInput`) and
//! `Channel 6` (`ClipboardFile`) per `PROTOCOL.md` §7.
//!
//! Fixed LE encoding ensures byte-for-byte parity between Rust (`core-proto`,
//! `windows-app`, `android-core`) and the pure-Java `android-scrcpy-agent` DEX
//! without requiring any external serializer library in Java.

use bytes::{BufMut, Bytes, BytesMut};

use crate::frame::ProtoError;

// ============================================================================
// Channel 4: ScrcpyInput message types & constants
// ============================================================================

pub const MSG_TOUCH_POINTER: u16 = 0x0401;
pub const MSG_SCROLL: u16 = 0x0402;
pub const MSG_KEY_CODE: u16 = 0x0403;
pub const MSG_TEXT_INJECT: u16 = 0x0404;
pub const MSG_SYSTEM_CONTROL: u16 = 0x0405;

/// Primary mouse / single-touch pointer ID.
pub const POINTER_ID_MOUSE: i64 = -1;
/// Symmetric virtual second finger ID for `Ctrl + drag` pinch-to-zoom.
pub const POINTER_ID_VIRTUAL_FINGER: i64 = -2;

pub const TOUCH_POINTER_LEN: usize = 28;
pub const SCROLL_EVENT_LEN: usize = 20;
pub const KEY_CODE_EVENT_LEN: usize = 12;
pub const SYSTEM_CONTROL_LEN: usize = 2;

// ============================================================================
// Channel 6: ClipboardFile message types & constants
// ============================================================================

pub const MSG_CLIPBOARD_SET: u16 = 0x0601;
pub const MSG_FILE_START: u16 = 0x0610;
pub const MSG_FILE_CHUNK: u16 = 0x0611;
pub const MSG_FILE_FINISH: u16 = 0x0612;

pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;
pub const FILE_CHUNK_SIZE: usize = 64 * 1024;
pub const CLIPBOARD_HEADER_LEN: usize = 16;
pub const FILE_START_HEADER_LEN: usize = 48;
pub const FILE_CHUNK_HEADER_LEN: usize = 12;
pub const FILE_FINISH_LEN: usize = 5;

/// Deterministic 64-bit FNV-1a hash used for bidirectional clipboard echo suppression.
pub fn clipboard_text_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TouchAction {
    Down = 0,
    Up = 1,
    Move = 2,
    Cancel = 3,
    HoverMove = 4,
}

impl TryFrom<u8> for TouchAction {
    type Error = ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Down),
            1 => Ok(Self::Up),
            2 => Ok(Self::Move),
            3 => Ok(Self::Cancel),
            4 => Ok(Self::HoverMove),
            _ => Err(ProtoError::InvalidEnumValue {
                field: "TouchAction",
                value,
            }),
        }
    }
}

/// Fixed 28-byte LE layout:
/// `[action: u8, buttons: u8, pressure_q16: u16, pad_or_reserved: u32=0?, pointer_id: i64, ...]`
/// Exact layout matching `PROTOCOL.md` §7.1:
/// - `0`: `action: u8`
/// - `1`: `buttons: u8`
/// - `2..4`: `pressure_q16: u16`
/// - `4..12`: `pointer_id: i64`
/// - `12..16`: `norm_x: f32`
/// - `16..20`: `norm_y: f32`
/// - `20..24`: `display_id: u32`
/// - `24..28`: `reserved: u32` (0)
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchPointerEvent {
    pub action: TouchAction,
    pub buttons: u8,
    pub pressure_q16: u16,
    pub pointer_id: i64,
    pub norm_x: f32,
    pub norm_y: f32,
    pub display_id: u32,
}

impl TouchPointerEvent {
    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(TOUCH_POINTER_LEN);
        buf.put_u8(self.action as u8);
        buf.put_u8(self.buttons);
        buf.put_u16_le(self.pressure_q16);
        buf.put_i64_le(self.pointer_id);
        buf.put_f32_le(self.norm_x);
        buf.put_f32_le(self.norm_y);
        buf.put_u32_le(self.display_id);
        buf.put_u32_le(0);
        buf.freeze()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < TOUCH_POINTER_LEN {
            return Err(ProtoError::Truncated {
                expected: TOUCH_POINTER_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            action: TouchAction::try_from(bytes[0])?,
            buttons: bytes[1],
            pressure_q16: u16::from_le_bytes([bytes[2], bytes[3]]),
            pointer_id: i64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            norm_x: f32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            norm_y: f32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            display_id: u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
        })
    }
}

/// Fixed 20-byte LE layout:
/// `norm_x: f32, norm_y: f32, hscroll: f32, vscroll: f32, buttons: u32`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollEvent {
    pub norm_x: f32,
    pub norm_y: f32,
    pub hscroll: f32,
    pub vscroll: f32,
    pub buttons: u32,
}

impl ScrollEvent {
    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(SCROLL_EVENT_LEN);
        buf.put_f32_le(self.norm_x);
        buf.put_f32_le(self.norm_y);
        buf.put_f32_le(self.hscroll);
        buf.put_f32_le(self.vscroll);
        buf.put_u32_le(self.buttons);
        buf.freeze()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < SCROLL_EVENT_LEN {
            return Err(ProtoError::Truncated {
                expected: SCROLL_EVENT_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            norm_x: f32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            norm_y: f32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            hscroll: f32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            vscroll: f32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            buttons: u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyAction {
    Down = 0,
    Up = 1,
}

impl TryFrom<u8> for KeyAction {
    type Error = ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Down),
            1 => Ok(Self::Up),
            _ => Err(ProtoError::InvalidEnumValue {
                field: "KeyAction",
                value,
            }),
        }
    }
}

/// Fixed 12-byte LE layout (plus 4 trailing reserved bytes = 16 bytes on wire if needed;
/// decoder accepts `>= 12` bytes and encoder emits 16 bytes per `PROTOCOL.md` §7.1):
/// `action: u8, flags: u8, repeat: u16, android_keycode: u32, meta_state: u32, reserved: u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyCodeEvent {
    pub action: KeyAction,
    pub flags: u8,
    pub repeat: u16,
    pub android_keycode: u32,
    pub meta_state: u32,
}

impl KeyCodeEvent {
    pub const WIRE_LEN: usize = 16;

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(Self::WIRE_LEN);
        buf.put_u8(self.action as u8);
        buf.put_u8(self.flags);
        buf.put_u16_le(self.repeat);
        buf.put_u32_le(self.android_keycode);
        buf.put_u32_le(self.meta_state);
        buf.put_u32_le(0);
        buf.freeze()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < KEY_CODE_EVENT_LEN {
            return Err(ProtoError::Truncated {
                expected: KEY_CODE_EVENT_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            action: KeyAction::try_from(bytes[0])?,
            flags: bytes[1],
            repeat: u16::from_le_bytes([bytes[2], bytes[3]]),
            android_keycode: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            meta_state: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
        })
    }
}

/// Arbitrary UTF-8 text injection (Cyrillic, Unicode, emoji, ASCII).
/// Layout: `utf8_len: u16 LE` + `utf8_bytes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextInjectEvent {
    pub text: String,
}

impl TextInjectEvent {
    pub fn encode(&self) -> Result<Bytes, ProtoError> {
        let raw = self.text.as_bytes();
        if raw.len() > u16::MAX as usize {
            return Err(ProtoError::PayloadTooLarge(raw.len() as u32));
        }
        let mut buf = BytesMut::with_capacity(2 + raw.len());
        buf.put_u16_le(raw.len() as u16);
        buf.put_slice(raw);
        Ok(buf.freeze())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < 2 {
            return Err(ProtoError::Truncated {
                expected: 2,
                actual: bytes.len(),
            });
        }
        let len = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        if bytes.len() < 2 + len {
            return Err(ProtoError::Truncated {
                expected: 2 + len,
                actual: bytes.len(),
            });
        }
        let text = String::from_utf8(bytes[2..2 + len].to_vec()).map_err(|_| {
            ProtoError::InvalidEnumValue {
                field: "TextInjectEvent.utf8",
                value: 0,
            }
        })?;
        Ok(Self { text })
    }
}

/// Fixed 2-byte Android system control command (`opcode: u8`, `arg: u8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemControlEvent {
    Home,
    Back,
    AppSwitch,
    Power,
    VolumeUp,
    VolumeDown,
    ExpandNotificationPanel,
    ExpandSettingsPanel,
    CollapsePanels,
    RotateDevice,
    SetScreenPowerMode { off: bool },
    SetStayAwake { enabled: bool },
    RemoteDisconnect,
}

impl SystemControlEvent {
    pub fn encode(&self) -> Bytes {
        let (opcode, arg) = match *self {
            Self::Home => (1u8, 0u8),
            Self::Back => (2, 0),
            Self::AppSwitch => (3, 0),
            Self::Power => (4, 0),
            Self::VolumeUp => (5, 0),
            Self::VolumeDown => (6, 0),
            Self::ExpandNotificationPanel => (7, 0),
            Self::ExpandSettingsPanel => (8, 0),
            Self::CollapsePanels => (9, 0),
            Self::RotateDevice => (10, 0),
            Self::SetScreenPowerMode { off } => (11, u8::from(off)),
            Self::SetStayAwake { enabled } => (12, u8::from(enabled)),
            Self::RemoteDisconnect => (13, 0),
        };
        let mut buf = BytesMut::with_capacity(SYSTEM_CONTROL_LEN);
        buf.put_u8(opcode);
        buf.put_u8(arg);
        buf.freeze()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < SYSTEM_CONTROL_LEN {
            return Err(ProtoError::Truncated {
                expected: SYSTEM_CONTROL_LEN,
                actual: bytes.len(),
            });
        }
        let arg = bytes[1] != 0;
        match bytes[0] {
            1 => Ok(Self::Home),
            2 => Ok(Self::Back),
            3 => Ok(Self::AppSwitch),
            4 => Ok(Self::Power),
            5 => Ok(Self::VolumeUp),
            6 => Ok(Self::VolumeDown),
            7 => Ok(Self::ExpandNotificationPanel),
            8 => Ok(Self::ExpandSettingsPanel),
            9 => Ok(Self::CollapsePanels),
            10 => Ok(Self::RotateDevice),
            11 => Ok(Self::SetScreenPowerMode { off: arg }),
            12 => Ok(Self::SetStayAwake { enabled: arg }),
            13 => Ok(Self::RemoteDisconnect),
            other => Err(ProtoError::InvalidEnumValue {
                field: "SystemControlEvent.opcode",
                value: other,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ClipboardOrigin {
    Pc = 1,
    Android = 2,
}

impl TryFrom<u8> for ClipboardOrigin {
    type Error = ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Pc),
            2 => Ok(Self::Android),
            _ => Err(ProtoError::InvalidEnumValue {
                field: "ClipboardOrigin",
                value,
            }),
        }
    }
}

/// Bidirectional clipboard sync (`Channel 6`, `0x0601`).
/// Layout: `sequence_id: u64 LE, origin: u8, auto_paste: u8, reserved: u16, utf8_len: u32 LE, utf8_bytes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardSet {
    pub sequence_id: u64,
    pub origin: ClipboardOrigin,
    pub auto_paste: bool,
    pub text: String,
}

impl ClipboardSet {
    pub fn encode(&self) -> Result<Bytes, ProtoError> {
        let raw = self.text.as_bytes();
        if raw.len() > MAX_CLIPBOARD_BYTES {
            return Err(ProtoError::PayloadTooLarge(raw.len() as u32));
        }
        let mut buf = BytesMut::with_capacity(CLIPBOARD_HEADER_LEN + raw.len());
        buf.put_u64_le(self.sequence_id);
        buf.put_u8(self.origin as u8);
        buf.put_u8(u8::from(self.auto_paste));
        buf.put_u16_le(0);
        buf.put_u32_le(raw.len() as u32);
        buf.put_slice(raw);
        Ok(buf.freeze())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < CLIPBOARD_HEADER_LEN {
            return Err(ProtoError::Truncated {
                expected: CLIPBOARD_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        let sequence_id = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
        let origin = ClipboardOrigin::try_from(bytes[8])?;
        let auto_paste = bytes[9] != 0;
        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if len > MAX_CLIPBOARD_BYTES {
            return Err(ProtoError::PayloadTooLarge(len as u32));
        }
        if bytes.len() < CLIPBOARD_HEADER_LEN + len {
            return Err(ProtoError::Truncated {
                expected: CLIPBOARD_HEADER_LEN + len,
                actual: bytes.len(),
            });
        }
        let text = String::from_utf8(bytes[CLIPBOARD_HEADER_LEN..CLIPBOARD_HEADER_LEN + len].to_vec())
            .map_err(|_| ProtoError::InvalidEnumValue {
                field: "ClipboardSet.utf8",
                value: 0,
            })?;
        Ok(Self {
            sequence_id,
            origin,
            auto_paste,
            text,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FileTransferKind {
    Download = 1,
    ApkInstall = 2,
}

impl TryFrom<u8> for FileTransferKind {
    type Error = ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Download),
            2 => Ok(Self::ApkInstall),
            _ => Err(ProtoError::InvalidEnumValue {
                field: "FileTransferKind",
                value,
            }),
        }
    }
}

/// Starts a chunked file / `.apk` transfer in In-App Wi-Fi mode (`Channel 6`, `0x0610`).
/// Layout (48 B header + filename UTF-8):
/// `transfer_id: u32, kind: u8, reserved: u8, name_len: u16, total_size: u64, sha256: [u8; 32], filename`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStartPayload {
    pub transfer_id: u32,
    pub kind: FileTransferKind,
    pub total_size: u64,
    pub sha256: [u8; 32],
    pub filename: String,
}

impl FileStartPayload {
    pub fn encode(&self) -> Result<Bytes, ProtoError> {
        let name = self.filename.as_bytes();
        if name.len() > u16::MAX as usize {
            return Err(ProtoError::PayloadTooLarge(name.len() as u32));
        }
        let mut buf = BytesMut::with_capacity(FILE_START_HEADER_LEN + name.len());
        buf.put_u32_le(self.transfer_id);
        buf.put_u8(self.kind as u8);
        buf.put_u8(0);
        buf.put_u16_le(name.len() as u16);
        buf.put_u64_le(self.total_size);
        buf.put_slice(&self.sha256);
        buf.put_slice(name);
        Ok(buf.freeze())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < FILE_START_HEADER_LEN {
            return Err(ProtoError::Truncated {
                expected: FILE_START_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        let transfer_id = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let kind = FileTransferKind::try_from(bytes[4])?;
        let name_len = u16::from_le_bytes([bytes[6], bytes[7]]) as usize;
        let total_size = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&bytes[16..48]);
        if bytes.len() < FILE_START_HEADER_LEN + name_len {
            return Err(ProtoError::Truncated {
                expected: FILE_START_HEADER_LEN + name_len,
                actual: bytes.len(),
            });
        }
        let filename =
            String::from_utf8(bytes[FILE_START_HEADER_LEN..FILE_START_HEADER_LEN + name_len].to_vec())
                .map_err(|_| ProtoError::InvalidEnumValue {
                    field: "FileStartPayload.filename",
                    value: 0,
                })?;
        Ok(Self {
            transfer_id,
            kind,
            total_size,
            sha256,
            filename,
        })
    }
}

/// Carries a single chunk of file data (`Channel 6`, `0x0611`).
/// Layout: `transfer_id: u32, offset: u64, data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChunkPayload {
    pub transfer_id: u32,
    pub offset: u64,
    pub data: Bytes,
}

impl FileChunkPayload {
    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(FILE_CHUNK_HEADER_LEN + self.data.len());
        buf.put_u32_le(self.transfer_id);
        buf.put_u64_le(self.offset);
        buf.put_slice(&self.data);
        buf.freeze()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < FILE_CHUNK_HEADER_LEN {
            return Err(ProtoError::Truncated {
                expected: FILE_CHUNK_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            transfer_id: u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            offset: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            data: Bytes::copy_from_slice(&bytes[FILE_CHUNK_HEADER_LEN..]),
        })
    }
}

/// Signals completion or cancellation of a file transfer (`Channel 6`, `0x0612`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFinishPayload {
    pub transfer_id: u32,
    pub ok: bool,
}

impl FileFinishPayload {
    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(FILE_FINISH_LEN);
        buf.put_u32_le(self.transfer_id);
        buf.put_u8(u8::from(self.ok));
        buf.freeze()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < FILE_FINISH_LEN {
            return Err(ProtoError::Truncated {
                expected: FILE_FINISH_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            transfer_id: u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            ok: bytes[4] != 0,
        })
    }
}
