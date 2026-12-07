//! Capture + encode: PipeWire (from KWin) -> VAAPI H.264 -> appsink.
//!
//! Low-latency choices, all deliberate:
//! - No `queue` elements anywhere. Every element runs in PipeWire's streaming
//!   thread. If the encoder is busy, KWin simply has no free buffer and skips
//!   that frame: backpressure without any queue to fill up.
//! - DMA-BUF caps: KWin renders on the AMD iGPU, and vapostproc/vah264enc run
//!   on the same GPU, so frames never touch the CPU (zero-copy).
//! - `max-framerate` is passed to KWin through PipeWire format negotiation;
//!   KWin then never produces more than that (the laptop panel is 144 Hz).
//! - KWin only produces a frame when something changed (damage), so a static
//!   screen costs nothing. `keepalive-time` re-sends the last frame once in a
//!   while so a dropped frame or a keyframe request heals even on a static screen.
//! - Encoder: no B-frames, 1 reference frame, CBR with a one-frame CPB (VBV)
//!   so every frame is about the same size and nothing waits in a buffer.
//!   Long GOP plus on-demand IDR (the encoder has no intra-refresh).
//! - h264parse `config-interval=-1`: SPS/PPS in front of every IDR, so a
//!   client can join mid-stream.
//! - appsink `sync=false`: hand frames out the instant they're encoded.
//! - Capture time = when the buffer leaves pipewiresrc. (KWin 6.8.4's own
//!   PipeWire timestamps are relative to stream start, not CLOCK_MONOTONIC,
//!   so the compositor's share can't be read from them; measured 2026-12-07.)

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use crate::slot::{Frame, Offer};
use tether_proto::now_us;

/// Idle re-send interval. Only costs one tiny P-frame per interval when idle.
const KEEPALIVE_MS: u32 = 1000;
/// Don't flood the encoder with IDR requests (each IDR is ~10x a P-frame).
const MIN_KEYFRAME_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    Va,
    X264,
}

#[derive(Debug, Clone)]
pub struct Opts {
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub encoder: Encoder,
    pub dmabuf: bool,
    /// Capped VBR instead of CBR: same worst-case frame size (CPB = 1 frame),
    /// but mostly-static content uses far fewer bits -> less time on the wire.
    pub vbr: bool,
}

/// Called from the streaming thread for every encoded access unit, with the
/// stream's pixel size. Must not block.
pub type OnFrame = Box<dyn Fn(Frame, (u16, u16)) -> Offer + Send + Sync>;

pub struct Pipeline {
    pipeline: gst::Pipeline,
    keyframes: KeyframeRequester,
    bus_stop: Arc<AtomicBool>,
    bus_thread: Option<JoinHandle<()>>,
}

/// Cheap clonable handle to ask the encoder for an IDR.
#[derive(Clone)]
pub struct KeyframeRequester {
    sink: gst_app::AppSink,
    last: Arc<Mutex<Option<Instant>>>,
}

impl KeyframeRequester {
    pub fn request(&self) {
        let mut last = self.last.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < MIN_KEYFRAME_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
        // Upstream event: travels from the appsink back to the encoder.
        let ev = gst_video::UpstreamForceKeyUnitEvent::builder().all_headers(true).build();
        self.sink.send_event(ev);
    }
}

/// Fail early with a useful message instead of a cryptic parse error.
pub fn check_encoder(enc: Encoder) -> Result<(), String> {
    let need: &[&str] = match enc {
        Encoder::Va => &["pipewiresrc", "vapostproc", "vah264enc", "h264parse"],
        Encoder::X264 => &["pipewiresrc", "videoconvert", "x264enc", "h264parse"],
    };
    for name in need {
        if gst::ElementFactory::find(name).is_none() {
            return Err(match *name {
                "vah264enc" => "GStreamer element vah264enc not found: VAAPI H.264 encoding is unavailable.\n  \
                    Fedora's stock mesa has H.264 disabled. Fix:\n    \
                    sudo dnf install mesa-va-drivers-freeworld   (RPM Fusion, free)\n    \
                    rm -f ~/.cache/gstreamer-1.0/registry.*.bin\n  \
                    Or run with --encoder x264 (CPU, much heavier)."
                    .to_string(),
                "pipewiresrc" => "GStreamer element pipewiresrc not found: sudo dnf install pipewire-gstreamer".into(),
                other => format!("GStreamer element {other} not found (gstreamer1-plugins-good/bad/ugly installed?)"),
            });
        }
    }
    Ok(())
}

