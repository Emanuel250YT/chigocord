//! Updates from GitHub. A while after start, and every six hours, the latest release is compared
//! with this build. A newer one is downloaded, its zip checked against the ed25519 signature and
//! the SHA-256 published with it, and its executable put in place of the running one (Windows
//! lets a running executable be renamed, not overwritten). The new version runs from the next
//! start; the app offers to restart now. The previous executable is deleted at the next start.
//!
//! The signature is what makes an update trusted: the SHA-256 only proves the download is whole,
//! since whoever can publish a zip can publish its hash. The signing key's private half never
//! goes in the repository; the release workflow reads it from the `UPDATE_SIGNING_KEY` secret.
//!
//! GitHub's API answers 60 requests an hour per address without an account, which a shared
//! network can use up; then the release page's redirect names the latest tag instead, and the
//! files are fetched by their names (the signature still decides).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::cache::debug_log;

const LATEST: &str = "https://api.github.com/repos/Emanuel250YT/chigocord/releases/latest";
/// Redirects to the latest release's page, `…/releases/tag/v1.2.3`; not rate limited.
const LATEST_PAGE: &str = "https://github.com/Emanuel250YT/chigocord/releases/latest";
const DOWNLOADS: &str = "https://github.com/Emanuel250YT/chigocord/releases/download";
/// The public half of the ed25519 key that signs release zips.
const RELEASE_KEY: [u8; 32] = [
    201, 181, 169, 221, 15, 41, 242, 78, 86, 53, 139, 148, 4, 192, 182, 139, 57, 232, 94, 90, 154, 42, 169, 200, 238, 188, 212, 243, 58, 165, 229, 141,
];
/// Long enough after start not to compete with logging in and the first screen.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// No release is near this; anything bigger is not ours.
const MOST_BYTES: usize = 200 << 20;
/// Set when the person asks to restart into the new version; `main` starts it once the window
/// has closed and everything is saved.
static RESTART: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// Downloading a version: bytes so far, and of how many when the server says.
    Downloading { version: String, done: u64, total: Option<u64> },
    /// Downloaded: checking the signature and putting the executable in place.
    Installing(String),
    /// Installed: it runs from the next start.
    Ready(String),
    Failed(String),
}

pub struct Updater {
    status: Mutex<Status>,
    enabled: AtomicBool,
    check_now: tokio::sync::Notify,
    ctx: Arc<OnceLock<egui::Context>>,
}

impl Updater {
    /// Starts checking in the background. `enabled` is the person's setting; a check asked for in
    /// the settings runs either way.
    pub fn start(runtime: &tokio::runtime::Handle, enabled: bool, ctx: Arc<OnceLock<egui::Context>>) -> Arc<Self> {
        let updater = Arc::new(Updater { status: Mutex::default(), enabled: AtomicBool::new(enabled), check_now: tokio::sync::Notify::new(), ctx });
        let task = updater.clone();
        runtime.spawn(async move { task.run().await });
        updater
    }

