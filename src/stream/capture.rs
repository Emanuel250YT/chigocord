//! Screen capture with DXGI Desktop Duplication: every chosen monitor, laid out in a grid and
//! scaled into one NV12 picture for the encoder, with the mouse pointer drawn in (duplication
//! leaves it out). Discord allows one stream per person, so several monitors share one video.
//!
//! Full-screen games are captured too: entering or leaving full screen (or a mode change, a UAC
//! prompt) invalidates the duplication, which is then made again, and anything else that goes
//! wrong on the way is logged and retried instead of ending the stream.

use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_NOT_FOUND,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, DXGI_OUTPUT_DESC, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, GetMonitorInfoW,
    HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo};
use windows::core::Interface;

/// A monitor that can be streamed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    /// Stable within a run: adapter and output order.
    pub id: (u32, u32),
    /// Windows' name for it, like `\\.\DISPLAY1`.
    pub device: String,
    pub name: String,
    pub primary: bool,
    /// Where it sits on the desktop, in pixels.
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// Every monitor attached to the desktop, the primary one first.
pub fn monitors() -> Vec<Monitor> {
    let mut found = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return found };
    for adapter_index in 0.. {
        let adapter = match unsafe { factory.EnumAdapters1(adapter_index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(_) => continue,
        };
        for output_index in 0.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else { break };
            let Ok(desc) = (unsafe { output.GetDesc() }) else { continue };
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }
            let RECT { left, top, right, bottom } = desc.DesktopCoordinates;
            let device = device_name(&desc);
            let number = device.trim_start_matches(r"\\.\DISPLAY").to_owned();
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let primary = unsafe { GetMonitorInfoW(desc.Monitor, &mut info) }.as_bool() && info.dwFlags & 1 != 0;
            found.push(Monitor {
                id: (adapter_index, output_index),
                name: t!("Screen {number}", number = number),
                device,
                primary,
                left,
                top,
                width: (right - left).max(0) as u32,
                height: (bottom - top).max(0) as u32,
            });
        }
    }
    found.sort_by_key(|m| (!m.primary, m.left, m.top));
    found
}

fn device_name(desc: &DXGI_OUTPUT_DESC) -> String {
    String::from_utf16_lossy(&desc.DeviceName).trim_end_matches('\0').to_owned()
}

impl Monitor {
    /// Whether an output found by its order is still this screen: plugging one in or out between
    /// choosing and streaming moves the others up.
    fn is(&self, desc: &DXGI_OUTPUT_DESC) -> bool {
        let RECT { left, top, right, bottom } = desc.DesktopCoordinates;
        desc.AttachedToDesktop.as_bool()
            && device_name(desc) == self.device
            && (left, top) == (self.left, self.top)
            && (right - left, bottom - top) == (self.width as i32, self.height as i32)
    }
}

/// A Direct3D device on one graphics card, shared by the monitors plugged into it.
type Device = (u32, ID3D11Device, ID3D11DeviceContext);

fn device_for(factory: &IDXGIFactory1, adapter_index: u32, devices: &mut Vec<Device>) -> anyhow::Result<(IDXGIAdapter1, Device)> {
    let adapter: IDXGIAdapter1 = unsafe { factory.EnumAdapters1(adapter_index) }.context("adapter")?;
    if let Some(device) = devices.iter().find(|d| d.0 == adapter_index) {
        return Ok((adapter, device.clone()));
    }
    let (device, context) = create_device(&adapter)?;
    let device = (adapter_index, device, context);
    devices.push(device.clone());
    Ok((adapter, device))
}

fn create_device(adapter: &IDXGIAdapter1) -> anyhow::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .context("Direct3D device")?;
    let device: ID3D11Device = device.ok_or_else(|| anyhow!("no device"))?;
    // A game can keep the graphics card busy; the copies of the screen should not wait behind it.
    // Raising the priority needs rights a normal user may not have, and nothing changes then.
    if let Ok(dxgi) = device.cast::<IDXGIDevice>() {
        let _ = unsafe { dxgi.SetGPUThreadPriority(7) };
    }
    Ok((device, context.ok_or_else(|| anyhow!("no context"))?))
}

/// Precomputed sampling for one monitor's downscale: for each output column and row, the source
/// byte offsets averaged into it (a box filter of up to 4×4 samples, enough to keep text readable
/// when shrinking), so the per-pixel work is integer adds.
#[derive(Default)]
struct Taps {
    x: Vec<u32>,
    y: Vec<u32>,
    per_x: usize,
    per_y: usize,
    /// 65536 / samples, rounded up, so averaging is a multiply.
    inverse: u32,
}

