//! Host-side bridge between `VideoRenderer` (GPU NV12 readback) and `windows_vcam`
//! (3-slot shared-memory ring producer + optional Windows 11 Media Foundation session camera).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_vcam::{
    resolve_default_ring_path, ProducerState, VCamRingProducer, VirtualCameraSession,
    VCAM_FRIENDLY_NAME,
};

const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(250);

/// Encapsulates the Virtual Camera SHM ring producer and optional MF session camera.
///
/// Guarantees **zero GPU readback overhead** when Virtual Camera is disabled, video source is
/// inactive (`AudioOnly` mode), Privacy Shield / Freeze Frame is active, or no consumer
/// (real OS app or simulated QA consumer) is attached to `vcam_ring.shm`.
pub struct VCamHostBridge {
    ring_path: PathBuf,
    producer: Option<VCamRingProducer>,
    session: Option<VirtualCameraSession>,

    pub vcam_enabled: bool,
    pub simulate_consumer: bool,
    simulated_consumer_held: bool,
    video_source_active: bool,
    pub privacy_shield: bool,
    pub freeze_frame: bool,
    pub os_supported: bool,
    pub clsid_registered: bool,
    pub session_active: bool,
    pub last_error: Option<String>,

    last_heartbeat: Instant,
    start_instant: Instant,
}

impl VCamHostBridge {
    pub fn new(portable: bool, data_dir: &Path) -> Self {
        let ring_path = resolve_default_ring_path(if portable { Some(data_dir) } else { None });
        Self::with_ring_path(ring_path)
    }

    pub fn with_ring_path(ring_path: PathBuf) -> Self {
        let os_supported = VirtualCameraSession::is_os_supported();
        let clsid_registered = VirtualCameraSession::is_clsid_registered();

        let (producer, last_error) = match VCamRingProducer::open_or_create(&ring_path) {
            Ok(prod) => {
                prod.set_state(ProducerState::Offline);
                prod.heartbeat();
                tracing::info!(
                    ring_path = %prod.path().display(),
                    os_supported,
                    clsid_registered,
                    "Initialized VCam shared-memory ring producer (Offline)"
                );
                (Some(prod), None)
            }
            Err(err) => {
                tracing::warn!(
                    ring_path = %ring_path.display(),
                    error = %err,
                    "Failed to open/create VCam shared-memory ring"
                );
                (None, Some(err))
            }
        };

        Self {
            ring_path,
            producer,
            session: None,
            vcam_enabled: false,
            simulate_consumer: false,
            simulated_consumer_held: false,
            video_source_active: true,
            privacy_shield: false,
            freeze_frame: false,
            os_supported,
            clsid_registered,
            session_active: false,
            last_error,
            last_heartbeat: Instant::now(),
            start_instant: Instant::now(),
        }
    }

    #[allow(dead_code)]
    pub fn ring_path(&self) -> &Path {
        self.producer
            .as_ref()
            .map(|p| p.path())
            .unwrap_or(&self.ring_path)
    }

    pub fn active_consumers(&self) -> u32 {
        self.producer
            .as_ref()
            .map(|p| p.active_consumers())
            .unwrap_or(0)
    }

    pub fn published_frames(&self) -> u64 {
        self.producer
            .as_ref()
            .map(|p| p.published_frames())
            .unwrap_or(0)
    }

    /// True only when the GPU `Rgba8Unorm -> NV12` pass and PCIe readback should run.
    pub fn should_publish_frames(&self) -> bool {
        self.vcam_enabled
            && self.video_source_active
            && !self.privacy_shield
            && !self.freeze_frame
            && self.producer.is_some()
            && self.active_consumers() > 0
    }

    /// Monotonic timestamp in 100-nanosecond Media Foundation units.
    pub fn timestamp_100ns(&self) -> i64 {
        (self.start_instant.elapsed().as_nanos() / 100) as i64
    }

