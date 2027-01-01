//! Shared wgpu 30 rendering pipeline: YUV420p -> BT.709 RGBA8 master texture, Clean Feed blit,
//! and on-demand GPU WGSL `Rgba8Unorm -> NV12` compute pass with double-buffered async readback.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use windows_vcam::SLOT_BYTE_CAPACITY;

use crate::decoder::DecodedFrame;
use crate::lut::Lut3D;

/// GPU color grading, orientation, mirror, privacy shield, and freeze-frame settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorGradeParams {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub temperature: f32,
    pub sharpness: f32,
    pub lut_strength: f32,
    pub rotation_steps: u32,
    pub mirror_x: bool,
    pub mirror_y: bool,
    pub privacy_shield: bool,
    pub freeze_frame: bool,
    /// `0 = Original/Auto`, `1 = 16:9`, `2 = 4:3`, `3 = 1:1`
    pub aspect_mode: u32,
    /// Pan offset (`-1.0..=1.0`) along the cropped axis when `aspect_mode != 0`.
    pub crop_offset: f32,
}

impl Default for ColorGradeParams {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            temperature: 0.0,
            sharpness: 0.0,
            lut_strength: 0.0,
            rotation_steps: 0,
            mirror_x: false,
            mirror_y: false,
            privacy_shield: false,
            freeze_frame: false,
            aspect_mode: 0,
            crop_offset: 0.0,
        }
    }
}

const FLAG_MIRROR_X: u32 = 1 << 0;
const FLAG_MIRROR_Y: u32 = 1 << 1;
const FLAG_PRIVACY_SHIELD: u32 = 1 << 2;
const FLAG_FRONT_CAM: u32 = 1 << 3;
const FLAG_NV12: u32 = 1 << 4;

const YUV_TO_RGBA_WGSL: &str = r#"
struct GradeUniforms {
    brightness: f32,
    contrast: f32,
    saturation: f32,
    temperature: f32,
    sharpness: f32,
    lut_strength: f32,
    lut_size: f32,
    rotation_steps: u32,
    flags: u32,
    src_w: f32,
    src_h: f32,
    sensor_rot_steps: u32,
    lut_domain_min: vec4<f32>,
    lut_domain_max: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var out: VsOut;
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var u_tex: texture_2d<f32>;
@group(0) @binding(2) var v_tex: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var<uniform> grade: GradeUniforms;
@group(0) @binding(5) var lut_tex: texture_3d<f32>;
@group(0) @binding(6) var lut_samp: sampler;
@group(0) @binding(7) var nv12_uv_tex: texture_2d<f32>;

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - b + vec2<f32>(r, r);
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
    return length(pa - ba * h);
}

fn draw_privacy_shield(out_uv: vec2<f32>) -> vec4<f32> {
    let total_rot = (grade.rotation_steps + grade.sensor_rot_steps) & 3u;
    let up_w = select(grade.src_w, grade.src_h, (total_rot & 1u) == 1u);
    let up_h = select(grade.src_h, grade.src_w, (total_rot & 1u) == 1u);
    let aspect_mode = (grade.flags >> 16u) & 0xFu;
    var out_aspect = up_w / max(up_h, 1.0);
    if (aspect_mode == 1u) { out_aspect = 16.0 / 9.0; }
    else if (aspect_mode == 2u) { out_aspect = 4.0 / 3.0; }
    else if (aspect_mode == 3u) { out_aspect = 1.0; }
    var p = out_uv - vec2<f32>(0.5, 0.5);
    if (out_aspect >= 1.0) {
        p.x = p.x * out_aspect;
    } else {
        p.y = p.y / max(out_aspect, 0.1);
    }

    // Smooth dark ambient backdrop with soft diagonal vignette
    let radial = length(p * vec2<f32>(0.9, 1.1));
    let bg_a = vec3<f32>(0.055, 0.062, 0.075);
    let bg_b = vec3<f32>(0.026, 0.029, 0.036);
    var col = mix(bg_a, bg_b, clamp(radial * 1.15, 0.0, 1.0));

    // Soft ambient halo glow behind center badge
    let glow = exp(-dot(p, p) * 7.5);
    col = col + vec3<f32>(0.08, 0.11, 0.09) * glow;

    // Sleek frosted rounded squircle pill container
    let card_d = sd_rounded_box(p, vec2<f32>(0.17, 0.17), 0.055);
    let card_fill = 1.0 - smoothstep(-0.003, 0.003, card_d);
    let card_border = 1.0 - smoothstep(0.0, 0.005, abs(card_d));
    col = mix(col, vec3<f32>(0.115, 0.125, 0.145), card_fill * 0.90);
    col = mix(col, vec3<f32>(0.34, 0.37, 0.42), card_border * 0.55);

    // Minimalist rounded camera body + lens outline
    let body_d = sd_rounded_box(p + vec2<f32>(0.014, 0.0), vec2<f32>(0.064, 0.044), 0.016);
    let body_ring = 1.0 - smoothstep(0.0, 0.007, abs(body_d));
    let lens_d = length(p + vec2<f32>(0.014, 0.0)) - 0.018;
    let lens_ring = 1.0 - smoothstep(0.0, 0.006, abs(lens_d));
    let tri_d = sd_segment(p, vec2<f32>(0.056, -0.012), vec2<f32>(0.082, -0.026));
    let tri_d2 = sd_segment(p, vec2<f32>(0.082, -0.026), vec2<f32>(0.082, 0.026));
    let tri_d3 = sd_segment(p, vec2<f32>(0.082, 0.026), vec2<f32>(0.056, 0.012));
    let cone_edge = 1.0 - smoothstep(0.004, 0.0085, min(tri_d, min(tri_d2, tri_d3)));

    let icon_col = vec3<f32>(0.86, 0.89, 0.92);
    let icon_mask = max(body_ring, max(lens_ring * 0.92, cone_edge * 0.85));
    col = mix(col, icon_col, icon_mask * 0.92);

    // Clean recessed diagonal slash with dark knockout gap (modern Lucide camera-off look)
    let slash_d = sd_segment(p, vec2<f32>(-0.072, -0.072), vec2<f32>(0.072, 0.072));
    let slash_gap = 1.0 - smoothstep(0.014, 0.020, slash_d);
    let slash_line = 1.0 - smoothstep(0.0055, 0.0095, slash_d);
    col = mix(col, vec3<f32>(0.105, 0.115, 0.135), slash_gap * card_fill * 0.96);
    col = mix(col, vec3<f32>(0.90, 0.92, 0.95), slash_line * 0.96);

    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if ((grade.flags & 4u) != 0u) {
        return draw_privacy_shield(in.uv);
    }

    // 1. User mirror X / Y in output space
    var uv = in.uv;
    if ((grade.flags & 1u) != 0u) {
        uv.x = 1.0 - uv.x;
    }
    if ((grade.flags & 2u) != 0u) {
        uv.y = 1.0 - uv.y;
    }

    // 2. Center-crop UV if output aspect_mode != 0 (encoded in upper 16 bits of flags)
    let aspect_mode = (grade.flags >> 16u) & 0xFu;
    if (aspect_mode != 0u) {
        let total_rot = (grade.rotation_steps + grade.sensor_rot_steps) & 3u;
        let up_w = select(grade.src_w, grade.src_h, (total_rot & 1u) == 1u);
        let up_h = select(grade.src_h, grade.src_w, (total_rot & 1u) == 1u);
        let src_a = up_w / max(up_h, 1.0);
        var tgt_a = src_a;
        if (aspect_mode == 1u) { tgt_a = 16.0 / 9.0; }
        else if (aspect_mode == 2u) { tgt_a = 4.0 / 3.0; }
        else if (aspect_mode == 3u) { tgt_a = 1.0; }
        let crop_off = clamp(grade.lut_domain_min.w, -1.0, 1.0);
        if (src_a > tgt_a) {
            let s = tgt_a / src_a;
            let center = 0.5 + crop_off * 0.5 * (1.0 - s);
            uv.x = (uv.x - 0.5) * s + center;
        } else if (src_a < tgt_a) {
            let s = src_a / tgt_a;
            let center = 0.5 + crop_off * 0.5 * (1.0 - s);
            uv.y = (uv.y - 0.5) * s + center;
        }
    }

    // 3. Undo user rotation (0/1/2/3 CCW steps matching Android TextureView)
    let urot = grade.rotation_steps & 3u;
    var puv = uv;
    if (urot == 1u) {
        puv = vec2<f32>(uv.y, 1.0 - uv.x);
    } else if (urot == 2u) {
        puv = vec2<f32>(1.0 - uv.x, 1.0 - uv.y);
    } else if (urot == 3u) {
        puv = vec2<f32>(1.0 - uv.y, uv.x);
    }

    // 4. Undo natural front-camera mirror BEFORE sensor rotation (matches Android preview 1:1!)
    if ((grade.flags & 8u) != 0u) {
        puv.x = 1.0 - puv.x;
    }

    // 5. Undo sensor rotation (0/1/2/3)
    let srot = grade.sensor_rot_steps & 3u;
    var src_uv = puv;
    if (srot == 1u) {
        src_uv = vec2<f32>(puv.y, 1.0 - puv.x);
    } else if (srot == 2u) {
        src_uv = vec2<f32>(1.0 - puv.x, 1.0 - puv.y);
    } else if (srot == 3u) {
        src_uv = vec2<f32>(1.0 - puv.y, puv.x);
    }

    var y_raw = textureSample(y_tex, samp, src_uv).r;
    if (grade.sharpness > 0.001) {
        let texel = vec2<f32>(1.0 / max(grade.src_w, 1.0), 1.0 / max(grade.src_h, 1.0));
        let y_l = textureSample(y_tex, samp, src_uv + vec2<f32>(-texel.x, 0.0)).r;
        let y_r = textureSample(y_tex, samp, src_uv + vec2<f32>( texel.x, 0.0)).r;
        let y_u = textureSample(y_tex, samp, src_uv + vec2<f32>(0.0, -texel.y)).r;
        let y_d = textureSample(y_tex, samp, src_uv + vec2<f32>(0.0,  texel.y)).r;
        let y_ul = textureSample(y_tex, samp, src_uv + vec2<f32>(-texel.x, -texel.y)).r;
        let y_ur = textureSample(y_tex, samp, src_uv + vec2<f32>( texel.x, -texel.y)).r;
        let y_dl = textureSample(y_tex, samp, src_uv + vec2<f32>(-texel.x,  texel.y)).r;
        let y_dr = textureSample(y_tex, samp, src_uv + vec2<f32>( texel.x,  texel.y)).r;
        let blur = (y_l + y_r + y_u + y_d) * 0.125 + (y_ul + y_ur + y_dl + y_dr) * 0.0625 + y_raw * 0.25;
        y_raw = clamp(y_raw + (y_raw - blur) * grade.sharpness * 1.8, 0.0, 1.0);
    }

    var u_raw = 0.5;
    var v_raw = 0.5;
    if ((grade.flags & 16u) != 0u) {
        let uv_rg = textureSample(nv12_uv_tex, samp, src_uv).rg;
        u_raw = uv_rg.r;
        v_raw = uv_rg.g;
    } else {
        u_raw = textureSample(u_tex, samp, src_uv).r;
        v_raw = textureSample(v_tex, samp, src_uv).r;
    }

    // BT.709 Limited Range (16..235 luma, 16..240 chroma) -> RGB
    let y = (y_raw - (16.0 / 255.0)) * (255.0 / 219.0);
    let cb = (u_raw - (128.0 / 255.0)) * (255.0 / 224.0);
    let cr = (v_raw - (128.0 / 255.0)) * (255.0 / 224.0);

    var rgb = vec3<f32>(
        y + 1.5748 * cr,
        y - 0.187324 * cb - 0.468124 * cr,
        y + 1.8556 * cb,
    );
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));

    // Brightness & Contrast
    rgb = (rgb - vec3<f32>(0.5)) * grade.contrast + vec3<f32>(0.5) + vec3<f32>(grade.brightness);

    // Warm/cool white-balance temperature shift
    rgb.r = rgb.r + grade.temperature * 0.12;
    rgb.g = rgb.g + grade.temperature * 0.02;
    rgb.b = rgb.b - grade.temperature * 0.12;

    // Saturation around BT.709 luminance
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, grade.saturation);
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));

    // Trilinear 3D LUT lookup blended by lut_strength (input normalized by DOMAIN_MIN/MAX)
    if (grade.lut_strength > 0.001 && grade.lut_size >= 2.0) {
        let dom_span = max(grade.lut_domain_max.xyz - grade.lut_domain_min.xyz, vec3<f32>(1e-5));
        let dom_rgb = clamp((rgb - grade.lut_domain_min.xyz) / dom_span, vec3<f32>(0.0), vec3<f32>(1.0));
        let scale = (grade.lut_size - 1.0) / grade.lut_size;
        let offset = 0.5 / grade.lut_size;
        let lut_coord = dom_rgb * scale + vec3<f32>(offset);
        let graded = textureSample(lut_tex, lut_samp, lut_coord).rgb;
        rgb = mix(rgb, graded, clamp(grade.lut_strength, 0.0, 1.0));
    }

    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
