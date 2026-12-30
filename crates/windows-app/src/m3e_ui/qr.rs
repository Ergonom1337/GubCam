//! Zero-dependency pure-Rust QR Code generator (ISO/IEC 18004, Byte mode, ECC-L,
//! Versions 4..=10) + GubCam LAN pairing URI builder and Material 3 Expressive renderer.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::m3e_ui::hct::M3ColorScheme;

/// Rendered QR matrix (square `size x size` where `size = 21 + 4 * (version - 1)`).
#[derive(Debug, Clone)]
pub struct QrMatrix {
    #[allow(dead_code)]
    pub version: u8,
    pub size: usize,
    /// Row-major `size * size` module flags (`true` = dark module, `false` = light module).
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// Returns whether module `(row, col)` is dark.
    #[inline]
    pub fn get(&self, row: usize, col: usize) -> bool {
        self.modules[row * self.size + col]
    }

    /// Encodes arbitrary UTF-8 bytes into an ISO/IEC 18004 QR code (Byte mode, ECC-L,
    /// Versions 4..=10). Automatically selects the smallest version that fits the payload.
    pub fn encode(data: &[u8]) -> Result<Self, String> {
        let spec = select_version_spec(data.len())?;
        let size = 21 + 4 * (spec.version as usize - 1);

        // 1. Encode Byte-mode bitstream + pad codewords (0xEC, 0x11).
        let data_codewords = encode_byte_mode_codewords(data, spec);

        // 2. Split into RS blocks, compute GF(256) ECC codewords, and interleave.
        let final_codewords = interleave_rs_blocks(&data_codewords, spec);

        // 3. Build function-pattern grid & mask reservation map.
        let mut base = vec![false; size * size];
        let mut is_func = vec![false; size * size];
        place_function_patterns(spec.version, size, &mut base, &mut is_func);

        // 4. Zigzag data placement into non-function modules.
        place_data_bits(size, &final_codewords, &mut base, &is_func);

        // 5. Evaluate all 8 ISO/IEC 18004 mask patterns and pick the lowest-penalty mask.
        let mut best_modules = Vec::new();
        let mut best_penalty = u32::MAX;
        for mask in 0u8..8 {
            let mut candidate = base.clone();
            apply_mask(size, mask, &mut candidate, &is_func);
            write_format_info(size, mask, &mut candidate);
            if spec.version >= 7 {
                write_version_info(spec.version, size, &mut candidate);
            }
            let penalty = compute_mask_penalty(size, &candidate);
            if penalty < best_penalty {
                best_penalty = penalty;
                best_modules = candidate;
            }
        }

        Ok(Self {
            version: spec.version,
            size,
            modules: best_modules,
        })
    }
}

/// ISO/IEC 18004 ECC-L version specification for Versions 4..=10.
#[derive(Debug, Clone, Copy)]
struct VersionSpec {
    version: u8,
    /// Number of bytes for the Byte-mode length header (1 for V1..=9, 2 for V10..=26).
    char_count_bits: usize,
    /// Total data codewords across all RS blocks.
    total_data_codewords: usize,
    /// Group 1: `(block_count, data_codewords_per_block, ec_codewords_per_block)`.
    g1: (usize, usize, usize),
    /// Group 2: `(block_count, data_codewords_per_block, ec_codewords_per_block)`.
    g2: (usize, usize, usize),
    /// Alignment pattern center coordinates.
    align_centers: &'static [usize],
}

