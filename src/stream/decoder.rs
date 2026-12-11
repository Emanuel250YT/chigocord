//! H.264 decoding for the streams people watch, through Windows' own Media Foundation decoder.
//! Access units go in as Annex B; NV12 pictures at their display size come out.

use std::mem::ManuallyDrop;

use anyhow::{Context, bail};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};

/// A decoded picture, NV12 with no padding: `width × height` luma, then interleaved chroma.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub nv12: Vec<u8>,
}

/// The picture's layout in the decoder's output buffers.
#[derive(Clone, Copy, Debug, Default)]
struct Layout {
    /// Bytes per row of both planes.
    stride: usize,
    /// Rows of the luma plane in the buffer (coded height, often rounded up to 16).
    rows: usize,
    /// The visible picture.
    width: u32,
    height: u32,
}

pub struct Decoder {
    transform: IMFTransform,
    layout: Layout,
    output_size: u32,
    provides_samples: bool,
}

// The transform is only ever used from the thread that owns the decoder at the time.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> anyhow::Result<Self> {
        crate::stream::encoder::start_media_foundation()?;
        unsafe {
            let transform: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).context("the H.264 decoder")?;
            // Pictures out as soon as they are decoded, not held back for reordering.
            if let Ok(attributes) = transform.GetAttributes() {
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(0, &input, 0).context("H.264 input")?;
            let mut decoder = Self { transform, layout: Layout::default(), output_size: 0, provides_samples: false };
            decoder.choose_output()?;
            let _ = decoder.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = decoder.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            Ok(decoder)
        }
    }

    /// Picks NV12 out of what the decoder offers and learns the picture's layout. Called again
    /// whenever the stream changes size.
    fn choose_output(&mut self) -> anyhow::Result<()> {
        unsafe {
            let mut index = 0;
            loop {
                let kind = self.transform.GetOutputAvailableType(0, index).context("no NV12 output")?;
                if kind.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    self.transform.SetOutputType(0, &kind, 0)?;
                    self.layout = layout(&kind);
                    break;
                }
                index += 1;
            }
            let info = self.transform.GetOutputStreamInfo(0)?;
            self.provides_samples = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            self.output_size = info.cbSize.max((self.layout.stride * self.layout.rows * 3 / 2) as u32);
        }
        Ok(())
    }

    /// Decodes one access unit (Annex B) taken at `time` (100-nanosecond units); returns the
    /// pictures that came out (usually one).
    pub fn decode(&mut self, access_unit: &[u8], time: i64) -> anyhow::Result<Vec<Picture>> {
        let sample = unsafe {
            let buffer = MFCreateMemoryBuffer(access_unit.len() as u32)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(access_unit.as_ptr(), data, access_unit.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(access_unit.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample
        };
        let mut out = Vec::new();
        match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
            Ok(()) => {}
            // Full: take what is ready, then it accepts the unit.
            Err(error) if error.code() == MF_E_NOTACCEPTING => {
                self.drain(&mut out)?;
                unsafe { self.transform.ProcessInput(0, &sample, 0) }.context("ProcessInput")?;
            }
            Err(error) => return Err(error).context("ProcessInput"),
        }
        self.drain(&mut out)?;
        Ok(out)
    }

    fn drain(&mut self, out: &mut Vec<Picture>) -> anyhow::Result<()> {
        // A size change asks for the output type again; several in a row means something is wrong.
        let mut changes = 0;
        loop {
            match self.output()? {
                Output::Picture(picture) => out.push(picture),
                Output::NeedInput => return Ok(()),
                Output::Changed if changes < 3 => {
                    changes += 1;
                    self.choose_output()?;
                }
                Output::Changed => bail!("the decoder keeps changing its output"),
            }
        }
    }

    fn output(&mut self) -> anyhow::Result<Output> {
        let own_sample = if self.provides_samples {
            None
        } else {
            unsafe {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
                Some(sample)
            }
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(own_sample), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
        let mut status = 0u32;
        let result = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };
        let [buffer] = buffers;
        let sample = ManuallyDrop::into_inner(buffer.pSample);
        drop(ManuallyDrop::into_inner(buffer.pEvents));
        match result {
            Ok(()) => {}
            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(Output::NeedInput),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => return Ok(Output::Changed),
            Err(error) => return Err(error).context("ProcessOutput"),
        }
        let Some(sample) = sample else { return Ok(Output::NeedInput) };
        let Layout { stride, rows, width, height } = self.layout;
        let (w, h) = (width as usize, height as usize);
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize);
            // The visible part of both planes, without the row padding and the rounded-up rows.
            let fits = stride >= w && rows >= h && bytes.len() >= stride * rows + stride * h.div_ceil(2);
            let picture = fits.then(|| {
                let mut nv12 = Vec::with_capacity(w * h + w * h.div_ceil(2));
                for row in 0..h {
                    nv12.extend_from_slice(&bytes[row * stride..row * stride + w]);
                }
                let chroma = stride * rows;
                for row in 0..h.div_ceil(2) {
                    let at = chroma + row * stride;
                    nv12.extend_from_slice(&bytes[at..at + w]);
                }
                Picture { width, height, nv12 }
            });
            buffer.Unlock()?;
            match picture {
                Some(picture) => Ok(Output::Picture(picture)),
                None => bail!("a decoded picture of {length} bytes does not fit {width}x{height} (stride {stride}, rows {rows})"),
            }
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

enum Output {
    Picture(Picture),
    NeedInput,
    /// A new picture size: the output type has to be chosen again.
    Changed,
}

/// Reads the picture's size, stride and visible area from an output type.
unsafe fn layout(kind: &IMFMediaType) -> Layout {
    unsafe {
        let size = kind.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
        let (coded_width, coded_height) = ((size >> 32) as u32, size as u32);
        let stride = kind.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| (s as i32).unsigned_abs()).unwrap_or(coded_width).max(coded_width);
        let (mut width, mut height) = (coded_width, coded_height);
        // MFVideoArea: two MFOffsets (4 bytes each), then the visible width and height.
        let mut area = [0u8; 16];
        let mut length = 0u32;
        if kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, Some(&mut length)).is_ok() && length as usize == area.len() {
            let visible_width = i32::from_le_bytes([area[8], area[9], area[10], area[11]]);
            let visible_height = i32::from_le_bytes([area[12], area[13], area[14], area[15]]);
            if visible_width > 0 && visible_height > 0 {
                width = (visible_width as u32).min(coded_width);
                height = (visible_height as u32).min(coded_height);
            }
        }
        Layout { stride: stride as usize, rows: coded_height as usize, width, height }
    }
}