"#;

const CLEAN_FEED_WGSL: &str = r#"
struct Uniforms {
    scale: vec2<f32>,
    _pad: vec2<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var out: VsOut;
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> params: Uniforms;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let centered = (in.uv - vec2<f32>(0.5, 0.5)) / params.scale + vec2<f32>(0.5, 0.5);
    if (centered.x < 0.0 || centered.x > 1.0 || centered.y < 0.0 || centered.y > 1.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let c = textureSample(src_tex, samp, centered);
    return vec4<f32>(c.rgb, 1.0);
}
"#;

// BT.709 limited-range Rgba8Unorm -> packed NV12 compute pass.
// Each thread processes a 4x2 pixel block and writes two Y u32 words + one interleaved UV u32 word
// so there are zero cross-thread write races and no atomic operations.
const RGBA_TO_NV12_WGSL: &str = r#"
struct Nv12Params {
    width: u32,
    height: u32,
    y_stride: u32,
    uv_offset: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> dst_nv12: array<u32>;
@group(0) @binding(2) var<uniform> params: Nv12Params;

fn rgb_to_y(rgb: vec3<f32>) -> u32 {
    let y = 16.0 + 219.0 * (0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b);
    return u32(clamp(round(y), 16.0, 235.0));
}

fn rgb_to_uv_pair(rgb: vec3<f32>) -> vec2<u32> {
    let cb = -0.114572 * rgb.r - 0.385428 * rgb.g + 0.5 * rgb.b;
    let cr = 0.5 * rgb.r - 0.454153 * rgb.g - 0.045847 * rgb.b;
    let u = u32(clamp(round(128.0 + 224.0 * cb), 16.0, 240.0));
    let v = u32(clamp(round(128.0 + 224.0 * cr), 16.0, 240.0));
    return vec2<u32>(u, v);
}

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let blocks_x = (params.width + 3u) / 4u;
    let blocks_y = params.height / 2u;
    if (gid.x >= blocks_x || gid.y >= blocks_y) {
        return;
    }

    let src_dims = textureDimensions(src_tex);
    let max_x = i32(max(src_dims.x, 1u) - 1u);
    let max_y = i32(max(src_dims.y, 1u) - 1u);
    let need_scale = src_dims.x != params.width || src_dims.y != params.height;

    let x0 = gid.x * 4u;
    let y0 = gid.y * 2u;