impl Taps {
    /// For a `source` picture whose rows are `stride` bytes apart, shrunk to `target`.
    fn new(source: (u32, u32), target: (u32, u32), stride: u32) -> Self {
        let axis = |from: u32, to: u32, stride: u32| -> (Vec<u32>, usize) {
            let to = to.max(1);
            let factor = from as f32 / to as f32;
            let per = (factor.ceil() as usize).clamp(1, 4);
            let mut offsets = Vec::with_capacity(to as usize * per);
            for o in 0..to {
                for i in 0..per {
                    let s = ((o as f32 + (i as f32 + 0.5) / per as f32) * factor) as u32;
                    offsets.push(s.min(from.saturating_sub(1)) * stride);
                }
            }
            (offsets, per)
        };
        let (x, per_x) = axis(source.0, target.0, 4);
        let (y, per_y) = axis(source.1, target.1, stride);
        let samples = (per_x * per_y) as u32;
        Self { x, y, per_x, per_y, inverse: 65536_u32.div_ceil(samples) }
    }

    #[inline]
    fn sample(&self, pixels: &[u8], ox: usize, oy: usize) -> (u32, u32, u32) {
        let (mut b, mut g, mut r) = (0u32, 0u32, 0u32);
        for &row in &self.y[oy * self.per_y..(oy + 1) * self.per_y] {
            for &column in &self.x[ox * self.per_x..(ox + 1) * self.per_x] {
                let p = (row + column) as usize;
                b += u32::from(pixels[p]);
                g += u32::from(pixels[p + 1]);
                r += u32::from(pixels[p + 2]);
            }
        }
        ((b * self.inverse) >> 16, (g * self.inverse) >> 16, (r * self.inverse) >> 16)
    }
}

/// One duplicated monitor and its last frame.
struct Source {
    monitor: Monitor,
    adapter: IDXGIAdapter1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: IDXGIOutput1,
    duplication: Option<IDXGIOutputDuplication>,
    /// The newest frame (BGRA) where the CPU can read it; it is scaled straight from there, with
    /// no copy of the full-size screen in the process's memory.
    staging: Option<ID3D11Texture2D>,
    /// The staging texture's size.
    size: (u32, u32),
    /// Where it goes in the scaled picture.
    target: Place,
    taps: Taps,
    /// The frame size and row pitch `taps` were made for.
    taps_for: (u32, u32, u32),
    /// The last problem logged and when, so one that repeats every frame is logged rarely.
    trouble: Option<(String, Instant)>,
    /// When the screen last changed, and whether a long quiet spell was logged.
    updated: Instant,
    quiet_logged: bool,
    /// The graphics card was reset (a driver update or crash): a new device is needed.
    device_lost: bool,
    /// `DuplicateOutput1` failed once and that was logged.
    first_version: bool,
    /// Since when duplicating has failed without a break.
    refused: Option<Instant>,
    /// The chosen screen as it was when the stream began.
    screen: Option<Screen>,
    /// The slower way to read the screen, while Windows refuses to duplicate it.
    gdi: Option<Gdi>,
}

/// How long duplicating may fail (a permission prompt, a mode change) before the screen is read
/// through GDI, and how often duplicating is tried again from then on.
const REFUSED: Duration = Duration::from_millis(1_500);
const RETRY: Duration = Duration::from_secs(5);

/// The screen read through GDI. Windows refuses to duplicate a screen in some computers for as
/// long as they are on (two graphics cards, with the screen on the other one; a remote session;
/// too many programs duplicating it): this works in all of them, but copies every picture.
/// A screen by Windows' own handle, and its place on the desktop.
#[derive(Clone, Copy, Debug)]
struct Screen {
    handle: HMONITOR,
    area: RECT,
}

impl Screen {
    fn of(handle: HMONITOR) -> Option<Self> {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool().then_some(Self { handle, area: info.rcMonitor })
    }

    /// Still plugged in and in the same place. GDI reads a part of the desktop, not a screen:
    /// after a change, that part can belong to a screen nobody chose to share.
    fn in_place(&self) -> bool {
        Self::of(self.handle).is_some_and(|now| now.area == self.area)
    }
}

struct Gdi {
    context: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    pixels: *mut u8,
    /// The screen chosen and where it was when the stream began.
    screen: Screen,
    size: (u32, u32),
    /// When duplicating is tried again.
    retry: Instant,
}

