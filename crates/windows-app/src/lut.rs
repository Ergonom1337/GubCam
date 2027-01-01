//! 3D `.cube` LUT parser, directory scanner, and procedural M3E/cinema LUT presets.
//!
//! Data layout matches both the Adobe `.cube` specification and `wgpu::Extent3d`:
//! red varies fastest, then green, then blue (`idx = (r + g * size + b * size * size) * 4`).

use std::path::{Path, PathBuf};

/// GPU-ready 3D lookup table packed as `Rgba8Unorm` (`size^3 * 4` bytes).
#[derive(Debug, Clone)]
pub struct Lut3D {
    pub title: String,
    pub size: u32,
    pub data_rgba8: Vec<u8>,
    /// Input RGB domain minimum per `.cube` spec (`DOMAIN_MIN`).
    pub domain_min: [f32; 3],
    /// Input RGB domain maximum per `.cube` spec (`DOMAIN_MAX`).
    pub domain_max: [f32; 3],
}

/// Built-in procedural color grading LUT presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LutPreset {
    #[default]
    None,
    CinemaTealOrange,
    WarmFilm,
    NoirContrast,
}

impl LutPreset {
    pub const ALL: [Self; 4] = [
        Self::None,
        Self::CinemaTealOrange,
        Self::WarmFilm,
        Self::NoirContrast,
    ];

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::None => "Без LUT",
            Self::CinemaTealOrange => "Кино Teal/Orange",
            Self::WarmFilm => "Тёплая плёнка",
            Self::NoirContrast => "Нуар контраст",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::CinemaTealOrange => "Cinema Teal/Orange",
            Self::WarmFilm => "Warm Film",
            Self::NoirContrast => "Noir Contrast",
        }
    }
}

impl Lut3D {
    pub const PRESET_SIZE: u32 = 17;

    /// Creates an identity LUT of the given cube edge size (`2..=65`).
    pub fn identity(size: u32) -> Self {
        let size = size.clamp(2, 65);
        let mut data = Vec::with_capacity((size * size * size * 4) as usize);
        let denom = (size - 1) as f32;
        for b in 0..size {
            let bf = b as f32 / denom;
            for g in 0..size {
                let gf = g as f32 / denom;
                for r in 0..size {
                    let rf = r as f32 / denom;
                    data.push(to_u8(rf));
                    data.push(to_u8(gf));
                    data.push(to_u8(bf));
                    data.push(255);
                }
            }
        }
        Self {
            title: "Identity".to_string(),
            size,
            data_rgba8: data,
            domain_min: [0.0, 0.0, 0.0],
            domain_max: [1.0, 1.0, 1.0],
        }
    }

    /// Generates a procedural 17x17x17 3D LUT for a built-in preset.
    pub fn from_preset(preset: LutPreset) -> Self {
        if preset == LutPreset::None {
            let mut lut = Self::identity(Self::PRESET_SIZE);
            lut.title = preset.label_en().to_string();
            return lut;
        }

        let size = Self::PRESET_SIZE;
        let denom = (size - 1) as f32;
        let mut data = Vec::with_capacity((size * size * size * 4) as usize);

        for b in 0..size {
            let bf = b as f32 / denom;
            for g in 0..size {
                let gf = g as f32 / denom;
                for r in 0..size {
                    let rf = r as f32 / denom;
                    let (or, og, ob) = match preset {
                        LutPreset::None => (rf, gf, bf),
                        LutPreset::CinemaTealOrange => grade_cinema_teal_orange(rf, gf, bf),
                        LutPreset::WarmFilm => grade_warm_film(rf, gf, bf),
                        LutPreset::NoirContrast => grade_noir_contrast(rf, gf, bf),
                    };
                    data.push(to_u8(or));
                    data.push(to_u8(og));
                    data.push(to_u8(ob));
                    data.push(255);
                }
            }
        }

        Self {
            title: preset.label_en().to_string(),
            size,
            data_rgba8: data,
            domain_min: [0.0, 0.0, 0.0],
            domain_max: [1.0, 1.0, 1.0],
        }
    }

