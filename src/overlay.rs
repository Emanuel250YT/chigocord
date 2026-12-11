//! The overlay's Windows side: a key that works while a game is in front (`RegisterHotKey`), a
//! hook telling when another window comes to the front (`SetWinEventHook`), whether that window
//! fills its screen, and placing the overlay's own window over everything without taking the
//! focus. The key and the hook live on one thread of their own, asleep until either fires.

use std::cell::RefCell;
use std::sync::mpsc;
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyNameTextW, HOT_KEY_MODIFIERS, MAPVK_VK_TO_VSC, MAPVK_VSC_TO_VK, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MapVirtualKeyW,
    RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_FOREGROUND, FindWindowW, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetMessageW,
    GetShellWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WINEVENT_OUTOFCONTEXT, WM_HOTKEY, WM_QUIT, WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::HSTRING;

/// A key and its modifiers, by Windows' virtual-key code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: u32,
}

impl Default for Hotkey {
    /// Ctrl + Shift + O: no game or common program uses it.
    fn default() -> Self {
        Hotkey { ctrl: true, shift: true, alt: false, key: u32::from(b'O') }
    }
}

impl Hotkey {
    /// The key pressed in the settings, or `None` for one that can't be the overlay's: a key
    /// without Ctrl or Alt would stop that key from typing anywhere else (function keys alone
    /// are fine).
    pub fn from_press(key: egui::Key, physical: Option<egui::Key>, modifiers: egui::Modifiers) -> Option<Hotkey> {
        let code = virtual_key(key, physical)?;
        let function = (0x70..=0x87).contains(&code);
        (function || modifiers.ctrl || modifiers.alt).then_some(Hotkey { ctrl: modifiers.ctrl, shift: modifiers.shift, alt: modifiers.alt, key: code })
    }

    /// As the keyboard shows it, such as "Ctrl + Shift + O".
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (on, name) in [(self.ctrl, t!("Ctrl")), (self.shift, t!("Shift")), (self.alt, t!("Alt"))] {
            if on {
                parts.push(name.to_owned());
            }
        }
        parts.push(key_name(self.key));
        parts.join(" + ")
    }

    fn modifiers(&self) -> HOT_KEY_MODIFIERS {
        let mut modifiers = MOD_NOREPEAT;
        for (on, modifier) in [(self.ctrl, MOD_CONTROL), (self.shift, MOD_SHIFT), (self.alt, MOD_ALT)] {
            if on {
                modifiers |= modifier;
            }
        }
        modifiers
    }
}

/// The virtual-key code of a key egui reports. Letters, digits and function keys have fixed
/// codes; punctuation is found by where the key sits (its scan code), since its code depends
/// on the keyboard layout.
fn virtual_key(key: egui::Key, physical: Option<egui::Key>) -> Option<u32> {
    use egui::Key;
    let name = key.name();
    if let [byte] = name.as_bytes()
        && byte.is_ascii_alphanumeric()
    {
        return Some(u32::from(byte.to_ascii_uppercase()));
    }
    if let Some(number) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some(0x6F + number);
    }
    let scan = match physical.unwrap_or(key) {
        Key::Backtick => 0x29,
        Key::Minus => 0x0C,
        Key::Equals => 0x0D,
        Key::OpenBracket => 0x1A,
        Key::CloseBracket => 0x1B,
        Key::Backslash => 0x2B,
        Key::Semicolon => 0x27,
        Key::Quote => 0x28,
        Key::Comma => 0x33,
        Key::Period => 0x34,
        Key::Slash => 0x35,
        Key::Space => return Some(0x20),
        Key::Insert => return Some(0x2D),
        Key::Home => return Some(0x24),
        Key::End => return Some(0x23),
        Key::PageUp => return Some(0x21),
        Key::PageDown => return Some(0x22),
        _ => return None,
    };
    // SAFETY: a pure lookup in the current keyboard layout.
    let code = unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK) };
    (code != 0).then_some(code)
}

/// The key's name in the current keyboard layout (`` ` `` is `Ñ` on a Spanish one).
fn key_name(code: u32) -> String {
    // SAFETY: lookups in the current keyboard layout into a local buffer.
    unsafe {
        let scan = MapVirtualKeyW(code, MAPVK_VK_TO_VSC);
        // Navigation keys are "extended": without the flag they read as the number pad's.
        let extended = if (0x21..=0x2E).contains(&code) { 1 << 24 } else { 0 };
        let mut name = [0u16; 32];
        let length = GetKeyNameTextW(((scan << 16) | extended) as i32, &mut name);
        if length > 0 { String::from_utf16_lossy(&name[..length as usize]) } else { t!("Key {code}", code = code) }
    }
}

