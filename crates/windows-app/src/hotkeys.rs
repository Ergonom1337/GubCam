//! Global Win32 system hotkeys (`Ctrl+Alt+{M, F, C, R, S, T, 1, 2, 3}`) hosted on a
//! lightweight dedicated `HWND_MESSAGE` thread.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, PostMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    TranslateMessage, UnregisterClassW, GWLP_USERDATA, HWND_MESSAGE, MSG, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_CLOSE, WM_HOTKEY, WNDCLASSW,
};
use winit::event_loop::EventLoopProxy;

use crate::net::AppEvent;

const WM_HOTKEY_SHUTDOWN: u32 = WM_APP + 11;

/// Global shortcut actions dispatched to the main UI event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleMute,
    ToggleFreezePrivacy,
    ToggleCleanFeed,
    ToggleRecording,
    TakeScreenshot,
    ToggleTorch,
    ModeCamera,
    ModeAudio,
    ModeScreen,
}

const HOTKEY_BINDINGS: &[(i32, u32, HotkeyAction, &str)] = &[
    (1, b'M' as u32, HotkeyAction::ToggleMute, "Ctrl+Alt+M"),
    (
        2,
        b'F' as u32,
        HotkeyAction::ToggleFreezePrivacy,
        "Ctrl+Alt+F",
    ),
    (3, b'C' as u32, HotkeyAction::ToggleCleanFeed, "Ctrl+Alt+C"),
    (4, b'R' as u32, HotkeyAction::ToggleRecording, "Ctrl+Alt+R"),
    (5, b'S' as u32, HotkeyAction::TakeScreenshot, "Ctrl+Alt+S"),
    (6, b'T' as u32, HotkeyAction::ToggleTorch, "Ctrl+Alt+T"),
    (7, b'1' as u32, HotkeyAction::ModeCamera, "Ctrl+Alt+1"),
    (8, b'2' as u32, HotkeyAction::ModeAudio, "Ctrl+Alt+2"),
    (9, b'3' as u32, HotkeyAction::ModeScreen, "Ctrl+Alt+3"),
];

struct HotkeyWndContext {
    proxy: EventLoopProxy<AppEvent>,
}

/// Lifecycle handle for the global Win32 hotkey listener thread.
pub struct GlobalHotkeys {
    hwnd_raw: Arc<AtomicIsize>,
    worker: Option<JoinHandle<()>>,
}

impl GlobalHotkeys {
    /// Spawns the `HWND_MESSAGE` thread and registers `Ctrl+Alt+{M,F,C,R,S,T,1,2,3}`.
    pub fn start(proxy: EventLoopProxy<AppEvent>) -> Result<Self, String> {
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let hwnd_raw_worker = hwnd_raw.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<usize, String>>(1);

        let worker = thread::Builder::new()
            .name("gubcam-hotkeys".to_string())
            .spawn(move || {
                run_hotkey_thread(proxy, hwnd_raw_worker, ready_tx);
            })
            .map_err(|e| format!("Failed to spawn global hotkey thread: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok(count)) => {
                tracing::info!(registered = count, "Global Win32 hotkeys registered");
                Ok(Self {
                    hwnd_raw,
                    worker: Some(worker),
                })
            }
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err("Global hotkey thread exited unexpectedly during init".to_string())
            }
        }
    }
}

impl Drop for GlobalHotkeys {
    fn drop(&mut self) {
        let raw = self.hwnd_raw.swap(0, Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_HOTKEY_SHUTDOWN, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn action_from_id(id: i32) -> Option<HotkeyAction> {
    HOTKEY_BINDINGS
        .iter()
        .find(|(bid, _, _, _)| *bid == id)
        .map(|(_, _, action, _)| *action)
}

fn run_hotkey_thread(
    proxy: EventLoopProxy<AppEvent>,
    hwnd_raw: Arc<AtomicIsize>,
    ready_tx: mpsc::SyncSender<Result<usize, String>>,
) {
    let class_name = w!("GubCamHotkeyMessageWindow");

    let hmod = match unsafe { GetModuleHandleW(None) } {
        Ok(m) => m,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {e}")));
            return;
        }
    };
    let hinst = HINSTANCE(hmod.0);

    let wc = WNDCLASSW {
        lpfnWndProc: Some(hotkey_wnd_proc),
        hInstance: hinst,
        lpszClassName: class_name,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&wc) };
    let registered_class = atom != 0;

    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("GubCamHotkeyHost"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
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
            let _ = ready_tx.send(Err(format!("CreateWindowExW(HWND_MESSAGE) failed: {e}")));
            return;
        }
    };

    let ctx_box = Box::new(HotkeyWndContext { proxy });
    let ctx_ptr = Box::into_raw(ctx_box);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);
    }

    let modifiers = HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0);
    let mut registered_ids = Vec::with_capacity(HOTKEY_BINDINGS.len());
    for &(id, vk, _action, label) in HOTKEY_BINDINGS {
        match unsafe { RegisterHotKey(Some(hwnd), id, modifiers, vk) } {
            Ok(()) => registered_ids.push(id),
            Err(err) => {
                tracing::warn!(hotkey = label, error = %err, "Failed to register global hotkey");
            }
        }
    }

    hwnd_raw.store(hwnd.0 as isize, Ordering::SeqCst);
    let _ = ready_tx.send(Ok(registered_ids.len()));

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

        for id in registered_ids {
            let _ = UnregisterHotKey(Some(hwnd), id);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(ctx_ptr));
        let _ = DestroyWindow(hwnd);
        if registered_class {
            let _ = UnregisterClassW(class_name, Some(hinst));
        }
    }
    hwnd_raw.store(0, Ordering::SeqCst);
}

unsafe extern "system" fn hotkey_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const HotkeyWndContext;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if let Some(action) = action_from_id(wparam.0 as i32) {
                    let _ = ctx.proxy.send_event(AppEvent::Hotkey(action));
                }
            }
            LRESULT(0)
        }
        WM_HOTKEY_SHUTDOWN | WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