    /// Parses an Adobe `.cube` 3D LUT text payload.
    ///
    /// Supports `TITLE`, `LUT_3D_SIZE` (`2..=65`), `DOMAIN_MIN`, `DOMAIN_MAX`, `#` comments,
    /// and blank lines. Input RGB triplets are normalized against `[domain_min, domain_max]`.
    pub fn parse_cube(content: &str) -> Result<Self, String> {
        let content = content.strip_prefix('\u{FEFF}').unwrap_or(content);
        let mut title = String::from("Custom LUT");
        let mut size: Option<u32> = None;
        let mut domain_min = [0.0_f32, 0.0_f32, 0.0_f32];
        let mut domain_max = [1.0_f32, 1.0_f32, 1.0_f32];
        let mut raw_entries: Vec<[f32; 3]> = Vec::new();

        for (line_no, raw_line) in content.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // Strip inline comments if present.
            let line = match line.find('#') {
                Some(idx) => line[..idx].trim(),
                None => line,
            };
            if line.is_empty() {
                continue;
            }

            let mut parts = line.split_whitespace();
            let first = match parts.next() {
                Some(tok) => tok,
                None => continue,
            };

            if first.eq_ignore_ascii_case("TITLE") {
                let rest = line[first.len()..].trim();
                title = rest.trim_matches('"').trim().to_string();
                if title.is_empty() {
                    title = "Custom LUT".to_string();
                }
                continue;
            }

            if first.eq_ignore_ascii_case("LUT_1D_SIZE") {
                return Err("1D .cube LUTs are not supported; expected LUT_3D_SIZE".to_string());
            }

            if first.eq_ignore_ascii_case("LUT_3D_SIZE") {
                let sz_str = parts
                    .next()
                    .ok_or_else(|| format!("Line {}: missing LUT_3D_SIZE value", line_no + 1))?;
                let parsed: u32 = sz_str
                    .parse()
                    .map_err(|e| format!("Line {}: invalid LUT_3D_SIZE '{sz_str}': {e}", line_no + 1))?;
                if !(2..=65).contains(&parsed) {
                    return Err(format!(
                        "Line {}: LUT_3D_SIZE {parsed} out of supported range 2..=65",
                        line_no + 1
                    ));
                }
                size = Some(parsed);
                let expected = (parsed as usize) * (parsed as usize) * (parsed as usize);
                raw_entries.reserve(expected);
                continue;
            }

            if first.eq_ignore_ascii_case("DOMAIN_MIN") {
                domain_min = parse_vec3(parts, line_no + 1, "DOMAIN_MIN")?;
                continue;
            }

            if first.eq_ignore_ascii_case("DOMAIN_MAX") {
                domain_max = parse_vec3(parts, line_no + 1, "DOMAIN_MAX")?;
                continue;
            }

            // Skip optional header keywords such as LUT_3D_INPUT_RANGE gracefully if encountered.
            if first.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                continue;
            }

            let r = first
                .parse::<f32>()
                .map_err(|e| format!("Line {}: invalid red float '{first}': {e}", line_no + 1))?;
            let g_str = parts
                .next()
                .ok_or_else(|| format!("Line {}: missing green value", line_no + 1))?;
            let b_str = parts
                .next()
                .ok_or_else(|| format!("Line {}: missing blue value", line_no + 1))?;
            let g = g_str
                .parse::<f32>()
                .map_err(|e| format!("Line {}: invalid green float '{g_str}': {e}", line_no + 1))?;
            let b = b_str
                .parse::<f32>()
                .map_err(|e| format!("Line {}: invalid blue float '{b_str}': {e}", line_no + 1))?;
            raw_entries.push([r, g, b]);
        }

        let size = size.ok_or_else(|| "Missing LUT_3D_SIZE header".to_string())?;
        let expected = (size as usize) * (size as usize) * (size as usize);
        if raw_entries.len() != expected {
            return Err(format!(
                "Expected {expected} LUT entries for size {size}, got {}",
                raw_entries.len()
            ));
        }

        // Per Adobe .cube spec, DOMAIN_MIN/DOMAIN_MAX describe the INPUT RGB domain,
        // while table entries themselves are output RGB values in [0.0, 1.0].
        let mut data_rgba8 = Vec::with_capacity(expected * 4);
        for [r, g, b] in raw_entries {
            data_rgba8.push(to_u8(r));
            data_rgba8.push(to_u8(g));
            data_rgba8.push(to_u8(b));
            data_rgba8.push(255);
        }

        Ok(Self {
            title,
            size,
            data_rgba8,
            domain_min,
            domain_max,
        })
    }
}

