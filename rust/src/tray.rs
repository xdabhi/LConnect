//! Windows background mode: `lconnect-gui --tray`.
//!
//! One small process runs the daemon (devices, curves, lighting, LCD) and puts an icon
//! in the notification area. "Open LConnect" starts the window as a separate process,
//! and closing the window ends that process, so nothing heavy stays in memory while
//! you aren't looking at it. Started at login through the HKCU Run key (`lconnect
//! autostart on`, or the Settings page).

use crate::service::Service;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const WM_SERVICE_ENDED: u32 = WM_APP + 2;
const ID_OPEN: usize = 1;
const ID_AUTOSTART: usize = 2;
const ID_QUIT: usize = 3;

static SERVICE: OnceLock<Arc<Service>> = OnceLock::new();
static ICON: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicIsize = AtomicIsize::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn copy_into(dst: &mut [u16], s: &str) {
    for (d, c) in dst.iter_mut().zip(s.encode_utf16().chain([0])) {
        *d = c;
    }
    if let Some(last) = dst.last_mut() {
        *last = 0;
    }
}

/// The app icon as an HICON (32 px), or Windows' default one.
unsafe fn make_icon() -> HICON {
    let size = 32u32;
    if let Some(rgba) = crate::draw::app_icon_rgba(size) {
        // CreateIcon wants BGRA rows and an AND mask (all zero: the alpha channel decides)
        let bgra: Vec<u8> = rgba.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        let mask = vec![0u8; (size * size / 8) as usize];
        let h = CreateIcon(GetModuleHandleW(std::ptr::null()), size as i32, size as i32, 1, 32, mask.as_ptr(), bgra.as_ptr());
        if !h.is_null() {
            return h;
        }
    }
    LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
}

unsafe fn notify(hwnd: HWND, op: u32, balloon: Option<&str>) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = ICON.load(Ordering::SeqCst) as HICON;
    copy_into(&mut nid.szTip, "LConnect");
    if let Some(text) = balloon {
        nid.uFlags |= NIF_INFO;
        copy_into(&mut nid.szInfoTitle, "LConnect");
        copy_into(&mut nid.szInfo, text);
    }
    Shell_NotifyIconW(op, &nid);
}

/// Bring the window forward if it is open, otherwise start it.
fn open_window() {
    unsafe {
        let w = FindWindowW(std::ptr::null(), wide("LConnect").as_ptr());
        if !w.is_null() {
            ShowWindow(w, SW_RESTORE);
            SetForegroundWindow(w);
            return;
        }
    }
    let gui = crate::platform::sibling_exe("lconnect-gui").unwrap_or_else(|| "lconnect-gui.exe".into());
    if let Err(e) = crate::platform::spawn_detached(std::process::Command::new(gui)) {
        log::error!("cannot open the LConnect window: {e}");
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let auto = crate::platform::autostart_enabled();
    AppendMenuW(menu, MF_STRING, ID_OPEN, wide("Open LConnect").as_ptr());
    AppendMenuW(menu, MF_STRING | if auto { MF_CHECKED } else { MF_UNCHECKED }, ID_AUTOSTART, wide("Start with Windows").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, ID_QUIT, wide("Quit").as_ptr());
    SetMenuDefaultItem(menu, ID_OPEN as u32, 0);
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    // needed so the menu closes when you click elsewhere
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, 0, hwnd, std::ptr::null());
    DestroyMenu(menu);
    match cmd as usize {
        ID_OPEN => open_window(),
        ID_AUTOSTART => {
            if let Err(e) = crate::platform::set_autostart(!auto) {
                log::error!("autostart: {e:#}");
                notify(hwnd, NIM_MODIFY, Some(&format!("Couldn't change Start with Windows: {e}")));
            }
        }
        ID_QUIT => {
            if let Some(s) = SERVICE.get() {
                s.request_stop();
            } else {
                PostQuitMessage(0);
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match lp as u32 {
                WM_LBUTTONUP => open_window(),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_SERVICE_ENDED => {
            notify(hwnd, NIM_DELETE, None);
            PostQuitMessage(0);
            0
        }
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if wp != 0 {
                // Windows is signing out or shutting down: let the service put the
                // devices back the way it does on a normal stop, then go.
                if let Some(s) = SERVICE.get() {
                    s.request_stop();
                }
            }
            0
        }
        _ if msg as isize == TASKBAR_CREATED.load(Ordering::SeqCst) && msg != 0 => {
            // Explorer restarted: the icon was lost
            notify(hwnd, NIM_ADD, None);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Run the daemon with a tray icon until Quit (or sign-out).
pub fn run() -> anyhow::Result<()> {
    // Already running? Then this start only opens the window.
    let mut probe = crate::ipc::IpcClient::new(None, std::time::Duration::from_secs(1));
    if probe.call("ping", Default::default()).is_ok() {
        open_window();
        return Ok(());
    }
    let svc = Service::new(None)?;
    let _ = SERVICE.set(Arc::clone(&svc));

    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide("LConnectTray");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) as isize, Ordering::SeqCst);
        // A hidden top-level window (not message-only: those miss TaskbarCreated and
        // the end-of-session messages).
        let hwnd = CreateWindowExW(0, class.as_ptr(), wide("LConnect tray").as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), hinst, std::ptr::null());
        if hwnd.is_null() {
            anyhow::bail!("cannot create the tray window");
        }
        ICON.store(make_icon() as isize, Ordering::SeqCst);
        notify(hwnd, NIM_ADD, None);

        let hwnd_val = hwnd as isize;
        let runner = Arc::clone(&svc);
        let worker = std::thread::Builder::new().name("service".into()).spawn(move || {
            if let Err(e) = runner.run() {
                log::error!("service stopped: {e:#}");
            }
            PostMessageW(hwnd_val as HWND, WM_SERVICE_ENDED, 0, 0);
        })?;

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        svc.request_stop();
        let _ = worker.join();
        notify(hwnd, NIM_DELETE, None);
        DestroyWindow(hwnd);
    }
    Ok(())
}
