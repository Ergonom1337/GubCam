//! Perceptual HCT-inspired Material 3 tonal palette & dynamic Windows color system.
//!
//! Combines exact CIE `L*` luminance tones (`T in [0, 100]`) with Oklch perceptual hue
//! and chroma preservation so that every generated `M3ColorScheme` maintains predictable,
//! WCAG AA (`>= 4.5:1`) foreground/background contrast across any Windows accent seed
//! in both Dark and Light modes.
//!
//! Strictly READ-ONLY regarding Windows OS settings (`UISettings` + read-only `RegGetValueW`
//! fallback). Never writes to the Windows registry.

use std::f32::consts::PI;

use egui::Color32;

/// Default GubCam brand accent seed (`#4F7CFF`) used when Windows accent lookup is unavailable.
pub const DEFAULT_BRAND_SEED: [u8; 3] = [0x4F, 0x7C, 0xFF];

/// Canonical Material 3 tonal stops (`0..=100`).
pub const STANDARD_TONES: [u8; 24] = [
    0, 4, 6, 10, 12, 17, 20, 22, 24, 30, 40, 50, 60, 70, 80, 87, 90, 92, 94, 95, 96, 98, 99, 100,
];

/// Converts a single 8-bit sRGB channel `[0..=255]` to linear light `[0.0..=1.0]`.
#[inline]
pub fn srgb_u8_to_linear(c: u8) -> f32 {
    let s = c as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Converts a linear light channel `[0.0..=1.0]` to an 8-bit sRGB channel `[0..=255]`.
#[inline]
pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Computes CIE D65 relative luminance `Y in [0.0..=1.0]` from linear RGB.
#[inline]
pub fn linear_rgb_to_y(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Computes WCAG 2.1 relative luminance `Y in [0.0..=1.0]` from sRGB `[u8; 3]`.
#[inline]
pub fn relative_luminance(rgb: [u8; 3]) -> f32 {
    linear_rgb_to_y(
        srgb_u8_to_linear(rgb[0]),
        srgb_u8_to_linear(rgb[1]),
        srgb_u8_to_linear(rgb[2]),
    )
}

/// Computes WCAG 2.1 contrast ratio `(L_hi + 0.05) / (L_lo + 0.05)` in `[1.0..=21.0]`.
#[allow(dead_code)]
pub fn contrast_ratio(fg: Color32, bg: Color32) -> f32 {
    let l1 = relative_luminance([fg.r(), fg.g(), fg.b()]);
    let l2 = relative_luminance([bg.r(), bg.g(), bg.b()]);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Converts CIE `L*` tone `[0.0..=100.0]` to CIE relative luminance `Y in [0.0..=1.0]`.
#[inline]
pub fn lstar_to_y(lstar: f32) -> f32 {
    let t = lstar.clamp(0.0, 100.0);
    if t <= 8.0 {
        t / 903.296_3
    } else {
        let f = (t + 16.0) / 116.0;
        f * f * f
    }
}

/// Converts CIE relative luminance `Y in [0.0..=1.0]` to CIE `L*` tone `[0.0..=100.0]`.
#[inline]
pub fn y_to_lstar(y: f32) -> f32 {
    let y = y.clamp(0.0, 1.0);
    if y <= 0.008_856_452 {
        y * 903.296_3
    } else {
        116.0 * y.cbrt() - 16.0
    }
}

/// Converts linear RGB to Oklab `(L, a, b)` (Björn Ottosson's exact matrix).
fn linear_rgb_to_oklab(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;

    let l_ = l.max(0.0).cbrt();
    let m_ = m.max(0.0).cbrt();
    let s_ = s.max(0.0).cbrt();

    (
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    )
}

/// Converts Oklab `(L, a, b)` to linear sRGB `(r, g, b)` (may be out of `[0, 1]` gamut).
#[inline]
fn oklab_to_linear_rgb(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let b_out = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;
    (r, g, b_out)
}

/// Extracts perceptual `(hue_rad, oklch_chroma, lstar_tone)` from an sRGB color.
pub fn srgb_to_hct(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = srgb_u8_to_linear(rgb[0]);
    let g = srgb_u8_to_linear(rgb[1]);
    let b = srgb_u8_to_linear(rgb[2]);
    let y = linear_rgb_to_y(r, g, b);
    let tone = y_to_lstar(y);
    let (_l, a, b_lab) = linear_rgb_to_oklab(r, g, b);
    let chroma = (a * a + b_lab * b_lab).sqrt();
    let hue = b_lab.atan2(a);
    (hue, chroma, tone)
}

/// Solves for the Oklab lightness `L` that produces exact CIE luminance `y_target` at
/// `(a, b)`, returning `Some((r, g, b))` if the resulting color lies within the sRGB gamut.
fn solve_in_gamut_rgb_at_luminance(y_target: f32, a: f32, b: f32) -> Option<(f32, f32, f32)> {
    let mut lo = 0.0_f32;
    let mut hi = 1.05_f32;
    for _ in 0..20 {
        let mid = 0.5 * (lo + hi);
        let (r, g, bl) = oklab_to_linear_rgb(mid, a, b);
        let y = linear_rgb_to_y(r, g, bl);
        if y < y_target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let l_mid = 0.5 * (lo + hi);
    let (r, g, bl) = oklab_to_linear_rgb(l_mid, a, b);
    const EPS: f32 = -0.0005;
    const MAX: f32 = 1.0005;
    if r >= EPS && r <= MAX && g >= EPS && g <= MAX && bl >= EPS && bl <= MAX {
        Some((r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), bl.clamp(0.0, 1.0)))
    } else {
        None
    }
}

/// Synthesizes an in-gamut sRGB `Color32` matching exact CIE `L*` tone `tone in [0..=100]`
/// while preserving perceptual hue `hue_rad` and up to `target_chroma` Oklch chroma.
pub fn hct_to_color32(hue_rad: f32, target_chroma: f32, tone: f32) -> Color32 {
    if tone <= 0.001 {
        return Color32::BLACK;
    }
    if tone >= 99.999 {
        return Color32::WHITE;
    }

    let y_target = lstar_to_y(tone);
    let cos_h = hue_rad.cos();
    let sin_h = hue_rad.sin();
    let max_c = target_chroma.max(0.0);

    // Fast path: full target chroma fits inside the sRGB gamut at this tone.
    if let Some((r, g, b)) =
        solve_in_gamut_rgb_at_luminance(y_target, max_c * cos_h, max_c * sin_h)
    {
        return Color32::from_rgb(
            linear_to_srgb_u8(r),
            linear_to_srgb_u8(g),
            linear_to_srgb_u8(b),
        );
    }

    // Binary search for the maximum in-gamut chroma at exact luminance `y_target`.
    let mut lo = 0.0_f32;
    let mut hi = max_c;
    let mut best = (y_target, y_target, y_target);
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        if let Some(rgb) = solve_in_gamut_rgb_at_luminance(y_target, mid * cos_h, mid * sin_h) {
            best = rgb;
            lo = mid;
        } else {
            hi = mid;
        }
    }

    Color32::from_rgb(
        linear_to_srgb_u8(best.0),
        linear_to_srgb_u8(best.1),
        linear_to_srgb_u8(best.2),
    )
}

/// Precomputed Material 3 tonal palette across the 24 standard tones (`0..=100`).
#[derive(Debug, Clone)]
pub struct TonalPalette {
    pub hue_rad: f32,
    pub chroma: f32,
    tones: [Color32; 24],
}

impl TonalPalette {
    /// Generates a tonal palette directly from an sRGB seed color.
    #[allow(dead_code)]
    pub fn from_seed(seed: [u8; 3]) -> Self {
        let (hue_rad, chroma, _tone) = srgb_to_hct(seed);
        Self::from_hue_chroma(hue_rad, chroma.clamp(0.08, 0.18))
    }

    /// Generates a tonal palette for an explicit Oklch `(hue_rad, chroma)` pair.
    pub fn from_hue_chroma(hue_rad: f32, chroma: f32) -> Self {
        let mut tones = [Color32::BLACK; 24];
        for (idx, &t) in STANDARD_TONES.iter().enumerate() {
            tones[idx] = hct_to_color32(hue_rad, chroma, t as f32);
        }
        Self {
            hue_rad,
            chroma,
            tones,
        }
    }

    /// Returns the color for a given CIE `L*` tone `0..=100`.
    pub fn tone(&self, t: u8) -> Color32 {
        if let Ok(idx) = STANDARD_TONES.binary_search(&t) {
            self.tones[idx]
        } else {
            hct_to_color32(self.hue_rad, self.chroma, t as f32)
        }
    }
}

/// Complete Material 3 semantic color scheme (Light or Dark).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3ColorScheme {
    pub primary: Color32,
    pub on_primary: Color32,
    pub primary_container: Color32,
    pub on_primary_container: Color32,

    pub secondary: Color32,
    pub on_secondary: Color32,
    pub secondary_container: Color32,
    pub on_secondary_container: Color32,

    pub tertiary: Color32,
    pub on_tertiary: Color32,
    pub tertiary_container: Color32,
    pub on_tertiary_container: Color32,

    pub error: Color32,
    pub on_error: Color32,
    pub error_container: Color32,
    pub on_error_container: Color32,

    pub background: Color32,
    pub surface: Color32,
    pub surface_dim: Color32,
    pub surface_bright: Color32,
    pub surface_container_lowest: Color32,
    pub surface_container_low: Color32,
    pub surface_container: Color32,
    pub surface_container_high: Color32,
    pub surface_container_highest: Color32,

    pub on_surface: Color32,
    pub on_surface_variant: Color32,
    pub outline: Color32,
    pub outline_variant: Color32,

    pub inverse_surface: Color32,
    pub inverse_on_surface: Color32,
    pub is_dark: bool,
}

impl M3ColorScheme {
    /// Generates a complete Material 3 Dark or Light color scheme from an sRGB seed color.
    pub fn from_seed(seed: [u8; 3], is_dark: bool) -> Self {
        let (seed_hue, seed_chroma, _) = srgb_to_hct(seed);
        let is_neutral_seed = seed_chroma < 0.025;
        let (primary_chroma, secondary_chroma, neutral_chroma, neutral_var_chroma) =
            if is_neutral_seed {
                (seed_chroma, seed_chroma * 0.5, 0.0, seed_chroma * 0.5)
            } else {
                (seed_chroma.clamp(0.08, 0.18), 0.048, 0.012, 0.024)
            };

        let primary = TonalPalette::from_hue_chroma(seed_hue, primary_chroma);
        let secondary = TonalPalette::from_hue_chroma(seed_hue, secondary_chroma);
        let tertiary = TonalPalette::from_hue_chroma(seed_hue + PI / 3.0, if is_neutral_seed { 0.03 } else { 0.095 });
        let neutral = TonalPalette::from_hue_chroma(seed_hue, neutral_chroma);
        let neutral_var = TonalPalette::from_hue_chroma(seed_hue, neutral_var_chroma);

        let (err_hue, _, _) = srgb_to_hct([0xBA, 0x1A, 0x1A]);
        let error = TonalPalette::from_hue_chroma(err_hue, 0.16);

        if is_dark {
            Self {
                primary: primary.tone(80),
                on_primary: primary.tone(20),
                primary_container: primary.tone(30),
                on_primary_container: primary.tone(90),

                secondary: secondary.tone(80),
                on_secondary: secondary.tone(20),
                secondary_container: secondary.tone(30),
                on_secondary_container: secondary.tone(90),

                tertiary: tertiary.tone(80),
                on_tertiary: tertiary.tone(20),
                tertiary_container: tertiary.tone(30),
                on_tertiary_container: tertiary.tone(90),

                error: error.tone(80),
                on_error: error.tone(20),
                error_container: error.tone(30),
                on_error_container: error.tone(90),

                background: neutral.tone(6),
                surface: neutral.tone(6),
                surface_dim: neutral.tone(6),
                surface_bright: neutral.tone(24),
                surface_container_lowest: neutral.tone(4),
                surface_container_low: neutral.tone(10),
                surface_container: neutral.tone(12),
                surface_container_high: neutral.tone(17),
                surface_container_highest: neutral.tone(22),

                on_surface: neutral.tone(90),
                on_surface_variant: neutral_var.tone(80),
                outline: neutral_var.tone(60),
                outline_variant: neutral_var.tone(30),

                inverse_surface: neutral.tone(90),
                inverse_on_surface: neutral.tone(20),
                is_dark: true,
            }
        } else {
            Self {
                primary: primary.tone(40),
                on_primary: primary.tone(100),
                primary_container: primary.tone(90),
                on_primary_container: primary.tone(10),

                secondary: secondary.tone(40),
                on_secondary: secondary.tone(100),
                secondary_container: secondary.tone(90),
                on_secondary_container: secondary.tone(10),

                tertiary: tertiary.tone(40),
                on_tertiary: tertiary.tone(100),
                tertiary_container: tertiary.tone(90),
                on_tertiary_container: tertiary.tone(10),

                error: error.tone(40),
                on_error: error.tone(100),
                error_container: error.tone(90),
                on_error_container: error.tone(10),

                background: neutral.tone(98),
                surface: neutral.tone(98),
                surface_dim: neutral.tone(87),
                surface_bright: neutral.tone(98),
                surface_container_lowest: neutral.tone(100),
                surface_container_low: neutral.tone(96),
                surface_container: neutral.tone(94),
                surface_container_high: neutral.tone(92),
                surface_container_highest: neutral.tone(90),

                on_surface: neutral.tone(10),
                on_surface_variant: neutral_var.tone(30),
                outline: neutral_var.tone(50),
                outline_variant: neutral_var.tone(80),

                inverse_surface: neutral.tone(20),
                inverse_on_surface: neutral.tone(95),
                is_dark: false,
            }
        }
    }

    /// Theme-adapted semantic success accent (live stream, Virtual Cable, VAD voice).
    #[inline]
    pub fn success(&self) -> Color32 {
        if self.is_dark {
            Color32::from_rgb(74, 222, 152)
        } else {
            Color32::from_rgb(13, 125, 86)
        }
    }

    /// Theme-adapted semantic warning accent (connecting, virtual cable, notice).
    #[inline]
    pub fn warning(&self) -> Color32 {
        if self.is_dark {
            Color32::from_rgb(251, 191, 64)
        } else {
            Color32::from_rgb(168, 102, 0)
        }
    }

    /// Theme-adapted semantic info accent (speakers, file transfer, connected).
    #[inline]
    pub fn info(&self) -> Color32 {
        if self.is_dark {
            Color32::from_rgb(112, 182, 255)
        } else {
            Color32::from_rgb(21, 101, 192)
        }
    }

    /// Subtle translucent tint derived from an accent color for status chips.
    #[inline]
    pub fn chip_fill(&self, accent: Color32) -> Color32 {
        let alpha = if self.is_dark { 42 } else { 28 };
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), alpha)
    }

    /// Converts `surface` to linear `wgpu::Color` for crisp frameless swapchain clears.
    pub fn surface_clear_color(&self) -> wgpu::Color {
        wgpu::Color {
            r: srgb_u8_to_linear(self.surface.r()) as f64,
            g: srgb_u8_to_linear(self.surface.g()) as f64,
            b: srgb_u8_to_linear(self.surface.b()) as f64,
            a: 1.0,
        }
    }
}

