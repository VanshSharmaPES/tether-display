//! One connected client = one session: screencast + pipeline + socket.
//! Everything is torn down when the session ends, so the virtual monitor only
//! exists while a client is actually watching it.

use std::collections::VecDeque;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

use tether_proto::{now_us, read_msg, Msg, Stats, FLAG_KEYFRAME, PROTOCOL_VERSION};

use crate::conn::Conn;
use crate::pipeline::{self, Pipeline};
use crate::screencast::{Screencast, Target};
use crate::slot::{Offer, Slot};

/// Kernel send buffer. Small on purpose: anything sitting here is latency.
/// 128 KiB is ~5 ms of USB 2.0 bandwidth and still holds one big IDR chunk.
const SNDBUF_BYTES: libc::c_int = 128 * 1024;
/// No data from the client for this long = it's gone (it pings 5x per second).
const LINK_TIMEOUT: Duration = Duration::from_secs(3);

pub struct Opts {
    pub target: Target,
    pub pipeline: pipeline::Opts,
}

struct Shared {
    st: Mutex<Out>,
    cv: Condvar,
}

/// Everything waiting to be written. Control messages always go before video.
struct Out {
    slot: Slot,
    control: VecDeque<Msg>,
    dims: (u16, u16),
    quit: bool,
}

#[derive(Default)]
struct Counters {
    frames: u32,
    bytes: u64,
    keyframes: u32,
    convert_us_sum: u64,
    encode_us_sum: u64,
    encode_us_max: u64,
    client: Option<Stats>,
}

impl Shared {
    fn push_control(&self, m: Msg) {
        self.st.lock().unwrap().control.push_back(m);
        self.cv.notify_one();
    }
}

/// Runs until the client disconnects or something fails; returns why.
pub fn run(sock: Conn, opts: &Opts, fps: u32) -> String {
    match run_inner(sock, opts, fps) {
        Ok(reason) | Err(reason) => reason,
    }
}

