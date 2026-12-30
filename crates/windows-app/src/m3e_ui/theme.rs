//! Material 3 Expressive theme state, spring controller, and `egui::Visuals` mapping.

use std::time::Instant;

use core_proto::OperatingMode;
use egui::{Color32, Context, CornerRadius, Stroke, Visuals};

use crate::m3e_ui::hct::{read_windows_dark_mode, resolve_accent_seed, M3ColorScheme};
use crate::m3e_ui::i18n::{Language, LanguagePref};
use crate::m3e_ui::qr::{
    build_pairing_uri, detect_local_ipv4, generate_placeholder_pk_b64url,
    generate_random_token_b64url, QrMatrix,
};
use crate::m3e_ui::spring::{SpringColor, SpringSpec, SpringValue};

/// User-selectable theme mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Dark,
    Light,
}

impl ThemeMode {
    #[allow(dead_code)]
    pub fn cycle(self) -> Self {
        match self {
            Self::System => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::System,
        }
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Dark => true,
            Self::Light => false,
        }
    }

    pub fn morph_target(self) -> f32 {
        match self {
            Self::System => 0.5,
            Self::Dark => 0.0,
            Self::Light => 1.0,
        }
    }
}

/// Complete Material 3 Expressive UI state, localization, dynamic theme, overlays, and springs.
pub struct M3EState {
    pub lang: Language,
    pub lang_pref: LanguagePref,
    pub theme_mode: ThemeMode,
    pub system_dark: bool,
    pub accent_seed: [u8; 3],
    pub accent_source_label: String,
    pub reduced_motion: bool,
    pub close_to_tray: bool,
    pub scheme: M3ColorScheme,

    // Slide-over Settings Drawer state
    pub settings_drawer_open: bool,
    pub hotkeys_section_open: bool,
    pub dev_section_open: bool,
    pub dev_mode_unlocked: bool,

    // Creeping-fog Debug & Diagnostics overlay state
    pub debug_overlay_open: bool,
    pub debug_fog: SpringValue,

    // QR Pairing state
    pub pairing_uri: String,
    pub pairing_matrix: QrMatrix,
    pub pairing_ip_port: String,
    pub pairing_token: String,
    pub pairing_token_preview: String,
    pub qr_modal_open: bool,
    pub qr_copied_until: Option<Instant>,

    // Floating toolbar auto-hide & pin state
    pub toolbar_pinned: bool,
    pub toolbar_hovered: bool,
    pub last_pointer_activity: Instant,

    // Physics springs
    pub mode_indicator_x: SpringValue,
    pub mode_transition: SpringValue,
    pub prev_mode_idx: f32,
    pub mode_slide_dir: f32,
    pub toolbar_reveal: SpringValue,
    pub drawer_slide: SpringValue,
    pub vu_rms_spring: SpringValue,
    pub vu_peak_spring: SpringValue,
    pub mute_morph: SpringValue,
    pub vcam_morph: SpringValue,
    pub cf_morph: SpringValue,
    pub theme_morph: SpringValue,
    pub qr_modal_scale: SpringValue,
    pub brand_morph: SpringValue,
    pub surface_tint: SpringColor,
}

