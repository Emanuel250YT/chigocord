//! H.264 through Media Foundation: the graphics card's encoder (NVIDIA NVENC, AMD AMF or Intel
//! Quick Sync, each published by its driver as a Media Foundation transform) or, without one,
//! Windows' own software encoder.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use windows::core::{GUID, Interface, PWSTR};

/// Which encoder to use, as saved in the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Choice {
    /// The graphics card's encoder if there is one, else software.
    #[default]
    Automatic,
    Nvidia,
    Amd,
    Intel,
    Software,
}

impl Choice {
    pub const ALL: [Choice; 5] = [Choice::Automatic, Choice::Nvidia, Choice::Amd, Choice::Intel, Choice::Software];

    pub fn label(self) -> &'static str {
        match self {
            Choice::Automatic => t!("Automatic"),
            Choice::Nvidia => "NVIDIA NVENC",
            Choice::Amd => "AMD AMF",
            Choice::Intel => "Intel Quick Sync",
            Choice::Software => t!("Software (CPU)"),
        }
    }

    fn vendor(self) -> Option<&'static str> {
        match self {
            Choice::Nvidia => Some("VEN_10DE"),
            Choice::Amd => Some("VEN_1002"),
            Choice::Intel => Some("VEN_8086"),
            _ => None,
        }
    }
}

/// Windows' own encoder, as the log and the stream's panel name it.
const SOFTWARE_NAME: &str = "Microsoft H.264 Encoder";

/// How long an encoder may go without taking a picture, or without giving one back, before it
/// counts as stuck.
const STUCK: Duration = Duration::from_secs(2);

/// The pictures an encoder gets to show it works before a stream relies on it.
const TRIAL: u32 = 30;

/// An encoder found on this computer.
#[derive(Clone, Debug)]
pub struct Available {
    pub choice: Choice,
    pub name: String,
}

pub(crate) fn start_media_foundation() -> anyhow::Result<()> {
    unsafe {
        // Already initialized on this thread is fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).context("Media Foundation")?;
    }
    Ok(())
}

/// The H.264 encoders that take NV12, hardware ones first.
fn enumerate(hardware: bool) -> Vec<IMFActivate> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
    let flags = if hardware { MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER } else { MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    let mut found = Vec::new();
    unsafe {
        if MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &mut list, &mut count).is_err() || list.is_null() {
            return found;
        }
        for i in 0..count as usize {
            if let Some(activate) = (*list.add(i)).take() {
                found.push(activate);
            }
        }
        CoTaskMemFree(Some(list as *const _));
    }
    found
}

fn string(activate: &IMFActivate, key: &GUID) -> Option<String> {
    let mut value = PWSTR::null();
    let mut length = 0u32;
    unsafe {
        activate.GetAllocatedString(key, &mut value, &mut length).ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.0 as *const _));
        text
    }
}

fn choice_of(activate: &IMFActivate) -> Choice {
    let vendor = string(activate, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute).unwrap_or_default().to_ascii_uppercase();
    [Choice::Nvidia, Choice::Amd, Choice::Intel].into_iter().find(|c| c.vendor().is_some_and(|v| vendor.contains(v))).unwrap_or(Choice::Software)
}

/// The encoders this computer has, for the settings.
pub fn available() -> Vec<Available> {
    if start_media_foundation().is_err() {
        return Vec::new();
    }
    // Drivers leave their encoders registered after the card is gone (activating one then fails),
    // so only encoders that start count.
    let mut found: Vec<Available> = enumerate(true)
        .iter()
        .filter(|a| {
            let started = unsafe { a.ActivateObject::<IMFTransform>() }.is_ok();
            if started {
                let _ = unsafe { a.ShutdownObject() };
            }
            started
        })
        .map(|a| Available { choice: choice_of(a), name: string(a, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_default() })
        .filter(|a| a.choice != Choice::Software)
        .collect();
    if !enumerate(false).is_empty() {
        found.push(Available { choice: Choice::Software, name: SOFTWARE_NAME.into() });
    }
    found
}

static DETECTED: std::sync::OnceLock<Vec<Available>> = std::sync::OnceLock::new();

/// Looks for encoders once, off the UI thread (drivers can take a moment to answer).
pub fn detect() {
    if DETECTED.get().is_none() {
        let _ = std::thread::Builder::new().name("encoder-detect".into()).spawn(|| {
            let _ = DETECTED.set(available());
        });
    }
}

/// The encoders found by `detect`, or `None` while it is still looking.
pub fn detected() -> Option<&'static [Available]> {
    DETECTED.get().map(Vec::as_slice)
}

