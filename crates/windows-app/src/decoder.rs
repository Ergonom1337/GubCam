//! H.264 / H.265 (HEVC) video decoder abstraction with hardware Media Foundation (D3D11VA)
//! decoding and OpenH264 CPU fallback for H.264.

use std::sync::{Arc, Mutex};

use core_proto::{split_annexb_nals, VideoCodec};
use openh264::decoder::{Decoder, DecoderConfig, Flush};
use openh264::formats::YUVSource;
use openh264::OpenH264API;

const FRAME_POOL_CAPACITY: usize = 18;
const FRAME_POOL_MAX_PLANE_BYTES: usize = 32 * 1024 * 1024;

/// A decoded video frame: either planar I420 (`is_nv12 == false`) or semi-planar NV12
/// (`is_nv12 == true`, where `u` stores the interleaved UV plane with `uv_stride` and `v` is empty).
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub y_stride: usize,
    pub uv_stride: usize,
    pub is_nv12: bool,
    #[allow(dead_code)]
    pub pts_us: u64,
    #[allow(dead_code)]
    pub is_keyframe: bool,
    pub sensor_rot_deg: u16,
    pub is_front: bool,
    pub has_frame_orient: bool,
    pub backend: &'static str,
}

impl DecodedFrame {
    pub fn empty() -> Self {
        Self {
            width: 0,
            height: 0,
            y: Vec::new(),
            u: Vec::new(),
            v: Vec::new(),
            y_stride: 0,
            uv_stride: 0,
            is_nv12: false,
            pts_us: 0,
            is_keyframe: false,
            sensor_rot_deg: 0,
            is_front: false,
            has_frame_orient: false,
            backend: "",
        }
    }
}

/// Bounded 3-slot reusable buffer pool for `DecodedFrame` planes so steady-state 30/60 FPS
/// decoding performs zero per-frame heap allocations.
#[derive(Clone, Default)]
pub struct FramePool {
    inner: Arc<Mutex<Vec<DecodedFrame>>>,
}

impl FramePool {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Vec::with_capacity(FRAME_POOL_CAPACITY))),
        }
    }

    pub fn checkout(&self) -> DecodedFrame {
        self.inner
            .lock()
            .ok()
            .and_then(|mut pool| pool.pop())
            .unwrap_or_else(DecodedFrame::empty)
    }

    pub fn recycle(&self, mut frame: DecodedFrame) {
        if frame.y.capacity() > FRAME_POOL_MAX_PLANE_BYTES
            || frame.u.capacity() > FRAME_POOL_MAX_PLANE_BYTES
            || frame.v.capacity() > FRAME_POOL_MAX_PLANE_BYTES
        {
            return;
        }
        frame.y.clear();
        frame.u.clear();
        frame.v.clear();
        if let Ok(mut pool) = self.inner.lock() {
            if pool.len() < FRAME_POOL_CAPACITY {
                pool.push(frame);
            }
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.inner.lock().map(|p| p.len()).unwrap_or(0)
    }
}

/// Common interface for H.264 video decoders on Windows.
pub trait VideoDecoder: Send {
    /// Update cached Annex-B Codec Specific Data (SPS/PPS).
    fn set_csd(&mut self, _csd_annexb: &[u8]) {}

    /// Attach a shared reusable `FramePool` to avoid per-frame `Vec<u8>` allocations.
    fn set_frame_pool(&mut self, _pool: FramePool) {}

    /// Flush internal decoder buffers after a stream/bitstream error without discarding CSD.
    fn reset(&mut self) {}

    /// Decode a single Annex-B Access Unit.
    fn decode(
        &mut self,
        au: &[u8],
        pts_us: u64,
        is_keyframe: bool,
    ) -> Result<Option<DecodedFrame>, String>;

    /// Human-readable decoder backend name for UI telemetry.
    fn backend_name(&self) -> &'static str;
}

/// Pure-Rust-friendly OpenH264 CPU decoder fallback (guaranteed to work everywhere).
pub struct OpenH264Decoder {
    inner: Decoder,
    csd_annexb: Vec<u8>,
    scratch: Vec<u8>,
    csd_primed: bool,
    frame_pool: FramePool,
}

impl OpenH264Decoder {
    pub fn new() -> Result<Self, String> {
        let api = OpenH264API::from_source();
        let config = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
        let inner = Decoder::with_api_config(api, config)
            .map_err(|e| format!("OpenH264 decoder init failed: {e}"))?;
        Ok(Self {
            inner,
            csd_annexb: Vec::new(),
            scratch: Vec::new(),
            csd_primed: false,
            frame_pool: FramePool::new(),
        })
    }

    fn copy_plane_packed_into(
        dst: &mut Vec<u8>,
        src: &[u8],
        src_stride: usize,
        width: usize,
        height: usize,
    ) {
        let total = width.saturating_mul(height);
        dst.clear();
        if src_stride == width && src.len() >= total {
            dst.extend_from_slice(&src[..total]);
            return;
        }
        dst.resize(total, 0);
        for row in 0..height {
            let src_start = row.saturating_mul(src_stride);
            let dst_start = row * width;
            if src_start >= src.len() {
                break;
            }
            let avail = (src.len() - src_start).min(width);
            dst[dst_start..dst_start + avail].copy_from_slice(&src[src_start..src_start + avail]);
        }
    }

    fn contains_sps(au: &[u8]) -> bool {
        split_annexb_nals(au)
            .iter()
            .any(|nal| !nal.is_empty() && (nal[0] & 0x1F) == 7)
    }
}

impl VideoDecoder for OpenH264Decoder {
    fn set_csd(&mut self, csd_annexb: &[u8]) {
        if csd_annexb.is_empty() {
            return;
        }
        self.csd_annexb.clear();
        self.csd_annexb.extend_from_slice(csd_annexb);
        self.csd_primed = false;
        // Prime decoder parameter sets immediately (soft-ignore if decoder wants an IDR next).
        if let Err(err) = self.inner.decode(&self.csd_annexb) {
            tracing::debug!("OpenH264 CSD prime returned non-fatal error: {err}");
        } else {
            self.csd_primed = true;
        }
    }

