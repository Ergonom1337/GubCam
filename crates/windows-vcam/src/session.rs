//! `MFCreateVirtualCamera` session wrapper for registering a session-scoped
//! Windows 11 Software Virtual Camera pointing at `VCAM_CLSID`.
//!
//! Runs Media Foundation lifecycle (`CoInitializeEx(COINIT_MULTITHREADED)` -> `MFStartup` ->
//! `MFCreateVirtualCamera` -> `Start` -> `Stop` / `Remove` / `Shutdown` -> `MFShutdown` ->
//! `CoUninitialize`) on a dedicated MTA worker thread so calling from a `winit` STA UI thread
//! never triggers `MF_E_NOT_INITIALIZED`, COM apartment mismatch, or Windows Capability Access
//! Manager UI-thread deadlocks.

use std::sync::mpsc;
use std::sync::OnceLock;
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{ERROR_SUCCESS, RPC_E_CHANGED_MODE};
use windows::Win32::Media::MediaFoundation::{
    IMFVirtualCamera, MF_VERSION, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup,
    MFVirtualCameraAccess, MFVirtualCameraAccess_CurrentUser, MFVirtualCameraLifetime,
    MFVirtualCameraLifetime_Session, MFVirtualCameraType,
    MFVirtualCameraType_SoftwareCameraSource,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW,
};
use windows_core::{GUID, HRESULT, Interface, PCWSTR, s, w};

use crate::dll_exports::VCAM_CLSID_STR;

type FnMFCreateVirtualCamera = unsafe extern "system" fn(
    r#type: MFVirtualCameraType,
    lifetime: MFVirtualCameraLifetime,
    access: MFVirtualCameraAccess,
    friendlyname: PCWSTR,
    sourceid: PCWSTR,
    categories: *const GUID,
    categorycount: u32,
    virtualcamera: *mut *mut core::ffi::c_void,
) -> HRESULT;

/// Dynamically loads `mfsensorgroup.dll!MFCreateVirtualCamera` so Windows 10 (where
/// `mfsensorgroup.dll` may exist WITHOUT the `MFCreateVirtualCamera` export) never crashes
/// at process startup with an entry-point-not-found loader dialog.
///
/// The loaded module handle is intentionally kept alive for the lifetime of the process so
/// `IMFVirtualCamera` vtables remain valid.
fn resolve_mf_create_virtual_camera() -> Option<FnMFCreateVirtualCamera> {
    static PROC: OnceLock<Option<usize>> = OnceLock::new();
    let addr = *PROC.get_or_init(|| unsafe {
        let hmod = LoadLibraryW(w!("mfsensorgroup.dll")).ok()?;
        let proc = GetProcAddress(hmod, s!("MFCreateVirtualCamera"))?;
        Some(proc as usize)
    });
    addr.map(|p| unsafe { core::mem::transmute::<usize, FnMFCreateVirtualCamera>(p) })
}

