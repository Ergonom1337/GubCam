//! Zero-dependency persistent settings (`<data_dir>/settings.cfg`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use core_proto::VideoCodec;

use crate::m3e_ui::i18n::LanguagePref;
use crate::m3e_ui::theme::ThemeMode;

static TMP_SAVE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Persisted Windows host preferences.
#[derive(Debug, Clone)]
pub struct AppSettings {
    pub lang_pref: LanguagePref,
    pub theme_mode: ThemeMode,
    pub listen_port: Option<u16>,
    pub close_to_tray: bool,
    pub show_telemetry_hud: bool,
    pub thermal_guard_enabled: bool,
    pub video_width: u16,
    pub video_height: u16,
    pub video_fps: u16,
    pub crop_offset: f32,
    pub video_bitrate_kbps: u32,
    pub video_codec: VideoCodec,
    /// When `true` (default), `ScreenMirror` system audio routes straight to PC speakers/headphones
    /// instead of a Virtual Audio Cable, bypassing microphone voice DSP.
    pub screen_audio_to_speakers: bool,
    pub vcam_enabled: bool,
    pub vcam_install_prompt_dismissed: bool,
    pub reduced_motion: bool,
    pub cf_always_on_top: bool,
    pub cf_accept_input: bool,
    pub audio_rnnoise: bool,
    pub audio_noise_gate: bool,
    pub audio_limiter: bool,
    pub audio_gain_db: f32,
    pub audio_vad_threshold: f32,
    pub audio_self_monitor: bool,
    pub audio_endpoint_id: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            lang_pref: LanguagePref::System,
            theme_mode: ThemeMode::System,
            listen_port: None,
            close_to_tray: false,
            show_telemetry_hud: true,
            thermal_guard_enabled: true,
            video_width: 1280,
            video_height: 720,
            video_fps: 30,
            crop_offset: 0.0,
            video_bitrate_kbps: 0, // 0 = Auto bitrate
            video_codec: VideoCodec::H264,
            screen_audio_to_speakers: true,
            vcam_enabled: false,
            vcam_install_prompt_dismissed: false,
            reduced_motion: false,
            cf_always_on_top: false,
            cf_accept_input: false,
            audio_rnnoise: true,
            audio_noise_gate: true,
            audio_limiter: true,
            audio_gain_db: 0.0,
            audio_vad_threshold: 0.35,
            audio_self_monitor: false,
            audio_endpoint_id: None,
        }
    }
}

impl AppSettings {
    pub fn file_path(data_dir: &Path) -> PathBuf {
        data_dir.join("settings.cfg")
    }