    fn set_frame_pool(&mut self, pool: FramePool) {
        self.frame_pool = pool;
    }

    fn reset(&mut self) {
        self.csd_primed = false;
    }

    fn decode(
        &mut self,
        au: &[u8],
        pts_us: u64,
        is_keyframe: bool,
    ) -> Result<Option<DecodedFrame>, String> {
        if au.is_empty() {
            return Ok(None);
        }

        let needs_csd = !self.csd_annexb.is_empty()
            && (is_keyframe || !self.csd_primed)
            && !Self::contains_sps(au);

        let input: &[u8] = if needs_csd {
            self.scratch.clear();
            self.scratch.reserve(self.csd_annexb.len() + au.len());
            self.scratch.extend_from_slice(&self.csd_annexb);
            self.scratch.extend_from_slice(au);
            self.csd_primed = true;
            &self.scratch
        } else {
            au
        };

        let maybe_yuv = self
            .inner
            .decode(input)
            .map_err(|e| format!("OpenH264 decode error: {e}"))?;

        let Some(yuv) = maybe_yuv else {
            return Ok(None);
        };

        let (w, h) = yuv.dimensions();
        if w == 0 || h == 0 {
            return Ok(None);
        }
        let (sy, su, sv) = yuv.strides();
        let uv_w = w / 2;
        let uv_h = h / 2;

        let mut frame = self.frame_pool.checkout();
        Self::copy_plane_packed_into(&mut frame.y, yuv.y(), sy, w, h);
        Self::copy_plane_packed_into(&mut frame.u, yuv.u(), su, uv_w, uv_h);
        Self::copy_plane_packed_into(&mut frame.v, yuv.v(), sv, uv_w, uv_h);
        frame.width = w as u32;
        frame.height = h as u32;
        frame.y_stride = w;
        frame.uv_stride = uv_w;
        frame.is_nv12 = false;
        frame.pts_us = pts_us;
        frame.is_keyframe = is_keyframe;
        frame.backend = self.backend_name();

        Ok(Some(frame))
    }

    fn backend_name(&self) -> &'static str {
        "OpenH264 (CPU)"
    }
}

/// Probes Windows Media Foundation for H.264/HEVC decoder MFT availability cleanly.
#[cfg(target_os = "windows")]
pub fn probe_mf_decoder(codec: VideoCodec) -> Result<String, String> {
    use core::ffi::c_void;
    use core::ptr::null_mut;
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, IMFTransform, MFMediaType_Video, MFShutdown, MFStartup, MFTEnumEx,
        MFVideoFormat_H264, MFVideoFormat_HEVC, MFSTARTUP_LITE, MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
        MFT_REGISTER_TYPE_INFO, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

    let subtype = match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Hevc => MFVideoFormat_HEVC,
    };

    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let com_initialized = com_hr == S_OK || com_hr == S_FALSE;
        if com_hr != S_OK && com_hr != S_FALSE && com_hr != RPC_E_CHANGED_MODE {
            return Err(format!("CoInitializeEx failed: HRESULT 0x{:08X}", com_hr.0));
        }

        let mf_res = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        if let Err(err) = mf_res {
            if com_initialized {
                windows::Win32::System::Com::CoUninitialize();
            }
            return Err(format!("MFStartup failed: {err}"));
        }

        let input_type = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        // Match `MfVideoDecoder::new`: only advertise synchronous activatable decoder MFTs.
        let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);

        let mut activates: *mut Option<IMFActivate> = null_mut();
        let mut count: u32 = 0;

        let enum_res = MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input_type),
            None,
            &mut activates,
            &mut count,
        );

        let mut activatable: u32 = 0;
        if !activates.is_null() {
            for idx in 0..count as usize {
                if let Some(act) = activates.add(idx).read() {
                    if activatable == 0 {
                        if let Ok(transform) = act.ActivateObject::<IMFTransform>() {
                            drop(transform);
                            let _ = act.ShutdownObject();
                            activatable += 1;
                        }
                    }
                }
            }
            CoTaskMemFree(Some(activates as *const c_void));
        }

        let _ = MFShutdown();
        if com_initialized {
            windows::Win32::System::Com::CoUninitialize();
        }

        enum_res.map_err(|e| format!("MFTEnumEx {codec:?} failed: {e}"))?;
        if count == 0 || activatable == 0 {
            return Err(format!(
                "No activatable synchronous Media Foundation {codec:?} decoder MFT registered"
            ));
        }
        Ok(format!("{count} Media Foundation {codec:?} MFT(s) detected"))
    }
}

#[cfg(target_os = "windows")]
#[allow(dead_code)]
pub fn probe_mf_h264_decoder() -> Result<String, String> {
    probe_mf_decoder(VideoCodec::H264)
}