impl Gdi {
    fn open(screen: Screen) -> anyhow::Result<Self> {
        let RECT { left, top, right, bottom } = screen.area;
        let size = ((right - left).max(0) as u32, (bottom - top).max(0) as u32);
        if !screen.in_place() || size.0 == 0 || size.1 == 0 {
            bail!("the screen is gone or moved");
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.0 as i32,
                // Negative: the first row is the top one.
                biHeight: -(size.1 as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let context = unsafe { CreateCompatibleDC(None) };
        if context.is_invalid() {
            bail!("no GDI context");
        }
        let mut pixels = std::ptr::null_mut();
        let bitmap = match unsafe { CreateDIBSection(Some(context), &info, DIB_RGB_COLORS, &mut pixels, None, 0) } {
            Ok(bitmap) if !pixels.is_null() => bitmap,
            other => {
                unsafe {
                    let _ = DeleteDC(context);
                }
                bail!("no GDI bitmap: {:?}", other.err());
            }
        };
        let before = unsafe { SelectObject(context, bitmap.into()) };
        Ok(Self { context, bitmap, before, pixels: pixels.cast(), screen, size, retry: Instant::now() + RETRY })
    }

    /// Copies the screen into the bitmap; an error means the bitmap must not be shown.
    fn read(&mut self) -> anyhow::Result<()> {
        if !self.screen.in_place() {
            bail!("the screen is gone or moved");
        }
        let (left, top) = (self.screen.area.left, self.screen.area.top);
        unsafe {
            let screen = GetDC(None);
            let copied = BitBlt(self.context, 0, 0, self.size.0 as i32, self.size.1 as i32, Some(screen), left, top, SRCCOPY);
            ReleaseDC(None, screen);
            // The pixels are read right after: GDI must be done with them.
            let _ = GdiFlush();
            copied?;
        }
        // It may have changed during the copy.
        if !self.screen.in_place() {
            bail!("the screen is gone or moved");
        }
        Ok(())
    }

    /// The picture as BGRA rows of `width * 4` bytes.
    fn picture(&self) -> &[u8] {
        // SAFETY: the bitmap is a 32-bit DIB section of this size, alive as long as `self`, and
        // GDI only writes to it in `read`, which takes `&mut self`.
        unsafe { std::slice::from_raw_parts(self.pixels, self.size.0 as usize * self.size.1 as usize * 4) }
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.context, self.before);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.context);
        }
    }
}

impl Source {
    fn open(factory: &IDXGIFactory1, monitor: &Monitor, devices: &mut Vec<Device>) -> anyhow::Result<Self> {
        let (adapter, (_, device, context)) = device_for(factory, monitor.id.0, devices)?;
        let output: IDXGIOutput1 = unsafe { adapter.EnumOutputs(monitor.id.1) }.context("output")?.cast()?;
        let desc = unsafe { output.GetDesc() }.context("output")?;
        if !monitor.is(&desc) {
            bail!("the screens changed since {} was chosen", monitor.name);
        }
        let screen = Screen::of(desc.Monitor).filter(|screen| screen.area == desc.DesktopCoordinates);
        Ok(Self {
            monitor: monitor.clone(),
            adapter,
            device,
            context,
            output,
            duplication: None,
            staging: None,
            size: (0, 0),
            target: (0, 0, 0, 0),
            taps: Taps::default(),
            taps_for: (0, 0, 0),
            trouble: None,
            updated: Instant::now(),
            quiet_logged: false,
            device_lost: false,
            first_version: false,
            refused: None,
            screen,
            gdi: None,
        })
    }

    /// Logs a capture problem: right away when it is new, then at most every ten seconds.
    fn note(&mut self, problem: String) {
        let repeat = self.trouble.as_ref().is_some_and(|(last, at)| *last == problem && at.elapsed() < Duration::from_secs(10));
        if !repeat {
            crate::cache::debug_log(&format!("capture {}: {problem}", self.monitor.name));
            self.trouble = Some((problem, Instant::now()));
        }
    }

    /// Something failed: the duplication (and the device, when the card was reset) is made
    /// again on the next frame, and the stream keeps the last picture meanwhile.
    fn reset(&mut self, error: &windows::core::Error, during: &str) {
        if matches!(error.code(), DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET) {
            self.device_lost = true;
        }
        self.note(format!("{during}: {error} ({:#010x}); trying again", error.code().0));
        self.duplication = None;
        self.staging = None;
    }