    var rx0: i32;
    var rx1: i32;
    var rx2: i32;
    var rx3: i32;
    var ry0: i32;
    var ry1: i32;
    if (need_scale) {
        let sx = f32(src_dims.x) / f32(max(params.width, 1u));
        let sy = f32(src_dims.y) / f32(max(params.height, 1u));
        rx0 = min(i32((f32(x0) + 0.5) * sx), max_x);
        rx1 = min(i32((f32(x0 + 1u) + 0.5) * sx), max_x);
        rx2 = min(i32((f32(x0 + 2u) + 0.5) * sx), max_x);
        rx3 = min(i32((f32(x0 + 3u) + 0.5) * sx), max_x);
        ry0 = min(i32((f32(y0) + 0.5) * sy), max_y);
        ry1 = min(i32((f32(y0 + 1u) + 0.5) * sy), max_y);
    } else {
        rx0 = min(i32(x0), max_x);
        rx1 = min(i32(x0 + 1u), max_x);
        rx2 = min(i32(x0 + 2u), max_x);
        rx3 = min(i32(x0 + 3u), max_x);
        ry0 = min(i32(y0), max_y);
        ry1 = min(i32(y0 + 1u), max_y);
    }

    let c00 = textureLoad(src_tex, vec2<i32>(rx0, ry0), 0).rgb;
    let c10 = textureLoad(src_tex, vec2<i32>(rx1, ry0), 0).rgb;
    let c20 = textureLoad(src_tex, vec2<i32>(rx2, ry0), 0).rgb;
    let c30 = textureLoad(src_tex, vec2<i32>(rx3, ry0), 0).rgb;

    let c01 = textureLoad(src_tex, vec2<i32>(rx0, ry1), 0).rgb;
    let c11 = textureLoad(src_tex, vec2<i32>(rx1, ry1), 0).rgb;
    let c21 = textureLoad(src_tex, vec2<i32>(rx2, ry1), 0).rgb;
    let c31 = textureLoad(src_tex, vec2<i32>(rx3, ry1), 0).rgb;

    let row_words = params.y_stride / 4u;
    let has_right_pair = (x0 + 2u) < params.width;

    var y_word0 = rgb_to_y(c00) | (rgb_to_y(c10) << 8u);
    var y_word1 = rgb_to_y(c01) | (rgb_to_y(c11) << 8u);
    if (has_right_pair) {
        y_word0 = y_word0 | (rgb_to_y(c20) << 16u) | (rgb_to_y(c30) << 24u);
        y_word1 = y_word1 | (rgb_to_y(c21) << 16u) | (rgb_to_y(c31) << 24u);
    }

    dst_nv12[y0 * row_words + gid.x] = y_word0;
    dst_nv12[(y0 + 1u) * row_words + gid.x] = y_word1;

    let avg0 = (c00 + c10 + c01 + c11) * 0.25;
    let uv0 = rgb_to_uv_pair(avg0);
    var uv_word = uv0.x | (uv0.y << 8u);
    if (has_right_pair) {
        let avg1 = (c20 + c30 + c21 + c31) * 0.25;
        let uv1 = rgb_to_uv_pair(avg1);
        uv_word = uv_word | (uv1.x << 16u) | (uv1.y << 24u);
    }

    let uv_base_word = params.uv_offset / 4u;
    dst_nv12[uv_base_word + gid.y * row_words + gid.x] = uv_word;
}
"#;

/// Borrowed view over a completed GPU-readback NV12 frame inside a mapped staging buffer.
pub struct Nv12FrameRef<'a> {
    pub width: u32,
    pub height: u32,
    pub y_plane: &'a [u8],
    pub y_stride: u32,
    pub uv_plane: &'a [u8],
    pub uv_stride: u32,
    pub timestamp_100ns: i64,
}

struct Nv12StagingSlot {
    buffer: wgpu::Buffer,
    capacity: u64,
    width: u32,
    height: u32,
    y_stride: u32,
    uv_offset: usize,
    uv_stride: u32,
    total_bytes: usize,
    timestamp_100ns: i64,
    submit_seq: u64,
    in_flight: bool,
    map_result: Arc<Mutex<Option<Result<(), String>>>>,
}

impl Nv12StagingSlot {
    fn new(device: &wgpu::Device, label: &str, capacity: u64) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: capacity.max(4),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity: capacity.max(4),
            width: 0,
            height: 0,
            y_stride: 0,
            uv_offset: 0,
            uv_stride: 0,
            total_bytes: 0,
            timestamp_100ns: 0,
            submit_seq: 0,
            in_flight: false,
            map_result: Arc::new(Mutex::new(None)),
        }
    }
}

fn nv12_layout(raw_width: u32, raw_height: u32) -> Option<(u32, u32, u32, usize, u32, usize)> {
    const MAX_DIM: u32 = 3840;
    if raw_width < 2 || raw_height < 2 {
        return None;
    }
    let mut w = (raw_width & !1).max(2);
    let mut h = (raw_height & !1).max(2);
    let max_axis = w.max(h);
    if max_axis > MAX_DIM {
        let scale = MAX_DIM as f64 / max_axis as f64;
        w = (((w as f64 * scale).floor() as u32) & !1).max(2);
        h = (((h as f64 * scale).floor() as u32) & !1).max(2);
    }
    let mut y_stride = (w + 3) & !3;
    let mut uv_offset = (y_stride as usize) * (h as usize);
    let mut uv_stride = y_stride;
    let mut total_bytes = uv_offset + (uv_stride as usize) * ((h / 2) as usize);
    if total_bytes > SLOT_BYTE_CAPACITY {
        let scale = ((SLOT_BYTE_CAPACITY as f64) / (total_bytes as f64)).sqrt() * 0.999;
        w = (((w as f64 * scale).floor() as u32) & !1).max(2);
        h = (((h as f64 * scale).floor() as u32) & !1).max(2);
        y_stride = (w + 3) & !3;
        uv_offset = (y_stride as usize) * (h as usize);
        uv_stride = y_stride;
        total_bytes = uv_offset + (uv_stride as usize) * ((h / 2) as usize);
        if total_bytes > SLOT_BYTE_CAPACITY {
            return None;
        }
    }
    Some((w, h, y_stride, uv_offset, uv_stride, total_bytes))
}

/// Prefer a gamma-space format so egui and BT.709 RGB match without double-gamma encoding.
pub fn choose_preferred_surface_format(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
) -> wgpu::TextureFormat {
    let caps = surface.get_capabilities(adapter);
    if caps.formats.contains(&wgpu::TextureFormat::Bgra8Unorm) {
        return wgpu::TextureFormat::Bgra8Unorm;
    }
    if caps.formats.contains(&wgpu::TextureFormat::Rgba8Unorm) {
        return wgpu::TextureFormat::Rgba8Unorm;
    }
    caps.formats
        .first()
        .copied()
        .unwrap_or(wgpu::TextureFormat::Bgra8Unorm)
}

/// Prefer `PreMultiplied` alpha for `DirectComposition` (`DxgiFromVisual`) so Windows 11 DWM
/// composites the window at native desktop refresh rate without Independent Flip / MPO / VRR.
pub fn choose_preferred_alpha_mode(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
) -> wgpu::CompositeAlphaMode {
    let caps = surface.get_capabilities(adapter);
    for mode in [
        wgpu::CompositeAlphaMode::PreMultiplied,
        wgpu::CompositeAlphaMode::Opaque,
        wgpu::CompositeAlphaMode::Auto,
    ] {
        if caps.alpha_modes.contains(&mode) {
            return mode;
        }
    }
    caps.alpha_modes
        .first()
        .copied()
        .unwrap_or(wgpu::CompositeAlphaMode::Auto)
}

/// Shared GPU context and video rendering pipeline used by both the Main Window and Clean Feed.
pub struct VideoRenderer {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub adapter_info: wgpu::AdapterInfo,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub presentation_system: &'static str,

    sampler: wgpu::Sampler,
    lut_sampler: wgpu::Sampler,
    yuv_bgl: wgpu::BindGroupLayout,
    yuv_pipeline: wgpu::RenderPipeline,
    grade_uniform_buf: wgpu::Buffer,
    color_grade: ColorGradeParams,
    sensor_rotation_steps: u32,
    is_front_camera: bool,
    lut_size: u32,
    lut_domain_min: [f32; 3],
    lut_domain_max: [f32; 3],
    lut_tex: wgpu::Texture,
    lut_view: wgpu::TextureView,

