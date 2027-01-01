//! File-backed memory-mapped triple-buffer shared memory IPC (`vcam_ring.shm`)
//! matching `PROTOCOL.md` §9.
//!
//! Layout (`37_328_896` bytes total):
//! - `0x0000_0000` (`4096 B`): `VCamSharedHeader` (`#[repr(C, align(64))]`)
//! - `0x0000_1000` (`12_441_600 B`): Slot 0 (`NV12`, up to `3840x2160`)
//! - `0x00BD_E000` (`12_441_600 B`): Slot 1 (`NV12`, up to `3840x2160`)
//! - `0x017B_B000` (`12_441_600 B`): Slot 2 (`NV12`, up to `3840x2160`)
//!
//! Synchronization invariants:
//! - Every mutable field in `VCamSharedHeader` and `VCamSlotMeta` is atomic, so
//!   shared memory is accessed exclusively through `&VCamSharedHeader` (zero `&mut`
//!   aliasing UB across threads or processes).
//! - Each slot uses a true seqlock on `slot.frame_seq`:
//!   - `0` = empty
//!   - odd (`seq & 1 == 1`) = writer actively writing pixel payload & metadata
//!   - even (`seq & 1 == 0 && seq > 0`) = committed immutable snapshot (`seq >> 1`)
//! - `reading_slot_mask` packs three independent 8-bit reader refcounts (one byte per
//!   slot, bits `0..8`, `8..16`, `16..24`), so multiple concurrent consumers (e.g.
//!   Discord + OBS) never clobber each other's read protection.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering, fence};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileSizeEx, OPEN_ALWAYS, SetEndOfFile, SetFilePointerEx,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows_core::{PCWSTR, w};

pub const VCAM_REG_SUBKEY: &str = "SOFTWARE\\GubCam\\VCam";
pub const SHM_MAGIC: u32 = 0x4743_564D; // "GCVM"
pub const SHM_VERSION: u32 = 1;
pub const MAX_FRAME_WIDTH: u32 = 3840;
pub const MAX_FRAME_HEIGHT: u32 = 2160;
pub const MAX_FRAME_DIM: u32 = 3840;
pub const SLOT_BYTE_CAPACITY: usize = 12_441_600; // 3840 * 2160 * 3 / 2
pub const HEADER_REGION_BYTES: usize = 4096;
pub const SLOT_COUNT: usize = 3;
pub const RING_TOTAL_BYTES: usize = HEADER_REGION_BYTES + SLOT_BYTE_CAPACITY * SLOT_COUNT; // 37_328_896

pub const HEARTBEAT_TIMEOUT_MS: u64 = 1500;
const COLOR_MATRIX_BT709: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ProducerState {
    Offline = 0,
    Streaming = 1,
    PrivacyShield = 2,
    Frozen = 3,
}

impl ProducerState {
    #[inline]
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Streaming,
            2 => Self::PrivacyShield,
            3 => Self::Frozen,
            _ => Self::Offline,
        }
    }
}

/// Per-slot metadata (64 bytes, one cache line) per `PROTOCOL.md` §9.2.
///
/// All fields use atomics of identical size and alignment to the plain integer types
/// in `PROTOCOL.md` §9.2 to guarantee data-race-free cross-process/cross-thread access.
#[repr(C, align(64))]
pub struct VCamSlotMeta {
    pub frame_seq: AtomicU64,
    pub timestamp_100ns: AtomicI64,
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub stride_y: AtomicU32,
    pub stride_uv: AtomicU32,
    pub offset_uv: AtomicU32,
    pub color_matrix: AtomicU32,
    pub reserved: [u8; 20],
}

/// Shared memory ring header per `PROTOCOL.md` §9.2.
#[repr(C, align(64))]
pub struct VCamSharedHeader {
    // --- Cache Line 0: Constants and consumer state ---
    pub magic: AtomicU32,
    pub version: AtomicU32,
    pub max_width: AtomicU32,
    pub max_height: AtomicU32,
    pub slot_byte_capacity: AtomicU32,
    pub active_consumers: AtomicU32,
    pub requested_fps_x100: AtomicU32,
    pub _pad_cl0: u32,
    /// Approximate Unix epoch (seconds) of the Windows boot that last initialized this ring.
    /// Used to clear stale `active_consumers` / `reading_slot_mask` / `producer_state` after reboot.
    pub boot_epoch_sec: AtomicU64,
    pub reserved_cl0: [u8; 24],

    // --- Cache Line 1: Producer state ---
    pub producer_pid: AtomicU32,
    pub producer_state: AtomicU32,
    pub producer_heartbeat_ms: AtomicU64,
    pub published_seq: AtomicU64,
    pub latest_slot_idx: AtomicU32,
    /// Packed 8-bit active-reader refcounts for slots 0, 1, 2 (bits `0..8`, `8..16`, `16..24`).
    pub reading_slot_mask: AtomicU32,
    pub reserved_cl1: [u8; 32],

    // --- Cache Lines 2..4: Slot metadata ---
    pub slots: [VCamSlotMeta; SLOT_COUNT],
}

const _: () = {
    assert!(core::mem::size_of::<VCamSlotMeta>() == 64);
    assert!(core::mem::align_of::<VCamSlotMeta>() == 64);
    assert!(core::mem::size_of::<VCamSharedHeader>() == 320);
    assert!(core::mem::align_of::<VCamSharedHeader>() == 64);
    assert!(core::mem::size_of::<VCamSharedHeader>() <= HEADER_REGION_BYTES);
    assert!(RING_TOTAL_BYTES == 37_328_896);
    assert!(core::mem::offset_of!(VCamSharedHeader, producer_pid) == 64);
    assert!(core::mem::offset_of!(VCamSharedHeader, slots) == 128);
};

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(core::iter::once(0)).collect()
}

/// Read-only check of `HKLM\SOFTWARE\GubCam\VCam` value `"RingPath"`.
/// If absent: `portable_data_dir.map(|d| d.join("vcam_ring.shm"))` else
/// `std::env::temp_dir().join("gubcam_vcam_ring.shm")`.
///
/// NEVER writes to the registry.
pub fn resolve_default_ring_path(portable_data_dir: Option<&Path>) -> PathBuf {
    if let Some(reg_path) = read_ring_path_from_hklm() {
        return reg_path;
    }
    if let Some(dir) = portable_data_dir {
        dir.join("vcam_ring.shm")
    } else {
        std::env::temp_dir().join("gubcam_vcam_ring.shm")
    }
}

