//! Session AEAD encryption (`X25519` + `HKDF-SHA256` + `ChaCha20-Poly1305`)
//! for `core-proto` v1 over Wi-Fi TCP.
//!
//! Wire layout of an encrypted frame (`flags & FrameFlags::ENCRYPTED != 0`):
//! - Header (16 bytes): standard `FrameHeader` with `ENCRYPTED` set and
//!   `payload_len = 8 + plaintext.len() + 16`.
//! - Payload:
//!   - Bytes `0..8`: monotonic per-direction `u64` counter (Little-Endian).
//!   - Bytes `8..payload_len-16`: `ChaCha20` ciphertext of the original payload.
//!   - Bytes `payload_len-16..payload_len`: `Poly1305` authentication tag (16 B).
//!
//! Nonce (12 bytes): `[dir_byte, channel_id, 0, 0, counter_le[0..8]]`.
//! AAD (12 bytes): first 12 bytes of encoded `FrameHeader` (magic, version,
//! channel, flags, msg_type, device_slot, seq).

use bytes::Bytes;
use chacha20poly1305::{
    aead::{AeadInPlace, KeyInit},
    ChaCha20Poly1305, Key, Nonce, Tag,
};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::frame::{ChannelId, Frame, FrameFlags, FrameHeader, ProtoError, HEADER_LEN, MAX_PAYLOAD_LEN};

pub const AEAD_NONCE_COUNTER_LEN: usize = 8;
pub const AEAD_TAG_LEN: usize = 16;
pub const ENCRYPTED_OVERHEAD: usize = AEAD_NONCE_COUNTER_LEN + AEAD_TAG_LEN; // 24 B

const HKDF_INFO: &[u8] = b"gubcam-v1-aead-keys";
const AUTH_PROOF_DOMAIN: &[u8] = b"gubcam-v1-auth-proof";
const DIR_CLIENT_TO_HOST: u8 = 1;
const DIR_HOST_TO_CLIENT: u8 = 2;

/// Incremental SHA-256 hasher re-exported from `core-proto` so host/client avoid
/// pulling duplicate `sha2` crate dependencies.
pub struct Sha256Digest(sha2::Sha256);

impl Sha256Digest {
    pub fn new() -> Self {
        use sha2::Digest;
        Self(sha2::Sha256::new())
    }

    pub fn update(&mut self, data: &[u8]) {
        use sha2::Digest;
        self.0.update(data);
    }

    pub fn finalize(self) -> [u8; 32] {
        use sha2::Digest;
        let d = self.0.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&d);
        out
    }
}

impl Default for Sha256Digest {
    fn default() -> Self {
        Self::new()
    }
}