/// Strictly READ-ONLY Windows accent color reader.
///
/// Queries `windows::UI::ViewManagement::UISettings::GetColorValue(UIColorType::Accent)`
/// first, then falls back to read-only `HKCU\Software\Microsoft\Windows\DWM\AccentColor`
/// (`0xAABBGGRR`). Returns `None` if unavailable (callers should fall back to
/// `DEFAULT_BRAND_SEED`).
pub fn read_windows_accent_color() -> Option<[u8; 3]> {
    // 1. WinRT UISettings (read-only)
    if let Ok(settings) = windows::UI::ViewManagement::UISettings::new() {
        if let Ok(color) = settings.GetColorValue(windows::UI::ViewManagement::UIColorType::Accent)
        {
            if color.R != 0 || color.G != 0 || color.B != 0 {
                return Some([color.R, color.G, color.B]);
            }
        }
    }

    // 2. Read-only HKCU\Software\Microsoft\Windows\DWM\AccentColor and Explorer\Accent\AccentColorMenu (0xAABBGGRR)
    use windows::core::w;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    for (subkey, val_name) in [
        (w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor")),
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentColorMenu"),
        ),
    ] {
        let mut value: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                val_name,
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut size),
            )
        };
        if status == ERROR_SUCCESS {
            let r = (value & 0xFF) as u8;
            let g = ((value >> 8) & 0xFF) as u8;
            let b = ((value >> 16) & 0xFF) as u8;
            if r != 0 || g != 0 || b != 0 {
                return Some([r, g, b]);
            }
        }
    }

    None
}