const VERSION_SPECS: [VersionSpec; 7] = [
    // Version 4 (33x33): 100 total = 80 data + 20 ec (1 block)
    VersionSpec {
        version: 4,
        char_count_bits: 8,
        total_data_codewords: 80,
        g1: (1, 80, 20),
        g2: (0, 0, 0),
        align_centers: &[6, 26],
    },
    // Version 5 (37x37): 134 total = 108 data + 26 ec (1 block)
    VersionSpec {
        version: 5,
        char_count_bits: 8,
        total_data_codewords: 108,
        g1: (1, 108, 26),
        g2: (0, 0, 0),
        align_centers: &[6, 30],
    },
    // Version 6 (41x41): 172 total = 136 data + 36 ec (2 blocks of 68+18)
    VersionSpec {
        version: 6,
        char_count_bits: 8,
        total_data_codewords: 136,
        g1: (2, 68, 18),
        g2: (0, 0, 0),
        align_centers: &[6, 34],
    },
    // Version 7 (45x45): 196 total = 156 data + 40 ec (2 blocks of 78+20)
    VersionSpec {
        version: 7,
        char_count_bits: 8,
        total_data_codewords: 156,
        g1: (2, 78, 20),
        g2: (0, 0, 0),
        align_centers: &[6, 22, 38],
    },
    // Version 8 (49x49): 242 total = 194 data + 48 ec (2 blocks of 97+24)
    VersionSpec {
        version: 8,
        char_count_bits: 8,
        total_data_codewords: 194,
        g1: (2, 97, 24),
        g2: (0, 0, 0),
        align_centers: &[6, 24, 42],
    },
    // Version 9 (53x53): 292 total = 232 data + 60 ec (2 blocks of 116+30)
    VersionSpec {
        version: 9,
        char_count_bits: 8,
        total_data_codewords: 232,
        g1: (2, 116, 30),
        g2: (0, 0, 0),
        align_centers: &[6, 26, 46],
    },
    // Version 10 (57x57): 346 total = 274 data + 72 ec (2 blocks of 68+18, 2 blocks of 69+18)
    VersionSpec {
        version: 10,
        char_count_bits: 16,
        total_data_codewords: 274,
        g1: (2, 68, 18),
        g2: (2, 69, 18),
        align_centers: &[6, 28, 50],
    },
];

fn select_version_spec(byte_len: usize) -> Result<VersionSpec, String> {
    for spec in VERSION_SPECS {
        let header_bits = 4 + spec.char_count_bits;
        let max_bytes = (spec.total_data_codewords * 8 - header_bits) / 8;
        if byte_len <= max_bytes {
            return Ok(spec);
        }
    }
    Err(format!(
        "QR payload length {byte_len} exceeds Version 10 ECC-L capacity (271 bytes)"
    ))
}

fn push_bits(bits: &mut Vec<bool>, value: u32, width: usize) {
    for i in (0..width).rev() {
        bits.push(((value >> i) & 1) != 0);
    }
}

fn encode_byte_mode_codewords(data: &[u8], spec: VersionSpec) -> Vec<u8> {
    let total_bits = spec.total_data_codewords * 8;
    let mut bits = Vec::with_capacity(total_bits);

    // Byte mode indicator: 0100
    push_bits(&mut bits, 0b0100, 4);
    // Character count indicator (8 bits for V4..=9, 16 bits for V10)
    push_bits(&mut bits, data.len() as u32, spec.char_count_bits);
    // Payload bytes
    for &b in data {
        push_bits(&mut bits, b as u32, 8);
    }
    // Terminator (up to 4 zero bits)
    let term_len = (total_bits.saturating_sub(bits.len())).min(4);
    push_bits(&mut bits, 0, term_len);
    // Pad to byte boundary
    while bits.len() % 8 != 0 {
        bits.push(false);
    }

    let mut codewords = Vec::with_capacity(spec.total_data_codewords);
    for chunk in bits.chunks_exact(8) {
        let mut byte = 0u8;
        for &bit in chunk {
            byte = (byte << 1) | u8::from(bit);
        }
        codewords.push(byte);
    }

    // Pad with alternating 0xEC, 0x11
    let mut pad_toggle = false;
    while codewords.len() < spec.total_data_codewords {
        codewords.push(if pad_toggle { 0x11 } else { 0xEC });
        pad_toggle = !pad_toggle;
    }
    codewords
}

/// GF(256) multiplication with QR primitive polynomial `0x11D`.
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut out = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            out ^= a;
        }
        let carry = (a & 0x80) != 0;
        a <<= 1;
        if carry {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    out
}