/// Computes the handshake authentication proof binding a pairing token to both session nonces.
pub fn compute_auth_proof(token: &[u8], nonce_c: &[u8; 16], nonce_s: &[u8; 16]) -> [u8; 32] {
    use sha2::Digest;
    let mut hasher = Sha256::new();
    hasher.update(AUTH_PROOF_DOMAIN);
    hasher.update(token);
    hasher.update(nonce_c);
    hasher.update(nonce_s);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Constant-time verification of a peer's handshake authentication proof.
pub fn verify_auth_proof(
    proof: &[u8],
    token: &[u8],
    nonce_c: &[u8; 16],
    nonce_s: &[u8; 16],
) -> bool {
    if token.is_empty() || proof.len() != 32 {
        return false;
    }
    let expected = compute_auth_proof(token, nonce_c, nonce_s);
    let mut diff = 0u8;
    for (a, b) in proof.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRole {
    Client,
    Server,
}

/// Generates a 16-byte cryptographically secure random nonce.
pub fn random_nonce16() -> Result<[u8; 16], ProtoError> {
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).map_err(|e| ProtoError::Crypto(format!("getrandom: {e}")))?;
    Ok(nonce)
}

/// Ephemeral X25519 keypair used during Channel 0 handshake.
pub struct EphemeralKeypair {
    secret: StaticSecret,
    public: [u8; 32],
}

impl EphemeralKeypair {
    pub fn generate() -> Result<Self, ProtoError> {
        let mut sk_bytes = [0u8; 32];
        getrandom::getrandom(&mut sk_bytes)
            .map_err(|e| ProtoError::Crypto(format!("getrandom: {e}")))?;
        let secret = StaticSecret::from(sk_bytes);
        let public = PublicKey::from(&secret).to_bytes();
        Ok(Self { secret, public })
    }

    #[inline]
    pub fn public_bytes(&self) -> [u8; 32] {
        self.public
    }

    /// Completes X25519 key agreement and derives directional ChaCha20-Poly1305 ciphers.
    pub fn derive_session_cipher(
        &self,
        peer_public: &[u8; 32],
        nonce_c: &[u8; 16],
        nonce_s: &[u8; 16],
        role: SessionRole,
    ) -> Result<SessionCipher, ProtoError> {
        if peer_public.iter().all(|&b| b == 0) {
            return Err(ProtoError::Crypto(
                "peer X25519 public key is all zeros".to_string(),
            ));
        }

        let peer_pk = PublicKey::from(*peer_public);
        let shared = self.secret.diffie_hellman(&peer_pk);
        if shared.as_bytes().iter().all(|&b| b == 0) {
            return Err(ProtoError::Crypto(
                "X25519 shared secret is all zeros (low-order key)".to_string(),
            ));
        }

        let mut salt = [0u8; 32];
        salt[0..16].copy_from_slice(nonce_c);
        salt[16..32].copy_from_slice(nonce_s);

        // Bind both ephemeral X25519 public keys into HKDF info to prevent key-substitution attacks.
        let mut info = Vec::with_capacity(HKDF_INFO.len() + 64);
        info.extend_from_slice(HKDF_INFO);
        match role {
            SessionRole::Client => {
                info.extend_from_slice(&self.public);
                info.extend_from_slice(peer_public);
            }
            SessionRole::Server => {
                info.extend_from_slice(peer_public);
                info.extend_from_slice(&self.public);
            }
        }

        let hk = Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes());
        let mut okm = [0u8; 64];
        hk.expand(&info, &mut okm)
            .map_err(|_| ProtoError::Crypto("HKDF expand failed".to_string()))?;

        let (tx_key, rx_key, tx_dir, rx_dir) = match role {
            SessionRole::Client => (
                &okm[0..32],
                &okm[32..64],
                DIR_CLIENT_TO_HOST,
                DIR_HOST_TO_CLIENT,
            ),
            SessionRole::Server => (
                &okm[32..64],
                &okm[0..32],
                DIR_HOST_TO_CLIENT,
                DIR_CLIENT_TO_HOST,
            ),
        };

        let tx = TxCipher {
            cipher: ChaCha20Poly1305::new(Key::from_slice(tx_key)),
            dir: tx_dir,
            counter: 0,
        };
        let rx = RxCipher {
            cipher: ChaCha20Poly1305::new(Key::from_slice(rx_key)),
            dir: rx_dir,
            last_rx_counter: 0,
        };
        Ok(SessionCipher { tx, rx })
    }
}

pub struct SessionCipher {
    tx: TxCipher,
    rx: RxCipher,
}

impl SessionCipher {
    #[inline]
    pub fn split(self) -> (TxCipher, RxCipher) {
        (self.tx, self.rx)
    }
}

#[inline]
fn build_nonce(dir: u8, channel: ChannelId, counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[0] = dir;
    n[1] = channel as u8;
    n[4..12].copy_from_slice(&counter.to_le_bytes());
    *Nonce::from_slice(&n)
}

#[inline]
fn header_aad(header: &FrameHeader) -> [u8; 12] {
    let raw = header.encode();
    let mut aad = [0u8; 12];
    aad.copy_from_slice(&raw[0..12]);
    aad
}

/// Outbound AEAD cipher for one session direction.
pub struct TxCipher {
    cipher: ChaCha20Poly1305,
    dir: u8,
    counter: u64,
}

