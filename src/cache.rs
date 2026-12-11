//! What the next launch shows before Discord answers: the account, its servers and channels and
//! the last messages of recently opened channels. Kept in the user's local app data folder.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::discord::model::{Channel, Id, Message, User};
use crate::discord::props::FALLBACK_BUILD_NUMBER;
use crate::state::{Guild, ReadMark, View};

/// Bump when the snapshot layout changes; an old file is then ignored.
const VERSION: u32 = 1;

#[derive(Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub me: Option<User>,
    pub guilds: Vec<Guild>,
    pub dms: Vec<Channel>,
    pub reads: HashMap<Id, ReadMark>,
    pub muted_channels: HashSet<Id>,
    pub logs: Vec<(Id, Vec<Message>)>,
    pub view: View,
    pub last_channels: HashMap<Id, Id>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct BuildInfo {
    pub number: u64,
    /// Unix seconds of the last check against discord.com.
    pub checked_at: u64,
}

impl BuildInfo {
    pub fn is_stale(&self) -> bool {
        now_secs().saturating_sub(self.checked_at) > 3 * 24 * 3600
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Chigocord")
}

fn snapshot_path() -> PathBuf {
    data_dir().join("snapshot.json")
}

fn build_path() -> PathBuf {
    data_dir().join("build.json")
}

/// Reads the snapshot on its own thread, while the window is being created.
pub fn load_in_background() -> Receiver<Option<Snapshot>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let snapshot = std::fs::read(snapshot_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).ok())
            .filter(|s| s.version == VERSION);
        let _ = tx.send(snapshot);
    });
    rx
}

/// Writes the snapshot off the UI thread, replacing the old file atomically.
pub fn save(mut snapshot: Snapshot) {
    snapshot.version = VERSION;
    std::thread::spawn(move || {
        let Ok(bytes) = serde_json::to_vec(&snapshot) else { return };
        write_atomic(snapshot_path(), &bytes);
    });
}

pub fn clear() {
    let _ = std::fs::remove_file(snapshot_path());
}

pub fn load_build() -> BuildInfo {
    std::fs::read(build_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(BuildInfo { number: FALLBACK_BUILD_NUMBER, checked_at: 0 })
}

pub fn save_build(number: u64) {
    let info = BuildInfo { number, checked_at: now_secs() };
    if let Ok(bytes) = serde_json::to_vec(&info) {
        write_atomic(build_path(), &bytes);
    }
}

pub fn write_atomic(path: PathBuf, bytes: &[u8]) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Diagnostics for problems that only happen against the real service. Never holds secrets.
pub fn debug_log(line: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(data_dir());
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(data_dir().join("debug.log")) {
        let _ = writeln!(file, "{} {line}", now_secs());
    }
}

const FOLDERS: &str = "folders.json";

/// The rail layout; a tiny file, read on the UI thread before the first frame.
pub fn load_folders() -> Option<crate::folders::Layout> {
    load_folders_from(FOLDERS)
}

pub fn save_folders(layout: &crate::folders::Layout) {
    save_folders_to(FOLDERS, layout);
}

/// The rail layout kept under another name (`accounts::folders_file`, for an account not in use).
pub fn load_folders_from(file: &str) -> Option<crate::folders::Layout> {
    let bytes = std::fs::read(data_dir().join(file)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save_folders_to(file: &str, layout: &crate::folders::Layout) {
    if let Ok(bytes) = serde_json::to_vec(layout) {
        let file = file.to_owned();
        std::thread::spawn(move || write_atomic(data_dir().join(file), &bytes));
    }
}