impl M3EState {
    pub fn new(initial_mode: OperatingMode, listen_port: u16) -> Self {
        let system_dark = read_windows_dark_mode();
        let (accent_seed, accent_source_label) = resolve_accent_seed();
        let theme_mode = ThemeMode::System;
        let is_dark = theme_mode.is_dark(system_dark);
        let scheme = M3ColorScheme::from_seed(accent_seed, is_dark);

        let token = generate_random_token_b64url();
        let pk = generate_placeholder_pk_b64url();
        let ip = detect_local_ipv4();
        let pairing_uri = build_pairing_uri(listen_port, &token, &pk);
        let pairing_matrix = QrMatrix::encode(pairing_uri.as_bytes())
            .unwrap_or_else(|_| QrMatrix::encode(b"gubcam://pair?v=1").expect("fallback QR"));
        let pairing_ip_port = format!("{ip}:{listen_port}");
        let pairing_token_preview = token.chars().take(8).collect::<String>();
        let mode_idx = Self::mode_index(initial_mode);

        Self {
            lang: LanguagePref::System.resolve(),
            lang_pref: LanguagePref::System,
            theme_mode,
            system_dark,
            accent_seed,
            accent_source_label,
            reduced_motion: false,
            close_to_tray: false,
            scheme,
            settings_drawer_open: false,
            hotkeys_section_open: false,
            dev_section_open: false,
            dev_mode_unlocked: false,
            debug_overlay_open: false,
            debug_fog: SpringValue::new(0.0, SpringSpec::EFFECTS_SLOW),
            pairing_uri,
            pairing_matrix,
            pairing_ip_port,
            pairing_token: token,
            pairing_token_preview,
            qr_modal_open: false,
            qr_copied_until: None,
            toolbar_pinned: false,
            toolbar_hovered: false,
            last_pointer_activity: Instant::now(),
            mode_indicator_x: SpringValue::new(mode_idx, SpringSpec::SPATIAL_DEFAULT),
            mode_transition: SpringValue::new(1.0, SpringSpec::SPATIAL_FAST),
            prev_mode_idx: mode_idx,
            mode_slide_dir: 1.0,
            toolbar_reveal: SpringValue::new(1.0, SpringSpec::SPATIAL_DEFAULT),
            drawer_slide: SpringValue::new(0.0, SpringSpec::SPATIAL_DEFAULT),
            vu_rms_spring: SpringValue::new(0.0, SpringSpec::EFFECTS_FAST),
            vu_peak_spring: SpringValue::new(0.0, SpringSpec::EFFECTS_DEFAULT),
            mute_morph: SpringValue::new(0.0, SpringSpec::SPATIAL_FAST),
            vcam_morph: SpringValue::new(0.0, SpringSpec::SPATIAL_FAST),
            cf_morph: SpringValue::new(0.0, SpringSpec::SPATIAL_FAST),
            theme_morph: SpringValue::new(theme_mode.morph_target(), SpringSpec::SPATIAL_FAST),
            qr_modal_scale: SpringValue::new(0.0, SpringSpec::SPATIAL_DEFAULT),
            brand_morph: SpringValue::new(0.0, SpringSpec::SPATIAL_SLOW),
            surface_tint: SpringColor::new(scheme.surface, SpringSpec::EFFECTS_DEFAULT),
        }
    }

    #[inline]
    pub fn mode_index(mode: OperatingMode) -> f32 {
        match mode {
            OperatingMode::CameraAudio => 0.0,
            OperatingMode::AudioOnly => 1.0,
            OperatingMode::ScreenMirror => 2.0,
        }
    }

