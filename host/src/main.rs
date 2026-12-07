//! tether: turn an iPad into a wired second screen for Fedora KDE.
//!
//! Phase 1: connects over plain TCP (to the Linux test receiver). Later phases
//! connect to the iPad through usbmuxd instead; the session code is the same.

mod clock;
mod display;
mod pipeline;
mod screencast;
mod session;
mod slot;

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use gstreamer as gst;
use pipeline::Encoder;
use screencast::Target;

const USAGE: &str = "\
usage: tether [options]        stream to a client
       tether clock            millisecond clock window for glass-to-glass tests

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
  --connect HOST:PORT    client address (default 127.0.0.1:27183)
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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

    // Connect loop: one session per connection; wait and retry when the
    // client isn't there. (Phase 5 replaces this with usbmux plug events.)
    let mut waiting_logged = false;
    loop {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
            Ok(sock) => {
                waiting_logged = false;
                eprintln!("[host] connected to {addr}");
                let reason = session::run(sock, &opts, opts.pipeline.fps);
                eprintln!("[host] session ended: {reason}");
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => {
                if !waiting_logged {
                    eprintln!("[host] waiting for client at {addr} ({e})");
                    waiting_logged = true;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

fn parse(args: &[String]) -> Result<(session::Opts, SocketAddr), String> {
    let mut mirror: Option<String> = None;
    let (mut w, mut h, mut scale) = (2160, 1620, 2.0);
    let mut p = pipeline::Opts { fps: 60, bitrate_kbps: 20_000, encoder: Encoder::Va, dmabuf: true, vbr: true };
    let mut addr = format!("127.0.0.1:{}", tether_proto::DEFAULT_PORT);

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
            "--connect" => addr = val()?,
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
    let addr = addr
        .to_socket_addrs()
        .map_err(|e| format!("bad --connect address: {e}"))?
        .next()
        .ok_or("bad --connect address")?;
    Ok((session::Opts { target, pipeline: p }, addr))
}
