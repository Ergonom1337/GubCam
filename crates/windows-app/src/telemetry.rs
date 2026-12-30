//! Stream telemetry snapshot and automatic thermal throttling guard with hysteresis.

use core_proto::{CameraControlCmd, VideoCodec};

/// Thermal throttling state applied to protect a connected Android device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThrottleLevel {
    #[default]
    Normal,
    Moderate,
    Severe,
}

impl ThrottleLevel {
    #[allow(dead_code)]
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Normal => "Норма",
            Self::Moderate => "Умеренный троттлинг",
            Self::Severe => "Сильный троттлинг",
        }
    }

    #[allow(dead_code)]
    pub fn label_en(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Moderate => "Moderate Throttle",
            Self::Severe => "Severe Throttle",
        }
    }
}

/// Live HUD telemetry snapshot combining local decoder metrics and Channel 5 device health.
#[derive(Debug, Clone, Default)]
pub struct TelemetrySnapshot {
    #[allow(dead_code)]
    pub fps: f32,
    pub rtt_ms: f32,
    pub bitrate_kbps: u32,
    #[allow(dead_code)]
    pub codec_label: String,
    pub dropped_frames: u32,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub phone_temp_c: Option<f32>,
    pub thermal_status: u8,
    pub throttle_level: ThrottleLevel,
}

/// Hysteresis-based thermal guard emitting `CameraControlCmd` updates when temperature crosses limits.
pub struct ThermalGuard {
    pub enabled: bool,
    level: ThrottleLevel,
    target_width: u16,
    target_height: u16,
    target_fps: u16,
    target_bitrate_kbps: u32,
    target_codec: VideoCodec,
}

impl ThermalGuard {
    pub const MODERATE_TEMP_C: f32 = 41.0;
    pub const SEVERE_TEMP_C: f32 = 44.0;
    pub const RESTORE_TEMP_C: f32 = 38.5;

    pub fn new(
        target_width: u16,
        target_height: u16,
        target_fps: u16,
        target_bitrate_kbps: u32,
        target_codec: VideoCodec,
        enabled: bool,
    ) -> Self {
        Self {
            enabled,
            level: ThrottleLevel::Normal,
            target_width,
            target_height,
            target_fps,
            target_bitrate_kbps,
            target_codec,
        }
    }

    pub fn set_target_profile(
        &mut self,
        width: u16,
        height: u16,
        fps: u16,
        bitrate_kbps: u32,
        codec: VideoCodec,
    ) {
        self.target_width = width;
        self.target_height = height;
        self.target_fps = fps;
        self.target_bitrate_kbps = bitrate_kbps;
        self.target_codec = codec;
    }

    pub fn level(&self) -> ThrottleLevel {
        self.level
    }

    /// Resets throttling state back to `Normal` (e.g. on device disconnect/reconnect).
    pub fn reset(&mut self) {
        self.level = ThrottleLevel::Normal;
    }

    /// Updates whether thermal throttling is enabled. If disabling while currently
    /// throttled, returns restore commands to return the phone to its target profile.
    pub fn set_enabled(&mut self, enabled: bool) -> Option<Vec<CameraControlCmd>> {
        self.enabled = enabled;
        if !enabled && self.level != ThrottleLevel::Normal {
            self.level = ThrottleLevel::Normal;
            return Some(vec![CameraControlCmd::SetStreamFormat {
                width: self.target_width,
                height: self.target_height,
                fps: self.target_fps,
                codec: self.target_codec,
                bitrate_kbps: self.target_bitrate_kbps,
            }]);
        }
        None
    }

    fn clamp_resolution_preserving_orientation(
        width: u16,
        height: u16,
        max_long: u16,
        max_short: u16,
    ) -> (u16, u16) {
        if width >= height {
            (width.min(max_long), height.min(max_short))
        } else {
            (width.min(max_short), height.min(max_long))
        }
    }