fn variant_u32(value: u32) -> VARIANT {
    let mut variant = VARIANT::default();
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = value;
    }
    variant
}

fn variant_bool(value: bool) -> VARIANT {
    let mut variant = VARIANT::default();
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = windows::Win32::Foundation::VARIANT_BOOL(if value { -1 } else { 0 });
    }
    variant
}

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

/// Sets one side's media type: built from scratch first; drivers that only take a type they offered
/// themselves get their own with our values on it.
unsafe fn set_type(
    transform: &IMFTransform,
    input: bool,
    subtype: &GUID,
    fill: &dyn Fn(&IMFMediaType) -> windows::core::Result<()>,
) -> windows::core::Result<()> {
    let apply = |kind: &IMFMediaType| unsafe {
        if input { transform.SetInputType(0, kind, 0) } else { transform.SetOutputType(0, kind, 0) }
    };
    let fresh = unsafe { MFCreateMediaType() }?;
    unsafe {
        fresh.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        fresh.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    }
    fill(&fresh)?;
    let Err(first) = apply(&fresh) else { return Ok(()) };
    for index in 0..64 {
        let offered = match unsafe { if input { transform.GetInputAvailableType(0, index) } else { transform.GetOutputAvailableType(0, index) } } {
            Ok(kind) => kind,
            Err(_) => break,
        };
        if unsafe { offered.GetGUID(&MF_MT_SUBTYPE) }.is_ok_and(|s| s == *subtype) && fill(&offered).is_ok() && apply(&offered).is_ok() {
            return Ok(());
        }
    }
    Err(first)
}

/// One access unit (Annex B) and the time of the frame it encodes, in 100-nanosecond units.
pub struct Encoded {
    pub data: Vec<u8>,
    pub time: i64,
}

/// A Direct3D device on the encoder's own graphics card, which some drivers want before they
/// encode anything.
fn device_manager(vendor: &str) -> anyhow::Result<IMFDXGIDeviceManager> {
    let wanted = vendor.strip_prefix("VEN_").and_then(|id| u32::from_str_radix(id, 16).ok()).ok_or_else(|| anyhow!("unknown vendor"))?;
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().context("DXGI")?;
        let adapter = (0..)
            .map_while(|index| factory.EnumAdapters1(index).ok())
            .find(|adapter| adapter.GetDesc1().is_ok_and(|desc| desc.VendorId == wanted))
            .ok_or_else(|| anyhow!("no graphics card of its vendor"))?;
        let mut device = None;
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None)
            .context("Direct3D device")?;
        let device = device.ok_or_else(|| anyhow!("no Direct3D device"))?;
        // The driver's threads use it too.
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let mut token = 0;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager).context("device manager")?;
        let manager = manager.ok_or_else(|| anyhow!("no device manager"))?;
        manager.ResetDevice(&device, token).context("device manager")?;
        Ok(manager)
    }
}

/// Where an encoder comes from.
enum Origin {
    /// The graphics card's; `device` hands it a Direct3D device first.
    Hardware { activate: IMFActivate, device: bool },
    Software,
}

/// An open encoder. Frames go in as NV12; whole access units come out as Annex B H.264.
pub struct Encoder {
    transform: IMFTransform,
    /// Hardware transforms are asynchronous: they say when they want input and have output.
    events: Option<IMFMediaEventGenerator>,
    /// Pictures it asked for and has not got yet. Drivers ask ahead, for several at once or
    /// right after taking one, so every request counts: one missed is waited for forever.
    asked: u32,
    /// When it last gave a picture back, or took one with none waiting inside.
    answered: Instant,
    /// Pictures that went in since then.
    waiting: u32,
    /// Where the stream's time starts: the trial pictures came before.
    start: i64,
    /// What came out in the trial; it holds the parameter sets, which some encoders send once.
    trial: Vec<u8>,
    /// Kept alive while the encoder uses it.
    _device: Option<IMFDXGIDeviceManager>,
    codec: Option<ICodecAPI>,
    provides_samples: bool,
    output_size: u32,
    settings: Settings,
    last_time: i64,
    pub name: String,
    pub hardware: bool,
}

// The transform is created and used on the encoder thread only.
unsafe impl Send for Encoder {}

impl Encoder {
    /// Changes the bitrate while encoding (Media Foundation encoders take it between frames).
    /// Returns false when this encoder doesn't allow it.
    pub fn set_bitrate(&mut self, bits: u32) -> bool {
        let Some(codec) = &self.codec else { return false };
        let done = unsafe { codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &variant_u32(bits)) }.is_ok();
        if done {
            self.settings.bitrate = bits;
        }
        done
    }
}

