//! Native Rust Media Foundation Virtual Camera COM server.
//!
//! Hierarchy:
//! - `VCamClassFactory` (`IClassFactory`) -> creates `VCamActivate`
//! - `VCamActivate` (`IMFActivate`, `IMFAttributes`) -> creates/caches `VCamMediaSource`
//! - `VCamMediaSource` (`IMFMediaSourceEx`, `IMFMediaSource`, `IMFMediaEventGenerator`,
//!   `IMFGetService`, `IKsControl`, `IMFSampleAllocatorControl`)
//! - `VCamMediaStream` (`IMFMediaStream2`, `IMFMediaStream`, `IMFMediaEventGenerator`, `IKsControl`)
//!
//! Ownership & lifecycle guarantees:
//! - Zero COM reference cycles: `VCamMediaSource` owns `Arc<StreamController>` (NOT a strong
//!   COM pointer to `VCamMediaStream`), while `VCamMediaStream` is a lightweight COM facade over
//!   that same `Arc<StreamController>` and an `IMFMediaSource` reference. Dropping `stream` and
//!   `source` cleanly shuts down the worker and decrements `active_consumers` even if a client
//!   omits `Shutdown()`.
//! - Zero deadlocks on format change / restart / resume: `StreamController::start()` signals a
//!   Win32 manual-reset wake event and bumps `generation` BEFORE joining the previous worker.
//! - Balanced `active_consumers`: tracked atomically inside `StreamController` across both
//!   `IMFMediaSource::{Start, Stop, Shutdown}` and `IMFMediaStream2::SetStreamState`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CLASS_E_NOAGGREGATION, CloseHandle, E_POINTER, ERROR_SET_NOT_FOUND, HANDLE, S_OK,
};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSIDENTIFIER, PINNAME_VIDEO_CAPTURE,
};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFActivate, IMFActivate_Impl, IMFAsyncCallback, IMFAsyncResult, IMFAttributes,
    IMFAttributes_Impl, IMFGetService, IMFGetService_Impl, IMFMediaBuffer, IMFMediaEvent,
    IMFMediaEventGenerator_Impl, IMFMediaEventQueue, IMFMediaSource, IMFMediaSource_Impl,
    IMFMediaSourceEx, IMFMediaSourceEx_Impl, IMFMediaStream, IMFMediaStream_Impl, IMFMediaStream2,
    IMFMediaStream2_Impl, IMFMediaType, IMFPresentationDescriptor, IMFSampleAllocatorControl,
    IMFSampleAllocatorControl_Impl, IMFStreamDescriptor,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEMediaSample, MENewStream, MESourcePaused,
    MESourceStarted, MESourceStopped, MEStreamPaused, MEStreamStarted, MEStreamStopped,
    MEUpdatedStream, MF_ATTRIBUTE_TYPE, MF_ATTRIBUTES_MATCH_TYPE,
    MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES, MF_DEVICESTREAM_FRAMESERVER_SHARED,
    MF_DEVICESTREAM_STREAM_CATEGORY, MF_DEVICESTREAM_STREAM_ID,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_E_INVALIDSTREAMNUMBER,
    MF_E_MEDIA_SOURCE_WRONGSTATE, MF_E_SHUTDOWN, MF_E_UNSUPPORTED_SERVICE,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_FRAME_RATE, MF_MT_FRAME_RATE_RANGE_MAX,
    MF_MT_FRAME_RATE_RANGE_MIN, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SAMPLE_SIZE, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
    MF_MT_VIDEO_CHROMA_SITING, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX,
    MF_STREAM_STATE, MF_STREAM_STATE_PAUSED, MF_STREAM_STATE_RUNNING, MF_STREAM_STATE_STOPPED,
    MFCreate2DMediaBuffer, MFCreateAttributes, MFCreateEventQueue, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreatePresentationDescriptor, MFCreateSample,
    MFCreateStreamDescriptor, MFFrameSourceTypes_Color, MFGetSystemTime, MFMEDIASOURCE_CAN_PAUSE,
    MFMEDIASOURCE_IS_LIVE, MFMediaType_Video, MFNominalRange_16_235,
    MFSampleAllocatorUsage, MFSampleAllocatorUsage_UsesCustomAllocator,
    MFSampleExtension_CleanPoint,
    MFSampleExtension_Token, MFVideoChromaSubsampling_MPEG2, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFVideoPrimaries_BT709, MFVideoTransFunc_709,
    MFVideoTransferMatrix_BT709,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, ResetEvent,
    SetEvent, SetWaitableTimer, TIMER_ALL_ACCESS, WaitForMultipleObjects,
};
use windows_core::{
    BOOL, ComObject, Error, GUID, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR, PWSTR, Ref,
    Result, implement,
};

use crate::dll_exports::{
    dec_active_objects, dec_server_locks, inc_active_objects, inc_server_locks,
};
use crate::shm::{
    ProducerState, VCamRingConsumer, resolve_default_ring_path, write_standby_nv12_strided,
};

pub const VCAM_FRIENDLY_NAME: &str = "GubCam Virtual Camera";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VideoFormat {
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
}

const DEFAULT_FORMAT: VideoFormat = VideoFormat {
    width: 1920,
    height: 1080,
    fps_num: 30,
    fps_den: 1,
};

const SUPPORTED_FORMATS: &[VideoFormat] = &[
    VideoFormat {
        width: 1920,
        height: 1080,
        fps_num: 30,
        fps_den: 1,
    },
    VideoFormat {
        width: 1280,
        height: 720,
        fps_num: 30,
        fps_den: 1,
    },
    VideoFormat {
        width: 1920,
        height: 1080,
        fps_num: 60,
        fps_den: 1,
    },
    VideoFormat {
        width: 1280,
        height: 720,
        fps_num: 60,
        fps_den: 1,
    },
    VideoFormat {
        width: 640,
        height: 360,
        fps_num: 30,
        fps_den: 1,
    },
];

/// Wrapper allowing free-threaded Media Foundation COM interfaces to be stored in `#[implement]` structs.
#[repr(transparent)]
#[derive(Clone)]
struct SendCom<T>(T);

// SAFETY: All wrapped objects are free-threaded Media Foundation primitives (attributes, event queue,
// descriptors, agile Rust COM objects) or guarded by a `Mutex`.
unsafe impl<T> Send for SendCom<T> {}
unsafe impl<T> Sync for SendCom<T> {}

#[cfg(test)]
static TEST_RING_PATH_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_ring_path_override(path: Option<PathBuf>) {
    if let Ok(mut guard) = TEST_RING_PATH_OVERRIDE.lock() {
        *guard = path;
    }
}

fn current_ring_path() -> PathBuf {
    #[cfg(test)]
    {
        if let Ok(guard) = TEST_RING_PATH_OVERRIDE.lock() {
            if let Some(ref path) = *guard {
                return path.clone();
            }
        }
    }
    resolve_default_ring_path(None)
}

#[inline]
fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

#[inline]
fn unpack_u64(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32)
}