    pub fn status_badge(&self) -> &'static str {
        self.status_badge_for_mode(false)
    }

    pub fn status_badge_for_mode(&self, audio_only: bool) -> &'static str {
        if !self.vcam_enabled {
            "Disabled"
        } else if self.producer.is_none() {
            "SHM Unavailable"
        } else if !self.video_source_active {
            if audio_only {
                "Standby (Audio-Only)"
            } else {
                "Standby"
            }
        } else if self.privacy_shield {
            "Privacy Shield"
        } else if self.freeze_frame {
            "Frozen"
        } else if self.session_active {
            "OS Camera Live"
        } else if !self.clsid_registered {
            "SHM Ready (Run scripts/install_vcam.ps1 as Admin for OS Camera)"
        } else {
            "Streaming (SHM Active)"
        }
    }

    fn desired_producer_state(&self) -> ProducerState {
        if !self.vcam_enabled || !self.video_source_active {
            ProducerState::Offline
        } else if self.privacy_shield {
            ProducerState::PrivacyShield
        } else if self.freeze_frame {
            ProducerState::Frozen
        } else {
            ProducerState::Streaming
        }
    }

    fn sync_producer_state(&mut self) {
        let desired = self.desired_producer_state();
        if let Some(prod) = &self.producer {
            prod.set_state(desired);
            prod.heartbeat();
            self.last_heartbeat = Instant::now();
        }
    }

    /// Keeps the simulated QA consumer refcount strictly balanced (`+1`/`-1`) so it NEVER
    /// clobbers real OS consumers attached through Windows Camera Frame Server.
    fn sync_simulated_consumer(&mut self) {
        let should_hold = self.simulate_consumer && self.vcam_enabled;
        if let Some(prod) = &self.producer {
            if should_hold && !self.simulated_consumer_held {
                prod.add_simulated_consumer();
                self.simulated_consumer_held = true;
            } else if !should_hold && self.simulated_consumer_held {
                prod.remove_simulated_consumer();
                self.simulated_consumer_held = false;
            }
        } else if !should_hold {
            self.simulated_consumer_held = false;
        }
    }

    /// Updates whether a video source is active (false in `OperatingMode::AudioOnly`).
    pub fn set_video_source_active(&mut self, active: bool) {
        if self.video_source_active == active {
            return;
        }
        self.video_source_active = active;
        self.sync_producer_state();
        tracing::info!(
            video_source_active = active,
            vcam_state = ?self.desired_producer_state(),
            "Updated VCam video source availability"
        );
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled == self.vcam_enabled {
            return;
        }

        if enabled {
            self.os_supported = VirtualCameraSession::is_os_supported();
            self.clsid_registered = VirtualCameraSession::is_clsid_registered();

            if self.producer.is_none() {
                match VCamRingProducer::open_or_create(&self.ring_path) {
                    Ok(prod) => {
                        self.producer = Some(prod);
                        self.last_error = None;
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "Cannot enable VCam: SHM ring failed");
                        self.last_error = Some(err);
                        return;
                    }
                }
            }

            self.vcam_enabled = true;
            self.sync_simulated_consumer();
            self.sync_producer_state();

            if self.clsid_registered && self.os_supported {
                match VirtualCameraSession::start_session_camera(VCAM_FRIENDLY_NAME) {
                    Ok(sess) => {
                        self.session = Some(sess);
                        self.session_active = true;
                        self.last_error = None;
                        tracing::info!(
                            friendly_name = VCAM_FRIENDLY_NAME,
                            "Started Windows 11 Media Foundation virtual camera session"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "OS virtual camera session failed; keeping SHM producer active"
                        );
                        self.session = None;
                        self.session_active = false;
                        self.last_error = Some(err);
                    }
                }
            } else {
                self.session = None;
                self.session_active = false;
                tracing::info!(
                    clsid_registered = self.clsid_registered,
                    os_supported = self.os_supported,
                    "Virtual camera enabled in SHM-only mode (no registry writes performed)"
                );
            }
        } else {
            if let Some(mut sess) = self.session.take() {
                sess.stop();
            }
            self.session_active = false;
            self.vcam_enabled = false;
            self.sync_simulated_consumer();
            self.sync_producer_state();
            tracing::info!("Disabled Virtual Camera (producer set Offline)");
        }
    }

    pub fn set_simulate_consumer(&mut self, enabled: bool) {
        self.simulate_consumer = enabled;
        self.sync_simulated_consumer();
        if let Some(prod) = &self.producer {
            prod.heartbeat();
            self.last_heartbeat = Instant::now();
        }
        tracing::info!(
            simulate_consumer = enabled,
            active_consumers = self.active_consumers(),
            "Updated simulated VCam consumer flag"
        );
    }

    pub fn set_freeze_frame(&mut self, enabled: bool) {
        self.freeze_frame = enabled;
        self.sync_producer_state();
        tracing::info!(freeze_frame = enabled, "Updated VCam Freeze Frame");
    }

    pub fn set_privacy_shield(&mut self, enabled: bool) {
        self.privacy_shield = enabled;
        self.sync_producer_state();
        tracing::info!(privacy_shield = enabled, "Updated VCam Privacy Shield");
    }

    /// Emits a SHM heartbeat at most once every 250 ms without triggering any GPU work.
    pub fn tick_heartbeat(&mut self) {
        if self.last_heartbeat.elapsed() < HEARTBEAT_INTERVAL {
            return;
        }
        if let Some(prod) = &self.producer {
            prod.heartbeat();
        }
        self.last_heartbeat = Instant::now();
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
    ) {
        if !self.should_publish_frames() {
            return;
        }
        let Some(prod) = &mut self.producer else {
            return;
        };
        if let Err(err) = prod.write_nv12_frame(
            width,
            height,
            y_plane,
            y_stride,
            uv_plane,
            uv_stride,
            timestamp_100ns,
        ) {
            tracing::warn!(error = %err, width, height, "Failed to write NV12 frame to SHM ring");
            self.last_error = Some(err);
        } else {
            self.last_error = None;
            self.last_heartbeat = Instant::now();
        }
    }

    pub fn shutdown(&mut self) {
        self.simulate_consumer = false;
        self.vcam_enabled = false;
        self.sync_simulated_consumer();
        if let Some(mut sess) = self.session.take() {
            sess.stop();
        }
        self.session_active = false;
        if let Some(prod) = &self.producer {
            prod.set_state(ProducerState::Offline);
            prod.heartbeat();
        }
    }

    /// Disables Virtual Camera and drops the SHM ring handle so `vcam_ring.shm` is not
    /// held open by `GubCam.exe` while the elevated uninstaller runs.
    pub fn prepare_for_uninstall(&mut self) {
        self.shutdown();
        self.simulated_consumer_held = false;
        self.producer = None;
    }

    /// Re-probes OS support, HKLM CLSID registration, and switches the shared-memory ring
    /// producer to the newly registered `%ProgramData%\GubCam\ipc\vcam_ring.shm` path when it
    /// differs from the pre-install fallback path.
    pub fn refresh_registration(&mut self, portable: bool, data_dir: &Path) {
        self.os_supported = VirtualCameraSession::is_os_supported();
        self.clsid_registered = VirtualCameraSession::is_clsid_registered();

        let new_ring_path = resolve_default_ring_path(if portable { Some(data_dir) } else { None });
        if new_ring_path != self.ring_path || self.producer.is_none() {
            if self.simulated_consumer_held {
                if let Some(old_prod) = &self.producer {
                    old_prod.remove_simulated_consumer();
                }
                self.simulated_consumer_held = false;
            }
            self.producer = None;
            self.ring_path = new_ring_path;
            match VCamRingProducer::open_or_create(&self.ring_path) {
                Ok(prod) => {
                    self.producer = Some(prod);
                    self.last_error = None;
                    self.sync_simulated_consumer();
                    self.sync_producer_state();
                    tracing::info!(
                        ring_path = %self.ring_path.display(),
                        os_supported = self.os_supported,
                        clsid_registered = self.clsid_registered,
                        "Refreshed VCam registration and switched SHM ring producer"
                    );
                }
                Err(err) => {
                    self.last_error = Some(err.clone());
                    tracing::warn!(
                        ring_path = %self.ring_path.display(),
                        error = %err,
                        "Failed to open SHM ring after VCam registration refresh"
                    );
                }
            }
        }
    }
}