    pub fn load(data_dir: &Path) -> Self {
        let mut s = Self::default();
        let Ok(raw) = std::fs::read_to_string(Self::file_path(data_dir)) else {
            return s;
        };
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "lang" => {
                    s.lang_pref = match val {
                        "ru" | "RU" => LanguagePref::Ru,
                        "en" | "EN" => LanguagePref::En,
                        _ => LanguagePref::System,
                    };
                }
                "theme" => {
                    s.theme_mode = match val {
                        "dark" => ThemeMode::Dark,
                        "light" => ThemeMode::Light,
                        _ => ThemeMode::System,
                    };
                }
                "listen_port" => {
                    if let Ok(p) = val.parse::<u16>() {
                        if p > 0 {
                            s.listen_port = if p == crate::net::DEFAULT_LISTEN_PORT {
                                None
                            } else {
                                Some(p)
                            };
                        }
                    }
                }
                "close_to_tray" => s.close_to_tray = val == "1" || val == "true",
                "show_telemetry_hud" => s.show_telemetry_hud = val == "1" || val == "true",
                "thermal_guard" => s.thermal_guard_enabled = val != "0" && val != "false",
                "video_width" => {
                    if let Ok(w) = val.parse::<u16>() {
                        if (320..=3840).contains(&w) {
                            s.video_width = w;
                        }
                    }
                }
                "video_height" => {
                    if let Ok(h) = val.parse::<u16>() {
                        if (240..=2160).contains(&h) {
                            s.video_height = h;
                        }
                    }
                }
                "video_fps" => {
                    if let Ok(f) = val.parse::<u16>() {
                        if (15..=120).contains(&f) {
                            s.video_fps = f;
                        }
                    }
                }
                "crop_offset" => {
                    if let Ok(c) = val.parse::<f32>() {
                        if c.is_finite() {
                            s.crop_offset = c.clamp(-1.0, 1.0);
                        }
                    }
                }
                "video_bitrate_kbps" => {
                    if let Ok(b) = val.parse::<u32>() {
                        if b == 0 || (500..=30_000).contains(&b) {
                            s.video_bitrate_kbps = b;
                        }
                    }
                }
                "video_codec" => {
                    s.video_codec = match val.to_ascii_lowercase().as_str() {
                        "hevc" | "h265" | "265" => VideoCodec::Hevc,
                        _ => VideoCodec::H264,
                    };
                }
                "screen_audio_to_speakers" => {
                    s.screen_audio_to_speakers = val != "0" && val != "false";
                }
                "vcam_enabled" => s.vcam_enabled = val == "1" || val == "true",
                "vcam_install_prompt_dismissed" => {
                    s.vcam_install_prompt_dismissed = val == "1" || val == "true"
                }
                "reduced_motion" => s.reduced_motion = val == "1" || val == "true",
                "cf_always_on_top" => s.cf_always_on_top = val == "1" || val == "true",
                "cf_accept_input" => s.cf_accept_input = val == "1" || val == "true",
                "audio_rnnoise" => s.audio_rnnoise = val != "0" && val != "false",
                "audio_noise_gate" => s.audio_noise_gate = val != "0" && val != "false",
                "audio_limiter" => s.audio_limiter = val != "0" && val != "false",
                "audio_gain_db" => {
                    if let Ok(g) = val.parse::<f32>() {
                        if g.is_finite() {
                            s.audio_gain_db = g.clamp(-20.0, 24.0);
                        }
                    }
                }
                "audio_vad_threshold" => {
                    if let Ok(t) = val.parse::<f32>() {
                        if t.is_finite() {
                            s.audio_vad_threshold = t.clamp(0.0, 0.95);
                        }
                    }
                }
                "audio_self_monitor" => s.audio_self_monitor = val == "1" || val == "true",
                "audio_endpoint_id" => {
                    if !val.is_empty() {
                        s.audio_endpoint_id = Some(val.to_string());
                    }
                }
                _ => {}
            }
        }
        s
    }

    pub fn save(&self, data_dir: &Path) {
        let _ = std::fs::create_dir_all(data_dir);
        let lang_str = match self.lang_pref {
            LanguagePref::System => "system",
            LanguagePref::Ru => "ru",
            LanguagePref::En => "en",
        };
        let theme_str = match self.theme_mode {
            ThemeMode::System => "system",
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
        };
        let codec_str = match self.video_codec {
            VideoCodec::Hevc => "hevc",
            _ => "h264",
        };
        let listen_port_str = self
            .listen_port
            .map(|p| p.to_string())
            .unwrap_or_default();
        let body = format!(
            "# GubCam settings\n\
             lang={lang_str}\n\
             theme={theme_str}\n\
             listen_port={listen_port_str}\n\
             close_to_tray={}\n\
             show_telemetry_hud={}\n\
             thermal_guard={}\n\
             video_width={}\n\
             video_height={}\n\
             video_fps={}\n\
             crop_offset={:.3}\n\
             video_bitrate_kbps={}\n\
             video_codec={codec_str}\n\
             screen_audio_to_speakers={}\n\
             vcam_enabled={}\n\
             vcam_install_prompt_dismissed={}\n\
             reduced_motion={}\n\
             cf_always_on_top={}\n\
             cf_accept_input={}\n\
             audio_rnnoise={}\n\
             audio_noise_gate={}\n\
             audio_limiter={}\n\
             audio_gain_db={:.2}\n\
             audio_vad_threshold={:.3}\n\
             audio_self_monitor={}\n\
             audio_endpoint_id={}\n",
            u8::from(self.close_to_tray),
            u8::from(self.show_telemetry_hud),
            u8::from(self.thermal_guard_enabled),
            self.video_width,
            self.video_height,
            self.video_fps,
            self.crop_offset,
            self.video_bitrate_kbps,
            u8::from(self.screen_audio_to_speakers),
            u8::from(self.vcam_enabled),
            u8::from(self.vcam_install_prompt_dismissed),
            u8::from(self.reduced_motion),
            u8::from(self.cf_always_on_top),
            u8::from(self.cf_accept_input),
            u8::from(self.audio_rnnoise),
            u8::from(self.audio_noise_gate),
            u8::from(self.audio_limiter),
            self.audio_gain_db,
            self.audio_vad_threshold,
            u8::from(self.audio_self_monitor),
            self.audio_endpoint_id.as_deref().unwrap_or(""),
        );
        let path = Self::file_path(data_dir);
        let seq = TMP_SAVE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = data_dir.join(format!("settings.{}.{}.tmp", std::process::id(), seq));
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(err) = std::fs::write(&tmp_path, body) {
            tracing::warn!(error = %err, path = %tmp_path.display(), "Failed to write temporary settings file");
            return;
        }
        if let Err(err) = atomic_replace_file(&tmp_path, &path) {
            let _ = std::fs::remove_file(&tmp_path);
            tracing::warn!(error = %err, path = %path.display(), "Failed to atomically replace settings file");
        }
    }
}