    cf_bgl: wgpu::BindGroupLayout,
    cf_uniform_buf: wgpu::Buffer,
    cf_pipeline: Option<(wgpu::TextureFormat, wgpu::RenderPipeline)>,

    src_width: u32,
    src_height: u32,
    video_width: u32,
    video_height: u32,
    y_tex: wgpu::Texture,
    u_tex: wgpu::Texture,
    v_tex: wgpu::Texture,
    nv12_uv_tex: wgpu::Texture,
    y_view: wgpu::TextureView,
    u_view: wgpu::TextureView,
    v_view: wgpu::TextureView,
    nv12_uv_view: wgpu::TextureView,
    yuv_bg: wgpu::BindGroup,
    last_frame_is_nv12: bool,

    master_tex: wgpu::Texture,
    master_view: wgpu::TextureView,
    cf_bg: wgpu::BindGroup,
    has_live_frame: bool,
    master_generation: u64,
    master_yuv_dirty: bool,

    // On-demand GPU Rgba8Unorm -> NV12 compute pipeline + double-buffered async staging readback
    nv12_bgl: wgpu::BindGroupLayout,
    nv12_pipeline: wgpu::ComputePipeline,
    nv12_uniform_buf: wgpu::Buffer,
    nv12_storage_buf: wgpu::Buffer,
    nv12_storage_capacity: u64,
    nv12_bg: wgpu::BindGroup,
    nv12_staging: [Nv12StagingSlot; 2],
    nv12_submit_seq: u64,
}