    /// Duplicates the output. `DuplicateOutput1` takes full-screen games and HDR screens whose
    /// surfaces are not 8-bit BGRA and converts them; the first version may refuse those.
    /// It only works for threads aware of each monitor's DPI, so this one is for the call.
    fn duplicate(&mut self) -> windows::core::Result<IDXGIOutputDuplication> {
        if let Ok(output) = self.output.cast::<IDXGIOutput5>() {
            let before = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let duplicated = unsafe { output.DuplicateOutput1(&self.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) };
            if !before.is_invalid() {
                unsafe { SetThreadDpiAwarenessContext(before) };
            }
            match duplicated {
                Ok(duplication) => return Ok(duplication),
                Err(error) if !self.first_version => {
                    self.first_version = true;
                    crate::cache::debug_log(&format!("capture {}: DuplicateOutput1: {error}; using DuplicateOutput", self.monitor.name));
                }
                Err(_) => {}
            }
        }
        unsafe { self.output.DuplicateOutput(&self.device) }
    }

    /// Copies the newest frame into the staging texture; `Ok(false)` when the screen did not
    /// change.
    fn poll(&mut self) -> anyhow::Result<bool> {
        if self.device_lost {
            match create_device(&self.adapter) {
                Ok((device, context)) => {
                    (self.device, self.context) = (device, context);
                    self.device_lost = false;
                    self.note("made a new Direct3D device after the graphics card was reset".into());
                }
                Err(error) => {
                    self.note(format!("new Direct3D device: {error:#}"));
                    return Ok(false);
                }
            }
        }
        if let Some(gdi) = self.gdi.as_mut().filter(|gdi| Instant::now() < gdi.retry) {
            return match gdi.read() {
                Ok(()) => Ok(true),
                Err(error) => {
                    self.note(format!("GDI: {error:#}"));
                    Ok(false)
                }
            };
        }
        if self.duplication.is_none() {
            // Fails while a secure desktop (UAC, lock screen) is shown or during a mode change;
            // tried again next frame.
            match self.duplicate() {
                Ok(duplication) => {
                    if self.trouble.take().is_some() {
                        crate::cache::debug_log(&format!("capture {}: duplicating again", self.monitor.name));
                    }
                    self.duplication = Some(duplication);
                    self.refused = None;
                    self.gdi = None;
                }
                Err(error) => {
                    self.reset(&error, "DuplicateOutput");
                    let refused = *self.refused.get_or_insert_with(Instant::now);
                    if let Some(gdi) = self.gdi.as_mut() {
                        gdi.retry = Instant::now() + RETRY;
                    } else if refused.elapsed() > REFUSED {
                        match self.screen.ok_or_else(|| anyhow!("unknown screen")).and_then(Gdi::open) {
                            Ok(gdi) => {
                                crate::cache::debug_log(&format!("capture {}: Windows won't duplicate it; reading it through GDI", self.monitor.name));
                                self.gdi = Some(gdi);
                            }
                            Err(error) => self.note(format!("GDI: {error:#}")),
                        }
                    }
                    return Ok(false);
                }
            }
        }
        let duplication = self.duplication.clone().expect("just set");
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        match unsafe { duplication.AcquireNextFrame(0, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                // A screen can be still for long, but a full-screen game that is never seen
                // looks just like it: say so in the log once.
                if !self.quiet_logged && self.updated.elapsed() > Duration::from_secs(15) {
                    self.quiet_logged = true;
                    crate::cache::debug_log(&format!("capture {}: no screen updates for 15 s", self.monitor.name));
                }
                return Ok(false);
            }
            Err(error) => {
                // ACCESS_LOST is the usual one: a full-screen switch or a mode change.
                drop(duplication);
                self.reset(&error, "AcquireNextFrame");
                return Ok(false);
            }
        }
        // Only the pointer moved: the picture is the same, and the pointer is drawn separately.
        // The first picture counts always: a screen that was still when the stream began would
        // stay black until something moved on it.
        let changed = info.LastPresentTime != 0 || self.staging.is_none();
        let copied = if changed { self.copy(resource) } else { Ok(()) };
        unsafe {
            let _ = duplication.ReleaseFrame();
        }
        if let Err(error) = copied {
            drop(duplication);
            self.reset(&error, "copy");
            return Ok(false);
        }
        if changed {
            self.updated = Instant::now();
            if std::mem::take(&mut self.quiet_logged) {
                crate::cache::debug_log(&format!("capture {}: the screen changes again", self.monitor.name));
            }
        }
        Ok(changed)
    }

