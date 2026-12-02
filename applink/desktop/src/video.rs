//! H.264 → frames on screen. With VA-API the decoder's frames stay in GPU memory: `vah264dec` →
//! `vapostproc` (to BGRx) → a DMA-BUF the window samples in place (enzui-external-image, no copy).
//! Without it (or if that fails): `avdec_h264` → RGBA in memory → an image upload per frame.

use std::os::fd::{AsRawFd, BorrowedFd};
use std::sync::Arc;

use enzui_external_image::{DmaBuf, ExternalFrame, Lease, Plane};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};

/// A decoded frame
#[derive(Clone)]
pub enum Frame {
    /// In GPU memory (VA-API)
    Gpu(Arc<ExternalFrame>),
    /// RGBA pixels
    Cpu(iced::widget::image::Handle, u32, u32),
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gpu(fr) => write!(f, "Gpu({}x{})", fr.buffer().width, fr.buffer().height),
            Self::Cpu(_, w, h) => write!(f, "Cpu({w}x{h})"),
        }
    }
}

impl Frame {
    pub fn size(&self) -> (u32, u32) {
        match self {
            Self::Gpu(fr) => (fr.buffer().width, fr.buffer().height),
            Self::Cpu(_, w, h) => (*w, *h),
        }
    }
}

pub struct Decoder {
    pipeline: gst::Pipeline,
    src: AppSrc,
    pub gpu: bool,
}

/// VA-API decoding into DMA-BUFs is possible here
pub fn gpu_available() -> bool {
    gst::init().is_ok()
        && std::env::var_os("ENZ_APPLINK_CPU").is_none()
        && gst::ElementFactory::find("vah264dec").is_some()
        && gst::ElementFactory::find("vapostproc").is_some()
}