#[inline]
fn ks_set_not_found() -> Error {
    Error::from_hresult(HRESULT(
        ((ERROR_SET_NOT_FOUND.0 & 0x0000_FFFF) | 0x8007_0000) as i32,
    ))
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// Lightweight Win32 lifecycle tracing visible in DebugView / attached debugger.
/// Never called per-frame after the first sample.
fn vcam_debug_log(msg: &str) {
    #[link(name = "kernel32")]
    extern "system" {
        fn OutputDebugStringW(lp_output_string: *const u16);
    }
    let wide = to_wide_null(&format!("[GubCamVCam] {msg}\n"));
    unsafe {
        OutputDebugStringW(wide.as_ptr());
    }
}

/// Resilient lazy wrapper over `VCamRingConsumer` so `VCamMediaSource::create()` never fails
/// permanently if `vcam_ring.shm` is temporarily unavailable or locked when FrameServer loads.
struct LazyRingConsumer {
    ring_path: PathBuf,
    inner: Mutex<Option<Arc<VCamRingConsumer>>>,
    last_attempt: Mutex<Option<Instant>>,
    active: AtomicBool,
    consumer_counted: AtomicBool,
    requested_fps_x100: std::sync::atomic::AtomicU32,
}

impl LazyRingConsumer {
    fn new(ring_path: PathBuf) -> Self {
        let initial = match VCamRingConsumer::open_or_create(&ring_path) {
            Ok(c) => {
                vcam_debug_log(&format!("SHM open ok: {}", ring_path.display()));
                Some(Arc::new(c))
            }
            Err(err) => {
                vcam_debug_log(&format!("SHM open err ({}): {err}", ring_path.display()));
                None
            }
        };
        Self {
            ring_path,
            inner: Mutex::new(initial),
            last_attempt: Mutex::new(Some(Instant::now())),
            active: AtomicBool::new(false),
            consumer_counted: AtomicBool::new(false),
            requested_fps_x100: std::sync::atomic::AtomicU32::new(3000),
        }
    }

    fn get_or_retry(&self) -> Option<Arc<VCamRingConsumer>> {
        if let Ok(guard) = self.inner.lock() {
            if let Some(ref c) = *guard {
                return Some(Arc::clone(c));
            }
        }
        let should_retry = self
            .last_attempt
            .lock()
            .map(|mut last| {
                if last.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                    *last = Some(Instant::now());
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if !should_retry {
            return None;
        }
        match VCamRingConsumer::open_or_create(&self.ring_path) {
            Ok(c) => {
                let c = Arc::new(c);
                let fps = self.requested_fps_x100.load(Ordering::Acquire);
                c.set_requested_fps_x100(fps);
                vcam_debug_log(&format!("SHM retry open ok: {}", self.ring_path.display()));
                if let Ok(mut guard) = self.inner.lock() {
                    if let Some(ref existing) = *guard {
                        return Some(Arc::clone(existing));
                    }
                    if self.active.load(Ordering::Acquire)
                        && !self.consumer_counted.swap(true, Ordering::AcqRel)
                    {
                        c.add_consumer();
                    }
                    *guard = Some(Arc::clone(&c));
                }
                Some(c)
            }
            Err(_) => None,
        }
    }

    fn add_consumer(&self) {
        self.active.store(true, Ordering::Release);
        if let Some(c) = self.get_or_retry() {
            if !self.consumer_counted.swap(true, Ordering::AcqRel) {
                c.add_consumer();
            }
        }
    }

    fn remove_consumer(&self) {
        self.active.store(false, Ordering::Release);
        if self.consumer_counted.swap(false, Ordering::AcqRel) {
            if let Ok(guard) = self.inner.lock() {
                if let Some(ref c) = *guard {
                    c.remove_consumer();
                }
            }
        }
    }

    fn set_requested_fps_x100(&self, fps_x100: u32) {
        self.requested_fps_x100.store(fps_x100, Ordering::Release);
        if let Ok(guard) = self.inner.lock() {
            if let Some(ref c) = *guard {
                c.set_requested_fps_x100(fps_x100);
            }
        }
    }

    fn read_latest_nv12_into(
        &self,
        dst_width: u32,
        dst_height: u32,
        dst_nv12: &mut [u8],
    ) -> (u64, ProducerState, bool) {
        self.read_latest_nv12_strided_into(dst_width, dst_height, dst_width as usize, dst_nv12)
    }

    fn read_latest_nv12_strided_into(
        &self,
        dst_width: u32,
        dst_height: u32,
        dst_stride: usize,
        dst_nv12: &mut [u8],
    ) -> (u64, ProducerState, bool) {
        if let Some(c) = self.get_or_retry() {
            c.read_latest_nv12_strided_into(dst_width, dst_height, dst_stride, dst_nv12)
        } else {
            write_standby_nv12_strided(dst_width, dst_height, dst_stride, dst_nv12, false);
            (0, ProducerState::Offline, false)
        }
    }
}

fn is_stream_selected(pd: Option<&IMFPresentationDescriptor>) -> bool {
    let Some(pd) = pd else {
        return true;
    };
    unsafe {
        let mut selected = BOOL(0);
        let mut sd: Option<IMFStreamDescriptor> = None;
        if pd
            .GetStreamDescriptorByIndex(0, &mut selected, &mut sd)
            .is_err()
        {
            return true;
        }
        selected.as_bool()
    }
}

fn create_nv12_media_type(fmt: VideoFormat) -> Result<IMFMediaType> {
    unsafe {
        let mt = MFCreateMediaType()?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(fmt.width, fmt.height))?;
        let fps = pack_u64(fmt.fps_num, fmt.fps_den);
        mt.SetUINT64(&MF_MT_FRAME_RATE, fps)?;
        mt.SetUINT64(&MF_MT_FRAME_RATE_RANGE_MIN, fps)?;
        mt.SetUINT64(&MF_MT_FRAME_RATE_RANGE_MAX, fps)?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mt.SetUINT32(&MF_MT_DEFAULT_STRIDE, fmt.width)?;
        mt.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
        mt.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        let sample_size = fmt.width * fmt.height * 3 / 2;
        mt.SetUINT32(&MF_MT_SAMPLE_SIZE, sample_size)?;
        let avg_bitrate = ((fmt.width as u64)
            * (fmt.height as u64)
            * 12
            * (fmt.fps_num as u64)
            / (fmt.fps_den as u64))
            .min(u32::MAX as u64) as u32;
        mt.SetUINT32(&MF_MT_AVG_BITRATE, avg_bitrate)?;
        mt.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        mt.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        mt.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        mt.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        mt.SetUINT32(
            &MF_MT_VIDEO_CHROMA_SITING,
            MFVideoChromaSubsampling_MPEG2.0 as u32,
        )?;
        Ok(mt)
    }
}

fn create_attributes(initial: u32) -> Result<IMFAttributes> {
    let mut attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut attrs, initial)? };
    attrs.ok_or_else(|| Error::from_hresult(E_POINTER))
}

