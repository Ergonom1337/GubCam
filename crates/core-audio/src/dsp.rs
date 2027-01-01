//! Real-time mono audio DSP chain: RNNoise, VAD/noise gate, residual AEC, gain, limiter, mute.

use nnnoiseless::DenoiseState;

use crate::meter::{compute_peak_and_rms, db_to_linear, linear_to_dbfs, VuMeterSnapshot};
use crate::{RNNOISE_FRAME_SAMPLES, SAMPLE_RATE_HZ};

/// Scale factor converting normalized `[-1.0, 1.0]` samples to RNNoise's `[-32768.0, 32767.0]`.
const RNNOISE_SCALE: f32 = 32_768.0;
const RNNOISE_MIN: f32 = -32_768.0;
const RNNOISE_MAX: f32 = 32_767.0;

/// Limiter soft-knee start (`-3.5 dBFS`) and ceiling (`-0.5 dBFS`).
const LIMITER_KNEE_START: f32 = 0.668_343_9;
const LIMITER_CEILING: f32 = 0.944_060_86;

/// Final hard safety clamp to prevent digital wrap/overflow downstream.
const HARD_CLAMP: f32 = 0.999;

/// Noise gate timing constants at 48 kHz.
const GATE_ATTACK_MS: f32 = 2.0;
const GATE_HOLD_MS: f32 = 120.0;
const GATE_RELEASE_MS: f32 = 60.0;
const GATE_HYSTERESIS: f32 = 0.10;

/// Gain smoothing and mute fade constants at 48 kHz.
const GAIN_SMOOTH_MS: f32 = 2.0;
const MUTE_FADE_MS: f32 = 5.0;

const MIN_GAIN_DB: f32 = -20.0;
const MAX_GAIN_DB: f32 = 24.0;
const MIN_VAD_THRESHOLD: f32 = 0.0;
const MAX_VAD_THRESHOLD: f32 = 0.95;

/// User-tunable DSP chain parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DspConfig {
    /// Enables RNNoise neural noise suppression (adds 10 ms frame buffering).
    pub rnnoise_enabled: bool,
    /// Enables VAD-driven noise gate with hysteresis and smooth envelopes.
    pub noise_gate_enabled: bool,
    /// VAD threshold in `[0.0, 0.95]` used to open the noise gate.
    pub vad_threshold: f32,
    /// Output makeup gain in decibels, clamped to `[-20.0, 24.0]`.
    pub gain_db: f32,
    /// Enables soft-knee peak limiting targeting `-0.5 dBFS`.
    pub limiter_enabled: bool,
    /// Enables lightweight far-end energy-based residual echo attenuation.
    pub aec_enabled: bool,
    /// Smoothly fades output to silence when true.
    pub muted: bool,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            rnnoise_enabled: true,
            noise_gate_enabled: true,
            vad_threshold: 0.35,
            gain_db: 0.0,
            limiter_enabled: true,
            aec_enabled: false,
            muted: false,
        }
    }
}

#[inline]
fn sanitize_config(mut config: DspConfig) -> DspConfig {
    config.gain_db = if config.gain_db.is_finite() {
        config.gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB)
    } else {
        0.0
    };
    config.vad_threshold = if config.vad_threshold.is_finite() {
        config.vad_threshold.clamp(MIN_VAD_THRESHOLD, MAX_VAD_THRESHOLD)
    } else {
        0.35
    };
    config
}

#[inline]
fn one_pole_alpha(time_ms: f32) -> f32 {
    let samples = (time_ms * 0.001 * SAMPLE_RATE_HZ as f32).max(1.0);
    1.0 - (-1.0 / samples).exp()
}

/// Real-time mono DSP pipeline operating on normalized `[-1.0, 1.0]` `f32` audio at 48 kHz.
pub struct AudioDspChain {
    config: DspConfig,
    rnnoise: Box<DenoiseState<'static>>,
    rnnoise_in_buf: Vec<f32>,
    rnnoise_discard_first: bool,
    gate_open: bool,
    gate_hold_remaining: usize,
    gate_hold_max: usize,
    gate_gain: f32,
    gate_attack_alpha: f32,
    gate_release_alpha: f32,
    smoothed_gain: f32,
    gain_alpha: f32,
    mute_gain: f32,
    mute_step: f32,
    far_end_rms: f32,
    last_meter: VuMeterSnapshot,
}