#[cfg(windows)]
fn atomic_replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let src_w: Vec<u16> = src
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut last_err = None;
    for attempt in 0..8 {
        let res = unsafe {
            MoveFileExW(
                PCWSTR(src_w.as_ptr()),
                PCWSTR(dst_w.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        match res {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(std::io::Error::other(err.to_string()));
                if attempt + 1 < 8 {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("MoveFileExW failed")))
}

#[cfg(not(windows))]
fn atomic_replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::rename(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_saves_never_lose_or_corrupt_settings_file() {
        let dir = std::env::temp_dir().join(format!(
            "gubcam_settings_race_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut a = AppSettings::default();
        a.listen_port = Some(48740);
        a.crop_offset = -0.35;
        let mut b = AppSettings::default();
        b.listen_port = Some(48741);
        b.crop_offset = 0.65;

        for _ in 0..100 {
            let d1 = dir.clone();
            let d2 = dir.clone();
            let s1 = a.clone();
            let s2 = b.clone();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let b1 = barrier.clone();
            let b2 = barrier.clone();
            let t1 = std::thread::spawn(move || {
                b1.wait();
                s1.save(&d1);
            });
            let t2 = std::thread::spawn(move || {
                b2.wait();
                s2.save(&d2);
            });
            t1.join().unwrap();
            t2.join().unwrap();

            assert!(AppSettings::file_path(&dir).is_file());
            let loaded = AppSettings::load(&dir);
            let matches_a =
                loaded.listen_port == Some(48740) && (loaded.crop_offset - (-0.35)).abs() < 0.01;
            let matches_b =
                loaded.listen_port == Some(48741) && (loaded.crop_offset - 0.65).abs() < 0.01;
            assert!(matches_a || matches_b, "Corrupted settings: {loaded:?}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listen_port_roundtrip_and_validation() {
        let dir = std::env::temp_dir().join(format!(
            "gubcam_settings_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut s = AppSettings::default();
        assert_eq!(s.listen_port, None);
        s.listen_port = Some(48740);
        s.save(&dir);

        let loaded = AppSettings::load(&dir);
        assert_eq!(loaded.listen_port, Some(48740));

        // Saving default port clears explicit override back to None.
        let mut s_def = loaded;
        s_def.listen_port = Some(crate::net::DEFAULT_LISTEN_PORT);
        s_def.save(&dir);
        assert_eq!(AppSettings::load(&dir).listen_port, None);

        // Invalid values (0 and >65535) are ignored.
        std::fs::write(AppSettings::file_path(&dir), "listen_port=0\n").unwrap();
        assert_eq!(AppSettings::load(&dir).listen_port, None);
        std::fs::write(AppSettings::file_path(&dir), "listen_port=70000\n").unwrap();
        assert_eq!(AppSettings::load(&dir).listen_port, None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