fn extract_format_from_pd(pd: Option<&IMFPresentationDescriptor>) -> VideoFormat {
    let Some(pd) = pd else {
        return DEFAULT_FORMAT;
    };
    unsafe {
        let count = match pd.GetStreamDescriptorCount() {
            Ok(c) => c,
            Err(_) => return DEFAULT_FORMAT,
        };
        let mut fallback_fmt: Option<VideoFormat> = None;
        for i in 0..count {
            let mut selected = BOOL(0);
            let mut sd: Option<IMFStreamDescriptor> = None;
            if pd
                .GetStreamDescriptorByIndex(i, &mut selected, &mut sd)
                .is_err()
            {
                continue;
            }
            let Some(sd) = sd else { continue };
            let Ok(handler) = sd.GetMediaTypeHandler() else {
                continue;
            };
            let mt = handler
                .GetCurrentMediaType()
                .or_else(|_| handler.GetMediaTypeByIndex(0));
            let Ok(mt) = mt else { continue };

            let (w, h) = mt
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map(unpack_u64)
                .unwrap_or((DEFAULT_FORMAT.width, DEFAULT_FORMAT.height));
            let (fps_num, fps_den) = mt
                .GetUINT64(&MF_MT_FRAME_RATE)
                .map(unpack_u64)
                .unwrap_or((DEFAULT_FORMAT.fps_num, DEFAULT_FORMAT.fps_den));

            if w >= 2
                && h >= 2
                && w.is_multiple_of(2)
                && h.is_multiple_of(2)
                && fps_num > 0
                && fps_den > 0
            {
                let fmt = VideoFormat {
                    width: w,
                    height: h,
                    fps_num,
                    fps_den,
                };
                if selected.as_bool() {
                    return fmt;
                }
                if fallback_fmt.is_none() {
                    fallback_fmt = Some(fmt);
                }
            }
        }
        fallback_fmt.unwrap_or(DEFAULT_FORMAT)
    }
}

// ============================================================================
// VCamClassFactory
// ============================================================================

#[implement(IClassFactory)]
pub struct VCamClassFactory;

impl VCamClassFactory {
    pub fn new() -> Self {
        inc_active_objects();
        Self
    }
}

impl Default for VCamClassFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for VCamClassFactory {
    fn drop(&mut self) {
        dec_active_objects();
    }
}

impl IClassFactory_Impl for VCamClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if riid.is_null() || ppvobject.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        unsafe { *ppvobject = core::ptr::null_mut() };
        if !punkouter.is_null() {
            return Err(Error::from_hresult(CLASS_E_NOAGGREGATION));
        }

        let activate: IMFActivate = VCamActivate::new()?.into();
        unsafe { activate.query(riid, ppvobject).ok() }
    }

    fn LockServer(&self, flock: BOOL) -> Result<()> {
        if flock.as_bool() {
            inc_server_locks();
        } else {
            dec_server_locks();
        }
        Ok(())
    }
}

// ============================================================================
// VCamActivate
// ============================================================================

#[implement(IMFActivate)]
pub struct VCamActivate {
    attrs: SendCom<IMFAttributes>,
    source: Mutex<Option<SendCom<IMFMediaSourceEx>>>,
}

impl VCamActivate {
    pub fn new() -> Result<Self> {
        let attrs = create_attributes(8)?;
        let friendly = to_wide_null(VCAM_FRIENDLY_NAME);
        unsafe {
            attrs.SetString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, PCWSTR(friendly.as_ptr()))?;
            attrs.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
        }
        inc_active_objects();
        Ok(Self {
            attrs: SendCom(attrs),
            source: Mutex::new(None),
        })
    }
}

impl Drop for VCamActivate {
    fn drop(&mut self) {
        dec_active_objects();
    }
}

impl IMFActivate_Impl for VCamActivate_Impl {
    fn ActivateObject(&self, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> Result<()> {
        if riid.is_null() || ppv.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        unsafe { *ppv = core::ptr::null_mut() };

        let mut guard = self
            .source
            .lock()
            .map_err(|_| Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))?;
        let reusable = guard
            .as_ref()
            .filter(|existing| unsafe { existing.0.GetCharacteristics().is_ok() })
            .map(|existing| existing.0.clone());
        let source = if let Some(existing) = reusable {
            existing
        } else {
            let created: IMFMediaSourceEx = VCamMediaSource::create()?;
            *guard = Some(SendCom(created.clone()));
            created
        };
        drop(guard);

        unsafe { source.query(riid, ppv).ok() }
    }

    fn ShutdownObject(&self) -> Result<()> {
        let taken = self.source.lock().ok().and_then(|mut g| g.take());
        if let Some(source) = taken {
            unsafe {
                let _ = source.0.Shutdown();
            }
        }
        Ok(())
    }

    fn DetachObject(&self) -> Result<()> {
        if let Ok(mut guard) = self.source.lock() {
            guard.take();
        }
        Ok(())
    }
}

impl IMFAttributes_Impl for VCamActivate_Impl {
    fn GetItem(&self, guidkey: *const GUID, pvalue: *mut PROPVARIANT) -> Result<()> {
        unsafe {
            self.attrs
                .0
                .GetItem(guidkey, if pvalue.is_null() { None } else { Some(pvalue) })
        }
    }

    fn GetItemType(&self, guidkey: *const GUID) -> Result<MF_ATTRIBUTE_TYPE> {
        unsafe { self.attrs.0.GetItemType(guidkey) }
    }

    fn CompareItem(&self, guidkey: *const GUID, value: *const PROPVARIANT) -> Result<BOOL> {
        unsafe { self.attrs.0.CompareItem(guidkey, value) }
    }

    fn Compare(
        &self,
        ptheirs: Ref<IMFAttributes>,
        matchtype: MF_ATTRIBUTES_MATCH_TYPE,
    ) -> Result<BOOL> {
        unsafe { self.attrs.0.Compare(ptheirs.as_ref(), matchtype) }
    }

    fn GetUINT32(&self, guidkey: *const GUID) -> Result<u32> {
        unsafe { self.attrs.0.GetUINT32(guidkey) }
    }

    fn GetUINT64(&self, guidkey: *const GUID) -> Result<u64> {
        unsafe { self.attrs.0.GetUINT64(guidkey) }
    }

    fn GetDouble(&self, guidkey: *const GUID) -> Result<f64> {
        unsafe { self.attrs.0.GetDouble(guidkey) }
    }

    fn GetGUID(&self, guidkey: *const GUID) -> Result<GUID> {
        unsafe { self.attrs.0.GetGUID(guidkey) }
    }

    fn GetStringLength(&self, guidkey: *const GUID) -> Result<u32> {
        unsafe { self.attrs.0.GetStringLength(guidkey) }
    }

    fn GetString(
        &self,
        guidkey: *const GUID,
        pwszvalue: PWSTR,
        cchbufsize: u32,
        pcchlength: *mut u32,
    ) -> Result<()> {
        unsafe {
            let buf = if pwszvalue.0.is_null() || cchbufsize == 0 {
                &mut []
            } else {
                core::slice::from_raw_parts_mut(pwszvalue.0, cchbufsize as usize)
            };
            self.attrs.0.GetString(
                guidkey,
                buf,
                if pcchlength.is_null() {
                    None
                } else {
                    Some(pcchlength)
                },
            )
        }
    }

    fn GetAllocatedString(
        &self,
        guidkey: *const GUID,
        ppwszvalue: *mut PWSTR,
        pcchlength: *mut u32,
    ) -> Result<()> {
        unsafe { self.attrs.0.GetAllocatedString(guidkey, ppwszvalue, pcchlength) }
    }

    fn GetBlobSize(&self, guidkey: *const GUID) -> Result<u32> {
        unsafe { self.attrs.0.GetBlobSize(guidkey) }
    }

    fn GetBlob(
        &self,
        guidkey: *const GUID,
        pbuf: *mut u8,
        cbbufsize: u32,
        pcbblobsize: *mut u32,
    ) -> Result<()> {
        unsafe {
            let buf = if pbuf.is_null() || cbbufsize == 0 {
                &mut []
            } else {
                core::slice::from_raw_parts_mut(pbuf, cbbufsize as usize)
            };
            self.attrs.0.GetBlob(
                guidkey,
                buf,
                if pcbblobsize.is_null() {
                    None
                } else {
                    Some(pcbblobsize)
                },
            )
        }
    }