impl VideoRenderer {
    pub fn new(initial_surface_hint: Option<&wgpu::Surface<'_>>) -> Result<Self, String> {
        // wgpu 30 dropped Backends::DX11; prefer DX12 with DirectComposition (DxgiFromVisual)
        // on Windows so swapchains stay inside DWM visual composition (never triggering VRR/G-Sync
        // Independent Flip drops to video cadence or stalling window drags).
        let try_create = |backends: wgpu::Backends,
                          dx12_visual: bool|
         -> Result<(wgpu::Instance, wgpu::Adapter, &'static str), String> {
            let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
            desc.backends = backends;
            let pres_label = if backends.contains(wgpu::Backends::DX12) && dx12_visual {
                desc.backend_options.dx12.presentation_system =
                    wgpu::Dx12SwapchainKind::DxgiFromVisual;
                "DirectComposition (DxgiFromVisual)"
            } else if backends.contains(wgpu::Backends::DX12) {
                desc.backend_options.dx12.presentation_system =
                    wgpu::Dx12SwapchainKind::DxgiFromHwnd;
                "DXGI (DxgiFromHwnd)"
            } else {
                "Vulkan/GL"
            };
            let instance = wgpu::Instance::new(desc);
            let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: initial_surface_hint,
                apply_limit_buckets: false,
            }))
            .map_err(|e| format!("Failed to request wgpu adapter ({backends:?}): {e}"))?;
            Ok((instance, adapter, pres_label))
        };
        let (instance, adapter, presentation_system) = try_create(wgpu::Backends::DX12, true)
            .or_else(|vis_err| {
                tracing::warn!("{vis_err}; falling back to DxgiFromHwnd");
                try_create(wgpu::Backends::DX12, false)
            })
            .or_else(|dx_err| {
                tracing::warn!("{dx_err}; falling back to Vulkan/GL");
                try_create(wgpu::Backends::VULKAN | wgpu::Backends::GL, false)
            })?;

        let adapter_info = adapter.get_info();
        tracing::info!(
            adapter = %adapter_info.name,
            backend = ?adapter_info.backend,
            device_type = ?adapter_info.device_type,
            presentation = %presentation_system,
            "Initialized wgpu GPU adapter"
        );

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("gubcam_device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::default(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| format!("Failed to request wgpu device: {e}"))?;

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("gubcam_linear_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let lut_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("gubcam_lut_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let yuv_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gubcam_yuv_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let grade_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gubcam_grade_uniform"),
            size: 80,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let default_lut = Lut3D::identity(2);
        let (lut_tex, lut_view) = Self::create_lut_texture(&device, &queue, &default_lut);

        let yuv_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gubcam_yuv_to_rgba"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(YUV_TO_RGBA_WGSL)),
        });

        let yuv_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gubcam_yuv_pipeline_layout"),
            bind_group_layouts: &[Some(&yuv_bgl)],
            immediate_size: 0,
        });

        let yuv_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gubcam_yuv_pipeline"),
            layout: Some(&yuv_layout),
            vertex: wgpu::VertexState {
                module: &yuv_shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &yuv_shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let cf_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gubcam_clean_feed_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let cf_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gubcam_cf_uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let initial_w = 640u32;
        let initial_h = 360u32;
        let (y_tex, u_tex, v_tex, nv12_uv_tex, y_view, u_view, v_view, nv12_uv_view, yuv_bg) =
            Self::allocate_yuv_planes(
                &device,
                &yuv_bgl,
                &sampler,
                &grade_uniform_buf,
                &lut_view,
                &lut_sampler,
                initial_w,
                initial_h,
            );
        let (master_tex, master_view, cf_bg) = Self::allocate_master_target(
            &device,
            &cf_bgl,
            &sampler,
            &cf_uniform_buf,
            initial_w,
            initial_h,
        );

        let nv12_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gubcam_nv12_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let nv12_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gubcam_rgba_to_nv12"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(RGBA_TO_NV12_WGSL)),
        });

        let nv12_layout_obj = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gubcam_nv12_pipeline_layout"),
            bind_group_layouts: &[Some(&nv12_bgl)],
            immediate_size: 0,
        });

        let nv12_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gubcam_nv12_pipeline"),
            layout: Some(&nv12_layout_obj),
            module: &nv12_shader,
            entry_point: Some("cs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let nv12_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gubcam_nv12_uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let initial_nv12_bytes = nv12_layout(initial_w, initial_h)
            .map(|(_, _, _, _, _, total)| total as u64)
            .unwrap_or(640 * 360 * 3 / 2);

        let nv12_storage_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gubcam_nv12_storage"),
            size: initial_nv12_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let nv12_bg = Self::create_nv12_bind_group(
            &device,
            &nv12_bgl,
            &master_view,
            &nv12_storage_buf,
            &nv12_uniform_buf,
        );

        let nv12_staging = [
            Nv12StagingSlot::new(&device, "gubcam_nv12_staging_0", initial_nv12_bytes),
            Nv12StagingSlot::new(&device, "gubcam_nv12_staging_1", initial_nv12_bytes),
        ];

        let renderer = Self {
            instance,
            adapter,
            adapter_info,
            device,
            queue,
            presentation_system,
            sampler,
            lut_sampler,
            yuv_bgl,
            yuv_pipeline,
            grade_uniform_buf,
            color_grade: ColorGradeParams::default(),
            sensor_rotation_steps: 0,
            is_front_camera: false,
            lut_size: default_lut.size,
            lut_domain_min: default_lut.domain_min,
            lut_domain_max: default_lut.domain_max,
            lut_tex,
            lut_view,
            cf_bgl,
            cf_uniform_buf,
            cf_pipeline: None,
            src_width: initial_w,
            src_height: initial_h,
            video_width: initial_w,
            video_height: initial_h,
            y_tex,
            u_tex,
            v_tex,
            nv12_uv_tex,
            y_view,
            u_view,
            v_view,
            nv12_uv_view,
            yuv_bg,
            last_frame_is_nv12: false,
            master_tex,
            master_view,
            cf_bg,
            has_live_frame: false,
            master_generation: 0,
            master_yuv_dirty: false,
            nv12_bgl,
            nv12_pipeline,
            nv12_uniform_buf,
            nv12_storage_buf,
            nv12_storage_capacity: initial_nv12_bytes,
            nv12_bg,
            nv12_staging,
            nv12_submit_seq: 0,
        };
        renderer.write_grade_uniform();
        renderer.clear_master_standby();
        Ok(renderer)
    }

    fn create_plane_tex_fmt(
        device: &wgpu::Device,
        label: &str,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    fn create_plane_tex(device: &wgpu::Device, label: &str, width: u32, height: u32) -> wgpu::Texture {
        Self::create_plane_tex_fmt(device, label, width, height, wgpu::TextureFormat::R8Unorm)
    }

    fn create_lut_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        lut: &Lut3D,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let size = lut.size.clamp(2, 65);
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gubcam_lut_3d"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: size,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Self::upload_lut_data(queue, &tex, size, &lut.data_rgba8);
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        (tex, view)
    }

    fn upload_lut_data(queue: &wgpu::Queue, tex: &wgpu::Texture, size: u32, data: &[u8]) {
        let expected = (size * size * size * 4) as usize;
        if data.len() < expected {
            return;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &data[..expected],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: size,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn create_yuv_bind_group(
        device: &wgpu::Device,
        yuv_bgl: &wgpu::BindGroupLayout,
        y_view: &wgpu::TextureView,
        u_view: &wgpu::TextureView,
        v_view: &wgpu::TextureView,
        nv12_uv_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        grade_uniform_buf: &wgpu::Buffer,
        lut_view: &wgpu::TextureView,
        lut_sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gubcam_yuv_bg"),
            layout: yuv_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(u_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(v_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: grade_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(lut_view),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(lut_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(nv12_uv_view),
                },
            ],
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn allocate_yuv_planes(
        device: &wgpu::Device,
        yuv_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        grade_uniform_buf: &wgpu::Buffer,
        lut_view: &wgpu::TextureView,
        lut_sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) -> (
        wgpu::Texture,
        wgpu::Texture,
        wgpu::Texture,
        wgpu::Texture,
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::BindGroup,
    ) {
        let uv_w = (width / 2).max(1);
        let uv_h = (height / 2).max(1);

        let y_tex = Self::create_plane_tex(device, "gubcam_y_plane", width, height);
        let u_tex = Self::create_plane_tex(device, "gubcam_u_plane", uv_w, uv_h);
        let v_tex = Self::create_plane_tex(device, "gubcam_v_plane", uv_w, uv_h);
        let nv12_uv_tex = Self::create_plane_tex_fmt(
            device,
            "gubcam_nv12_uv_plane",
            uv_w,
            uv_h,
            wgpu::TextureFormat::Rg8Unorm,
        );

        let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let u_view = u_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let v_view = v_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let nv12_uv_view = nv12_uv_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let yuv_bg = Self::create_yuv_bind_group(
            device,
            yuv_bgl,
            &y_view,
            &u_view,
            &v_view,
            &nv12_uv_view,
            sampler,
            grade_uniform_buf,
            lut_view,
            lut_sampler,
        );

        (
            y_tex,
            u_tex,
            v_tex,
            nv12_uv_tex,
            y_view,
            u_view,
            v_view,
            nv12_uv_view,
            yuv_bg,
        )
    }

    fn allocate_master_target(
        device: &wgpu::Device,
        cf_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        cf_uniform_buf: &wgpu::Buffer,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView, wgpu::BindGroup) {
        let master_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gubcam_master_rgba8"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let master_view = master_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let cf_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gubcam_cf_bg"),
            layout: cf_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&master_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: cf_uniform_buf.as_entire_binding(),
                },
            ],
        });

        (master_tex, master_view, cf_bg)
    }

    #[inline]
    fn total_rotation_steps(&self) -> u32 {
        (self.sensor_rotation_steps + self.color_grade.rotation_steps) & 3
    }

    pub fn set_sensor_rotation_steps(&mut self, steps: u32) {
        let clamped = steps & 3;
        if self.sensor_rotation_steps != clamped {
            self.sensor_rotation_steps = clamped;
            self.rerender_master();
        }
    }

    pub fn set_front_camera(&mut self, is_front: bool) {
        if self.is_front_camera != is_front {
            self.is_front_camera = is_front;
            self.rerender_master();
        }
    }

    pub fn clear_frame(&mut self) {
        self.has_live_frame = false;
        self.sensor_rotation_steps = 0;
        self.is_front_camera = false;
        self.write_grade_uniform();
        if self.color_grade.privacy_shield {
            self.master_yuv_dirty = true;
        } else {
            self.master_yuv_dirty = false;
            self.clear_master_standby();
        }
    }

    fn desired_master_dims(&self) -> (u32, u32) {
        let (uw, uh) = if self.total_rotation_steps() % 2 == 1 {
            (self.src_height, self.src_width)
        } else {
            (self.src_width, self.src_height)
        };
        let tgt_a = match self.color_grade.aspect_mode {
            1 => Some(16.0_f64 / 9.0),
            2 => Some(4.0_f64 / 3.0),
            3 => Some(1.0_f64),
            _ => None,
        };
        let Some(ta) = tgt_a else {
            return (uw, uh);
        };
        let sa = uw as f64 / (uh.max(1) as f64);
        let (cw, ch) = if sa > ta {
            (((uh as f64 * ta).round() as u32) & !1, uh & !1)
        } else {
            (uw & !1, ((uw as f64 / ta).round() as u32) & !1)
        };
        (cw.max(16), ch.max(16))
    }

    fn ensure_master_dims(&mut self) -> bool {
        let (target_w, target_h) = self.desired_master_dims();
        if target_w == self.video_width && target_h == self.video_height {
            return false;
        }
        let (master_tex, master_view, cf_bg) = Self::allocate_master_target(
            &self.device,
            &self.cf_bgl,
            &self.sampler,
            &self.cf_uniform_buf,
            target_w,
            target_h,
        );
        self.video_width = target_w;
        self.video_height = target_h;
        self.master_tex = master_tex;
        self.master_view = master_view;
        self.cf_bg = cf_bg;
        self.master_generation = self.master_generation.wrapping_add(1);

        if let Some((_, _, _, _, _, total_bytes)) = nv12_layout(target_w, target_h) {
            let needed = total_bytes as u64;
            if needed > self.nv12_storage_capacity {
                self.nv12_storage_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("gubcam_nv12_storage"),
                    size: needed,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                self.nv12_storage_capacity = needed;
            }
        }
        self.nv12_bg = Self::create_nv12_bind_group(
            &self.device,
            &self.nv12_bgl,
            &self.master_view,
            &self.nv12_storage_buf,
            &self.nv12_uniform_buf,
        );
        true
    }

    fn write_grade_uniform(&self) {
        let g = &self.color_grade;
        let mut flags = (g.aspect_mode & 0xF) << 16;
        if g.mirror_x {
            flags |= FLAG_MIRROR_X;
        }
        if g.mirror_y {
            flags |= FLAG_MIRROR_Y;
        }
        if g.privacy_shield {
            flags |= FLAG_PRIVACY_SHIELD;
        }
        if self.is_front_camera {
            flags |= FLAG_FRONT_CAM;
        }
        if self.last_frame_is_nv12 {
            flags |= FLAG_NV12;
        }
        let mut raw = [0u8; 80];
        raw[0..4].copy_from_slice(&g.brightness.to_le_bytes());
        raw[4..8].copy_from_slice(&g.contrast.to_le_bytes());
        raw[8..12].copy_from_slice(&g.saturation.to_le_bytes());
        raw[12..16].copy_from_slice(&g.temperature.to_le_bytes());
        raw[16..20].copy_from_slice(&g.sharpness.to_le_bytes());
        raw[20..24].copy_from_slice(&g.lut_strength.clamp(0.0, 1.0).to_le_bytes());
        raw[24..28].copy_from_slice(&(self.lut_size as f32).to_le_bytes());
        raw[28..32].copy_from_slice(&(g.rotation_steps & 3).to_le_bytes());
        raw[32..36].copy_from_slice(&flags.to_le_bytes());
        raw[36..40].copy_from_slice(&(self.src_width as f32).to_le_bytes());
        raw[40..44].copy_from_slice(&(self.src_height as f32).to_le_bytes());
        raw[44..48].copy_from_slice(&(self.sensor_rotation_steps & 3).to_le_bytes());
        raw[48..52].copy_from_slice(&self.lut_domain_min[0].to_le_bytes());
        raw[52..56].copy_from_slice(&self.lut_domain_min[1].to_le_bytes());
        raw[56..60].copy_from_slice(&self.lut_domain_min[2].to_le_bytes());
        raw[60..64].copy_from_slice(&g.crop_offset.clamp(-1.0, 1.0).to_le_bytes());
        raw[64..68].copy_from_slice(&self.lut_domain_max[0].to_le_bytes());
        raw[68..72].copy_from_slice(&self.lut_domain_max[1].to_le_bytes());
        raw[72..76].copy_from_slice(&self.lut_domain_max[2].to_le_bytes());
        raw[76..80].copy_from_slice(&0.0_f32.to_le_bytes());
        self.queue.write_buffer(&self.grade_uniform_buf, 0, &raw);
    }

    pub fn set_color_grade(&mut self, params: ColorGradeParams) {
        self.color_grade = params;
        self.write_grade_uniform();
    }

    #[allow(dead_code)]
    pub fn color_grade(&self) -> ColorGradeParams {
        self.color_grade
    }

    pub fn set_lut_3d(&mut self, lut: &Lut3D) {
        let size = lut.size.clamp(2, 65);
        self.lut_domain_min = lut.domain_min;
        self.lut_domain_max = lut.domain_max;
        if size == self.lut_size {
            Self::upload_lut_data(&self.queue, &self.lut_tex, size, &lut.data_rgba8);
            self.write_grade_uniform();
        } else {
            let (tex, view) = Self::create_lut_texture(&self.device, &self.queue, lut);
            self.lut_size = size;
            self.lut_tex = tex;
            self.lut_view = view;
            self.yuv_bg = Self::create_yuv_bind_group(
                &self.device,
                &self.yuv_bgl,
                &self.y_view,
                &self.u_view,
                &self.v_view,
                &self.nv12_uv_view,
                &self.sampler,
                &self.grade_uniform_buf,
                &self.lut_view,
                &self.lut_sampler,
            );
            self.write_grade_uniform();
        }
    }

    /// Re-runs the YUV->RGBA shader pass with the latest grade, privacy shield, and rotation
    /// without requiring a newly decoded frame. Returns `true` if `master_view()` was recreated.
    pub fn rerender_master(&mut self) -> bool {
        let recreated = self.ensure_master_dims();
        self.write_grade_uniform();
        if self.has_live_frame || self.color_grade.privacy_shield {
            self.master_yuv_dirty = true;
        } else {
            self.master_yuv_dirty = false;
            self.clear_master_standby();
        }
        recreated
    }

    /// Encodes the pending YUV->RGBA conversion pass into an existing `CommandEncoder` so callers
    /// (Main Window egui pass, Clean Feed blit, VCam NV12 compute, or Screenshot copy) can run
    /// conversion + consumption inside ONE `CommandEncoder` and ONE `queue.submit()`.
    pub fn record_yuv_pass_if_dirty(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !self.master_yuv_dirty {
            return;
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gubcam_yuv_convert_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.master_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.yuv_pipeline);
            pass.set_bind_group(0, &self.yuv_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        self.master_yuv_dirty = false;
    }

    fn submit_yuv_pass(&mut self) {
        self.master_yuv_dirty = true;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gubcam_yuv_convert_encoder"),
            });
        self.record_yuv_pass_if_dirty(&mut encoder);
        self.queue.submit(Some(encoder.finish()));
    }

    fn create_nv12_bind_group(
        device: &wgpu::Device,
        nv12_bgl: &wgpu::BindGroupLayout,
        master_view: &wgpu::TextureView,
        nv12_storage_buf: &wgpu::Buffer,
        nv12_uniform_buf: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gubcam_nv12_bg"),
            layout: nv12_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(master_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: nv12_storage_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: nv12_uniform_buf.as_entire_binding(),
                },
            ],
        })
    }

    fn clear_master_standby(&self) {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gubcam_standby_clear"),
            });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gubcam_standby_clear_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.master_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.04,
                            g: 0.05,
                            b: 0.07,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        self.queue.submit(Some(encoder.finish()));
    }

    /// Uploads a decoded YUV420p/NV12 frame and optionally defers the BT.709 conversion pass
    /// (`submit_now == false`) so the next consumer (Main Window egui render, Clean Feed blit,
    /// or VCam NV12 compute) encodes it inside its own `CommandEncoder` / single `queue.submit()`.
    ///
    /// Returns `true` if `master_view()` was recreated (dimensions changed), signaling the UI
    /// to update its registered native `egui::TextureId`.
    pub fn upload_frame_deferred(&mut self, frame: &DecodedFrame, submit_now: bool) -> bool {
        if self.color_grade.freeze_frame && self.has_live_frame {
            return false;
        }

        let w = frame.width.max(2);
        let h = frame.height.max(2);
        let uv_w = w / 2;
        let uv_h = h / 2;

        if w != self.src_width || h != self.src_height {
            let (y_tex, u_tex, v_tex, nv12_uv_tex, y_view, u_view, v_view, nv12_uv_view, yuv_bg) =
                Self::allocate_yuv_planes(
                    &self.device,
                    &self.yuv_bgl,
                    &self.sampler,
                    &self.grade_uniform_buf,
                    &self.lut_view,
                    &self.lut_sampler,
                    w,
                    h,
                );
            self.src_width = w;
            self.src_height = h;
            self.y_tex = y_tex;
            self.u_tex = u_tex;
            self.v_tex = v_tex;
            self.nv12_uv_tex = nv12_uv_tex;
            self.y_view = y_view;
            self.u_view = u_view;
            self.v_view = v_view;
            self.nv12_uv_view = nv12_uv_view;
            self.yuv_bg = yuv_bg;
        }
        self.last_frame_is_nv12 = frame.is_nv12;
        let recreated = self.ensure_master_dims();
        self.write_grade_uniform();

        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.y_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &frame.y,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(frame.y_stride as u32),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        if frame.is_nv12 {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.nv12_uv_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &frame.u,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(frame.uv_stride as u32),
                    rows_per_image: Some(uv_h),
                },
                wgpu::Extent3d {
                    width: uv_w,
                    height: uv_h,
                    depth_or_array_layers: 1,
                },
            );
        } else {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.u_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &frame.u,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(frame.uv_stride as u32),
                    rows_per_image: Some(uv_h),
                },
                wgpu::Extent3d {
                    width: uv_w,
                    height: uv_h,
                    depth_or_array_layers: 1,
                },
            );
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.v_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &frame.v,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(frame.uv_stride as u32),
                    rows_per_image: Some(uv_h),
                },
                wgpu::Extent3d {
                    width: uv_w,
                    height: uv_h,
                    depth_or_array_layers: 1,
                },
            );
        }

        if submit_now {
            self.submit_yuv_pass();
        } else {
            self.master_yuv_dirty = true;
        }
        self.has_live_frame = true;

        recreated
    }

    #[allow(dead_code)]
    pub fn upload_frame(&mut self, frame: &DecodedFrame) -> bool {
        self.upload_frame_deferred(frame, true)
    }

    #[allow(dead_code)]
    pub fn master_generation(&self) -> u64 {
        self.master_generation
    }

    pub fn master_view(&self) -> &wgpu::TextureView {
        &self.master_view
    }

    pub fn video_dimensions(&self) -> (u32, u32) {
        (self.video_width, self.video_height)
    }

    pub fn source_dimensions(&self) -> (u32, u32) {
        (self.src_width, self.src_height)
    }

    pub fn sensor_rotation_steps(&self) -> u32 {
        self.sensor_rotation_steps
    }

    pub fn is_front_camera(&self) -> bool {
        self.is_front_camera
    }

    pub fn has_live_frame(&self) -> bool {
        self.has_live_frame
    }

    pub fn has_in_flight_nv12(&self) -> bool {
        self.nv12_staging.iter().any(|s| s.in_flight)
    }

    /// Non-blocking poll for completed GPU `Rgba8Unorm -> NV12` staging readbacks.
    ///
    /// If one or more staging buffers finished mapping, invokes `on_frame` with the newest
    /// completed frame and unmaps all completed slots. Never blocks waiting on the GPU.
    pub fn poll_and_consume_nv12<F>(&mut self, mut on_frame: F) -> bool
    where
        F: FnMut(Nv12FrameRef<'_>),
    {
        if !self.has_in_flight_nv12() {
            return false;
        }
        let _ = self.device.poll(wgpu::PollType::Poll);

        let mut ready: [(usize, u64, bool); 2] = [(0, 0, false), (1, 0, false)];
        let mut ready_count = 0usize;
        for (idx, slot) in self.nv12_staging.iter_mut().enumerate() {
            if !slot.in_flight {
                continue;
            }
            let outcome = slot.map_result.lock().ok().and_then(|mut g| g.take());
            if let Some(res) = outcome {
                ready[ready_count] = (idx, slot.submit_seq, res.is_ok());
                ready_count += 1;
                if let Err(err) = res {
                    tracing::warn!(slot = idx, error = %err, "NV12 staging map_async failed");
                }
            }
        }
        if ready_count == 0 {
            return false;
        }

        // Prefer the newest completed frame if both double-buffered slots finished together.
        let mut best_idx: Option<usize> = None;
        let mut best_seq = 0u64;
        for &(idx, seq, ok) in &ready[..ready_count] {
            if ok && (best_idx.is_none() || seq >= best_seq) {
                best_idx = Some(idx);
                best_seq = seq;
            }
        }

        let mut consumed = false;
        for &(idx, _, ok) in &ready[..ready_count] {
            let slot = &mut self.nv12_staging[idx];
            if ok {
                if best_idx == Some(idx) && slot.total_bytes > 0 {
                    if let Ok(view) = slot
                        .buffer
                        .slice(..slot.total_bytes as u64)
                        .get_mapped_range()
                    {
                        let data: &[u8] = &view;
                        if data.len() >= slot.total_bytes && slot.uv_offset <= slot.total_bytes {
                            on_frame(Nv12FrameRef {
                                width: slot.width,
                                height: slot.height,
                                y_plane: &data[..slot.uv_offset],
                                y_stride: slot.y_stride,
                                uv_plane: &data[slot.uv_offset..slot.total_bytes],
                                uv_stride: slot.uv_stride,
                                timestamp_100ns: slot.timestamp_100ns,
                            });
                            consumed = true;
                        }
                    }
                }
                slot.buffer.unmap();
            }
            slot.in_flight = false;
        }
        consumed
    }

    /// Dispatches the GPU WGSL `Rgba8Unorm -> NV12` pass and schedules a non-blocking `map_async`
    /// readback into a free staging buffer slot. Returns `false` if both slots are still busy.
    ///
    /// Callers MUST only invoke this when `vcam_enabled && active_consumers() > 0`.
    pub fn dispatch_nv12_readback(&mut self, timestamp_100ns: i64) -> bool {
        if !self.has_live_frame {
            return false;
        }
        let Some((w, h, y_stride, uv_offset, uv_stride, total_bytes)) =
            nv12_layout(self.video_width, self.video_height)
        else {
            return false;
        };

        let Some(slot_idx) = self.nv12_staging.iter().position(|s| !s.in_flight) else {
            return false;
        };

        let needed = total_bytes as u64;
        if needed > self.nv12_storage_capacity {
            self.nv12_storage_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gubcam_nv12_storage"),
                size: needed,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            self.nv12_storage_capacity = needed;
            self.nv12_bg = Self::create_nv12_bind_group(
                &self.device,
                &self.nv12_bgl,
                &self.master_view,
                &self.nv12_storage_buf,
                &self.nv12_uniform_buf,
            );
        }

        if needed > self.nv12_staging[slot_idx].capacity {
            let label = if slot_idx == 0 {
                "gubcam_nv12_staging_0"
            } else {
                "gubcam_nv12_staging_1"
            };
            self.nv12_staging[slot_idx] = Nv12StagingSlot::new(&self.device, label, needed);
        }

        let mut uniform_bytes = [0u8; 16];
        uniform_bytes[0..4].copy_from_slice(&w.to_le_bytes());
        uniform_bytes[4..8].copy_from_slice(&h.to_le_bytes());
        uniform_bytes[8..12].copy_from_slice(&y_stride.to_le_bytes());
        uniform_bytes[12..16].copy_from_slice(&(uv_offset as u32).to_le_bytes());
        self.queue
            .write_buffer(&self.nv12_uniform_buf, 0, &uniform_bytes);

        let wg_x = w.div_ceil(4).div_ceil(8);
        let wg_y = (h / 2).div_ceil(8);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gubcam_nv12_compute_encoder"),
            });
        self.record_yuv_pass_if_dirty(&mut encoder);
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gubcam_nv12_compute_pass"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.nv12_pipeline);
            cpass.set_bind_group(0, &self.nv12_bg, &[]);
            cpass.dispatch_workgroups(wg_x, wg_y, 1);
        }
        let slot = &mut self.nv12_staging[slot_idx];
        encoder.copy_buffer_to_buffer(&self.nv12_storage_buf, 0, &slot.buffer, 0, Some(needed));
        self.queue.submit(Some(encoder.finish()));

        if let Ok(mut g) = slot.map_result.lock() {
            *g = None;
        }
        let result_arc = Arc::clone(&slot.map_result);
        slot.buffer
            .slice(..needed)
            .map_async(wgpu::MapMode::Read, move |res| {
                if let Ok(mut g) = result_arc.lock() {
                    *g = Some(res.map_err(|e| e.to_string()));
                }
            });

        self.nv12_submit_seq = self.nv12_submit_seq.wrapping_add(1);
        slot.width = w;
        slot.height = h;
        slot.y_stride = y_stride;
        slot.uv_offset = uv_offset;
        slot.uv_stride = uv_stride;
        slot.total_bytes = total_bytes;
        slot.timestamp_100ns = timestamp_100ns;
        slot.submit_seq = self.nv12_submit_seq;
        slot.in_flight = true;
        true
    }

    fn ensure_clean_feed_pipeline(&mut self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        let needs_create = match &self.cf_pipeline {
            Some((existing, _)) => *existing != format,
            None => true,
        };
        if needs_create {
            let shader = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("gubcam_clean_feed_shader"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(CLEAN_FEED_WGSL)),
            });
            let layout = self
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("gubcam_clean_feed_layout"),
                    bind_group_layouts: &[Some(&self.cf_bgl)],
                    immediate_size: 0,
                });
            let pipeline = self
                .device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("gubcam_clean_feed_pipeline"),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_main"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_main"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                });
            self.cf_pipeline = Some((format, pipeline));
        }
        &self.cf_pipeline.as_ref().unwrap().1
    }

    /// Draws the raw `master_texture` onto a Clean Feed window swapchain with pure black letterboxing
    /// and ZERO UI/HUD pixels (DirectComposition `PreMultiplied` GPU surface, zero CPU readback).
    pub fn render_clean_feed_surface(
        &mut self,
        surface: &wgpu::Surface<'_>,
        config: &wgpu::SurfaceConfiguration,
    ) -> bool {
        if config.width == 0 || config.height == 0 {
            return false;
        }

        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(&self.device, config);
                match surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(tex)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
                    _ => return false,
                }
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => return false,
        };

        let src_aspect = (self.video_width.max(1) as f32) / (self.video_height.max(1) as f32);
        let dst_aspect = (config.width.max(1) as f32) / (config.height.max(1) as f32);
        let (scale_x, scale_y) = if dst_aspect > src_aspect {
            (src_aspect / dst_aspect, 1.0_f32)
        } else {
            (1.0_f32, dst_aspect / src_aspect)
        };
        let uniform_bytes: [f32; 4] = [scale_x, scale_y, 0.0, 0.0];
        let mut raw = [0u8; 16];
        for (i, v) in uniform_bytes.iter().enumerate() {
            raw[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
        }
        self.queue.write_buffer(&self.cf_uniform_buf, 0, &raw);

        let _ = self.ensure_clean_feed_pipeline(config.format);
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gubcam_clean_feed_encoder"),
            });
        self.record_yuv_pass_if_dirty(&mut encoder);
        let pipeline = &self.cf_pipeline.as_ref().unwrap().1;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gubcam_clean_feed_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.cf_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);
        true
    }
}