/// Loads and parses a `.cube` file from disk.
pub fn load_cube_file(path: &Path) -> Result<Lut3D, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed to read LUT file {}: {e}", path.display()))?;
    let mut lut = Lut3D::parse_cube(&text)?;
    if lut.title == "Custom LUT" {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            lut.title = stem.to_string();
        }
    }
    Ok(lut)
}

/// Scans `dir` for `*.cube` files (non-recursive) and returns sorted `(display_name, path)` pairs.
pub fn scan_luts_dir(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_cube = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cube"));
        if is_cube {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("LUT")
                .to_string();
            out.push((name, path));
        }
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

fn parse_vec3<'a>(
    mut parts: impl Iterator<Item = &'a str>,
    line_no: usize,
    keyword: &str,
) -> Result<[f32; 3], String> {
    let mut out = [0.0_f32; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        let tok = parts
            .next()
            .ok_or_else(|| format!("Line {line_no}: {keyword} missing component {i}"))?;
        *slot = tok
            .parse::<f32>()
            .map_err(|e| format!("Line {line_no}: invalid {keyword} float '{tok}': {e}"))?;
    }
    Ok(out)
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[inline]
fn s_curve(x: f32, amount: f32) -> f32 {
    let c = x.clamp(0.0, 1.0);
    let smooth = c * c * (3.0 - 2.0 * c);
    c + (smooth - c) * amount
}

fn grade_cinema_teal_orange(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let shadow = (1.0 - luma).powf(1.6);
    let highlight = luma.powf(1.2);
    let nr = s_curve(r + 0.11 * highlight - 0.08 * shadow, 0.38);
    let ng = s_curve(g + 0.02 * highlight + 0.02 * shadow, 0.32);
    let nb = s_curve(b - 0.10 * highlight + 0.14 * shadow, 0.35);
    (nr, ng, nb)
}

fn grade_warm_film(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    // Gentle lifted blacks, golden highlights, subtle desaturation.
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let lift = 0.03;
    let sr = r * 0.96 + luma * 0.04;
    let sg = g * 0.96 + luma * 0.04;
    let sb = b * 0.92 + luma * 0.08;
    let nr = lift + (1.0 - lift) * (sr * 1.06 + 0.015).clamp(0.0, 1.0);
    let ng = lift + (1.0 - lift) * (sg * 1.01 + 0.005).clamp(0.0, 1.0);
    let nb = lift + (1.0 - lift) * (sb * 0.88).clamp(0.0, 1.0);
    (s_curve(nr, 0.22), s_curve(ng, 0.22), s_curve(nb, 0.20))
}

fn grade_noir_contrast(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let c = s_curve((luma - 0.5) * 1.28 + 0.5, 0.65);
    // Crisp monochrome with a whisper of cool silver tone in shadows.
    let nr = c * 0.985;
    let ng = c * 0.992;
    let nb = (c * 1.02).clamp(0.0, 1.0);
    (nr, ng, nb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cube_multiline_title_size_and_corners() {
        let cube = r#"
# Comment line
TITLE "Test Cube"
DOMAIN_MIN 0.0 0.0 0.0
DOMAIN_MAX 2.0 2.0 2.0
LUT_3D_SIZE 2

0.0 0.0 0.0
2.0 0.0 0.0
0.0 2.0 0.0
2.0 2.0 0.0
0.0 0.0 2.0 # inline comment
2.0 0.0 2.0
0.0 2.0 2.0
2.0 2.0 2.0
"#;
        let lut = Lut3D::parse_cube(cube).expect("parse valid .cube");
        assert_eq!(lut.title, "Test Cube");
        assert_eq!(lut.size, 2);
        assert_eq!(lut.data_rgba8.len(), 2 * 2 * 2 * 4);
        // (0,0,0) -> black
        assert_eq!(&lut.data_rgba8[0..4], &[0, 0, 0, 255]);
        // (1,0,0) red-fastest -> red
        assert_eq!(&lut.data_rgba8[4..8], &[255, 0, 0, 255]);
        // (0,1,0) -> green
        assert_eq!(&lut.data_rgba8[8..12], &[0, 255, 0, 255]);
        // (0,0,1) -> blue
        assert_eq!(&lut.data_rgba8[16..20], &[0, 0, 255, 255]);
        // (1,1,1) -> white
        assert_eq!(&lut.data_rgba8[28..32], &[255, 255, 255, 255]);
    }

    #[test]
    fn identity_lut_preserves_rgb() {
        let lut = Lut3D::identity(5);
        assert_eq!(lut.size, 5);
        assert_eq!(lut.data_rgba8.len(), 5 * 5 * 5 * 4);
        for b in 0..5u32 {
            for g in 0..5u32 {
                for r in 0..5u32 {
                    let idx = ((r + g * 5 + b * 25) * 4) as usize;
                    assert_eq!(lut.data_rgba8[idx], (r as f32 / 4.0 * 255.0).round() as u8);
                    assert_eq!(lut.data_rgba8[idx + 1], (g as f32 / 4.0 * 255.0).round() as u8);
                    assert_eq!(lut.data_rgba8[idx + 2], (b as f32 / 4.0 * 255.0).round() as u8);
                    assert_eq!(lut.data_rgba8[idx + 3], 255);
                }
            }
        }
    }

    #[test]
    fn cube_domain_min_max_preserved_without_rescaling_output() {
        let cube = "\
TITLE \"Legal Domain\"
LUT_3D_SIZE 2
DOMAIN_MIN 0.0625 0.0625 0.0625
DOMAIN_MAX 0.9375 0.9375 0.9375
0.0 0.0 0.0
1.0 0.0 0.0
0.0 1.0 0.0
1.0 1.0 0.0
0.0 0.0 1.0
1.0 0.0 1.0
0.0 1.0 1.0
1.0 1.0 1.0
";
        let lut = Lut3D::parse_cube(cube).expect("parse should succeed");
        assert!((lut.domain_min[0] - 0.0625).abs() < 1e-5);
        assert!((lut.domain_max[0] - 0.9375).abs() < 1e-5);
        // Output table values remain unscaled [0..1] -> [0, 255]
        assert_eq!(&lut.data_rgba8[0..4], &[0, 0, 0, 255]);
        assert_eq!(&lut.data_rgba8[4..8], &[255, 0, 0, 255]);
        assert_eq!(&lut.data_rgba8[28..32], &[255, 255, 255, 255]);
    }

    #[test]
    fn builtin_presets_have_valid_sizes() {
        for preset in LutPreset::ALL {
            let lut = Lut3D::from_preset(preset);
            assert_eq!(lut.size, Lut3D::PRESET_SIZE);
            assert_eq!(
                lut.data_rgba8.len(),
                (Lut3D::PRESET_SIZE * Lut3D::PRESET_SIZE * Lut3D::PRESET_SIZE * 4) as usize
            );
            assert!(!preset.label_ru().is_empty());
            assert!(!preset.label_en().is_empty());
        }
    }

    #[test]
    fn parse_cube_with_utf8_bom_succeeds() {
        let cube = "\u{FEFF}TITLE \"BOM Cube\"\nLUT_3D_SIZE 2\n\
0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let lut = Lut3D::parse_cube(cube).expect("BOM-prefixed .cube should parse cleanly");
        assert_eq!(lut.title, "BOM Cube");
        assert_eq!(lut.size, 2);
        assert_eq!(&lut.data_rgba8[28..32], &[255, 255, 255, 255]);
    }
}