    /// Updates theme mode and regenerates the Material 3 tonal scheme.
    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.theme_mode = mode;
        if mode == ThemeMode::System {
            self.system_dark = read_windows_dark_mode();
        }
        let is_dark = self.theme_mode.is_dark(self.system_dark);
        self.scheme = M3ColorScheme::from_seed(self.accent_seed, is_dark);
        self.theme_morph.set_target(mode.morph_target());
        self.surface_tint.set_target(self.scheme.surface);
    }

    /// Re-reads the Windows system accent color and dark/light preference (read-only).
    /// Returns `true` when the active color scheme changed.
    pub fn refresh_system_theme(&mut self) -> bool {
        let (next_seed, next_label) = resolve_accent_seed();
        let next_dark = read_windows_dark_mode();
        let seed_changed = next_seed != self.accent_seed;
        let dark_changed = self.theme_mode == ThemeMode::System && next_dark != self.system_dark;
        if !seed_changed && !dark_changed {
            return false;
        }
        self.accent_seed = next_seed;
        self.accent_source_label = next_label;
        self.system_dark = next_dark;
        let is_dark = self.theme_mode.is_dark(self.system_dark);
        self.scheme = M3ColorScheme::from_seed(self.accent_seed, is_dark);
        self.surface_tint.set_target(self.scheme.surface);
        true
    }

    /// Cycles `System -> Dark -> Light -> System`.
    #[allow(dead_code)]
    pub fn cycle_theme_mode(&mut self) {
        let next = self.theme_mode.cycle();
        self.set_theme_mode(next);
    }

    /// Notifies springs when operating mode changes.
    pub fn on_mode_changed(&mut self, mode: OperatingMode) {
        let next = Self::mode_index(mode);
        self.mode_slide_dir = if next >= self.prev_mode_idx {
            1.0
        } else {
            -1.0
        };
        self.prev_mode_idx = next;
        self.mode_indicator_x.set_target(next);
        if self.reduced_motion {
            self.mode_transition.snap(1.0);
        } else {
            self.mode_transition.position = 0.0;
            self.mode_transition.velocity = 0.0;
            self.mode_transition.set_target(1.0);
        }
    }

    /// Horizontal spring offset (in logical pixels) for sliding mode content into place.
    #[inline]
    pub fn mode_slide_offset_px(&self) -> f32 {
        if self.reduced_motion {
            0.0
        } else {
            (1.0 - self.mode_transition.position) * 88.0 * self.mode_slide_dir
        }
    }

    /// Refreshes the pairing token, placeholder public key, LAN IP URI, and QR matrix.
    pub fn regenerate_pairing(&mut self, listen_port: u16) {
        let token = generate_random_token_b64url();
        let pk = generate_placeholder_pk_b64url();
        let ip = detect_local_ipv4();
        let uri = build_pairing_uri(listen_port, &token, &pk);
        if let Ok(matrix) = QrMatrix::encode(uri.as_bytes()) {
            self.pairing_matrix = matrix;
        }
        self.pairing_uri = uri;
        self.pairing_ip_port = format!("{ip}:{listen_port}");
        self.pairing_token_preview = token.chars().take(8).collect::<String>();
        self.pairing_token = token;
        self.qr_copied_until = None;
    }

    /// Opens or closes the QR Pairing modal and retargets its spring scale.
    pub fn set_qr_modal_open(&mut self, open: bool) {
        if open && self.settings_drawer_open {
            self.set_settings_drawer_open(false);
        }
        self.qr_modal_open = open;
        self.qr_modal_scale.set_target(if open { 1.0 } else { 0.0 });
    }

    /// Opens or closes the slide-over Settings Drawer and retargets its spring slide.
    pub fn set_settings_drawer_open(&mut self, open: bool) {
        if open && self.qr_modal_open {
            self.qr_modal_open = false;
            self.qr_modal_scale.set_target(0.0);
        }
        self.settings_drawer_open = open;
        self.drawer_slide.set_target(if open { 1.0 } else { 0.0 });
    }

    /// Opens or closes the creeping-fog Debug & Diagnostics overlay.
    pub fn set_debug_overlay_open(&mut self, open: bool) {
        self.debug_overlay_open = open;
        if open {
            self.dev_mode_unlocked = true;
            self.dev_section_open = true;
        }
        self.debug_fog.set_target(if open { 1.0 } else { 0.0 });
    }

    /// Records pointer activity to keep the floating video toolbar revealed.
    pub fn record_pointer_activity(&mut self) {
        self.last_pointer_activity = Instant::now();
    }

    /// Advances all physics springs by `dt_secs` and returns `true` while any spring is
    /// still moving (so the event loop knows whether to schedule another repaint).
    pub fn advance_springs(&mut self, dt_secs: f32) -> bool {
        let rm = self.reduced_motion;
        self.mode_indicator_x.step(dt_secs, rm);
        self.mode_transition.step(dt_secs, rm);
        self.toolbar_reveal.step(dt_secs, rm);
        self.drawer_slide.step(dt_secs, rm);
        self.vu_rms_spring.step(dt_secs, rm);
        self.vu_peak_spring.step(dt_secs, rm);
        self.mute_morph.step(dt_secs, rm);
        self.vcam_morph.step(dt_secs, rm);
        self.cf_morph.step(dt_secs, rm);
        self.theme_morph.step(dt_secs, rm);
        self.qr_modal_scale.step(dt_secs, rm);
        self.brand_morph.step(dt_secs, rm);
        self.debug_fog.step(dt_secs, rm);
        self.surface_tint.step(dt_secs, rm);
        // Snap closing overlays cleanly once visually invisible so they never keep the loop spinning.
        if !self.settings_drawer_open && self.drawer_slide.position < 0.005 {
            self.drawer_slide.snap(0.0);
        }
        if !self.qr_modal_open && self.qr_modal_scale.position < 0.005 {
            self.qr_modal_scale.snap(0.0);
        }
        if !self.debug_overlay_open && self.debug_fog.position < 0.005 {
            self.debug_fog.snap(0.0);
        }
        self.has_active_springs()
    }

    /// Returns `true` if any UI spring has not yet settled at its target.
    pub fn has_active_springs(&self) -> bool {
        !self.mode_indicator_x.is_settled()
            || !self.mode_transition.is_settled()
            || !self.toolbar_reveal.is_settled()
            || !self.drawer_slide.is_settled()
            || !self.vu_rms_spring.is_settled()
            || !self.vu_peak_spring.is_settled()
            || !self.mute_morph.is_settled()
            || !self.vcam_morph.is_settled()
            || !self.cf_morph.is_settled()
            || !self.theme_morph.is_settled()
            || !self.qr_modal_scale.is_settled()
            || !self.brand_morph.is_settled()
            || !self.debug_fog.is_settled()
            || !self.surface_tint.is_settled()
    }
}