#[cfg(not(target_os = "windows"))]
pub fn probe_mf_decoder(_codec: VideoCodec) -> Result<String, String> {
    Err("Media Foundation is only available on Windows".to_string())
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
pub fn probe_mf_h264_decoder() -> Result<String, String> {
    Err("Media Foundation is only available on Windows".to_string())
}

/// Returns `(supports_h264, supports_hevc)` for this Windows host.
pub fn probe_supported_video_codecs() -> (bool, bool) {
    #[cfg(target_os = "windows")]
    {
        let h264 = true; // OpenH264 CPU fallback is always compiled in.
        let hevc = probe_mf_decoder(VideoCodec::Hevc).is_ok();
        (h264, hevc)
    }
    #[cfg(not(target_os = "windows"))]
    {
        (true, false)
    }
}

/// Hardware-accelerated Windows Media Foundation video decoder (H.264 AVC & H.265 HEVC)
/// with D3D11VA (`IMFDXGIDeviceManager`) and cached staging texture readback.
#[cfg(target_os = "windows")]
pub struct MfVideoDecoder {
    codec: VideoCodec,
    transform: core::mem::ManuallyDrop<windows::Win32::Media::MediaFoundation::IMFTransform>,
    d3d_context: core::mem::ManuallyDrop<Option<windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext>>,
    d3d_device: core::mem::ManuallyDrop<Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>>,
    _dxgi_manager: core::mem::ManuallyDrop<Option<windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager>>,
    staging_tex: Option<(u32, u32, StagingFmt)>,
    staging_resource: core::mem::ManuallyDrop<Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>>,
    hw_active: bool,
    is_async: bool,
    is_nv12: bool,
    out_w: u32,
    out_h: u32,
    vis_x: u32,
    vis_y: u32,
    vis_w: u32,
    vis_h: u32,
    out_stride: u32,
    out_buf_size: u32,
    provides_samples: bool,
    csd_annexb: Vec<u8>,
    csd_primed: bool,
    scratch: Vec<u8>,
    frame_pool: FramePool,
    com_initialized: bool,
    mf_started: bool,
    backend_label: &'static str,
}

#[cfg(target_os = "windows")]
struct StagingFmt(i32);

// MfVideoDecoder is exclusively owned by a single decode worker thread and D3D11 multithread
// protection is enabled on the device.
#[cfg(target_os = "windows")]
unsafe impl Send for MfVideoDecoder {}

#[cfg(target_os = "windows")]
impl MfVideoDecoder {
    pub fn new(codec: VideoCodec, width: u16, height: u16) -> Result<Self, String> {
        use core::ffi::c_void;
        use core::ptr::null_mut;
        use windows::core::Interface;
        use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
        use windows::Win32::Graphics::Direct3D::{
            D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
        };
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
        };
        use windows::Win32::Media::MediaFoundation::{
            IMFActivate, IMFDXGIDeviceManager, IMFTransform, MFCreateDXGIDeviceManager,
            MFCreateMediaType, MFMediaType_Video, MFShutdown, MFStartup, MFTEnumEx,
            MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoInterlace_Progressive,
            MFSTARTUP_LITE, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG,
            MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
            MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            MFT_MESSAGE_SET_D3D_MANAGER, MFT_REGISTER_TYPE_INFO, MF_LOW_LATENCY,
            MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
            MF_VERSION,
        };
        use windows::Win32::System::Com::{
            CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
        };

        let subtype = match codec {
            VideoCodec::H264 => MFVideoFormat_H264,
            VideoCodec::Hevc => MFVideoFormat_HEVC,
        };

        unsafe {
            let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let com_initialized = com_hr == S_OK || com_hr == S_FALSE;
            if com_hr != S_OK && com_hr != S_FALSE && com_hr != RPC_E_CHANGED_MODE {
                return Err(format!("CoInitializeEx failed: 0x{:08X}", com_hr.0));
            }

            if let Err(err) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                if com_initialized {
                    CoUninitialize();
                }
                return Err(format!("MFStartup failed: {err}"));
            }

            // RAII guard declared BEFORE all COM locals so Rust's LIFO drop order releases
            // every COM/D3D11/MF interface strictly before MFShutdown() and CoUninitialize().
            struct ComMfGuard {
                com_initialized: bool,
                mf_started: bool,
                active: bool,
            }
            impl Drop for ComMfGuard {
                fn drop(&mut self) {
                    if self.active {
                        unsafe {
                            if self.mf_started {
                                let _ = MFShutdown();
                            }
                            if self.com_initialized {
                                CoUninitialize();
                            }
                        }
                    }
                }
            }
            let mut init_guard = ComMfGuard {
                com_initialized,
                mf_started: true,
                active: true,
            };

            // 1. Create D3D11 device + IMFDXGIDeviceManager for hardware D3D11VA / NVDEC.
            let mut d3d_dev: Option<ID3D11Device> = None;
            let mut d3d_ctx: Option<ID3D11DeviceContext> = None;
            let mut dxgi_mgr: Option<IMFDXGIDeviceManager> = None;
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            if D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_dev),
                None,
                Some(&mut d3d_ctx),
            )
            .is_ok()
            {
                if let Some(dev) = &d3d_dev {
                    if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
                        let _ = mt.SetMultithreadProtected(true);
                    }
                    let mut reset_token = 0u32;
                    let mut mgr: Option<IMFDXGIDeviceManager> = None;
                    if MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr).is_ok() {
                        if let Some(m) = &mgr {
                            if m.ResetDevice(dev, reset_token).is_ok() {
                                dxgi_mgr = mgr;
                            }
                        }
                    }
                }
            }

            // 2. Enumerate decoder MFTs (sync first — Microsoft H.264/HEVC decoders run sync + D3D11VA).
            let input_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: subtype,
            };

            let try_enum = |flags: MFT_ENUM_FLAG, want_async: bool| -> Option<(IMFTransform, bool)> {
                let mut activates: *mut Option<IMFActivate> = null_mut();
                let mut count: u32 = 0;
                if MFTEnumEx(
                    MFT_CATEGORY_VIDEO_DECODER,
                    flags,
                    Some(&input_info),
                    None,
                    &mut activates,
                    &mut count,
                )
                .is_err()
                    || activates.is_null()
                    || count == 0
                {
                    if !activates.is_null() {
                        CoTaskMemFree(Some(activates as *const c_void));
                    }
                    return None;
                }
                let mut chosen: Option<IMFTransform> = None;
                for idx in 0..count as usize {
                    if let Some(act) = activates.add(idx).read() {
                        if chosen.is_none() {
                            if let Ok(t) = act.ActivateObject::<IMFTransform>() {
                                chosen = Some(t);
                            }
                        }
                    }
                }
                CoTaskMemFree(Some(activates as *const c_void));
                chosen.map(|t| (t, want_async))
            };

            // Only enumerate synchronous MFTs (ProcessInput/ProcessOutput without IMFMediaEventGenerator).
            let sync_flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);
            let Some((transform, is_async)) = try_enum(sync_flags, false) else {
                return Err(format!("No activatable synchronous MF decoder MFT for {codec:?}"));
            };

            if let Ok(attrs) = transform.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }

            let mut hw_active = false;
            if let Some(mgr) = &dxgi_mgr {
                let raw_mgr = mgr.as_raw() as usize;
                if transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, raw_mgr)
                    .is_ok()
                {
                    hw_active = true;
                }
            }

            // 3. Configure input media type.
            let in_type = MFCreateMediaType()
                .map_err(|e| format!("MFCreateMediaType input failed: {e}"))?;
            let _ = in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
            let _ = in_type.SetGUID(&MF_MT_SUBTYPE, &subtype);
            let _ = in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
            let packed_size = ((width.max(16) as u64) << 32) | (height.max(16) as u64);
            let _ = in_type.SetUINT64(&MF_MT_FRAME_SIZE, packed_size);
            if let Err(e) = transform.SetInputType(0, &in_type, 0) {
                return Err(format!("MF SetInputType({codec:?}) failed: {e}"));
            }

            let backend_label = if hw_active {
                match codec {
                    VideoCodec::Hevc => "Media Foundation HEVC (D3D11VA)",
                    _ => "Media Foundation H.264 (D3D11VA)",
                }
            } else {
                match codec {
                    VideoCodec::Hevc => "Media Foundation HEVC (SW)",
                    _ => "Media Foundation H.264 (SW)",
                }
            };

            let mut dec = Self {
                codec,
                transform: core::mem::ManuallyDrop::new(transform),
                d3d_context: core::mem::ManuallyDrop::new(d3d_ctx),
                d3d_device: core::mem::ManuallyDrop::new(d3d_dev),
                _dxgi_manager: core::mem::ManuallyDrop::new(dxgi_mgr),
                staging_tex: None,
                staging_resource: core::mem::ManuallyDrop::new(None),
                hw_active,
                is_async,
                is_nv12: true,
                out_w: width.max(16) as u32,
                out_h: height.max(16) as u32,
                vis_x: 0,
                vis_y: 0,
                vis_w: width.max(16) as u32,
                vis_h: height.max(16) as u32,
                out_stride: width.max(16) as u32,
                out_buf_size: (width.max(16) as u32) * (height.max(16) as u32) * 3 / 2,
                provides_samples: false,
                csd_annexb: Vec::new(),
                csd_primed: false,
                scratch: Vec::new(),
                frame_pool: FramePool::new(),
                com_initialized,
                mf_started: true,
                backend_label,
            };
            // Ownership of COM/MF lifetime transferred into MfVideoDecoder::drop.
            init_guard.active = false;

            dec.negotiate_output_type()?;
            let _ = dec.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = dec.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

            tracing::info!(
                codec = ?codec,
                width = dec.vis_w,
                height = dec.vis_h,
                hw_active = dec.hw_active,
                is_async = dec.is_async,
                is_nv12 = dec.is_nv12,
                backend = dec.backend_label,
                "Initialized Media Foundation video decoder"
            );
            Ok(dec)
        }
    }

    fn negotiate_output_type(&mut self) -> Result<(), String> {
        use windows::Win32::Media::MediaFoundation::{
            IMFMediaType, MFVideoArea, MFVideoFormat_I420, MFVideoFormat_IYUV, MFVideoFormat_NV12,
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
            MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE,
        };

        unsafe {
            let mut chosen: Option<(IMFMediaType, bool)> = None;
            let mut fallback: Option<(IMFMediaType, bool)> = None;
            for idx in 0..32u32 {
                let Ok(mt) = self.transform.GetOutputAvailableType(0, idx) else {
                    break;
                };
                let Ok(sub) = mt.GetGUID(&MF_MT_SUBTYPE) else {
                    continue;
                };
                if sub == MFVideoFormat_NV12 {
                    chosen = Some((mt, true));
                    break;
                }
                if (sub == MFVideoFormat_I420 || sub == MFVideoFormat_IYUV) && fallback.is_none() {
                    fallback = Some((mt, false));
                }
            }
            let Some((out_type, is_nv12)) = chosen.or(fallback) else {
                return Err("MF decoder exposes no NV12/I420 output format".to_string());
            };
            self.transform
                .SetOutputType(0, &out_type, 0)
                .map_err(|e| format!("MF SetOutputType failed: {e}"))?;
            self.is_nv12 = is_nv12;

            if let Ok(packed) = out_type.GetUINT64(&MF_MT_FRAME_SIZE) {
                let w = (packed >> 32) as u32;
                let h = (packed & 0xFFFF_FFFF) as u32;
                if w > 0 && h > 0 {
                    self.out_w = w;
                    self.out_h = h;
                    self.vis_x = 0;
                    self.vis_y = 0;
                    self.vis_w = w;
                    self.vis_h = h;
                }
            }

            let mut area_bytes = [0u8; core::mem::size_of::<MFVideoArea>()];
            if out_type
                .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area_bytes, None)
                .is_ok()
            {
                let area: MFVideoArea = core::ptr::read_unaligned(area_bytes.as_ptr() as *const _);
                let ax = area.OffsetX.value.max(0) as u32;
                let ay = area.OffsetY.value.max(0) as u32;
                let aw = area.Area.cx.max(0) as u32;
                let ah = area.Area.cy.max(0) as u32;
                if aw >= 16 && ah >= 16 && ax + aw <= self.out_w && ay + ah <= self.out_h {
                    self.vis_x = ax & !1;
                    self.vis_y = ay & !1;
                    self.vis_w = aw & !1;
                    self.vis_h = ah & !1;
                }
            }

            let stride = out_type
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|v| (v as i32).unsigned_abs())
                .unwrap_or(self.out_w);
            self.out_stride = stride.max(self.out_w);

            let info = self
                .transform
                .GetOutputStreamInfo(0)
                .map_err(|e| format!("MF GetOutputStreamInfo failed: {e}"))?;
            self.provides_samples = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let min_buf = self.out_stride.saturating_mul(self.out_h).saturating_mul(3) / 2;
            self.out_buf_size = info.cbSize.max(min_buf);
            Ok(())
        }
    }

    fn has_param_sets(&self, au: &[u8]) -> bool {
        let nals = split_annexb_nals(au);
        match self.codec {
            VideoCodec::H264 => nals.iter().any(|n| !n.is_empty() && (n[0] & 0x1F) == 7),
            VideoCodec::Hevc => nals.iter().any(|n| {
                if n.is_empty() {
                    return false;
                }
                let t = (n[0] >> 1) & 0x3F;
                t == 32 || t == 33
            }),
        }
    }

    fn build_input_sample(&self, data: &[u8], pts_us: u64) -> Result<windows::Win32::Media::MediaFoundation::IMFSample, String> {
        use windows::Win32::Media::MediaFoundation::{MFCreateMemoryBuffer, MFCreateSample};
        unsafe {
            let sample = MFCreateSample().map_err(|e| format!("MFCreateSample failed: {e}"))?;
            let buf = MFCreateMemoryBuffer(data.len() as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer failed: {e}"))?;
            let mut ptr: *mut u8 = core::ptr::null_mut();
            buf.Lock(&mut ptr, None, None)
                .map_err(|e| format!("IMFMediaBuffer::Lock failed: {e}"))?;
            core::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            let _ = buf.Unlock();
            let _ = buf.SetCurrentLength(data.len() as u32);
            let _ = sample.AddBuffer(&buf);
            let _ = sample.SetSampleTime((pts_us as i64).saturating_mul(10));
            Ok(sample)
        }
    }

    fn copy_nv12_from_raw(
        &self,
        src_ptr: *const u8,
        src_stride: usize,
        src_h: usize,
        max_len: usize,
        pts_us: u64,
        is_keyframe: bool,
    ) -> Option<DecodedFrame> {
        let vx = self.vis_x as usize;
        let vy = self.vis_y as usize;
        let vw = (self.vis_w & !1).max(2) as usize;
        let vh = (self.vis_h & !1).max(2) as usize;
        let needed_y = (vy + vh).saturating_mul(src_stride);
        if src_stride < vx + vw || max_len < needed_y {
            return None;
        }
        let uv_base = src_h.saturating_mul(src_stride);
        let uv_h = vh / 2;
        let uv_vy = vy / 2;
        if max_len < uv_base + (uv_vy + uv_h).saturating_mul(src_stride) {
            return None;
        }

        let y_len = vw * vh;
        let uv_len = vw * uv_h;
        let mut frame = self.frame_pool.checkout();
        frame.y.clear();
        frame.y.reserve(y_len);
        frame.u.clear();
        frame.u.reserve(uv_len);
        frame.v.clear();

        unsafe {
            let y_dst = frame.y.as_mut_ptr();
            for row in 0..vh {
                let s = src_ptr.add((vy + row) * src_stride + vx);
                let d = y_dst.add(row * vw);
                core::ptr::copy_nonoverlapping(s, d, vw);
            }
            frame.y.set_len(y_len);

            let uv_dst = frame.u.as_mut_ptr();
            for row in 0..uv_h {
                let s = src_ptr.add(uv_base + (uv_vy + row) * src_stride + vx);
                let d = uv_dst.add(row * vw);
                core::ptr::copy_nonoverlapping(s, d, vw);
            }
            frame.u.set_len(uv_len);
        }

        frame.width = vw as u32;
        frame.height = vh as u32;
        frame.y_stride = vw;
        frame.uv_stride = vw;
        frame.is_nv12 = true;
        frame.pts_us = pts_us;
        frame.is_keyframe = is_keyframe;
        frame.backend = self.backend_label;
        Some(frame)
    }

    fn copy_i420_from_raw(
        &self,
        src_ptr: *const u8,
        src_stride: usize,
        src_h: usize,
        max_len: usize,
        pts_us: u64,
        is_keyframe: bool,
    ) -> Option<DecodedFrame> {
        let vx = self.vis_x as usize;
        let vy = self.vis_y as usize;
        let vw = (self.vis_w & !1).max(2) as usize;
        let vh = (self.vis_h & !1).max(2) as usize;
        let uv_w = vw / 2;
        let uv_h = vh / 2;
        let uv_stride = (src_stride / 2).max(1);
        if src_ptr.is_null()
            || src_stride < vx.saturating_add(vw)
            || src_h < vy.saturating_add(vh)
            || uv_stride < (vx / 2).saturating_add(uv_w)
        {
            return None;
        }
        let u_base = src_h.checked_mul(src_stride)?;
        let v_base = u_base.checked_add((src_h / 2).checked_mul(uv_stride)?)?;
        let v_end = v_base.checked_add((vy / 2 + uv_h).checked_mul(uv_stride)?)?;
        if max_len < v_end {
            return None;
        }

        let y_len = vw * vh;
        let uv_len = uv_w * uv_h;
        let mut frame = self.frame_pool.checkout();
        frame.y.clear();
        frame.y.reserve(y_len);
        frame.u.clear();
        frame.u.reserve(uv_len);
        frame.v.clear();
        frame.v.reserve(uv_len);

        unsafe {
            let y_dst = frame.y.as_mut_ptr();
            for row in 0..vh {
                core::ptr::copy_nonoverlapping(
                    src_ptr.add((vy + row) * src_stride + vx),
                    y_dst.add(row * vw),
                    vw,
                );
            }
            frame.y.set_len(y_len);

            let u_dst = frame.u.as_mut_ptr();
            let v_dst = frame.v.as_mut_ptr();
            for row in 0..uv_h {
                core::ptr::copy_nonoverlapping(
                    src_ptr.add(u_base + (vy / 2 + row) * uv_stride + vx / 2),
                    u_dst.add(row * uv_w),
                    uv_w,
                );
                core::ptr::copy_nonoverlapping(
                    src_ptr.add(v_base + (vy / 2 + row) * uv_stride + vx / 2),
                    v_dst.add(row * uv_w),
                    uv_w,
                );
            }
            frame.u.set_len(uv_len);
            frame.v.set_len(uv_len);
        }

        frame.width = vw as u32;
        frame.height = vh as u32;
        frame.y_stride = vw;
        frame.uv_stride = uv_w;
        frame.is_nv12 = false;
        frame.pts_us = pts_us;
        frame.is_keyframe = is_keyframe;
        frame.backend = self.backend_label;
        Some(frame)
    }

    fn extract_frame(
        &mut self,
        sample: &windows::Win32::Media::MediaFoundation::IMFSample,
        pts_us: u64,
        is_keyframe: bool,
    ) -> Result<Option<DecodedFrame>, String> {
        use windows::core::Interface;
        use windows::Win32::Graphics::Direct3D11::{
            ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        };
        use windows::Win32::Media::MediaFoundation::{IMF2DBuffer, IMFDXGIBuffer};

        unsafe {
            let sample_pts_us = sample
                .GetSampleTime()
                .ok()
                .filter(|&t| t >= 0)
                .map(|t| (t as u64) / 10)
                .unwrap_or(pts_us);
            let buf = sample
                .ConvertToContiguousBuffer()
                .or_else(|_| sample.GetBufferByIndex(0))
                .map_err(|e| format!("MF GetBuffer failed: {e}"))?;

            // Fast path: GPU texture via IMFDXGIBuffer -> cached D3D11 staging texture.
            if let (Ok(dxgi_buf), Some(dev), Some(ctx)) = (
                buf.cast::<IMFDXGIBuffer>(),
                self.d3d_device.as_ref(),
                self.d3d_context.as_ref(),
            ) {
                let mut res_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
                if dxgi_buf
                    .GetResource(&ID3D11Texture2D::IID, &mut res_ptr)
                    .is_ok()
                    && !res_ptr.is_null()
                {
                    let src_tex = ID3D11Texture2D::from_raw(res_ptr);
                    let sub_idx = dxgi_buf.GetSubresourceIndex().unwrap_or(0);
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    src_tex.GetDesc(&mut desc);
                    let fmt_raw = desc.Format.0;
                    let needs_staging = self.staging_tex.as_ref().is_none_or(|(w, h, f)| {
                        *w != desc.Width || *h != desc.Height || f.0 != fmt_raw
                    });
                    if needs_staging {
                        let st_desc = D3D11_TEXTURE2D_DESC {
                            Width: desc.Width,
                            Height: desc.Height,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: desc.Format,
                            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_STAGING,
                            BindFlags: 0,
                            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                            MiscFlags: 0,
                        };
                        let mut st: Option<ID3D11Texture2D> = None;
                        if dev.CreateTexture2D(&st_desc, None, Some(&mut st)).is_ok() {
                            *self.staging_resource = st;
                            self.staging_tex = Some((desc.Width, desc.Height, StagingFmt(fmt_raw)));
                        }
                    }
                    if let Some(staging) = self.staging_resource.as_ref() {
                        ctx.CopySubresourceRegion(staging, 0, 0, 0, 0, &src_tex, sub_idx, None);
                        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                        if ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_ok() {
                            let stride = mapped.RowPitch as usize;
                            let h = desc.Height as usize;
                            let max_len = stride.saturating_mul(h).saturating_mul(3) / 2;
                            let out = self.copy_nv12_from_raw(
                                mapped.pData as *const u8,
                                stride,
                                h,
                                max_len,
                                sample_pts_us,
                                is_keyframe,
                            );
                            ctx.Unmap(staging, 0);
                            if let Some(frame) = out {
                                return Ok(Some(frame));
                            }
                        }
                    }
                }
            }

            // Fallback path: IMF2DBuffer::Lock2D (zero-copy top-down stride view).
            if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
                let mut ptr: *mut u8 = core::ptr::null_mut();
                let mut pitch: i32 = 0;
                if buf2d.Lock2D(&mut ptr, &mut pitch).is_ok() && !ptr.is_null() {
                    if pitch > 0 {
                        let stride = pitch as usize;
                        let src_h = self.out_h as usize;
                        let max_len = stride.saturating_mul(src_h).saturating_mul(3) / 2;
                        let res = if self.is_nv12 {
                            self.copy_nv12_from_raw(ptr, stride, src_h, max_len, sample_pts_us, is_keyframe)
                        } else {
                            self.copy_i420_from_raw(ptr, stride, src_h, max_len, sample_pts_us, is_keyframe)
                        };
                        let _ = buf2d.Unlock2D();
                        return Ok(res);
                    }
                    // Negative pitch (bottom-up): fall through to IMFMediaBuffer::Lock.
                    let _ = buf2d.Unlock2D();
                }
            }

            // Generic path: IMFMediaBuffer::Lock.
            let mut ptr: *mut u8 = core::ptr::null_mut();
            let mut cur_len: u32 = 0;
            buf.Lock(&mut ptr, None, Some(&mut cur_len))
                .map_err(|e| format!("IMFMediaBuffer::Lock failed: {e}"))?;
            let stride = self.out_stride as usize;
            let src_h = self.out_h as usize;
            let res = if self.is_nv12 {
                self.copy_nv12_from_raw(ptr, stride, src_h, cur_len as usize, sample_pts_us, is_keyframe)
            } else {
                self.copy_i420_from_raw(ptr, stride, src_h, cur_len as usize, sample_pts_us, is_keyframe)
            };
            let _ = buf.Unlock();
            Ok(res)
        }
    }

    fn pull_one_output(
        &mut self,
        pts_us: u64,
        is_keyframe: bool,
    ) -> Result<Option<DecodedFrame>, String> {
        use core::mem::ManuallyDrop;
        use windows::Win32::Media::MediaFoundation::{
            MFCreateMemoryBuffer, MFCreateSample, MFT_OUTPUT_DATA_BUFFER,
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
        };

        unsafe {
            for _attempt in 0..4 {
                let sample_opt = if self.provides_samples {
                    None
                } else {
                    let s = MFCreateSample()
                        .map_err(|e| format!("MFCreateSample out failed: {e}"))?;
                    let b = MFCreateMemoryBuffer(self.out_buf_size.max(1024))
                        .map_err(|e| format!("MFCreateMemoryBuffer out failed: {e}"))?;
                    let _ = s.AddBuffer(&b);
                    Some(s)
                };

                let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(sample_opt),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                };
                let mut status: u32 = 0;
                let res = self
                    .transform
                    .ProcessOutput(0, core::slice::from_mut(&mut out_buf), &mut status);

                let produced_sample = ManuallyDrop::into_inner(out_buf.pSample);
                let _ = ManuallyDrop::into_inner(out_buf.pEvents);

                match res {
                    Ok(()) => {
                        if let Some(sample) = produced_sample {
                            return self.extract_frame(&sample, pts_us, is_keyframe);
                        }
                        return Ok(None);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.negotiate_output_type()?;
                        continue;
                    }
                    Err(e) => {
                        return Err(format!("MF ProcessOutput failed: {e}"));
                    }
                }
            }
            Ok(None)
        }
    }
}

