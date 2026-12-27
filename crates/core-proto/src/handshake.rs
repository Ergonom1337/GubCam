//! Handshake and authentication messages for Channel 0 per PROTOCOL.md §2.

use serde::{Deserialize, Serialize};

pub const MSG_CLIENT_HELLO: u16 = 0x0001;
pub const MSG_SERVER_HELLO: u16 = 0x0002;
pub const MSG_CLIENT_AUTH: u16 = 0x0003;
pub const MSG_SERVER_AUTH_ACK: u16 = 0x0004;
pub const MSG_PING: u16 = 0x0010;
pub const MSG_PONG: u16 = 0x0011;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum TransportKind {
    UsbAdb = 1,
    WifiTcp = 2,
    WifiUdpMedia = 3,
    LoopbackTest = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum AuthMode {
    UsbTrusted = 0,
    QrToken = 1,
    Pin6 = 2,
    PairedKey = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum HandshakeStatus {
    Ok = 0,
    ErrBadPin = 1,
    ErrExpiredQr = 2,
    ErrVersionMismatch = 3,
    ErrUnauthorized = 4,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHello {
    pub proto_ver: u16,
    pub device_uuid: String,
    pub device_name: String,
    pub transport_kind: TransportKind,
    pub client_eph_x25519_pk: [u8; 32],
    pub nonce_c: [u8; 16],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerHello {
    pub host_uuid: String,
    pub host_name: String,
    pub auth_mode: AuthMode,
    pub host_eph_x25519_pk: [u8; 32],
    pub nonce_s: [u8; 16],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientAuth {
    pub auth_proof: Vec<u8>,
    pub initial_mode: u8,
    pub capabilities_summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerAuthAck {
    pub status: HandshakeStatus,
    pub issued_long_term_pair_token: Option<Vec<u8>>,
    pub max_bitrate_kbps: u32,
}