    fn copy(&mut self, resource: Option<IDXGIResource>) -> windows::core::Result<()> {
        let texture: ID3D11Texture2D = resource.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_ACCESS_LOST))?.cast()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        if self.size != (desc.Width, desc.Height) {
            // First frame, or the screen's mode changed.
            self.staging = None;
            self.size = (desc.Width, desc.Height);
        }
        if self.staging.is_none() {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                BindFlags: 0,
                MiscFlags: 0,
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MipLevels: 1,
                ArraySize: 1,
                ..desc
            };
            let mut staging = None;
            unsafe { self.device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }?;
            self.staging = staging;
        }
        let staging = self.staging.as_ref().expect("just set");
        unsafe { self.context.CopyResource(staging, &texture) };
        Ok(())
    }

    /// Scales the newest frame into its place in `nv12`, reading the staging texture in place.
    fn scale(&mut self, nv12: &mut [u8], width: u32) {
        if let Some(gdi) = &self.gdi {
            let (w, h) = gdi.size;
            if self.taps_for != (w, h, w * 4) {
                self.taps = Taps::new((w, h), (self.target.2, self.target.3), w * 4);
                self.taps_for = (w, h, w * 4);
            }
            return scale_into_nv12(self.target, &self.taps, gdi.picture(), nv12, width);
        }
        let Some(staging) = self.staging.clone() else { return };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(error) = unsafe { self.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) } {
            self.reset(&error, "map");
            return;
        }
        let (w, h) = self.size;
        let pitch = mapped.RowPitch;
        if self.taps_for != (w, h, pitch) {
            self.taps = Taps::new((w, h), (self.target.2, self.target.3), pitch);
            self.taps_for = (w, h, pitch);
        }
        // SAFETY: the texture stays mapped for reading until the Unmap below, and a mapped 2D
        // texture is `RowPitch` bytes per row for each of its `h` rows.
        let pixels = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, pitch as usize * h as usize) };
        scale_into_nv12(self.target, &self.taps, pixels, nv12, width);
        unsafe { self.context.Unmap(&staging, 0) };
    }
}

/// The chosen monitors, captured and scaled into one picture of at most `max` pixels.
pub struct Capturer {
    sources: Vec<Source>,
    width: u32,
    height: u32,
    /// The monitors without the pointer, redrawn only when a screen changes.
    nv12: Vec<u8>,
    /// What is sent: `nv12` with the pointer on top.
    out: Vec<u8>,
    fresh: bool,
}

