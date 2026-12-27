//! Pure-Rust zero-reencode Matroska (`.mkv`) media recorder and RGBA PNG screenshot writer.
//!
//! Zero external compression or muxing crates: H.264 Annex-B access units are converted directly
//! to 4-byte length-prefixed AVCC `SimpleBlock`s inside Matroska clusters, and PNG screenshots
//! are emitted using zlib-stored DEFLATE blocks with Adler-32 and IEEE CRC-32 checksums.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use core_proto::{split_annexb_nals, AudioCodec, VideoCodec};

/// Summary returned after finishing a recording session.
#[derive(Debug, Clone)]
pub struct RecordingSummary {
    pub path: PathBuf,
    pub duration_secs: u64,
    pub bytes: u64,
    #[allow(dead_code)]
    pub video_frames: u64,
    #[allow(dead_code)]
    pub audio_frames: u64,
}

/// Resolves the captures folder (`custom_dir` when set, else `./captures` beside exe in
/// portable mode, else `data_dir/captures`).
pub fn resolve_captures_dir_with_custom(
    portable: bool,
    data_dir: &Path,
    custom_dir: Option<&Path>,
) -> PathBuf {
    let dir = if let Some(custom) = custom_dir {
        custom.to_path_buf()
    } else if portable {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("captures")))
            .unwrap_or_else(|| PathBuf::from("captures"))
    } else {
        data_dir.join("captures")
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Resolves the default captures folder (`./captures` beside exe in portable mode, else `data_dir/captures`).
#[allow(dead_code)]
pub fn resolve_captures_dir(portable: bool, data_dir: &Path) -> PathBuf {
    resolve_captures_dir_with_custom(portable, data_dir, None)
}

/// Pure-Rust zero-reencode Matroska (`.mkv`) muxer for H.264 (+ optional Opus or PCM audio).
pub struct MediaRecorder {
    file: BufWriter<File>,
    path: PathBuf,
    width: u16,
    height: u16,
    fps: u16,
    video_codec: VideoCodec,
    audio_codec: Option<AudioCodec>,
    cached_vps: Option<Vec<u8>>,
    cached_sps: Option<Vec<u8>>,
    cached_pps: Option<Vec<u8>>,
    header_written: bool,
    segment_size_pos: u64,
    segment_data_start: u64,
    duration_pos: Option<u64>,
    base_pts_us: Option<u64>,
    last_ts_ms: u64,
    cluster_buf: Vec<u8>,
    cluster_base_ms: u64,
    cluster_open: bool,
    bytes_written: u64,
    video_frames: u64,
    audio_frames: u64,
}

impl MediaRecorder {
    /// Opens a new `.mkv` recording file. The Matroska header is deferred until the first
    /// H.264 keyframe carrying SPS and PPS arrives so `CodecPrivate` (AVCC) is valid.
    pub fn start(
        path: &Path,
        width: u16,
        height: u16,
        fps: u16,
        video_codec: VideoCodec,
        audio_codec: Option<AudioCodec>,
    ) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = File::create(path)
            .map_err(|e| format!("Failed to create recording {}: {e}", path.display()))?;
        Ok(Self {
            file: BufWriter::new(file),
            path: path.to_path_buf(),
            width: width.max(2),
            height: height.max(2),
            fps: fps.max(1),
            video_codec,
            audio_codec,
            cached_vps: None,
            cached_sps: None,
            cached_pps: None,
            header_written: false,
            segment_size_pos: 0,
            segment_data_start: 0,
            duration_pos: None,
            base_pts_us: None,
            last_ts_ms: 0,
            cluster_buf: Vec::with_capacity(128 * 1024),
            cluster_base_ms: 0,
            cluster_open: false,
            bytes_written: 0,
            video_frames: 0,
            audio_frames: 0,
        })
    }

    /// Updates cached VPS/SPS/PPS from standalone CSD (e.g. `VideoConfigPayload::csd_bytes`).
    pub fn prime_csd_annexb(&mut self, csd_annexb: &[u8]) {
        for nal in split_annexb_nals(csd_annexb) {
            if nal.is_empty() {
                continue;
            }
            if self.video_codec == VideoCodec::Hevc {
                match (nal[0] >> 1) & 0x3F {
                    32 => self.cached_vps = Some(nal.to_vec()),
                    33 => self.cached_sps = Some(nal.to_vec()),
                    34 => self.cached_pps = Some(nal.to_vec()),
                    _ => {}
                }
            } else {
                match nal[0] & 0x1F {
                    7 => self.cached_sps = Some(nal.to_vec()),
                    8 => self.cached_pps = Some(nal.to_vec()),
                    _ => {}
                }
            }
        }
    }

    /// Appends an H.264 or H.265 (HEVC) Annex-B access unit directly without re-encoding.
    pub fn push_video_annexb(&mut self, annexb: &[u8], is_keyframe: bool, pts_us: u64) {
        let nals = split_annexb_nals(annexb);
        if nals.is_empty() {
            return;
        }

        let mut detected_idr = is_keyframe;
        for nal in &nals {
            if nal.is_empty() {
                continue;
            }
            if self.video_codec == VideoCodec::Hevc {
                match (nal[0] >> 1) & 0x3F {
                    32 => self.cached_vps = Some(nal.to_vec()),
                    33 => self.cached_sps = Some(nal.to_vec()),
                    34 => self.cached_pps = Some(nal.to_vec()),
                    19..=21 => detected_idr = true,
                    _ => {}
                }
            } else {
                match nal[0] & 0x1F {
                    7 => self.cached_sps = Some(nal.to_vec()),
                    8 => self.cached_pps = Some(nal.to_vec()),
                    5 => detected_idr = true,
                    _ => {}
                }
            }
        }

        if !self.header_written {
            if !detected_idr {
                return;
            }
            let (Some(sps), Some(pps)) = (self.cached_sps.clone(), self.cached_pps.clone()) else {
                return;
            };
            if self.video_codec == VideoCodec::Hevc && self.cached_vps.is_none() {
                return;
            }
            if let Err(err) = self.write_header(&sps, &pps) {
                tracing::warn!(error = %err, "Failed to write MKV header");
                return;
            }
            self.header_written = true;
            self.base_pts_us = Some(pts_us);
        }

        let ts_ms = self.relative_ms(pts_us);
        let mut avcc = Vec::with_capacity(annexb.len() + nals.len() * 4);
        for nal in nals {
            if nal.is_empty() {
                continue;
            }
            let len = nal.len() as u32;
            avcc.extend_from_slice(&len.to_be_bytes());
            avcc.extend_from_slice(nal);
        }
        if avcc.is_empty() {
            return;
        }

        if !self.cluster_open
            || (detected_idr && ts_ms.saturating_sub(self.cluster_base_ms) >= 500)
            || ts_ms.saturating_sub(self.cluster_base_ms) >= 2_000
            || ts_ms < self.cluster_base_ms
        {
            let _ = self.flush_cluster();
            self.open_cluster(ts_ms);
        }

        let rel_ms = (ts_ms as i64 - self.cluster_base_ms as i64).clamp(-32768, 32767) as i16;
        self.append_simple_block(1, rel_ms, detected_idr, &avcc);
        self.last_ts_ms = self.last_ts_ms.max(ts_ms);
        self.video_frames = self.video_frames.wrapping_add(1);
    }

    /// Appends an encoded audio frame (`A_OPUS` or `A_PCM/INT/LIT` 48 kHz mono 16-bit).
    pub fn push_audio(&mut self, payload: &[u8], pts_us: u64) {
        if !self.header_written || self.audio_codec.is_none() || payload.is_empty() {
            return;
        }
        let ts_ms = self.relative_ms(pts_us);
        if !self.cluster_open
            || ts_ms.saturating_sub(self.cluster_base_ms) >= 2_000
            || ts_ms < self.cluster_base_ms
        {
            let _ = self.flush_cluster();
            self.open_cluster(ts_ms);
        }
        let rel_ms = (ts_ms as i64 - self.cluster_base_ms as i64).clamp(-32768, 32767) as i16;
        self.append_simple_block(2, rel_ms, true, payload);
        self.last_ts_ms = self.last_ts_ms.max(ts_ms);
        self.audio_frames = self.audio_frames.wrapping_add(1);
    }

    /// Flushes the final cluster, patches Segment size & Duration if header was written, and closes.
    pub fn finish(mut self) -> Result<RecordingSummary, String> {
        if self.header_written {
            self.flush_cluster()?;
            self.patch_segment_and_duration()?;
        }
        self.file
            .flush()
            .map_err(|e| format!("Failed to flush MKV file: {e}"))?;
        let duration_secs = self.duration_secs();
        Ok(RecordingSummary {
            path: self.path,
            duration_secs,
            bytes: self.bytes_written,
            video_frames: self.video_frames,
            audio_frames: self.audio_frames,
        })
    }

    pub fn duration_secs(&self) -> u64 {
        self.last_ts_ms / 1000
    }

    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn relative_ms(&mut self, pts_us: u64) -> u64 {
        let base = *self.base_pts_us.get_or_insert(pts_us);
        pts_us.saturating_sub(base) / 1000
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(), String> {
        self.file
            .write_all(data)
            .map_err(|e| format!("MKV write error: {e}"))?;
        self.bytes_written = self.bytes_written.saturating_add(data.len() as u64);
        Ok(())
    }

    fn write_header(&mut self, sps: &[u8], pps: &[u8]) -> Result<(), String> {
        // 1. EBML Header
        let mut ebml_body = Vec::with_capacity(64);
        push_uint_elem(&mut ebml_body, &[0x42, 0x86], 1); // EBMLVersion
        push_uint_elem(&mut ebml_body, &[0x42, 0xF7], 1); // EBMLReadVersion
        push_uint_elem(&mut ebml_body, &[0x42, 0xF2], 4); // EBMLMaxIDLength
        push_uint_elem(&mut ebml_body, &[0x42, 0xF3], 8); // EBMLMaxSizeLength
        push_str_elem(&mut ebml_body, &[0x42, 0x82], "matroska"); // DocType
        push_uint_elem(&mut ebml_body, &[0x42, 0x87], 4); // DocTypeVersion
        push_uint_elem(&mut ebml_body, &[0x42, 0x85], 2); // DocTypeReadVersion

        let mut ebml = Vec::with_capacity(ebml_body.len() + 12);
        ebml.extend_from_slice(&[0x1A, 0x45, 0xDF, 0xA3]);
        push_vint_size(&mut ebml, ebml_body.len() as u64);
        ebml.extend_from_slice(&ebml_body);
        self.write_bytes(&ebml)?;

        // 2. Segment Header (8-byte unknown size placeholder patched on finish)
        self.write_bytes(&[0x18, 0x53, 0x80, 0x67])?;
        self.segment_size_pos = self.bytes_written;
        self.write_bytes(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF])?;
        self.segment_data_start = self.bytes_written;

        // 3. Info
        let mut info_body = Vec::with_capacity(96);
        push_uint_elem(&mut info_body, &[0x2A, 0xD7, 0xB1], 1_000_000); // TimestampScale = 1ms
        push_str_elem(&mut info_body, &[0x4D, 0x80], "GubCam");
        push_str_elem(&mut info_body, &[0x57, 0x41], "GubCam Pure-Rust MKV");
        let dur_rel_offset = info_body.len() + 3; // after [0x44, 0x89, 0x88]
        info_body.extend_from_slice(&[0x44, 0x89, 0x88]);
        info_body.extend_from_slice(&0.0_f64.to_be_bytes());

        let mut info = Vec::with_capacity(info_body.len() + 12);
        info.extend_from_slice(&[0x15, 0x49, 0xA9, 0x66]);
        let info_hdr_len = 4 + vint_size_len(info_body.len() as u64);
        push_vint_size(&mut info, info_body.len() as u64);
        info.extend_from_slice(&info_body);
        self.duration_pos = Some(self.bytes_written + (info_hdr_len + dur_rel_offset) as u64);
        self.write_bytes(&info)?;

        // 4. Tracks
        let mut tracks_body = Vec::with_capacity(256);

        // Video TrackEntry (Track 1)
        let (codec_id, codec_priv) = if self.video_codec == VideoCodec::Hevc {
            let vps = self.cached_vps.as_deref().unwrap_or(&[]);
            ("V_MPEGH/ISO/HEVC", build_hvcc_config(vps, sps, pps))
        } else {
            ("V_MPEG4/ISO/AVC", build_avcc_config(sps, pps))
        };
        let mut video_settings = Vec::with_capacity(16);
        push_uint_elem(&mut video_settings, &[0xB0], self.width as u64); // PixelWidth
        push_uint_elem(&mut video_settings, &[0xBA], self.height as u64); // PixelHeight

        let mut v_track = Vec::with_capacity(128 + codec_priv.len());
        push_uint_elem(&mut v_track, &[0xD7], 1); // TrackNumber
        push_uint_elem(&mut v_track, &[0x73, 0xC5], 1); // TrackUID
        push_uint_elem(&mut v_track, &[0x83], 1); // TrackType = video
        push_uint_elem(&mut v_track, &[0x9C], 0); // FlagLacing = 0
        push_str_elem(&mut v_track, &[0x86], codec_id); // CodecID
        push_bin_elem(&mut v_track, &[0x63, 0xA2], &codec_priv); // CodecPrivate
        let default_dur_ns = 1_000_000_000u64 / (self.fps.max(1) as u64);
        push_uint_elem(&mut v_track, &[0x23, 0xE3, 0x83], default_dur_ns);
        push_master_elem(&mut v_track, &[0xE0], &video_settings); // Video
        push_master_elem(&mut tracks_body, &[0xAE], &v_track);

        // Optional Audio TrackEntry (Track 2)
        if let Some(acodec) = self.audio_codec {
            let mut audio_settings = Vec::with_capacity(24);
            push_f64_elem(&mut audio_settings, &[0xB5], 48_000.0); // SamplingFrequency
            push_uint_elem(&mut audio_settings, &[0x9F], 1); // Channels
            push_uint_elem(&mut audio_settings, &[0x62, 0x64], 16); // BitDepth

            let mut a_track = Vec::with_capacity(128);
            push_uint_elem(&mut a_track, &[0xD7], 2); // TrackNumber
            push_uint_elem(&mut a_track, &[0x73, 0xC5], 2); // TrackUID
            push_uint_elem(&mut a_track, &[0x83], 2); // TrackType = audio
            push_uint_elem(&mut a_track, &[0x9C], 0); // FlagLacing = 0
            match acodec {
                AudioCodec::Opus => {
                    push_str_elem(&mut a_track, &[0x86], "A_OPUS");
                    let opus_head = build_opus_head_mono_48k();
                    push_bin_elem(&mut a_track, &[0x63, 0xA2], &opus_head);
                    push_uint_elem(&mut a_track, &[0x56, 0xAA], 6_500_000); // CodecDelay 6.5ms
                    push_uint_elem(&mut a_track, &[0x56, 0xBB], 80_000_000); // SeekPreRoll 80ms
                }
                AudioCodec::PcmS16Le => {
                    push_str_elem(&mut a_track, &[0x86], "A_PCM/INT/LIT");
                }
            }
            push_master_elem(&mut a_track, &[0xE1], &audio_settings); // Audio
            push_master_elem(&mut tracks_body, &[0xAE], &a_track);
        }

        let mut tracks = Vec::with_capacity(tracks_body.len() + 12);
        tracks.extend_from_slice(&[0x16, 0x54, 0xAE, 0x6B]);
        push_vint_size(&mut tracks, tracks_body.len() as u64);
        tracks.extend_from_slice(&tracks_body);
        self.write_bytes(&tracks)?;

        Ok(())
    }

    fn open_cluster(&mut self, base_ms: u64) {
        self.cluster_buf.clear();
        self.cluster_base_ms = base_ms;
        self.cluster_open = true;
        push_uint_elem(&mut self.cluster_buf, &[0xE7], base_ms);
    }

    fn append_simple_block(&mut self, track_num: u8, rel_ms: i16, keyframe: bool, data: &[u8]) {
        let block_len = 1 + 2 + 1 + data.len();
        self.cluster_buf.push(0xA3); // SimpleBlock ID
        push_vint_size(&mut self.cluster_buf, block_len as u64);
        self.cluster_buf.push(0x80 | track_num); // 1-byte track VINT (tracks 1..126)
        self.cluster_buf.extend_from_slice(&rel_ms.to_be_bytes());
        self.cluster_buf.push(if keyframe { 0x80 } else { 0x00 });
        self.cluster_buf.extend_from_slice(data);
    }

    fn flush_cluster(&mut self) -> Result<(), String> {
        if !self.cluster_open || self.cluster_buf.is_empty() {
            return Ok(());
        }
        let mut hdr = Vec::with_capacity(12);
        hdr.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75]); // Cluster ID
        push_vint_size(&mut hdr, self.cluster_buf.len() as u64);
        let payload = std::mem::take(&mut self.cluster_buf);
        self.cluster_open = false;
        self.write_bytes(&hdr)?;
        self.write_bytes(&payload)?;
        self.cluster_buf = payload;
        self.cluster_buf.clear();
        Ok(())
    }

    fn patch_segment_and_duration(&mut self) -> Result<(), String> {
        let seg_payload_size = self.bytes_written.saturating_sub(self.segment_data_start);
        // Encode as fixed 8-byte EBML VINT: leading marker byte 0x01 + 56-bit size.
        let mut size_bytes = [0u8; 8];
        size_bytes.copy_from_slice(&seg_payload_size.to_be_bytes());
        size_bytes[0] = 0x01 | (size_bytes[0] & 0x7F);

        let end_pos = self.bytes_written;
        self.file
            .seek(SeekFrom::Start(self.segment_size_pos))
            .map_err(|e| format!("MKV seek error: {e}"))?;
        self.file
            .write_all(&size_bytes)
            .map_err(|e| format!("MKV patch segment size error: {e}"))?;

        if let Some(dur_pos) = self.duration_pos {
            let dur_ms = self.last_ts_ms as f64;
            self.file
                .seek(SeekFrom::Start(dur_pos))
                .map_err(|e| format!("MKV seek duration error: {e}"))?;
            self.file
                .write_all(&dur_ms.to_be_bytes())
                .map_err(|e| format!("MKV patch duration error: {e}"))?;
        }

        self.file
            .seek(SeekFrom::Start(end_pos))
            .map_err(|e| format!("MKV seek end error: {e}"))?;
        Ok(())
    }
}

