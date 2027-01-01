//! Pure-Rust audio DSP, codec, jitter buffer, and metering pipeline for GubCam.

mod codec;
mod dsp;
mod jitter;
mod meter;

pub use codec::{AudioCodecKind, AudioDecoder, AudioEncoder};
pub use dsp::{AudioDspChain, DspConfig};
pub use jitter::AudioJitterBuffer;
pub use meter::{compute_pcm_peak_dbfs_x100, VuMeterSnapshot};

/// Canonical audio sample rate used across the entire pipeline (48 kHz).
pub const SAMPLE_RATE_HZ: u32 = 48_000;

/// Exact frame size required by RNNoise at 48 kHz (10 ms).
pub const RNNOISE_FRAME_SAMPLES: usize = 480;

/// Default 20 ms frame length at 48 kHz (960 samples).
pub fn default_frame_samples_20ms() -> usize {
    (SAMPLE_RATE_HZ as usize) / 50
}

/// Errors returned by audio codec setup, encoding, or decoding.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("invalid audio channel count: {0} (expected 1 or 2)")]
    InvalidChannels(u8),
    #[error("invalid audio frame size: {0} samples")]
    InvalidFrameSize(usize),
    #[error("invalid audio bitrate: {0} bps")]
    InvalidBitrate(u32),
    #[error("invalid PCM input length: expected {expected} samples, got {actual}")]
    InvalidInputLength { expected: usize, actual: usize },
    #[error("codec initialization failed: {0}")]
    CodecInit(String),
    #[error("codec encode failed: {0}")]
    CodecEncode(String),
    #[error("codec decode failed: {0}")]
    CodecDecode(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn sine_i16(len: usize, freq_hz: f32, amp: f32) -> Vec<i16> {
        (0..len)
            .map(|i| {
                let s = (TAU * freq_hz * i as f32 / SAMPLE_RATE_HZ as f32).sin() * amp;
                (s * 32_767.0).clamp(-32_768.0, 32_767.0) as i16
            })
            .collect()
    }

    fn sine_f32(len: usize, freq_hz: f32, amp: f32) -> Vec<f32> {
        (0..len)
            .map(|i| (TAU * freq_hz * i as f32 / SAMPLE_RATE_HZ as f32).sin() * amp)
            .collect()
    }

    #[test]
    fn frame_size_20ms_at_48khz() {
        assert_eq!(default_frame_samples_20ms(), 960);
        assert_eq!(RNNOISE_FRAME_SAMPLES, 480);
    }

    #[test]
    fn pcm_codec_round_trip_and_plc() {
        let mut enc = AudioEncoder::new(AudioCodecKind::PcmS16Le, 1, 480).unwrap();
        let mut dec = AudioDecoder::new(AudioCodecKind::PcmS16Le, 1, 480).unwrap();
        let input = sine_i16(480, 440.0, 0.5);

        let pkt = enc.encode_i16(&input).unwrap();
        assert_eq!(pkt.len(), 960);

        let mut out = Vec::new();
        let decoded = dec.decode_to_f32_unit(&pkt, &mut out).unwrap();
        assert_eq!(decoded, 480);
        assert_eq!(out.len(), 480);

        let max_err = input
            .iter()
            .zip(out.iter())
            .map(|(&s, &f)| ((s as f32 / 32_768.0) - f).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_err < 1.0e-6);

        let plc_frames = dec.decode_plc_to_f32_unit(&mut out).unwrap();
        assert_eq!(plc_frames, 480);
        assert!(out.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn opus_round_trip_5ms_10ms_20ms_and_plc() {
        for &frame_samples in &[240_usize, 480, 960] {
            let codec = AudioCodecKind::Opus { bitrate_bps: 32_000 };
            let mut enc = AudioEncoder::new(codec, 1, frame_samples).unwrap();
            let mut dec = AudioDecoder::new(codec, 1, frame_samples).unwrap();
            let mut out = Vec::new();

            let mut last_energy = 0.0_f32;
            for frame_idx in 0..5 {
                let pcm: Vec<i16> = (0..frame_samples)
                    .map(|i| {
                        let t = (frame_idx * frame_samples + i) as f32 / SAMPLE_RATE_HZ as f32;
                        ((TAU * 440.0 * t).sin() * 0.5 * 32_767.0) as i16
                    })
                    .collect();
                let pkt = enc.encode_i16(&pcm).unwrap();
                assert!(!pkt.is_empty());

                let decoded = dec.decode_to_f32_unit(&pkt, &mut out).unwrap();
                assert_eq!(decoded, frame_samples);
                assert_eq!(out.len(), frame_samples);
                assert!(out.iter().all(|&x| x.is_finite() && x.abs() <= 1.5));
                last_energy = out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32;
            }
            assert!(
                last_energy > 1.0e-4,
                "expected non-silent decoded Opus audio for frame_samples={frame_samples}"
            );

            let plc_frames = dec.decode_plc_to_f32_unit(&mut out).unwrap();
            assert_eq!(plc_frames, frame_samples);
            assert_eq!(out.len(), frame_samples);
            assert!(out.iter().all(|&x| x.is_finite()));
        }
    }

    #[test]
    fn rnnoise_first_frame_is_silenced_and_buffers_arbitrary_chunks() {
        let mut cfg = DspConfig::default();
        cfg.rnnoise_enabled = true;
        cfg.noise_gate_enabled = false;
        let mut chain = AudioDspChain::new(cfg);
        let mut out = Vec::new();

        // Feed fewer than 480 samples: must buffer with zero output.
        let chunk_a = sine_f32(200, 440.0, 0.5);
        chain.process_mono_unit_into(&chunk_a, &mut out);
        assert!(out.is_empty());

        // Complete the first 480-sample frame: output must be silenced to hide fade-in click.
        let chunk_b = sine_f32(280, 440.0, 0.5);
        let meter_first = chain.process_mono_unit_into(&chunk_b, &mut out);
        assert_eq!(out.len(), RNNOISE_FRAME_SAMPLES);
        assert!(out.iter().all(|&s| s == 0.0));
        assert_eq!(meter_first.peak_dbfs, -96.0);

        // Subsequent frames should emit processed audio without NaNs.
        let next = sine_f32(RNNOISE_FRAME_SAMPLES * 2, 440.0, 0.5);
        let meter_next = chain.process_mono_unit_into(&next, &mut out);
        assert_eq!(out.len(), RNNOISE_FRAME_SAMPLES * 2);
        assert!(out.iter().all(|&s| s.is_finite() && s.abs() <= 0.999));
        assert!(meter_next.peak_dbfs >= -96.0 && meter_next.peak_dbfs <= 0.0);
    }

    #[test]
    fn noise_gate_closes_on_silence_and_opens_on_signal() {
        let mut cfg = DspConfig::default();
        cfg.rnnoise_enabled = false;
        cfg.noise_gate_enabled = true;
        cfg.vad_threshold = 0.5;
        let mut chain = AudioDspChain::new(cfg);
        let mut out = Vec::new();

        let silence = vec![0.0_f32; 960];
        let m_sil = chain.process_mono_unit_into(&silence, &mut out);
        assert!(!m_sil.gate_open);
        assert_eq!(m_sil.peak_dbfs, -96.0);

        let loud = sine_f32(960, 440.0, 0.5);
        let m_loud = chain.process_mono_unit_into(&loud, &mut out);
        assert!(m_loud.gate_open);
        assert!(m_loud.peak_dbfs > -20.0);
    }

    #[test]
    fn gain_limiter_and_mute_behave_as_specified() {
        let mut cfg = DspConfig {
            rnnoise_enabled: false,
            noise_gate_enabled: false,
            vad_threshold: 0.35,
            gain_db: 24.0,
            limiter_enabled: true,
            aec_enabled: false,
            muted: false,
        };
        let mut chain = AudioDspChain::new(cfg);
        let mut out = Vec::new();

        let input = sine_f32(960, 440.0, 0.8);
        let meter_limited = chain.process_mono_unit_into(&input, &mut out);
        assert!(meter_limited.clipped);
        let max_abs = out.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        // -0.5 dBFS ceiling is ~0.94406086
        assert!(max_abs <= 0.944_1, "limiter exceeded -0.5 dBFS: {max_abs}");

        // Config clamping check.
        cfg.gain_db = 999.0;
        cfg.vad_threshold = 5.0;
        chain.set_config(cfg);
        assert_eq!(chain.config().gain_db, 24.0);
        assert_eq!(chain.config().vad_threshold, 0.95);

        // Mute fade reaches exact silence within 5 ms (240 samples).
        cfg.muted = true;
        chain.set_config(cfg);
        let m_muted = chain.process_mono_unit_into(&input, &mut out);
        assert_eq!(out[out.len() - 1], 0.0);
        assert!(m_muted.peak_dbfs <= 0.0);

        // Limiter disabled still hard-clamps to [-0.999, 0.999].
        cfg.muted = false;
        cfg.limiter_enabled = false;
        chain.set_config(cfg);
        let m_hard = chain.process_mono_unit_into(&input, &mut out);
        assert!(m_hard.clipped);
        let max_hard = out.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(max_hard <= 0.999_01);
    }

    #[test]
    fn vu_meter_pcm_peak_dbfs_x100() {
        assert_eq!(compute_pcm_peak_dbfs_x100(&[]), -9600);
        assert_eq!(compute_pcm_peak_dbfs_x100(&[0, 0, 0]), -9600);
        assert_eq!(compute_pcm_peak_dbfs_x100(&[i16::MIN]), 0);
        let half = compute_pcm_peak_dbfs_x100(&[16_384]);
        assert!((half - (-602)).abs() <= 2, "expected ~-602, got {half}");
    }

    #[test]
    fn jitter_buffer_prebuffer_overrun_and_underrun() {
        // 4800 capacity (100 ms), 20 ms pre-buffer target (960 samples).
        let mut jb = AudioJitterBuffer::new(4800, 20);
        let mut out = vec![1.0_f32; 480];

        // Cold start: below target latency -> outputs silence, 0 real samples, no underrun yet.
        jb.push_samples(&vec![0.25_f32; 480]);
        assert!((jb.buffered_ms() - 10.0).abs() < 0.01);
        assert_eq!(jb.pop_samples(&mut out), 0);
        assert!(out.iter().all(|&s| s == 0.0));
        assert_eq!(jb.underrun_count(), 0);

        // Reach target latency (960 samples total) -> playback starts.
        jb.push_samples(&vec![0.5_f32; 480]);
        assert_eq!(jb.pop_samples(&mut out), 480);
        assert!(out.iter().all(|&s| (s - 0.25).abs() < 1.0e-6));

        // Drain remaining 480 samples.
        assert_eq!(jb.pop_samples(&mut out), 480);
        assert!(out.iter().all(|&s| (s - 0.5).abs() < 1.0e-6));

        // Next pop underruns -> zero-fills and increments underrun_count.
        assert_eq!(jb.pop_samples(&mut out), 0);
        assert!(out.iter().all(|&s| s == 0.0));
        assert_eq!(jb.underrun_count(), 1);

        // Overrun: pushing more than capacity drops oldest and preserves newest.
        jb.clear();
        let ramp: Vec<f32> = (0..6000).map(|i| i as f32).collect();
        jb.push_samples(&ramp);
        assert!((jb.buffered_ms() - 100.0).abs() < 0.01);
        let mut drained = vec![0.0_f32; 4800];
        assert_eq!(jb.pop_samples(&mut drained), 4800);
        assert_eq!(drained[0], 1200.0);
        assert_eq!(drained[4799], 5999.0);
    }

    #[test]
    fn opus_empty_packet_does_not_emit_120ms_plc_burst() {
        let mut dec = AudioDecoder::new(AudioCodecKind::Opus { bitrate_bps: 64_000 }, 1, 480)
            .expect("opus dec");
        let mut out = vec![1.0_f32; 16];
        let frames = dec
            .decode_to_f32_unit(&[], &mut out)
            .expect("empty packet should succeed cleanly");
        assert_eq!(frames, 0);
        assert!(out.is_empty());
    }

    #[test]
    fn noise_gate_closes_when_vad_threshold_below_hysteresis() {
        let cfg = DspConfig {
            rnnoise_enabled: false,
            noise_gate_enabled: true,
            vad_threshold: 0.05,
            gain_db: 0.0,
            limiter_enabled: false,
            aec_enabled: false,
            muted: false,
        };
        let mut chain = AudioDspChain::new(cfg);
        let loud = vec![0.4_f32; RNNOISE_FRAME_SAMPLES];
        let mut out = vec![0.0_f32; RNNOISE_FRAME_SAMPLES];
        for _ in 0..8 {
            chain.process_mono_unit_into(&loud, &mut out);
        }
        let open_rms = out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32;
        assert!(open_rms > 0.01, "gate should open on loud input, got {open_rms}");

        // Feed quiet non-zero signal below half threshold (0.025) so vad_prob falls near 0.
        let quiet = vec![0.0005_f32; RNNOISE_FRAME_SAMPLES];
        for _ in 0..80 {
            chain.process_mono_unit_into(&quiet, &mut out);
        }
        let closed_peak = out.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(
            closed_peak < 1.0e-5,
            "gate must close on silence when vad_threshold=0.05, got peak {closed_peak}"
        );
    }

    #[test]
    fn muted_zero_feed_drains_dsp_without_nan_or_clicks() {
        let mut cfg = DspConfig {
            rnnoise_enabled: true,
            noise_gate_enabled: true,
            vad_threshold: 0.2,
            gain_db: 6.0,
            limiter_enabled: true,
            aec_enabled: false,
            muted: false,
        };
        let mut chain = AudioDspChain::new(cfg);
        let mut out = Vec::new();

        // Warm up RNNoise + gate + limiter with loud 440 Hz speech-level sine.
        let loud = sine_f32(RNNOISE_FRAME_SAMPLES, 440.0, 0.7);
        for _ in 0..8 {
            let m = chain.process_mono_unit_into(&loud, &mut out);
            assert!(out.iter().all(|s| s.is_finite()));
            assert!(m.peak_dbfs.is_finite());
        }

        // Mute and feed exact zeros (mirrors Windows net.rs RemoteMuteChanged zero-feed path).
        cfg.muted = true;
        chain.set_config(cfg);
        let zeros = vec![0.0_f32; RNNOISE_FRAME_SAMPLES];
        let mut prev_peak = f32::INFINITY;
        for step in 0..10 {
            let m = chain.process_mono_unit_into(&zeros, &mut out);
            assert_eq!(out.len(), RNNOISE_FRAME_SAMPLES);
            assert!(out.iter().all(|s| s.is_finite()), "NaN/Inf on muted drain step {step}");
            let frame_peak = out.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
            assert!(
                frame_peak <= prev_peak + 1.0e-4,
                "muted drain must decay without clicks: step={step} prev={prev_peak} cur={frame_peak}"
            );
            prev_peak = frame_peak;
            assert!(m.peak_dbfs.is_finite());
            if step >= 2 {
                assert_eq!(frame_peak, 0.0, "muted zero feed must reach exact silence by step {step}");
            }
        }
    }
}