/// Spawns an elevated (`runas` UAC) PowerShell helper on a background thread to register
/// `windows_vcam.dll` and prepare `%ProgramData%\GubCam\ipc\vcam_ring.shm`.
/// Sends `AppEvent::VCamOpFinished` back to the UI event loop when done.
pub fn spawn_vcam_installer(proxy: winit::event_loop::EventLoopProxy<crate::net::AppEvent>) {
    let _ = std::thread::Builder::new()
        .name("gubcam-vcam-install".to_string())
        .spawn(move || {
            let outcome = run_vcam_installer_elevated();
            let _ = proxy.send_event(crate::net::AppEvent::VCamOpFinished {
                op: crate::net::VCamOpKind::Install,
                outcome,
            });
        });
}

/// Spawns an elevated (`runas` UAC) PowerShell helper on a background thread to unregister
/// `windows_vcam.dll` and clean up HKLM keys and `vcam_ring.shm`. Keeps `windows_vcam.dll`
/// on disk so the user can reinstall from Settings at any time.
pub fn spawn_vcam_uninstaller(proxy: winit::event_loop::EventLoopProxy<crate::net::AppEvent>) {
    let _ = std::thread::Builder::new()
        .name("gubcam-vcam-uninstall".to_string())
        .spawn(move || {
            let outcome = run_vcam_uninstaller_elevated();
            let _ = proxy.send_event(crate::net::AppEvent::VCamOpFinished {
                op: crate::net::VCamOpKind::Uninstall,
                outcome,
            });
        });
}