impl Capturer {
    pub fn new(chosen: &[Monitor], max: (u32, u32)) -> anyhow::Result<Self> {
        if chosen.is_empty() {
            bail!("no screen chosen");
        }
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.context("DXGI")?;
        let mut devices = Vec::new();
        let mut sources = chosen.iter().map(|m| Source::open(&factory, m, &mut devices)).collect::<anyhow::Result<Vec<_>>>()?;
        let (width, height) = layout(&mut sources, max);
        let nv12 = vec![0; nv12_len(width, height)];
        let out = nv12.clone();
        let mut capturer = Self { sources, width, height, nv12, out, fresh: true };
        capturer.clear();
        Ok(capturer)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn clear(&mut self) {
        let luma = (self.width * self.height) as usize;
        self.nv12[..luma].fill(16);
        self.nv12[luma..].fill(128);
    }

    /// The current picture, NV12. Only monitors whose screen changed are scaled again.
    pub fn frame(&mut self) -> anyhow::Result<&[u8]> {
        let fresh = std::mem::take(&mut self.fresh);
        for source in &mut self.sources {
            if source.poll()? || fresh {
                source.scale(&mut self.nv12, self.width);
            }
        }
        self.out.copy_from_slice(&self.nv12);
        self.draw_pointer();
        Ok(&self.out)
    }

    /// Draws an arrow where the mouse is, on whichever chosen monitor has it.
    fn draw_pointer(&mut self) {
        let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        if unsafe { GetCursorInfo(&mut info) }.is_err() || info.flags.0 & CURSOR_SHOWING.0 == 0 {
            return;
        }
        let (x, y) = (info.ptScreenPos.x, info.ptScreenPos.y);
        let Some(source) = self.sources.iter().find(|s| {
            let m = &s.monitor;
            x >= m.left && y >= m.top && x < m.left + m.width as i32 && y < m.top + m.height as i32
        }) else {
            return;
        };
        let m = &source.monitor;
        let (tx, ty, tw, _) = source.target;
        let scale = tw as f32 / m.width as f32;
        let px = tx as f32 + (x - m.left) as f32 * scale;
        let py = ty as f32 + (y - m.top) as f32 * scale;
        // Shrunk with its monitor, but never so small it disappears.
        draw_arrow(&mut self.out, self.width, self.height, px, py, scale.max(0.75));
    }
}

/// The classic pointer: `#` outline, `.` fill.
const ARROW: [&str; 19] = [
    "#           ",
    "##          ",
    "#.#         ",
    "#..#        ",
    "#...#       ",
    "#....#      ",
    "#.....#     ",
    "#......#    ",
    "#.......#   ",
    "#........#  ",
    "#.........# ",
    "#......#####",
    "#...#..#    ",
    "#..##..#    ",
    "#.#  #..#   ",
    "##   #..#   ",
    "#     #..#  ",
    "      #..#  ",
    "       ##   ",
];

fn draw_arrow(nv12: &mut [u8], width: u32, height: u32, x: f32, y: f32, scale: f32) {
    let (w, h) = (width as usize, height as usize);
    let size_x = (ARROW[0].len() as f32 * scale).ceil() as usize;
    let size_y = (ARROW.len() as f32 * scale).ceil() as usize;
    let (left, top) = (x.max(0.0) as usize, y.max(0.0) as usize);
    let luma = w * h;
    for oy in top..(top + size_y).min(h) {
        for ox in left..(left + size_x).min(w) {
            let row = ((oy - top) as f32 / scale) as usize;
            let column = ((ox - left) as f32 / scale) as usize;
            let value = match ARROW.get(row).and_then(|r| r.as_bytes().get(column)) {
                Some(b'#') => 16,
                Some(b'.') => 235,
                _ => continue,
            };
            nv12[oy * w + ox] = value;
            // Black and white have no color.
            let chroma = luma + (oy / 2) * w + (ox & !1);
            nv12[chroma] = 128;
            nv12[chroma + 1] = 128;
        }
    }
}

pub fn nv12_len(width: u32, height: u32) -> usize {
    (width * height * 3 / 2) as usize
}

/// Where a monitor goes in the picture: left, top, width, height.
type Place = (u32, u32, u32, u32);

/// Where each monitor goes in the picture, and the picture's size.
fn layout(sources: &mut [Source], max: (u32, u32)) -> (u32, u32) {
    let sizes: Vec<(u32, u32)> = sources.iter().map(|s| (s.monitor.width, s.monitor.height)).collect();
    let (size, targets) = grid(&sizes, max);
    for (source, target) in sources.iter_mut().zip(targets) {
        source.target = target;
        // Made for the frame once its size and row pitch are known.
        source.taps_for = (0, 0, 0);
    }
    size
}

/// A grid as close to 16:9 as the count allows (one monitor alone, two side by side, three or four
/// in two rows, the last row centered), each monitor filling its cell in its own proportions,
/// scaled down to fit `max`. Widths are multiples of 16 and heights of 8, which every hardware
/// encoder takes; positions and sizes are even, as NV12 needs.
fn grid(sizes: &[(u32, u32)], max: (u32, u32)) -> ((u32, u32), Vec<Place>) {
    let count = sizes.len().max(1);
    let columns = (count as f64).sqrt().ceil() as usize;
    let rows = count.div_ceil(columns);
    let cell_w = f64::from(sizes.iter().map(|s| s.0).max().unwrap_or(16).max(2));
    let cell_h = f64::from(sizes.iter().map(|s| s.1).max().unwrap_or(16).max(2));
    let (span_w, span_h) = (cell_w * columns as f64, cell_h * rows as f64);
    let fit = (f64::from(max.0) / span_w).min(f64::from(max.1) / span_h).min(1.0);
    let width = ((span_w * fit) as u32 & !15).max(16);
    let height = ((span_h * fit) as u32 & !7).max(8);
    let scale = (f64::from(width) / span_w).min(f64::from(height) / span_h);
    let origin_x = (f64::from(width) - span_w * scale) / 2.0;
    let origin_y = (f64::from(height) - span_h * scale) / 2.0;
    let even = |v: f64| (v.max(0.0) as u32) & !1;
    let targets = sizes
        .iter()
        .enumerate()
        .map(|(i, &(mw, mh))| {
            let (row, column) = (i / columns, i % columns);
            let in_row = if row == rows - 1 { count - row * columns } else { columns };
            let shift = (columns - in_row) as f64 * cell_w * scale / 2.0;
            let fill = (cell_w / f64::from(mw.max(1))).min(cell_h / f64::from(mh.max(1)));
            let (w, h) = (f64::from(mw) * fill * scale, f64::from(mh) * fill * scale);
            let x = even(origin_x + shift + column as f64 * cell_w * scale + (cell_w * scale - w) / 2.0);
            let y = even(origin_y + row as f64 * cell_h * scale + (cell_h * scale - h) / 2.0);
            (x, y, even(w).min(width - x), even(h).min(height - y))
        })
        .collect();
    ((width, height), targets)
}

// BT.601 limited range, the colors a decoder assumes when the stream does not say.

#[inline]
fn luma(b: u32, g: u32, r: u32) -> u8 {
    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).min(255) as u8
}

