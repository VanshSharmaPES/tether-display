//! tether: turn an iPad into a wired second screen for Fedora KDE.
//!
//! Default transport: usbmuxd over the Lightning cable to the iPad app.
//! `--connect HOST:PORT` uses plain TCP instead (the Linux test receiver).
//! The session code is the same either way.

mod clock;
mod conn;
mod display;
mod pipeline;
mod screencast;
mod session;
mod slot;
mod usbmux;

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use gstreamer as gst;
use pipeline::Encoder;
use screencast::Target;

const USAGE: &str = "\
usage: tether [options]        stream to a client
       tether clock            millisecond clock window for glass-to-glass tests
       tether probe [PORT]     list iPads on USB and test a connection (default port 27183)

options:
  --extend               create a virtual monitor (default)
  --mirror OUTPUT        mirror an existing output instead, e.g. eDP-1
  --res WxH              virtual monitor size in pixels (default 2160x1620; low-bandwidth: 1620x1215)
  --scale F              initial KDE scale of the virtual monitor (default 2)
  --fps N                frame rate cap (default 60)
  --bitrate KBPS         H.264 bitrate (default 20000)
  --encoder va|x264      VAAPI on the iGPU (default) or CPU fallback
  --rc vbr|cbr           rate control (default vbr: capped VBR, bitrate is the cap)
  --no-dmabuf            copy frames through system memory (debug/fallback)
  --connect HOST:PORT    use plain TCP to a test receiver instead of the iPad (usbmux)
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("probe") {
        let port = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(tether_proto::DEFAULT_PORT);
        std::process::exit(probe(port));
    }
    if args.first().map(String::as_str) == Some("clock") {
        if let Err(e) = clock::run() {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    let (opts, addr) = match parse(&args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = gst::init() {
        eprintln!("error: GStreamer init failed: {e}");
        std::process::exit(1);
    }
    if let Err(e) = pipeline::check_encoder(opts.pipeline.encoder) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }

    match addr {
        Some(addr) => tcp_loop(addr, &opts),
        None => usb_loop(&opts),
    }
}

/// Troubleshooting: is the iPad visible over USB, and is the app listening?
fn probe(port: u16) -> i32 {
    match usbmux::list_usb_devices() {
        Err(e) => {
            println!("no: {e}");
            1
        }
        Ok(devs) if devs.is_empty() => {
            println!("usbmuxd is running but sees no iPad on USB (unlock it, tap Trust)");
            1
        }
        Ok(devs) => {
            let mut code = 0;
            for d in devs {
                print!("iPad {} (usbmux id {}): port {port} ... ", d.serial, d.id);
                match usbmux::connect(d.id, port) {
                    Ok(_) => println!("connected OK"),
                    Err(e) => {
                        println!("{e}");
                        code = 1;
                    }
                }
            }
            code
        }
    }
}

/// Prints a status line only when it changes, so waiting doesn't spam the log.
struct Status(String);
impl Status {
    fn set(&mut self, s: String) {
        if s != self.0 {
            eprintln!("[host] {s}");
            self.0 = s;
        }
    }
}

fn run_session(conn: conn::Conn, opts: &session::Opts, status: &mut Status) {
    let reason = session::run(conn, opts, opts.pipeline.fps);
    eprintln!("[host] session ended: {reason}");
    status.0.clear();
    std::thread::sleep(Duration::from_millis(500));
}

/// Wired path: wait for an iPad on USB, then for the app to listen.
/// Polls once a second while idle (one tiny Unix-socket request).
fn usb_loop(opts: &session::Opts) -> ! {
    let port = tether_proto::DEFAULT_PORT;
    let mut status = Status(String::new());
    loop {
        match usbmux::list_usb_devices() {
            Err(usbmux::Error::NoDaemon) => status.set("waiting for the iPad: plug in the cable".into()),
            Err(e) => status.set(format!("usbmuxd error: {e}")),
            Ok(devs) if devs.is_empty() => {
                status.set("usbmuxd sees no iPad yet: unlock it and tap Trust if asked".into())
            }
            Ok(devs) => {
                let dev = &devs[0];
                match usbmux::connect(dev.id, port) {
                    Ok(s) => {
                        status.set(format!("connected to iPad {} over USB", dev.serial));
                        run_session(conn::Conn::Usb(s), opts, &mut status);
                        continue;
                    }
                    Err(usbmux::Error::Refused) => {
                        status.set(format!("iPad {} plugged in: waiting for the tether app to be opened", dev.serial))
                    }
                    Err(e) => status.set(format!("cannot reach iPad {}: {e}", dev.serial)),
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Test path: plain TCP to tether-recv.
fn tcp_loop(addr: SocketAddr, opts: &session::Opts) -> ! {
    let mut status = Status(String::new());
    loop {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
            Ok(sock) => {
                status.set(format!("connected to {addr}"));
                run_session(conn::Conn::Tcp(sock), opts, &mut status);
            }
            Err(e) => {
                status.set(format!("waiting for client at {addr} ({e})"));
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

fn parse(args: &[String]) -> Result<(session::Opts, Option<SocketAddr>), String> {
    let mut mirror: Option<String> = None;
    let (mut w, mut h, mut scale) = (2160, 1620, 2.0);
    let mut p = pipeline::Opts { fps: 60, bitrate_kbps: 20_000, encoder: Encoder::Va, dmabuf: true, vbr: true };
    let mut addr: Option<String> = None;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--extend" => mirror = None,
            "--mirror" => mirror = Some(val()?),
            "--res" => {
                let v = val()?;
                let (a, b) = v.split_once('x').ok_or("--res must look like 2160x1620")?;
                w = a.parse().map_err(|_| "bad width")?;
                h = b.parse().map_err(|_| "bad height")?;
            }
            "--scale" => scale = val()?.parse().map_err(|_| "bad scale")?,
            "--fps" => p.fps = val()?.parse().map_err(|_| "bad fps")?,
            "--bitrate" => p.bitrate_kbps = val()?.parse().map_err(|_| "bad bitrate")?,
            "--encoder" => {
                p.encoder = match val()?.as_str() {
                    "va" => Encoder::Va,
                    "x264" => Encoder::X264,
                    o => return Err(format!("unknown encoder {o}")),
                }
            }
            "--no-dmabuf" => p.dmabuf = false,
            "--rc" => {
                p.vbr = match val()?.as_str() {
                    "cbr" => false,
                    "vbr" => true,
                    o => return Err(format!("unknown rate control {o}")),
                }
            }
            "--connect" => addr = Some(val()?),
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            o => return Err(format!("unknown option {o}")),
        }
    }
    if !(1..=120).contains(&p.fps) {
        return Err("--fps must be 1..120".into());
    }
    let target = match mirror {
        Some(out) => Target::Output(out),
        None => Target::Virtual {
            name: "tether".into(),
            description: "iPad (tether)".into(),
            width: w,
            height: h,
            scale,
        },
    };
    let addr = match addr {
        None => None,
        Some(a) => Some(
            a.to_socket_addrs()
                .map_err(|e| format!("bad --connect address: {e}"))?
                .next()
                .ok_or("bad --connect address")?,
        ),
    };
    Ok((session::Opts { target, pipeline: p }, addr))
}