fn find_vcam_dll_path() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("windows_vcam.dll"));
        }
    }
    candidates.push(PathBuf::from(r"dist\windows\windows_vcam.dll"));
    candidates.push(PathBuf::from(r"build\target\release\windows_vcam.dll"));
    candidates.push(PathBuf::from(r"build\target\debug\windows_vcam.dll"));
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
}

fn find_vcam_script_path(name: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("scripts").join(name));
        }
    }
    candidates.push(PathBuf::from("scripts").join(name));
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
}

fn find_install_vcam_script_path() -> Option<PathBuf> {
    find_vcam_script_path("install_vcam.ps1")
}

fn find_uninstall_vcam_script_path() -> Option<PathBuf> {
    find_vcam_script_path("uninstall_vcam.ps1")
}

#[cfg(windows)]
fn strip_extended_prefix(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

/// Encodes a PowerShell script as UTF-16LE standard Base64 for `-EncodedCommand`
/// so paths with spaces/quotes never break command-line escaping.
#[cfg(any(windows, test))]
fn encode_powershell_utf16le_base64(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(windows)]
fn run_vcam_installer_elevated() -> crate::net::VCamInstallOutcome {
    use crate::net::VCamInstallOutcome;
    use windows::core::{PCWSTR, w};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let Some(dll_path) = find_vcam_dll_path() else {
        return VCamInstallOutcome::Failed("windows_vcam.dll not found".to_string());
    };
    let dll_str = strip_extended_prefix(&dll_path);

    let ps_args = if let Some(script_path) = find_install_vcam_script_path() {
        let script_str = strip_extended_prefix(&script_path);
        format!(
            "-NoProfile -ExecutionPolicy Bypass -File \"{script_str}\" -DllPath \"{dll_str}\" -SystemData"
        )
    } else {
        let escaped_dll = dll_str.replace('\'', "''");
        let inline = format!(
            "$ErrorActionPreference='Stop'; \
             $dll='{escaped_dll}'; \
             $base=Join-Path $env:ProgramData 'GubCam'; \
             $ipc=Join-Path $base 'ipc'; \
             New-Item -Path $ipc -ItemType Directory -Force | Out-Null; \
             $ring=Join-Path $ipc 'vcam_ring.shm'; \
             $fs=[IO.File]::Open($ring,[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::ReadWrite); \
             try {{ if ($fs.Length -ne 37328896) {{ $fs.SetLength(37328896) }} }} finally {{ $fs.Dispose() }}; \
             & icacls.exe $dll /grant '*S-1-5-19:(RX)' '*S-1-15-2-1:(RX)' '*S-1-5-32-545:(RX)' | Out-Null; \
             & icacls.exe $base /grant '*S-1-5-19:(RX)' '*S-1-15-2-1:(RX)' | Out-Null; \
             & icacls.exe $ipc /grant '*S-1-5-19:(OI)(CI)M' '*S-1-5-4:(OI)(CI)M' '*S-1-5-32-545:(OI)(CI)M' '*S-1-15-2-1:(OI)(CI)R' | Out-Null; \
             & icacls.exe $ring /grant '*S-1-5-19:(M)' '*S-1-5-4:(M)' '*S-1-5-32-545:(M)' '*S-1-15-2-1:(R)' | Out-Null; \
             New-Item -Path 'HKLM:\\SOFTWARE\\GubCam\\VCam' -Force | Out-Null; \
             New-ItemProperty -Path 'HKLM:\\SOFTWARE\\GubCam\\VCam' -Name 'RingPath' -Value $ring -PropertyType String -Force | Out-Null; \
             New-ItemProperty -Path 'HKLM:\\SOFTWARE\\GubCam\\VCam' -Name 'DllPath' -Value $dll -PropertyType String -Force | Out-Null; \
             $rp = Start-Process -FilePath 'regsvr32.exe' -ArgumentList @('/s', ('\"' + $dll + '\"')) -Wait -PassThru; \
             if ($rp.ExitCode -ne 0) {{ exit $rp.ExitCode }}; \
             if (Test-Path 'HKLM:\\SOFTWARE\\GubCam\\Installer') {{ New-ItemProperty -Path 'HKLM:\\SOFTWARE\\GubCam\\Installer' -Name 'VCamInstalled' -Value 1 -PropertyType DWord -Force | Out-Null }}"
        );
        let encoded = encode_powershell_utf16le_base64(&inline);
        format!("-NoProfile -ExecutionPolicy Bypass -EncodedCommand {encoded}")
    };

    let params_wide: Vec<u16> = ps_args.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: w!("powershell.exe"),
        lpParameters: PCWSTR(params_wide.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if let Err(err) = ok {
        let last = unsafe { GetLastError() };
        if last == ERROR_CANCELLED {
            return VCamInstallOutcome::Cancelled;
        }
        return VCamInstallOutcome::Failed(format!("{err}"));
    }

    if sei.hProcess.is_invalid() {
        return if VirtualCameraSession::is_clsid_registered() {
            VCamInstallOutcome::Success
        } else {
            VCamInstallOutcome::Failed("Elevated helper exited without process handle".to_string())
        };
    }

    unsafe {
        let _ = WaitForSingleObject(sei.hProcess, INFINITE);
    }
    let mut exit_code: u32 = 1;
    let _ = unsafe { GetExitCodeProcess(sei.hProcess, &mut exit_code) };
    unsafe {
        let _ = CloseHandle(sei.hProcess);
    }

    if exit_code == 0 {
        if VirtualCameraSession::is_clsid_registered() {
            VCamInstallOutcome::Success
        } else {
            VCamInstallOutcome::Failed("CLSID was not registered in HKLM".to_string())
        }
    } else {
        VCamInstallOutcome::Failed(format!("exit code {exit_code}"))
    }
}

#[cfg(windows)]
fn run_vcam_uninstaller_elevated() -> crate::net::VCamInstallOutcome {
    use crate::net::VCamInstallOutcome;
    use windows::core::{PCWSTR, w};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let ps_args = if let Some(script_path) = find_uninstall_vcam_script_path() {
        let script_str = strip_extended_prefix(&script_path);
        format!("-NoProfile -ExecutionPolicy Bypass -File \"{script_str}\" -Force")
    } else {
        let dll_fallback = find_vcam_dll_path()
            .map(|p| strip_extended_prefix(&p).replace('\'', "''"))
            .unwrap_or_default();
        let inline = format!(
            "$ErrorActionPreference='Stop'; \
             $clsid='{{D8B5E7A1-4C3F-4E9A-9B2D-7F1C6A8E5D01}}'; \
             $dll='{dll_fallback}'; \
             $ring=Join-Path $env:ProgramData 'GubCam\\ipc\\vcam_ring.shm'; \
             if (Test-Path 'HKLM:\\SOFTWARE\\GubCam\\VCam') {{ \
               $p=Get-ItemProperty 'HKLM:\\SOFTWARE\\GubCam\\VCam'; \
               if ($p.PSObject.Properties.Name -contains 'DllPath' -and -not [string]::IsNullOrWhiteSpace($p.DllPath)) {{ $dll=[string]$p.DllPath }}; \
               if ($p.PSObject.Properties.Name -contains 'RingPath' -and -not [string]::IsNullOrWhiteSpace($p.RingPath)) {{ $ring=[string]$p.RingPath }} \
             }}; \
             if (-not [string]::IsNullOrWhiteSpace($dll) -and (Test-Path -LiteralPath $dll -PathType Leaf)) {{ $null = Start-Process -FilePath 'regsvr32.exe' -ArgumentList @('/u', '/s', ('\"' + $dll + '\"')) -Wait -PassThru }}; \
             if (Test-Path \"HKLM:\\SOFTWARE\\Classes\\CLSID\\$clsid\") {{ Remove-Item \"HKLM:\\SOFTWARE\\Classes\\CLSID\\$clsid\" -Recurse -Force }}; \
             if (Test-Path 'HKLM:\\SOFTWARE\\GubCam\\VCam') {{ Remove-Item 'HKLM:\\SOFTWARE\\GubCam\\VCam' -Recurse -Force }}; \
             if (Test-Path 'HKLM:\\SOFTWARE\\GubCam\\Installer') {{ New-ItemProperty -Path 'HKLM:\\SOFTWARE\\GubCam\\Installer' -Name 'VCamInstalled' -Value 0 -PropertyType DWord -Force | Out-Null }}; \
             if ((Test-Path 'HKLM:\\SOFTWARE\\GubCam') -and @(Get-ChildItem 'HKLM:\\SOFTWARE\\GubCam' -ErrorAction SilentlyContinue).Count -eq 0 -and (Get-Item 'HKLM:\\SOFTWARE\\GubCam').ValueCount -eq 0) {{ try {{ Remove-Item 'HKLM:\\SOFTWARE\\GubCam' -Force -ErrorAction Stop }} catch {{}} }}; \
             if (-not [string]::IsNullOrWhiteSpace($ring) -and (Test-Path -LiteralPath $ring -PathType Leaf)) {{ try {{ Remove-Item -LiteralPath $ring -Force -ErrorAction Stop }} catch {{}} }}; \
             exit 0"
        );
        let encoded = encode_powershell_utf16le_base64(&inline);
        format!("-NoProfile -ExecutionPolicy Bypass -EncodedCommand {encoded}")
    };

    let params_wide: Vec<u16> = ps_args.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: w!("powershell.exe"),
        lpParameters: PCWSTR(params_wide.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if let Err(err) = ok {
        let last = unsafe { GetLastError() };
        if last == ERROR_CANCELLED {
            return VCamInstallOutcome::Cancelled;
        }
        return VCamInstallOutcome::Failed(format!("{err}"));
    }

    if sei.hProcess.is_invalid() {
        return if !VirtualCameraSession::is_clsid_registered() {
            VCamInstallOutcome::Success
        } else {
            VCamInstallOutcome::Failed("Elevated helper exited without process handle".to_string())
        };
    }

    unsafe {
        let _ = WaitForSingleObject(sei.hProcess, INFINITE);
    }
    let mut exit_code: u32 = 1;
    let _ = unsafe { GetExitCodeProcess(sei.hProcess, &mut exit_code) };
    unsafe {
        let _ = CloseHandle(sei.hProcess);
    }

    if !VirtualCameraSession::is_clsid_registered() {
        if exit_code != 0 {
            tracing::warn!(
                exit_code,
                "VCam uninstaller returned non-zero exit code after removing CLSID (likely locked vcam_ring.shm)"
            );
        }
        VCamInstallOutcome::Success
    } else {
        VCamInstallOutcome::Failed(format!("exit code {exit_code}"))
    }
}

#[cfg(not(windows))]
fn run_vcam_installer_elevated() -> crate::net::VCamInstallOutcome {
    crate::net::VCamInstallOutcome::Failed("Unsupported platform".to_string())
}

#[cfg(not(windows))]
fn run_vcam_uninstaller_elevated() -> crate::net::VCamInstallOutcome {
    crate::net::VCamInstallOutcome::Failed("Unsupported platform".to_string())
}

impl Drop for VCamHostBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows_vcam::VCamRingConsumer;

    fn temp_ring(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "gubcam_vcam_host_{label}_{}_{}.shm",
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn simulated_consumer_does_not_clobber_real_consumer() {
        let path = temp_ring("sim_vs_real");
        let consumer = VCamRingConsumer::open_or_create(&path).expect("open consumer");
        let mut host = VCamHostBridge::with_ring_path(path.clone());

        host.set_enabled(true);
        assert!(!host.should_publish_frames(), "0 consumers => zero GPU readback");

        // Real OS consumer attaches
        assert_eq!(consumer.add_consumer(), 1);
        assert!(host.should_publish_frames());

        // Toggle simulated consumer ON then OFF -> real consumer count MUST stay 1!
        host.set_simulate_consumer(true);
        assert_eq!(host.active_consumers(), 2);
        host.set_simulate_consumer(false);
        assert_eq!(host.active_consumers(), 1);
        assert!(host.should_publish_frames());

        // Real consumer detaches -> back to 0
        assert_eq!(consumer.remove_consumer(), 0);
        assert!(!host.should_publish_frames());

        host.shutdown();
        drop(host);
        drop(consumer);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn audio_only_freeze_and_privacy_transitions() {
        let path = temp_ring("states");
        let consumer = VCamRingConsumer::open_or_create(&path).expect("open consumer");
        let mut host = VCamHostBridge::with_ring_path(path.clone());

        host.set_enabled(true);
        host.set_simulate_consumer(true);
        assert!(host.should_publish_frames());

        // Publish one frame
        let y = vec![160u8; 640 * 360];
        let uv = vec![128u8; 640 * 180];
        host.write_nv12_frame(640, 360, &y, 640, &uv, 640, 100);
        assert_eq!(host.published_frames(), 1);

        // Freeze pauses GPU readback while consumer keeps live frozen frame
        host.set_freeze_frame(true);
        assert!(!host.should_publish_frames());
        let mut out = vec![0u8; 640 * 360 * 3 / 2];
        let (seq_f, st_f, live_f) = consumer.read_latest_nv12_into(640, 360, &mut out);
        assert_eq!(seq_f, 1);
        assert_eq!(st_f, ProducerState::Frozen);
        assert!(live_f);
        host.set_freeze_frame(false);
        assert!(host.should_publish_frames());

        // Privacy Shield emits fallback instead of live pixels
        host.set_privacy_shield(true);
        assert!(!host.should_publish_frames());
        let (_, st_p, live_p) = consumer.read_latest_nv12_into(640, 360, &mut out);
        assert_eq!(st_p, ProducerState::PrivacyShield);
        assert!(!live_p);
        host.set_privacy_shield(false);

        // Switching to AudioOnly transitions VCam to Offline (Standby) instead of freezing
        host.set_video_source_active(false);
        assert!(!host.should_publish_frames());
        let (_, st_a, live_a) = consumer.read_latest_nv12_into(640, 360, &mut out);
        assert_eq!(st_a, ProducerState::Offline);
        assert!(!live_a);
        assert_eq!(host.status_badge(), "Standby");
        assert_eq!(host.status_badge_for_mode(true), "Standby (Audio-Only)");

        // Returning to CameraAudio resumes streaming
        host.set_video_source_active(true);
        assert!(host.should_publish_frames());

        host.shutdown();
        assert_eq!(host.active_consumers(), 0);
        drop(host);
        drop(consumer);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn powershell_utf16le_base64_matches_expected() {
        // UTF-16LE encoding of "Write-Host 'ok'" verified against .NET Convert.ToBase64String.
        assert_eq!(
            encode_powershell_utf16le_base64("Write-Host 'ok'"),
            "VwByAGkAdABlAC0ASABvAHMAdAAgACcAbwBrACcA"
        );
    }
}