fn build_avcc_config(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let profile = sps.get(1).copied().unwrap_or(0x42);
    let compat = sps.get(2).copied().unwrap_or(0x00);
    let level = sps.get(3).copied().unwrap_or(0x1F);
    let mut out = Vec::with_capacity(11 + sps.len() + pps.len());
    out.push(1); // configurationVersion
    out.push(profile); // AVCProfileIndication
    out.push(compat); // profile_compatibility
    out.push(level); // AVCLevelIndication
    out.push(0xFF); // lengthSizeMinusOne = 3 (4-byte NAL length prefix)
    out.push(0xE1); // numOfSequenceParameterSets = 1
    out.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    out.extend_from_slice(sps);
    out.push(0x01); // numOfPictureParameterSets = 1
    out.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    out.extend_from_slice(pps);
    out
}

fn build_hvcc_config(vps: &[u8], sps: &[u8], pps: &[u8]) -> Vec<u8> {
    // Minimal valid ISO/IEC 14496-15 HEVCDecoderConfigurationRecord
    let mut out = Vec::with_capacity(23 + 15 + vps.len() + sps.len() + pps.len());
    out.push(1); // configurationVersion
    out.push(0x01); // general_profile_space=0, tier=0, profile_idc=1 (Main)
    out.extend_from_slice(&[0x60, 0x00, 0x00, 0x00]); // general_profile_compatibility_flags
    out.extend_from_slice(&[0x90, 0x00, 0x00, 0x00, 0x00, 0x00]); // constraint_indicator_flags
    out.push(120); // general_level_idc (4.0)
    out.extend_from_slice(&0xF000u16.to_be_bytes()); // min_spatial_segmentation_idc
    out.push(0xFC); // parallelismType
    out.push(0xFD); // chromaFormat = 1 (4:2:0)
    out.push(0xF8); // bitDepthLumaMinus8 = 0
    out.push(0xF8); // bitDepthChromaMinus8 = 0
    out.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate
    out.push(0x0F); // constantFrameRate=0, numTemporalLayers=1, temporalIdNested=1, lengthSizeMinusOne=3
    let arrays: &[(u8, &[u8])] = &[(32, vps), (33, sps), (34, pps)];
    let count = arrays.iter().filter(|(_, d)| !d.is_empty()).count() as u8;
    out.push(count);
    for &(nal_type, data) in arrays {
        if data.is_empty() {
            continue;
        }
        out.push(0x80 | (nal_type & 0x3F)); // array_completeness=1
        out.extend_from_slice(&1u16.to_be_bytes()); // numNalus=1
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(data);
    }
    out
}

