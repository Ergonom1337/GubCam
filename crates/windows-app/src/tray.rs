//! Native Win32 System Tray controller built purely on `windows-rs`
//! (`Win32_UI_Shell`, `Win32_UI_WindowsAndMessaging`, `Win32_Graphics_Gdi`).
//!
//! Runs a lightweight dedicated message-loop thread hosting a hidden `HWND_MESSAGE`
//! window with a programmatically generated 32x32 RGBA squircle lens `HICON`.
//! Strictly zero Windows Registry touches.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    SetWindowLongPtrW, TrackPopupMenuEx, TranslateMessage, UnregisterClassW, GWLP_USERDATA, HICON,
    ICONINFO, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONDBLCLK,
    WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};
use winit::event_loop::EventLoopProxy;

use crate::net::{AppEvent, TrayCommand};

const TRAY_ICON_UID: u32 = 0x4743_5452; // "GCTR"
const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_TRAY_SHUTDOWN: u32 = WM_APP + 2;

const MENU_ID_TOGGLE_WINDOW: usize = 1001;
const MENU_ID_TOGGLE_MUTE: usize = 1002;
const MENU_ID_TOGGLE_CLEAN_FEED: usize = 1003;
const MENU_ID_TOGGLE_VCAM: usize = 1004;
const MENU_ID_QUIT: usize = 1005;

struct TrayWndContext {
    proxy: EventLoopProxy<AppEvent>,
    hicon: HICON,
    wm_taskbar_created: u32,
}

/// Lifecycle handle for the native Windows System Tray icon & menu thread.
pub struct SystemTray {
    hwnd_raw: Arc<AtomicIsize>,
    worker: Option<JoinHandle<()>>,
}

impl SystemTray {
    /// Spawns the lightweight System Tray message-loop thread and registers the tray icon.
    pub fn new(proxy: EventLoopProxy<AppEvent>, accent_rgb: [u8; 3]) -> Result<Self, String> {
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let hwnd_raw_worker = hwnd_raw.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let worker = thread::Builder::new()
            .name("gubcam-sys-tray".to_string())
            .spawn(move || {
                run_tray_thread(proxy, accent_rgb, hwnd_raw_worker, ready_tx);
            })
            .map_err(|e| format!("Failed to spawn system tray thread: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                hwnd_raw,
                worker: Some(worker),
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err("System tray thread exited unexpectedly during initialization".to_string())
            }
        }
    }
}

impl Drop for SystemTray {
    fn drop(&mut self) {
        let raw = self.hwnd_raw.swap(0, Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_TRAY_SHUTDOWN, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn run_tray_thread(
    proxy: EventLoopProxy<AppEvent>,
    accent_rgb: [u8; 3],
    hwnd_raw: Arc<AtomicIsize>,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
) {
    let class_name = w!("GubCamTrayMessageWindow");

    let hmod = match unsafe { GetModuleHandleW(None) } {
        Ok(m) => m,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {e}")));
            return;
        }
    };
    let hinst = HINSTANCE(hmod.0);

    let wc = WNDCLASSW {
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinst,
        lpszClassName: class_name,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&wc) };
    let registered_class = atom != 0;

    // Use a hidden top-level WS_OVERLAPPED window (not HWND_MESSAGE) so SetForegroundWindow()
    // succeeds for menu auto-dismiss and Explorer broadcasts TaskbarCreated on restart.
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("GubCamTrayHost"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        )
    } {
        Ok(h) => h,
        Err(e) => {
            if registered_class {
                unsafe {
                    let _ = UnregisterClassW(class_name, Some(hinst));
                }
            }
            let _ = ready_tx.send(Err(format!("CreateWindowExW(tray host) failed: {e}")));
            return;
        }
    };

    let hicon = match create_gubcam_tray_icon(accent_rgb) {
        Ok(icon) => icon,
        Err(err) => {
            unsafe {
                let _ = DestroyWindow(hwnd);
                if registered_class {
                    let _ = UnregisterClassW(class_name, Some(hinst));
                }
            }
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let wm_taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let ctx_box = Box::new(TrayWndContext {
        proxy,
        hicon,
        wm_taskbar_created,
    });
    let ctx_ptr = Box::into_raw(ctx_box);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);
    }

