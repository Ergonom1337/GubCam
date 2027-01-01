//! Event-driven WASAPI low-latency audio output with automatic Virtual Cable (VB-Cable / VAC /
//! VoiceMeeter / Steam Streaming) endpoint priority, MMCSS ("Pro Audio") scheduling, optional
//! Self-Monitoring, and safe null-sink fallback when no audio endpoint is available.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use core_audio::{AudioJitterBuffer, SAMPLE_RATE_HZ};

/// Priority tier of an active Windows audio render endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointKind {
    /// Highest priority: virtual audio cables (VB-Cable, VAC, VoiceMeeter, SAR, Steam Streaming).
    VirtualCable,
    /// Physical speakers / headphones / default output device.
    Speakers,
}

impl EndpointKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::VirtualCable => "Virtual Cable",
            Self::Speakers => "Speakers",
        }
    }

    pub fn priority(self) -> u8 {
        match self {
            Self::VirtualCable => 0,
            Self::Speakers => 1,
        }
    }
}

/// Metadata describing an active Windows audio render endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioEndpointInfo {
    pub id: String,
    pub name: String,
    pub kind: EndpointKind,
    pub is_default: bool,
}

/// Live telemetry snapshot for the active WASAPI audio output stream.
#[derive(Debug, Clone)]
pub struct AudioOutputStatus {
    #[allow(dead_code)]
    pub endpoint_id: Option<String>,
    pub endpoint_name: String,
    pub endpoint_kind: EndpointKind,
    pub latency_ms: f32,
    pub buffered_ms: f32,
    pub underruns: u64,
    pub active: bool,
    #[allow(dead_code)]
    pub error: Option<String>,
}

impl Default for AudioOutputStatus {
    fn default() -> Self {
        Self {
            endpoint_id: None,
            endpoint_name: "Initializing...".to_string(),
            endpoint_kind: EndpointKind::Speakers,
            latency_ms: 0.0,
            buffered_ms: 0.0,
            underruns: 0,
            active: false,
            error: None,
        }
    }
}