fn build_opus_head_mono_48k() -> [u8; 19] {
    let mut head = [0u8; 19];
    head[0..8].copy_from_slice(b"OpusHead");
    head[8] = 1; // version
    head[9] = 1; // channel count
    head[10..12].copy_from_slice(&312u16.to_le_bytes()); // pre-skip (6.5 ms @ 48kHz)
    head[12..16].copy_from_slice(&48_000u32.to_le_bytes()); // input sample rate
    head[16..18].copy_from_slice(&0i16.to_le_bytes()); // output gain
    head[18] = 0; // mapping family
    head
}

fn vint_size_len(val: u64) -> usize {
    if val < 0x7F {
        1
    } else if val < 0x3FFF {
        2
    } else if val < 0x1F_FFFF {
        3
    } else if val < 0x0FFF_FFFF {
        4
    } else {
        8
    }
}

fn push_vint_size(out: &mut Vec<u8>, val: u64) {
    if val < 0x7F {
        out.push(0x80 | (val as u8));
    } else if val < 0x3FFF {
        let b = (0x4000u16 | (val as u16)).to_be_bytes();
        out.extend_from_slice(&b);
    } else if val < 0x1F_FFFF {
        let v = 0x20_0000u32 | (val as u32);
        out.push((v >> 16) as u8);
        out.push((v >> 8) as u8);
        out.push(v as u8);
    } else if val < 0x0FFF_FFFF {
        let b = (0x1000_0000u32 | (val as u32)).to_be_bytes();
        out.extend_from_slice(&b);
    } else {
        let mut b = val.to_be_bytes();
        b[0] = 0x01 | (b[0] & 0x7F);
        out.extend_from_slice(&b);
    }
}