    let mut nid = build_notify_icon_data(hwnd, hicon);
    let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
    if !added {
        unsafe {
            let _ = DestroyIcon(hicon);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ctx_ptr));
            let _ = DestroyWindow(hwnd);
            if registered_class {
                let _ = UnregisterClassW(class_name, Some(hinst));
            }
        }
        let _ = ready_tx.send(Err(
            "Shell_NotifyIconW(NIM_ADD) returned FALSE (explorer tray unavailable)".to_string(),
        ));
        return;
    }

    hwnd_raw.store(hwnd.0 as isize, Ordering::SeqCst);
    let _ = ready_tx.send(Ok(()));

    let mut msg = MSG::default();
    unsafe {
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }

        // Clean teardown: remove tray icon, free icon, destroy hidden window, drop context.
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        let _ = DestroyIcon(hicon);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(ctx_ptr));
        let _ = DestroyWindow(hwnd);
        if registered_class {
            let _ = UnregisterClassW(class_name, Some(hinst));
        }
    }
    hwnd_raw.store(0, Ordering::SeqCst);
}

fn build_notify_icon_data(hwnd: HWND, hicon: HICON) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_UID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: hicon,
        ..Default::default()
    };
    let tooltip = "GubCam - Camera, Mic & Screen Hub";
    for (dst, ch) in nid.szTip.iter_mut().zip(tooltip.encode_utf16().take(127)) {
        *dst = ch;
    }
    nid
}

/// Synthesizes a 32x32 RGBA squircle lens icon in the active GubCam accent color.
fn create_gubcam_tray_icon(_accent_rgb: [u8; 3]) -> Result<HICON, String> {
    const SIZE: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // Top-down 32-bit BGRA DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0, // BI_RGB
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbm_color =
        unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) }
            .map_err(|e| format!("CreateDIBSection failed: {e}"))?;

    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        }
        return Err("CreateDIBSection returned null pixel buffer".to_string());
    }

    let pixels = unsafe {
        std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), (SIZE * SIZE * 4) as usize)
    };
    blit_embedded_icon_bgra(pixels, SIZE as usize);

    let mask_bits = [0u8; (SIZE * SIZE / 8) as usize];
    let hbm_mask = unsafe { CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bits.as_ptr().cast())) };
    if hbm_mask.is_invalid() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        }
        return Err("CreateBitmap(mask) failed".to_string());
    }

    let icon_info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon_res = unsafe { CreateIconIndirect(&icon_info) };

    // Always clean up temporary GDI bitmaps immediately after CreateIconIndirect copies them.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
    }

    hicon_res.map_err(|e| format!("CreateIconIndirect failed: {e}"))
}

/// Downsamples the embedded 64×64 straight-RGBA GubCam icon (`assets/gubcam_64.rgba`)
/// into a crisp 32×32 top-down BGRA DIB buffer for the Windows System Tray.
fn blit_embedded_icon_bgra(buf: &mut [u8], size: usize) {
    use crate::m3e_ui::icon::{ICON_HEIGHT, ICON_RGBA_BYTES, ICON_WIDTH};
    let sw = ICON_WIDTH as usize;
    let sh = ICON_HEIGHT as usize;
    for y in 0..size {
        for x in 0..size {
            let sx0 = (x * sw) / size;
            let sy0 = (y * sh) / size;
            let sx1 = (((x + 1) * sw) / size).min(sw).max(sx0 + 1);
            let sy1 = (((y + 1) * sh) / size).min(sh).max(sy0 + 1);
            let mut ra = 0u32;
            let mut ga = 0u32;
            let mut ba = 0u32;
            let mut aa = 0u32;
            let mut count = 0u32;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let i = (sy * sw + sx) * 4;
                    let a = ICON_RGBA_BYTES[i + 3] as u32;
                    ra += ICON_RGBA_BYTES[i] as u32 * a;
                    ga += ICON_RGBA_BYTES[i + 1] as u32 * a;
                    ba += ICON_RGBA_BYTES[i + 2] as u32 * a;
                    aa += a;
                    count += 1;
                }
            }
            let out_a = (aa / count.max(1)).min(255) as u8;
            let (r, g, b) = if aa > 0 {
                (
                    (ra / aa).min(255) as u8,
                    (ga / aa).min(255) as u8,
                    (ba / aa).min(255) as u8,
                )
            } else {
                (0, 0, 0)
            };
            let idx = (y * size + x) * 4;
            buf[idx] = b;
            buf[idx + 1] = g;
            buf[idx + 2] = r;
            buf[idx + 3] = out_a;
        }
    }
}