#[cfg(target_os = "windows")]
impl VideoDecoder for MfVideoDecoder {
    fn set_csd(&mut self, csd_annexb: &[u8]) {
        if csd_annexb.is_empty() {
            return;
        }
        self.csd_annexb.clear();
        self.csd_annexb.extend_from_slice(csd_annexb);
        self.csd_primed = false;
    }

    fn set_frame_pool(&mut self, pool: FramePool) {
        self.frame_pool = pool;
    }

    fn reset(&mut self) {
        use windows::Win32::Media::MediaFoundation::{
            MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        };
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        self.csd_primed = false;
    }

    fn decode(
        &mut self,
        au: &[u8],
        pts_us: u64,
        is_keyframe: bool,
    ) -> Result<Option<DecodedFrame>, String> {
        use windows::Win32::Media::MediaFoundation::MF_E_NOTACCEPTING;

        if au.is_empty() {
            return Ok(None);
        }

        let needs_csd = !self.csd_annexb.is_empty()
            && (is_keyframe || !self.csd_primed)
            && !self.has_param_sets(au);
        let input: &[u8] = if needs_csd {
            self.scratch.clear();
            self.scratch.reserve(self.csd_annexb.len() + au.len());
            self.scratch.extend_from_slice(&self.csd_annexb);
            self.scratch.extend_from_slice(au);
            self.csd_primed = true;
            &self.scratch
        } else {
            au
        };

        let sample = self.build_input_sample(input, pts_us)?;
        let mut latest_frame: Option<DecodedFrame> = None;

        unsafe {
            match self.transform.ProcessInput(0, &sample, 0) {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    while let Some(f) = self.pull_one_output(pts_us, is_keyframe)? {
                        if let Some(prev) = latest_frame.replace(f) {
                            self.frame_pool.recycle(prev);
                        }
                    }
                    self.transform
                        .ProcessInput(0, &sample, 0)
                        .map_err(|e2| format!("MF ProcessInput retry failed: {e2}"))?;
                }
                Err(e) => return Err(format!("MF ProcessInput failed: {e}")),
            }
        }

