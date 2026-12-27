//! Zero-dependency persistent settings (`<data_dir>/settings.cfg`) and native
//! Win32 `IFileOpenDialog` (`FOS_PICKFOLDERS`) folder picker.

use std::path::{Path, PathBuf};

use core_proto::VideoCodec;

use crate::m3e_ui::i18n::LanguagePref;
use crate::m3e_ui::theme::ThemeMode;

/// Persisted Windows host preferences.
#[derive(Debug, Clone)]
pub struct AppSettings {
    pub lang_pref: LanguagePref,
    pub theme_mode: ThemeMode,
    pub close_to_tray: bool,
    pub show_telemetry_hud: bool,
    pub thermal_guard_enabled: bool,
    pub captures_dir: Option<PathBuf>,
    pub video_width: u16,
    pub video_height: u16,
    pub video_fps: u16,
    pub video_bitrate_kbps: u32,
    pub video_codec: VideoCodec,
    /// `None` = record the active stream directly without switching codec (zero-reencode remux).
    pub recording_codec: Option<VideoCodec>,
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
            close_to_tray: false,
            show_telemetry_hud: true,
            thermal_guard_enabled: true,
            captures_dir: None,
            video_width: 1280,
            video_height: 720,
            video_fps: 30,
            video_bitrate_kbps: 0, // 0 = Auto bitrate
            video_codec: VideoCodec::H264,
            recording_codec: None,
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
                "close_to_tray" => s.close_to_tray = val == "1" || val == "true",
                "show_telemetry_hud" => s.show_telemetry_hud = val == "1" || val == "true",
                "thermal_guard" => s.thermal_guard_enabled = val != "0" && val != "false",
                "captures_dir" => {
                    if !val.is_empty() {
                        s.captures_dir = Some(PathBuf::from(val));
                    }
                }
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
                "recording_codec" => {
                    s.recording_codec = match val.to_ascii_lowercase().as_str() {
                        "hevc" | "h265" | "265" => Some(VideoCodec::Hevc),
                        "h264" | "avc" | "264" => Some(VideoCodec::H264),
                        _ => None,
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
        let captures_str = self
            .captures_dir
            .as_deref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let codec_str = match self.video_codec {
            VideoCodec::Hevc => "hevc",
            _ => "h264",
        };
        let rec_codec_str = match self.recording_codec {
            Some(VideoCodec::Hevc) => "hevc",
            Some(VideoCodec::H264) => "h264",
            None => "auto",
        };
        let body = format!(
            "# GubCam settings\n\
             lang={lang_str}\n\
             theme={theme_str}\n\
             close_to_tray={}\n\
             show_telemetry_hud={}\n\
             thermal_guard={}\n\
             captures_dir={captures_str}\n\
             video_width={}\n\
             video_height={}\n\
             video_fps={}\n\
             video_bitrate_kbps={}\n\
             video_codec={codec_str}\n\
             recording_codec={rec_codec_str}\n\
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
        let _ = std::fs::write(Self::file_path(data_dir), body);
    }
}

/// Opens a native Windows folder picker dialog (`IFileOpenDialog` with `FOS_PICKFOLDERS`).
/// Must be called on a dedicated worker thread so the UI event loop stays responsive.
#[cfg(windows)]
pub fn pick_folder_dialog(initial_dir: Option<&Path>) -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM,
        FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    unsafe {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = hr_init.is_ok();

        let result: Option<PathBuf> = (|| {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let opts = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
                .ok()?;

            if let Some(dir) = initial_dir {
                if dir.exists() {
                    let mut wide: Vec<u16> = dir
                        .to_string_lossy()
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    if let Ok(item) =
                        SHCreateItemFromParsingName::<PCWSTR, _, IShellItem>(PCWSTR(wide.as_mut_ptr()), None)
                    {
                        let _ = dialog.SetFolder(&item);
                    }
                }
            }

            if dialog.Show(None).is_err() {
                return None;
            }
            let item = dialog.GetResult().ok()?;
            let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path_str = pwstr.to_string().ok();
            CoTaskMemFree(Some(pwstr.0.cast()));
            path_str.map(PathBuf::from)
        })();

        if need_uninit {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
pub fn pick_folder_dialog(_initial_dir: Option<&Path>) -> Option<PathBuf> {
    None
}