    fn GetAllocatedBlob(
        &self,
        guidkey: *const GUID,
        ppbuf: *mut *mut u8,
        pcbsize: *mut u32,
    ) -> Result<()> {
        unsafe { self.attrs.0.GetAllocatedBlob(guidkey, ppbuf, pcbsize) }
    }

    fn GetUnknown(
        &self,
        guidkey: *const GUID,
        riid: *const GUID,
        ppv: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if riid.is_null() || ppv.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        unsafe {
            *ppv = core::ptr::null_mut();
            let unk: IUnknown = self.attrs.0.GetUnknown(guidkey)?;
            unk.query(riid, ppv).ok()
        }
    }

    fn SetItem(&self, guidkey: *const GUID, value: *const PROPVARIANT) -> Result<()> {
        unsafe { self.attrs.0.SetItem(guidkey, value) }
    }

    fn DeleteItem(&self, guidkey: *const GUID) -> Result<()> {
        unsafe { self.attrs.0.DeleteItem(guidkey) }
    }

    fn DeleteAllItems(&self) -> Result<()> {
        unsafe { self.attrs.0.DeleteAllItems() }
    }

    fn SetUINT32(&self, guidkey: *const GUID, unvalue: u32) -> Result<()> {
        unsafe { self.attrs.0.SetUINT32(guidkey, unvalue) }
    }

    fn SetUINT64(&self, guidkey: *const GUID, unvalue: u64) -> Result<()> {
        unsafe { self.attrs.0.SetUINT64(guidkey, unvalue) }
    }

    fn SetDouble(&self, guidkey: *const GUID, fvalue: f64) -> Result<()> {
        unsafe { self.attrs.0.SetDouble(guidkey, fvalue) }
    }

    fn SetGUID(&self, guidkey: *const GUID, guidvalue: *const GUID) -> Result<()> {
        unsafe { self.attrs.0.SetGUID(guidkey, guidvalue) }
    }

    fn SetString(&self, guidkey: *const GUID, wszvalue: &PCWSTR) -> Result<()> {
        unsafe { self.attrs.0.SetString(guidkey, *wszvalue) }
    }

    fn SetBlob(&self, guidkey: *const GUID, pbuf: *const u8, cbbufsize: u32) -> Result<()> {
        unsafe {
            let slice = if pbuf.is_null() || cbbufsize == 0 {
                &[]
            } else {
                core::slice::from_raw_parts(pbuf, cbbufsize as usize)
            };
            self.attrs.0.SetBlob(guidkey, slice)
        }
    }

    fn SetUnknown(&self, guidkey: *const GUID, punknown: Ref<IUnknown>) -> Result<()> {
        unsafe { self.attrs.0.SetUnknown(guidkey, punknown.as_ref()) }
    }

    fn LockStore(&self) -> Result<()> {
        unsafe { self.attrs.0.LockStore() }
    }

    fn UnlockStore(&self) -> Result<()> {
        unsafe { self.attrs.0.UnlockStore() }
    }

    fn GetCount(&self) -> Result<u32> {
        unsafe { self.attrs.0.GetCount() }
    }

    fn GetItemByIndex(
        &self,
        unindex: u32,
        pguidkey: *mut GUID,
        pvalue: *mut PROPVARIANT,
    ) -> Result<()> {
        unsafe {
            self.attrs.0.GetItemByIndex(
                unindex,
                pguidkey,
                if pvalue.is_null() { None } else { Some(pvalue) },
            )
        }
    }

    fn CopyAllItems(&self, pdest: Ref<IMFAttributes>) -> Result<()> {
        unsafe { self.attrs.0.CopyAllItems(pdest.as_ref()) }
    }
}

// ============================================================================
// WakeEvent & WaitableTimer (instant-interruptible high-res pacer)
// ============================================================================

struct WakeEvent(HANDLE);

// SAFETY: Win32 Event handles are kernel objects safe to signal/wait across threads.
unsafe impl Send for WakeEvent {}
unsafe impl Sync for WakeEvent {}

impl WakeEvent {
    fn create_manual_reset() -> Result<Self> {
        let h = unsafe { CreateEventW(None, true, false, PCWSTR::null())? };
        Ok(Self(h))
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }

    fn reset(&self) {
        unsafe {
            let _ = ResetEvent(self.0);
        }
    }
}

impl Drop for WakeEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct WaitableTimer(HANDLE);

impl WaitableTimer {
    fn create_high_res() -> Option<Self> {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .or_else(|_| CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0))
        };
        handle.ok().map(Self)
    }

    /// Waits for `duration_100ns` OR until `stop_event` is signaled, whichever happens first.
    fn wait_100ns_or_stop(&self, duration_100ns: i64, stop_event: &WakeEvent) {
        if duration_100ns <= 0 {
            return;
        }
        let due_time = -duration_100ns;
        unsafe {
            if SetWaitableTimer(self.0, &due_time, 0, None, None, false).is_ok() {
                let handles = [self.0, stop_event.0];
                let _ = WaitForMultipleObjects(&handles, false, 200);
            } else {
                thread::sleep(Duration::from_nanos((duration_100ns as u64) * 100));
            }
        }
    }
}

impl Drop for WaitableTimer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// ============================================================================
// StreamController (cycle-free shared core between VCamMediaSource & VCamMediaStream)
// ============================================================================

struct StreamInnerState {
    stream_state: MF_STREAM_STATE,
    format: VideoFormat,
    pending_tokens: VecDeque<Option<SendCom<IUnknown>>>,
    shutdown: bool,
    generation: u64,
    resume_rebase: bool,
}

struct StreamController {
    stream_desc: SendCom<IMFStreamDescriptor>,
    event_queue: SendCom<IMFMediaEventQueue>,
    consumer: Arc<LazyRingConsumer>,
    consumer_registered: AtomicBool,
    state: Arc<(Mutex<StreamInnerState>, Condvar)>,
    stop_event: Arc<WakeEvent>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl StreamController {
    fn new(stream_desc: IMFStreamDescriptor, consumer: Arc<LazyRingConsumer>) -> Result<Self> {
        let event_queue = unsafe { MFCreateEventQueue()? };
        let stop_event = Arc::new(WakeEvent::create_manual_reset()?);
        Ok(Self {
            stream_desc: SendCom(stream_desc),
            event_queue: SendCom(event_queue),
            consumer,
            consumer_registered: AtomicBool::new(false),
            state: Arc::new((
                Mutex::new(StreamInnerState {
                    stream_state: MF_STREAM_STATE_STOPPED,
                    format: DEFAULT_FORMAT,
                    pending_tokens: VecDeque::new(),
                    shutdown: false,
                    generation: 0,
                    resume_rebase: false,
                }),
                Condvar::new(),
            )),
            stop_event,
            worker: Mutex::new(None),
        })
    }

    fn set_consumer_active(&self, active: bool) {
        if active {
            if self
                .consumer_registered
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                self.consumer.add_consumer();
            }
        } else if self.consumer_registered.swap(false, Ordering::AcqRel) {
            self.consumer.remove_consumer();
        }
    }

    fn is_shutdown(&self) -> bool {
        self.state.0.lock().map(|s| s.shutdown).unwrap_or(true)
    }

    fn update_current_media_type(&self, format: VideoFormat) {
        if let Ok(mt) = create_nv12_media_type(format) {
            unsafe {
                if let Ok(handler) = self.stream_desc.0.GetMediaTypeHandler() {
                    let _ = handler.SetCurrentMediaType(&mt);
                }
            }
        }
    }

