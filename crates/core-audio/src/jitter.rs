//! Ring-buffer-backed audio jitter buffer with pre-buffering, overrun drop, and underrun tracking.

use ringbuf::traits::Observer;
use ringbuf::HeapRb;

use crate::SAMPLE_RATE_HZ;

/// Single-threaded jitter buffer for normalized `f32` audio samples at 48 kHz.
pub struct AudioJitterBuffer {
    rb: HeapRb<f32>,
    target_latency_samples: usize,
    prebuffering: bool,
    underrun_count: u64,
}

impl AudioJitterBuffer {
    /// Creates a new jitter buffer with the given sample capacity and target pre-buffer latency.
    pub fn new(capacity_samples: usize, target_latency_ms: u16) -> Self {
        let cap = capacity_samples.max(1);
        let target_latency_samples =
            ((SAMPLE_RATE_HZ as usize) * (target_latency_ms as usize) / 1000).min(cap);

        Self {
            rb: HeapRb::new(cap),
            target_latency_samples,
            prebuffering: target_latency_samples > 0,
            underrun_count: 0,
        }
    }

    /// Pushes decoded samples into the buffer, dropping the oldest samples if full.
    pub fn push_samples(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        self.rb.push_slice_overwrite(samples);
    }

    /// Pops up to `out.len()` samples into `out`, zero-filling any remainder.
    ///
    /// On cold start or after an underrun, outputs silence until at least `target_latency_ms`
    /// of audio is buffered. On underrun while playing, fills the missing tail with `0.0`,
    /// increments [`Self::underrun_count`], and re-enters pre-buffering if `target_latency_ms > 0`.
    /// Returns the number of real samples copied into `out`.
    pub fn pop_samples(&mut self, out: &mut [f32]) -> usize {
        if out.is_empty() {
            return 0;
        }

        if self.prebuffering {
            if self.rb.occupied_len() < self.target_latency_samples {
                out.fill(0.0);
                return 0;
            }
            self.prebuffering = false;
        }

        let popped = self.rb.pop_slice(out);
        if popped < out.len() {
            out[popped..].fill(0.0);
            self.underrun_count = self.underrun_count.saturating_add(1);
            if self.target_latency_samples > 0 {
                self.prebuffering = true;
            }
        }
        popped
    }

    /// Returns the currently buffered audio duration in milliseconds (assuming 48 kHz mono).
    pub fn buffered_ms(&self) -> f32 {
        (self.rb.occupied_len() as f32) * 1000.0 / (SAMPLE_RATE_HZ as f32)
    }

    /// Returns the total number of playback underruns encountered.
    pub fn underrun_count(&self) -> u64 {
        self.underrun_count
    }

    /// Clears all buffered samples and re-arms pre-buffering.
    pub fn clear(&mut self) {
        let _ = self.rb.clear();
        self.prebuffering = self.target_latency_samples > 0;
    }
}
