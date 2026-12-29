//! The programs running now, as Windows lists them. Everything here only asks Windows about a
//! program (its path, when it started, how it was started); no program is ever opened to read or
//! change it.

use std::collections::HashSet;

use windows::Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, RECT, UNICODE_STRING};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible};
use windows::core::{BOOL, PWSTR};

/// A handle closed when it goes.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Every program running: its process id and file name.
pub fn running() -> Vec<(u32, String)> {
    let mut programs = Vec::new();
    // SAFETY: the snapshot handle is checked by the call and closed by `Handle`; the entry is a
    // local with its size set, as the calls ask.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return programs };
        let snapshot = Handle(snapshot);
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot.0, &mut entry).is_ok();
        while more {
            let length = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            programs.push((entry.th32ProcessID, String::from_utf16_lossy(&entry.szExeFile[..length])));
            more = Process32NextW(snapshot.0, &mut entry).is_ok();
        }
    }
    programs
}

/// The process, opened only to ask about it.
fn ask(process: u32) -> Option<Handle> {
    // SAFETY: a process that is gone or not allowed only makes the call fail.
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) }.ok().map(Handle)
}

/// The full path of a program.
pub fn path(process: u32) -> Option<String> {
    let handle = ask(process)?;
    let mut text = [0u16; 1024];
    let mut length = text.len() as u32;
    // SAFETY: the buffer and its length are locals.
    unsafe { QueryFullProcessImageNameW(handle.0, PROCESS_NAME_WIN32, PWSTR(text.as_mut_ptr()), &mut length) }.ok()?;
    Some(String::from_utf16_lossy(text.get(..length as usize)?))
}

/// When a program started, in Unix milliseconds.
pub fn started(process: u32) -> Option<i64> {
    let handle = ask(process)?;
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the four times are locals.
    unsafe { GetProcessTimes(handle.0, created, exited, kernel, user) }.ok()?;
    unix_milliseconds(*created)
}

/// Windows counts tenths of a microsecond since 1601.
fn unix_milliseconds(time: FILETIME) -> Option<i64> {
    let ticks = (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime);
    (ticks > 0).then(|| ticks / 10_000 - 11_644_473_600_000)
}

/// The command line a program was started with.
pub fn command_line(process: u32) -> Option<String> {
    /// `ProcessCommandLineInformation`: the text, after a `UNICODE_STRING` pointing at it.
    const COMMAND_LINE: PROCESSINFOCLASS = PROCESSINFOCLASS(60);
    let handle = ask(process)?;
    // As long as a command line gets (32,767 characters), with room for the header; `u64` keeps
    // the header aligned.
    let mut buffer = vec![0u64; 8 * 1024 + 64];
    let bytes = size_of_val(&buffer[..]);
    // SAFETY: Windows writes at most `bytes` into the buffer, and the text it points at is inside
    // that same buffer: checked before it is read.
    unsafe {
        let mut length = 0;
        if NtQueryInformationProcess(handle.0, COMMAND_LINE, buffer.as_mut_ptr().cast(), bytes as u32, &mut length).is_err() {
            return None;
        }
        let text = &*buffer.as_ptr().cast::<UNICODE_STRING>();
        let (start, from) = (buffer.as_ptr() as usize, text.Buffer.0 as usize);
        let count = usize::from(text.Length) / 2;
        if from < start || from + count * 2 > start + bytes {
            return None;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(text.Buffer.0, count)))
    }
}

/// The programs with a window on screen (also minimized).
pub fn with_window() -> HashSet<u32> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the set below, alive for the whole of `EnumWindows`, which calls
        // this on the same thread.
        unsafe {
            let mut rect = RECT::default();
            if IsWindowVisible(window).as_bool() && GetWindowRect(window, &mut rect).is_ok() && rect.right > rect.left && rect.bottom > rect.top {
                (*(found.0 as *mut HashSet<u32>)).insert(process_of(window));
            }
        }
        true.into()
    }
    let mut found = HashSet::new();
    // SAFETY: the callback only runs during the call, with the set it is given.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut HashSet<u32> as isize));
    }
    found
}

fn process_of(window: HWND) -> u32 {
    let mut process = 0;
    // SAFETY: writes to a local; a window that is gone leaves it at 0.
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process
}

/// The program of the window in front.
pub fn in_front() -> u32 {
    // SAFETY: no arguments.
    process_of(unsafe { GetForegroundWindow() })
}

#[cfg(test)]
mod tests {
    use crate::activity::processes::*;

    #[test]
    fn this_program_is_seen_as_it_is() {
        let me = std::process::id();
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy().into_owned();
        assert!(running().iter().any(|(process, file)| *process == me && *file == name));
        assert_eq!(path(me).unwrap().to_lowercase(), exe.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase());
        assert!(command_line(me).unwrap().to_lowercase().contains(&name.to_lowercase()));
        let age = chrono::Utc::now().timestamp_millis() - started(me).unwrap();
        assert!((0..3_600_000).contains(&age), "started {age} ms ago");
    }

    #[test]
    fn a_program_that_is_gone_says_nothing() {
        // Process ids are multiples of four: this one never exists.
        assert_eq!((path(3), started(3), command_line(3)), (None, None, None));
    }
}
