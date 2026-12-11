//! Files saved from messages into the Downloads folder: written to disk as they arrive (never held
//! whole in memory), with their progress for the file cards.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::AsyncWriteExt;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Running { done: u64, total: Option<u64> },
    Done(PathBuf),
    Failed(String),
}

impl State {
    /// 0.0 to 1.0, when the size is known.
    pub fn fraction(&self) -> Option<f32> {
        match self {
            State::Running { done, total: Some(total) } if *total > 0 => Some((*done as f64 / *total as f64).clamp(0.0, 1.0) as f32),
            _ => None,
        }
    }
}

struct Downloads {
    runtime: tokio::runtime::Handle,
    http: reqwest::Client,
    ctx: egui::Context,
    items: Arc<Mutex<HashMap<String, State>>>,
}

static DOWNLOADS: OnceLock<Downloads> = OnceLock::new();

pub fn install(ctx: &egui::Context, runtime: tokio::runtime::Handle, http: reqwest::Client) {
    let _ = DOWNLOADS.set(Downloads { runtime, http, ctx: ctx.clone(), items: Arc::default() });
}

/// Where a download of `url` is, if one was started.
pub fn state(url: &str) -> Option<State> {
    DOWNLOADS.get()?.items.lock().ok()?.get(url).cloned()
}

/// Starts saving `url` as `filename` in the Downloads folder. A download already running or done
/// is left alone; a failed one starts again.
pub fn start(url: &str, filename: &str) {
    let Some(downloads) = DOWNLOADS.get() else { return };
    if !url.starts_with("https://") || !crate::media::allowed(url) {
        return;
    }
    {
        let Ok(mut items) = downloads.items.lock() else { return };
        if matches!(items.get(url), Some(State::Running { .. } | State::Done(_))) {
            return;
        }
        items.insert(url.to_owned(), State::Running { done: 0, total: None });
    }
    let (url, name) = (url.to_owned(), clean_name(filename));
    let (http, items, ctx) = (downloads.http.clone(), downloads.items.clone(), downloads.ctx.clone());
    downloads.runtime.spawn(async move {
        let result = save(&http, &url, &name, |done, total| {
            if let Ok(mut items) = items.lock() {
                items.insert(url.clone(), State::Running { done, total });
            }
            // Chunks arrive far faster than frames; the card catches up at 10 fps.
            ctx.request_repaint_after(Duration::from_millis(100));
        })
        .await;
        let state = match result {
            Ok(path) => State::Done(path),
            Err(error) => {
                crate::cache::debug_log(&format!("download: {error:#}"));
                State::Failed(format!("{error:#}"))
            }
        };
        if let Ok(mut items) = items.lock() {
            items.insert(url, state);
        }
        ctx.request_repaint();
    });
}

/// Opens File Explorer with the file selected.
pub fn show_in_folder(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
}

async fn save(http: &reqwest::Client, url: &str, name: &str, progress: impl Fn(u64, Option<u64>)) -> anyhow::Result<PathBuf> {
    let mut response = http.get(url).send().await.map_err(|e| e.without_url())?.error_for_status().map_err(|e| e.without_url())?;
    let total = response.content_length();
    let folder = downloads_folder();
    tokio::fs::create_dir_all(&folder).await?;
    let path = free_path(&folder, name);
    // Written next to its final name and renamed at the end, so a half file never looks done.
    let partial = path.with_file_name(format!("{}.part", path.file_name().and_then(|n| n.to_str()).unwrap_or("download")));
    let mut file = tokio::fs::File::create(&partial).await?;
    let mut done = 0u64;
    let written = async {
        while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
            file.write_all(&chunk).await?;
            done += chunk.len() as u64;
            progress(done, total);
        }
        file.flush().await?;
        anyhow::Ok(())
    }
    .await;
    drop(file);
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(error);
    }
    tokio::fs::rename(&partial, &path).await?;
    mark_of_the_web(&path, url);
    Ok(path)
}

/// The person's Downloads folder, wherever they moved it (Explorer keeps it in the registry).
fn downloads_folder() -> PathBuf {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    const SHELL_FOLDERS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";
    const DOWNLOADS: &str = "{374DE290-123F-4565-9164-39C4925E467B}";
    let configured = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(SHELL_FOLDERS)
        .and_then(|key| key.get_value::<String, _>(DOWNLOADS))
        .ok()
        .map(|raw| expand(&raw))
        .filter(|path| !path.is_empty());
    match configured {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("Downloads"),
    }
}