/// Which corner of the screen the overlay sits in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];

    pub fn label(self) -> &'static str {
        match self {
            Corner::TopLeft => t!("Top Left"),
            Corner::TopRight => t!("Top Right"),
            Corner::BottomLeft => t!("Bottom Left"),
            Corner::BottomRight => t!("Bottom Right"),
        }
    }

    pub fn bottom(self) -> bool {
        matches!(self, Corner::BottomLeft | Corner::BottomRight)
    }

    pub fn right(self) -> bool {
        matches!(self, Corner::TopRight | Corner::BottomRight)
    }
}

/// What the key-and-front thread tells.
pub enum Signal {
    /// The overlay's key was pressed, wherever the focus was.
    Key,
    /// Another window came to the front.
    Front,
}

/// The thread holding the key and the hook; both go when it is dropped.
pub struct Watcher {
    thread: u32,
    handle: Option<JoinHandle<()>>,
    /// Another program holds the key already.
    pub key_taken: bool,
}

impl Watcher {
    pub fn start(key: Hotkey, signal: impl Fn(Signal) + Send + 'static) -> Option<Watcher> {
        let (ready_tx, ready) = mpsc::channel();
        let handle = std::thread::Builder::new().name("overlay-keys".into()).spawn(move || watch(key, Box::new(signal), ready_tx)).ok()?;
        let (thread, registered) = ready.recv().ok()?;
        Some(Watcher { thread, handle: Some(handle), key_taken: !registered })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: posts to the thread's own queue, which exists since `watch` peeked at it.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

const KEY_ID: i32 = 1;

type Sink = Box<dyn Fn(Signal) + Send>;

thread_local! {
    /// Where the hook's callback, which gets no context of its own, sends its signal.
    static SIGNAL: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

fn watch(key: Hotkey, signal: Sink, ready: mpsc::Sender<(u32, bool)>) {
    // SAFETY: plain Win32 calls on this thread; the key and the hook are released before it ends.
    unsafe {
        let mut message = MSG::default();
        // The thread's message queue exists once it has looked at it.
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        let registered = RegisterHotKey(None, KEY_ID, key.modifiers(), key.key).is_ok();
        let hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(front_changed), 0, 0, WINEVENT_OUTOFCONTEXT);
        SIGNAL.with(|slot| *slot.borrow_mut() = Some(signal));
        let _ = ready.send((GetCurrentThreadId(), registered));
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if message.message == WM_HOTKEY {
                SIGNAL.with(|slot| {
                    if let Some(signal) = &*slot.borrow() {
                        signal(Signal::Key);
                    }
                });
            }
        }
        if !hook.is_invalid() {
            let _ = UnhookWinEvent(hook);
        }
        if registered {
            let _ = UnregisterHotKey(None, KEY_ID);
        }
    }
}

unsafe extern "system" fn front_changed(_hook: HWINEVENTHOOK, _event: u32, _window: HWND, _object: i32, _child: i32, _thread: u32, _time: u32) {
    SIGNAL.with(|slot| {
        if let Some(signal) = &*slot.borrow() {
            signal(Signal::Front);
        }
    });
}

/// The window in front.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Front {
    /// It is one of Chigocord's.
    pub ours: bool,
    /// It covers its whole screen without a title bar: a game or a full-screen video.
    pub full_screen: bool,
    /// Its screen, in pixels: left, top, right, bottom.
    pub screen: [i32; 4],
}

