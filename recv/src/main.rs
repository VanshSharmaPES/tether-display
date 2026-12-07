//! tether-recv: Linux stand-in for the iPad app.
//!
//! Listens on TCP exactly like the iPad app will, speaks the same protocol,
//! decodes with low-latency settings and measures every stage:
//!
//!   encode   = host encoded   - host capture        (host clock)
//!   queue    = host send      - host encoded        (host clock; waiting for the socket)
//!   transfer = client receive - host send           (clock-synced)
//!   decode   = decoder output - client receive
//!   display  = frame reaches the video sink - decoder output (sink render time not included)
//!   total    = frame reaches the video sink - host capture
//!
//! Usage:
//!   tether-recv [--listen ADDR] [--headless] [--decoder sw|va] [--seconds N] [--window WxH] [--sink ELEMENT]
//!   tether-recv --stdout | ffplay -fflags nobuffer -flags low_delay -framedrop \
//!                                 -probesize 32 -analyzeduration 0 -f h264 -

use std::collections::VecDeque;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app as gst_app;
use tether_proto::{now_us, read_msg, ClockSync, Msg, Stats, DEFAULT_PORT, FLAG_KEYFRAME};

struct Opts {
    listen: String,
    headless: bool,
    stdout: bool,
    va: bool,
    seconds: Option<u64>,
    window: Option<(u32, u32)>,
    sink: String,
    /// Test input mapping: hover the pen (no click) at this normalized point.
    fake_pen: Option<(f64, f64)>,
    /// Test input mapping: one finger tap (or pen tap with --fake-tap-pen) at this point.
    fake_tap: Option<(f64, f64, bool)>,
}

#[derive(Clone, Copy)]
struct Info {
    capture: u64,
    encoded: u64,
    send: u64,
    recv: u64,
    decoded: u64,
}

/// Per-frame stage times in microseconds.
#[derive(Clone, Copy, Default)]
struct Sample {
    encode: u64,
    queue: u64,
    transfer: u64,
    decode: u64,
    display: u64,
    total: u64,
}

#[derive(Default)]
struct Agg {
    window: Vec<Sample>,
    all: Vec<Sample>,
    dropped: u32,
}

struct Ctx {
    clock: Mutex<ClockSync>,
    pending: Mutex<VecDeque<(u64, Info)>>, // keyed by PTS (ns) = receive time
    agg: Mutex<Agg>,
}

impl Ctx {
    fn finish(&self, pts: u64, display: u64) {
        let info = {
            let mut p = self.pending.lock().unwrap();
            let Some(i) = p.iter().position(|e| e.0 == pts) else { return };
            p.remove(i).unwrap().1
        };
        let Some(off) = self.clock.lock().unwrap().offset_us() else { return };
        let to_client = |h: u64| (h as i64 - off) as u64;
        let s = Sample {
            encode: info.encoded.saturating_sub(info.capture),
            queue: info.send.saturating_sub(info.encoded),
            transfer: info.recv.saturating_sub(to_client(info.send)),
            decode: info.decoded.saturating_sub(info.recv),
            display: display.saturating_sub(info.decoded.max(info.recv)),
            total: display.saturating_sub(to_client(info.capture)),
        };
        let mut a = self.agg.lock().unwrap();
        a.window.push(s);
        a.all.push(s);
    }
}

fn main() {
    let opts = match parse() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };
    if !opts.stdout {
        gst::init().expect("GStreamer init");
    }
    let listener = TcpListener::bind(&opts.listen).unwrap_or_else(|e| {
        eprintln!("error: cannot listen on {}: {e}", opts.listen);
        std::process::exit(1);
    });
    eprintln!("[recv] waiting for laptop on {}", opts.listen);
    loop {
        let (sock, peer) = match listener.accept() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[recv] accept: {e}");
                continue;
            }
        };
        eprintln!("[recv] connected: {peer}");
        let reason = session(sock, &opts);
        eprintln!("[recv] disconnected: {reason}");
        if opts.seconds.is_some() {
            return;
        }
    }
}