/// Computes `ec_len` Reed-Solomon error correction bytes for `data` over GF(256).
fn reed_solomon_ec(data: &[u8], ec_len: usize) -> Vec<u8> {
    // Build generator polynomial `prod_{i=0..ec_len} (x - alpha^i)`.
    // Stored highest-degree first with implicit leading 1 omitted (length `ec_len`).
    let mut gen = vec![0u8; ec_len];
    gen[ec_len - 1] = 1;
    let mut root = 1u8;
    for _ in 0..ec_len {
        for j in 0..ec_len {
            gen[j] = gf_mul(gen[j], root);
            if j + 1 < ec_len {
                gen[j] ^= gen[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }

    let mut rem = vec![0u8; ec_len];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.copy_within(1.., 0);
        rem[ec_len - 1] = 0;
        for j in 0..ec_len {
            rem[j] ^= gf_mul(gen[j], factor);
        }
    }
    rem
}

fn interleave_rs_blocks(data: &[u8], spec: VersionSpec) -> Vec<u8> {
    let mut data_blocks: Vec<&[u8]> = Vec::new();
    let mut ec_blocks: Vec<Vec<u8>> = Vec::new();
    let mut offset = 0usize;

    for (count, data_len, ec_len) in [spec.g1, spec.g2] {
        for _ in 0..count {
            let slice = &data[offset..offset + data_len];
            offset += data_len;
            data_blocks.push(slice);
            ec_blocks.push(reed_solomon_ec(slice, ec_len));
        }
    }

    let max_data_len = data_blocks.iter().map(|b| b.len()).max().unwrap_or(0);
    let max_ec_len = ec_blocks.iter().map(|b| b.len()).max().unwrap_or(0);
    let total_len =
        data_blocks.iter().map(|b| b.len()).sum::<usize>() + ec_blocks.iter().map(|b| b.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);

    for i in 0..max_data_len {
        for blk in &data_blocks {
            if i < blk.len() {
                out.push(blk[i]);
            }
        }
    }
    for i in 0..max_ec_len {
        for blk in &ec_blocks {
            if i < blk.len() {
                out.push(blk[i]);
            }
        }
    }
    out
}

fn set_func(size: usize, r: usize, c: usize, dark: bool, grid: &mut [bool], is_func: &mut [bool]) {
    let idx = r * size + c;
    grid[idx] = dark;
    is_func[idx] = true;
}

fn draw_finder_pattern(
    size: usize,
    top: isize,
    left: isize,
    grid: &mut [bool],
    is_func: &mut [bool],
) {
    for dr in -1..=7 {
        for dc in -1..=7 {
            let r = top + dr;
            let c = left + dc;
            if r < 0 || c < 0 || r >= size as isize || c >= size as isize {
                continue;
            }
            let in_finder = (0..=6).contains(&dr) && (0..=6).contains(&dc);
            let dark = in_finder
                && (dr == 0
                    || dr == 6
                    || dc == 0
                    || dc == 6
                    || ((2..=4).contains(&dr) && (2..=4).contains(&dc)));
            set_func(size, r as usize, c as usize, dark, grid, is_func);
        }
    }
}

fn draw_alignment_pattern(
    size: usize,
    center_r: usize,
    center_c: usize,
    grid: &mut [bool],
    is_func: &mut [bool],
) {
    for dr in -2isize..=2 {
        for dc in -2isize..=2 {
            let r = (center_r as isize + dr) as usize;
            let c = (center_c as isize + dc) as usize;
            let dist = dr.abs().max(dc.abs());
            let dark = dist != 1;
            set_func(size, r, c, dark, grid, is_func);
        }
    }
}

fn place_function_patterns(version: u8, size: usize, grid: &mut [bool], is_func: &mut [bool]) {
    // 1. Timing patterns (row 6 and col 6).
    for i in 0..size {
        let dark = i % 2 == 0;
        set_func(size, 6, i, dark, grid, is_func);
        set_func(size, i, 6, dark, grid, is_func);
    }

    // 2. Three 7x7 finder patterns + 1-module white separators.
    draw_finder_pattern(size, 0, 0, grid, is_func);
    draw_finder_pattern(size, 0, (size - 7) as isize, grid, is_func);
    draw_finder_pattern(size, (size - 7) as isize, 0, grid, is_func);

    // 3. Alignment patterns (skip the three corners occupied by finders).
    let spec = VERSION_SPECS
        .iter()
        .find(|s| s.version == version)
        .expect("Supported QR version 4..=10");
    let centers = spec.align_centers;
    let last = centers.len() - 1;
    for (ri, &cr) in centers.iter().enumerate() {
        for (ci, &cc) in centers.iter().enumerate() {
            let on_finder = (ri == 0 && ci == 0)
                || (ri == 0 && ci == last)
                || (ri == last && ci == 0);
            if !on_finder {
                draw_alignment_pattern(size, cr, cc, grid, is_func);
            }
        }
    }

    // 4. Reserve format information modules (written per mask candidate).
    for i in 0..=8 {
        if i != 6 {
            set_func(size, 8, i, false, grid, is_func);
            set_func(size, i, 8, false, grid, is_func);
        }
    }
    for i in (size - 8)..size {
        set_func(size, 8, i, false, grid, is_func);
    }
    for i in (size - 7)..size {
        set_func(size, i, 8, false, grid, is_func);
    }

    // 5. Dark module at (size - 8, 8) = (4 * version + 9, 8).
    set_func(size, size - 8, 8, true, grid, is_func);

    // 6. Reserve 18-bit version info blocks for version >= 7.
    if version >= 7 {
        for a in 0..6 {
            for b in (size - 11)..(size - 8) {
                set_func(size, a, b, false, grid, is_func);
                set_func(size, b, a, false, grid, is_func);
            }
        }
    }
}

fn place_data_bits(size: usize, codewords: &[u8], grid: &mut [bool], is_func: &[bool]) {
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut upward = true;
    let mut right_col = (size as isize) - 1;

    while right_col >= 1 {
        if right_col == 6 {
            right_col -= 1;
        }
        for step in 0..size {
            let r = if upward { size - 1 - step } else { step };
            for dx in 0..2 {
                let c = (right_col - dx) as usize;
                let idx = r * size + c;
                if !is_func[idx] {
                    let dark = if bit_idx < total_bits {
                        let byte = codewords[bit_idx / 8];
                        ((byte >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    grid[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right_col -= 2;
    }
}

fn mask_condition(mask: u8, r: usize, c: usize) -> bool {
    match mask {
        0 => (r + c) % 2 == 0,
        1 => r % 2 == 0,
        2 => c % 3 == 0,
        3 => (r + c) % 3 == 0,
        4 => (r / 2 + c / 3) % 2 == 0,
        5 => (r * c) % 2 + (r * c) % 3 == 0,
        6 => ((r * c) % 2 + (r * c) % 3) % 2 == 0,
        7 => ((r + c) % 2 + (r * c) % 3) % 2 == 0,
        _ => false,
    }
}

fn apply_mask(size: usize, mask: u8, grid: &mut [bool], is_func: &[bool]) {
    for r in 0..size {
        for c in 0..size {
            let idx = r * size + c;
            if !is_func[idx] && mask_condition(mask, r, c) {
                grid[idx] = !grid[idx];
            }
        }
    }
}

/// Computes the 15-bit BCH(15, 5) format information word for ECC-L (`01`) + `mask`,
/// XOR-masked with `0x5412`.
pub(crate) fn compute_format_bits_ecc_l(mask: u8) -> u16 {
    let data = (0b01u16 << 3) | (u16::from(mask) & 0b111);
    let mut rem = data << 10;
    for shift in (0..=4).rev() {
        if (rem & (1 << (shift + 10))) != 0 {
            rem ^= 0x537 << shift;
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

fn write_format_info(size: usize, mask: u8, grid: &mut [bool]) {
    let bits = compute_format_bits_ecc_l(mask);
    let bit = |pos: u32| -> bool { ((bits >> pos) & 1) != 0 };

    // Copy 1 around top-left finder (bit 14 -> bit 0).
    for c in 0..6 {
        grid[8 * size + c] = bit(14 - c as u32);
    }
    grid[8 * size + 7] = bit(8);
    grid[8 * size + 8] = bit(7);
    grid[7 * size + 8] = bit(6);
    for i in 0..6 {
        grid[(5 - i) * size + 8] = bit(5 - i as u32);
    }

    // Copy 2 along bottom-left (bits 14..=8) and top-right (bits 7..=0).
    for i in 0..7 {
        grid[(size - 1 - i) * size + 8] = bit(14 - i as u32);
    }
    for i in 0..8 {
        grid[8 * size + (size - 8 + i)] = bit(7 - i as u32);
    }
}

/// Computes the 18-bit BCH(18, 6) version information word for `version >= 7`.
pub(crate) fn compute_version_bits(version: u8) -> u32 {
    let data = u32::from(version);
    let mut rem = data << 12;
    for shift in (0..=5).rev() {
        if (rem & (1 << (shift + 12))) != 0 {
            rem ^= 0x1F25 << shift;
        }
    }
    (data << 12) | rem
}

fn write_version_info(version: u8, size: usize, grid: &mut [bool]) {
    let bits = compute_version_bits(version);
    for i in 0..18 {
        let dark = ((bits >> i) & 1) != 0;
        let a = i / 3;
        let b = size - 11 + (i % 3);
        grid[b * size + a] = dark;
        grid[a * size + b] = dark;
    }
}

fn compute_mask_penalty(size: usize, grid: &[bool]) -> u32 {
    let mut penalty = 0u32;

    // Rule 1: 5+ consecutive same-color modules in rows & columns.
    for r in 0..size {
        let mut run_color = grid[r * size];
        let mut run_len = 1u32;
        for c in 1..size {
            let v = grid[r * size + c];
            if v == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    penalty += 3 + (run_len - 5);
                }
                run_color = v;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            penalty += 3 + (run_len - 5);
        }
    }
    for c in 0..size {
        let mut run_color = grid[c];
        let mut run_len = 1u32;
        for r in 1..size {
            let v = grid[r * size + c];
            if v == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    penalty += 3 + (run_len - 5);
                }
                run_color = v;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            penalty += 3 + (run_len - 5);
        }
    }

    // Rule 2: 2x2 blocks of identical color.
    for r in 0..(size - 1) {
        for c in 0..(size - 1) {
            let v = grid[r * size + c];
            if v == grid[r * size + c + 1]
                && v == grid[(r + 1) * size + c]
                && v == grid[(r + 1) * size + c + 1]
            {
                penalty += 3;
            }
        }
    }

    // Rule 3: Finder-like 1:1:3:1:1 patterns flanked by 4 light modules.
    const PAT_A: [bool; 11] = [
        true, false, true, true, true, false, true, false, false, false, false,
    ];
    const PAT_B: [bool; 11] = [
        false, false, false, false, true, false, true, true, true, false, true,
    ];
    for r in 0..size {
        for c in 0..=(size.saturating_sub(11)) {
            let mut match_a = true;
            let mut match_b = true;
            for k in 0..11 {
                let v = grid[r * size + c + k];
                if v != PAT_A[k] {
                    match_a = false;
                }
                if v != PAT_B[k] {
                    match_b = false;
                }
                if !match_a && !match_b {
                    break;
                }
            }
            if match_a || match_b {
                penalty += 40;
            }
        }
    }
    for c in 0..size {
        for r in 0..=(size.saturating_sub(11)) {
            let mut match_a = true;
            let mut match_b = true;
            for k in 0..11 {
                let v = grid[(r + k) * size + c];
                if v != PAT_A[k] {
                    match_a = false;
                }
                if v != PAT_B[k] {
                    match_b = false;
                }
                if !match_a && !match_b {
                    break;
                }
            }
            if match_a || match_b {
                penalty += 40;
            }
        }
    }

    // Rule 4: Dark-module ratio deviation from 50% in 5% steps.
    let dark_count = grid.iter().filter(|&&v| v).count();
    let total = size * size;
    let pct = (dark_count * 100) / total;
    let diff = pct.abs_diff(50);
    penalty += ((diff / 5) as u32) * 10;

    penalty
}

/// Detects local non-loopback IPv4 candidates via non-transmitting UDP route probes,
/// prioritizing standard home/office LAN ranges (`192.168.*`, `10.*`) ahead of `172.*`
/// (which often belong to WSL/Hyper-V/VPN virtual adapters).
pub fn detect_local_ipv4_list() -> Vec<String> {
    let mut found: Vec<std::net::Ipv4Addr> = Vec::new();
    for probe in [
        "192.168.1.1:80",
        "192.168.0.1:80",
        "10.0.0.1:80",
        "8.8.8.8:80",
    ] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let std::net::IpAddr::V4(ip) = addr.ip() {
                        if !ip.is_unspecified() && !ip.is_loopback() && !found.contains(&ip) {
                            found.push(ip);
                        }
                    }
                }
            }
        }
    }
    found.sort_by_key(|ip| {
        let o = ip.octets();
        if o[0] == 192 && o[1] == 168 {
            0u8
        } else if o[0] == 10 {
            1u8
        } else if o[0] == 172 && (16..=31).contains(&o[1]) {
            2u8
        } else {
            3u8
        }
    });
    if found.is_empty() {
        vec!["127.0.0.1".to_string()]
    } else {
        found.into_iter().map(|ip| ip.to_string()).collect()
    }
}

/// Detects the preferred outbound LAN IPv4 address.
pub fn detect_local_ipv4() -> String {
    detect_local_ipv4_list()
        .into_iter()
        .next()
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

/// Builds a pairing URI (`gubcam://pair?v=1&ips=...&port=...&tok=...&pk=...`) per `PROTOCOL.md §1.3`.
pub fn build_pairing_uri(listen_port: u16, session_token_b64: &str, host_pk_b64: &str) -> String {
    let ips = detect_local_ipv4_list().join(",");
    format!("gubcam://pair?v=1&ips={ips}&port={listen_port}&tok={session_token_b64}&pk={host_pk_b64}")
}

fn base64url_encode_nopad(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
    }
    out
}

fn pseudo_entropy_bytes(len: usize, salt: u64) -> Vec<u8> {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5EED_CAFE_BABE_1234);
    let pid = u64::from(std::process::id());
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut state = nanos ^ pid.rotate_left(17) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt;

    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        // SplitMix64 mixing step
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        for b in z.to_le_bytes() {
            if out.len() < len {
                out.push(b);
            }
        }
    }
    out
}

/// Generates a 16-byte URL-safe base64 session pairing token using the OS CSPRNG.
pub fn generate_random_token_b64url() -> String {
    match core_proto::crypto::random_nonce16() {
        Ok(bytes) => base64url_encode_nopad(&bytes),
        Err(_) => {
            let bytes = pseudo_entropy_bytes(16, 0x4755_4243_414D_544B);
            base64url_encode_nopad(&bytes)
        }
    }
}

/// Generates a 32-byte URL-safe base64 placeholder host public key for Stage 6 pairing preview.
pub fn generate_placeholder_pk_b64url() -> String {
    let bytes = pseudo_entropy_bytes(32, 0x4755_4243_414D_504B);
    base64url_encode_nopad(&bytes)
}

/// Renders a crisp, scannable QR code with a 4-module quiet zone and expressive rounded
/// finder eyes inside `ui`.
pub fn draw_qr_code(ui: &mut Ui, matrix: &QrMatrix, size_px: f32, scheme: &M3ColorScheme) {
    let (rect, _resp) = ui.allocate_exact_size(Vec2::splat(size_px), Sense::hover());
    let painter = ui.painter();

    // Always render high-contrast light quiet zone + deep dark ink for camera scannability
    // regardless of whether the surrounding app theme is Dark or Light.
    let quiet_bg = Color32::from_rgb(252, 252, 255);
    let ink = Color32::from_rgb(15, 18, 28);
    let finder_accent = if scheme.is_dark {
        Color32::from_rgb(24, 34, 62)
    } else {
        Color32::from_rgb(22, 32, 58)
    };

    painter.rect_filled(rect, CornerRadius::same(18), quiet_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(18),
        Stroke::new(1.5, scheme.outline_variant),
        StrokeKind::Inside,
    );

    let quiet_modules = 4.0_f32;
    let total_modules = (matrix.size as f32) + 2.0 * quiet_modules;
    let cell = (size_px / total_modules).max(1.0);
    let origin = Pos2::new(
        rect.min.x + quiet_modules * cell,
        rect.min.y + quiet_modules * cell,
    );

    let in_finder = |r: usize, c: usize| -> bool {
        let s = matrix.size;
        (r < 7 && c < 7) || (r < 7 && c >= s - 7) || (r >= s - 7 && c < 7)
    };

    // Draw data & timing modules (skip finder 7x7 regions which get crisp rounded eyes).
    let mod_radius = CornerRadius::same((cell * 0.22).round().clamp(0.0, 2.0) as u8);
    for r in 0..matrix.size {
        for c in 0..matrix.size {
            if in_finder(r, c) || !matrix.get(r, c) {
                continue;
            }
            let min = Pos2::new(origin.x + (c as f32) * cell, origin.y + (r as f32) * cell);
            let mrect = Rect::from_min_size(min, Vec2::splat(cell + 0.15));
            painter.rect_filled(mrect, mod_radius, ink);
        }
    }

    // Draw the three 7x7 finder patterns with expressive rounded geometry.
    let finder_origins = [
        (0usize, 0usize),
        (0usize, matrix.size - 7),
        (matrix.size - 7, 0usize),
    ];
    for (fr, fc) in finder_origins {
        let base = Pos2::new(origin.x + (fc as f32) * cell, origin.y + (fr as f32) * cell);
        let outer = Rect::from_min_size(base, Vec2::splat(7.0 * cell));
        let middle = Rect::from_min_size(
            Pos2::new(base.x + cell, base.y + cell),
            Vec2::splat(5.0 * cell),
        );
        let inner = Rect::from_min_size(
            Pos2::new(base.x + 2.0 * cell, base.y + 2.0 * cell),
            Vec2::splat(3.0 * cell),
        );
        let r_outer = CornerRadius::same((cell * 1.4).round().clamp(2.0, 12.0) as u8);
        let r_mid = CornerRadius::same((cell * 0.9).round().clamp(1.0, 9.0) as u8);
        let r_inner = CornerRadius::same((cell * 0.7).round().clamp(1.0, 6.0) as u8);
        painter.rect_filled(outer, r_outer, finder_accent);
        painter.rect_filled(middle, r_mid, quiet_bg);
        painter.rect_filled(inner, r_inner, ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_120_byte_pairing_uri_verifies_geometry_finders_and_timing() {
        let uri = "gubcam://pair?v=1&ips=192.168.100.42&port=51740&tok=AbCdEfGhIjKlMnOpQrStUv&pk=0123456789abcdef0123456789abcdef0123456789a";
        assert!(uri.len() >= 115 && uri.len() <= 130, "len={}", uri.len());

        let matrix = QrMatrix::encode(uri.as_bytes()).expect("QR encode should succeed");
        let expected_size = 21 + 4 * (matrix.version as usize - 1);
        assert_eq!(matrix.size, expected_size);
        assert_eq!(matrix.modules.len(), expected_size * expected_size);
        assert!(
            (4..=10).contains(&matrix.version),
            "Unexpected version {}",
            matrix.version
        );

        // Verify all three 7x7 finder corners.
        let s = matrix.size;
        for (tr, tc) in [(0usize, 0usize), (0, s - 7), (s - 7, 0)] {
            for dr in 0..7 {
                for dc in 0..7 {
                    let expected = dr == 0
                        || dr == 6
                        || dc == 0
                        || dc == 6
                        || ((2..=4).contains(&dr) && (2..=4).contains(&dc));
                    assert_eq!(
                        matrix.get(tr + dr, tc + dc),
                        expected,
                        "Finder mismatch at corner ({tr},{tc}) offset ({dr},{dc})"
                    );
                }
            }
        }

        // Verify timing patterns (row 6 and col 6 between finders).
        for i in 8..(s - 8) {
            let expected = i % 2 == 0;
            assert_eq!(matrix.get(6, i), expected, "Horizontal timing mismatch at {i}");
            assert_eq!(matrix.get(i, 6), expected, "Vertical timing mismatch at {i}");
        }

        // Verify dark module at (size - 8, 8).
        assert!(matrix.get(s - 8, 8), "Dark module must be set");

        // Verify non-empty balanced data modules.
        let dark_count = matrix.modules.iter().filter(|&&v| v).count();
        assert!(
            dark_count > matrix.modules.len() / 5 && dark_count < (matrix.modules.len() * 4) / 5,
            "Unexpected dark ratio: {dark_count}/{}",
            matrix.modules.len()
        );
    }

    #[test]
    fn bch_format_and_version_vectors_match_iso_spec() {
        // ISO/IEC 18004 Table C.1: ECC-L (01) + mask 0 -> 0x77C4
        assert_eq!(compute_format_bits_ecc_l(0), 0x77C4);
        // ISO/IEC 18004 Table D.1: Version 7..10
        assert_eq!(compute_version_bits(7), 0x07C94);
        assert_eq!(compute_version_bits(8), 0x085BC);
        assert_eq!(compute_version_bits(9), 0x09A99);
        assert_eq!(compute_version_bits(10), 0x0A4D3);
    }

    #[test]
    fn function_module_counts_match_iso_capacity_for_v4_to_v10() {
        // ISO/IEC 18004 remainder bits for V4..=10: [7, 7, 7, 0, 0, 0, 0]
        let remainder_bits = [7usize, 7, 7, 0, 0, 0, 0];
        for (idx, spec) in VERSION_SPECS.iter().enumerate() {
            let size = 21 + 4 * (spec.version as usize - 1);
            let mut grid = vec![false; size * size];
            let mut is_func = vec![false; size * size];
            place_function_patterns(spec.version, size, &mut grid, &mut is_func);
            let data_modules = is_func.iter().filter(|&&f| !f).count();
            let total_codewords = spec.g1.0 * (spec.g1.1 + spec.g1.2)
                + spec.g2.0 * (spec.g2.1 + spec.g2.2);
            let expected_modules = total_codewords * 8 + remainder_bits[idx];
            assert_eq!(
                data_modules, expected_modules,
                "Version {} data module count mismatch",
                spec.version
            );
        }
    }
}