impl AudioDspChain {
    /// Creates a new DSP chain initialized with `config`.
    pub fn new(config: DspConfig) -> Self {
        let config = sanitize_config(config);
        let gate_hold_max = ((GATE_HOLD_MS * 0.001) * SAMPLE_RATE_HZ as f32).round() as usize;
        let mute_samples = ((MUTE_FADE_MS * 0.001) * SAMPLE_RATE_HZ as f32).max(1.0);

        Self {
            config,
            rnnoise: DenoiseState::new(),
            rnnoise_in_buf: Vec::with_capacity(RNNOISE_FRAME_SAMPLES * 2),
            rnnoise_discard_first: true,
            gate_open: false,
            gate_hold_remaining: 0,
            gate_hold_max,
            gate_gain: if config.noise_gate_enabled { 0.0 } else { 1.0 },
            gate_attack_alpha: one_pole_alpha(GATE_ATTACK_MS),
            gate_release_alpha: one_pole_alpha(GATE_RELEASE_MS),
            smoothed_gain: db_to_linear(config.gain_db),
            gain_alpha: one_pole_alpha(GAIN_SMOOTH_MS),
            mute_gain: if config.muted { 0.0 } else { 1.0 },
            mute_step: 1.0 / mute_samples,
            far_end_rms: 0.0,
            last_meter: VuMeterSnapshot::default(),
        }
    }

    /// Updates DSP parameters immediately, clamping out-of-range values.
    pub fn set_config(&mut self, config: DspConfig) {
        let was_rnnoise = self.config.rnnoise_enabled;
        let sanitized = sanitize_config(config);
        if sanitized.rnnoise_enabled && !was_rnnoise {
            self.rnnoise_in_buf.clear();
        }
        self.config = sanitized;
    }

    /// Returns the active (sanitized) DSP configuration.
    pub fn config(&self) -> DspConfig {
        self.config
    }

    /// Feeds far-end playback samples (normalized `[-1.0, 1.0]`) for residual AEC attenuation.
    pub fn feed_far_end_reference(&mut self, samples_unit: &[f32]) {
        if samples_unit.is_empty() {
            return;
        }
        let (_, rms) = compute_peak_and_rms(samples_unit);
        if rms > self.far_end_rms {
            self.far_end_rms = rms;
        } else {
            self.far_end_rms = self.far_end_rms * 0.85 + rms * 0.15;
        }
    }