    fn prepare_stopped(&self, format: VideoFormat) -> Result<()> {
        {
            let (lock, cvar) = &*self.state;
            let mut st = lock
                .lock()
                .map_err(|_| Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))?;
            if st.shutdown {
                return Err(Error::from_hresult(MF_E_SHUTDOWN));
            }
            st.format = format;
            st.stream_state = MF_STREAM_STATE_STOPPED;
            st.pending_tokens.clear();
            st.generation = st.generation.wrapping_add(1);
            cvar.notify_all();
        }
        self.stop_event.signal();
        self.join_worker();
        self.stop_event.reset();
        self.set_consumer_active(false);
        self.update_current_media_type(format);
        let fps_x100 = (format.fps_num as u64 * 100 / format.fps_den.max(1) as u64) as u32;
        self.consumer.set_requested_fps_x100(fps_x100);
        Ok(())
    }

    /// Stops any existing worker safely (bumping generation + signaling `stop_event` BEFORE
    /// `join_worker()`), then starts a fresh pacer for `format`.
    fn start(&self, format: VideoFormat) -> Result<()> {
        // 1. Signal any previous worker to exit BEFORE joining (prevents restart deadlock!).
        {
            let (lock, cvar) = &*self.state;
            let mut st = lock
                .lock()
                .map_err(|_| Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))?;
            if st.shutdown {
                return Err(Error::from_hresult(MF_E_SHUTDOWN));
            }
            st.stream_state = MF_STREAM_STATE_STOPPED;
            st.pending_tokens.clear();
            st.generation = st.generation.wrapping_add(1);
            cvar.notify_all();
        }
        self.stop_event.signal();
        self.join_worker();
        self.stop_event.reset();

        self.update_current_media_type(format);
        let fps_x100 = (format.fps_num as u64 * 100 / format.fps_den.max(1) as u64) as u32;
        self.consumer.set_requested_fps_x100(fps_x100);

        let generation = {
            let (lock, cvar) = &*self.state;
            let mut st = lock
                .lock()
                .map_err(|_| Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))?;
            if st.shutdown {
                return Err(Error::from_hresult(MF_E_SHUTDOWN));
            }
            st.format = format;
            st.stream_state = MF_STREAM_STATE_RUNNING;
            st.pending_tokens.clear();
            st.resume_rebase = false;
            cvar.notify_all();
            st.generation
        };

        self.set_consumer_active(true);

        let shared_state = Arc::clone(&self.state);
        let consumer = Arc::clone(&self.consumer);
        let event_queue = self.event_queue.clone();
        let stop_event = Arc::clone(&self.stop_event);
        let handle = thread::Builder::new()
            .name("gubcam-vcam-pacer".to_string())
            .spawn(move || pacer_loop(generation, shared_state, consumer, event_queue, stop_event))
            .map_err(|_| {
                self.set_consumer_active(false);
                Error::from_hresult(HRESULT(0x8000_4005_u32 as i32))
            })?;

        if let Ok(mut w) = self.worker.lock() {
            *w = Some(handle);
        }

        unsafe {
            let empty = PROPVARIANT::default();
            let _ = self.event_queue.0.QueueEventParamVar(
                MEStreamStarted.0 as u32,
                &GUID::zeroed(),
                S_OK,
                &empty,
            );
        }
        Ok(())
    }

    /// Handles `IMFMediaStream2::SetStreamState(MF_STREAM_STATE_RUNNING)`.
    /// Resumes smoothly from `PAUSED`, is idempotent when already `RUNNING`, or starts from `STOPPED`.
    fn set_running(&self) -> Result<()> {
        let action = {
            let (lock, cvar) = &*self.state;
            let mut st = lock
                .lock()
                .map_err(|_| Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))?;
            if st.shutdown {
                return Err(Error::from_hresult(MF_E_SHUTDOWN));
            }
            let has_worker = self
                .worker
                .lock()
                .map(|w| w.as_ref().is_some_and(|h| !h.is_finished()))
                .unwrap_or(false);
            match st.stream_state {
                MF_STREAM_STATE_RUNNING if has_worker => None,
                MF_STREAM_STATE_PAUSED if has_worker => {
                    st.stream_state = MF_STREAM_STATE_RUNNING;
                    st.resume_rebase = true;
                    cvar.notify_all();
                    Some(None) // resumed in-place
                }
                _ => Some(Some(st.format)), // needs fresh start
            }
        };

        match action {
            None => {
                self.set_consumer_active(true);
                Ok(())
            }
            Some(None) => {
                self.set_consumer_active(true);
                unsafe {
                    let empty = PROPVARIANT::default();
                    let _ = self.event_queue.0.QueueEventParamVar(
                        MEStreamStarted.0 as u32,
                        &GUID::zeroed(),
                        S_OK,
                        &empty,
                    );
                }
                Ok(())
            }
            Some(Some(fmt)) => self.start(fmt),
        }
    }

    fn pause(&self) -> Result<()> {
        let (lock, cvar) = &*self.state;
        {
            let mut st = lock
                .lock()
                .map_err(|_| Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))?;
            if st.shutdown {
                return Err(Error::from_hresult(MF_E_SHUTDOWN));
            }
            st.stream_state = MF_STREAM_STATE_PAUSED;
            cvar.notify_all();
        }
        unsafe {
            let empty = PROPVARIANT::default();
            let _ = self.event_queue.0.QueueEventParamVar(
                MEStreamPaused.0 as u32,
                &GUID::zeroed(),
                S_OK,
                &empty,
            );
        }
        Ok(())
    }

    fn stop(&self) {
        {
            let (lock, cvar) = &*self.state;
            if let Ok(mut st) = lock.lock() {
                st.stream_state = MF_STREAM_STATE_STOPPED;
                st.pending_tokens.clear();
                st.generation = st.generation.wrapping_add(1);
                cvar.notify_all();
            }
        }
        self.stop_event.signal();
        self.join_worker();
        self.set_consumer_active(false);
        unsafe {
            let empty = PROPVARIANT::default();
            let _ = self.event_queue.0.QueueEventParamVar(
                MEStreamStopped.0 as u32,
                &GUID::zeroed(),
                S_OK,
                &empty,
            );
        }
    }

    fn shutdown(&self) {
        {
            let (lock, cvar) = &*self.state;
            if let Ok(mut st) = lock.lock() {
                st.shutdown = true;
                st.stream_state = MF_STREAM_STATE_STOPPED;
                st.pending_tokens.clear();
                st.generation = st.generation.wrapping_add(1);
                cvar.notify_all();
            }
        }
        self.stop_event.signal();
        self.join_worker();
        self.set_consumer_active(false);
        unsafe {
            let _ = self.event_queue.0.Shutdown();
        }
    }

    fn join_worker(&self) {
        let handle = self.worker.lock().ok().and_then(|mut g| g.take());
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

impl Drop for StreamController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ============================================================================
// VCamMediaSource
// ============================================================================

#[implement(IMFMediaSourceEx, IMFGetService, IKsControl, IMFSampleAllocatorControl)]
pub struct VCamMediaSource {
    event_queue: SendCom<IMFMediaEventQueue>,
    source_attrs: SendCom<IMFAttributes>,
    stream_attrs: SendCom<IMFAttributes>,
    presentation_desc: SendCom<IMFPresentationDescriptor>,
    stream_ctrl: Arc<StreamController>,
    d3d_manager: Mutex<Option<SendCom<IUnknown>>>,
    shutdown: AtomicBool,
    stream_announced: AtomicBool,
}

impl VCamMediaSource {
    pub fn create() -> Result<IMFMediaSourceEx> {
        let ring_path = current_ring_path();
        vcam_debug_log(&format!("VCamMediaSource::create ring={}", ring_path.display()));
        let consumer = Arc::new(LazyRingConsumer::new(ring_path));

        let event_queue = unsafe { MFCreateEventQueue()? };

        let source_attrs = create_attributes(4)?;
        let friendly = to_wide_null(VCAM_FRIENDLY_NAME);
        unsafe {
            source_attrs.SetString(
                &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                PCWSTR(friendly.as_ptr()),
            )?;
            source_attrs.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
        }

        let stream_attrs = create_attributes(6)?;
        unsafe {
            stream_attrs.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
            stream_attrs.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
            stream_attrs.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
            stream_attrs.SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )?;
        }

        let mut media_types: Vec<Option<IMFMediaType>> =
            Vec::with_capacity(SUPPORTED_FORMATS.len());
        for &fmt in SUPPORTED_FORMATS {
            media_types.push(Some(create_nv12_media_type(fmt)?));
        }
        let default_mt = media_types[0]
            .clone()
            .ok_or_else(|| Error::from_hresult(E_POINTER))?;

        let stream_desc = unsafe { MFCreateStreamDescriptor(0, &media_types)? };
        unsafe {
            let handler = stream_desc.GetMediaTypeHandler()?;
            handler.SetCurrentMediaType(&default_mt)?;
            stream_desc.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
            stream_desc.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
            stream_desc.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
            stream_desc.SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )?;
        }

        let pd_streams = [Some(stream_desc.clone())];
        let presentation_desc = unsafe { MFCreatePresentationDescriptor(Some(&pd_streams))? };
        unsafe {
            presentation_desc.SelectStream(0)?;
        }

        let stream_ctrl = Arc::new(StreamController::new(stream_desc, consumer)?);

        inc_active_objects();
        let source_obj = ComObject::new(Self {
            event_queue: SendCom(event_queue),
            source_attrs: SendCom(source_attrs),
            stream_attrs: SendCom(stream_attrs),
            presentation_desc: SendCom(presentation_desc),
            stream_ctrl,
            d3d_manager: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            stream_announced: AtomicBool::new(false),
        });

        Ok(source_obj.into_interface())
    }
}