pub fn describe(serial: u64, o: &Opts) -> String {
    let src = format!(
        "pipewiresrc name=src target-object={serial} always-copy=false do-timestamp=true keepalive-time={KEEPALIVE_MS}"
    );
    let fr = format!("max-framerate={}/1", o.fps);
    let br = o.bitrate_kbps;
    let gop = o.fps * 10; // safety IDR every 10 s; normally IDRs are on demand
    let enc = match o.encoder {
        Encoder::Va => {
            let mem = if o.dmabuf { "(memory:DMABuf)" } else { "" };
            format!(
                "video/x-raw{mem},{fr} ! vapostproc ! video/x-raw(memory:VAMemory),format=NV12 ! \
                 vah264enc name=enc b-frames=0 ref-frames=1 {rc} bitrate={br} \
                 cpb-size={cpb} key-int-max={gop} target-usage=7 ! video/x-h264,profile=main",
                cpb = (br / o.fps).max(1), // Kbit: one frame's worth
                // VBR: `bitrate` is the cap, target-percentage the average goal.
                rc = if o.vbr { "rate-control=vbr target-percentage=50" } else { "rate-control=cbr" },
            )
        }
        Encoder::X264 => format!(
            "video/x-raw,{fr} ! videoconvert ! video/x-raw,format=I420 ! \
             x264enc name=enc tune=zerolatency speed-preset=ultrafast bitrate={br} \
             vbv-buf-capacity={vbv} key-int-max={gop} bframes=0 ! video/x-h264,profile=constrained-baseline",
            vbv = (1000 / o.fps).max(1), // ms: one frame
        ),
    };
    format!(
        "{src} ! {enc} ! h264parse config-interval=-1 ! \
         video/x-h264,stream-format=byte-stream,alignment=au ! \
         appsink name=sink sync=false max-buffers=1 drop=false enable-last-sample=false"
    )
}

impl Pipeline {
    pub fn start(serial: u64, o: &Opts, on_frame: OnFrame, on_end: mpsc::Sender<String>) -> Result<Pipeline, String> {
        let desc = describe(serial, o);
        let pipeline = gst::parse::launch(&desc)
            .map_err(|e| format!("pipeline: {e}\n  {desc}"))?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "not a pipeline".to_string())?;
        let sink = pipeline
            .by_name("sink")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        let src = pipeline.by_name("src").unwrap();
        let keyframes = KeyframeRequester { sink: sink.clone(), last: Arc::new(Mutex::new(None)) };

