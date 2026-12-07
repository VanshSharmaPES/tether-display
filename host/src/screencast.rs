//! KWin screencast via the KDE-private `zkde_screencast_unstable_v1` protocol.
//!
//! Why not the xdg-desktop-portal: on Plasma 6.8 the portal's VIRTUAL source
//! only offers a fixed preset list (no 2160x1620) and always shows a dialog.
//! KWin only hides this protocol from *sandboxed* clients, so a normal host
//! binary can use it directly. See docs/PHASE0-FINDINGS.md.
//!
//! Lifetime is the important property: the virtual output exists exactly as
//! long as our stream object. If we exit, crash, or the Wayland connection
//! dies, KWin removes the output - no ghost monitor.

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};

#[allow(non_upper_case_globals, non_camel_case_types, dead_code, clippy::all)]
mod generated {
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/zkde-screencast-unstable-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/zkde-screencast-unstable-v1.xml");
}
use generated::zkde_screencast_stream_unstable_v1::{self as zstream, ZkdeScreencastStreamUnstableV1};
use generated::zkde_screencast_unstable_v1::ZkdeScreencastUnstableV1;

/// Cursor drawn into the frames (protocol enum `pointer.embedded`). The iPad
/// has no cursor of its own, so it must be in the video.
const POINTER_EMBEDDED: u32 = 2;

#[derive(Debug, Clone)]
pub enum Target {
    /// Extend mode: a new KWin output. `width`/`height` are *pixels* (KWin
    /// uses them as the mode size), `scale` is the initial KDE scale factor.
    Virtual { name: String, description: String, width: i32, height: i32, scale: f64 },
    /// Mirror mode: an existing output by connector name, e.g. "eDP-1".
    Output(String),
}

pub struct Screencast {
    /// PipeWire object serial of the stream; give to pipewiresrc `target-object`.
    pub serial: u64,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Screencast {
    /// Start streaming. `on_end` receives a reason if the compositor closes the
    /// stream later (e.g. the mirrored monitor was unplugged).
    pub fn start(target: Target, on_end: mpsc::Sender<String>) -> Result<Screencast, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let stop2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("wayland".into())
            .spawn(move || {
                if let Err(e) = run(target, &stop2, &ready_tx, &on_end) {
                    // Either startup failed (ready_tx still waiting) or the connection died later.
                    if ready_tx.send(Err(e.clone())).is_err() {
                        let _ = on_end.send(format!("wayland: {e}"));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(serial)) => Ok(Screencast { serial, stop, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err("KWin did not answer the screencast request within 5 s".into())
            }
        }
    }
}

impl Drop for Screencast {
    fn drop(&mut self) {
        // The wayland thread notices within one poll interval, sends `close`,
        // and disconnects; KWin then removes the virtual output.
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[derive(Default)]
struct State {
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    serial: Option<u64>,
    created: bool,
    failed: Option<String>,
    closed: bool,
}

fn run(
    target: Target,
    stop: &AtomicBool,
    ready: &mpsc::Sender<Result<u64, String>>,
    on_end: &mpsc::Sender<String>,
) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("cannot connect to Wayland: {e}"))?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
    let qh = queue.handle();
    let mut st = State::default();

    // v6 gives us the PipeWire object serial (node ids can be reused).
    let cast: ZkdeScreencastUnstableV1 = globals.bind(&qh, 6..=6, ()).map_err(|_| {
        "KWin does not offer zkde_screencast_unstable_v1 v6 to this process \
         (is it running inside a Flatpak/sandbox, or is Plasma older than 6.x?)"
            .to_string()
    })?;

    let stream = match &target {
        Target::Virtual { name, description, width, height, scale } => cast
            .stream_virtual_output_with_description(
                name.clone(), description.clone(), *width, *height, *scale, POINTER_EMBEDDED, &qh, (),
            ),
        Target::Output(want) => {
            // Bind every wl_output (v4 has the connector `name` event) and pick by name.
            globals.contents().with_list(|list| {
                for g in list.iter().filter(|g| g.interface == "wl_output") {
                    let o: wl_output::WlOutput =
                        globals.registry().bind(g.name, g.version.min(4), &qh, ());
                    st.outputs.push((o, None));
                }
            });
            queue.roundtrip(&mut st).map_err(|e| e.to_string())?;
            let names: Vec<String> = st.outputs.iter().filter_map(|o| o.1.clone()).collect();
            let out = st
                .outputs
                .iter()
                .find(|o| o.1.as_deref() == Some(want.as_str()))
                .map(|o| o.0.clone())
                .ok_or_else(|| format!("no output named {want:?}; available: {}", names.join(", ")))?;
            cast.stream_output(&out, POINTER_EMBEDDED, &qh, ())
        }
    };

    // Wait for `serial` + `created`, or `failed`.
    let deadline = Instant::now() + Duration::from_secs(4);
    while !(st.created && st.serial.is_some()) {
        if let Some(e) = st.failed.take() {
            return Err(format!("KWin refused the screencast: {e}"));
        }
        if Instant::now() > deadline {
            return Err("timed out waiting for KWin screencast stream".into());
        }
        dispatch(&conn, &mut queue, &mut st, 100)?;
    }
    let _ = ready.send(Ok(st.serial.unwrap()));

    // Keep the connection alive (it *is* the virtual monitor) until told to stop.
    while !stop.load(Ordering::SeqCst) {
        dispatch(&conn, &mut queue, &mut st, 200)?;
        if st.closed || st.failed.is_some() {
            let _ = on_end.send(format!(
                "KWin ended the screencast{}",
                st.failed.as_ref().map(|e| format!(": {e}")).unwrap_or_default()
            ));
            break;
        }
    }
    stream.close();
    cast.destroy();
    let _ = conn.flush();
    Ok(())
}

/// Dispatch pending events, waiting at most `timeout_ms` for new ones. Polling
/// with a timeout (instead of blocking_dispatch) lets the thread see `stop`.
fn dispatch(conn: &Connection, q: &mut EventQueue<State>, st: &mut State, timeout_ms: i32) -> Result<(), String> {
    let werr = |e: &dyn std::fmt::Display| format!("wayland connection lost: {e}");
    q.dispatch_pending(st).map_err(|e| werr(&e))?;
    conn.flush().map_err(|e| werr(&e))?;
    if let Some(guard) = q.prepare_read() {
        let mut pfd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd.
        let r = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if r > 0 {
            guard.read().map_err(|e| werr(&e))?;
        }
        // r == 0 (timeout) or EINTR: dropping the guard cancels the read.
    }
    q.dispatch_pending(st).map_err(|e| werr(&e))?;
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(st: &mut Self, o: &wl_output::WlOutput, ev: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = ev {
            if let Some(e) = st.outputs.iter_mut().find(|e| &e.0 == o) {
                e.1 = Some(name);
            }
        }
    }
}

impl Dispatch<ZkdeScreencastUnstableV1, ()> for State {
    fn event(_: &mut Self, _: &ZkdeScreencastUnstableV1, _: <ZkdeScreencastUnstableV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZkdeScreencastStreamUnstableV1, ()> for State {
    fn event(st: &mut Self, _: &ZkdeScreencastStreamUnstableV1, ev: zstream::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            zstream::Event::Serial { object_serial_hi, object_serial_low } => {
                st.serial = Some((u64::from(object_serial_hi) << 32) | u64::from(object_serial_low));
            }
            zstream::Event::Created { .. } => st.created = true,
            zstream::Event::Failed { error } => st.failed = Some(error),
            zstream::Event::Closed => st.closed = true,
        }
    }
}