fn run_inner(sock: Conn, opts: &Opts, fps: u32) -> Result<String, String> {
    // TCP_NODELAY: never let Nagle hold back a small frame or a pong.
    sock.set_nodelay().map_err(|e| e.to_string())?;
    sock.set_timeouts(LINK_TIMEOUT).map_err(|e| e.to_string())?;
    set_sndbuf(&sock, SNDBUF_BYTES);

    let (end_tx, end_rx) = mpsc::channel::<String>();
    let cast = Screencast::start(opts.target.clone(), end_tx.clone())?;
    eprintln!("[host] screencast started (PipeWire serial {})", cast.serial);
    let output = match &opts.target {
        Target::Virtual { name, .. } => {
            let o = format!("Virtual-{name}");
            crate::display::ensure_not_mirroring(&o);
            o
        }
        Target::Output(name) => name.clone(),
    };
    // Touch + Pencil devices, pinned to the output being streamed.
    let mut input = match crate::input::Input::new(&output) {
        Ok(i) => Some(i),
        Err(e) => {
            eprintln!("[host] warning: {e}");
            None
        }
    };

    let shared = Arc::new(Shared {
        st: Mutex::new(Out { slot: Slot::new(), control: VecDeque::new(), dims: (0, 0), quit: false }),
        cv: Condvar::new(),
    });
    let counters = Arc::new(Mutex::new(Counters::default()));

    let sh = shared.clone();
    let on_frame: pipeline::OnFrame = Box::new(move |frame, dims| {
        let mut st = sh.st.lock().unwrap();
        if dims != st.dims {
            st.dims = dims;
            st.control.push_back(Msg::Config {
                version: PROTOCOL_VERSION,
                width: dims.0,
                height: dims.1,
                fps: fps as u16,
            });
        }
        let r = st.slot.offer(frame);
        if r != Offer::WaitingForKeyframe {
            sh.cv.notify_one();
        }
        r
    });
    let pipe = Pipeline::start(cast.serial, &opts.pipeline, on_frame, end_tx.clone())?;
    let keyframes = pipe.keyframes();

    // Writer: the only thread that writes to the socket.
    let mut wsock = sock.try_clone().map_err(|e| e.to_string())?;
    let (sh, ctr, tx) = (shared.clone(), counters.clone(), end_tx.clone());
    let writer = std::thread::Builder::new()
        .name("writer".into())
        .spawn(move || loop {
            // Wait for work. Control messages (Config, Pong) go out before video;
            // the slot holds at most one frame, always the newest.
            let (control, frame) = {
                let mut st = sh.st.lock().unwrap();
                while !st.quit && st.control.is_empty() && !st.slot.has_frame() {
                    st = sh.cv.wait(st).unwrap();
                }
                if st.quit {
                    return;
                }
                (std::mem::take(&mut st.control), st.slot.take())
            };
            for m in control {
                if let Err(e) = wsock.write_all(&m.encode()) {
                    let _ = tx.send(format!("client write failed: {e}"));
                    return;
                }
            }
            if let Some(f) = frame {
                let len = f.data.len();
                let msg = Msg::Video {
                    seq: f.seq,
                    flags: if f.keyframe { FLAG_KEYFRAME } else { 0 },
                    capture_us: f.capture_us,
                    encoded_us: f.encoded_us,
                    send_us: now_us(),
                    data: f.data,
                };
                if let Err(e) = wsock.write_all(&msg.encode()) {
                    let _ = tx.send(format!("client write failed: {e}"));
                    return;
                }
                let mut c = ctr.lock().unwrap();
                c.frames += 1;
                c.bytes += len as u64;
                c.keyframes += f.keyframe as u32;
                c.convert_us_sum += f.converted_us.saturating_sub(f.capture_us);
                let enc = f.encoded_us.saturating_sub(f.capture_us);
                c.encode_us_sum += enc;
                c.encode_us_max = c.encode_us_max.max(enc);
            }
        })
        .map_err(|e| e.to_string())?;

    // Reader: pings, keyframe requests, stats from the client.
    let mut rsock = sock.try_clone().map_err(|e| e.to_string())?;
    let (sh, ctr, tx) = (shared.clone(), counters.clone(), end_tx.clone());
    let reader = std::thread::Builder::new()
        .name("reader".into())
        .spawn(move || loop {
            match read_msg(&mut rsock) {
                Ok(Msg::Ping { client_us }) => sh.push_control(Msg::Pong { client_us, host_us: now_us() }),
                Ok(Msg::KeyframeRequest) => keyframes.request(),
                Ok(Msg::Stats(s)) => ctr.lock().unwrap().client = Some(s),
                // Input is injected right here on the reader thread: no queue, no extra hop.
                Ok(Msg::Touch(points)) => {
                    if let Some(i) = input.as_mut() {
                        i.touch(&points)
                    }
                }
                Ok(Msg::Pen(p)) => {
                    if let Some(i) = input.as_mut() {
                        i.pen(&p)
                    }
                }
                Ok(other) => eprintln!("[host] unexpected message from client: {other:?}"),
                Err(e) => {
                    let _ = tx.send(match e.kind() {
                        std::io::ErrorKind::UnexpectedEof => "client disconnected".to_string(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                            format!("client stopped responding (nothing for {} s)", LINK_TIMEOUT.as_secs())
                        }
                        _ => format!("client read failed: {e}"),
                    });
                    return;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    drop(end_tx);

    // Main thread: wait for the end, printing one stats line per second.
    let reason = loop {
        match end_rx.recv_timeout(Duration::from_secs(1)) {
            Ok(r) => break r,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let dropped = shared.st.lock().unwrap().slot.dropped;
                let c = std::mem::take(&mut *counters.lock().unwrap());
                print_stats(&c, dropped);
                counters.lock().unwrap().client = c.client; // keep last client report
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break "all session threads ended".into(),
        }
    };

    // Teardown order: stop producing frames, remove the virtual output, close socket.
    drop(pipe);
    drop(cast);
    shared.st.lock().unwrap().quit = true;
    shared.cv.notify_all();
    sock.shutdown();
    let _ = writer.join();
    let _ = reader.join();
    Ok(reason)
}

fn print_stats(c: &Counters, dropped: u32) {
    let avg = |sum: u64| if c.frames > 0 { sum as f64 / c.frames as f64 / 1000.0 } else { 0.0 };
    let mut line = format!(
        "[host] {:3} fps {:6.2} Mbit/s idr {} | convert {:4.2} + encode {:5.2} = {:5.2} max {:5.2} ms | dropped(total) {}",
        c.frames,
        c.bytes as f64 * 8.0 / 1e6,
        c.keyframes,
        avg(c.convert_us_sum),
        avg(c.encode_us_sum) - avg(c.convert_us_sum),
        avg(c.encode_us_sum),
        c.encode_us_max as f64 / 1000.0,
        dropped
    );
    if let Some(s) = c.client {
        let ms = |us: u32| us as f64 / 1000.0;
        line += &format!(
            " || client {:.1} fps: enc {:.1} q {:.1} xfer {:.1} dec {:.1} disp {:.1} = total {:.1} (max {:.1}) ms",
            s.fps_x10 as f64 / 10.0,
            ms(s.encode_us), ms(s.queue_us), ms(s.transfer_us), ms(s.decode_us), ms(s.display_us),
            ms(s.total_us), ms(s.total_max_us)
        );
    }
    eprintln!("{line}");
}

fn set_sndbuf(sock: &Conn, bytes: libc::c_int) {
    // SAFETY: valid socket fd and a c_int option value.
    let r = unsafe {
        libc::setsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            &bytes as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if r != 0 {
        eprintln!("[host] warning: could not set SO_SNDBUF: {}", std::io::Error::last_os_error());
    }
}
