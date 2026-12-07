//! `tether clock`: a big millisecond clock for the glass-to-glass test.
//!
//! Put the window where it is captured (laptop screen in mirror mode, or drag
//! it onto the iPad's monitor in extend mode), then film the laptop and the
//! iPad together in slow motion. The difference between the two readings in the
//! same video frame is the glass-to-glass latency.
//!
//! Rendered by GStreamer at 120 fps, one new timestamp per frame. (A terminal
//! clock is no good: Konsole only repaints every ~40 ms, so every reading
//! was quantized to ~40 ms.)

use gst::prelude::*;
use gstreamer as gst;

pub fn run() -> Result<(), String> {
    gst::init().map_err(|e| e.to_string())?;
    // timeoverlay prints each buffer's running time (h:mm:ss.mmm). sync=true
    // shows every frame at its scheduled time, so the text is "now".
    let desc = "videotestsrc is-live=true pattern=black ! \
        video/x-raw,width=720,height=180,framerate=120/1 ! \
        timeoverlay font-desc=\"Monospace Bold 54\" halignment=center valignment=center shaded-background=false ! \
        autovideosink sync=true";
    let p = gst::parse::launch(desc).map_err(|e| e.to_string())?;
    p.set_state(gst::State::Playing).map_err(|e| e.to_string())?;
    let bus = p.bus().unwrap();
    // Run until the window is closed or an error occurs.
    let msg = bus.timed_pop_filtered(gst::ClockTime::NONE, &[gst::MessageType::Error, gst::MessageType::Eos]);
    let _ = p.set_state(gst::State::Null);
    match msg.as_ref().map(|m| m.view()) {
        Some(gst::MessageView::Error(e)) if !e.error().to_string().contains("closed") => Err(e.error().to_string()),
        _ => Ok(()),
    }
}