impl Encoder {
    /// Opens an encoder and makes sure it really encodes. The ones named in `failed` stopped
    /// working in this stream and are left out. When the chosen one is not there or does not
    /// work, the others are tried: a stream from another encoder beats no stream.
    pub fn new(choice: Choice, settings: Settings, failed: &[String]) -> anyhow::Result<Self> {
        start_media_foundation()?;
        let mut hardware: Vec<(IMFActivate, String)> = enumerate(true)
            .into_iter()
            .map(|activate| {
                let name = string(&activate, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_else(|| "Hardware encoder".into());
                (activate, name)
            })
            .collect();
        // The chosen vendor's first; the sort keeps the system's order otherwise.
        hardware.sort_by_key(|(activate, _)| choice != Choice::Automatic && choice_of(activate) != choice);
        // Without a Direct3D device first: the way that works on most drivers.
        let mut candidates: Vec<(Origin, String)> = hardware
            .into_iter()
            .flat_map(|(activate, name)| {
                [false, true].map(|device| (Origin::Hardware { activate: activate.clone(), device }, name.clone()))
            })
            .collect();
        let software = (Origin::Software, SOFTWARE_NAME.to_owned());
        if choice == Choice::Software {
            candidates.insert(0, software);
        } else {
            candidates.push(software);
        }
        let mut last = anyhow!("no H.264 encoder on this computer");
        for (origin, name) in candidates.into_iter().filter(|(_, name)| !failed.contains(name)) {
            let with = if matches!(origin, Origin::Hardware { device: true, .. }) { " with a Direct3D device" } else { "" };
            match Self::open(&origin, name.clone(), &settings).and_then(Self::tried) {
                Ok(encoder) => {
                    crate::cache::debug_log(&format!(
                        "encoder {name}{with}: works, {}x{} at {} fps, {} kbps",
                        settings.width,
                        settings.height,
                        settings.fps,
                        settings.bitrate / 1000
                    ));
                    return Ok(encoder);
                }
                Err(error) => {
                    crate::cache::debug_log(&format!("encoder {name}{with}: {error:#}"));
                    last = error;
                }
            }
        }
        Err(last)
    }

    /// Encodes gray pictures until one comes out: drivers can accept everything and then never
    /// encode, which would show as a stream that is live and black.
    fn tried(mut self) -> anyhow::Result<Self> {
        let Settings { width, height, fps, .. } = self.settings;
        let mut gray = vec![128; crate::stream::capture::nv12_len(width, height)];
        let step = 10_000_000 / i64::from(fps);
        let began = Instant::now();
        for index in 0..TRIAL {
            // Not the same picture each time, so none is skipped as a repeat.
            gray[..width as usize].fill(if index % 2 == 0 { 60 } else { 180 });
            let units = self.feed(&gray, index == 0, i64::from(index) * step)?;
            self.start = i64::from(index + 1) * step;
            for unit in units {
                self.trial.extend(unit.data);
            }
            if !self.trial.is_empty() {
                return Ok(self);
            }
            if began.elapsed() > STUCK {
                break;
            }
        }
        // The last ones may still be inside.
        while let Some(events) = self.events.clone().filter(|_| began.elapsed() < STUCK) {
            let mut units = Vec::new();
            self.collect(&events, &mut units)?;
            for unit in units {
                self.trial.extend(unit.data);
            }
            if !self.trial.is_empty() {
                return Ok(self);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        bail!("it takes pictures and gives none back")
    }

    fn open(origin: &Origin, name: String, settings: &Settings) -> anyhow::Result<Self> {
        let hardware = matches!(origin, Origin::Hardware { .. });
        let transform: IMFTransform = match origin {
            Origin::Hardware { activate, .. } => {
                // A second try needs a new transform, not the one the first try shut down.
                let _ = unsafe { activate.ShutdownObject() };
                unsafe { activate.ActivateObject() }.context("activate")?
            }
            // By its own id: another program's encoder registered on this computer can come
            // first in the list of software ones.
            Origin::Software => match unsafe { CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER) } {
                Ok(transform) => transform,
                Err(error) => {
                    let first = enumerate(false).into_iter().next().ok_or_else(|| anyhow!("Windows' encoder: {error}"))?;
                    unsafe { first.ActivateObject() }.context("activate")?
                }
            },
        };
        let mut events = None;
        let mut manager = None;
        if let Origin::Hardware { activate, device } = origin {
            let attributes = unsafe { transform.GetAttributes() }.context("attributes")?;
            unsafe { attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }.context("unlock")?;
            unsafe {
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            events = Some(transform.cast::<IMFMediaEventGenerator>().context("events")?);
            if *device {
                let made = device_manager(choice_of(activate).vendor().unwrap_or_default())?;
                unsafe { transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, made.as_raw() as usize) }.context("Direct3D device")?;
                manager = Some(made);
            }
        }
        let codec = transform.cast::<ICodecAPI>().ok();
        if let Some(codec) = &codec {
            unsafe {
                // Each may be unsupported by one driver or another; the defaults are fine then.
                let _ = codec.SetValue(&CODECAPI_AVLowLatencyMode, &variant_bool(true));
                let _ = codec.SetValue(&CODECAPI_AVEncCommonRateControlMode, &variant_u32(eAVEncCommonRateControlMode_CBR.0 as u32));
                let _ = codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &variant_u32(settings.bitrate));
                let _ = codec.SetValue(&CODECAPI_AVEncMPVGOPSize, &variant_u32(settings.fps * 2));
                let _ = codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &variant_u32(0));
            }
        }

        let frame_size = ((settings.width as u64) << 32) | settings.height as u64;
        let frame_rate = ((settings.fps as u64) << 32) | 1;
        let video = |kind: &IMFMediaType| -> windows::core::Result<()> {
            unsafe {
                kind.SetUINT64(&MF_MT_FRAME_SIZE, frame_size)?;
                kind.SetUINT64(&MF_MT_FRAME_RATE, frame_rate)?;
                kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
                kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            }
        };
        let h264 = |kind: &IMFMediaType, profile: eAVEncH264VProfile| -> windows::core::Result<()> {
            video(kind)?;
            unsafe {
                kind.SetUINT32(&MF_MT_AVG_BITRATE, settings.bitrate)?;
                kind.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.0 as u32)?;
                kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32)
            }
        };
        unsafe {
            // Output first: H.264 encoders only list their inputs once it is set.
            // Baseline: every viewer's decoder takes it. A driver without it gets the next one.
            let mut set = Ok(());
            for profile in [eAVEncH264VProfile_Base, eAVEncH264VProfile_ConstrainedBase, eAVEncH264VProfile_Main] {
                set = set_type(&transform, false, &MFVideoFormat_H264, &|kind| h264(kind, profile));
                if set.is_ok() {
                    break;
                }
            }
            set.context("output type")?;
            set_type(&transform, true, &MFVideoFormat_NV12, &video).context("input type")?;

            let info = transform.GetOutputStreamInfo(0)?;
            let provides_samples = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
            // Some drivers start only after a flush, as browsers send; others don't know it.
            let _ = transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                transform,
                events,
                asked: 0,
                answered: Instant::now(),
                waiting: 0,
                start: 0,
                trial: Vec::new(),
                _device: manager,
                codec,
                provides_samples,
                output_size: info.cbSize.max(settings.width * settings.height),
                settings: *settings,
                last_time: 0,
                name,
                hardware,
            })
        }
    }

    /// Encodes one NV12 frame taken at `time` (100-nanosecond units); returns the access units
    /// that came out (zero, one or a few: hardware encoders run a frame or two behind). Fails
    /// when the encoder is stuck, so the stream can go on with another.
    pub fn encode(&mut self, nv12: &[u8], keyframe: bool, time: i64) -> anyhow::Result<Vec<Encoded>> {
        let mut units = self.feed(nv12, keyframe, time + self.start)?;
        // What was left of the trial, give or take the driver's rounding.
        let half = 5_000_000 / i64::from(self.settings.fps);
        units.retain(|unit| unit.time + half >= self.start);
        for unit in &mut units {
            unit.time = (unit.time - self.start).max(0);
        }
        Ok(units)
    }

    fn feed(&mut self, nv12: &[u8], keyframe: bool, time: i64) -> anyhow::Result<Vec<Encoded>> {
        if keyframe && let Some(codec) = &self.codec {
            unsafe {
                let _ = codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1));
            }
        }
        let sample = self.input_sample(nv12, time)?;
        let mut out = Vec::new();
        match self.events.clone() {
            None => {
                unsafe { self.transform.ProcessInput(0, &sample, 0) }.context("ProcessInput")?;
                while let Some(unit) = self.output()? {
                    out.push(unit);
                }
            }
            Some(events) => {
                // The picture goes in once the encoder asked for one, taking output meanwhile.
                let began = Instant::now();
                loop {
                    self.collect(&events, &mut out)?;
                    if self.asked > 0 {
                        self.asked -= 1;
                        match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
                            Ok(()) => break,
                            // It asked too early: it will ask again.
                            Err(error) if error.code() == MF_E_NOTACCEPTING => {}
                            Err(error) => return Err(error).context("ProcessInput"),
                        }
                    } else if began.elapsed() > STUCK {
                        bail!("it stopped taking pictures");
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                // And whatever is ready now, without waiting.
                self.collect(&events, &mut out)?;
            }
        }
        if out.is_empty() {
            if self.waiting == 0 {
                self.answered = Instant::now();
            }
            self.waiting += 1;
            // Slow streams (few pictures) are not stuck ones: both have to be long.
            if self.waiting > TRIAL && self.answered.elapsed() > STUCK {
                bail!("it stopped giving pictures back");
            }
        } else {
            self.waiting = 0;
        }
        Ok(out)
    }

    /// Takes every event waiting, without waiting for more: requests are counted, output is read.
    fn collect(&mut self, events: &IMFMediaEventGenerator, out: &mut Vec<Encoded>) -> anyhow::Result<()> {
        loop {
            let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(event) => event,
                Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(error) => return Err(error).context("GetEvent"),
            };
            match unsafe { event.GetType() }? {
                t if t == METransformNeedInput.0 as u32 => self.asked += 1,
                t if t == METransformHaveOutput.0 as u32 => out.extend(self.output()?),
                t if t == MEError.0 as u32 => {
                    unsafe { event.GetStatus() }?.ok().context("the driver reported an error")?;
                    bail!("the driver reported an error");
                }
                _ => {}
            }
        }
    }

    /// The bitrate it is set to now.
    pub fn bitrate(&self) -> u32 {
        self.settings.bitrate
    }

    /// Where the parameter sets (SPS and PPS) are: in what the trial gave, or on the output type
    /// when the encoder keeps them out of the stream.
    pub fn sequence_header(&mut self) -> Vec<u8> {
        let mut header = self.stored_header().unwrap_or_default();
        header.append(&mut self.trial);
        header
    }

    fn stored_header(&self) -> Option<Vec<u8>> {
        unsafe {
            let kind = self.transform.GetOutputCurrentType(0).ok()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            kind.GetAllocatedBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut data, &mut length).ok()?;
            let header = std::slice::from_raw_parts(data, length as usize).to_vec();
            CoTaskMemFree(Some(data as *const _));
            Some(header)
        }
    }

    fn input_sample(&mut self, nv12: &[u8], time: i64) -> anyhow::Result<IMFSample> {
        let expected = crate::stream::capture::nv12_len(self.settings.width, self.settings.height);
        if nv12.len() != expected {
            bail!("frame is {} bytes, the encoder wants {expected}", nv12.len());
        }
        unsafe {
            let buffer = MFCreateMemoryBuffer(nv12.len() as u32)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), data, nv12.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(nv12.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            // Media Foundation counts time in 100-nanosecond units.
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(10_000_000 / i64::from(self.settings.fps))?;
            self.last_time = time;
            Ok(sample)
        }
    }

    /// One access unit, or `None` when the encoder needs more input first.
    fn output(&mut self) -> anyhow::Result<Option<Encoded>> {
        let own_sample = if self.provides_samples {
            None
        } else {
            unsafe {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
                Some(sample)
            }
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(own_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let result = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };
        let [buffer] = buffers;
        let sample = ManuallyDrop::into_inner(buffer.pSample);
        drop(ManuallyDrop::into_inner(buffer.pEvents));
        match result {
            Ok(()) => {}
            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // The encoder picked its own output details; accept them and go on.
                unsafe {
                    let kind = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &kind, 0)?;
                }
                return Ok(None);
            }
            Err(error) => return Err(error).context("ProcessOutput"),
        }
        let Some(sample) = sample else { return Ok(None) };
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
            buffer.Unlock()?;
            let time = sample.GetSampleTime().unwrap_or(self.last_time);
            Ok(Some(Encoded { data: bytes, time }))
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Some(events) = &self.events
                && let Ok(shutdown) = events.cast::<IMFShutdown>()
            {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::stream::encoder::*;

    /// Needs hardware encoders, so not in CI: the way tried when a driver wants a Direct3D device.
    #[test]
    #[ignore]
    fn hardware_encoders_with_a_direct3d_device() {
        start_media_foundation().unwrap();
        let settings = Settings { width: 1280, height: 720, fps: 30, bitrate: 2_500_000 };
        for activate in enumerate(true) {
            let name = string(&activate, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_default();
            for device in [false, true] {
                let origin = Origin::Hardware { activate: activate.clone(), device };
                let tried = Encoder::open(&origin, name.clone(), &settings).and_then(Encoder::tried);
                println!("{name}, device {device}: {:?}", tried.map(|_| "works").map_err(|e| format!("{e:#}")));
            }
        }
    }
}
