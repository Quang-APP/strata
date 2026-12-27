//! `Shell_NotifyIcon`, behind a window that is never shown.

use std::{cell::RefCell, io};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE,
                NIM_MODIFY, NOTIFYICONDATAW, NOTIFY_ICON_DATA_FLAGS, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
                DestroyMenu, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON,
                ICONINFO, IsIconic, KillTimer, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
                PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SW_RESTORE,
                SetForegroundWindow, SetTimer, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
                TrackPopupMenu, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL,
                WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

use super::{Alert, STEP, Watch, icon, open_window, switch_off};

const EVENT: u32 = WM_APP + 1;
const OPEN: usize = 1;
const QUIT: usize = 2;

struct Tray {
    watch: Watch,
    window: HWND,
    /// Sent to every window when the taskbar starts anew.
    taskbar: u32,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

pub fn run(mut watch: Watch) -> io::Result<()> {
    let first = watch.step().unwrap_or_default();
    // SAFETY: plain calls on this thread, with texts that are NUL-terminated.
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module.into(),
            lpszClassName: w!("StrataTray"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        // An ordinary window, since one for messages only doesn't hear that the taskbar is back.
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("StrataTray"),
            w!("Strata tray icon"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
        let tray = Tray { watch, window, taskbar };
        tray.show(NIM_ADD, NIF_MESSAGE, None);
        for alert in &first {
            tray.show(NIM_MODIFY, NOTIFY_ICON_DATA_FLAGS(0), Some(alert));
        }
        TRAY.set(Some(tray));
        SetTimer(Some(window), 1, STEP.as_millis() as u32, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
        let _ = KillTimer(Some(window), 1);
        if let Some(tray) = TRAY.take() {
            tray.show(NIM_DELETE, NOTIFY_ICON_DATA_FLAGS(0), None);
        }
    }
    Ok(())
}

fn copy(text: &str, into: &mut [u16]) {
    let last = into.len() - 1;
    let mut end = 0;
    for unit in text.encode_utf16().take(last) {
        into[end] = unit;
        end += 1;
    }
    // Not half of a character.
    if end == last && (0xd800..0xdc00).contains(&into[end - 1]) {
        end -= 1;
    }
    into[end] = 0;
}

impl Tray {
    fn show(
        &self,
        message: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE,
        more: NOTIFY_ICON_DATA_FLAGS,
        alert: Option<&Alert>,
    ) {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP | NIF_SHOWTIP | more,
            uCallbackMessage: EVENT,
            ..Default::default()
        };
        if message != NIM_DELETE {
            let now = &self.watch.now;
            // SAFETY: the call has no preconditions.
            let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as usize;
            data.hIcon = make_icon(size, now.cpu, now.memory_share()).unwrap_or_default();
            copy(&now.lines().join("\n"), &mut data.szTip);
        }
        if let Some(alert) = alert {
            data.uFlags |= NIF_INFO;
            data.dwInfoFlags = NIIF_WARNING;
            copy(&alert.title, &mut data.szInfoTitle);
            copy(&alert.text, &mut data.szInfo);
        }
        // SAFETY: the struct says how long it is. Windows copies the icon, so ours can go.
        unsafe {
            let _ = Shell_NotifyIconW(message, &data);
            if !data.hIcon.is_invalid() {
                let _ = DestroyIcon(data.hIcon);
            }
        }
    }
}

fn make_icon(size: usize, cpu: f32, memory: f32) -> Option<HICON> {
    let pixels = icon(size, cpu, memory);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            // Below zero, the first row is the top one.
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: the bitmap has room for `size` rows of `size` pixels. Both bitmaps are deleted once
    // the icon has copied them.
    unsafe {
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let room = std::slice::from_raw_parts_mut(bits.cast::<u32>(), size * size);
        for (to, [alpha, red, green, blue]) in room.iter_mut().zip(pixels) {
            *to = u32::from_be_bytes([alpha, red, green, blue]);
        }
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

fn open() {
    // SAFETY: the texts are NUL-terminated, and a window that is gone by then is no harm.
    unsafe {
        if let Ok(window) = FindWindowW(PCWSTR::null(), w!("Strata")) {
            if IsIconic(window).as_bool() {
                let _ = ShowWindow(window, SW_RESTORE);
            }
            let _ = SetForegroundWindow(window);
            return;
        }
    }
    open_window();
}

/// Shows the menu and waits for a choice. The tray isn't borrowed meanwhile, since Windows keeps
/// sending messages.
fn menu(window: HWND) {
    let lines = TRAY.with_borrow(|tray| tray.as_ref().map(|tray| tray.watch.now.lines()));
    let Some(lines) = lines else {
        return;
    };
    // SAFETY: the menu is ours, and every text outlives its call.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(menu, MF_STRING, OPEN, w!("Open Strata"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        for line in lines {
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(line));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, QUIT, w!("Remove this icon"));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Without this and the empty message, a click elsewhere wouldn't close the menu.
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            at.x,
            at.y,
            None,
            window,
            None,
        );
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match chosen.0 as usize {
            OPEN => open(),
            QUIT => {
                switch_off();
                PostQuitMessage(0);
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wide: WPARAM, long: LPARAM) -> LRESULT {
    match message {
        WM_TIMER => TRAY.with_borrow_mut(|tray| {
            let Some(tray) = tray else {
                return;
            };
            match tray.watch.step() {
                Some(alerts) => {
                    tray.show(NIM_MODIFY, NOTIFY_ICON_DATA_FLAGS(0), None);
                    for alert in &alerts {
                        tray.show(NIM_MODIFY, NOTIFY_ICON_DATA_FLAGS(0), Some(alert));
                    }
                }
                // SAFETY: ends the loop of this thread.
                None => unsafe { PostQuitMessage(0) },
            }
        }),
        EVENT => match long.0 as u32 & 0xffff {
            WM_LBUTTONUP => open(),
            WM_RBUTTONUP | WM_CONTEXTMENU => menu(window),
            _ => {}
        },
        _ => {
            let restarted = TRAY.with(|tray| {
                tray.try_borrow().is_ok_and(|tray| {
                    tray.as_ref()
                        .filter(|tray| tray.taskbar == message && message != 0)
                        .is_some_and(|tray| {
                            tray.show(NIM_ADD, NIF_MESSAGE, None);
                            true
                        })
                })
            });
            if !restarted {
                // SAFETY: hands on exactly what came in.
                return unsafe { DefWindowProcW(window, message, wide, long) };
            }
        }
    }
    LRESULT(0)
}