/// Exact inverse of Steps 1–4 in `fs_main` WGSL shader: maps a preview click UV `(u, v)`
/// (in output space `[0, 1] x [0, 1]`) through mirror, shifted aspect crop, inverse user
/// rotation, and inverse front-camera mirror into the canonical upright camera frame UV
/// (before `sensor_rot_steps`).
pub fn map_preview_uv_to_canonical_camera_uv(
    u_in: f32,
    v_in: f32,
    src_w: u32,
    src_h: u32,
    sensor_rot_steps: u32,
    is_front: bool,
    grade: ColorGradeParams,
) -> (f32, f32) {
    // 1. User mirror X / Y in output space
    let mut u = u_in.clamp(0.0, 1.0);
    let mut v = v_in.clamp(0.0, 1.0);
    if grade.mirror_x {
        u = 1.0 - u;
    }
    if grade.mirror_y {
        v = 1.0 - v;
    }

    // 2. Shifted aspect crop matching `fs_main`
    let aspect_mode = grade.aspect_mode & 0xF;
    if aspect_mode != 0 {
        let total_rot = (grade.rotation_steps + sensor_rot_steps) & 3;
        let up_w = if (total_rot & 1) == 1 {
            src_h as f32
        } else {
            src_w as f32
        };
        let up_h = if (total_rot & 1) == 1 {
            src_w as f32
        } else {
            src_h as f32
        };
        let src_a = up_w / up_h.max(1.0);
        let tgt_a = match aspect_mode {
            1 => 16.0_f32 / 9.0,
            2 => 4.0_f32 / 3.0,
            3 => 1.0_f32,
            _ => src_a,
        };
        let crop_off = grade.crop_offset.clamp(-1.0, 1.0);
        if src_a > tgt_a {
            let s = tgt_a / src_a;
            let center = 0.5 + crop_off * 0.5 * (1.0 - s);
            u = (u - 0.5) * s + center;
        } else if src_a < tgt_a {
            let s = src_a / tgt_a;
            let center = 0.5 + crop_off * 0.5 * (1.0 - s);
            v = (v - 0.5) * s + center;
        }
    }

    // 3. Undo user rotation (0/1/2/3 CCW steps matching Android TextureView)
    let (mut pu, pv) = match grade.rotation_steps & 3 {
        1 => (v, 1.0 - u),
        2 => (1.0 - u, 1.0 - v),
        3 => (1.0 - v, u),
        _ => (u, v),
    };

    // 4. Undo natural front-camera mirror BEFORE sensor rotation
    if is_front {
        pu = 1.0 - pu;
    }

    (pu.clamp(0.0, 1.0), pv.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_uv_inverse_matches_wgsl_shader_full_grid() {
        let src_dims = [(1920u32, 1080u32), (1080, 1920), (1440, 1080)];
        let uvs = [
            (0.0_f32, 0.0_f32),
            (0.25, 0.35),
            (0.5, 0.5),
            (0.75, 0.2),
            (1.0, 1.0),
        ];
        let crop_offsets = [-1.0_f32, 0.0, 1.0];
        let mut checked = 0usize;

        for &(sw, sh) in &src_dims {
            for aspect_mode in 0..=3u32 {
                for &crop_offset in &crop_offsets {
                    for mirror_x in [false, true] {
                        for mirror_y in [false, true] {
                            for urot in 0..4u32 {
                                for is_front in [false, true] {
                                    for srot in 0..4u32 {
                                        let grade = ColorGradeParams {
                                            mirror_x,
                                            mirror_y,
                                            rotation_steps: urot,
                                            aspect_mode,
                                            crop_offset,
                                            ..ColorGradeParams::default()
                                        };
                                        for &(u0, v0) in &uvs {
                                            let (cu, cv) = map_preview_uv_to_canonical_camera_uv(
                                                u0, v0, sw, sh, srot, is_front, grade,
                                            );
                                            // Apply Step 5 (sensor rotation) on the phone side:
                                            let (su, sv) = match srot & 3 {
                                                1 => (cv, 1.0 - cu),
                                                2 => (1.0 - cu, 1.0 - cv),
                                                3 => (1.0 - cv, cu),
                                                _ => (cu, cv),
                                            };

                                            // Reference exact WGSL fs_main Steps 1..5:
                                            let mut ru = u0;
                                            let mut rv = v0;
                                            if mirror_x {
                                                ru = 1.0 - ru;
                                            }
                                            if mirror_y {
                                                rv = 1.0 - rv;
                                            }
                                            if aspect_mode != 0 {
                                                let total_rot = (urot + srot) & 3;
                                                let up_w = if (total_rot & 1) == 1 {
                                                    sh as f32
                                                } else {
                                                    sw as f32
                                                };
                                                let up_h = if (total_rot & 1) == 1 {
                                                    sw as f32
                                                } else {
                                                    sh as f32
                                                };
                                                let src_a = up_w / up_h.max(1.0);
                                                let tgt_a = match aspect_mode {
                                                    1 => 16.0_f32 / 9.0,
                                                    2 => 4.0_f32 / 3.0,
                                                    3 => 1.0_f32,
                                                    _ => src_a,
                                                };
                                                if src_a > tgt_a {
                                                    let s = tgt_a / src_a;
                                                    let center = 0.5 + crop_offset * 0.5 * (1.0 - s);
                                                    ru = (ru - 0.5) * s + center;
                                                } else if src_a < tgt_a {
                                                    let s = src_a / tgt_a;
                                                    let center = 0.5 + crop_offset * 0.5 * (1.0 - s);
                                                    rv = (rv - 0.5) * s + center;
                                                }
                                            }
                                            let (mut rpu, rpv) = match urot & 3 {
                                                1 => (rv, 1.0 - ru),
                                                2 => (1.0 - ru, 1.0 - rv),
                                                3 => (1.0 - rv, ru),
                                                _ => (ru, rv),
                                            };
                                            if is_front {
                                                rpu = 1.0 - rpu;
                                            }
                                            let (rsu, rsv) = match srot & 3 {
                                                1 => (rpv, 1.0 - rpu),
                                                2 => (1.0 - rpu, 1.0 - rpv),
                                                3 => (1.0 - rpv, rpu),
                                                _ => (rpu, rpv),
                                            };
                                            assert!(
                                                (su - rsu).abs() < 1e-5 && (sv - rsv).abs() < 1e-5,
                                                "mismatch at sw={sw} sh={sh} am={aspect_mode} co={crop_offset} mx={mirror_x} my={mirror_y} urot={urot} front={is_front} srot={srot} uv=({u0},{v0}): got ({su},{sv}) ref ({rsu},{rsv})"
                                            );
                                            checked += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(checked >= 11_520);
    }

    #[test]
    fn nv12_layout_handles_standard_odd_and_4k_dims() {
        assert_eq!(nv12_layout(0, 360), None);
        assert_eq!(nv12_layout(1, 1), None);

        // 640x360: stride 640 (multiple of 4)
        assert_eq!(
            nv12_layout(640, 360),
            Some((640, 360, 640, 640 * 360, 640, 640 * 360 * 3 / 2))
        );

        // Odd 643x361 clamped to even 642x360, stride padded to multiple of 4 (644)
        assert_eq!(
            nv12_layout(643, 361),
            Some((642, 360, 644, 644 * 360, 644, 644 * 360 * 3 / 2))
        );

        // 4K fits exactly within SLOT_BYTE_CAPACITY
        assert_eq!(
            nv12_layout(3840, 2160),
            Some((3840, 2160, 3840, 3840 * 2160, 3840, SLOT_BYTE_CAPACITY))
        );
    }
}