impl Drop for VCamMediaSource {
    fn drop(&mut self) {
        self.stream_ctrl.shutdown();
        dec_active_objects();
    }
}

impl IMFGetService_Impl for VCamMediaSource_Impl {
    fn GetService(
        &self,
        _guidservice: *const GUID,
        riid: *const GUID,
        ppvobject: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if riid.is_null() || ppvobject.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        unsafe { *ppvobject = core::ptr::null_mut() };
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }

        let requested = unsafe { *riid };
        if requested == IKsControl::IID
            || requested == IMFSampleAllocatorControl::IID
            || requested == IMFMediaSourceEx::IID
            || requested == IMFMediaSource::IID
        {
            let self_iface: IMFMediaSourceEx = self.to_interface();
            return unsafe { self_iface.query(riid, ppvobject).ok() };
        }
        Err(Error::from_hresult(MF_E_UNSUPPORTED_SERVICE))
    }
}

impl IMFSampleAllocatorControl_Impl for VCamMediaSource_Impl {
    fn SetDefaultAllocator(
        &self,
        dwoutputstreamid: u32,
        _pallocator: Ref<IUnknown>,
    ) -> Result<()> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        if dwoutputstreamid != 0 {
            return Err(Error::from_hresult(MF_E_INVALIDSTREAMNUMBER));
        }
        Ok(())
    }

    fn GetAllocatorUsage(
        &self,
        dwoutputstreamid: u32,
        pdwinputstreamid: *mut u32,
        peusage: *mut MFSampleAllocatorUsage,
    ) -> Result<()> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        if dwoutputstreamid != 0 {
            return Err(Error::from_hresult(MF_E_INVALIDSTREAMNUMBER));
        }
        if pdwinputstreamid.is_null() || peusage.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        unsafe {
            *pdwinputstreamid = 0;
            *peusage = MFSampleAllocatorUsage_UsesCustomAllocator;
        }
        Ok(())
    }
}

impl IKsControl_Impl for VCamMediaSource_Impl {
    fn KsProperty(
        &self,
        _property: *const KSIDENTIFIER,
        _propertylength: u32,
        _propertydata: *mut core::ffi::c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> Result<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(ks_set_not_found())
    }

    fn KsMethod(
        &self,
        _method: *const KSIDENTIFIER,
        _methodlength: u32,
        _methoddata: *mut core::ffi::c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> Result<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(ks_set_not_found())
    }

    fn KsEvent(
        &self,
        _event: *const KSIDENTIFIER,
        _eventlength: u32,
        _eventdata: *mut core::ffi::c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> Result<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(ks_set_not_found())
    }
}

impl IMFMediaSourceEx_Impl for VCamMediaSource_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        Ok(self.source_attrs.0.clone())
    }

    fn GetStreamAttributes(&self, dwstreamidentifier: u32) -> Result<IMFAttributes> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        if dwstreamidentifier != 0 {
            return Err(Error::from_hresult(MF_E_INVALIDSTREAMNUMBER));
        }
        Ok(self.stream_attrs.0.clone())
    }

    fn SetD3DManager(&self, pmanager: Ref<IUnknown>) -> Result<()> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        if let Ok(mut guard) = self.d3d_manager.lock() {
            *guard = pmanager.cloned().map(SendCom);
        }
        Ok(())
    }
}