        while let Some(f) = self.pull_one_output(pts_us, is_keyframe)? {
            if let Some(prev) = latest_frame.replace(f) {
                self.frame_pool.recycle(prev);
            }
        }
        Ok(latest_frame)
    }

    fn backend_name(&self) -> &'static str {
        self.backend_label
    }
}

#[cfg(target_os = "windows")]
impl Drop for MfVideoDecoder {
    fn drop(&mut self) {
        self.staging_tex = None;
        unsafe {
            // Release ALL COM/D3D11/MF objects strictly BEFORE MFShutdown / CoUninitialize.
            let _ = self.transform.ProcessMessage(
                windows::Win32::Media::MediaFoundation::MFT_MESSAGE_NOTIFY_END_OF_STREAM,
                0,
            );
            core::mem::ManuallyDrop::drop(&mut self.staging_resource);
            core::mem::ManuallyDrop::drop(&mut self.transform);
            core::mem::ManuallyDrop::drop(&mut self._dxgi_manager);
            core::mem::ManuallyDrop::drop(&mut self.d3d_context);
            core::mem::ManuallyDrop::drop(&mut self.d3d_device);
            if self.mf_started {
                let _ = windows::Win32::Media::MediaFoundation::MFShutdown();
            }
            if self.com_initialized {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

/// Selects the best working video decoder for the given codec and stream dimensions.
///
/// Prefers hardware Media Foundation (D3D11VA) for both H.264 and H.265 (HEVC),
/// falling back cleanly to `OpenH264Decoder` (CPU) for H.264. Returns `Err` for HEVC
/// when no HEVC decoder is available instead of silently feeding HEVC to OpenH264.
pub fn try_create_best_decoder(
    codec: VideoCodec,
    width: u16,
    height: u16,
) -> Result<Box<dyn VideoDecoder>, String> {
    #[cfg(target_os = "windows")]
    {
        match MfVideoDecoder::new(codec, width, height) {
            Ok(dec) => return Ok(Box::new(dec)),
            Err(err) => {
                if codec == VideoCodec::Hevc {
                    return Err(format!("No HEVC decoder available: {err}"));
                }
                tracing::warn!(
                    ?codec,
                    width,
                    height,
                    error = %err,
                    "Media Foundation decoder unavailable; attempting OpenH264 fallback"
                );
            }
        }
    }

    if codec == VideoCodec::Hevc {
        return Err("HEVC requested but no Media Foundation HEVC decoder is available".to_string());
    }

    OpenH264Decoder::new()
        .map(|dec| Box::new(dec) as Box<dyn VideoDecoder>)
        .map_err(|err| format!("Failed to initialize OpenH264 fallback decoder: {err}"))
}

#[allow(dead_code)]
pub fn create_best_decoder(codec: VideoCodec, width: u16, height: u16) -> Box<dyn VideoDecoder> {
    try_create_best_decoder(codec, width, height)
        .unwrap_or_else(|err| panic!("{err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_codecs_reports_h264_and_mf_initializes() {
        let (h264, hevc) = probe_supported_video_codecs();
        assert!(h264, "H.264 must always be supported");
        let dec = create_best_decoder(VideoCodec::H264, 640, 360);
        println!("decoder backend={}", dec.backend_name());
        println!("hevc supported={hevc}");
        if hevc {
            let hevc_dec = create_best_decoder(VideoCodec::Hevc, 640, 360);
            println!("hevc decoder backend={}", hevc_dec.backend_name());
        }
    }

    #[test]
    fn frame_pool_reuses_nv12_buffers_without_realloc() {
        let pool = FramePool::new();
        let mut f1 = pool.checkout();
        f1.y.resize(1280 * 720, 0x80);
        f1.u.resize(1280 * 360, 0x80);
        let y_ptr = f1.y.as_ptr();
        let u_ptr = f1.u.as_ptr();
        pool.recycle(f1);
        assert_eq!(pool.len(), 1);

        let mut f2 = pool.checkout();
        assert_eq!(pool.len(), 0);
        assert!(f2.y.capacity() >= 1280 * 720);
        assert!(f2.u.capacity() >= 1280 * 360);
        f2.y.resize(1280 * 720, 0x40);
        f2.u.resize(1280 * 360, 0x40);
        assert_eq!(f2.y.as_ptr(), y_ptr, "Y buffer must be reused without realloc");
        assert_eq!(f2.u.as_ptr(), u_ptr, "UV buffer must be reused without realloc");

        pool.recycle(f2);
        for _ in 0..(FRAME_POOL_CAPACITY + 2) {
            pool.recycle(DecodedFrame::empty());
        }
        assert_eq!(pool.len(), FRAME_POOL_CAPACITY);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn mf_h264_decoder_reset_and_pts_roundtrip() {
        use openh264::encoder::{
            BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode,
            SpsPpsStrategy, UsageType, VuiConfig,
        };
        use openh264::formats::YUVBuffer;

        let (w, h) = (320usize, 240usize);
        let api = OpenH264API::from_source();
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(800_000))
            .max_frame_rate(FrameRate::from_hz(30.0))
            .rate_control_mode(RateControlMode::Bitrate)
            .usage_type(UsageType::CameraVideoRealTime)
            .sps_pps_strategy(SpsPpsStrategy::ConstantId)
            .intra_frame_period(IntraFramePeriod::from_num_frames(30))
            .skip_frames(false)
            .vui(VuiConfig::bt709());
        let mut enc = Encoder::with_api_config(api, cfg).expect("openh264 enc");

        let make_yuv = |luma: u8| {
            let mut data = vec![luma; w * h];
            data.extend(std::iter::repeat_n(128u8, w * h / 2));
            YUVBuffer::from_vec(data, w, h)
        };

        let mut dec = MfVideoDecoder::new(VideoCodec::H264, w as u16, h as u16)
            .expect("MfVideoDecoder H.264 init");

        // Feed IDR + P frames with monotonically increasing pts_us.
        let bs1 = enc.encode(&make_yuv(64)).expect("encode IDR 1");
        let au1 = bs1.to_vec();
        let bs2 = enc.encode(&make_yuv(96)).expect("encode P 1");
        let au2 = bs2.to_vec();

        let mut seen_pts = Vec::new();
        for (au, pts, is_idr) in [(&au1, 100_000u64, true), (&au2, 133_333u64, false)] {
            if let Some(f) = dec.decode(au, pts, is_idr).expect("decode phase 1") {
                assert_eq!(f.width, w as u32);
                assert_eq!(f.height, h as u32);
                seen_pts.push(f.pts_us);
            }
        }
        // Flush any buffered frame by feeding a couple more P frames if D3D11VA holds 1 frame.
        if seen_pts.is_empty() {
            for idx in 2..6u64 {
                let bs = enc.encode(&make_yuv((96 + idx * 10) as u8)).expect("encode P extra");
                if let Some(f) = dec
                    .decode(&bs.to_vec(), 100_000 + idx * 33_333, false)
                    .expect("decode extra")
                {
                    assert_eq!(f.width, w as u32);
                    assert_eq!(f.height, h as u32);
                    seen_pts.push(f.pts_us);
                    break;
                }
            }
        }
        assert!(!seen_pts.is_empty(), "expected at least one decoded frame before reset");
        assert!(seen_pts.iter().all(|&p| p >= 100_000));

        // Reset decoder and feed a brand-new IDR with a distinct pts_us range.
        dec.reset();
        enc.force_intra_frame();
        let bs_after = enc.encode(&make_yuv(180)).expect("encode IDR 2");
        let au_after = bs_after.to_vec();
        let mut after_frame = dec
            .decode(&au_after, 900_000, true)
            .expect("decode IDR 2 after reset");
        for idx in 1..6u64 {
            if after_frame.is_some() {
                break;
            }
            let bs = enc.encode(&make_yuv(180)).expect("encode P after reset");
            after_frame = dec
                .decode(&bs.to_vec(), 900_000 + idx * 33_333, false)
                .expect("decode P after reset");
        }
        let f2 = after_frame.expect("expected decoded frame after reset()");
        assert_eq!(f2.width, w as u32);
        assert_eq!(f2.height, h as u32);
        assert!(
            f2.pts_us >= 900_000,
            "post-reset frame must carry new PTS, got {}",
            f2.pts_us
        );
    }
}