/// Returns true if `needle` appears as a standalone token (non-alphanumeric boundaries).
fn contains_word(haystack_lower: &str, needle_lower: &str) -> bool {
    let mut search_from = 0;
    while let Some(pos) = haystack_lower[search_from..].find(needle_lower) {
        let abs_start = search_from + pos;
        let abs_end = abs_start + needle_lower.len();
        let before_ok = haystack_lower[..abs_start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after_ok = haystack_lower[abs_end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        search_from = abs_end;
    }
    false
}

/// Classifies an endpoint friendly name into VirtualCable / Speakers.
pub fn classify_endpoint_name(name: &str) -> EndpointKind {
    let lower = name.to_ascii_lowercase();
    if lower.contains("cable input")
        || lower.contains("virtual audio cable")
        || lower.contains("voicemeeter")
        || lower.contains("synchronous audio router")
        || lower.contains("vb-audio")
        || lower.contains("steam streaming")
        || contains_word(&lower, "sar")
    {
        EndpointKind::VirtualCable
    } else {
        EndpointKind::Speakers
    }
}

/// Enumerates all active Windows audio render endpoints ordered by GubCam priority:
/// 1. `VirtualCable`
/// 2. `Speakers`
/// System default endpoint is sorted first within its tier.
pub fn enumerate_render_endpoints() -> Vec<AudioEndpointInfo> {
    #[cfg(target_os = "windows")]
    {
        win::enumerate_render_endpoints_win()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Shared control state passed to the primary and optional self-monitor audio threads.
struct SharedAudioState {
    jitter: Mutex<AudioJitterBuffer>,
    monitor_jitter: Mutex<AudioJitterBuffer>,
    status: Mutex<AudioOutputStatus>,
    selected_endpoint_id: Mutex<Option<String>>,
    primary_is_default_speakers: AtomicBool,
    self_monitor_enabled: AtomicBool,
    screen_mirror_active: AtomicBool,
    screen_audio_to_speakers: AtomicBool,
    reconfigure_primary: AtomicBool,
    reconfigure_monitor: AtomicBool,
    stop: AtomicBool,
}

/// Dedicated event-driven WASAPI audio output manager with optional secondary Self-Monitor output.
pub struct WasapiAudioOutput {
    shared: Arc<SharedAudioState>,
    primary_thread: Option<JoinHandle<()>>,
    monitor_thread: Option<JoinHandle<()>>,
}

impl WasapiAudioOutput {
    /// Creates and immediately starts the WASAPI render worker thread (and null-sink fallback).
    pub fn new() -> Self {
        let capacity_samples = SAMPLE_RATE_HZ as usize; // 1 second ring capacity
        let shared = Arc::new(SharedAudioState {
            jitter: Mutex::new(AudioJitterBuffer::new(capacity_samples, 30)),
            monitor_jitter: Mutex::new(AudioJitterBuffer::new(capacity_samples, 35)),
            status: Mutex::new(AudioOutputStatus::default()),
            selected_endpoint_id: Mutex::new(None),
            primary_is_default_speakers: AtomicBool::new(false),
            self_monitor_enabled: AtomicBool::new(false),
            screen_mirror_active: AtomicBool::new(false),
            screen_audio_to_speakers: AtomicBool::new(true),
            reconfigure_primary: AtomicBool::new(false),
            reconfigure_monitor: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });

        let primary_shared = shared.clone();
        let primary_thread = std::thread::Builder::new()
            .name("gubcam-wasapi-out".to_string())
            .spawn(move || run_primary_loop(primary_shared))
            .ok();

        let monitor_shared = shared.clone();
        let monitor_thread = std::thread::Builder::new()
            .name("gubcam-wasapi-mon".to_string())
            .spawn(move || run_monitor_loop(monitor_shared))
            .ok();

        Self {
            shared,
            primary_thread,
            monitor_thread,
        }
    }

    /// Pushes mono 48 kHz IEEE float samples in `[-1.0, 1.0]` into the output jitter buffer
    /// (and optionally the secondary self-monitor stream when enabled and distinct from primary).
    pub fn push_mono_unit(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        if let Ok(mut jb) = self.shared.jitter.lock() {
            jb.push_samples(samples);
        }
        if self.shared.self_monitor_enabled.load(Ordering::Relaxed)
            && !self
                .shared
                .primary_is_default_speakers
                .load(Ordering::Relaxed)
        {
            if let Ok(mut mon_jb) = self.shared.monitor_jitter.lock() {
                mon_jb.push_samples(samples);
            }
        }
    }

    /// Pushes mono 48 kHz IEEE float samples in `[-1.0, 1.0]` for **Screen Mirror** system audio.
    ///
    /// When `screen_audio_to_speakers` is enabled (the default), audio plays directly on PC
    /// speakers/headphones and is NEVER leaked into a Virtual Audio Cable (unless the
    /// user explicitly picked speakers as their primary device).
    pub fn push_screen_audio_mono_unit(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        if !self.shared.screen_audio_to_speakers.load(Ordering::Relaxed) {
            self.push_mono_unit(samples);
            return;
        }
        if self
            .shared
            .primary_is_default_speakers
            .load(Ordering::Relaxed)
        {
            if let Ok(mut jb) = self.shared.jitter.lock() {
                jb.push_samples(samples);
            }
        } else if let Ok(mut mon_jb) = self.shared.monitor_jitter.lock() {
            mon_jb.push_samples(samples);
        }
    }

    /// Updates whether the session is currently in `ScreenMirror` mode so the secondary PC
    /// speakers stream can spin up automatically for system audio playback.
    pub fn set_screen_mirror_active(&self, active: bool) {
        let prev = self
            .shared
            .screen_mirror_active
            .swap(active, Ordering::AcqRel);
        if prev != active {
            self.clear_buffers();
            self.shared
                .reconfigure_monitor
                .store(true, Ordering::Release);
        }
    }

    /// Routes `ScreenMirror` internal system audio directly to PC speakers/headphones.
    pub fn set_screen_audio_to_speakers(&self, enabled: bool) {
        let prev = self
            .shared
            .screen_audio_to_speakers
            .swap(enabled, Ordering::AcqRel);
        if !enabled {
            if let Ok(mut mon_jb) = self.shared.monitor_jitter.lock() {
                mon_jb.clear();
            }
        }
        if prev != enabled {
            self.shared
                .reconfigure_monitor
                .store(true, Ordering::Release);
        }
    }

    /// Clears queued audio samples from primary and self-monitor jitter buffers.
    pub fn clear_buffers(&self) {
        if let Ok(mut jb) = self.shared.jitter.lock() {
            jb.clear();
        }
        if let Ok(mut mon_jb) = self.shared.monitor_jitter.lock() {
            mon_jb.clear();
        }
    }

    /// Selects a specific render endpoint by ID, or `None` for automatic Virtual Cable priority.
    pub fn set_endpoint(&self, endpoint_id: Option<String>) {
        if let Ok(mut guard) = self.shared.selected_endpoint_id.lock() {
            *guard = endpoint_id;
        }
        self.shared
            .reconfigure_primary
            .store(true, Ordering::Release);
        self.shared
            .reconfigure_monitor
            .store(true, Ordering::Release);
    }

    /// Enables or disables secondary playback to the default speakers for self-monitoring.
    pub fn set_self_monitor(&self, enabled: bool) {
        let prev = self
            .shared
            .self_monitor_enabled
            .swap(enabled, Ordering::AcqRel);
        if !enabled {
            if let Ok(mut mon_jb) = self.shared.monitor_jitter.lock() {
                mon_jb.clear();
            }
        }
        if prev != enabled {
            self.shared
                .reconfigure_monitor
                .store(true, Ordering::Release);
        }
    }

    /// Triggers re-enumeration and re-selection of render endpoints.
    pub fn request_refresh(&self) {
        self.shared
            .reconfigure_primary
            .store(true, Ordering::Release);
        self.shared
            .reconfigure_monitor
            .store(true, Ordering::Release);
    }

    /// Returns the latest telemetry snapshot of the primary audio output.
    pub fn status(&self) -> AudioOutputStatus {
        self.shared
            .status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl Default for WasapiAudioOutput {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WasapiAudioOutput {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(h) = self.primary_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.monitor_thread.take() {
            let _ = h.join();
        }
    }
}

fn update_status(shared: &SharedAudioState, status: AudioOutputStatus) {
    if let Ok(mut guard) = shared.status.lock() {
        *guard = status;
    }
}

fn run_primary_loop(shared: Arc<SharedAudioState>) {
    #[cfg(target_os = "windows")]
    {
        win::run_primary_wasapi_loop(shared);
    }
    #[cfg(not(target_os = "windows"))]
    {
        run_null_sink_loop(&shared, Some("WASAPI is only available on Windows".to_string()));
    }
}

fn run_monitor_loop(shared: Arc<SharedAudioState>) {
    #[cfg(target_os = "windows")]
    {
        win::run_monitor_wasapi_loop(shared);
    }
    #[cfg(not(target_os = "windows"))]
    {
        while !shared.stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Timed 10 ms null-sink fallback so the jitter buffer stays drained and the app never panics
/// when no audio output device exists or initialization fails.
fn run_null_sink_loop(shared: &SharedAudioState, reason: Option<String>) {
    let mut drain_buf = vec![0.0f32; 480];
    let started = Instant::now();
    let max_dwell = Duration::from_secs(2);

    while !shared.stop.load(Ordering::Acquire)
        && !shared.reconfigure_primary.load(Ordering::Acquire)
        && started.elapsed() < max_dwell
    {
        let (buffered_ms, underruns) = match shared.jitter.try_lock() {
            Ok(mut jb) => {
                let _ = jb.pop_samples(&mut drain_buf);
                (jb.buffered_ms(), jb.underrun_count())
            }
            Err(_) => (0.0, 0),
        };
        update_status(
            shared,
            AudioOutputStatus {
                endpoint_id: None,
                endpoint_name: "Null Sink (No Output Device)".to_string(),
                endpoint_kind: EndpointKind::Speakers,
                latency_ms: buffered_ms,
                buffered_ms,
                underruns,
                active: false,
                error: reason.clone(),
            },
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "windows")]
mod win {
    use core::ffi::c_void;
    use core::ptr;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use core_audio::{AudioJitterBuffer, SAMPLE_RATE_HZ};
    use windows::core::{w, Interface, GUID, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, PROPERTYKEY, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WAIT_OBJECT_0,
    };
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
    };
    use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX, CLSCTX_ALL,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::System::Threading::{
        AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, WaitForSingleObject,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

    use super::{
        classify_endpoint_name, run_null_sink_loop, update_status, AudioEndpointInfo,
        AudioOutputStatus, EndpointKind, SharedAudioState,
    };

    const VT_LPWSTR: u16 = 31;
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
    const SPEAKER_FRONT_LEFT_RIGHT: u32 = 0x3;
    const BUFFER_DURATION_100NS: i64 = 200_000; // 20 ms
    const OUTPUT_CHANNELS: u16 = 2;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateEventW(
            lp_event_attributes: *const c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> HANDLE;
    }

    #[link(name = "ole32")]
    extern "system" {
        fn PropVariantClear(pvar: *mut RawPropVariant) -> HRESULT;
    }

    /// Minimal ABI-exact `PROPVARIANT` layout for reading `VT_LPWSTR` without needing the
    /// `Win32_System_Variant` crate feature.
    #[repr(C)]
    union RawPropVariantData {
        pwsz_val: *mut u16,
        #[cfg(target_pointer_width = "64")]
        _pad: [u64; 2],
        #[cfg(target_pointer_width = "32")]
        _pad: [u32; 2],
    }

    #[repr(C)]
    struct RawPropVariant {
        vt: u16,
        w_reserved1: u16,
        w_reserved2: u16,
        w_reserved3: u16,
        data: RawPropVariantData,
    }

    impl Default for RawPropVariant {
        fn default() -> Self {
            unsafe { core::mem::zeroed() }
        }
    }

    impl Drop for RawPropVariant {
        fn drop(&mut self) {
            unsafe {
                let _ = PropVariantClear(self);
            }
        }
    }

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init_mta() -> Result<Self, String> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(format!("CoInitializeEx failed: 0x{:08X}", hr.0))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct MmcssGuard(Option<HANDLE>);

    impl MmcssGuard {
        fn enter_pro_audio() -> Self {
            let mut task_index = 0u32;
            let handle =
                unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index).ok() };
            if handle.is_none() {
                tracing::debug!("AvSetMmThreadCharacteristicsW('Pro Audio') unavailable; continuing normally");
            }
            Self(handle)
        }
    }

    impl Drop for MmcssGuard {
        fn drop(&mut self) {
            if let Some(h) = self.0.take() {
                unsafe {
                    let _ = AvRevertMmThreadCharacteristics(h);
                }
            }
        }
    }

    /// Invokes `IMMDevice::Activate` (vtable slot 3) without requiring `Win32_System_Variant`.
    unsafe fn imm_device_activate<T: Interface>(
        device: &IMMDevice,
        clsctx: CLSCTX,
    ) -> windows::core::Result<T> {
        let raw_this = Interface::as_raw(device);
        let vtbl_ptr = *(raw_this as *const *const *const c_void);
        let activate_fn: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            CLSCTX,
            *const c_void,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*vtbl_ptr.add(3));
        let mut out_ptr: *mut c_void = ptr::null_mut();
        activate_fn(raw_this, &T::IID, clsctx, ptr::null(), &mut out_ptr).ok()?;
        Ok(T::from_raw(out_ptr))
    }

    /// Invokes `IPropertyStore::GetValue` (vtable slot 5) to read `PKEY_Device_FriendlyName`.
    unsafe fn read_friendly_name(store: &IPropertyStore) -> Option<String> {
        let raw_this = Interface::as_raw(store);
        let vtbl_ptr = *(raw_this as *const *const *const c_void);
        let get_value_fn: unsafe extern "system" fn(
            *mut c_void,
            *const PROPERTYKEY,
            *mut RawPropVariant,
        ) -> HRESULT = core::mem::transmute(*vtbl_ptr.add(5));

        let mut pv = RawPropVariant::default();
        let hr = get_value_fn(raw_this, &PKEY_Device_FriendlyName, &mut pv);
        if hr.is_err() || pv.vt != VT_LPWSTR {
            return None;
        }
        let ptr = pv.data.pwsz_val;
        if ptr.is_null() {
            return None;
        }
        PWSTR(ptr).to_string().ok()
    }

    unsafe fn get_device_id(device: &IMMDevice) -> Option<String> {
        let pwstr = device.GetId().ok()?;
        let id = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const c_void));
        id
    }

    unsafe fn get_default_render_id(enumerator: &IMMDeviceEnumerator) -> Option<String> {
        let dev = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        get_device_id(&dev)
    }

    pub fn enumerate_render_endpoints_win() -> Vec<AudioEndpointInfo> {
        let Ok(_com) = ComGuard::init_mta() else {
            return Vec::new();
        };

        let mut list = Vec::new();
        unsafe {
            let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return list;
            };
            let default_id = get_default_render_id(&enumerator);
            let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            else {
                return list;
            };
            let count = collection.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(dev) = collection.Item(i) else {
                    continue;
                };
                let Some(id) = get_device_id(&dev) else {
                    continue;
                };
                let name = dev
                    .OpenPropertyStore(STGM_READ)
                    .ok()
                    .and_then(|s| read_friendly_name(&s))
                    .unwrap_or_else(|| format!("Audio Output {}", i + 1));
                let kind = classify_endpoint_name(&name);
                let is_default = default_id.as_deref() == Some(id.as_str());
                list.push(AudioEndpointInfo {
                    id,
                    name,
                    kind,
                    is_default,
                });
            }
        }

        list.sort_by(|a, b| {
            a.kind
                .priority()
                .cmp(&b.kind.priority())
                .then_with(|| (!a.is_default).cmp(&!b.is_default))
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
        list
    }

    fn make_float_stereo_extensible() -> WAVEFORMATEXTENSIBLE {
        let block_align = OUTPUT_CHANNELS * 4; // 2ch * f32
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE,
                nChannels: OUTPUT_CHANNELS,
                nSamplesPerSec: SAMPLE_RATE_HZ,
                nAvgBytesPerSec: SAMPLE_RATE_HZ * block_align as u32,
                nBlockAlign: block_align,
                wBitsPerSample: 32,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: 32,
            },
            dwChannelMask: SPEAKER_FRONT_LEFT_RIGHT,
            SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        }
    }

    fn make_float_stereo_basic() -> WAVEFORMATEX {
        let block_align = OUTPUT_CHANNELS * 4;
        WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: OUTPUT_CHANNELS,
            nSamplesPerSec: SAMPLE_RATE_HZ,
            nAvgBytesPerSec: SAMPLE_RATE_HZ * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 0,
        }
    }

    unsafe fn open_device_by_id(
        enumerator: &IMMDeviceEnumerator,
        id: &str,
    ) -> windows::core::Result<IMMDevice> {
        let wide: Vec<u16> = id.encode_utf16().chain(core::iter::once(0)).collect();
        enumerator.GetDevice(PCWSTR::from_raw(wide.as_ptr()))
    }

    fn pick_primary_endpoint(
        preferred_id: Option<&str>,
        endpoints: &[AudioEndpointInfo],
    ) -> Option<AudioEndpointInfo> {
        if let Some(id) = preferred_id {
            if let Some(found) = endpoints.iter().find(|e| e.id == id) {
                return Some(found.clone());
            }
        }
        endpoints.first().cloned()
    }

    struct ActiveStream {
        audio_client: IAudioClient,
        render_client: IAudioRenderClient,
        event: HandleGuard,
        buffer_frames: u32,
        stream_latency_ms: f32,
    }

    unsafe fn open_wasapi_stream(device: &IMMDevice) -> Result<ActiveStream, String> {
        let mut audio_client: IAudioClient = imm_device_activate(device, CLSCTX_ALL)
            .map_err(|e| format!("IMMDevice::Activate(IAudioClient) failed: {e}"))?;

        let stream_flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

        let ext_fmt = make_float_stereo_extensible();
        let init_ext = audio_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            stream_flags,
            BUFFER_DURATION_100NS,
            0,
            &ext_fmt.Format as *const WAVEFORMATEX,
            None,
        );
        if let Err(ext_err) = init_ext {
            // WASAPI contract: never call Initialize() twice on a failed IAudioClient;
            // drop it and re-activate a fresh instance for the fallback format.
            drop(audio_client);
            audio_client = imm_device_activate(device, CLSCTX_ALL).map_err(|e| {
                format!("IMMDevice::Activate(IAudioClient fallback) failed (ext: {ext_err}): {e}")
            })?;
            let basic_fmt = make_float_stereo_basic();
            audio_client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    stream_flags,
                    BUFFER_DURATION_100NS,
                    0,
                    &basic_fmt as *const WAVEFORMATEX,
                    None,
                )
                .map_err(|basic_err| {
                    format!(
                        "IAudioClient::Initialize failed (ext: {ext_err}; basic: {basic_err})"
                    )
                })?;
        }

        let event_handle = CreateEventW(ptr::null(), 0, 0, ptr::null());
        if event_handle.is_invalid() {
            return Err("CreateEventW failed for WASAPI event handle".to_string());
        }
        let event = HandleGuard(event_handle);

        audio_client
            .SetEventHandle(event.0)
            .map_err(|e| format!("IAudioClient::SetEventHandle failed: {e}"))?;

        let buffer_frames = audio_client
            .GetBufferSize()
            .map_err(|e| format!("IAudioClient::GetBufferSize failed: {e}"))?;

        let stream_latency_100ns = audio_client.GetStreamLatency().unwrap_or(0);
        let stream_latency_ms = if stream_latency_100ns > 0 {
            stream_latency_100ns as f32 / 10_000.0
        } else {
            (buffer_frames as f32 / SAMPLE_RATE_HZ as f32) * 1000.0
        };

        let render_client: IAudioRenderClient = audio_client
            .GetService()
            .map_err(|e| format!("IAudioClient::GetService(IAudioRenderClient) failed: {e}"))?;

        // Pre-fill initial buffer with silence so start is click-free.
        if let Ok(ptr) = render_client.GetBuffer(buffer_frames) {
            let byte_len = buffer_frames as usize * OUTPUT_CHANNELS as usize * 4;
            ptr::write_bytes(ptr, 0, byte_len);
            let _ = render_client.ReleaseBuffer(buffer_frames, 0);
        }

        audio_client
            .Start()
            .map_err(|e| format!("IAudioClient::Start failed: {e}"))?;

        Ok(ActiveStream {
            audio_client,
            render_client,
            event,
            buffer_frames,
            stream_latency_ms,
        })
    }

    fn pump_audio_frames(
        stream: &ActiveStream,
        jitter: &Mutex<AudioJitterBuffer>,
        mono_scratch: &mut Vec<f32>,
    ) -> Result<(f32, u64), String> {
        unsafe {
            let padding = stream
                .audio_client
                .GetCurrentPadding()
                .map_err(|e| format!("GetCurrentPadding failed: {e}"))?;
            let available = stream.buffer_frames.saturating_sub(padding);
            let mut buffered_ms = 0.0f32;
            let mut underruns = 0u64;

            if available > 0 {
                let avail_usize = available as usize;
                if mono_scratch.len() < avail_usize {
                    mono_scratch.resize(avail_usize, 0.0);
                }

                let popped = match jitter.lock() {
                    Ok(mut jb) => {
                        let n = jb.pop_samples(&mut mono_scratch[..avail_usize]);
                        buffered_ms = jb.buffered_ms();
                        underruns = jb.underrun_count();
                        n
                    }
                    Err(_) => 0,
                };
                if popped < avail_usize {
                    mono_scratch[popped..avail_usize].fill(0.0);
                }

                let dst_ptr = stream
                    .render_client
                    .GetBuffer(available)
                    .map_err(|e| format!("GetBuffer failed: {e}"))?;
                let dst = core::slice::from_raw_parts_mut(
                    dst_ptr as *mut f32,
                    avail_usize * OUTPUT_CHANNELS as usize,
                );
                for (i, &s) in mono_scratch[..avail_usize].iter().enumerate() {
                    let clamped = s.clamp(-1.0, 1.0);
                    dst[i * 2] = clamped;
                    dst[i * 2 + 1] = clamped;
                }
                stream
                    .render_client
                    .ReleaseBuffer(available, 0)
                    .map_err(|e| format!("ReleaseBuffer failed: {e}"))?;
            } else if let Ok(jb) = jitter.try_lock() {
                buffered_ms = jb.buffered_ms();
                underruns = jb.underrun_count();
            }

            Ok((buffered_ms, underruns))
        }
    }

    pub fn run_primary_wasapi_loop(shared: Arc<SharedAudioState>) {
        let _mmcss = MmcssGuard::enter_pro_audio();
        let _com = match ComGuard::init_mta() {
            Ok(g) => g,
            Err(err) => {
                tracing::warn!(error = %err, "COM init failed on primary WASAPI thread; using null sink");
                run_null_sink_loop(&shared, Some(err));
                return;
            }
        };

        let mut mono_scratch = vec![0.0f32; 2048];

        while !shared.stop.load(Ordering::Acquire) {
            shared.reconfigure_primary.store(false, Ordering::Release);

            let endpoints = enumerate_render_endpoints_win();
            let preferred_id = shared
                .selected_endpoint_id
                .lock()
                .ok()
                .and_then(|g| g.clone());

            let Some(chosen) = pick_primary_endpoint(preferred_id.as_deref(), &endpoints) else {
                shared
                    .primary_is_default_speakers
                    .store(false, Ordering::Release);
                run_null_sink_loop(&shared, Some("No active Windows audio output device".to_string()));
                continue;
            };

            let is_default_speakers = chosen.kind == EndpointKind::Speakers && chosen.is_default;
            shared
                .primary_is_default_speakers
                .store(is_default_speakers, Ordering::Release);
            shared.reconfigure_monitor.store(true, Ordering::Release);

            let open_res: Result<ActiveStream, String> = unsafe {
                let enumerator = CoCreateInstance::<_, IMMDeviceEnumerator>(
                    &MMDeviceEnumerator,
                    None,
                    CLSCTX_ALL,
                )
                .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator) failed: {e}"));
                enumerator
                    .and_then(|e| {
                        open_device_by_id(&e, &chosen.id)
                            .map_err(|err| format!("GetDevice({}) failed: {err}", chosen.name))
                    })
                    .and_then(|dev| open_wasapi_stream(&dev))
            };

            let stream = match open_res {
                Ok(s) => s,
                Err(err) => {
                    tracing::warn!(endpoint = %chosen.name, error = %err, "WASAPI open failed; falling back to null sink");
                    run_null_sink_loop(&shared, Some(err));
                    continue;
                }
            };

            tracing::info!(
                endpoint = %chosen.name,
                kind = chosen.kind.label(),
                buffer_frames = stream.buffer_frames,
                stream_latency_ms = stream.stream_latency_ms,
                "WASAPI primary audio render stream started"
            );

            let mut last_status_update: Option<Instant> = None;
            let mut idle_timeouts: u32 = 0;

            while !shared.stop.load(Ordering::Acquire)
                && !shared.reconfigure_primary.load(Ordering::Acquire)
            {
                let wait = unsafe { WaitForSingleObject(stream.event.0, 50) };
                if wait == WAIT_OBJECT_0 {
                    idle_timeouts = 0;
                    match pump_audio_frames(&stream, &shared.jitter, &mut mono_scratch) {
                        Ok((buffered_ms, underruns)) => {
                            if last_status_update
                                .is_none_or(|t| t.elapsed() >= Duration::from_millis(40))
                            {
                                last_status_update = Some(Instant::now());
                                update_status(
                                    &shared,
                                    AudioOutputStatus {
                                        endpoint_id: Some(chosen.id.clone()),
                                        endpoint_name: chosen.name.clone(),
                                        endpoint_kind: chosen.kind,
                                        latency_ms: stream.stream_latency_ms + buffered_ms,
                                        buffered_ms,
                                        underruns,
                                        active: true,
                                        error: None,
                                    },
                                );
                            }
                        }
                        Err(err) => {
                            tracing::warn!(endpoint = %chosen.name, error = %err, "WASAPI render error; reconnecting");
                            update_status(
                                &shared,
                                AudioOutputStatus {
                                    endpoint_id: Some(chosen.id.clone()),
                                    endpoint_name: chosen.name.clone(),
                                    endpoint_kind: chosen.kind,
                                    latency_ms: 0.0,
                                    buffered_ms: 0.0,
                                    underruns: 0,
                                    active: false,
                                    error: Some(err),
                                },
                            );
                            std::thread::sleep(Duration::from_millis(250));
                            break;
                        }
                    }
                } else {
                    // Periodically probe GetCurrentPadding() to detect silent device invalidation.
                    idle_timeouts = idle_timeouts.saturating_add(1);
                    if idle_timeouts >= 5 {
                        idle_timeouts = 0;
                        if let Err(e) = unsafe { stream.audio_client.GetCurrentPadding() } {
                            tracing::warn!(endpoint = %chosen.name, error = %e, "WASAPI primary device invalidated during idle poll; reconnecting");
                            std::thread::sleep(Duration::from_millis(250));
                            break;
                        }
                    }
                }
            }

            unsafe {
                let _ = stream.audio_client.Stop();
            }
        }
    }

    /// Lightweight secondary WASAPI output to system default speakers for Self-Monitoring.
    /// Automatically skipped if the primary output IS already the default speakers to avoid
    /// double-loudness/echo.
    pub fn run_monitor_wasapi_loop(shared: Arc<SharedAudioState>) {
        let Ok(_com) = ComGuard::init_mta() else {
            while !shared.stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(50));
            }
            return;
        };

        let mut mono_scratch = vec![0.0f32; 2048];

        while !shared.stop.load(Ordering::Acquire) {
            shared.reconfigure_monitor.store(false, Ordering::Release);

            let want_speakers = shared.self_monitor_enabled.load(Ordering::Acquire)
                || (shared.screen_mirror_active.load(Ordering::Acquire)
                    && shared.screen_audio_to_speakers.load(Ordering::Acquire));
            if !want_speakers || shared.primary_is_default_speakers.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(60));
                continue;
            }

            let open_res: Result<(String, ActiveStream), String> = (|| unsafe {
                let enumerator = CoCreateInstance::<_, IMMDeviceEnumerator>(
                    &MMDeviceEnumerator,
                    None,
                    CLSCTX_ALL,
                )
                .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
                let default_dev = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok();
                let default_name = default_dev
                    .as_ref()
                    .and_then(|d| d.OpenPropertyStore(STGM_READ).ok())
                    .and_then(|s| read_friendly_name(&s));
                let default_is_physical = default_name
                    .as_deref()
                    .is_some_and(|n| classify_endpoint_name(n) == EndpointKind::Speakers);

                let (dev, name) = if let (Some(d), Some(n), true) =
                    (default_dev, default_name, default_is_physical)
                {
                    (d, n)
                } else {
                    let endpoints = enumerate_render_endpoints_win();
                    let fallback = endpoints
                        .iter()
                        .find(|e| e.kind == EndpointKind::Speakers)
                        .ok_or_else(|| "No physical speaker/headphone endpoint found".to_string())?;
                    let d = open_device_by_id(&enumerator, &fallback.id)
                        .map_err(|e| format!("GetDevice({}) failed: {e}", fallback.name))?;
                    (d, fallback.name.clone())
                };
                open_wasapi_stream(&dev).map(|s| (name, s))
            })();

            let (mon_name, stream) = match open_res {
                Ok(v) => v,
                Err(err) => {
                    tracing::debug!(error = %err, "Speakers/monitor stream unavailable");
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            };

            tracing::info!(endpoint = %mon_name, "WASAPI speakers/monitor stream started");

            let mut mon_idle_timeouts: u32 = 0;
            while !shared.stop.load(Ordering::Acquire)
                && !shared.reconfigure_monitor.load(Ordering::Acquire)
                && (shared.self_monitor_enabled.load(Ordering::Acquire)
                    || (shared.screen_mirror_active.load(Ordering::Acquire)
                        && shared.screen_audio_to_speakers.load(Ordering::Acquire)))
                && !shared.primary_is_default_speakers.load(Ordering::Acquire)
            {
                let wait = unsafe { WaitForSingleObject(stream.event.0, 50) };
                if wait == WAIT_OBJECT_0 {
                    mon_idle_timeouts = 0;
                    if pump_audio_frames(&stream, &shared.monitor_jitter, &mut mono_scratch)
                        .is_err()
                    {
                        std::thread::sleep(Duration::from_millis(250));
                        break;
                    }
                } else {
                    mon_idle_timeouts = mon_idle_timeouts.saturating_add(1);
                    if mon_idle_timeouts >= 5 {
                        mon_idle_timeouts = 0;
                        if unsafe { stream.audio_client.GetCurrentPadding() }.is_err() {
                            std::thread::sleep(Duration::from_millis(250));
                            break;
                        }
                    }
                }
            }

            unsafe {
                let _ = stream.audio_client.Stop();
            }
        }
    }
}