fn read_ring_path_from_hklm() -> Option<PathBuf> {
    let mut byte_len: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\GubCam\\VCam"),
            w!("RingPath"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut byte_len),
        )
    };
    if status != ERROR_SUCCESS || !(2..=32 * 1024).contains(&byte_len) {
        return None;
    }

    let word_len = (byte_len as usize).div_ceil(2);
    let mut buf = vec![0u16; word_len];
    let mut actual_bytes = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\GubCam\\VCam"),
            w!("RingPath"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut actual_bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let actual_words = (actual_bytes as usize) / 2;
    let end = buf[..actual_words.min(buf.len())]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(actual_words.min(buf.len()));
    let s = String::from_utf16_lossy(&buf[..end]);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Decrements an `AtomicU32` counter saturating at 0.
fn saturating_dec_u32(counter: &AtomicU32) -> u32 {
    let mut current = counter.load(Ordering::Acquire);
    loop {
        if current == 0 {
            return 0;
        }
        match counter.compare_exchange_weak(
            current,
            current - 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return current - 1,
            Err(actual) => current = actual,
        }
    }
}

/// Returns the active reader count for `slot_idx` stored in byte `slot_idx` of `mask`.
#[inline]
fn slot_reader_count(mask: u32, slot_idx: u32) -> u32 {
    (mask >> (slot_idx * 8)) & 0xFF
}

/// RAII guard that increments the 8-bit reader refcount for `slot_idx` in `reading_slot_mask`
/// and decrements it on drop.
struct SlotReaderGuard<'a> {
    mask: &'a AtomicU32,
    slot_idx: u32,
}

impl<'a> SlotReaderGuard<'a> {
    fn acquire(mask: &'a AtomicU32, slot_idx: u32) -> Self {
        let shift = slot_idx * 8;
        let byte_mask = 0xFFu32 << shift;
        let mut cur = mask.load(Ordering::Acquire);
        loop {
            let count = (cur & byte_mask) >> shift;
            if count >= 0xFE {
                // Saturated; still return guard without overflowing into adjacent slot byte.
                break;
            }
            let next = (cur & !byte_mask) | ((count + 1) << shift);
            match mask.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
        Self { mask, slot_idx }
    }
}

impl Drop for SlotReaderGuard<'_> {
    fn drop(&mut self) {
        let shift = self.slot_idx * 8;
        let byte_mask = 0xFFu32 << shift;
        let mut cur = self.mask.load(Ordering::Acquire);
        loop {
            let count = (cur & byte_mask) >> shift;
            if count == 0 {
                break;
            }
            let next = (cur & !byte_mask) | ((count - 1) << shift);
            match self
                .mask
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }
}

struct SharedRegion {
    file: HANDLE,
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    path: PathBuf,
}

// SAFETY: File mapping views remain valid across threads until `Drop` unmaps and closes handles.
// All header coordination uses atomics, and slot payloads follow the seqlock triple-buffer protocol.
unsafe impl Send for SharedRegion {}
unsafe impl Sync for SharedRegion {}

impl SharedRegion {
    fn open_or_create(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }

        let wide = to_wide_null(path.as_os_str());
        let file = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|e| format!("CreateFileW({}) failed: {e}", path.display()))?;

        let mut file_size: i64 = 0;
        let size_res = unsafe { GetFileSizeEx(file, &mut file_size) };
        if let Err(e) = size_res {
            unsafe {
                let _ = CloseHandle(file);
            }
            return Err(format!("GetFileSizeEx({}) failed: {e}", path.display()));
        }

        if file_size < RING_TOTAL_BYTES as i64 {
            let extend_res = unsafe {
                SetFilePointerEx(file, RING_TOTAL_BYTES as i64, None, FILE_BEGIN)
                    .and_then(|()| SetEndOfFile(file))
            };
            if let Err(e) = extend_res {
                unsafe {
                    let _ = CloseHandle(file);
                }
                return Err(format!(
                    "Failed to resize shared ring file {} to {} bytes: {e}",
                    path.display(),
                    RING_TOTAL_BYTES
                ));
            }
        }

        let max_high = (RING_TOTAL_BYTES >> 32) as u32;
        let max_low = (RING_TOTAL_BYTES & 0xFFFF_FFFF) as u32;
        let mapping = unsafe {
            CreateFileMappingW(
                file,
                None,
                PAGE_READWRITE,
                max_high,
                max_low,
                PCWSTR::null(),
            )
        };
        let mapping = match mapping {
            Ok(h) => h,
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(file);
                }
                return Err(format!("CreateFileMappingW({}) failed: {e}", path.display()));
            }
        };

        let view =
            unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, RING_TOTAL_BYTES) };
        if view.Value.is_null() {
            unsafe {
                let _ = CloseHandle(mapping);
                let _ = CloseHandle(file);
            }
            return Err(format!("MapViewOfFile({}) returned null", path.display()));
        }

        let region = Self {
            file,
            mapping,
            view,
            path: path.to_path_buf(),
        };
        region.ensure_initialized();
        Ok(region)
    }

    #[inline]
    fn base_ptr(&self) -> *mut u8 {
        self.view.Value.cast::<u8>()
    }

    #[inline]
    fn header(&self) -> &VCamSharedHeader {
        // SAFETY: Mapping is at least `RING_TOTAL_BYTES` bytes and page-aligned (64-byte aligned).
        // All mutable fields inside `VCamSharedHeader` are atomic.
        unsafe { &*self.base_ptr().cast::<VCamSharedHeader>() }
    }

    #[inline]
    fn slot_ptr(&self, slot_idx: u32) -> *mut u8 {
        debug_assert!((slot_idx as usize) < SLOT_COUNT);
        let offset = HEADER_REGION_BYTES + (slot_idx as usize % SLOT_COUNT) * SLOT_BYTE_CAPACITY;
        unsafe { self.base_ptr().add(offset) }
    }

    fn ensure_initialized(&self) {
        let header = self.header();
        let cur_boot = current_boot_epoch_sec();
        let reset_volatile_state = || {
            header.active_consumers.store(0, Ordering::Release);
            header.producer_pid.store(0, Ordering::Release);
            header
                .producer_state
                .store(ProducerState::Offline as u32, Ordering::Release);
            header.producer_heartbeat_ms.store(0, Ordering::Release);
            header.published_seq.store(0, Ordering::Release);
            header.latest_slot_idx.store(0, Ordering::Release);
            header.reading_slot_mask.store(0, Ordering::Release);
            for slot in &header.slots {
                slot.frame_seq.store(0, Ordering::Release);
            }
        };

        if header.magic.load(Ordering::Acquire) == SHM_MAGIC {
            let _ = header.requested_fps_x100.compare_exchange(
                0,
                3000,
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
            let stored_boot = header.boot_epoch_sec.load(Ordering::Acquire);
            if stored_boot == 0 {
                if header
                    .boot_epoch_sec
                    .compare_exchange(0, cur_boot, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    let now_ms = unsafe { GetTickCount64() };
                    let hb = header.producer_heartbeat_ms.load(Ordering::Acquire);
                    if hb > now_ms {
                        reset_volatile_state();
                    }
                }
            } else if cur_boot > 0 && cur_boot.abs_diff(stored_boot) > 60 {
                if header
                    .boot_epoch_sec
                    .compare_exchange(stored_boot, cur_boot, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    reset_volatile_state();
                }
            }
            return;
        }

        const INIT_IN_PROGRESS: u32 = u32::MAX;
        match header.magic.compare_exchange(
            0,
            INIT_IN_PROGRESS,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                header.version.store(SHM_VERSION, Ordering::Relaxed);
                header.max_width.store(MAX_FRAME_WIDTH, Ordering::Relaxed);
                header.max_height.store(MAX_FRAME_HEIGHT, Ordering::Relaxed);
                header
                    .slot_byte_capacity
                    .store(SLOT_BYTE_CAPACITY as u32, Ordering::Relaxed);
                header.active_consumers.store(0, Ordering::Relaxed);
                header.requested_fps_x100.store(3000, Ordering::Relaxed);
                header.boot_epoch_sec.store(cur_boot, Ordering::Relaxed);
                header.producer_pid.store(0, Ordering::Relaxed);
                header
                    .producer_state
                    .store(ProducerState::Offline as u32, Ordering::Relaxed);
                header.producer_heartbeat_ms.store(0, Ordering::Relaxed);
                header.published_seq.store(0, Ordering::Relaxed);
                header.latest_slot_idx.store(0, Ordering::Relaxed);
                header.reading_slot_mask.store(0, Ordering::Relaxed);
                for slot in &header.slots {
                    slot.frame_seq.store(0, Ordering::Relaxed);
                    slot.timestamp_100ns.store(0, Ordering::Relaxed);
                    slot.width.store(0, Ordering::Relaxed);
                    slot.height.store(0, Ordering::Relaxed);
                    slot.stride_y.store(0, Ordering::Relaxed);
                    slot.stride_uv.store(0, Ordering::Relaxed);
                    slot.offset_uv.store(0, Ordering::Relaxed);
                    slot.color_matrix
                        .store(COLOR_MATRIX_BT709, Ordering::Relaxed);
                }
                header.magic.store(SHM_MAGIC, Ordering::Release);
            }
            Err(cur) if cur == INIT_IN_PROGRESS => {
                for _ in 0..10_000 {
                    if header.magic.load(Ordering::Acquire) == SHM_MAGIC {
                        break;
                    }
                    core::hint::spin_loop();
                }
            }
            Err(_) => {
                header.version.store(SHM_VERSION, Ordering::Relaxed);
                header.max_width.store(MAX_FRAME_WIDTH, Ordering::Relaxed);
                header.max_height.store(MAX_FRAME_HEIGHT, Ordering::Relaxed);
                header
                    .slot_byte_capacity
                    .store(SLOT_BYTE_CAPACITY as u32, Ordering::Relaxed);
                header.requested_fps_x100.store(3000, Ordering::Relaxed);
                header.boot_epoch_sec.store(cur_boot, Ordering::Relaxed);
                header.magic.store(SHM_MAGIC, Ordering::Release);
            }
        }
    }
}