impl TxCipher {
    fn next_counter(&mut self) -> Result<u64, ProtoError> {
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or_else(|| ProtoError::Crypto("AEAD nonce counter exhausted".to_string()))?;
        Ok(self.counter)
    }

    /// Encrypts `frame` into a new `Frame` with `FrameFlags::ENCRYPTED` set.
    pub fn encrypt_frame(&mut self, frame: &Frame) -> Result<Frame, ProtoError> {
        let enc_len = frame
            .payload
            .len()
            .checked_add(ENCRYPTED_OVERHEAD)
            .ok_or(ProtoError::PayloadTooLarge(u32::MAX))?;
        let enc_len_u32: u32 = enc_len
            .try_into()
            .map_err(|_| ProtoError::PayloadTooLarge(u32::MAX))?;
        if enc_len_u32 > MAX_PAYLOAD_LEN {
            return Err(ProtoError::PayloadTooLarge(enc_len_u32));
        }

        let counter = self.next_counter()?;
        let enc_header = FrameHeader::new(
            frame.header.channel,
            frame.header.flags.with(FrameFlags::ENCRYPTED),
            frame.header.msg_type,
            frame.header.device_slot,
            frame.header.seq,
            enc_len_u32,
        );
        let nonce = build_nonce(self.dir, enc_header.channel, counter);
        let aad = header_aad(&enc_header);

        let mut buf = Vec::with_capacity(enc_len);
        buf.extend_from_slice(&counter.to_le_bytes());
        buf.extend_from_slice(&frame.payload);
        let tag = self
            .cipher
            .encrypt_in_place_detached(&nonce, &aad, &mut buf[AEAD_NONCE_COUNTER_LEN..])
            .map_err(|_| ProtoError::Crypto("AEAD encrypt failed".to_string()))?;
        buf.extend_from_slice(tag.as_slice());

        Ok(Frame {
            header: enc_header,
            payload: Bytes::from(buf),
        })
    }

    /// Encrypts `plaintext` directly into `out_wire` as
    /// `[16B encrypted FrameHeader | 8B counter_le | ciphertext | 16B tag]`
    /// reusing `out_wire`'s allocation.
    pub fn encrypt_into_wire(
        &mut self,
        header: &FrameHeader,
        plaintext: &[u8],
        out_wire: &mut Vec<u8>,
    ) -> Result<(), ProtoError> {
        let enc_len = plaintext
            .len()
            .checked_add(ENCRYPTED_OVERHEAD)
            .ok_or(ProtoError::PayloadTooLarge(u32::MAX))?;
        let enc_len_u32: u32 = enc_len
            .try_into()
            .map_err(|_| ProtoError::PayloadTooLarge(u32::MAX))?;
        if enc_len_u32 > MAX_PAYLOAD_LEN {
            return Err(ProtoError::PayloadTooLarge(enc_len_u32));
        }

        let counter = self.next_counter()?;
        let enc_header = FrameHeader::new(
            header.channel,
            header.flags.with(FrameFlags::ENCRYPTED),
            header.msg_type,
            header.device_slot,
            header.seq,
            enc_len_u32,
        );
        let nonce = build_nonce(self.dir, enc_header.channel, counter);
        let aad = header_aad(&enc_header);

        let total_wire = HEADER_LEN + enc_len;
        out_wire.clear();
        out_wire.reserve(total_wire);
        let mut hdr_bytes = [0u8; HEADER_LEN];
        enc_header.encode_into(&mut hdr_bytes);
        out_wire.extend_from_slice(&hdr_bytes);
        out_wire.extend_from_slice(&counter.to_le_bytes());
        let ct_start = out_wire.len();
        out_wire.extend_from_slice(plaintext);
        let tag = self
            .cipher
            .encrypt_in_place_detached(&nonce, &aad, &mut out_wire[ct_start..])
            .map_err(|_| ProtoError::Crypto("AEAD encrypt failed".to_string()))?;
        out_wire.extend_from_slice(tag.as_slice());
        Ok(())
    }
}

