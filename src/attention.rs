//! Getting attention for a call while Chigocord is not in front: flashing its taskbar button,
//! asking Windows whether a full-screen game or a presentation would be interrupted, and
//! placing the small incoming-call window in a corner of the screen.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::UI::Shell::{QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::{
    FLASHW_STOP, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FindWindowW, FlashWindowEx, GetWindowRect, HWND_TOPMOST, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SWP_NOSIZE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowPos, SystemParametersInfoW,
};
use windows::core::HSTRING;

/// Flashes the window's taskbar button until the window comes to the front, or stops it.
pub fn flash(hwnd: isize, on: bool) {
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd: HWND(hwnd as *mut _),
        dwFlags: if on { FLASHW_TRAY | FLASHW_TIMERNOFG } else { FLASHW_STOP },
        uCount: 0,
        dwTimeout: 0,
    };
    // SAFETY: `info` lives for the call; a stale handle only makes the call fail.
    unsafe {
        let _ = FlashWindowEx(&info);
    }
}

/// A full-screen Direct3D game or a presentation is in front: a window popping up would get in
/// its way (Windows holds its own notifications back then too).
pub fn screen_busy() -> bool {
    // SAFETY: no arguments; it only reads the shell's state.
    unsafe { SHQueryUserNotificationState().is_ok_and(|state| state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE) }
}

/// Moves the top-level window titled `title` to the bottom-right corner of the main screen's
/// work area (above the taskbar), `margin` pixels in, over other windows and without taking the
/// focus, with rounded corners. `false` while the window does not exist yet.
pub fn place_in_corner(title: &str, margin: i32) -> bool {
    // SAFETY: plain Win32 calls on a window handle found just before; out-pointers are locals.
    unsafe {
        let Ok(hwnd) = FindWindowW(None, &HSTRING::from(title)) else { return false };
        if hwnd.is_invalid() {
            return false;
        }
        let mut window = RECT::default();
        let mut work = RECT::default();
        if GetWindowRect(hwnd, &mut window).is_err()
            || SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut RECT as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_err()
        {
            return false;
        }
        let (width, height) = (window.right - window.left, window.bottom - window.top);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), work.right - width - margin, work.bottom - height - margin, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, size_of_val(&round) as u32);
        true
    }
}
