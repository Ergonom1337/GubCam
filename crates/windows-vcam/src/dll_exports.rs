//! Standard Windows COM in-proc server exports (`DllMain`, `DllGetClassObject`,
//! `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`).
//!
//! IMPORTANT: `DllRegisterServer` / `DllUnregisterServer` are NEVER invoked automatically
//! by code or tests. They run only when the user explicitly executes `regsvr32 windows_vcam.dll`
//! via `scripts/install_vcam.ps1`.

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, E_POINTER, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HINSTANCE, HMODULE,
    S_FALSE, S_OK,
};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
};
use windows_core::{BOOL, GUID, HRESULT, Interface, PCWSTR};

use crate::mf_source::VCamClassFactory;

pub const VCAM_CLSID_STR: &str = "{D8B5E7A1-4C3F-4E9A-9B2D-7F1C6A8E5D01}";
pub const VCAM_CLSID: GUID = GUID::from_u128(0xd8b5e7a1_4c3f_4e9a_9b2d_7f1c6a8e5d01);
const VCAM_SOURCE_DESC: &str = "GubCam Virtual Camera Source";
const DLL_PROCESS_ATTACH: u32 = 1;
const SELFREG_E_CLASS: HRESULT = HRESULT(0x8004_0201_u32 as i32);

static DLL_MODULE: AtomicIsize = AtomicIsize::new(0);
static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[inline]
pub(crate) fn inc_active_objects() {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
}

#[inline]
pub(crate) fn dec_active_objects() {
    let mut cur = ACTIVE_OBJECTS.load(Ordering::Acquire);
    while cur > 0 {
        match ACTIVE_OBJECTS.compare_exchange_weak(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

#[inline]
pub(crate) fn inc_server_locks() {
    SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
}

#[inline]
pub(crate) fn dec_server_locks() {
    let mut cur = SERVER_LOCKS.load(Ordering::Acquire);
    while cur > 0 {
        match SERVER_LOCKS.compare_exchange_weak(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

/// Windows DLL entry point.
///
/// # Safety
/// Invoked by the Windows OS loader with a valid `HINSTANCE` module handle.
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst_dll: HINSTANCE,
    fdw_reason: u32,
    _lpv_reserved: *mut core::ffi::c_void,
) -> BOOL {
    if fdw_reason == DLL_PROCESS_ATTACH {
        DLL_MODULE.store(hinst_dll.0 as isize, Ordering::Release);
    }
    BOOL(1)
}

/// Standard COM in-process server class factory entry point.
///
/// # Safety
/// `rclsid`, `riid`, and `ppv` must be valid pointers (or null, which returns `E_POINTER`).
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut core::ffi::c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    unsafe { *ppv = core::ptr::null_mut() };

    if unsafe { *rclsid } != VCAM_CLSID {
        return CLASS_E_CLASSNOTAVAILABLE;
    }

    let factory: IClassFactory = VCamClassFactory::new().into();
    unsafe { factory.query(riid, ppv) }
}

/// Reports whether the COM DLL has zero active objects and zero server locks.
///
/// # Safety
/// Standard COM export with no raw pointer preconditions.
#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

fn set_reg_sz(hkey: HKEY, name: Option<&str>, value: &str) -> Result<(), HRESULT> {
    let name_wide = name.map(to_wide_null);
    let name_ptr = name_wide
        .as_ref()
        .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    let value_wide = to_wide_null(value);
    let bytes =
        unsafe { core::slice::from_raw_parts(value_wide.as_ptr().cast::<u8>(), value_wide.len() * 2) };
    let status = unsafe { RegSetValueExW(hkey, name_ptr, None, REG_SZ, Some(bytes)) };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(hr_from_win32(status.0))
    }
}

#[inline]
const fn hr_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        HRESULT(0)
    } else {
        HRESULT(((code & 0x0000_FFFF) | 0x8007_0000) as i32)
    }
}

fn current_dll_path() -> Result<String, HRESULT> {
    let module_raw = DLL_MODULE.load(Ordering::Acquire);
    let module = if module_raw == 0 {
        None
    } else {
        Some(HMODULE(module_raw as *mut core::ffi::c_void))
    };
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetModuleFileNameW(module, &mut buf) };
    if len == 0 {
        return Err(SELFREG_E_CLASS);
    }
    Ok(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Registers `VCAM_CLSID` under `HKLM\SOFTWARE\Classes\CLSID` when invoked via `regsvr32`.
///
/// # Safety
/// Modifies `HKLM` registry keys; intended to be called only by `regsvr32.exe` when elevated.
#[no_mangle]
pub unsafe extern "system" fn DllRegisterServer() -> HRESULT {
    let dll_path = match current_dll_path() {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let clsid_key_path = format!("SOFTWARE\\Classes\\CLSID\\{VCAM_CLSID_STR}");
    let inproc_key_path = format!("{clsid_key_path}\\InprocServer32");

    let clsid_wide = to_wide_null(&clsid_key_path);
    let mut h_clsid = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(clsid_wide.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut h_clsid,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return hr_from_win32(status.0);
    }
    let res = set_reg_sz(h_clsid, None, VCAM_SOURCE_DESC);
    unsafe {
        let _ = RegCloseKey(h_clsid);
    }
    if let Err(hr) = res {
        return hr;
    }

    let inproc_wide = to_wide_null(&inproc_key_path);
    let mut h_inproc = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(inproc_wide.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut h_inproc,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return hr_from_win32(status.0);
    }
    let res1 = set_reg_sz(h_inproc, None, &dll_path);
    let res2 = set_reg_sz(h_inproc, Some("ThreadingModel"), "Both");
    unsafe {
        let _ = RegCloseKey(h_inproc);
    }
    if let Err(hr) = res1.and(res2) {
        return hr;
    }

    S_OK
}

/// Removes `VCAM_CLSID` from `HKLM\SOFTWARE\Classes\CLSID` when invoked via `regsvr32 /u`.
///
/// # Safety
/// Modifies `HKLM` registry keys; intended to be called only by `regsvr32.exe /u` when elevated.
#[no_mangle]
pub unsafe extern "system" fn DllUnregisterServer() -> HRESULT {
    let clsid_key_path = format!("SOFTWARE\\Classes\\CLSID\\{VCAM_CLSID_STR}");
    let clsid_wide = to_wide_null(&clsid_key_path);
    let status = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(clsid_wide.as_ptr())) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        S_OK
    } else {
        hr_from_win32(status.0)
    }
}