/// Inbound AEAD cipher with strict monotonic counter anti-replay protection.
pub struct RxCipher {
    cipher: ChaCha20Poly1305,
    dir: u8,
    last_rx_counter: u64,
}

impl RxCipher {
    /// Verifies and decrypts an incoming frame, stripping `FrameFlags::ENCRYPTED`.
    pub fn decrypt_frame(&mut self, frame: Frame) -> Result<Frame, ProtoError> {
        if !frame.header.flags.is_encrypted() {
            return Err(ProtoError::Crypto(
                "expected encrypted frame, got plaintext".to_string(),
            ));
        }
        if frame.payload.len() < ENCRYPTED_OVERHEAD {
            return Err(ProtoError::Crypto(format!(
                "encrypted payload too short ({} < {ENCRYPTED_OVERHEAD})",
                frame.payload.len()
            )));
        }

        let mut ctr_bytes = [0u8; AEAD_NONCE_COUNTER_LEN];
        ctr_bytes.copy_from_slice(&frame.payload[0..AEAD_NONCE_COUNTER_LEN]);
        let counter = u64::from_le_bytes(ctr_bytes);
        if counter <= self.last_rx_counter {
            return Err(ProtoError::Crypto(format!(
                "replayed or out-of-order AEAD counter ({counter} <= {})",
                self.last_rx_counter
            )));
        }

        let ct_end = frame.payload.len() - AEAD_TAG_LEN;
        let mut plaintext = frame.payload[AEAD_NONCE_COUNTER_LEN..ct_end].to_vec();
        let tag = Tag::from_slice(&frame.payload[ct_end..]);
        let nonce = build_nonce(self.dir, frame.header.channel, counter);
        let aad = header_aad(&frame.header);

        self.cipher
            .decrypt_in_place_detached(&nonce, &aad, &mut plaintext, tag)
            .map_err(|_| ProtoError::Crypto("AEAD authentication failed".to_string()))?;

        self.last_rx_counter = counter;
        let plain_flags = FrameFlags(frame.header.flags.0 & !FrameFlags::ENCRYPTED);
        let plain_header = FrameHeader::new(
            frame.header.channel,
            plain_flags,
            frame.header.msg_type,
            frame.header.device_slot,
            frame.header.seq,
            plaintext.len() as u32,
        );
        Ok(Frame {
            header: plain_header,
            payload: Bytes::from(plaintext),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::MSG_VIDEO_FRAME;

    fn make_pair() -> (TxCipher, RxCipher, TxCipher, RxCipher) {
        let client_kp = EphemeralKeypair::generate().unwrap();
        let server_kp = EphemeralKeypair::generate().unwrap();
        let nonce_c = random_nonce16().unwrap();
        let nonce_s = random_nonce16().unwrap();

        let (c_tx, c_rx) = client_kp
            .derive_session_cipher(&server_kp.public_bytes(), &nonce_c, &nonce_s, SessionRole::Client)
            .unwrap()
            .split();
        let (s_tx, s_rx) = server_kp
            .derive_session_cipher(&client_kp.public_bytes(), &nonce_c, &nonce_s, SessionRole::Server)
            .unwrap()
            .split();
        (c_tx, c_rx, s_tx, s_rx)
    }

    #[test]
    fn aead_roundtrip_both_directions_and_wire_path() {
        let (mut c_tx, mut c_rx, mut s_tx, mut s_rx) = make_pair();

        let orig = Frame::new(
            ChannelId::Control,
            FrameFlags(FrameFlags::ACK_REQ),
            0x0101,
            0,
            7,
            b"hello encrypted world".as_slice(),
        )
        .unwrap();
        let enc = c_tx.encrypt_frame(&orig).unwrap();
        assert!(enc.header.flags.is_encrypted());
        assert_eq!(enc.payload.len(), orig.payload.len() + ENCRYPTED_OVERHEAD);
        assert_ne!(&enc.payload[8..8 + orig.payload.len()], &orig.payload[..]);
        let dec = s_rx.decrypt_frame(enc).unwrap();
        assert_eq!(dec, orig);

        // Server -> Client direction
        let reply = Frame::new(
            ChannelId::Telemetry,
            FrameFlags::NONE,
            0x0502,
            0,
            3,
            b"pong".as_slice(),
        )
        .unwrap();
        let enc_r = s_tx.encrypt_frame(&reply).unwrap();
        assert_eq!(c_rx.decrypt_frame(enc_r).unwrap(), reply);

        // Fast encrypt_into_wire path
        let v_hdr = FrameHeader::new(ChannelId::Video, FrameFlags(FrameFlags::KEYFRAME), MSG_VIDEO_FRAME, 0, 9, 4);
        let mut wire = Vec::new();
        c_tx.encrypt_into_wire(&v_hdr, &[1, 2, 3, 4], &mut wire).unwrap();
        let mut hdr_arr = [0u8; HEADER_LEN];
        hdr_arr.copy_from_slice(&wire[0..HEADER_LEN]);
        let parsed_hdr = FrameHeader::decode_from(&hdr_arr).unwrap();
        assert!(parsed_hdr.flags.is_encrypted());
        let wire_frame = Frame {
            header: parsed_hdr,
            payload: Bytes::copy_from_slice(&wire[HEADER_LEN..]),
        };
        let dec_v = s_rx.decrypt_frame(wire_frame).unwrap();
        assert_eq!(&dec_v.payload[..], &[1, 2, 3, 4]);
        assert!(dec_v.header.flags.is_keyframe());
        assert!(!dec_v.header.flags.is_encrypted());
    }

    #[test]
    fn aead_rejects_tamper_aad_downgrade_and_replay() {
        let (mut c_tx, _, _, mut s_rx) = make_pair();
        let orig = Frame::new(ChannelId::Control, FrameFlags::NONE, 0x0111, 0, 1, b"secret".as_slice()).unwrap();
        let enc = c_tx.encrypt_frame(&orig).unwrap();

        // 1. Plaintext downgrade rejected
        assert!(s_rx.decrypt_frame(orig.clone()).is_err());

        // 2. Ciphertext tampering rejected
        let mut bad_ct = enc.clone();
        let mut b = bad_ct.payload.to_vec();
        b[10] ^= 0x01;
        bad_ct.payload = Bytes::from(b);
        assert!(s_rx.decrypt_frame(bad_ct).is_err());

        // 3. Header AAD tampering rejected (seq changed)
        let mut bad_hdr = enc.clone();
        bad_hdr.header.seq = 999;
        assert!(s_rx.decrypt_frame(bad_hdr).is_err());

        // 4. Valid frame decrypts, then replay is rejected
        assert_eq!(s_rx.decrypt_frame(enc.clone()).unwrap(), orig);
        assert!(s_rx.decrypt_frame(enc).is_err());
    }

    #[test]
    fn zero_peer_key_rejected() {
        let kp = EphemeralKeypair::generate().unwrap();
        let nc = random_nonce16().unwrap();
        let ns = random_nonce16().unwrap();
        assert!(kp.derive_session_cipher(&[0u8; 32], &nc, &ns, SessionRole::Client).is_err());
    }

    #[test]
    fn auth_proof_roundtrip_and_tamper_rejection() {
        let token = b"super-secret-qr-token";
        let nc = random_nonce16().unwrap();
        let ns = random_nonce16().unwrap();
        let proof = compute_auth_proof(token, &nc, &ns);
        assert!(verify_auth_proof(&proof, token, &nc, &ns));
        assert!(!verify_auth_proof(&proof, b"wrong-token", &nc, &ns));
        assert!(!verify_auth_proof(&proof, b"", &nc, &ns));
        assert!(!verify_auth_proof(&proof[..16], token, &nc, &ns));
        let mut bad = proof;
        bad[0] ^= 0x01;
        assert!(!verify_auth_proof(&bad, token, &nc, &ns));
    }
}