    /// An updater that only shows `status` and never checks (demo screenshots).
    pub fn fixed(status: Status) -> Arc<Self> {
        Arc::new(Updater { status: Mutex::new(status), enabled: AtomicBool::new(false), check_now: tokio::sync::Notify::new(), ctx: Arc::default() })
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn check_now(&self) {
        self.check_now.notify_one();
    }

    fn set(&self, status: Status) {
        if let Ok(mut current) = self.status.lock() {
            *current = status;
        }
        if let Some(ctx) = self.ctx.get() {
            ctx.request_repaint();
        }
    }

    async fn run(self: Arc<Self>) {
        let Ok(exe) = std::env::current_exe() else { return };
        let leftovers = exe.clone();
        tokio::task::spawn_blocking(move || remove_leftovers(&leftovers));
        let mut asked = tokio::select! {
            _ = tokio::time::sleep(FIRST_CHECK) => false,
            _ = self.check_now.notified() => true,
        };
        loop {
            if asked || self.enabled.load(Ordering::Relaxed) {
                self.set(Status::Checking);
                let status = match update(env!("CARGO_PKG_VERSION"), &exe, |status| self.set(status)).await {
                    Ok(Some(version)) => {
                        debug_log(&format!("update: installed {version}, runs from the next start"));
                        Status::Ready(version)
                    }
                    Ok(None) => Status::UpToDate,
                    Err(error) => {
                        debug_log(&format!("update: {error:#}"));
                        Status::Failed(format!("{error:#}"))
                    }
                };
                let ready = matches!(status, Status::Ready(_));
                self.set(status);
                if ready {
                    return;
                }
            }
            asked = tokio::select! {
                _ = tokio::time::sleep(EVERY) => false,
                _ = self.check_now.notified() => true,
            };
        }
    }
}

/// Starts the new version once this one has closed; see `restart_if_requested`.
pub fn request_restart() {
    RESTART.store(true, Ordering::Relaxed);
}

/// Called by `main` after the window closed: starts the executable now in this one's place.
pub fn restart_if_requested() {
    if !RESTART.load(Ordering::Relaxed) {
        return;
    }
    match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn()) {
        Ok(_) => {}
        Err(error) => debug_log(&format!("update: could not restart: {error}")),
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

impl Release {
    /// A release known only by its tag: its files, by the names the release workflow gives them.
    fn from_tag(tag: &str) -> Release {
        let version = tag.trim_start_matches('v');
        let zip = format!("Chigocord-{version}-windows-x64.zip");
        let assets = [format!("{zip}.sha256"), format!("{zip}.sig"), zip]
            .into_iter()
            .map(|name| Asset { browser_download_url: format!("{DOWNLOADS}/{tag}/{name}"), name })
            .collect();
        Release { tag_name: tag.to_owned(), assets }
    }
}

/// The latest release, from GitHub's API or, when that is rate limited, the release page.
async fn latest_release(http: &reqwest::Client) -> anyhow::Result<Release> {
    let response = http.get(LATEST).header("Accept", "application/vnd.github+json").send().await?;
    if !matches!(response.status().as_u16(), 403 | 429) {
        return Ok(response.error_for_status().context("asking GitHub for the latest release")?.json().await?);
    }
    debug_log("update: GitHub's API is rate limited here; reading the release page instead");
    let page = http.head(LATEST_PAGE).send().await?.error_for_status().context("opening the latest release's page")?;
    let tag = page.url().path_segments().and_then(|mut segments| segments.next_back()).unwrap_or_default();
    if tag.strip_prefix('v').and_then(parse).is_none() {
        bail!("the latest release's page went to {}", page.url().path());
    }
    Ok(Release::from_tag(tag))
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// Checks for a release newer than `current` and installs it over `exe`, telling `report` how the
/// download goes. Returns the version installed, or `None` when `current` is the latest.
pub async fn update(current: &str, exe: &Path, report: impl Fn(Status)) -> anyhow::Result<Option<String>> {
    let http = reqwest::Client::builder()
        .user_agent(concat!("Chigocord/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .build()?;
    let release = latest_release(&http).await?;
    let latest = release.tag_name.trim_start_matches('v').to_owned();
    if !newer(&latest, current) {
        return Ok(None);
    }
    let zip = release.assets.iter().find(|a| a.name.ends_with("-windows-x64.zip")).ok_or_else(|| anyhow!("release {latest} has no Windows zip"))?;
    let sum_name = format!("{}.sha256", zip.name);
    let sum = release.assets.iter().find(|a| a.name == sum_name).ok_or_else(|| anyhow!("release {latest} has no {sum_name}"))?;
    let signature_name = format!("{}.sig", zip.name);
    let signature = release
        .assets
        .iter()
        .find(|a| a.name == signature_name)
        .ok_or_else(|| anyhow!("release {latest} has no {signature_name}, so it is not installed"))?;
    report(Status::Downloading { version: latest.clone(), done: 0, total: None });
    let signature = http.get(&signature.browser_download_url).send().await?.error_for_status()?.text().await?;
    let expected = http.get(&sum.browser_download_url).send().await?.error_for_status()?.text().await?;
    let expected = expected.split_whitespace().next().unwrap_or_default().to_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{sum_name} holds no SHA-256");
    }
    // Streamed, so the percentage shows while it comes and the hash is ready when it ends.
    let mut response = http.get(&zip.browser_download_url).send().await?.error_for_status()?;
    let total = response.content_length().filter(|&n| n > 0);
    if total.is_some_and(|n| n > MOST_BYTES as u64) {
        bail!("{} is {} bytes", zip.name, total.unwrap_or_default());
    }
    let mut bytes = Vec::with_capacity(total.unwrap_or_default() as usize);
    let mut hasher = Sha256::new();
    let mut shown = None;
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > MOST_BYTES {
            bail!("{} is over {MOST_BYTES} bytes", zip.name);
        }
        hasher.update(&chunk);
        bytes.extend_from_slice(&chunk);
        let done = bytes.len() as u64;
        // A repaint per percent (or per megabyte when the size is unknown), not per chunk.
        let step = total.map_or(done >> 20, |total| done * 100 / total);
        if shown != Some(step) {
            shown = Some(step);
            report(Status::Downloading { version: latest.clone(), done, total });
        }
    }
    report(Status::Installing(latest.clone()));
    let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        bail!("{} does not match its SHA-256 (got {actual}, expected {expected})", zip.name);
    }
    // The signature covers the version too, so an older signed zip published under a newer tag
    // (a downgrade) does not pass.
    verify(&RELEASE_KEY, &manifest(&latest, &actual), &signature)
        .with_context(|| format!("{} is not signed by Chigocord's release key as version {latest}", zip.name))?;
    let exe = exe.to_owned();
    tokio::task::spawn_blocking(move || {
        let program = extract(&bytes, "chigocord.exe")?;
        install(&program, &exe)
    })
    .await??;
    Ok(Some(latest))
}

/// What a release's signature covers: its version and the SHA-256 of its zip.
fn manifest(version: &str, sha256: &str) -> Vec<u8> {
    format!("chigocord-update\n{version}\n{sha256}\n").into_bytes()
}

/// Checks `signature` (base64, as `sign` writes it) over `data` against the public key `key`.
fn verify(key: &[u8; 32], data: &[u8], signature: &str) -> anyhow::Result<()> {
    let signature = STANDARD.decode(signature.trim()).context("the signature is not base64")?;
    let signature = Signature::from_slice(&signature).context("the signature has the wrong length")?;
    let key = VerifyingKey::from_bytes(key).context("bad public key")?;
    key.verify_strict(data, &signature).context("the signature does not match")?;
    Ok(())
}

/// The base64 signature of `data` by the ed25519 key whose 32-byte seed is `seed` (base64).
fn sign(seed: &str, data: &[u8]) -> anyhow::Result<String> {
    let seed: [u8; 32] = STANDARD
        .decode(seed.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| anyhow!("the signing key must be a base64 32-byte seed"))?;
    let key = SigningKey::from_bytes(&seed);
    Ok(STANDARD.encode(key.sign(data).to_bytes()))
}

/// `--sign-release <zip>` in the release workflow: writes `<zip>.sig`, the signature of this
/// build's version and the zip's SHA-256 with the key in the `CHIGOCORD_SIGNING_KEY` environment
/// variable. It checks the key against the one built in, so a release signed with any other key
/// fails here and not on people's computers.
pub fn sign_release(zip: &Path) -> anyhow::Result<PathBuf> {
    let seed = std::env::var("CHIGOCORD_SIGNING_KEY").context("CHIGOCORD_SIGNING_KEY is not set")?;
    let bytes = std::fs::read(zip).with_context(|| format!("reading {}", zip.display()))?;
    let sha256: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    let data = manifest(env!("CARGO_PKG_VERSION"), &sha256);
    let signature = sign(&seed, &data)?;
    verify(&RELEASE_KEY, &data, &signature).context("CHIGOCORD_SIGNING_KEY is not the key this build trusts")?;
    let mut out = zip.as_os_str().to_owned();
    out.push(".sig");
    let out = PathBuf::from(out);
    std::fs::write(&out, signature).with_context(|| format!("writing {}", out.display()))?;
    Ok(out)
}

/// Whether version `a` is newer than `b` ("0.10.0" > "0.9.3").
fn newer(a: &str, b: &str) -> bool {
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn parse(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.trim().trim_start_matches('v').split('.');
    let mut out = [0; 3];
    for slot in &mut out {
        *slot = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// `chigocord.exe` → `chigocord.old.exe` beside it.
fn sibling(exe: &Path, tag: &str) -> PathBuf {
    let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("chigocord");
    exe.with_file_name(format!("{stem}.{tag}.exe"))
}

/// Puts `program` in place of `exe`, keeping the running one as `.old.exe`.
fn install(program: &[u8], exe: &Path) -> anyhow::Result<()> {
    let new = sibling(exe, "new");
    let old = sibling(exe, "old");
    std::fs::write(&new, program).with_context(|| format!("writing {}", new.display()))?;
    let _ = std::fs::remove_file(&old);
    if let Err(error) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(error).with_context(|| format!("moving {} aside", exe.display()));
    }
    if let Err(error) = std::fs::rename(&new, exe) {
        // Put the running version back so the next start works.
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&new);
        return Err(error).with_context(|| format!("putting the new version at {}", exe.display()));
    }
    Ok(())
}

/// Deletes what an update left: the previous executable (still running until the restart a
/// moment ago, so it may take a few tries) and a half-written new one.
fn remove_leftovers(exe: &Path) {
    let _ = std::fs::remove_file(sibling(exe, "new"));
    let old = sibling(exe, "old");
    for _ in 0..10 {
        if !old.exists() || std::fs::remove_file(&old).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn u16_at(data: &[u8], at: usize) -> anyhow::Result<usize> {
    let bytes = data.get(at..at + 2).ok_or_else(|| anyhow!("zip is cut short"))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]) as usize)
}

fn u32_at(data: &[u8], at: usize) -> anyhow::Result<u32> {
    let bytes = data.get(at..at + 4).ok_or_else(|| anyhow!("zip is cut short"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// The file called `name` (in any folder) from a zip: its central directory says where, and the
/// data is stored or deflated, as the release workflow's `Compress-Archive` writes it.
fn extract(zip: &[u8], name: &str) -> anyhow::Result<Vec<u8>> {
    const END: u32 = 0x0605_4b50;
    const ENTRY: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    let search_from = zip.len().saturating_sub(22 + 0xffff);
    let end = (search_from..zip.len().saturating_sub(21))
        .rev()
        .find(|&at| u32_at(zip, at).is_ok_and(|sig| sig == END))
        .ok_or_else(|| anyhow!("not a zip"))?;
    let entries = u16_at(zip, end + 10)?;
    let mut at = u32_at(zip, end + 16)? as usize;
    for _ in 0..entries {
        if u32_at(zip, at)? != ENTRY {
            bail!("zip directory is damaged");
        }
        let method = u16_at(zip, at + 10)?;
        let crc = u32_at(zip, at + 16)?;
        let packed = u32_at(zip, at + 20)? as usize;
        let size = u32_at(zip, at + 24)? as usize;
        let name_len = u16_at(zip, at + 28)?;
        let extra_len = u16_at(zip, at + 30)?;
        let comment_len = u16_at(zip, at + 32)?;
        let local = u32_at(zip, at + 42)? as usize;
        let path = zip.get(at + 46..at + 46 + name_len).ok_or_else(|| anyhow!("zip is cut short"))?;
        at += 46 + name_len + extra_len + comment_len;
        let path = String::from_utf8_lossy(path);
        let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
        if !file.eq_ignore_ascii_case(name) {
            continue;
        }
        if size > MOST_BYTES {
            bail!("{name} is {size} bytes");
        }
        if u32_at(zip, local)? != LOCAL {
            bail!("zip entry for {name} is damaged");
        }
        let start = local + 30 + u16_at(zip, local + 26)? + u16_at(zip, local + 28)?;
        let data = zip.get(start..start + packed).ok_or_else(|| anyhow!("zip is cut short"))?;
        let mut out = Vec::with_capacity(size);
        match method {
            0 => out.extend_from_slice(data),
            8 => {
                use std::io::Read;
                flate2::read::DeflateDecoder::new(data).take(size as u64 + 1).read_to_end(&mut out)?;
            }
            other => bail!("{name} is packed with method {other}"),
        }
        let mut check = flate2::Crc::new();
        check.update(&out);
        if out.len() != size || check.sum() != crc {
            bail!("{name} in the zip is damaged");
        }
        return Ok(out);
    }
    bail!("the zip has no {name}")
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use crate::update::{Release, extract, install, manifest, newer, sibling, sign, verify};

    /// A zip as `Compress-Archive` writes one: a folder, then the files, deflated or stored.
    fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut directory = Vec::new();
        for (name, data, deflate) in files {
            let packed = if *deflate {
                let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                encoder.write_all(data).unwrap();
                encoder.finish().unwrap()
            } else {
                data.to_vec()
            };
            let mut crc = flate2::Crc::new();
            crc.update(data);
            let method: u16 = if *deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&packed);

            directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            directory.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            directory.extend_from_slice(&method.to_le_bytes());
            directory.extend_from_slice(&[0; 4]);
            directory.extend_from_slice(&crc.sum().to_le_bytes());
            directory.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
            directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
            directory.extend_from_slice(&[0; 12]);
            directory.extend_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend_from_slice(&directory);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn only_zips_signed_with_the_release_key_pass() {
        use base64::Engine;
        let seed = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let public = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]).verifying_key().to_bytes();
        let zip = b"the release zip".to_vec();
        let signature = sign(&seed, &zip).unwrap();
        assert!(verify(&public, &zip, &signature).is_ok());
        assert!(verify(&public, &zip, &format!("{signature}\n")).is_ok());
        assert!(verify(&public, b"another zip", &signature).is_err());
        let other = ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]).verifying_key().to_bytes();
        assert!(verify(&other, &zip, &signature).is_err());
        assert!(verify(&public, &zip, "not base64!").is_err());
        assert!(verify(&public, &zip, "c2hvcnQ=").is_err());
        // A signed release republished under another version does not pass.
        let hash = "ab".repeat(32);
        let signed = sign(&seed, &manifest("0.2.0", &hash)).unwrap();
        assert!(verify(&public, &manifest("0.2.0", &hash), &signed).is_ok());
        assert!(verify(&public, &manifest("0.9.0", &hash), &signed).is_err());
    }

    #[test]
    fn a_tag_alone_names_the_release_files() {
        let release = Release::from_tag("v1.2.3");
        let urls: Vec<&str> = release.assets.iter().map(|a| a.browser_download_url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://github.com/Emanuel250YT/chigocord/releases/download/v1.2.3/Chigocord-1.2.3-windows-x64.zip.sha256",
                "https://github.com/Emanuel250YT/chigocord/releases/download/v1.2.3/Chigocord-1.2.3-windows-x64.zip.sig",
                "https://github.com/Emanuel250YT/chigocord/releases/download/v1.2.3/Chigocord-1.2.3-windows-x64.zip",
            ]
        );
        // `update` finds them as it finds the API's.
        assert!(release.assets.iter().any(|a| a.name.ends_with("-windows-x64.zip")));
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("0.10.0", "0.9.3"));
        assert!(newer("v1.0.0", "0.99.99"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.1.0", "0.2.0"));
        assert!(!newer("0.3.0-beta", "0.2.0"));
    }

    #[test]
    fn the_executable_comes_out_of_the_release_zip() {
        let program: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let archive = zip(&[("Chigocord/README.txt", b"read me", false), ("Chigocord/chigocord.exe", &program, true), ("Chigocord/LICENSE", b"MIT", true)]);
        assert_eq!(extract(&archive, "chigocord.exe").unwrap(), program);
        assert_eq!(extract(&archive, "readme.txt").unwrap(), b"read me");
        assert!(extract(&archive, "missing.exe").is_err());
        let mut damaged = archive.clone();
        let middle = damaged.len() / 3;
        damaged[middle] ^= 0xff;
        assert!(extract(&damaged, "chigocord.exe").is_err());
        assert!(extract(b"not a zip at all, not even close to one", "chigocord.exe").is_err());
    }

    #[test]
    fn installing_keeps_the_running_version_aside() {
        let dir = std::env::temp_dir().join(format!("chigocord-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("chigocord.exe");
        std::fs::write(&exe, b"old version").unwrap();
        install(b"new version", &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new version");
        assert_eq!(std::fs::read(sibling(&exe, "old")).unwrap(), b"old version");
        assert!(!sibling(&exe, "new").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