pub fn front() -> Front {
    // SAFETY: reads of the window in front and its screen into locals; a window that went away
    // meanwhile only makes the calls fail.
    unsafe {
        let window = GetForegroundWindow();
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let screen = info.rcMonitor;
        let mut front = Front { screen: [screen.left, screen.top, screen.right, screen.bottom], ..Default::default() };
        if window.is_invalid() {
            return front;
        }
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        front.ours = process == GetCurrentProcessId();
        let mut rect = RECT::default();
        let covers = GetWindowRect(window, &mut rect).is_ok()
            && rect.left <= screen.left
            && rect.top <= screen.top
            && rect.right >= screen.right
            && rect.bottom >= screen.bottom;
        let titled = GetWindowLongPtrW(window, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
        front.full_screen = covers && !titled && !is_desktop(window);
        front
    }
}

/// The desktop behind every window, which covers the screen too.
fn is_desktop(window: HWND) -> bool {
    // SAFETY: reads into a local buffer.
    unsafe {
        if window == GetShellWindow() || window == GetDesktopWindow() {
            return true;
        }
        let mut class = [0u16; 16];
        let length = GetClassNameW(window, &mut class).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..length]);
        class == "Progman" || class == "WorkerW"
    }
}

/// The window in front now, to give it the focus back later.
pub fn focused_window() -> isize {
    // SAFETY: no arguments.
    unsafe { GetForegroundWindow().0 as isize }
}

/// Gives the focus back to `window` (the game the overlay's key was pressed in).
pub fn give_focus_back(window: isize) {
    // SAFETY: a stale handle only makes the call fail.
    unsafe {
        let _ = SetForegroundWindow(HWND(window as *mut _));
    }
}

/// Puts the window titled `title` in `corner` of `screen` (pixels), `size` points large and
/// `margin` points in, over every window. `interactive` lets it take the focus; otherwise it
/// never does. It stays out of Alt+Tab either way. Returns the window's scale (pixels per
/// point), or `None` while the window does not exist yet.
pub fn place(title: &str, corner: Corner, screen: [i32; 4], size: egui::Vec2, margin: f32, interactive: bool) -> Option<f32> {
    // SAFETY: plain Win32 calls on a window handle found just before.
    unsafe {
        let window = FindWindowW(None, &HSTRING::from(title)).ok().filter(|w| !w.is_invalid())?;
        // Screen sharing and recordings leave the overlay out, so the messages in it never reach
        // the people watching. Windows before 10 (2004) lacks that; there it is captured black.
        if SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE).is_err() {
            let _ = SetWindowDisplayAffinity(window, WDA_MONITOR);
        }
        let scale = match GetDpiForWindow(window) {
            0 => 1.0,
            dpi => dpi as f32 / 96.0,
        };
        let (width, height) = ((size.x * scale).round() as i32, (size.y * scale).round() as i32);
        let margin = (margin * scale).round() as i32;
        let x = if corner.right() { screen[2] - width - margin } else { screen[0] + margin };
        let y = if corner.bottom() { screen[3] - height - margin } else { screen[1] + margin };
        let style = GetWindowLongPtrW(window, GWL_EXSTYLE);
        let mut wanted = style | WS_EX_TOOLWINDOW.0 as isize;
        if interactive {
            wanted &= !(WS_EX_NOACTIVATE.0 as isize);
        } else {
            wanted |= WS_EX_NOACTIVATE.0 as isize;
        }
        if wanted != style {
            SetWindowLongPtrW(window, GWL_EXSTYLE, wanted);
        }
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE | SWP_FRAMECHANGED);
        Some(scale)
    }
}

#[cfg(test)]
mod tests {
    use egui::{Key, Modifiers};

    use crate::overlay::*;

    #[test]
    fn keys_that_would_stop_typing_are_refused() {
        let ctrl_shift = Modifiers { ctrl: true, shift: true, ..Default::default() };
        assert_eq!(Hotkey::from_press(Key::O, None, ctrl_shift), Some(Hotkey::default()));
        // A bare letter, or one with Shift only, is typing.
        assert_eq!(Hotkey::from_press(Key::O, None, Modifiers::NONE), None);
        assert_eq!(Hotkey::from_press(Key::O, None, Modifiers::SHIFT), None);
        // Function keys stand alone.
        assert_eq!(Hotkey::from_press(Key::F9, None, Modifiers::NONE).map(|k| k.key), Some(0x78));
        assert_eq!(Hotkey::from_press(Key::Num3, None, Modifiers::ALT).map(|k| k.key), Some(u32::from(b'3')));
        assert_eq!(Hotkey::from_press(Key::Escape, None, Modifiers::CTRL), None);
    }

    #[test]
    fn hotkeys_read_as_typed() {
        assert!(Hotkey::default().label().starts_with("Ctrl + Shift + "));
        assert!(Hotkey::default().label().ends_with('O'));
    }
}