impl IMFMediaSource_Impl for VCamMediaSource_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        Ok((MFMEDIASOURCE_IS_LIVE.0 | MFMEDIASOURCE_CAN_PAUSE.0) as u32)
    }

    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        unsafe { self.presentation_desc.0.Clone() }
    }

    fn Start(
        &self,
        ppresentationdescriptor: Ref<IMFPresentationDescriptor>,
        _pguidtimeformat: *const GUID,
        pvarstartposition: *const PROPVARIANT,
    ) -> Result<()> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }

        let fmt = extract_format_from_pd(ppresentationdescriptor.as_ref());
        let selected = is_stream_selected(ppresentationdescriptor.as_ref());
        vcam_debug_log(&format!(
            "Start {}x{}@{}/{} selected={selected}",
            fmt.width, fmt.height, fmt.fps_num, fmt.fps_den
        ));

        // Transition stream state BEFORE emitting MENewStream/MEUpdatedStream/MESourceStarted
        // so asynchronous FrameServer callbacks calling RequestSample() never see WRONGSTATE.
        if selected {
            self.stream_ctrl.start(fmt)?;
        } else {
            self.stream_ctrl.prepare_stopped(fmt)?;
        }

        let source_iface: IMFMediaSource = self.to_interface::<IMFMediaSourceEx>().into();
        let stream_com: IMFMediaStream2 =
            VCamMediaStream::new(source_iface, Arc::clone(&self.stream_ctrl)).into();
        let stream_iface: IMFMediaStream = stream_com.into();
        let stream_unk: IUnknown = stream_iface.cast()?;
        let is_first = !self.stream_announced.swap(true, Ordering::AcqRel);

        let stream_event_type = if is_first {
            MENewStream.0 as u32
        } else {
            MEUpdatedStream.0 as u32
        };
        unsafe {
            self.event_queue.0.QueueEventParamUnk(
                stream_event_type,
                &GUID::zeroed(),
                S_OK,
                Some(&stream_unk),
            )?;
            let empty = PROPVARIANT::default();
            let start_var = if pvarstartposition.is_null() {
                &empty
            } else {
                &*pvarstartposition
            };
            self.event_queue.0.QueueEventParamVar(
                MESourceStarted.0 as u32,
                &GUID::zeroed(),
                S_OK,
                start_var,
            )?;
        }
        Ok(())
    }

    fn Stop(&self) -> Result<()> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }

        vcam_debug_log("Stop");
        self.stream_ctrl.stop();

        unsafe {
            let empty = PROPVARIANT::default();
            self.event_queue.0.QueueEventParamVar(
                MESourceStopped.0 as u32,
                &GUID::zeroed(),
                S_OK,
                &empty,
            )?;
        }
        Ok(())
    }

    fn Pause(&self) -> Result<()> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        self.stream_ctrl.pause()?;
        unsafe {
            let empty = PROPVARIANT::default();
            self.event_queue.0.QueueEventParamVar(
                MESourcePaused.0 as u32,
                &GUID::zeroed(),
                S_OK,
                &empty,
            )?;
        }
        Ok(())
    }

    fn Shutdown(&self) -> Result<()> {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return Ok(());
        }

        vcam_debug_log("Shutdown");
        self.stream_ctrl.shutdown();
        if let Ok(mut d3d) = self.d3d_manager.lock() {
            d3d.take();
        }
        unsafe {
            let _ = self.event_queue.0.Shutdown();
        }
        Ok(())
    }
}

impl IMFMediaEventGenerator_Impl for VCamMediaSource_Impl {
    fn GetEvent(&self, dwflags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        unsafe { self.event_queue.0.GetEvent(dwflags.0) }
    }

    fn BeginGetEvent(
        &self,
        pcallback: Ref<IMFAsyncCallback>,
        punkstate: Ref<IUnknown>,
    ) -> Result<()> {
        unsafe {
            self.event_queue
                .0
                .BeginGetEvent(pcallback.as_ref(), punkstate.as_ref())
        }
    }

    fn EndGetEvent(&self, presult: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        unsafe { self.event_queue.0.EndGetEvent(presult.as_ref()) }
    }

    fn QueueEvent(
        &self,
        met: u32,
        guidextendedtype: *const GUID,
        hrstatus: HRESULT,
        pvvalue: *const PROPVARIANT,
    ) -> Result<()> {
        unsafe {
            let empty = PROPVARIANT::default();
            let val = if pvvalue.is_null() { &empty } else { &*pvvalue };
            self.event_queue
                .0
                .QueueEventParamVar(met, guidextendedtype, hrstatus, val)
        }
    }
}

// ============================================================================
// VCamMediaStream (lightweight COM facade over Arc<StreamController>)
// ============================================================================

#[implement(IMFMediaStream2, IKsControl)]
pub struct VCamMediaStream {
    source: SendCom<IMFMediaSource>,
    ctrl: Arc<StreamController>,
}

impl VCamMediaStream {
    fn new(source: IMFMediaSource, ctrl: Arc<StreamController>) -> Self {
        inc_active_objects();
        Self {
            source: SendCom(source),
            ctrl,
        }
    }
}

impl Drop for VCamMediaStream {
    fn drop(&mut self) {
        dec_active_objects();
    }
}

impl IMFMediaStream2_Impl for VCamMediaStream_Impl {
    fn SetStreamState(&self, value: MF_STREAM_STATE) -> Result<()> {
        if self.ctrl.is_shutdown() {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        vcam_debug_log(&format!("SetStreamState({})", value.0));
        match value {
            MF_STREAM_STATE_RUNNING => self.ctrl.set_running(),
            MF_STREAM_STATE_PAUSED => self.ctrl.pause(),
            MF_STREAM_STATE_STOPPED => {
                self.ctrl.stop();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        let st = self
            .ctrl
            .state
            .0
            .lock()
            .map_err(|_| Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))?;
        if st.shutdown {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        Ok(st.stream_state)
    }
}

impl IMFMediaStream_Impl for VCamMediaStream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        if self.ctrl.is_shutdown() {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        Ok(self.source.0.clone())
    }

    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        if self.ctrl.is_shutdown() {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        Ok(self.ctrl.stream_desc.0.clone())
    }

    fn RequestSample(&self, ptoken: Ref<IUnknown>) -> Result<()> {
        let (lock, cvar) = &*self.ctrl.state;
        let mut st = lock
            .lock()
            .map_err(|_| Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))?;
        if st.shutdown {
            return Err(Error::from_hresult(MF_E_SHUTDOWN));
        }
        if st.stream_state == MF_STREAM_STATE_STOPPED {
            return Err(Error::from_hresult(MF_E_MEDIA_SOURCE_WRONGSTATE));
        }
        st.pending_tokens.push_back(ptoken.cloned().map(SendCom));
        cvar.notify_one();
        Ok(())
    }
}

impl IMFMediaEventGenerator_Impl for VCamMediaStream_Impl {
    fn GetEvent(&self, dwflags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        unsafe { self.ctrl.event_queue.0.GetEvent(dwflags.0) }
    }

    fn BeginGetEvent(
        &self,
        pcallback: Ref<IMFAsyncCallback>,
        punkstate: Ref<IUnknown>,
    ) -> Result<()> {
        unsafe {
            self.ctrl
                .event_queue
                .0
                .BeginGetEvent(pcallback.as_ref(), punkstate.as_ref())
        }
    }

    fn EndGetEvent(&self, presult: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        unsafe { self.ctrl.event_queue.0.EndGetEvent(presult.as_ref()) }
    }

    fn QueueEvent(
        &self,
        met: u32,
        guidextendedtype: *const GUID,
        hrstatus: HRESULT,
        pvvalue: *const PROPVARIANT,
    ) -> Result<()> {
        unsafe {
            let empty = PROPVARIANT::default();
            let val = if pvvalue.is_null() { &empty } else { &*pvvalue };
            self.ctrl
                .event_queue
                .0
                .QueueEventParamVar(met, guidextendedtype, hrstatus, val)
        }
    }
}

impl IKsControl_Impl for VCamMediaStream_Impl {
    fn KsProperty(
        &self,
        _property: *const KSIDENTIFIER,
        _propertylength: u32,
        _propertydata: *mut core::ffi::c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> Result<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(ks_set_not_found())
    }

    fn KsMethod(
        &self,
        _method: *const KSIDENTIFIER,
        _methodlength: u32,
        _methoddata: *mut core::ffi::c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> Result<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(ks_set_not_found())
    }

