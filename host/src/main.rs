//! tether: turn an iPad into a wired second screen for Fedora KDE.
//!
//! Default transport: usbmuxd over the Lightning cable to the iPad app.
//! `--connect HOST:PORT` uses plain TCP instead (the Linux test receiver).
//! The session code is the same either way.

mod clock;
mod conn;
mod display;
mod input;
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
       tether mode extend|mirror OUTPUT
                               save the mode and restart the login service (if running)

options:
  --extend               create a virtual monitor (default)
  --mirror OUTPUT        mirror an existing output instead, e.g. eDP-1
  --res WxH              virtual monitor size in pixels (default 1620x1215; sharpest: 2160x1620)
  --scale F              initial KDE scale of the virtual monitor (default 1.5)
  --fps N                frame rate cap (default 60)
  --bitrate KBPS         H.264 bitrate (default 20000)
  --encoder va|x264      VAAPI on the iGPU (default) or CPU fallback
  --rc vbr|cbr           rate control (default vbr: capped VBR, bitrate is the cap)
  --no-dmabuf            copy frames through system memory (debug/fallback)
  --connect HOST:PORT    use plain TCP to a test receiver instead of the iPad (usbmux)

Saved settings: ~/.config/tether/config, one `option = value` per line, e.g.
  mirror = eDP-1
  res = 2160x1620
Command-line options override the file.
";

fn main() {
    let cli: Vec<String> = std::env::args().skip(1).collect();
    if cli.first().map(String::as_str) == Some("probe") {
        let port = cli.get(1).and_then(|p| p.parse().ok()).unwrap_or(tether_proto::DEFAULT_PORT);
        std::process::exit(probe(port));
    }
    if cli.first().map(String::as_str) == Some("mode") {
        std::process::exit(set_mode(&cli[1..]));
    }
    if cli.first().map(String::as_str) == Some("clock") {
        if let Err(e) = clock::run() {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    // Saved settings first, so command-line options (parsed later) win.
    let mut args = config_args();
    args.extend(cli);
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

fn config_path() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")))
        .map(|d| d.join("tether/config"))
}

/// `tether mode extend` / `tether mode mirror eDP-1`: rewrite the mode lines of
/// the config file (keeping everything else) and restart the service.
fn set_mode(args: &[String]) -> i32 {
    let new_line = match (args.first().map(String::as_str), args.get(1)) {
        (Some("extend"), _) => None,
        (Some("mirror"), Some(out)) => Some(format!("mirror = {out}")),
        _ => {
            eprintln!("usage: tether mode extend | tether mode mirror OUTPUT   (e.g. eDP-1)");
            return 2;
        }
    };
    let Some(path) = config_path() else { return 1 };
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let text = with_mode(&old, new_line.as_deref());
    if let Err(e) = std::fs::create_dir_all(path.parent().unwrap()).and_then(|_| std::fs::write(&path, text)) {
        eprintln!("error: cannot write {}: {e}", path.display());
        return 1;
    }
    println!("saved: {} ({})", new_line.as_deref().unwrap_or("extend"), path.display());
    let active = std::process::Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", "tether.service"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if active {
        let _ = std::process::Command::new("systemctl").args(["--user", "restart", "tether.service"]).status();
        println!("restarted the tether service");
    } else {
        println!("(service not running; takes effect next time tether starts)");
    }
    0
}

/// Replace any `mirror`/`extend` lines with `line` (None = extend, the default).
fn with_mode(old: &str, line: Option<&str>) -> String {
    let mut out: Vec<&str> = old
        .lines()
        .filter(|l| {
            let key = l.trim().split('=').next().unwrap_or("").trim();
            key != "mirror" && key != "extend"
        })
        .collect();
    if let Some(l) = line {
        out.push(l);
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// ~/.config/tether/config -> ["--res", "1620x1215", "--mirror", "eDP-1", ...]
fn config_args() -> Vec<String> {
    let Some(path) = config_path() else { return vec![] };
    let Ok(text) = std::fs::read_to_string(&path) else { return vec![] };
    let args = parse_config(&text);
    if !args.is_empty() {
        eprintln!("[host] settings from {}: {}", path.display(), args.join(" "));
    }
    args
}

fn parse_config(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (key, val) = match line.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (line, ""),
        };
        args.push(format!("--{key}"));
        if !val.is_empty() {
            args.push(val.to_string());
        }
    }
    args
}

fn parse(args: &[String]) -> Result<(session::Opts, Option<SocketAddr>), String> {
    let mut mirror: Option<String> = None;
    // 1620x1215@60 by default: ~1080p-class detail, and the iGPU encoder has
    // headroom (9.5 ms/frame). 2160x1620 sits at its limit (see PHASE2-RESULTS).
    let (mut w, mut h, mut scale) = (1620, 1215, 1.5);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_file_becomes_arguments() {
        let a = parse_config("# comment\n mirror = eDP-1\nres=2160x1620\n\nno-dmabuf\n");
        assert_eq!(a, ["--mirror", "eDP-1", "--res", "2160x1620", "--no-dmabuf"]);
    }

    #[test]
    fn command_line_overrides_config() {
        let mut args = parse_config("res = 2160x1620\nmirror = eDP-1");
        args.extend(["--res".to_string(), "1620x1215".into(), "--extend".into()]);
        let (o, addr) = parse(&args).unwrap();
        assert!(addr.is_none(), "usbmux by default");
        match o.target {
            Target::Virtual { width, height, .. } => assert_eq!((width, height), (1620, 1215)),
            _ => panic!("--extend should win over mirror from config"),
        }
    }

    #[test]
    fn mode_switch_keeps_other_settings() {
        let old = "# my settings\nres = 2160x1620\nmirror = HDMI-A-1\n";
        assert_eq!(with_mode(old, Some("mirror = eDP-1")), "# my settings\nres = 2160x1620\nmirror = eDP-1\n");
        assert_eq!(with_mode(old, None), "# my settings\nres = 2160x1620\n");
        assert_eq!(with_mode("", Some("mirror = eDP-1")), "mirror = eDP-1\n");
    }

    #[test]
    fn defaults_are_option_1() {
        let (o, _) = parse(&[]).unwrap();
        match o.target {
            Target::Virtual { width, height, scale, .. } => assert_eq!((width, height, scale), (1620, 1215, 1.5)),
            _ => panic!(),
        }
        assert!(o.pipeline.vbr);
    }
}