fn push_uint_elem(out: &mut Vec<u8>, id: &[u8], val: u64) {
    let raw = val.to_be_bytes();
    let first_nz = raw.iter().position(|&b| b != 0).unwrap_or(7);
    let payload = &raw[first_nz..];
    out.extend_from_slice(id);
    push_vint_size(out, payload.len() as u64);
    out.extend_from_slice(payload);
}

fn push_f64_elem(out: &mut Vec<u8>, id: &[u8], val: f64) {
    out.extend_from_slice(id);
    push_vint_size(out, 8);
    out.extend_from_slice(&val.to_be_bytes());
}

fn push_str_elem(out: &mut Vec<u8>, id: &[u8], s: &str) {
    out.extend_from_slice(id);
    push_vint_size(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn push_bin_elem(out: &mut Vec<u8>, id: &[u8], data: &[u8]) {
    out.extend_from_slice(id);
    push_vint_size(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn push_master_elem(out: &mut Vec<u8>, id: &[u8], body: &[u8]) {
    out.extend_from_slice(id);
    push_vint_size(out, body.len() as u64);
    out.extend_from_slice(body);
}

/// Pure-Rust RGBA8 PNG screenshot writer (zero external compression crates).
///
/// Writes a standard PNG file using zlib-stored DEFLATE blocks (`CMF=0x78, FLG=0x01`),
/// Adler-32 trailer, and IEEE CRC-32 checksums on every chunk.
pub fn save_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("PNG dimensions must be non-zero".to_string());
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| "PNG width overflow".to_string())?;
    let expected = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| "PNG buffer size overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "PNG RGBA buffer size mismatch: expected {expected}, got {}",
            rgba.len()
        ));
    }

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    // Build unfiltered scanlines (filter byte 0x00 per row).
    let raw_len = (row_bytes + 1) * (height as usize);
    let mut raw = Vec::with_capacity(raw_len);
    for y in 0..height as usize {
        raw.push(0u8);
        let start = y * row_bytes;
        raw.extend_from_slice(&rgba[start..start + row_bytes]);
    }

    let zlib_data = wrap_zlib_stored(&raw);

    let file = File::create(path)
        .map_err(|e| format!("Failed to create PNG {}: {e}", path.display()))?;
    let mut w = BufWriter::new(file);

    // PNG signature
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    w.write_all(&SIG)
        .map_err(|e| format!("PNG signature write error: {e}"))?;

    // IHDR
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    write_png_chunk(&mut w, b"IHDR", &ihdr)?;

    // IDAT
    write_png_chunk(&mut w, b"IDAT", &zlib_data)?;

    // IEND
    write_png_chunk(&mut w, b"IEND", &[])?;

    w.flush().map_err(|e| format!("PNG flush error: {e}"))
}

