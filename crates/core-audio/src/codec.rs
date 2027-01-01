//! Pure-Rust audio codec wrapper supporting PCM_S16LE and Opus (`opus-pure`, RFC 6716).

use opus_pure::{Application, OpusDecoder, OpusEncoder, MAX_PACKET_BYTES};

use crate::{AudioError, SAMPLE_RATE_HZ};

/// Maximum Opus frame duration at 48 kHz (120 ms).
const MAX_OPUS_FRAME_SAMPLES: usize = 5760;

/// Supported wire audio codec configurations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodecKind {
    /// Uncompressed signed 16-bit little-endian interleaved PCM.
    PcmS16Le,
    /// Opus at 48 kHz with target bitrate in bits per second.
    Opus { bitrate_bps: u32 },
}

fn validate_channels(channels: u8) -> Result<usize, AudioError> {
    match channels {
        1 | 2 => Ok(channels as usize),
        other => Err(AudioError::InvalidChannels(other)),
    }
}

fn validate_opus_frame_samples(frame_samples: usize) -> Result<usize, AudioError> {
    match frame_samples {
        120 | 240 | 480 | 960 | 1920 | 2880 => Ok(frame_samples),
        other => Err(AudioError::InvalidFrameSize(other)),
    }
}

enum EncoderBackend {
    PcmS16Le,
    Opus(Box<OpusEncoder>),
}

/// Encodes interleaved `i16` PCM frames into PCM_S16LE or Opus packets.
pub struct AudioEncoder {
    backend: EncoderBackend,
    channels: usize,
    frame_samples: usize,
    packet_scratch: Vec<u8>,
}

impl AudioEncoder {
    /// Creates a new encoder for 48 kHz audio with the given channel count and frame size.
    pub fn new(
        codec: AudioCodecKind,
        channels: u8,
        frame_samples: usize,
    ) -> Result<Self, AudioError> {
        let ch = validate_channels(channels)?;
        if frame_samples == 0 {
            return Err(AudioError::InvalidFrameSize(frame_samples));
        }

        let backend = match codec {
            AudioCodecKind::PcmS16Le => EncoderBackend::PcmS16Le,
            AudioCodecKind::Opus { bitrate_bps } => {
                validate_opus_frame_samples(frame_samples)?;
                let bitrate_i32 = i32::try_from(bitrate_bps)
                    .ok()
                    .filter(|&b| b > 0)
                    .ok_or(AudioError::InvalidBitrate(bitrate_bps))?;
                let application = if frame_samples <= 240 {
                    Application::RestrictedLowDelay
                } else {
                    Application::Voip
                };

                let mut encoder = OpusEncoder::new(SAMPLE_RATE_HZ as i32, ch, application)
                    .map_err(|e| AudioError::CodecInit(format!("{e}")))?;
                encoder.bitrate_bps = bitrate_i32;
                EncoderBackend::Opus(Box::new(encoder))
            }
        };

        Ok(Self {
            backend,
            channels: ch,
            frame_samples,
            packet_scratch: vec![0u8; MAX_PACKET_BYTES],
        })
    }

    /// Encodes exactly `frame_samples * channels` interleaved `i16` samples.
    pub fn encode_i16(&mut self, pcm: &[i16]) -> Result<Vec<u8>, AudioError> {
        let expected = self
            .frame_samples
            .checked_mul(self.channels)
            .ok_or(AudioError::InvalidFrameSize(self.frame_samples))?;
        if pcm.len() != expected {
            return Err(AudioError::InvalidInputLength {
                expected,
                actual: pcm.len(),
            });
        }

        match &mut self.backend {
            EncoderBackend::PcmS16Le => {
                let mut out = Vec::with_capacity(pcm.len() * 2);
                for &sample in pcm {
                    out.extend_from_slice(&sample.to_le_bytes());
                }
                Ok(out)
            }
            EncoderBackend::Opus(encoder) => {
                let n = encoder
                    .encode_s16(pcm, self.frame_samples, &mut self.packet_scratch)
                    .map_err(|e| AudioError::CodecEncode(format!("{e}")))?;
                Ok(self.packet_scratch[..n].to_vec())
            }
        }
    }
}

enum DecoderBackend {
    PcmS16Le,
    Opus(Box<OpusDecoder>),
}

