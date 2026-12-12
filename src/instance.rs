//! One Chigocord at a time, whatever its version or folder. The first one holds a named mutex and
//! sleeps on a named event; starting another sets the event, so the first comes to the front, and
//! quits. Versions up to 0.4.0 hold neither, so a start also looks for their main window and
//! brings that one up instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcessId, INFINITE, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, FindWindowExW, GetWindowThreadProcessId, IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
};
use windows::core::{HSTRING, PWSTR};

/// The names every version shares. `Local\` keeps them to this Windows session, so each person
/// signed in to the PC has their own Chigocord.
const MUTEX: &str = r"Local\Chigocord.Instance";
const SHOW: &str = r"Local\Chigocord.Show";
/// The main window's title, which older versions are found by. Demo windows use another one.
pub const TITLE: &str = "Chigocord";

/// Set when another start asked this one to come to the front; `App::logic` takes it.
static SHOW_ASKED: AtomicBool = AtomicBool::new(false);

pub enum Claim {
    /// This is the only Chigocord: keep the lock until the window closes.
    Run(Lock),
    /// Another Chigocord runs (and was asked to come forward, unless the start was quiet).
    Quit,
}

/// Held while this Chigocord runs. Dropping it lets the next one start, which an update's restart
/// needs before it starts the new version.
pub struct Lock {
    mutex: HANDLE,
}

impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateMutexW and is closed once.
        unsafe {
            let _ = CloseHandle(self.mutex);
        }
    }
}

/// Takes the single place, or hands over to the Chigocord already running. A `quiet` start (by
/// Windows at sign-in) leaves the running one where it is.
pub fn claim(ctx: Arc<OnceLock<egui::Context>>, quiet: bool) -> Claim {
    claim_named(MUTEX, SHOW, TITLE, ctx, quiet)
}

fn claim_named(mutex_name: &str, show_name: &str, title: &str, ctx: Arc<OnceLock<egui::Context>>, quiet: bool) -> Claim {
    // SAFETY: plain Win32 calls; every handle is closed or kept for the process's life.
    unsafe {
        // The event first: whoever finds the mutex taken then always finds the event too.
        let Ok(show) = CreateEventW(None, false, false, &HSTRING::from(show_name)) else {
            // Without the event nothing could be told apart; running beats refusing to start.
            return Claim::Run(Lock { mutex: HANDLE::default() });
        };
        let mutex = CreateMutexW(None, false, &HSTRING::from(mutex_name));
        let taken = GetLastError() == ERROR_ALREADY_EXISTS;
        let Ok(mutex) = mutex else {
            let _ = CloseHandle(show);
            return Claim::Run(Lock { mutex: HANDLE::default() });
        };
        if taken {
            if !quiet {
                // This start came from the person, so it may hand the front to the other one.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = SetEvent(show);
            }
            let _ = CloseHandle(show);
            let _ = CloseHandle(mutex);
            return Claim::Quit;
        }
        if let Some(window) = older_window(title) {
            if !quiet {
                let _ = ShowWindow(window, if IsIconic(window).as_bool() { SW_RESTORE } else { SW_SHOW });
                let _ = SetForegroundWindow(window);
            }
            let _ = CloseHandle(show);
            let _ = CloseHandle(mutex);
            return Claim::Quit;
        }
        // A thread that sleeps until another start sets the event, for the whole run.
        let show = show.0 as isize;
        let _ = std::thread::Builder::new().name("single instance".into()).spawn(move || {
            let show = HANDLE(show as *mut _);
            while WaitForSingleObject(show, INFINITE) == WAIT_OBJECT_0 {
                SHOW_ASKED.store(true, Ordering::Relaxed);
                if let Some(ctx) = ctx.get() {
                    ctx.request_repaint();
                }
            }
        });
        Claim::Run(Lock { mutex })
    }
}

/// Whether another start asked this Chigocord to come to the front since the last call.
pub fn take_show() -> bool {
    SHOW_ASKED.swap(false, Ordering::Relaxed)
}

/// The main window of a Chigocord from before this lock existed: a top-level window with the main
/// title, in another process whose program is called chigocord-something.
fn older_window(title: &str) -> Option<HWND> {
    // SAFETY: window and process queries; the process handle is closed before returning.
    unsafe {
        let own = GetCurrentProcessId();
        let title = HSTRING::from(title);
        let mut after: Option<HWND> = None;
        loop {
            let window = FindWindowExW(None, after, None, &title).ok().filter(|w| !w.is_invalid())?;
            after = Some(window);
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, Some(&mut pid));
            if pid == 0 || pid == own {
                continue;
            }
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { continue };
            let mut path = [0u16; 1024];
            let mut length = path.len() as u32;
            let named = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length).is_ok();
            let _ = CloseHandle(process);
            let path = String::from_utf16_lossy(&path[..length as usize]);
            let program = path.rsplit(['\\', '/']).next().unwrap_or_default().to_ascii_lowercase();
            if named && program.starts_with("chigocord") && program.ends_with(".exe") {
                return Some(window);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::instance::*;

    #[test]
    fn a_second_start_hands_over_to_the_first() {
        // Names of this test's own, so a real Chigocord running on the PC changes nothing.
        let names = |n: &str| format!(r"Local\Chigocord.Test.{}.{n}", std::process::id());
        let (mutex, show, title) = (names("instance"), names("show"), names("no window has this title"));
        let ctx = Arc::new(OnceLock::new());
        let first = claim_named(&mutex, &show, &title, ctx.clone(), false);
        assert!(matches!(first, Claim::Run(_)));
        assert!(!take_show());

        // A quiet second start quits without disturbing the first.
        assert!(matches!(claim_named(&mutex, &show, &title, ctx.clone(), true), Claim::Quit));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!take_show());

        // A second start by the person asks the first to come forward.
        assert!(matches!(claim_named(&mutex, &show, &title, ctx.clone(), false), Claim::Quit));
        let asked = Instant::now();
        while !take_show() {
            assert!(asked.elapsed() < Duration::from_secs(5), "the first one was never asked to show");
            std::thread::sleep(Duration::from_millis(10));
        }

        // Once the first one is gone (an update's restart), the next start runs.
        drop(first);
        assert!(matches!(claim_named(&mutex, &show, &title, ctx, true), Claim::Run(_)));
    }
}