        // Capture timestamp: when each buffer leaves pipewiresrc, keyed by PTS
        // (the encoder keeps PTS; there are no B-frames so no reordering).
        let ring = Arc::new(Mutex::new(PtsRing::default()));
        let ring2 = ring.clone();
        src.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(pts) = info.buffer().and_then(|b| b.pts()) {
                ring2.lock().unwrap().put(pts.nseconds(), now_us());
            }
            gst::PadProbeReturn::Ok
        });

        // Second probe at the encoder input splits "encode" into convert + encode.
        let conv_ring = Arc::new(Mutex::new(PtsRing::default()));
        let conv2 = conv_ring.clone();
        pipeline.by_name("enc").unwrap().static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(pts) = info.buffer().and_then(|b| b.pts()) {
                conv2.lock().unwrap().put(pts.nseconds(), now_us());
            }
            gst::PadProbeReturn::Ok
        });

        let seq = AtomicU32::new(0);
        let kf = keyframes.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let encoded_us = now_us();
                    let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let dims = sample
                        .caps()
                        .and_then(|c| c.structure(0))
                        .map(|s| {
                            (s.get::<i32>("width").unwrap_or(0) as u16, s.get::<i32>("height").unwrap_or(0) as u16)
                        })
                        .unwrap_or((0, 0));
                    let out_pts = buf.pts().map(|p| p.nseconds());
                    let capture_us = out_pts
                        .and_then(|p| ring.lock().unwrap().take(p))
                        .unwrap_or(encoded_us);
                    let converted_us = out_pts
                        .and_then(|p| conv_ring.lock().unwrap().take(p))
                        .unwrap_or(capture_us);
                    let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                    let frame = Frame {
                        seq: seq.fetch_add(1, Ordering::Relaxed),
                        keyframe: !buf.flags().contains(gst::BufferFlags::DELTA_UNIT),
                        capture_us,
                        converted_us,
                        encoded_us,
                        data: map.as_slice().to_vec(),
                    };
                    match on_frame(frame, dims) {
                        Offer::Queued => {}
                        Offer::DroppedNeedKeyframe | Offer::WaitingForKeyframe => kf.request(),
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        // Bus watcher: any error ends the session visibly.
        let bus = pipeline.bus().unwrap();
        let bus_stop = Arc::new(AtomicBool::new(false));
        let stop2 = bus_stop.clone();
        let bus_thread = std::thread::Builder::new()
            .name("gst-bus".into())
            .spawn(move || {
                use gst::MessageView;
                while !stop2.load(Ordering::SeqCst) {
                    let Some(msg) = bus.timed_pop_filtered(
                        gst::ClockTime::from_mseconds(200),
                        &[gst::MessageType::Error, gst::MessageType::Eos, gst::MessageType::Warning],
                    ) else {
                        continue;
                    };
                    let who = msg.src().map(|s| s.name().to_string()).unwrap_or_default();
                    match msg.view() {
                        MessageView::Error(e) => {
                            let _ = on_end.send(format!(
                                "pipeline error in {who}: {} ({})",
                                e.error(),
                                e.debug().map(|d| d.to_string()).unwrap_or_default()
                            ));
                            break;
                        }
                        MessageView::Eos(_) => {
                            let _ = on_end.send("capture stream ended (EOS)".into());
                            break;
                        }
                        MessageView::Warning(w) => eprintln!("[host] gstreamer warning in {who}: {}", w.error()),
                        _ => {}
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        let p = Pipeline { pipeline, keyframes, bus_stop, bus_thread: Some(bus_thread) };
        p.pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| "pipeline failed to start (see error above; try --no-dmabuf)".to_string())?;
        Ok(p)
    }

    pub fn keyframes(&self) -> KeyframeRequester {
        self.keyframes.clone()
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
        self.bus_stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.bus_thread.take() {
            let _ = t.join();
        }
    }
}

/// vah264enc calls gst_video_encoder_set_min_pts(1000 h) (gstvah264enc.c:3328).
/// GstVideoEncoder then rebases every timestamp:
///   output PTS = input PTS + (1000 h - first input PTS)
/// (measured: first output PTS is exactly 1000 h). We invert that to match.
const ENCODER_MIN_PTS_NS: u64 = 1000 * 3600 * 1_000_000_000;

/// Tiny fixed ring mapping PTS -> capture time. A handful of entries is
/// plenty: at most ~2 frames are in flight inside the encoder.
#[derive(Default)]
struct PtsRing {
    entries: [(u64, u64); 16],
    next: usize,
    first_in: Option<u64>,
}

impl PtsRing {
    fn put(&mut self, pts: u64, t: u64) {
        self.first_in.get_or_insert(pts);
        self.entries[self.next] = (pts, t);
        self.next = (self.next + 1) % self.entries.len();
    }
    fn take(&mut self, pts: u64) -> Option<u64> {
        // Input PTS this output corresponds to, if the encoder rebased it.
        let shifted = match (pts.checked_sub(ENCODER_MIN_PTS_NS), self.first_in) {
            (Some(d), Some(first)) => Some(d + first),
            _ => None,
        };
        self.entries.iter_mut().find(|e| e.1 != 0 && (e.0 == pts || Some(e.0) == shifted)).map(|e| {
            let t = e.1;
            e.1 = 0;
            t
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pts_ring_matches_and_forgets() {
        let mut r = PtsRing::default();
        r.put(100, 1);
        r.put(200, 2);
        assert_eq!(r.take(200), Some(2));
        assert_eq!(r.take(200), None, "each entry used once");
        assert_eq!(r.take(999), None);
        for i in 0..20 {
            r.put(1000 + i, 5);
        }
        assert_eq!(r.take(100), None, "overwritten");
        assert_eq!(r.take(1019), Some(5));
        // Encoder rebase: first input (100) maps to exactly 1000 h.
        r.put(777, 9);
        assert_eq!(r.take(ENCODER_MIN_PTS_NS + 677), Some(9), "encoder min-pts rebase");
    }

    #[test]
    fn pipeline_description_has_low_latency_settings() {
        let d = describe(42, &Opts { fps: 60, bitrate_kbps: 20000, encoder: Encoder::Va, dmabuf: true, vbr: false });
        for needle in [
            "target-object=42", "memory:DMABuf", "max-framerate=60/1", "b-frames=0", "ref-frames=1",
            "rate-control=cbr", "cpb-size=333", "config-interval=-1", "sync=false",
        ] {
            assert!(d.contains(needle), "missing {needle} in {d}");
        }
        assert!(!d.contains("queue"), "no queues allowed");
    }
}