/// Applies the full Material 3 color scheme onto `egui::Visuals` for both Dark and Light modes.
pub fn apply_m3e_visuals(ctx: &Context, scheme: &M3ColorScheme) {
    let mut visuals = if scheme.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    visuals.panel_fill = scheme.surface;
    visuals.window_fill = scheme.surface_container_high;
    visuals.faint_bg_color = scheme.surface_container_low;
    visuals.extreme_bg_color = scheme.surface_container_lowest;
    visuals.override_text_color = Some(scheme.on_surface);
    visuals.hyperlink_color = scheme.primary;
    visuals.warn_fg_color = scheme.warning();
    visuals.error_fg_color = scheme.error;

    visuals.window_corner_radius = CornerRadius::same(18);
    visuals.window_stroke = Stroke::new(1.0, with_alpha(scheme.outline_variant, 0.35));

    visuals.selection.bg_fill = scheme.primary_container;
    visuals.selection.stroke = Stroke::new(1.0, scheme.on_primary_container);

    let radius = CornerRadius::same(14);

    visuals.widgets.noninteractive.bg_fill = scheme.surface_container;
    visuals.widgets.noninteractive.weak_bg_fill = scheme.surface_container_low;
    visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, scheme.on_surface);
    visuals.widgets.noninteractive.corner_radius = radius;

    visuals.widgets.inactive.bg_fill = scheme.surface_container_high;
    visuals.widgets.inactive.weak_bg_fill = scheme.surface_container_high;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, scheme.on_surface);
    visuals.widgets.inactive.corner_radius = radius;

    visuals.widgets.hovered.bg_fill = scheme.surface_container_highest;
    visuals.widgets.hovered.weak_bg_fill = scheme.surface_container_highest;
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, scheme.on_surface);
    visuals.widgets.hovered.corner_radius = radius;

    visuals.widgets.active.bg_fill = scheme.primary_container;
    visuals.widgets.active.weak_bg_fill = scheme.primary_container;
    visuals.widgets.active.bg_stroke = Stroke::NONE;
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, scheme.on_primary_container);
    visuals.widgets.active.corner_radius = radius;

    visuals.widgets.open.bg_fill = scheme.secondary_container;
    visuals.widgets.open.weak_bg_fill = scheme.secondary_container;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, with_alpha(scheme.primary, 0.55));
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, scheme.on_secondary_container);
    visuals.widgets.open.corner_radius = radius;

    visuals.widgets.hovered.expansion = 0.0;
    visuals.widgets.active.expansion = 0.0;

    ctx.set_visuals(visuals);
}

/// Scales the alpha channel of a `Color32` by `factor in [0.0, 1.0]`.
#[inline]
pub fn with_alpha(color: Color32, factor: f32) -> Color32 {
    let a = ((color.a() as f32) * factor.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}