impl Decoder {
    /// A decoder handing each frame to `on_frame`; `on_error` once if the pipeline fails
    pub fn new(
        gpu: bool,
        on_frame: impl Fn(Frame) + Send + Sync + 'static,
        on_error: impl FnOnce(String) + Send + 'static,
    ) -> Result<Self, String> {
        gst::init().map_err(|e| e.to_string())?;
        let src = "appsrc name=src is-live=true do-timestamp=true format=time \
                   caps=video/x-h264,stream-format=byte-stream,alignment=au ! h264parse";
        let desc = if gpu {
            // one-plane RGB the GPU samples in place: Intel's post-processor only writes these
            // Y-tiled (I915 modifier 0x0100000000000002); linear ones for other drivers
            format!(
                "{src} ! vah264dec ! vapostproc ! video/x-raw(memory:DMABuf),format=DMA_DRM,\
                 drm-format=(string){{XB24:0x0100000000000002,XR24:0x0100000000000002,\
                 AB24:0x0100000000000002,AR24:0x0100000000000002,XB24,XR24,AB24,AR24}} \
                 ! appsink name=sink sync=false max-buffers=2 drop=true"
            )
        } else {
            let dec = if gst::ElementFactory::find("avdec_h264").is_some() { "avdec_h264" } else { "openh264dec" };
            format!(
                "{src} ! {dec} ! videoconvert ! video/x-raw,format=RGBA \
                 ! appsink name=sink sync=false max-buffers=2 drop=true"
            )
        };
        let pipeline = gst::parse::launch(&desc)
            .map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "not a pipeline".to_owned())?;
        let src = pipeline
            .by_name("src")
            .and_then(|e| e.downcast::<AppSrc>().ok())
            .ok_or("no appsrc")?;
        let sink = pipeline
            .by_name("sink")
            .and_then(|e| e.downcast::<AppSink>().ok())
            .ok_or("no appsink")?;
        let on_frame = Arc::new(on_frame);
        sink.set_callbacks(
            AppSinkCallbacks::builder()
                // we read each frame's layout from its VideoMeta (the VA post-processor only hands
                // out DMA-BUFs to a sink that says so)
                .propose_allocation(|_, query| {
                    query.add_allocation_meta::<gstreamer_video::VideoMeta>(None);
                    true
                })
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let frame = if gpu { gpu_frame(sample) } else { cpu_frame(&sample) };
                    if let Some(f) = frame {
                        on_frame(f);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        // the first error ends this decoder (the window falls back to the CPU one)
        let bus = pipeline.bus().ok_or("no bus")?;
        std::thread::Builder::new()
            .name("applink-bus".into())
            .spawn(move || {
                if let Some(msg) = bus.timed_pop_filtered(gst::ClockTime::NONE, &[gst::MessageType::Error]) {
                    if let gst::MessageView::Error(e) = msg.view() {
                        on_error(e.error().to_string());
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        pipeline.set_state(gst::State::Playing).map_err(|e| e.to_string())?;
        Ok(Self { pipeline, src, gpu })
    }

    /// One chunk of the H.264 stream
    pub fn push(&self, data: Vec<u8>) {
        let _ = self.src.push_buffer(gst::Buffer::from_mut_slice(data));
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
        // unblock the bus thread
        if let Some(bus) = self.pipeline.bus() {
            let _ = bus.post(gst::message::Error::new(gst::CoreError::Failed, "closed"));
        }
    }
}

/// The decoder's DMA-BUF as an external frame; the sample (and its buffer) stays held until the
/// window no longer shows it
fn gpu_frame(sample: gst::Sample) -> Option<Frame> {
    let buffer = sample.buffer()?;
    let mem = buffer.peek_memory(0);
    let dm = mem.downcast_memory_ref::<gstreamer_allocators::DmaBufMemory>()?;
    let raw = dm.fd();
    let meta = buffer.meta::<gstreamer_video::VideoMeta>();
    let caps = sample.caps()?;
    let s = caps.structure(0)?;
    // "XB24:0x0100000000000002": the DRM fourcc and the layout (modifier) the decoder chose
    let drm = s.get::<String>("drm-format").ok()?;
    let (code, modifier) = drm.split_once(':').unwrap_or((&drm, "0x0"));
    let code: [u8; 4] = code.as_bytes().try_into().ok()?;
    let format = u32::from_le_bytes(code);
    let modifier = u64::from_str_radix(modifier.trim_start_matches("0x"), 16).ok()?;
    let (w, h) = match &meta {
        Some(m) => (m.width(), m.height()),
        None => (s.get::<i32>("width").ok()? as u32, s.get::<i32>("height").ok()? as u32),
    };
    let (offset, stride) = match &meta {
        Some(m) => (m.offset()[0] as u32, m.stride()[0] as u32),
        None => (0, w * 4),
    };
    // SAFETY: the fd belongs to the buffer, which the sample keeps alive for this call
    let fd = unsafe { BorrowedFd::borrow_raw(raw) }.try_clone_to_owned().ok()?;
    // the same pool buffer comes back: its inode names the allocation
    // SAFETY: a plain fstat into a zeroed struct
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let allocation = if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } == 0 { st.st_ino } else { 0 };
    Some(Frame::Gpu(ExternalFrame::new(
        DmaBuf { width: w, height: h, format, modifier, planes: vec![Plane::new(fd, offset, stride)], allocation },
        Lease::new(move || drop(sample)),
    )))
}

/// RGBA pixels copied out of the frame (rows tightly packed)
fn cpu_frame(sample: &gst::Sample) -> Option<Frame> {
    let buffer = sample.buffer()?;
    let info = gstreamer_video::VideoInfo::from_caps(sample.caps()?).ok()?;
    let frame = gstreamer_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info).ok()?;
    let (w, h) = (info.width(), info.height());
    let stride = info.stride()[0] as usize;
    let data = frame.plane_data(0).ok()?;
    let row = w as usize * 4;
    let mut px = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        px.extend_from_slice(data.get(y * stride..y * stride + row)?);
    }
    Some(Frame::Cpu(iced::widget::image::Handle::from_rgba(w, h, px), w, h))
}