    fn KsEvent(
        &self,
        _event: *const KSIDENTIFIER,
        _eventlength: u32,
        _eventdata: *mut core::ffi::c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> Result<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(ks_set_not_found())
    }
}

// ============================================================================
// Pacer loop & 2D NV12 IMFSample emitter
// ============================================================================

// MF time has a signed, environment-dependent origin. No previous sample is
// different from a previous sample at -1, especially on a negative clock.
fn next_sample_time(previous: Option<i64>, now: i64) -> i64 {
    previous.map_or(now, |last| now.max(last.saturating_add(1)))
}

#[test]
fn first_pts_uses_signed_clock_and_later_pts_are_monotonic() {
    for now in [-195_217_537_979, -1, 0, 123] {
        assert_eq!(next_sample_time(None, now), now);
        assert_eq!(next_sample_time(Some(now), now), now + 1);
        assert_eq!(next_sample_time(Some(now), now - 50), now + 1);
        assert_eq!(next_sample_time(Some(now), now + 123), now + 123);
    }
}

fn pacer_loop(
    generation: u64,
    shared_state: Arc<(Mutex<StreamInnerState>, Condvar)>,
    consumer: Arc<LazyRingConsumer>,
    event_queue: SendCom<IMFMediaEventQueue>,
    stop_event: Arc<WakeEvent>,
) {
    let timer = WaitableTimer::create_high_res();
    let mut next_deadline: Option<Instant> = None;
    let mut last_sample_time_100ns = None;
    let mut emitted_first = false;

    loop {
        let (token, format, rebased) = {
            let (lock, cvar) = &*shared_state;
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            loop {
                if st.shutdown
                    || st.generation != generation
                    || st.stream_state == MF_STREAM_STATE_STOPPED
                {
                    return;
                }
                if st.stream_state == MF_STREAM_STATE_RUNNING {
                    if let Some(tok) = st.pending_tokens.pop_front() {
                        let rebased = st.resume_rebase;
                        st.resume_rebase = false;
                        break (tok, st.format, rebased);
                    }
                }
                let wait_res = cvar.wait_timeout(st, Duration::from_millis(50));
                st = match wait_res {
                    Ok((g, _)) => g,
                    Err(_) => return,
                };
            }
        };

        let frame_duration_100ns =
            ((10_000_000u64 * format.fps_den as u64) / format.fps_num.max(1) as u64).max(10_000)
                as i64;
        let frame_duration = Duration::from_nanos((frame_duration_100ns as u64) * 100);

        // Pace subsequent frames while delivering the very first sample (or post-Pause sample)
        // immediately, and rebase after any stall so we never emit an unpaced burst.
        let now = Instant::now();
        if rebased {
            next_deadline = Some(now + frame_duration);
        } else if let Some(deadline) = next_deadline {
            if now < deadline {
                let remaining_100ns = ((deadline - now).as_nanos() / 100) as i64;
                if remaining_100ns > 5_000 {
                    if let Some(ref t) = timer {
                        t.wait_100ns_or_stop(remaining_100ns, &stop_event);
                    } else {
                        thread::sleep(Duration::from_nanos((remaining_100ns as u64) * 100));
                    }
                }
                let after = Instant::now();
                next_deadline = Some(if after > deadline + frame_duration * 2 {
                    after + frame_duration
                } else {
                    deadline + frame_duration
                });
            } else if now > deadline + frame_duration * 2 {
                // Consumer stalled or paused: rebase pacing to wall-clock instead of bursting.
                next_deadline = Some(now + frame_duration);
            } else {
                next_deadline = Some(deadline + frame_duration);
            }
        } else {
            next_deadline = Some(now + frame_duration);
        }

        // Re-check lifecycle before emitting sample.
        // If paused mid-wait, put the token back and stay alive for resume.
        let mut token_opt = Some(token);
        let paused_retry = match shared_state.0.lock() {
            Ok(mut st) => {
                if st.shutdown || st.generation != generation {
                    return;
                }
                if st.stream_state == MF_STREAM_STATE_PAUSED {
                    if let Some(tok) = token_opt.take() {
                        st.pending_tokens.push_front(tok);
                    }
                    true
                } else if st.stream_state == MF_STREAM_STATE_RUNNING {
                    false
                } else {
                    return;
                }
            }
            Err(_) => return,
        };
        if paused_retry {
            continue;
        }
        let Some(token) = token_opt else {
            continue;
        };

        let now_100ns = unsafe { MFGetSystemTime() };
        let sample_time_100ns = next_sample_time(last_sample_time_100ns, now_100ns);
        last_sample_time_100ns = Some(sample_time_100ns);

        let emit_res = emit_nv12_sample(
            &consumer,
            &event_queue.0,
            format,
            sample_time_100ns,
            frame_duration_100ns,
            token.as_ref().map(|t| &t.0),
        );
        if !emitted_first {
            emitted_first = true;
            match &emit_res {
                Ok(()) => vcam_debug_log(&format!(
                    "First sample emitted {}x{} pts={sample_time_100ns}",
                    format.width, format.height
                )),
                Err(err) => vcam_debug_log(&format!("First sample error: {err}")),
            }
        }
    }
}

fn fill_nv12_buffer(consumer: &LazyRingConsumer, format: VideoFormat) -> Result<IMFMediaBuffer> {
    let w = format.width;
    let h = format.height;
    let packed_len = w * h * 3 / 2;

    unsafe {
        // Prefer `MFCreate2DMediaBuffer` so downstream FrameServer/D3D11 consumers can use
        // `IMF2DBuffer` directly for NV12 planes; fall back to `MFCreateMemoryBuffer` if needed.
        if let Ok(buffer) = MFCreate2DMediaBuffer(w, h, MFVideoFormat_NV12.data1, false) {
            if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
                let mut scanline0: *mut u8 = core::ptr::null_mut();
                let mut pitch: i32 = 0;
                if buf2d.Lock2D(&mut scanline0, &mut pitch).is_ok() {
                    if !scanline0.is_null() && pitch >= w as i32 {
                        let stride = pitch as usize;
                        let total = stride * (h as usize) * 3 / 2;
                        let dst_slice = core::slice::from_raw_parts_mut(scanline0, total);
                        let _ = consumer.read_latest_nv12_strided_into(w, h, stride, dst_slice);
                        let _ = buf2d.Unlock2D();
                        let _ = buffer.SetCurrentLength(total as u32);
                        return Ok(buffer);
                    }
                    let _ = buf2d.Unlock2D();
                }
            }
        }

        let buffer = MFCreateMemoryBuffer(packed_len)?;
        let mut ptr: *mut u8 = core::ptr::null_mut();
        let mut max_len: u32 = 0;
        buffer.Lock(&mut ptr, Some(&mut max_len), None)?;
        let copy_len = (max_len as usize).min(packed_len as usize);
        if !ptr.is_null() && copy_len >= packed_len as usize {
            let dst_slice = core::slice::from_raw_parts_mut(ptr, packed_len as usize);
            let _ = consumer.read_latest_nv12_into(w, h, dst_slice);
        }
        let _ = buffer.Unlock();
        buffer.SetCurrentLength(packed_len)?;
        Ok(buffer)
    }
}

fn emit_nv12_sample(
    consumer: &LazyRingConsumer,
    event_queue: &IMFMediaEventQueue,
    format: VideoFormat,
    sample_time_100ns: i64,
    duration_100ns: i64,
    token: Option<&IUnknown>,
) -> Result<()> {
    let buffer = fill_nv12_buffer(consumer, format)?;
    unsafe {
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(sample_time_100ns)?;
        sample.SetSampleDuration(duration_100ns)?;
        sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
        if let Some(tok) = token {
            sample.SetUnknown(&MFSampleExtension_Token, tok)?;
        }

        let sample_unk: IUnknown = sample.cast()?;
        event_queue.QueueEventParamUnk(
            MEMediaSample.0 as u32,
            &GUID::zeroed(),
            S_OK,
            Some(&sample_unk),
        )?;
    }
    Ok(())
}