/// Legacy fallback helper retained for compatibility.
#[allow(dead_code)]
fn paint_squircle_lens_bgra(buf: &mut [u8], size: usize, accent_rgb: [u8; 3]) {
    let half = (size as f32) * 0.5;
    let [ar, ag, ab] = accent_rgb;

    for y in 0..size {
        for x in 0..size {
            let nx = ((x as f32 + 0.5) - half) / (half - 1.5);
            let ny = ((y as f32 + 0.5) - half) / (half - 1.5);

            // Superellipse n=4 squircle SDF
            let sq = (nx.abs().powi(4) + ny.abs().powi(4)).powf(0.25);
            let alpha_outer = ((1.0 - sq) * 14.0 + 0.5).clamp(0.0, 1.0);

            let idx = (y * size + x) * 4;
            if alpha_outer <= 0.001 {
                buf[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                continue;
            }

            let dist = (nx * nx + ny * ny).sqrt();
            // Subtle top-left to bottom-right gradient on the accent squircle
            let shade = (1.08 - 0.18 * (nx + ny) * 0.5).clamp(0.82, 1.15);
            let mut r = (ar as f32 * shade).clamp(0.0, 255.0);
            let mut g = (ag as f32 * shade).clamp(0.0, 255.0);
            let mut b = (ab as f32 * shade).clamp(0.0, 255.0);

            // Outer white aperture ring
            if (0.44..=0.62).contains(&dist) {
                let ring_edge = ((0.62 - dist).min(dist - 0.44) * 28.0).clamp(0.0, 1.0);
                r = r + (248.0 - r) * ring_edge;
                g = g + (250.0 - g) * ring_edge;
                b = b + (255.0 - b) * ring_edge;
            } else if dist < 0.44 {
                // Dark optical lens core
                let core = ((0.44 - dist) * 24.0).clamp(0.0, 1.0);
                r = r + (18.0 - r) * core;
                g = g + (22.0 - g) * core;
                b = b + (36.0 - b) * core;
            }

            // Specular highlight dot inside upper-left of lens
            let hx = nx + 0.15;
            let hy = ny + 0.15;
            let hdist = (hx * hx + hy * hy).sqrt();
            if hdist < 0.15 {
                let spec = ((0.15 - hdist) * 14.0).clamp(0.0, 0.92);
                r = r + (255.0 - r) * spec;
                g = g + (255.0 - g) * spec;
                b = b + (255.0 - b) * spec;
            }

            // Straight 32-bit BGRA for crisp Windows 11 taskbar alpha compositing
            let a_u8 = (alpha_outer * 255.0).round().clamp(0.0, 255.0) as u8;
            buf[idx] = b.round().clamp(0.0, 255.0) as u8;
            buf[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            buf[idx + 2] = r.round().clamp(0.0, 255.0) as u8;
            buf[idx + 3] = a_u8;
        }
    }
}

fn show_tray_context_menu(hwnd: HWND, proxy: &EventLoopProxy<AppEvent>) {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(hmenu, MF_STRING, MENU_ID_TOGGLE_WINDOW, w!("Show / Hide GubCam"));
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            MENU_ID_TOGGLE_MUTE,
            w!("Toggle Mute Mic (Ctrl+Alt+M)"),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            MENU_ID_TOGGLE_CLEAN_FEED,
            w!("Toggle Clean Feed"),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            MENU_ID_TOGGLE_VCAM,
            w!("Toggle Virtual Camera"),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, MENU_ID_QUIT, w!("Quit GubCam"));

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let _ = SetForegroundWindow(hwnd);
            let flags = (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN).0;
            let cmd = TrackPopupMenuEx(hmenu, flags, pt.x, pt.y, hwnd, None);
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));

            let tray_cmd = match cmd.0 as usize {
                MENU_ID_TOGGLE_WINDOW => Some(TrayCommand::ToggleWindow),
                MENU_ID_TOGGLE_MUTE => Some(TrayCommand::ToggleMute),
                MENU_ID_TOGGLE_CLEAN_FEED => Some(TrayCommand::ToggleCleanFeed),
                MENU_ID_TOGGLE_VCAM => Some(TrayCommand::ToggleVCam),
                MENU_ID_QUIT => Some(TrayCommand::Quit),
                _ => None,
            };
            if let Some(c) = tray_cmd {
                let _ = proxy.send_event(AppEvent::TrayCommand(c));
            }
        }
        let _ = DestroyMenu(hmenu);
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_ICON => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayWndContext;
            if !ptr.is_null() {
                let ctx = &*ptr;
                let event = (lparam.0 & 0xFFFF) as u32;
                match event {
                    WM_LBUTTONDBLCLK => {
                        let _ = ctx
                            .proxy
                            .send_event(AppEvent::TrayCommand(TrayCommand::ToggleWindow));
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        show_tray_context_menu(hwnd, &ctx.proxy);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_TRAY_SHUTDOWN | WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayWndContext;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if ctx.wm_taskbar_created != 0 && msg == ctx.wm_taskbar_created {
                    let nid = build_notify_icon_data(hwnd, ctx.hicon);
                    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}