    /// Evaluates current battery temperature (`°C`) and Android thermal status (`0..=6`).
    ///
    /// Returns `Some(commands)` only when the throttling level actually changes.
    pub fn evaluate(&mut self, temp_c: f32, thermal_status: u8) -> Option<Vec<CameraControlCmd>> {
        if !self.enabled {
            return None;
        }

        let next = match self.level {
            ThrottleLevel::Normal => {
                if temp_c >= Self::SEVERE_TEMP_C || thermal_status >= 3 {
                    ThrottleLevel::Severe
                } else if temp_c >= Self::MODERATE_TEMP_C || thermal_status >= 2 {
                    ThrottleLevel::Moderate
                } else {
                    ThrottleLevel::Normal
                }
            }
            ThrottleLevel::Moderate => {
                if temp_c >= Self::SEVERE_TEMP_C || thermal_status >= 3 {
                    ThrottleLevel::Severe
                } else if temp_c <= Self::RESTORE_TEMP_C && thermal_status <= 1 {
                    ThrottleLevel::Normal
                } else {
                    ThrottleLevel::Moderate
                }
            }
            ThrottleLevel::Severe => {
                if temp_c <= Self::RESTORE_TEMP_C && thermal_status <= 1 {
                    ThrottleLevel::Normal
                } else {
                    ThrottleLevel::Severe
                }
            }
        };

        if next == self.level {
            return None;
        }
        self.level = next;

        let cmds = match next {
            ThrottleLevel::Normal => vec![CameraControlCmd::SetStreamFormat {
                width: self.target_width,
                height: self.target_height,
                fps: self.target_fps,
                codec: self.target_codec,
                bitrate_kbps: self.target_bitrate_kbps,
            }],
            ThrottleLevel::Moderate => {
                let bitrate = if self.target_bitrate_kbps == 0 {
                    3500
                } else {
                    (self.target_bitrate_kbps.saturating_mul(65) / 100)
                        .max(800)
                        .min(self.target_bitrate_kbps)
                };
                let (w, h) = Self::clamp_resolution_preserving_orientation(
                    self.target_width,
                    self.target_height,
                    1920,
                    1080,
                );
                vec![CameraControlCmd::SetStreamFormat {
                    width: w,
                    height: h,
                    fps: self.target_fps.min(30),
                    codec: self.target_codec,
                    bitrate_kbps: bitrate,
                }]
            }
            ThrottleLevel::Severe => {
                let bitrate = if self.target_bitrate_kbps == 0 {
                    2000
                } else {
                    (self.target_bitrate_kbps.saturating_mul(40) / 100)
                        .max(500)
                        .min(self.target_bitrate_kbps)
                };
                let (w, h) = Self::clamp_resolution_preserving_orientation(
                    self.target_width,
                    self.target_height,
                    1280,
                    720,
                );
                vec![
                    CameraControlCmd::SetStreamFormat {
                        width: w,
                        height: h,
                        fps: self.target_fps.min(30),
                        codec: self.target_codec,
                        bitrate_kbps: bitrate,
                    },
                    CameraControlCmd::SetTorch {
                        enabled: false,
                        strength: None,
                    },
                ]
            }
        };

        Some(cmds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_guard_hysteresis_transitions() {
        let mut guard = ThermalGuard::new(1920, 1080, 60, 6000, VideoCodec::H264, true);
        assert_eq!(guard.level(), ThrottleLevel::Normal);

        // Safe temp -> no change
        assert!(guard.evaluate(36.0, 0).is_none());
        assert_eq!(guard.level(), ThrottleLevel::Normal);

        // Normal -> Moderate at 41°C
        let mod_cmds = guard.evaluate(41.0, 1).expect("should enter Moderate");
        assert_eq!(guard.level(), ThrottleLevel::Moderate);
        assert_eq!(mod_cmds.len(), 1);
        assert!(matches!(
            mod_cmds[0],
            CameraControlCmd::SetStreamFormat {
                width: 1920,
                height: 1080,
                fps: 30,
                ..
            }
        ));

        // Moderate -> Severe at 44°C (caps to 720p@30 and turns torch off)
        let sev_cmds = guard.evaluate(44.2, 2).expect("should enter Severe");
        assert_eq!(guard.level(), ThrottleLevel::Severe);
        assert_eq!(sev_cmds.len(), 2);
        assert!(matches!(
            sev_cmds[0],
            CameraControlCmd::SetStreamFormat {
                width: 1280,
                height: 720,
                fps: 30,
                ..
            }
        ));
        assert!(matches!(
            sev_cmds[1],
            CameraControlCmd::SetTorch { enabled: false, .. }
        ));

        // Hold at 40°C (inside hysteresis band)
        assert!(guard.evaluate(40.0, 1).is_none());
        assert_eq!(guard.level(), ThrottleLevel::Severe);

        // Restore to Normal at 38°C with thermal_status <= 1
        let restore_cmds = guard.evaluate(38.0, 0).expect("should restore Normal");
        assert_eq!(guard.level(), ThrottleLevel::Normal);
        assert_eq!(restore_cmds.len(), 1);
        assert!(matches!(
            restore_cmds[0],
            CameraControlCmd::SetStreamFormat {
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 6000,
                ..
            }
        ));
    }

    #[test]
    fn thermal_guard_preserves_portrait_and_handles_auto_bitrate_and_disable() {
        let mut guard = ThermalGuard::new(1080, 1920, 60, 0, VideoCodec::H264, true);
        let sev = guard.evaluate(44.5, 3).expect("should enter Severe");
        assert!(matches!(
            sev[0],
            CameraControlCmd::SetStreamFormat {
                width: 720,
                height: 1280,
                fps: 30,
                bitrate_kbps: 2000,
                ..
            }
        ));
        let restore = guard.set_enabled(false).expect("disable must restore");
        assert_eq!(guard.level(), ThrottleLevel::Normal);
        assert!(matches!(
            restore[0],
            CameraControlCmd::SetStreamFormat {
                width: 1080,
                height: 1920,
                fps: 60,
                bitrate_kbps: 0,
                ..
            }
        ));
    }

    #[test]
    fn thermal_status_alone_triggers_throttle() {
        let mut guard = ThermalGuard::new(1920, 1080, 30, 4000, VideoCodec::H264, true);
        assert!(guard.evaluate(35.0, 2).is_some());
        assert_eq!(guard.level(), ThrottleLevel::Moderate);
        // Must not restore while thermal_status is still elevated even if temp is low.
        assert!(guard.evaluate(35.0, 2).is_none());
        assert_eq!(guard.level(), ThrottleLevel::Moderate);
        assert!(guard.evaluate(35.0, 3).is_some());
        assert_eq!(guard.level(), ThrottleLevel::Severe);
    }

    #[test]
    fn thermal_guard_respects_disabled_flag_and_preserves_hevc_profile() {
        let mut guard = ThermalGuard::new(1920, 1080, 30, 4000, VideoCodec::Hevc, false);
        assert!(guard.evaluate(50.0, 4).is_none());
        assert_eq!(guard.level(), ThrottleLevel::Normal);

        guard.enabled = true;
        guard.set_target_profile(2560, 1440, 60, 8000, VideoCodec::Hevc);

        let mod_cmds = guard.evaluate(42.0, 1).expect("moderate throttle");
        assert!(matches!(
            mod_cmds[0],
            CameraControlCmd::SetStreamFormat {
                codec: VideoCodec::Hevc,
                ..
            }
        ));

        let restore_cmds = guard.evaluate(37.0, 0).expect("restore");
        assert!(matches!(
            restore_cmds[0],
            CameraControlCmd::SetStreamFormat {
                width: 2560,
                height: 1440,
                fps: 60,
                codec: VideoCodec::Hevc,
                bitrate_kbps: 8000,
            }
        ));
    }
}
