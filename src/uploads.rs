//! Files attached to a message before it is sent: picked, dropped on the window, or pasted.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug)]
pub enum Source {
    Path(PathBuf),
    /// Pasted from the clipboard; already encoded.
    Bytes(Arc<Vec<u8>>),
}

#[derive(Clone, Debug)]
pub struct OutgoingFile {
    pub name: String,
    pub size: u64,
    pub source: Source,
}

impl OutgoingFile {
    pub fn from_path(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some(Self { name, size: metadata.len(), source: Source::Path(path.to_owned()) })
    }

    /// What a paste attaches: the files copied in File Explorer (folders are left out), or else
    /// the clipboard's picture as a PNG (a screenshot, an image copied in a browser).
    pub fn from_clipboard() -> Vec<Self> {
        let Ok(mut clipboard) = arboard::Clipboard::new() else { return Vec::new() };
        if let Ok(paths) = clipboard.get().file_list() {
            let files: Vec<Self> = paths.iter().filter_map(|path| Self::from_path(path)).collect();
            if !files.is_empty() {
                return files;
            }
        }
        Self::clipboard_image(&mut clipboard).into_iter().collect()
    }

    fn clipboard_image(clipboard: &mut arboard::Clipboard) -> Option<Self> {
        let image = clipboard.get_image().ok()?;
        let buffer = image::RgbaImage::from_raw(image.width as u32, image.height as u32, image.bytes.into_owned())?;
        let mut png = Vec::new();
        buffer.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
        Some(Self { name: "image.png".into(), size: png.len() as u64, source: Source::Bytes(Arc::new(png)) })
    }

    pub fn is_image(&self) -> bool {
        let name = self.name.to_ascii_lowercase();
        [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|ext| name.ends_with(ext))
    }

    /// What the composer shows as a thumbnail.
    pub fn preview(&self, key: usize) -> Option<egui::ImageSource<'static>> {
        if !self.is_image() {
            return None;
        }
        Some(match &self.source {
            Source::Path(path) => {
                // egui reads Windows paths from `file:///C:/...` URIs.
                let absolute = std::path::absolute(path).unwrap_or_else(|_| path.clone());
                egui::ImageSource::Uri(format!("file:///{}", absolute.display()).into())
            }
            Source::Bytes(bytes) => {
                egui::ImageSource::Bytes { uri: format!("bytes://paste-{key}-{}.png", bytes.len()).into(), bytes: bytes.to_vec().into() }
            }
        })
    }
}

/// Bytes sent so far for one message's files, read by the UI for the progress bar.
#[derive(Debug, Default)]
pub struct Progress {
    pub sent: AtomicU64,
    pub total: u64,
}

impl Progress {
    pub fn new(total: u64) -> Arc<Self> {
        Arc::new(Self { sent: AtomicU64::new(0), total })
    }

    pub fn add(&self, bytes: u64) {
        self.sent.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn fraction(&self) -> f32 {
        (self.sent.load(Ordering::Relaxed) as f32 / self.total.max(1) as f32).clamp(0.0, 1.0)
    }
}

/// The system "open" dialog; blocks, so it runs on its own thread.
pub fn pick_files() -> Vec<OutgoingFile> {
    rfd::FileDialog::new()
        .set_title("Upload files")
        .pick_files()
        .unwrap_or_default()
        .iter()
        .filter_map(|path| OutgoingFile::from_path(path))
        .collect()
}