fn wrap_zlib_stored(raw: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65_535;
    let num_blocks = raw.len().div_ceil(MAX_BLOCK).max(1);
    let mut out = Vec::with_capacity(2 + raw.len() + num_blocks * 5 + 4);
    out.push(0x78); // CMF: deflate, 32K window
    out.push(0x01); // FLG: no dict, fastest, FCHECK passes ((0x7801) % 31 == 0)

    let mut offset = 0usize;
    for b in 0..num_blocks {
        let remaining = raw.len().saturating_sub(offset);
        let chunk_len = remaining.min(MAX_BLOCK);
        let is_final = b + 1 == num_blocks;
        out.push(if is_final { 0x01 } else { 0x00 });
        let len_u16 = chunk_len as u16;
        out.extend_from_slice(&len_u16.to_le_bytes());
        out.extend_from_slice(&(!len_u16).to_le_bytes());
        out.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }

    let adler = adler32(raw);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn write_png_chunk(w: &mut impl Write, chunk_type: &[u8; 4], data: &[u8]) -> Result<(), String> {
    w.write_all(&(data.len() as u32).to_be_bytes())
        .map_err(|e| format!("PNG chunk len write error: {e}"))?;
    w.write_all(chunk_type)
        .map_err(|e| format!("PNG chunk type write error: {e}"))?;
    if !data.is_empty() {
        w.write_all(data)
            .map_err(|e| format!("PNG chunk data write error: {e}"))?;
    }
    let mut crc = !0u32;
    crc = crc32_update(crc, chunk_type);
    crc = crc32_update(crc, data);
    crc = !crc;
    w.write_all(&crc.to_be_bytes())
        .map_err(|e| format!("PNG chunk crc write error: {e}"))
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= MOD_ADLER;
        b %= MOD_ADLER;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_tmp_dir() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("build")
            .join("test_tmp");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn mkv_recorder_writes_valid_ebml_segment_tracks_and_clusters() {
        let path = test_tmp_dir().join("recorder_smoke.mkv");
        let _ = std::fs::remove_file(&path);

        let mut rec = MediaRecorder::start(
            &path,
            640,
            360,
            30,
            VideoCodec::H264,
            Some(AudioCodec::Opus),
        )
            .expect("start recorder");

        // Synthetic Annex-B SPS + PPS + IDR
        let idr = [
            0, 0, 0, 1, 0x67, 0x42, 0xC0, 0x1E, 0xD9, // SPS
            0, 0, 0, 1, 0x68, 0xCE, 0x38, 0x80, // PPS
            0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, 0xA0, // IDR
        ];
        // P-frame before keyframe must be ignored cleanly.
        let p_frame = [0, 0, 0, 1, 0x41, 0x9A, 0x22, 0x11];
        rec.push_video_annexb(&p_frame, false, 0);
        assert_eq!(rec.bytes_written(), 0);

        rec.push_video_annexb(&idr, true, 1_000_000);
        rec.push_audio(&[0xFC, 0xFF, 0xFE], 1_010_000);
        rec.push_video_annexb(&p_frame, false, 1_033_333);
        rec.push_video_annexb(&idr, true, 2_000_000);

        let summary = rec.finish().expect("finish recorder");
        assert_eq!(summary.video_frames, 3);
        assert_eq!(summary.audio_frames, 1);
        assert_eq!(summary.duration_secs, 1);

        let bytes = std::fs::read(&path).expect("read mkv");
        let _ = std::fs::remove_file(&path);

        // Verify EBML magic
        assert_eq!(&bytes[0..4], &[0x1A, 0x45, 0xDF, 0xA3]);
        // Verify Segment, Info, Tracks, Cluster IDs exist in output
        assert!(bytes.windows(4).any(|w| w == [0x18, 0x53, 0x80, 0x67]));
        assert!(bytes.windows(4).any(|w| w == [0x15, 0x49, 0xA9, 0x66]));
        assert!(bytes.windows(4).any(|w| w == [0x16, 0x54, 0xAE, 0x6B]));
        assert!(bytes.windows(4).any(|w| w == [0x1F, 0x43, 0xB6, 0x75]));
        assert!(bytes.windows(15).any(|w| w == b"V_MPEG4/ISO/AVC"));
        assert!(bytes.windows(6).any(|w| w == b"A_OPUS"));
    }

    #[test]
    fn save_rgba_png_writes_valid_signature_and_crc() {
        let path = test_tmp_dir().join("screenshot_smoke.png");
        let _ = std::fs::remove_file(&path);

        let w = 4u32;
        let h = 2u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for i in 0..(w * h) as usize {
            rgba[i * 4] = (i * 32) as u8;
            rgba[i * 4 + 1] = 128;
            rgba[i * 4 + 2] = 255 - (i * 20) as u8;
            rgba[i * 4 + 3] = 255;
        }

        save_rgba_png(&path, w, h, &rgba).expect("write png");
        let bytes = std::fs::read(&path).expect("read png");
        let _ = std::fs::remove_file(&path);

        // PNG signature
        assert_eq!(
            &bytes[0..8],
            &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
        );
        // Verify CRC-32 of every chunk
        let mut off = 8usize;
        let mut saw_ihdr = false;
        let mut saw_idat = false;
        let mut saw_iend = false;
        while off + 8 <= bytes.len() {
            let len = u32::from_be_bytes([
                bytes[off],
                bytes[off + 1],
                bytes[off + 2],
                bytes[off + 3],
            ]) as usize;
            let ctype = &bytes[off + 4..off + 8];
            let data = &bytes[off + 8..off + 8 + len];
            let stored_crc = u32::from_be_bytes([
                bytes[off + 8 + len],
                bytes[off + 8 + len + 1],
                bytes[off + 8 + len + 2],
                bytes[off + 8 + len + 3],
            ]);
            let mut calc = !0u32;
            calc = crc32_update(calc, ctype);
            calc = crc32_update(calc, data);
            calc = !calc;
            assert_eq!(stored_crc, calc, "CRC mismatch for chunk {:?}", ctype);
            if ctype == b"IHDR" {
                saw_ihdr = true;
            } else if ctype == b"IDAT" {
                saw_idat = true;
            } else if ctype == b"IEND" {
                saw_iend = true;
            }
            off += 12 + len;
        }
        assert!(saw_ihdr && saw_idat && saw_iend);
        assert_eq!(off, bytes.len());
    }
}