#[inline]
fn chroma(b: u32, g: u32, r: u32) -> (u8, u8) {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (u.clamp(0, 255) as u8, v.clamp(0, 255) as u8)
}

/// Area-averaged downscale of one monitor into its place in the NV12 picture, two output rows
/// (one chroma row) at a time, spread over a few threads.
fn scale_into_nv12(target: Place, taps: &Taps, pixels: &[u8], nv12: &mut [u8], width: u32) {
    let (tx, ty, tw, th) = target;
    if tw < 2 || th < 2 || taps.x.is_empty() {
        return;
    }
    let (tx, tw) = (tx as usize, tw as usize);
    let height = nv12.len() * 2 / 3 / width as usize;
    let (luma_plane, chroma_plane) = nv12.split_at_mut(width as usize * height);
    let w = width as usize;
    let first_pair = (ty / 2) as usize;
    let pairs = (th / 2) as usize;
    let luma_rows = luma_plane.chunks_mut(w * 2).skip(first_pair).take(pairs);
    let chroma_rows = chroma_plane.chunks_mut(w).skip(first_pair).take(pairs);
    let mut jobs: Vec<(usize, &mut [u8], &mut [u8])> = luma_rows.zip(chroma_rows).enumerate().map(|(i, (l, c))| (i, l, c)).collect();
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
    let per = jobs.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        for chunk in jobs.chunks_mut(per) {
            scope.spawn(|| {
                for (pair, luma_rows, chroma_row) in chunk.iter_mut() {
                    let oy = *pair * 2;
                    let (top, bottom) = luma_rows.split_at_mut(w);
                    for ox in (0..tw).step_by(2) {
                        let x = tx + ox;
                        let (b0, g0, r0) = taps.sample(pixels, ox, oy);
                        let (b1, g1, r1) = taps.sample(pixels, ox + 1, oy);
                        let (b2, g2, r2) = taps.sample(pixels, ox, oy + 1);
                        let (b3, g3, r3) = taps.sample(pixels, ox + 1, oy + 1);
                        top[x] = luma(b0, g0, r0);
                        top[x + 1] = luma(b1, g1, r1);
                        bottom[x] = luma(b2, g2, r2);
                        bottom[x + 1] = luma(b3, g3, r3);
                        let (u, v) = chroma((b0 + b1 + b2 + b3) >> 2, (g0 + g1 + g2 + g3) >> 2, (r0 + r1 + r2 + r3) >> 2);
                        chroma_row[x] = u;
                        chroma_row[x + 1] = v;
                    }
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::stream::capture::{Taps, chroma, draw_arrow, grid, luma, nv12_len};

    /// Needs a screen, so not in CI: both ways of reading it give the same picture.
    #[test]
    #[ignore]
    fn gdi_reads_what_duplication_reads() {
        use crate::stream::capture::{Capturer, Gdi, monitors};
        let monitors = monitors();
        let mut capturer = Capturer::new(&monitors[..1], (1280, 720)).unwrap();
        let (width, height) = capturer.size();
        let mut picture = Vec::new();
        for _ in 0..20 {
            picture = capturer.frame().unwrap().to_vec();
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        let screen = capturer.sources[0].screen.unwrap();
        // Another screen in the chosen one's place in the list is not opened.
        let mut other = monitors[0].clone();
        other.device = r"\\.\DISPLAY99".into();
        let factory = unsafe { windows::Win32::Graphics::Dxgi::CreateDXGIFactory1() }.unwrap();
        assert!(crate::stream::capture::Source::open(&factory, &other, &mut Vec::new()).is_err());
        // One that is not where it was is never read.
        let mut moved = screen;
        moved.area.left += 1;
        assert!(Gdi::open(moved).is_err());
        let mut gdi = Gdi::open(screen).unwrap();
        let began = std::time::Instant::now();
        gdi.read().unwrap();
        println!("GDI read in {:?}", began.elapsed());
        capturer.sources[0].gdi = Some(gdi);
        let again = capturer.frame().unwrap();
        let pixels = (width * height) as usize;
        let difference: f64 = picture[..pixels].iter().zip(&again[..pixels]).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / pixels as f64;
        let light: f64 = again[..pixels].iter().map(|v| f64::from(*v)).sum::<f64>() / pixels as f64;
        println!("mean difference {difference:.2}, mean light {light:.1}");
        assert!(difference < 12.0);
    }

    /// Needs a screen, so not in CI: what a second stream gets while a first one, hung, still
    /// holds the screen.
    #[test]
    #[ignore]
    fn a_screen_held_by_another_capture() {
        let monitors = crate::stream::capture::monitors();
        let first = crate::stream::capture::Capturer::new(&monitors[..1], (1280, 720)).unwrap();
        let second = crate::stream::capture::Capturer::new(&monitors[..1], (1280, 720));
        println!("while held: {:?}", second.as_ref().map(|c| c.size()).map_err(|e| format!("{e:#}")));
        drop((first, second));
        crate::stream::capture::Capturer::new(&monitors[..1], (1280, 720)).unwrap();
    }

    #[test]
    fn one_monitor_fills_the_picture() {
        let ((w, h), targets) = grid(&[(2560, 1440)], (1280, 720));
        assert_eq!((w, h), (1280, 720));
        assert_eq!(targets, vec![(0, 0, 1280, 720)]);
    }

    #[test]
    fn three_monitors_take_two_rows_with_the_last_centered() {
        let ((w, h), targets) = grid(&[(1920, 1080); 3], (1920, 1080));
        assert_eq!((w, h), (1920, 1080));
        assert_eq!(targets[0], (0, 0, 960, 540));
        assert_eq!(targets[1], (960, 0, 960, 540));
        assert_eq!(targets[2], (480, 540, 960, 540));
    }

    #[test]
    fn two_monitors_sit_side_by_side_and_sizes_suit_encoders() {
        let ((w, h), targets) = grid(&[(1920, 1080), (1280, 1024)], (1920, 1080));
        assert_eq!(w % 16, 0);
        assert_eq!(h % 8, 0);
        assert_eq!(targets[0].1, targets[1].1);
        assert!(targets[1].0 >= targets[0].0 + targets[0].2);
        for (x, y, tw, th) in targets {
            assert!(x % 2 == 0 && y % 2 == 0 && tw % 2 == 0 && th % 2 == 0);
            assert!(x + tw <= w && y + th <= h);
        }
    }

    #[test]
    fn the_pointer_stays_inside_the_picture() {
        let (w, h) = (64, 32);
        let mut picture = vec![0; nv12_len(w, h)];
        draw_arrow(&mut picture, w, h, 58.0, 26.0, 1.0);
        assert_eq!(picture[26 * 64 + 58], 16);
        assert_eq!(picture[27 * 64 + 59], 16);
        assert_eq!(picture[28 * 64 + 59], 235);
    }

    #[test]
    fn colors_convert_to_limited_range() {
        assert_eq!((luma(0, 0, 0), chroma(0, 0, 0)), (16, (128, 128)));
        assert_eq!((luma(255, 255, 255), chroma(255, 255, 255)), (235, (128, 128)));
        let (y, (u, v)) = (luma(0, 0, 255), chroma(0, 0, 255));
        assert!(y < 90 && u < 128 && v > 200);
    }

    #[test]
    fn halving_averages_each_two_by_two_block() {
        // A 4×2 BGRA picture: a white block and a black block, shrunk to 2×1.
        let mut pixels = vec![0u8; 4 * 2 * 4];
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            pixels[(y * 4 + x) * 4..(y * 4 + x) * 4 + 3].copy_from_slice(&[255, 255, 255]);
        }
        pixels[(2 * 4) + 2] = 200;
        let taps = Taps::new((4, 2), (2, 1), 16);
        assert_eq!(taps.sample(&pixels, 0, 0), (255, 255, 255));
        assert_eq!(taps.sample(&pixels, 1, 0), (0, 0, 50));
    }

    #[test]
    fn padded_rows_from_the_graphics_card_sample_the_same() {
        // The same 4×2 picture with each row padded to 24 bytes, as a mapped texture may be.
        let mut tight = vec![0u8; 4 * 2 * 4];
        let mut padded = vec![0xee_u8; 24 * 2];
        for (i, value) in (0..32u8).enumerate() {
            let (y, x) = (i / 16, i % 16);
            tight[i] = value * 7;
            padded[y * 24 + x] = value * 7;
        }
        let (a, b) = (Taps::new((4, 2), (2, 1), 16), Taps::new((4, 2), (2, 1), 24));
        for ox in 0..2 {
            assert_eq!(a.sample(&tight, ox, 0), b.sample(&padded, ox, 0));
        }
    }
}