fn current_boot_epoch_sec() -> u64 {
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let uptime_ms = unsafe { GetTickCount64() };
    unix_ms.saturating_sub(uptime_ms) / 1000
}

impl Drop for SharedRegion {
    fn drop(&mut self) {
        unsafe {
            if !self.view.Value.is_null() {
                let _ = UnmapViewOfFile(self.view);
            }
            let _ = CloseHandle(self.mapping);
            let _ = CloseHandle(self.file);
        }
    }
}

/// Producer handle used by `windows-app` to publish frames into `vcam_ring.shm`.
pub struct VCamRingProducer {
    region: SharedRegion,
    next_seq: u64,
}

impl VCamRingProducer {
    pub fn open_or_create(path: &Path) -> Result<Self, String> {
        let region = SharedRegion::open_or_create(path)?;
        let header = region.header();
        let pid = unsafe { GetCurrentProcessId() };
        header.producer_pid.store(pid, Ordering::Release);
        let existing_seq = header.published_seq.load(Ordering::Acquire);
        Ok(Self {
            region,
            next_seq: existing_seq,
        })
    }

    pub fn path(&self) -> &Path {
        &self.region.path
    }

    pub fn active_consumers(&self) -> u32 {
        self.region.header().active_consumers.load(Ordering::Acquire)
    }

    /// Increments the shared `active_consumers` counter by 1 (safe with concurrent OS consumers).
    pub fn add_simulated_consumer(&self) -> u32 {
        self.region
            .header()
            .active_consumers
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }

    /// Decrements the shared `active_consumers` counter by 1, saturating at 0.
    pub fn remove_simulated_consumer(&self) -> u32 {
        saturating_dec_u32(&self.region.header().active_consumers)
    }

    pub fn published_frames(&self) -> u64 {
        self.region.header().published_seq.load(Ordering::Acquire)
    }

    pub fn set_state(&self, state: ProducerState) {
        let header = self.region.header();
        header
            .producer_state
            .store(state as u32, Ordering::Release);
        let now_ms = unsafe { GetTickCount64() };
        header.producer_heartbeat_ms.store(now_ms, Ordering::Release);
    }

    pub fn state(&self) -> ProducerState {
        ProducerState::from_u32(self.region.header().producer_state.load(Ordering::Acquire))
    }

    pub fn heartbeat(&self) {
        let now_ms = unsafe { GetTickCount64() };
        self.region
            .header()
            .producer_heartbeat_ms
            .store(now_ms, Ordering::Release);
    }

    #[cfg(test)]
    pub fn set_raw_heartbeat_ms_for_test(&self, ms: u64) {
        self.region
            .header()
            .producer_heartbeat_ms
            .store(ms, Ordering::Release);
    }