pub struct VirtualCameraSession {
    stop_tx: Option<mpsc::SyncSender<()>>,
    worker: Option<JoinHandle<()>>,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

impl VirtualCameraSession {
    /// Read-only check whether `VCAM_CLSID` is registered under `HKLM\SOFTWARE\Classes\CLSID\...\InprocServer32`.
    pub fn is_clsid_registered() -> bool {
        let subkey = format!("SOFTWARE\\Classes\\CLSID\\{VCAM_CLSID_STR}\\InprocServer32");
        let wide = to_wide_null(&subkey);
        let mut hkey = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide.as_ptr()),
                None,
                KEY_READ,
                &mut hkey,
            )
        };
        if status == ERROR_SUCCESS {
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            true
        } else {
            false
        }
    }

    /// Checks whether the current OS dynamically exports `mfsensorgroup.dll!MFCreateVirtualCamera`
    /// (Windows 11 / build 22000+ Virtual Camera API).
    ///
    /// Note: Windows 10 22H2 ships `mfsensorgroup.dll` *without* `MFCreateVirtualCamera`, so
    /// checking file existence alone causes false positives.
    pub fn is_os_supported() -> bool {
        resolve_mf_create_virtual_camera().is_some()
    }

    /// Creates and starts a session-scoped software virtual camera backed by `VCAM_CLSID`
    /// on a dedicated MTA Media Foundation thread.
    pub fn start_session_camera(friendly_name: &str) -> Result<Self, String> {
        let Some(mf_create_vcam) = resolve_mf_create_virtual_camera() else {
            return Err(
                "Windows Virtual Camera API (MFCreateVirtualCamera) is not available on this OS (requires Windows 11)"
                    .to_string(),
            );
        };
        if !Self::is_clsid_registered() {
            return Err(format!(
                "Virtual camera COM CLSID {VCAM_CLSID_STR} is not registered in HKLM. Run scripts/install_vcam.ps1 first."
            ));
        }

        let name_owned = friendly_name.to_string();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(1);

        let worker = thread::Builder::new()
            .name("gubcam-vcam-session".to_string())
            .spawn(move || {
                let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let com_owned = com_hr.is_ok();
                if com_hr.is_err() && com_hr != RPC_E_CHANGED_MODE {
                    let _ = ready_tx.send(Err(format!(
                        "CoInitializeEx(COINIT_MULTITHREADED) failed: 0x{:08X}",
                        com_hr.0
                    )));
                    return;
                }

                if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) } {
                    if com_owned {
                        unsafe { CoUninitialize() };
                    }
                    let _ = ready_tx.send(Err(format!("MFStartup failed: {e}")));
                    return;
                }

                let name_wide = to_wide_null(&name_owned);
                let clsid_wide = to_wide_null(VCAM_CLSID_STR);

                // Pass NULL/0 so MFCreateVirtualCamera registers all default KS capture categories
                // (KSCATEGORY_VIDEO_CAMERA, KSCATEGORY_VIDEO, KSCATEGORY_CAPTURE) required for
                // DirectShow (CLSID_VideoInputDeviceCategory) apps such as Telegram Desktop.
                let mut raw_camera: *mut core::ffi::c_void = core::ptr::null_mut();
                let hr = unsafe {
                    mf_create_vcam(
                        MFVirtualCameraType_SoftwareCameraSource,
                        MFVirtualCameraLifetime_Session,
                        MFVirtualCameraAccess_CurrentUser,
                        PCWSTR(name_wide.as_ptr()),
                        PCWSTR(clsid_wide.as_ptr()),
                        core::ptr::null(),
                        0,
                        &mut raw_camera,
                    )
                };
                let camera: IMFVirtualCamera = match hr.ok().and_then(|()| {
                    if raw_camera.is_null() {
                        Err(windows_core::Error::from_hresult(HRESULT(
                            0x8000_4003_u32 as i32,
                        )))
                    } else {
                        Ok(unsafe { Interface::from_raw(raw_camera) })
                    }
                }) {
                    Ok(cam) => cam,
                    Err(e) => {
                        unsafe {
                            let _ = MFShutdown();
                            if com_owned {
                                CoUninitialize();
                            }
                        }
                        let _ = ready_tx.send(Err(format!("MFCreateVirtualCamera failed: {e}")));
                        return;
                    }
                };

                if let Err(e) = unsafe { camera.Start(None) } {
                    unsafe {
                        let _ = camera.Remove();
                        let _ = camera.Shutdown();
                        drop(camera);
                        let _ = MFShutdown();
                        if com_owned {
                            CoUninitialize();
                        }
                    }
                    let _ = ready_tx.send(Err(format!("IMFVirtualCamera::Start failed: {e}")));
                    return;
                }

                let _ = ready_tx.send(Ok(()));

                // Stay alive in MTA until `stop()` / `Drop` signals shutdown.
                let _ = stop_rx.recv();

                unsafe {
                    let _ = camera.Stop();
                    let _ = camera.Remove();
                    let _ = camera.Shutdown();
                    drop(camera);
                    let _ = MFShutdown();
                    if com_owned {
                        CoUninitialize();
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn VCam session thread: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop_tx: Some(stop_tx),
                worker: Some(worker),
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err("VCam session thread exited unexpectedly during startup".to_string())
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for VirtualCameraSession {
    fn drop(&mut self) {
        self.stop();
    }
}