    /// Processes an arbitrary-length slice of mono `[-1.0, 1.0]` samples into `output_unit`.
    ///
    /// `output_unit` is cleared before writing. When `rnnoise_enabled` is true, input is
    /// buffered into exact 480-sample (10 ms) frames; if fewer than 480 samples are available
    /// yet, `output_unit` remains empty and the previous meter snapshot is returned.
    pub fn process_mono_unit_into(
        &mut self,
        input_unit: &[f32],
        output_unit: &mut Vec<f32>,
    ) -> VuMeterSnapshot {
        output_unit.clear();

        if self.config.rnnoise_enabled {
            self.rnnoise_in_buf.extend_from_slice(input_unit);
            let num_frames = self.rnnoise_in_buf.len() / RNNOISE_FRAME_SAMPLES;
            if num_frames == 0 {
                return self.last_meter;
            }

            output_unit.reserve(num_frames * RNNOISE_FRAME_SAMPLES);
            let mut in_frame = [0.0_f32; RNNOISE_FRAME_SAMPLES];
            let mut out_frame = [0.0_f32; RNNOISE_FRAME_SAMPLES];
            let mut consumed = 0;

            let mut any_clipped = false;
            let mut last_vad = self.last_meter.vad_prob;

            for _ in 0..num_frames {
                let src = &self.rnnoise_in_buf[consumed..consumed + RNNOISE_FRAME_SAMPLES];
                for (dst, &s) in in_frame.iter_mut().zip(src.iter()) {
                    let clean = if s.is_finite() { s } else { 0.0 };
                    *dst = (clean.clamp(-1.0, 1.0) * RNNOISE_SCALE).clamp(RNNOISE_MIN, RNNOISE_MAX);
                }

                let raw_vad = self.rnnoise.process_frame(&mut out_frame, &in_frame);
                let vad_prob = if self.rnnoise_discard_first {
                    self.rnnoise_discard_first = false;
                    out_frame.fill(0.0);
                    0.0
                } else {
                    for s in &mut out_frame {
                        *s = (*s / RNNOISE_SCALE).clamp(-1.0, 1.0);
                    }
                    if raw_vad.is_finite() {
                        raw_vad.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                };

                let frame_clipped = self.apply_post_fx(&mut out_frame, vad_prob);
                any_clipped |= frame_clipped;
                last_vad = vad_prob;
                output_unit.extend_from_slice(&out_frame);
                consumed += RNNOISE_FRAME_SAMPLES;
            }

            self.rnnoise_in_buf.drain(..consumed);
            self.update_meter(output_unit, last_vad, any_clipped)
        } else {
            if input_unit.is_empty() {
                return self.last_meter;
            }

            output_unit.reserve(input_unit.len());
            for &s in input_unit {
                let clean = if s.is_finite() { s } else { 0.0 };
                output_unit.push(clean.clamp(-1.0, 1.0));
            }

            let (_, rms) = compute_peak_and_rms(output_unit);
            let rms_dbfs = linear_to_dbfs(rms);
            // Map RMS energy from [-60 dBFS, -25 dBFS] into [0.0, 1.0] as lightweight VAD.
            let vad_prob = ((rms_dbfs + 60.0) / 35.0).clamp(0.0, 1.0);

            let clipped = self.apply_post_fx(output_unit, vad_prob);
            self.update_meter(output_unit, vad_prob, clipped)
        }
    }

    /// Returns the most recently computed meter snapshot.
    pub fn last_meter(&self) -> VuMeterSnapshot {
        self.last_meter
    }

    fn apply_post_fx(&mut self, samples: &mut [f32], vad_prob: f32) -> bool {
        let (_, near_end_rms) = compute_peak_and_rms(samples);
        let aec_gain = if self.config.aec_enabled
            && self.far_end_rms > 1.0e-4
            && self.far_end_rms > near_end_rms * 0.5
        {
            (near_end_rms / (self.far_end_rms * 1.5)).clamp(0.15, 1.0)
        } else {
            1.0
        };
        // Decay far-end envelope so stale playback energy never permanently ducks the mic.
        let decay_factor = 0.92_f32.powf((samples.len() as f32) / RNNOISE_FRAME_SAMPLES as f32);
        self.far_end_rms *= decay_factor;
        if self.far_end_rms < 1.0e-6 {
            self.far_end_rms = 0.0;
        }

        let open_threshold = self.config.vad_threshold;
        let close_threshold = (open_threshold - GATE_HYSTERESIS).max(open_threshold * 0.5);
        let target_gain = db_to_linear(self.config.gain_db);
        let target_mute = if self.config.muted { 0.0 } else { 1.0 };
        let mut clipped = false;

        for sample in samples.iter_mut() {
            // 1. VAD / Noise Gate with hysteresis and attack/hold/release envelope.
            let gate_target = if self.config.noise_gate_enabled {
                if self.gate_open {
                    if vad_prob >= close_threshold {
                        self.gate_hold_remaining = self.gate_hold_max;
                    } else if self.gate_hold_remaining > 0 {
                        self.gate_hold_remaining -= 1;
                    } else {
                        self.gate_open = false;
                    }
                } else if vad_prob >= open_threshold {
                    self.gate_open = true;
                    self.gate_hold_remaining = self.gate_hold_max;
                }
                if self.gate_open { 1.0 } else { 0.0 }
            } else {
                self.gate_open = true;
                self.gate_hold_remaining = 0;
                1.0
            };

            let gate_alpha = if gate_target > self.gate_gain {
                self.gate_attack_alpha
            } else {
                self.gate_release_alpha
            };
            self.gate_gain += (gate_target - self.gate_gain) * gate_alpha;
            if gate_target == 0.0 && self.gate_gain < 1.0e-4 {
                self.gate_gain = 0.0;
            } else if gate_target == 1.0 && (1.0 - self.gate_gain) < 1.0e-4 {
                self.gate_gain = 1.0;
            }

            // 2. Smooth makeup gain.
            self.smoothed_gain += (target_gain - self.smoothed_gain) * self.gain_alpha;

            // 3. Smooth mute fade (linear ramp over 5 ms).
            if self.mute_gain < target_mute {
                self.mute_gain = (self.mute_gain + self.mute_step).min(target_mute);
            } else if self.mute_gain > target_mute {
                self.mute_gain = (self.mute_gain - self.mute_step).max(target_mute);
            }

            let mut x = *sample * aec_gain * self.gate_gain * self.smoothed_gain * self.mute_gain;
            if !x.is_finite() {
                x = 0.0;
            }

            // 4. Optional soft-knee limiter targeting -0.5 dBFS.
            if self.config.limiter_enabled {
                let abs_x = x.abs();
                if abs_x >= LIMITER_CEILING {
                    clipped = true;
                }
                if abs_x > LIMITER_KNEE_START {
                    let overshoot = abs_x - LIMITER_KNEE_START;
                    let headroom = LIMITER_CEILING - LIMITER_KNEE_START;
                    let shaped = LIMITER_KNEE_START + headroom * (overshoot / headroom).tanh();
                    x = x.signum() * shaped;
                }
            } else if x.abs() >= HARD_CLAMP {
                clipped = true;
            }

            // 5. Hard safety clamp.
            *sample = x.clamp(-HARD_CLAMP, HARD_CLAMP);
        }

        clipped
    }

    fn update_meter(&mut self, output: &[f32], vad_prob: f32, clipped: bool) -> VuMeterSnapshot {
        let (peak, rms) = compute_peak_and_rms(output);
        let snapshot = VuMeterSnapshot {
            peak_dbfs: linear_to_dbfs(peak),
            rms_dbfs: linear_to_dbfs(rms),
            vad_prob,
            gate_open: self.gate_open,
            clipped,
        };
        self.last_meter = snapshot;
        snapshot
    }
}