    fn validate_frame_dims(width: u32, height: u32) -> Result<(usize, usize), String> {
        if width == 0 || height == 0 {
            return Err("frame dimensions must be non-zero".to_string());
        }
        if width > MAX_FRAME_DIM || height > MAX_FRAME_DIM {
            return Err(format!(
                "frame {}x{} exceeds max dim {}",
                width, height, MAX_FRAME_DIM
            ));
        }
        if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(format!(
                "NV12 frame {}x{} must have even dimensions",
                width, height
            ));
        }
        let y_bytes = (width as usize) * (height as usize);
        let uv_bytes = y_bytes / 2;
        if y_bytes + uv_bytes > SLOT_BYTE_CAPACITY {
            return Err("frame exceeds slot byte capacity".to_string());
        }
        Ok((y_bytes, uv_bytes))
    }

    fn pick_write_slot(&self) -> u32 {
        let header = self.region.header();
        let latest = header.latest_slot_idx.load(Ordering::Acquire) % (SLOT_COUNT as u32);
        let mask = header.reading_slot_mask.load(Ordering::Acquire);
        for candidate in 0..(SLOT_COUNT as u32) {
            if candidate != latest && slot_reader_count(mask, candidate) == 0 {
                return candidate;
            }
        }
        for candidate in 0..(SLOT_COUNT as u32) {
            if slot_reader_count(mask, candidate) == 0 {
                return candidate;
            }
        }
        (latest + 1) % (SLOT_COUNT as u32)
    }

    /// Begins a seqlock write on `slot_idx` by storing an odd sequence number BEFORE any
    /// pixel or metadata bytes are mutated. Returns `(frame_seq, even_seqlock)`.
    fn begin_slot_write(&mut self, slot_idx: u32) -> (u64, u64) {
        let header = self.region.header();
        let frame_seq = self.next_seq.wrapping_add(1).max(1);
        self.next_seq = frame_seq;
        // Seqlock encoding: odd = write in progress, even = committed snapshot.
        let even_seq = frame_seq << 1;
        let odd_seq = even_seq - 1;
        header.slots[slot_idx as usize]
            .frame_seq
            .store(odd_seq, Ordering::Release);
        fence(Ordering::SeqCst);
        (frame_seq, even_seq)
    }

    /// Commits slot metadata and closes the seqlock with `even_seq`, then publishes the slot.
    #[allow(clippy::too_many_arguments)]
    fn finish_slot_write(
        &self,
        slot_idx: u32,
        frame_seq: u64,
        even_seq: u64,
        width: u32,
        height: u32,
        offset_uv: u32,
        timestamp_100ns: i64,
    ) {
        let header = self.region.header();
        let slot = &header.slots[slot_idx as usize];
        slot.timestamp_100ns
            .store(timestamp_100ns, Ordering::Relaxed);
        slot.width.store(width, Ordering::Relaxed);
        slot.height.store(height, Ordering::Relaxed);
        slot.stride_y.store(width, Ordering::Relaxed);
        slot.stride_uv.store(width, Ordering::Relaxed);
        slot.offset_uv.store(offset_uv, Ordering::Relaxed);
        slot.color_matrix
            .store(COLOR_MATRIX_BT709, Ordering::Relaxed);

        // Close seqlock BEFORE exposing `latest_slot_idx` so readers see the committed frame.
        slot.frame_seq.store(even_seq, Ordering::Release);

        let now_ms = unsafe { GetTickCount64() };
        let pid = unsafe { GetCurrentProcessId() };
        header.producer_pid.store(pid, Ordering::Relaxed);
        header
            .producer_heartbeat_ms
            .store(now_ms, Ordering::Release);
        header
            .producer_state
            .store(ProducerState::Streaming as u32, Ordering::Release);
        header.latest_slot_idx.store(slot_idx, Ordering::Release);
        header.published_seq.store(frame_seq, Ordering::Release);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn write_nv12_frame(
        &mut self,
        width: u32,
        height: u32,
        y_plane: &[u8],
        y_stride: u32,
        uv_plane: &[u8],
        uv_stride: u32,
        timestamp_100ns: i64,
    ) -> Result<(), String> {
        let (y_bytes, _uv_bytes) = Self::validate_frame_dims(width, height)?;
        let w = width as usize;
        let h = height as usize;
        let uv_h = h / 2;
        let ys = y_stride as usize;
        let uvs = uv_stride as usize;
        if ys < w {
            return Err(format!("y_stride {} < width {}", y_stride, width));
        }
        if uvs < w {
            return Err(format!("uv_stride {} < width {}", uv_stride, width));
        }
        let min_y_len = (h - 1) * ys + w;
        let min_uv_len = (uv_h - 1) * uvs + w;
        if y_plane.len() < min_y_len {
            return Err(format!(
                "y_plane too small: {} < {}",
                y_plane.len(),
                min_y_len
            ));
        }
        if uv_plane.len() < min_uv_len {
            return Err(format!(
                "uv_plane too small: {} < {}",
                uv_plane.len(),
                min_uv_len
            ));
        }

        let slot_idx = self.pick_write_slot();
        let (frame_seq, even_seq) = self.begin_slot_write(slot_idx);
        let slot_ptr = self.region.slot_ptr(slot_idx);
        unsafe {
            if ys == w {
                core::ptr::copy_nonoverlapping(y_plane.as_ptr(), slot_ptr, y_bytes);
            } else {
                for row in 0..h {
                    core::ptr::copy_nonoverlapping(
                        y_plane.as_ptr().add(row * ys),
                        slot_ptr.add(row * w),
                        w,
                    );
                }
            }
            let dst_uv_ptr = slot_ptr.add(y_bytes);
            if uvs == w {
                core::ptr::copy_nonoverlapping(uv_plane.as_ptr(), dst_uv_ptr, uv_h * w);
            } else {
                for row in 0..uv_h {
                    core::ptr::copy_nonoverlapping(
                        uv_plane.as_ptr().add(row * uvs),
                        dst_uv_ptr.add(row * w),
                        w,
                    );
                }
            }
        }
        self.finish_slot_write(
            slot_idx,
            frame_seq,
            even_seq,
            width,
            height,
            y_bytes as u32,
            timestamp_100ns,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn write_i420_as_nv12(
        &mut self,
        width: u32,
        height: u32,
        y_plane: &[u8],
        y_stride: u32,
        u_plane: &[u8],
        v_plane: &[u8],
        uv_stride: u32,
        timestamp_100ns: i64,
    ) -> Result<(), String> {
        let (y_bytes, _uv_bytes) = Self::validate_frame_dims(width, height)?;
        let w = width as usize;
        let h = height as usize;
        let uv_w = w / 2;
        let uv_h = h / 2;
        let ys = y_stride as usize;
        let uvs = uv_stride as usize;
        if ys < w {
            return Err(format!("y_stride {} < width {}", y_stride, width));
        }
        if uvs < uv_w {
            return Err(format!("uv_stride {} < width/2 {}", uv_stride, uv_w));
        }
        let min_y_len = (h - 1) * ys + w;
        let min_uv_len = (uv_h - 1) * uvs + uv_w;
        if y_plane.len() < min_y_len {
            return Err(format!(
                "y_plane too small: {} < {}",
                y_plane.len(),
                min_y_len
            ));
        }
        if u_plane.len() < min_uv_len || v_plane.len() < min_uv_len {
            return Err(format!(
                "u/v plane too small: need {}, got u={} v={}",
                min_uv_len,
                u_plane.len(),
                v_plane.len()
            ));
        }

        let slot_idx = self.pick_write_slot();
        let (frame_seq, even_seq) = self.begin_slot_write(slot_idx);
        let slot_ptr = self.region.slot_ptr(slot_idx);
        unsafe {
            if ys == w {
                core::ptr::copy_nonoverlapping(y_plane.as_ptr(), slot_ptr, y_bytes);
            } else {
                for row in 0..h {
                    core::ptr::copy_nonoverlapping(
                        y_plane.as_ptr().add(row * ys),
                        slot_ptr.add(row * w),
                        w,
                    );
                }
            }
            let dst_uv_ptr = slot_ptr.add(y_bytes);
            for row in 0..uv_h {
                let src_row = row * uvs;
                let dst_row = row * w;
                for col in 0..uv_w {
                    *dst_uv_ptr.add(dst_row + col * 2) = u_plane[src_row + col];
                    *dst_uv_ptr.add(dst_row + col * 2 + 1) = v_plane[src_row + col];
                }
            }
        }
        self.finish_slot_write(
            slot_idx,
            frame_seq,
            even_seq,
            width,
            height,
            y_bytes as u32,
            timestamp_100ns,
        );
        Ok(())
    }

    pub fn write_rgba_as_nv12(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        rgba_stride: u32,
        timestamp_100ns: i64,
    ) -> Result<(), String> {
        let (y_bytes, _uv_bytes) = Self::validate_frame_dims(width, height)?;
        let w = width as usize;
        let h = height as usize;
        let stride = rgba_stride as usize;
        if stride < w * 4 {
            return Err(format!(
                "rgba_stride {} < width * 4 {}",
                rgba_stride,
                w * 4
            ));
        }
        let min_len = (h - 1) * stride + w * 4;
        if rgba.len() < min_len {
            return Err(format!(
                "rgba buffer too small: {} < {}",
                rgba.len(),
                min_len
            ));
        }

        let slot_idx = self.pick_write_slot();
        let (frame_seq, even_seq) = self.begin_slot_write(slot_idx);
        let slot_ptr = self.region.slot_ptr(slot_idx);
        unsafe {
            let dst_uv_ptr = slot_ptr.add(y_bytes);
            let uv_w = w / 2;
            let uv_h = h / 2;
            for by in 0..uv_h {
                let row0 = &rgba[(by * 2) * stride..];
                let row1 = &rgba[(by * 2 + 1) * stride..];
                let y0_off = (by * 2) * w;
                let y1_off = (by * 2 + 1) * w;
                let uv_off = by * w;

                for bx in 0..uv_w {
                    let p = bx * 8;
                    let r00 = row0[p] as i32;
                    let g00 = row0[p + 1] as i32;
                    let b00 = row0[p + 2] as i32;

                    let r01 = row0[p + 4] as i32;
                    let g01 = row0[p + 5] as i32;
                    let b01 = row0[p + 6] as i32;

                    let r10 = row1[p] as i32;
                    let g10 = row1[p + 1] as i32;
                    let b10 = row1[p + 2] as i32;

                    let r11 = row1[p + 4] as i32;
                    let g11 = row1[p + 5] as i32;
                    let b11 = row1[p + 6] as i32;

                    *slot_ptr.add(y0_off + bx * 2) = rgb_to_y_bt709(r00, g00, b00);
                    *slot_ptr.add(y0_off + bx * 2 + 1) = rgb_to_y_bt709(r01, g01, b01);
                    *slot_ptr.add(y1_off + bx * 2) = rgb_to_y_bt709(r10, g10, b10);
                    *slot_ptr.add(y1_off + bx * 2 + 1) = rgb_to_y_bt709(r11, g11, b11);

                    let r_avg = (r00 + r01 + r10 + r11 + 2) >> 2;
                    let g_avg = (g00 + g01 + g10 + g11 + 2) >> 2;
                    let b_avg = (b00 + b01 + b10 + b11 + 2) >> 2;
                    *dst_uv_ptr.add(uv_off + bx * 2) = rgb_to_u_bt709(r_avg, g_avg, b_avg);
                    *dst_uv_ptr.add(uv_off + bx * 2 + 1) = rgb_to_v_bt709(r_avg, g_avg, b_avg);
                }
            }
        }
        self.finish_slot_write(
            slot_idx,
            frame_seq,
            even_seq,
            width,
            height,
            y_bytes as u32,
            timestamp_100ns,
        );
        Ok(())
    }
}

#[inline]
fn rgb_to_y_bt709(r: i32, g: i32, b: i32) -> u8 {
    (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16).clamp(16, 235) as u8
}

#[inline]
fn rgb_to_u_bt709(r: i32, g: i32, b: i32) -> u8 {
    (((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8
}

#[inline]
fn rgb_to_v_bt709(r: i32, g: i32, b: i32) -> u8 {
    (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128).clamp(16, 240) as u8
}

/// Reusable horizontal bilinear coordinate lookup tables (zero per-frame heap allocations).
#[derive(Default)]
struct ScalerLutCache {
    key: (usize, usize, usize, usize),
    x_idx0: Vec<usize>,
    x_frac: Vec<u32>,
    ux_idx0: Vec<usize>,
    ux_frac: Vec<u32>,
}

impl ScalerLutCache {
    fn prepare(&mut self, sw: usize, sh: usize, dw: usize, dh: usize) {
        let key = (sw, sh, dw, dh);
        if self.key == key {
            return;
        }
        self.key = key;

        self.x_idx0.clear();
        self.x_frac.clear();
        self.x_idx0.reserve(dw);
        self.x_frac.reserve(dw);
        for x in 0..dw {
            let fx = if dw > 1 && sw > 1 {
                (((x as u64) * ((sw - 1) as u64)) << 16) / ((dw - 1) as u64)
            } else {
                0
            };
            self.x_idx0.push(((fx >> 16) as usize).min(sw - 1));
            self.x_frac.push((fx & 0xFFFF) as u32);
        }

        let suw = sw / 2;
        let duw = dw / 2;
        self.ux_idx0.clear();
        self.ux_frac.clear();
        self.ux_idx0.reserve(duw);
        self.ux_frac.reserve(duw);
        for x in 0..duw {
            let fx = if duw > 1 && suw > 1 {
                (((x as u64) * ((suw - 1) as u64)) << 16) / ((duw - 1) as u64)
            } else {
                0
            };
            self.ux_idx0.push(((fx >> 16) as usize).min(suw - 1));
            self.ux_frac.push((fx & 0xFFFF) as u32);
        }
    }
}

/// Consumer handle used inside `windows_vcam.dll` (`Camera Frame Server` or in-proc tests).
pub struct VCamRingConsumer {
    region: SharedRegion,
    scaler_cache: Mutex<ScalerLutCache>,
}

impl VCamRingConsumer {
    pub fn open_or_create(path: &Path) -> Result<Self, String> {
        let region = SharedRegion::open_or_create(path)?;
        Ok(Self {
            region,
            scaler_cache: Mutex::new(ScalerLutCache::default()),
        })
    }

    pub fn add_consumer(&self) -> u32 {
        self.region
            .header()
            .active_consumers
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }

    pub fn remove_consumer(&self) -> u32 {
        saturating_dec_u32(&self.region.header().active_consumers)
    }

    pub fn active_consumers(&self) -> u32 {
        self.region.header().active_consumers.load(Ordering::Acquire)
    }

    pub(crate) fn set_requested_fps_x100(&self, fps_x100: u32) {
        self.region
            .header()
            .requested_fps_x100
            .store(fps_x100, Ordering::Release);
    }

    /// Reads the latest NV12 frame into a tightly-packed (`stride == dst_width`) NV12 buffer.
    ///
    /// Returns `(frame_seq, producer_state, is_live_frame)`.
    pub fn read_latest_nv12_into(
        &self,
        dst_width: u32,
        dst_height: u32,
        dst_nv12: &mut [u8],
    ) -> (u64, ProducerState, bool) {
        self.read_latest_nv12_strided_into(dst_width, dst_height, dst_width as usize, dst_nv12)
    }

    /// Reads the latest NV12 frame into a destination buffer with arbitrary row pitch `dst_stride`
    /// (`dst_stride >= dst_width`), suitable for `IMF2DBuffer::Lock2D`.
    ///
    /// Returns `(frame_seq, producer_state, is_live_frame)`.
    /// When the producer is `Offline`, `PrivacyShield`, uninitialized, or its heartbeat has
    /// expired (`> 1500 ms`), writes a dark Material 3 Expressive Standby / Privacy Shield
    /// NV12 frame and returns `(0, state, false)`.
    pub fn read_latest_nv12_strided_into(
        &self,
        dst_width: u32,
        dst_height: u32,
        dst_stride: usize,
        dst_nv12: &mut [u8],
    ) -> (u64, ProducerState, bool) {
        if dst_width == 0
            || dst_height == 0
            || !dst_width.is_multiple_of(2)
            || !dst_height.is_multiple_of(2)
            || dst_stride < dst_width as usize
        {
            return (0, ProducerState::Offline, false);
        }
        let dh = dst_height as usize;
        let needed = dst_stride * dh + dst_stride * (dh / 2);
        if dst_nv12.len() < needed {
            return (0, ProducerState::Offline, false);
        }

        let header = self.region.header();
        let state = ProducerState::from_u32(header.producer_state.load(Ordering::Acquire));
        let heartbeat_ms = header.producer_heartbeat_ms.load(Ordering::Acquire);
        let published_seq = header.published_seq.load(Ordering::Acquire);
        let now_ms = unsafe { GetTickCount64() };
        let alive = matches!(state, ProducerState::Streaming | ProducerState::Frozen)
            && heartbeat_ms > 0
            && now_ms >= heartbeat_ms
            && (now_ms - heartbeat_ms) <= HEARTBEAT_TIMEOUT_MS
            && published_seq > 0;

        if !alive {
            write_standby_nv12_strided(
                dst_width,
                dst_height,
                dst_stride,
                &mut dst_nv12[..needed],
                state == ProducerState::PrivacyShield,
            );
            return (0, state, false);
        }

        for _ in 0..6 {
            let idx = header.latest_slot_idx.load(Ordering::Acquire) % (SLOT_COUNT as u32);
            let _guard = SlotReaderGuard::acquire(&header.reading_slot_mask, idx);

            let slot = &header.slots[idx as usize];
            let seq_before = slot.frame_seq.load(Ordering::Acquire);
            // Reject empty (0) or write-in-progress (odd) slot snapshots immediately.
            if seq_before == 0 || (seq_before & 1) != 0 {
                core::hint::spin_loop();
                continue;
            }
            let latest_check = header.latest_slot_idx.load(Ordering::Acquire) % (SLOT_COUNT as u32);
            if latest_check != idx {
                continue;
            }

            let src_w = slot.width.load(Ordering::Relaxed);
            let src_h = slot.height.load(Ordering::Relaxed);
            let stride_y = slot.stride_y.load(Ordering::Relaxed) as usize;
            let stride_uv = slot.stride_uv.load(Ordering::Relaxed) as usize;
            let offset_uv = slot.offset_uv.load(Ordering::Relaxed) as usize;

            let valid = src_w > 0
                && src_h > 0
                && src_w <= MAX_FRAME_DIM
                && src_h <= MAX_FRAME_DIM
                && src_w.is_multiple_of(2)
                && src_h.is_multiple_of(2)
                && stride_y >= src_w as usize
                && stride_uv >= src_w as usize
                && offset_uv
                    .checked_add(stride_uv * (src_h as usize / 2))
                    .is_some_and(|end| end <= SLOT_BYTE_CAPACITY)
                && stride_y
                    .checked_mul(src_h as usize)
                    .is_some_and(|y_end| y_end <= offset_uv);

            if !valid {
                continue;
            }

            let slot_ptr = self.region.slot_ptr(idx);
            let src = unsafe { core::slice::from_raw_parts(slot_ptr, SLOT_BYTE_CAPACITY) };
            let src_y = &src[..stride_y * (src_h as usize)];
            let src_uv = &src[offset_uv..offset_uv + stride_uv * (src_h as usize / 2)];

            if src_w == dst_width && src_h == dst_height {
                copy_nv12_same_size(
                    dst_width as usize,
                    dh,
                    src_y,
                    stride_y,
                    src_uv,
                    stride_uv,
                    dst_stride,
                    &mut dst_nv12[..needed],
                );
            } else {
                let (off_x, off_y, fit_w, fit_h) =
                    compute_aspect_fit_rect(src_w as usize, src_h as usize, dst_width as usize, dh);
                if let Ok(mut cache) = self.scaler_cache.lock() {
                    cache.prepare(src_w as usize, src_h as usize, fit_w, fit_h);
                    scale_nv12_bilinear_fit(
                        &cache,
                        src_w as usize,
                        src_h as usize,
                        src_y,
                        stride_y,
                        src_uv,
                        stride_uv,
                        dst_width as usize,
                        dh,
                        off_x,
                        off_y,
                        fit_w,
                        fit_h,
                        dst_stride,
                        &mut dst_nv12[..needed],
                    );
                } else {
                    let mut fallback = ScalerLutCache::default();
                    fallback.prepare(src_w as usize, src_h as usize, fit_w, fit_h);
                    scale_nv12_bilinear_fit(
                        &fallback,
                        src_w as usize,
                        src_h as usize,
                        src_y,
                        stride_y,
                        src_uv,
                        stride_uv,
                        dst_width as usize,
                        dh,
                        off_x,
                        off_y,
                        fit_w,
                        fit_h,
                        dst_stride,
                        &mut dst_nv12[..needed],
                    );
                }
            }

            fence(Ordering::Acquire);
            let seq_after = slot.frame_seq.load(Ordering::Acquire);
            if seq_before == seq_after && (seq_after & 1) == 0 && seq_after > 0 {
                return (seq_after >> 1, state, true);
            }
        }

        write_standby_nv12_strided(dst_width, dst_height, dst_stride, &mut dst_nv12[..needed], false);
        (0, state, false)
    }
}

#[allow(clippy::too_many_arguments)]
fn copy_nv12_same_size(
    w: usize,
    h: usize,
    src_y: &[u8],
    src_y_stride: usize,
    src_uv: &[u8],
    src_uv_stride: usize,
    dst_stride: usize,
    dst: &mut [u8],
) {
    let dst_y_bytes = dst_stride * h;
    let uv_h = h / 2;
    let (dst_y, dst_uv) = dst.split_at_mut(dst_y_bytes);
    if src_y_stride == w && dst_stride == w {
        dst_y[..w * h].copy_from_slice(&src_y[..w * h]);
    } else {
        for row in 0..h {
            dst_y[row * dst_stride..row * dst_stride + w]
                .copy_from_slice(&src_y[row * src_y_stride..row * src_y_stride + w]);
        }
    }
    if src_uv_stride == w && dst_stride == w {
        dst_uv[..uv_h * w].copy_from_slice(&src_uv[..uv_h * w]);
    } else {
        for row in 0..uv_h {
            dst_uv[row * dst_stride..row * dst_stride + w]
                .copy_from_slice(&src_uv[row * src_uv_stride..row * src_uv_stride + w]);
        }
    }
}

/// Computes an even-aligned centered aspect-preserving fit rectangle `(off_x, off_y, fit_w, fit_h)`
/// inside `(dst_w, dst_h)` so portrait video (e.g. 9:16) placed into a landscape MF stream (16:9)
/// renders with pillarbox bars instead of being stretched.
#[inline]
fn compute_aspect_fit_rect(
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> (usize, usize, usize, usize) {
    let lhs = (src_w as u128) * (dst_h as u128);
    let rhs = (dst_w as u128) * (src_h as u128);
    let (fit_w, fit_h) = if lhs > rhs {
        // Wider than target -> letterbox top/bottom
        let fh = (((dst_w as u64) * (src_h as u64)) / (src_w.max(1) as u64)) as usize;
        (dst_w, (fh & !1).clamp(2, dst_h))
    } else if lhs < rhs {
        // Narrower than target (e.g. portrait in 16:9) -> pillarbox left/right
        let fw = (((dst_h as u64) * (src_w as u64)) / (src_h.max(1) as u64)) as usize;
        ((fw & !1).clamp(2, dst_w), dst_h)
    } else {
        (dst_w, dst_h)
    };
    let off_x = ((dst_w - fit_w) / 2) & !1;
    let off_y = ((dst_h - fit_h) / 2) & !1;
    (off_x, off_y, fit_w, fit_h)
}

#[allow(clippy::too_many_arguments)]
fn scale_nv12_bilinear_fit(
    lut: &ScalerLutCache,
    sw: usize,
    sh: usize,
    src_y: &[u8],
    sy_stride: usize,
    src_uv: &[u8],
    suv_stride: usize,
    dw: usize,
    dh: usize,
    off_x: usize,
    off_y: usize,
    fit_w: usize,
    fit_h: usize,
    dst_stride: usize,
    dst: &mut [u8],
) {
    let dst_y_bytes = dst_stride * dh;
    let (dst_y, dst_uv) = dst.split_at_mut(dst_y_bytes);

    if off_x != 0 || off_y != 0 || fit_w != dw || fit_h != dh {
        // Fill full output with BT.709 limited-range black (Y=16, U=128, V=128) for clean bars.
        for y in 0..dh {
            dst_y[y * dst_stride..y * dst_stride + dw].fill(16);
        }
        let du_h = dh / 2;
        for uy in 0..du_h {
            dst_uv[uy * dst_stride..uy * dst_stride + dw].fill(128);
        }
    }

    for y in 0..fit_h {
        let fy = if fit_h > 1 && sh > 1 {
            (((y as u64) * ((sh - 1) as u64)) << 16) / ((fit_h - 1) as u64)
        } else {
            0
        };
        let y0 = ((fy >> 16) as usize).min(sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let wy = (fy & 0xFFFF) as u32;
        let wy_inv = 65536 - wy;
        let row0 = &src_y[y0 * sy_stride..];
        let row1 = &src_y[y1 * sy_stride..];
        let out_row =
            &mut dst_y[(off_y + y) * dst_stride + off_x..(off_y + y) * dst_stride + off_x + fit_w];

        for x in 0..fit_w {
            let x0 = lut.x_idx0[x];
            let x1 = (x0 + 1).min(sw - 1);
            let wx = lut.x_frac[x];
            let wx_inv = 65536 - wx;
            let top = ((row0[x0] as u32) * wx_inv + (row0[x1] as u32) * wx) >> 16;
            let bot = ((row1[x0] as u32) * wx_inv + (row1[x1] as u32) * wx) >> 16;
            out_row[x] = ((top * wy_inv + bot * wy + 32768) >> 16) as u8;
        }
    }

    let suw = sw / 2;
    let suh = sh / 2;
    let duw = fit_w / 2;
    let duh = fit_h / 2;
    let uv_off_y = off_y / 2;

    for y in 0..duh {
        let fy = if duh > 1 && suh > 1 {
            (((y as u64) * ((suh - 1) as u64)) << 16) / ((duh - 1) as u64)
        } else {
            0
        };
        let y0 = ((fy >> 16) as usize).min(suh - 1);
        let y1 = (y0 + 1).min(suh - 1);
        let wy = (fy & 0xFFFF) as u32;
        let wy_inv = 65536 - wy;
        let row0 = &src_uv[y0 * suv_stride..];
        let row1 = &src_uv[y1 * suv_stride..];
        let out_row = &mut dst_uv
            [(uv_off_y + y) * dst_stride + off_x..(uv_off_y + y) * dst_stride + off_x + fit_w];

        for x in 0..duw {
            let x0 = lut.ux_idx0[x] * 2;
            let x1 = ((lut.ux_idx0[x] + 1).min(suw - 1)) * 2;
            let wx = lut.ux_frac[x];
            let wx_inv = 65536 - wx;

            let u_top = ((row0[x0] as u32) * wx_inv + (row0[x1] as u32) * wx) >> 16;
            let u_bot = ((row1[x0] as u32) * wx_inv + (row1[x1] as u32) * wx) >> 16;
            out_row[x * 2] = ((u_top * wy_inv + u_bot * wy + 32768) >> 16) as u8;

            let v_top = ((row0[x0 + 1] as u32) * wx_inv + (row0[x1 + 1] as u32) * wx) >> 16;
            let v_bot = ((row1[x0 + 1] as u32) * wx_inv + (row1[x1 + 1] as u32) * wx) >> 16;
            out_row[x * 2 + 1] = ((v_top * wy_inv + v_bot * wy + 32768) >> 16) as u8;
        }
    }
}

#[derive(Clone)]
struct StandbyFrameCache {
    key: (u32, u32, bool),
    packed_nv12: Vec<u8>,
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let out_x = qx.max(0.0);
    let out_y = qy.max(0.0);
    (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Renders a sleek dark camera-off / privacy placeholder matching `renderer.rs::draw_privacy_shield`
/// into a tightly packed NV12 buffer (cached per `(width, height, privacy_shield)`).
fn render_standby_packed_nv12(width: u32, height: u32, privacy_shield: bool) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let y_bytes = w * h;
    let uv_bytes = y_bytes / 2;
    let mut out = vec![0u8; y_bytes + uv_bytes];

    // Subtle tonal difference while keeping the exact modern dark aesthetic.
    let edge = if privacy_shield {
        [0.064f32, 0.068, 0.092]
    } else {
        [0.060f32, 0.068, 0.088]
    };
    let center = if privacy_shield {
        [0.105f32, 0.112, 0.145]
    } else {
        [0.098f32, 0.112, 0.138]
    };
    let card_bg = [0.112f32, 0.122, 0.148];
    let border_col = if privacy_shield {
        [0.40f32, 0.34, 0.38]
    } else {
        [0.26f32, 0.30, 0.36]
    };
    let icon_col = [0.86f32, 0.89, 0.92];
    let slash_col = if privacy_shield {
        [0.95f32, 0.84, 0.84]
    } else {
        [0.90f32, 0.92, 0.95]
    };

    let wf = width as f32;
    let hf = height as f32;
    let aspect = wf / hf.max(1.0);
    let min_dim = wf.min(hf);
    let inv_scale = 1.0 / min_dim.max(1.0);

    // Precompute RGB at pixel precision for clean anti-aliased SDF rendering.
    let sample_rgb = |x: usize, y: usize| -> [f32; 3] {
        let u = (x as f32 + 0.5) / wf;
        let v = (y as f32 + 0.5) / hf;
        let dx = (u - 0.5) * aspect;
        let dy = v - 0.5;
        let dist = (dx * dx + dy * dy).sqrt();
        let bg_t = smoothstep(0.05, 0.95, dist);
        let mut r = mix(center[0], edge[0], bg_t);
        let mut g = mix(center[1], edge[1], bg_t);
        let mut b = mix(center[2], edge[2], bg_t);

        // Centered rounded card in isotropic coords normalized to min(w, h)
        let px = (x as f32 + 0.5 - wf * 0.5) * inv_scale;
        let py = (y as f32 + 0.5 - hf * 0.5) * inv_scale;

        let card_d = sd_rounded_box(px, py, 0.145, 0.145, 0.044);
        let card_fill = 1.0 - smoothstep(-0.004, 0.004, card_d);
        let card_border = 1.0 - smoothstep(0.002, 0.006, (card_d + 0.003).abs());
        r = mix(r, card_bg[0], card_fill * 0.92);
        g = mix(g, card_bg[1], card_fill * 0.92);
        b = mix(b, card_bg[2], card_fill * 0.92);
        r = mix(r, border_col[0], card_border * 0.65);
        g = mix(g, border_col[1], card_border * 0.65);
        b = mix(b, border_col[2], card_border * 0.65);

        // Camera body rounded rect outline
        let body_d = sd_rounded_box(px + 0.017, py, 0.050, 0.036, 0.012);
        let body_ring = 1.0 - smoothstep(0.003, 0.0065, body_d.abs());

        // Lens circle outline
        let lx = px + 0.017;
        let ly = py;
        let lens_d = ((lx * lx + ly * ly).sqrt() - 0.016).abs();
        let lens_ring = 1.0 - smoothstep(0.003, 0.006, lens_d);

        // Right-side trapezoid viewfinder cone outline
        let cone_edge = (1.0 - smoothstep(0.003, 0.006, sd_segment(px, py, 0.033, -0.015, 0.062, -0.029)))
            .max(1.0 - smoothstep(0.003, 0.006, sd_segment(px, py, 0.033, 0.015, 0.062, 0.029)))
            .max(1.0 - smoothstep(0.003, 0.006, sd_segment(px, py, 0.062, -0.029, 0.062, 0.029)));

        let icon_mask = body_ring.max(lens_ring * 0.92).max(cone_edge * 0.85) * 0.92;
        r = mix(r, icon_col[0], icon_mask);
        g = mix(g, icon_col[1], icon_mask);
        b = mix(b, icon_col[2], icon_mask);

        // Diagonal camera-off slash with dark knockout gap
        let slash_d = sd_segment(px, py, -0.072, -0.072, 0.072, 0.072);
        let slash_gap = (1.0 - smoothstep(0.013, 0.019, slash_d)) * card_fill * 0.96;
        let slash_line = (1.0 - smoothstep(0.005, 0.009, slash_d)) * 0.96;
        r = mix(r, card_bg[0], slash_gap);
        g = mix(g, card_bg[1], slash_gap);
        b = mix(b, card_bg[2], slash_gap);
        r = mix(r, slash_col[0], slash_line);
        g = mix(g, slash_col[1], slash_line);
        b = mix(b, slash_col[2], slash_line);

        [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
    };

    let (y_plane, uv_plane) = out.split_at_mut(y_bytes);
    let uv_h = h / 2;
    let uv_w = w / 2;
    for by in 0..uv_h {
        let y0 = by * 2;
        let y1 = y0 + 1;
        for bx in 0..uv_w {
            let x0 = bx * 2;
            let x1 = x0 + 1;
            let c00 = sample_rgb(x0, y0);
            let c10 = sample_rgb(x1, y0);
            let c01 = sample_rgb(x0, y1);
            let c11 = sample_rgb(x1, y1);

            let to_i = |c: [f32; 3]| -> (i32, i32, i32) {
                (
                    (c[0] * 255.0 + 0.5) as i32,
                    (c[1] * 255.0 + 0.5) as i32,
                    (c[2] * 255.0 + 0.5) as i32,
                )
            };
            let (r00, g00, b00) = to_i(c00);
            let (r10, g10, b10) = to_i(c10);
            let (r01, g01, b01) = to_i(c01);
            let (r11, g11, b11) = to_i(c11);

            y_plane[y0 * w + x0] = rgb_to_y_bt709(r00, g00, b00);
            y_plane[y0 * w + x1] = rgb_to_y_bt709(r10, g10, b10);
            y_plane[y1 * w + x0] = rgb_to_y_bt709(r01, g01, b01);
            y_plane[y1 * w + x1] = rgb_to_y_bt709(r11, g11, b11);

            let ra = (r00 + r10 + r01 + r11 + 2) >> 2;
            let ga = (g00 + g10 + g01 + g11 + 2) >> 2;
            let ba = (b00 + b10 + b01 + b11 + 2) >> 2;
            let uv_idx = by * w + bx * 2;
            uv_plane[uv_idx] = rgb_to_u_bt709(ra, ga, ba);
            uv_plane[uv_idx + 1] = rgb_to_v_bt709(ra, ga, ba);
        }
    }
    out
}

/// Writes the cached modern dark camera-off / Privacy Shield NV12 frame with arbitrary row stride
/// so consumers (Discord/Teams/Zoom/OBS/WebRTC) receive a crisp placeholder instead of a frozen frame.
pub(crate) fn write_standby_nv12_strided(
    width: u32,
    height: u32,
    dst_stride: usize,
    dst: &mut [u8],
    privacy_shield: bool,
) {
    let w = width as usize;
    let h = height as usize;
    let uv_h = h / 2;
    let y_bytes = dst_stride * h;
    let uv_bytes = dst_stride * uv_h;
    if dst_stride < w || dst.len() < y_bytes + uv_bytes {
        return;
    }

    static STANDBY_CACHE: OnceLock<Mutex<Option<StandbyFrameCache>>> = OnceLock::new();
    let key = (width, height, privacy_shield);
    let cache = STANDBY_CACHE.get_or_init(|| Mutex::new(None));

    if let Ok(mut guard) = cache.lock() {
        let need_render = guard.as_ref().is_none_or(|c| c.key != key);
        if need_render {
            let packed_nv12 = render_standby_packed_nv12(width, height, privacy_shield);
            *guard = Some(StandbyFrameCache { key, packed_nv12 });
        }
        if let Some(ref c) = *guard {
            let src_y = &c.packed_nv12[..w * h];
            let src_uv = &c.packed_nv12[w * h..];
            copy_nv12_same_size(w, h, src_y, w, src_uv, w, dst_stride, dst);
            return;
        }
    }

    // Fallback if mutex is poisoned
    let packed = render_standby_packed_nv12(width, height, privacy_shield);
    let src_y = &packed[..w * h];
    let src_uv = &packed[w * h..];
    copy_nv12_same_size(w, h, src_y, w, src_uv, w, dst_stride, dst);
}