/// Resolves the active accent seed and a human-readable source label.
pub fn resolve_accent_seed() -> ([u8; 3], String) {
    if let Some(rgb) = read_windows_accent_color() {
        (
            rgb,
            format!("Windows Accent (#{:02X}{:02X}{:02X})", rgb[0], rgb[1], rgb[2]),
        )
    } else {
        (
            DEFAULT_BRAND_SEED,
            format!(
                "GubCam Brand (#{:02X}{:02X}{:02X})",
                DEFAULT_BRAND_SEED[0], DEFAULT_BRAND_SEED[1], DEFAULT_BRAND_SEED[2]
            ),
        )
    }
}

/// Strictly READ-ONLY Windows Dark Mode detection.
///
/// Queries `UISettings::GetColorValue(UIColorType::Background)` luminance first,
/// falling back to read-only `AppsUseLightTheme` in `Personalize`, and finally
/// defaulting to `true` (Dark). Never writes to the registry.
pub fn read_windows_dark_mode() -> bool {
    if let Ok(settings) = windows::UI::ViewManagement::UISettings::new() {
        if let Ok(bg) =
            settings.GetColorValue(windows::UI::ViewManagement::UIColorType::Background)
        {
            return relative_luminance([bg.R, bg.G, bg.B]) < 0.5;
        }
    }

    use windows::core::w;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let mut apps_use_light: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut apps_use_light as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status == ERROR_SUCCESS {
        return apps_use_light == 0;
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wcag_contrast_passes_light_and_dark_across_seeds() {
        let seeds: [(&str, [u8; 3]); 3] = [
            ("blue", [0x4F, 0x7C, 0xFF]),
            ("emerald", [0x10, 0xB9, 0x81]),
            ("coral", [0xF9, 0x73, 0x60]),
        ];

        for (name, seed) in seeds {
            for is_dark in [false, true] {
                let scheme = M3ColorScheme::from_seed(seed, is_dark);

                let surface_cr = contrast_ratio(scheme.on_surface, scheme.surface);
                assert!(
                    surface_cr >= 4.5,
                    "{name} (dark={is_dark}): on_surface/surface contrast {surface_cr:.2} < 4.5"
                );

                let pc_cr = contrast_ratio(scheme.on_primary_container, scheme.primary_container);
                assert!(
                    pc_cr >= 4.5,
                    "{name} (dark={is_dark}): on_primary_container/primary_container contrast {pc_cr:.2} < 4.5"
                );

                let p_cr = contrast_ratio(scheme.on_primary, scheme.primary);
                assert!(
                    p_cr >= 4.5,
                    "{name} (dark={is_dark}): on_primary/primary contrast {p_cr:.2} < 4.5"
                );

                let err_cr = contrast_ratio(scheme.on_error_container, scheme.error_container);
                assert!(
                    err_cr >= 4.5,
                    "{name} (dark={is_dark}): on_error_container/error_container contrast {err_cr:.2} < 4.5"
                );
            }
        }
    }

    #[test]
    fn tonal_palette_is_monotonic_in_luminance() {
        let palette = TonalPalette::from_seed(DEFAULT_BRAND_SEED);
        let mut prev_lum = -1.0_f32;
        for &t in &STANDARD_TONES {
            let c = palette.tone(t);
            let lum = relative_luminance([c.r(), c.g(), c.b()]);
            assert!(
                lum + 1e-4 >= prev_lum,
                "Tone {t} luminance {lum} regressed below previous {prev_lum}"
            );
            prev_lum = lum;
        }
        assert_eq!(palette.tone(0), Color32::BLACK);
        assert_eq!(palette.tone(100), Color32::WHITE);
    }
}