/// Decodes PCM_S16LE or Opus packets into normalized `f32` samples in `[-1.0, 1.0]`.
pub struct AudioDecoder {
    backend: DecoderBackend,
    channels: usize,
    frame_samples: usize,
    scratch: Vec<f32>,
}

impl AudioDecoder {
    /// Creates a new decoder for 48 kHz audio with the given channel count and frame size.
    pub fn new(
        codec: AudioCodecKind,
        channels: u8,
        frame_samples: usize,
    ) -> Result<Self, AudioError> {
        let ch = validate_channels(channels)?;
        if frame_samples == 0 || frame_samples > MAX_OPUS_FRAME_SAMPLES {
            return Err(AudioError::InvalidFrameSize(frame_samples));
        }

        let (backend, scratch_len) = match codec {
            AudioCodecKind::PcmS16Le => (DecoderBackend::PcmS16Le, 0),
            AudioCodecKind::Opus { .. } => {
                validate_opus_frame_samples(frame_samples)?;
                let decoder = OpusDecoder::new(SAMPLE_RATE_HZ as i32, ch)
                    .map_err(|e| AudioError::CodecInit(format!("{e}")))?;
                // Size scratch to RFC 6716 max (120 ms = 5760 samples/ch) so valid longer
                // Opus packets arriving after negotiation never fail with buffer-too-small.
                (DecoderBackend::Opus(Box::new(decoder)), MAX_OPUS_FRAME_SAMPLES * ch)
            }
        };

        Ok(Self {
            backend,
            channels: ch,
            frame_samples,
            scratch: vec![0.0_f32; scratch_len],
        })
    }

    /// Decodes a packet into `out_unit` (overwriting its contents) and returns frames per channel.
    pub fn decode_to_f32_unit(
        &mut self,
        packet: &[u8],
        out_unit: &mut Vec<f32>,
    ) -> Result<usize, AudioError> {
        out_unit.clear();
        if packet.is_empty() {
            return Ok(0);
        }
        match &mut self.backend {
            DecoderBackend::PcmS16Le => {
                if packet.len() % (2 * self.channels) != 0 {
                    return Err(AudioError::CodecDecode(format!(
                        "PCM byte length {} is not aligned to {} channels * 2 bytes",
                        packet.len(),
                        self.channels
                    )));
                }
                let sample_count = packet.len() / 2;
                out_unit.reserve(sample_count);
                for chunk in packet.chunks_exact(2) {
                    let sample = i16::from_le_bytes([chunk[0], chunk[1]]);
                    out_unit.push(f32::from(sample) / 32_768.0);
                }
                Ok(sample_count / self.channels)
            }
            DecoderBackend::Opus(decoder) => {
                let needed = MAX_OPUS_FRAME_SAMPLES * self.channels;
                if self.scratch.len() < needed {
                    self.scratch.resize(needed, 0.0);
                }
                let decoded_frames = decoder
                    .decode(packet, MAX_OPUS_FRAME_SAMPLES, &mut self.scratch[..needed])
                    .map_err(|e| AudioError::CodecDecode(format!("{e}")))?;
                out_unit.extend_from_slice(&self.scratch[..decoded_frames * self.channels]);
                Ok(decoded_frames)
            }
        }
    }

    /// Generates packet-loss concealment audio (Opus PLC or silence for PCM) into `out_unit`.
    pub fn decode_plc_to_f32_unit(
        &mut self,
        out_unit: &mut Vec<f32>,
    ) -> Result<usize, AudioError> {
        out_unit.clear();
        match &mut self.backend {
            DecoderBackend::PcmS16Le => {
                let samples = self.frame_samples * self.channels;
                out_unit.resize(samples, 0.0);
                Ok(self.frame_samples)
            }
            DecoderBackend::Opus(decoder) => {
                let needed = self.frame_samples * self.channels;
                if self.scratch.len() < needed {
                    self.scratch.resize(needed, 0.0);
                }
                // Empty slice signals a lost packet and triggers RFC 6716 PLC.
                let decoded_frames = decoder
                    .decode(&[], self.frame_samples, &mut self.scratch[..needed])
                    .map_err(|e| AudioError::CodecDecode(format!("{e}")))?;
                out_unit.extend_from_slice(&self.scratch[..decoded_frames * self.channels]);
                Ok(decoded_frames)
            }
        }
    }
}