/// Fills in `%NAME%` environment variables, as the registry stores them.
fn expand(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                out.push_str(&std::env::var(name).unwrap_or_else(|_| format!("%{name}%")));
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// A file name Windows accepts: no folders, reserved characters or trailing dots and spaces.
/// The name a file is saved under, safe for Windows; the file card shows the same.
pub fn clean_name(name: &str) -> String {
    let name: String = without_hidden(name).chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let name = name.trim().trim_end_matches(['.', ' ']).to_owned();
    if name.is_empty() { "download".to_owned() } else { name }
}

/// `text` without the characters that draw nothing or reorder what follows (Unicode's format
/// characters and default-ignorable code points), and with every kind of space as a plain one.
/// They can disguise a name: `invoice\u{202E}fdp.exe` shows as `invoiceexe.pdf`.
pub fn without_hidden(text: &str) -> String {
    text.chars().filter(|&c| !is_hidden(c)).map(|c| if c.is_whitespace() { ' ' } else { c }).collect()
}

fn is_hidden(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{0600}'..='\u{0605}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// A file name split so its end can always be shown when the rest is cut: before the extension
/// (`report`, `.pdf`), or, for a long extension, before the last twelve characters (what Windows
/// goes by is at the end). The two parts together are the whole name.
pub fn split_extension(name: &str) -> (String, String) {
    const LONGEST: usize = 12;
    let at = match name.rfind('.') {
        Some(dot) if dot > 0 && name[dot..].chars().count() <= LONGEST => dot,
        Some(dot) if dot > 0 => name.char_indices().rev().nth(LONGEST - 1).map_or(0, |(at, _)| at),
        _ => return (name.to_owned(), String::new()),
    };
    let (head, tail) = name.split_at(at);
    (head.to_owned(), tail.to_owned())
}

/// Marks a downloaded file as coming from the internet (the Mark of the Web), as browsers do,
/// so Windows warns before it runs and Office opens it protected.
fn mark_of_the_web(path: &Path, url: &str) {
    let host_url = url.split(['?', '#']).next().unwrap_or(url);
    let stream = format!("{}:Zone.Identifier", path.display());
    if let Err(error) = std::fs::write(stream, format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={host_url}\r\n")) {
        crate::cache::debug_log(&format!("download: no Zone.Identifier on the file: {error}"));
    }
}

/// `name`, or `name (1)`, `name (2)`… when the folder already has it.
fn free_path(folder: &Path, name: &str) -> PathBuf {
    let first = folder.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension)),
        _ => (name, None),
    };
    (1..)
        .map(|n| match extension {
            Some(extension) => folder.join(format!("{stem} ({n}).{extension}")),
            None => folder.join(format!("{stem} ({n})")),
        })
        .find(|path| !path.exists())
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use crate::downloads::*;

    #[test]
    fn downloads_carry_the_mark_of_the_web() {
        let path = std::env::temp_dir().join(format!("chigocord-motw-{}.txt", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        mark_of_the_web(&path, "https://cdn.discordapp.com/attachments/1/2/a.txt?ex=1&hm=2");
        let mark = std::fs::read_to_string(format!("{}:Zone.Identifier", path.display()));
        let _ = std::fs::remove_file(&path);
        let mark = mark.unwrap();
        assert!(mark.contains("ZoneId=3"));
        assert!(mark.contains("HostUrl=https://cdn.discordapp.com/attachments/1/2/a.txt\r\n"));
    }

    #[test]
    fn names_are_safe_for_windows() {
        assert_eq!(clean_name("..\\..\\evil.exe"), ".._.._evil.exe");
        assert_eq!(clean_name("a/b:c?.txt"), "a_b_c_.txt");
        assert_eq!(clean_name("report.pdf. "), "report.pdf");
        assert_eq!(clean_name("   "), "download");
        // A direction override would show `invoiceexe.pdf` for an executable.
        assert_eq!(clean_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(clean_name("a\u{200B}b\u{2066}.txt"), "ab.txt");
        assert_eq!(clean_name("a\u{3164}\u{00A0}b\u{E0041}.txt"), "a b.txt");
        assert_eq!(split_extension("report.final.pdf"), ("report.final".into(), ".pdf".into()));
        assert_eq!(split_extension(".env"), (".env".into(), String::new()));
        // A long extension shows its end, which is what Windows goes by.
        let (head, tail) = split_extension("a.pdfpdfpdfpdfexe");
        assert_eq!(tail, "fpdfpdfpdfexe".chars().skip(1).collect::<String>());
        assert_eq!(format!("{head}{tail}"), "a.pdfpdfpdfpdfexe");
    }

    #[test]
    fn taken_names_get_a_number() {
        let dir = std::env::temp_dir().join(format!("chigocord-dl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        std::fs::write(dir.join("notes (1).txt"), b"x").unwrap();
        assert_eq!(free_path(&dir, "notes.txt"), dir.join("notes (2).txt"));
        assert_eq!(free_path(&dir, "other.txt"), dir.join("other.txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn expands_environment_variables() {
        // SAFETY: tests in this module don't read this variable from other threads.
        unsafe { std::env::set_var("CHIGOCORD_TEST_HOME", "C:\\Users\\x") };
        assert_eq!(expand("%CHIGOCORD_TEST_HOME%\\Downloads"), "C:\\Users\\x\\Downloads");
        assert_eq!(expand("100% sure"), "100% sure");
    }
}
