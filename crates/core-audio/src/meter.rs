//! Real-time VU meter snapshots and dBFS conversion utilities.

/// Minimum representable dBFS floor for silence.
pub const SILENCE_FLOOR_DBFS: f32 = -96.0;

/// Real-time audio level and voice-activity meter snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VuMeterSnapshot {
    /// Peak sample level in dBFS, clamped to `[-96.0, 0.0]`.
    pub peak_dbfs: f32,
    /// RMS sample level in dBFS, clamped to `[-96.0, 0.0]`.
    pub rms_dbfs: f32,
    /// Latest voice-activity probability in `[0.0, 1.0]`.
    pub vad_prob: f32,
    /// Whether the noise gate is currently open (or bypassed).
    pub gate_open: bool,
    /// Whether the frame hit the limiter ceiling or hard safety clamp.
    pub clipped: bool,
}

impl Default for VuMeterSnapshot {
    fn default() -> Self {
        Self {
            peak_dbfs: SILENCE_FLOOR_DBFS,
            rms_dbfs: SILENCE_FLOOR_DBFS,
            vad_prob: 0.0,
            gate_open: false,
            clipped: false,
        }
    }
}

/// Converts a linear amplitude (`>= 0.0`) to dBFS clamped to `[-96.0, 0.0]`.
#[inline]
pub(crate) fn linear_to_dbfs(amp: f32) -> f32 {
    if !amp.is_finite() || amp <= 0.0 {
        return SILENCE_FLOOR_DBFS;
    }
    (20.0 * amp.log10()).clamp(SILENCE_FLOOR_DBFS, 0.0)
}

/// Converts decibels to a linear gain multiplier.
#[inline]
pub(crate) fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Computes peak and RMS linear amplitudes for a slice of normalized `f32` samples.
pub(crate) fn compute_peak_and_rms(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }

    let mut peak = 0.0_f32;
    let mut sum_sq = 0.0_f64;
    for &s in samples {
        let abs = if s.is_finite() { s.abs() } else { 0.0 };
        if abs > peak {
            peak = abs;
        }
        let v = abs as f64;
        sum_sq += v * v;
    }

    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    (peak, rms)
}

/// Computes the peak level of signed 16-bit PCM samples in centi-dBFS (`x100`).
///
/// For example, `-12.50 dBFS` is returned as `-1250`, and silence is returned as `-9600`.
pub fn compute_pcm_peak_dbfs_x100(pcm: &[i16]) -> i16 {
    let mut max_abs = 0_u32;
    for &s in pcm {
        let abs = (s as i32).unsigned_abs();
        if abs > max_abs {
            max_abs = abs;
        }
    }

    if max_abs == 0 {
        return -9600;
    }

    let norm = (max_abs as f32 / 32_768.0).min(1.0);
    let dbfs = (20.0 * norm.log10()).clamp(SILENCE_FLOOR_DBFS, 0.0);
    (dbfs * 100.0).round().clamp(-9600.0, 0.0) as i16
}