fn session(sock: TcpStream, opts: &Opts) -> String {
    let _ = sock.set_nodelay(true);
    let ctx = Arc::new(Ctx { clock: Mutex::default(), pending: Mutex::default(), agg: Mutex::default() });
    let writer = Arc::new(Mutex::new(sock.try_clone().unwrap()));
    let stop = Arc::new(AtomicBool::new(false));

    // Clock sync pings: fast at first to converge, then 5 per second.
    // Stats: once per second, printed locally and sent to the host's log.
    if let Some((fx, fy)) = opts.fake_pen {
        let (w, s) = (writer.clone(), stop.clone());
        std::thread::spawn(move || {
            let pen = |in_range| tether_proto::Pen {
                touching: false,
                in_range,
                x: (fx * 65535.0) as u16,
                y: (fy * 65535.0) as u16,
                ..Default::default()
            };
            std::thread::sleep(Duration::from_millis(1500)); // let KWin map the device first
            eprintln!("[recv] fake pen hovering at {fx},{fy}");
            for _ in 0..40 {
                if s.load(Ordering::SeqCst) {
                    return;
                }
                let _ = w.lock().unwrap().write_all(&Msg::Pen(pen(true)).encode());
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = w.lock().unwrap().write_all(&Msg::Pen(pen(false)).encode());
        });
    }

    if let Some((fx, fy, pen)) = opts.fake_tap {
        let w = writer.clone();
        std::thread::spawn(move || {
            let (x, y) = ((fx * 65535.0) as u16, (fy * 65535.0) as u16);
            let delay = std::env::var("TETHER_FAKE_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
            std::thread::sleep(Duration::from_millis(delay)); // let KWin map the device first
            eprintln!("[recv] fake {} tap at {fx},{fy}", if pen { "pen" } else { "finger" });
            let send = |m: Msg| {
                let _ = w.lock().unwrap().write_all(&m.encode());
            };
            if pen {
                let p = |touching, in_range| tether_proto::Pen { touching, in_range, x, y, pressure: 30000, ..Default::default() };
                send(Msg::Pen(p(false, true)));
                std::thread::sleep(Duration::from_millis(30));
                send(Msg::Pen(p(true, true)));
                std::thread::sleep(Duration::from_millis(60));
                send(Msg::Pen(p(false, true)));
                send(Msg::Pen(p(false, false)));
            } else {
                send(Msg::Touch(vec![tether_proto::TouchPoint { slot: 0, down: true, x, y }]));
                std::thread::sleep(Duration::from_millis(60));
                send(Msg::Touch(vec![tether_proto::TouchPoint { slot: 0, down: false, x, y }]));
            }
        });
    }

    let (w, s, c) = (writer.clone(), stop.clone(), ctx.clone());
    let ticker = std::thread::spawn(move || {
        let mut n = 0u32;
        let mut last_stats = Instant::now();
        while !s.load(Ordering::SeqCst) {
            let ping = Msg::Ping { client_us: now_us() }.encode();
            if w.lock().unwrap().write_all(&ping).is_err() {
                return;
            }
            n += 1;
            std::thread::sleep(Duration::from_millis(if n < 20 { 10 } else { 200 }));
            if last_stats.elapsed() >= Duration::from_secs(1) {
                let secs = last_stats.elapsed().as_secs_f64();
                last_stats = Instant::now();
                let (window, dropped) = {
                    let mut a = c.agg.lock().unwrap();
                    (std::mem::take(&mut a.window), a.dropped)
                };
                let st = summarize(&window, secs, dropped);
                let rtt = c.clock.lock().unwrap().best_rtt_us().unwrap_or(0);
                eprintln!("{}", format_stats("[recv]", &st, rtt));
                let _ = w.lock().unwrap().write_all(&Msg::Stats(st).encode());
            }
        }
    });

    let started = Instant::now();
    // Build the decoder now, not on Config: loading it takes ~100+ ms and
    // frames arriving meanwhile would sit in the socket and skew the numbers.
    let decoder = if opts.stdout {
        None
    } else {
        match Decoder::new(opts, ctx.clone()) {
            Ok(d) => Some(d),
            Err(e) => return format!("decoder: {e}"),
        }
    };
    let mut got_keyframe = false;
    let mut rsock = sock;
    let mut stdout = std::io::stdout().lock();
    let reason = loop {
        if let Some(limit) = opts.seconds {
            if started.elapsed() >= Duration::from_secs(limit) {
                break format!("--seconds {limit} reached");
            }
        }
        let msg = match read_msg(&mut rsock) {
            Ok(m) => m,
            Err(e) => break format!("read: {e}"),
        };
        match msg {
            Msg::Config { version, width, height, fps } => {
                eprintln!("[recv] config: protocol v{version}, {width}x{height} @ {fps}");
            }
            Msg::Video { flags, capture_us, encoded_us, send_us, data, .. } => {
                let recv = now_us();
                let key = flags & FLAG_KEYFRAME != 0;
                if !got_keyframe && !key {
                    // Joined mid-GOP: can't decode until an IDR arrives.
                    ctx.agg.lock().unwrap().dropped += 1;
                    let _ = writer.lock().unwrap().write_all(&Msg::KeyframeRequest.encode());
                    continue;
                }
                got_keyframe = true;
                let info = Info { capture: capture_us, encoded: encoded_us, send: send_us, recv, decoded: 0 };
                if opts.stdout {
                    if stdout.write_all(&data).and_then(|_| stdout.flush()).is_err() {
                        break "stdout closed".into();
                    }
                    let pts = recv * 1000;
                    ctx.pending.lock().unwrap().push_back((pts, info));
                    ctx.finish(pts, recv);
                } else if let Some(d) = &decoder {
                    d.push(info, data);
                }
            }
            Msg::Pong { client_us, host_us } => ctx.clock.lock().unwrap().add(client_us, host_us, now_us()),
            other => eprintln!("[recv] unexpected message: {other:?}"),
        }
    };
    stop.store(true, Ordering::SeqCst);
    let _ = rsock.shutdown(std::net::Shutdown::Both);
    let _ = ticker.join();
    drop(decoder);

    let all = std::mem::take(&mut ctx.agg.lock().unwrap().all);
    if !all.is_empty() {
        print_summary(&all, started.elapsed().as_secs_f64());
    }
    reason
}

struct Decoder {
    pipeline: gst::Pipeline,
    src: gst_app::AppSrc,
    ctx: Arc<Ctx>,
}

impl Decoder {
    fn new(opts: &Opts, ctx: Arc<Ctx>) -> Result<Decoder, String> {
        // max-threads=1: FFmpeg frame threading adds (threads-1) frames of delay.
        let dec = if opts.va { "vah264dec name=dec" } else { "avdec_h264 name=dec max-threads=1" };
        let sink = if opts.headless {
            "fakesink name=sink sync=false".to_string()
        } else {
            format!("{} name=sink sync=false", opts.sink)
        };
        // Optional downscale so the preview window fits next to other windows
        // (used by the screenshot-based glass-to-glass check).
        let scale = match opts.window {
            Some((w, h)) => format!("videoscale ! video/x-raw,width={w},height={h} ! "),
            None => String::new(),
        };
        let desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=false \
             caps=video/x-h264,stream-format=byte-stream,alignment=au ! \
             h264parse ! {dec} ! videoconvert ! {scale}{sink}"
        );
        let pipeline = gst::parse::launch(&desc)
            .map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>()
            .unwrap();
        let src = pipeline.by_name("src").unwrap().downcast::<gst_app::AppSrc>().unwrap();

        let c = ctx.clone();
        pipeline.by_name("dec").unwrap().static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, i| {
            if let Some(pts) = i.buffer().and_then(|b| b.pts()) {
                let now = now_us();
                if let Some(e) = c.pending.lock().unwrap().iter_mut().find(|e| e.0 == pts.nseconds()) {
                    e.1.decoded = now;
                }
            }
            gst::PadProbeReturn::Ok
        });
        let c = ctx.clone();
        pipeline.by_name("sink").unwrap().static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, i| {
            if let Some(pts) = i.buffer().and_then(|b| b.pts()) {
                c.finish(pts.nseconds(), now_us());
            }
            gst::PadProbeReturn::Ok
        });
        pipeline.set_state(gst::State::Playing).map_err(|e| e.to_string())?;
        Ok(Decoder { pipeline, src, ctx })
    }

    fn push(&self, info: Info, data: Vec<u8>) {
        let pts = info.recv * 1000; // unique per frame; doubles as the lookup key
        {
            let mut p = self.ctx.pending.lock().unwrap();
            p.push_back((pts, info));
            while p.len() > 32 {
                p.pop_front(); // never finished (decoder dropped it)
            }
        }
        let mut buf = gst::Buffer::from_mut_slice(data);
        buf.get_mut().unwrap().set_pts(gst::ClockTime::from_nseconds(pts));
        let _ = self.src.push_buffer(buf);
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn summarize(w: &[Sample], secs: f64, dropped: u32) -> Stats {
    let n = w.len().max(1) as u64;
    let avg = |f: fn(&Sample) -> u64| (w.iter().map(f).sum::<u64>() / n) as u32;
    Stats {
        fps_x10: (w.len() as f64 / secs * 10.0).round() as u16,
        encode_us: avg(|s| s.encode),
        queue_us: avg(|s| s.queue),
        transfer_us: avg(|s| s.transfer),
        decode_us: avg(|s| s.decode),
        display_us: avg(|s| s.display),
        total_us: avg(|s| s.total),
        total_max_us: w.iter().map(|s| s.total).max().unwrap_or(0) as u32,
        dropped,
    }
}

fn format_stats(tag: &str, s: &Stats, rtt: u64) -> String {
    let ms = |us: u32| us as f64 / 1000.0;
    format!(
        "{tag} {:5.1} fps | enc {:5.2} q {:4.2} xfer {:4.2} dec {:5.2} disp {:4.2} | total {:5.2} max {:5.2} ms | rtt {:.2} ms dropped {}",
        s.fps_x10 as f64 / 10.0,
        ms(s.encode_us), ms(s.queue_us), ms(s.transfer_us), ms(s.decode_us), ms(s.display_us),
        ms(s.total_us), ms(s.total_max_us), rtt as f64 / 1000.0, s.dropped
    )
}

fn print_summary(all: &[Sample], secs: f64) {
    let pct = |f: fn(&Sample) -> u64, p: f64| {
        let mut v: Vec<u64> = all.iter().map(f).collect();
        v.sort_unstable();
        v[((v.len() - 1) as f64 * p) as usize] as f64 / 1000.0
    };
    eprintln!("[recv] ===== summary: {} frames in {:.1} s ({:.1} fps avg) =====", all.len(), secs, all.len() as f64 / secs);
    eprintln!("[recv] stage       p50     p95     max   (ms)");
    let rows: [(&str, fn(&Sample) -> u64); 6] = [
        ("encode", |s| s.encode),
        ("queue", |s| s.queue),
        ("transfer", |s| s.transfer),
        ("decode", |s| s.decode),
        ("display", |s| s.display),
        ("total", |s| s.total),
    ];
    for (name, f) in rows {
        eprintln!("[recv] {name:<9} {:7.2} {:7.2} {:7.2}", pct(f, 0.5), pct(f, 0.95), pct(f, 1.0));
    }
}

fn parse() -> Result<Opts, String> {
    let mut o = Opts {
        listen: format!("127.0.0.1:{DEFAULT_PORT}"),
        headless: false,
        stdout: false,
        va: false,
        seconds: None,
        window: None,
        sink: "waylandsink".into(), // ~27 ms less display lag than autovideosink (measured)
        fake_pen: None,
        fake_tap: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--listen" => o.listen = it.next().ok_or("--listen needs ADDR")?,
            "--headless" => o.headless = true,
            "--stdout" => o.stdout = true,
            "--decoder" => {
                o.va = match it.next().as_deref() {
                    Some("va") => true,
                    Some("sw") => false,
                    _ => return Err("--decoder sw|va".into()),
                }
            }
            "--sink" => o.sink = it.next().ok_or("--sink needs an element name")?,
            "--fake-tap" | "--fake-tap-pen" => {
                let pen = a == "--fake-tap-pen";
                let v = it.next().ok_or("--fake-tap needs X,Y (0..1)")?;
                let (x, y) = v.split_once(',').ok_or("--fake-tap X,Y")?;
                o.fake_tap = Some((x.parse().map_err(|_| "bad x")?, y.parse().map_err(|_| "bad y")?, pen));
            }
            "--fake-pen" => {
                let v = it.next().ok_or("--fake-pen needs X,Y (0..1)")?;
                let (x, y) = v.split_once(',').ok_or("--fake-pen X,Y")?;
                o.fake_pen = Some((x.parse().map_err(|_| "bad x")?, y.parse().map_err(|_| "bad y")?));
            }
            "--window" => {
                let v = it.next().ok_or("--window needs WxH")?;
                let (w, h) = v.split_once('x').ok_or("--window WxH")?;
                o.window = Some((w.parse().map_err(|_| "bad width")?, h.parse().map_err(|_| "bad height")?));
            }
            "--seconds" => {
                o.seconds = Some(it.next().and_then(|v| v.parse().ok()).ok_or("--seconds needs a number")?)
            }
            o => return Err(format!("unknown option {o}")),
        }
    }
    Ok(o)
}
