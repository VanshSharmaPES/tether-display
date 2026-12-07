//! tether wire protocol.
//!
//! One TCP stream carries everything. Every message is:
//!
//! ```text
//! [u32 BE: length of (kind + payload)] [u8 kind] [payload]
//! ```
//!
//! All integers are big-endian. Timestamps are microseconds on the *sender's*
//! CLOCK_MONOTONIC; the client maps host timestamps into its own clock with
//! [`ClockSync`]. The iPad app re-implements this file in Swift, so keep it
//! boring and fixed-size.

use std::io::{self, Read, Write};

/// TCP port the client (iPad app / test receiver) listens on.
pub const DEFAULT_PORT: u16 = 27183;
pub const PROTOCOL_VERSION: u16 = 1;
/// Upper bound for one message. An IDR at 2160x1620 is a few hundred KB; this
/// only exists so a corrupt length can't make us allocate gigabytes.
pub const MAX_MESSAGE: usize = 4 << 20;

/// Video flag: this access unit is an IDR (decoder can start here).
pub const FLAG_KEYFRAME: u8 = 1;

mod kind {
    // host -> client
    pub const CONFIG: u8 = 1;
    pub const VIDEO: u8 = 2;
    pub const PONG: u8 = 3;
    // client -> host
    pub const PING: u8 = 16;
    pub const KEYFRAME_REQUEST: u8 = 17;
    pub const STATS: u8 = 18;
    pub const TOUCH: u8 = 32;
    pub const PEN: u8 = 33;
}

/// Input coordinates are normalized over the whole streamed output:
/// 0 = left/top edge, 65535 = right/bottom edge. The host never needs to know
/// KDE's scaling or layout; KWin maps the virtual input device onto the output.
pub const COORD_MAX: u16 = u16::MAX;

/// One finger that changed in this event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchPoint {
    /// 0..=9, stable for the life of the finger.
    pub slot: u8,
    /// false = this finger lifted.
    pub down: bool,
    pub x: u16,
    pub y: u16,
}

/// Apple Pencil sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pen {
    /// Tip on the glass.
    pub touching: bool,
    /// Pen near the screen (Pencil 1 has no hover, so this equals `touching`
    /// except on the final "lifted" sample).
    pub in_range: bool,
    pub x: u16,
    pub y: u16,
    /// 0..=65535 (UITouch.force / maximumPossibleForce).
    pub pressure: u16,
    /// Degrees from vertical, -90..=90.
    pub tilt_x: i8,
    pub tilt_y: i8,
}

/// Per-second latency summary the client reports back so the host can log it.
/// All values in microseconds except `fps_x10` and `dropped`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub fps_x10: u16,
    pub encode_us: u32,
    pub queue_us: u32,
    pub transfer_us: u32,
    pub decode_us: u32,
    pub display_us: u32,
    pub total_us: u32,
    pub total_max_us: u32,
    pub dropped: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    /// First message after connect: what the stream will look like.
    Config { version: u16, width: u16, height: u16, fps: u16 },
    /// One H.264 access unit in Annex-B byte-stream format (SPS/PPS precede every IDR).
    Video {
        seq: u32,
        flags: u8,
        /// Host clock: frame left PipeWire and entered our pipeline.
        capture_us: u64,
        /// Host clock: encoder produced the access unit.
        encoded_us: u64,
        /// Host clock: we started writing it to the socket.
        send_us: u64,
        data: Vec<u8>,
    },
    /// Reply to [`Msg::Ping`]; echoes the client's timestamp.
    Pong { client_us: u64, host_us: u64 },
    Ping { client_us: u64 },
    /// Client lost sync (decode error, just joined) and needs an IDR.
    KeyframeRequest,
    Stats(Stats),
    /// Fingers that changed since the last Touch message.
    Touch(Vec<TouchPoint>),
    Pen(Pen),
}

impl Msg {
    /// Serialize into a single buffer so it goes out in one write() call.
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(match self {
            Msg::Video { data, .. } => data.len() + 40,
            _ => 48,
        });
        b.extend_from_slice(&[0, 0, 0, 0]); // length placeholder
        match self {
            Msg::Config { version, width, height, fps } => {
                b.push(kind::CONFIG);
                for v in [version, width, height, fps] {
                    b.extend_from_slice(&v.to_be_bytes());
                }
            }
            Msg::Video { seq, flags, capture_us, encoded_us, send_us, data } => {
                b.push(kind::VIDEO);
                b.extend_from_slice(&seq.to_be_bytes());
                b.push(*flags);
                for v in [capture_us, encoded_us, send_us] {
                    b.extend_from_slice(&v.to_be_bytes());
                }
                b.extend_from_slice(data);
            }
            Msg::Pong { client_us, host_us } => {
                b.push(kind::PONG);
                b.extend_from_slice(&client_us.to_be_bytes());
                b.extend_from_slice(&host_us.to_be_bytes());
            }
            Msg::Ping { client_us } => {
                b.push(kind::PING);
                b.extend_from_slice(&client_us.to_be_bytes());
            }
            Msg::KeyframeRequest => b.push(kind::KEYFRAME_REQUEST),
            Msg::Touch(points) => {
                b.push(kind::TOUCH);
                b.push(points.len() as u8);
                for p in points {
                    b.push(p.slot);
                    b.push(p.down as u8);
                    b.extend_from_slice(&p.x.to_be_bytes());
                    b.extend_from_slice(&p.y.to_be_bytes());
                }
            }
            Msg::Pen(p) => {
                b.push(kind::PEN);
                b.push(p.touching as u8 | (p.in_range as u8) << 1);
                b.extend_from_slice(&p.x.to_be_bytes());
                b.extend_from_slice(&p.y.to_be_bytes());
                b.extend_from_slice(&p.pressure.to_be_bytes());
                b.push(p.tilt_x as u8);
                b.push(p.tilt_y as u8);
            }
            Msg::Stats(s) => {
                b.push(kind::STATS);
                b.extend_from_slice(&s.fps_x10.to_be_bytes());
                for v in [
                    s.encode_us, s.queue_us, s.transfer_us, s.decode_us,
                    s.display_us, s.total_us, s.total_max_us, s.dropped,
                ] {
                    b.extend_from_slice(&v.to_be_bytes());
                }
            }
        }
        let len = (b.len() - 4) as u32;
        b[..4].copy_from_slice(&len.to_be_bytes());
        b
    }

    /// Parse one message body (kind byte + payload, without the length prefix).
    pub fn decode(body: &[u8]) -> io::Result<Msg> {
        let (&k, p) = body.split_first().ok_or_else(|| bad("empty message"))?;
        let mut r = Cursor(p);
        let m = match k {
            kind::CONFIG => Msg::Config {
                version: r.u16()?,
                width: r.u16()?,
                height: r.u16()?,
                fps: r.u16()?,
            },
            kind::VIDEO => Msg::Video {
                seq: r.u32()?,
                flags: r.u8()?,
                capture_us: r.u64()?,
                encoded_us: r.u64()?,
                send_us: r.u64()?,
                data: r.rest().to_vec(),
            },
            kind::PONG => Msg::Pong { client_us: r.u64()?, host_us: r.u64()? },
            kind::PING => Msg::Ping { client_us: r.u64()? },
            kind::KEYFRAME_REQUEST => Msg::KeyframeRequest,
            kind::STATS => Msg::Stats(Stats {
                fps_x10: r.u16()?,
                encode_us: r.u32()?,
                queue_us: r.u32()?,
                transfer_us: r.u32()?,
                decode_us: r.u32()?,
                display_us: r.u32()?,
                total_us: r.u32()?,
                total_max_us: r.u32()?,
                dropped: r.u32()?,
            }),
            kind::TOUCH => {
                let n = r.u8()?;
                let mut points = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    points.push(TouchPoint { slot: r.u8()?, down: r.u8()? != 0, x: r.u16()?, y: r.u16()? });
                }
                Msg::Touch(points)
            }
            kind::PEN => {
                let flags = r.u8()?;
                Msg::Pen(Pen {
                    touching: flags & 1 != 0,
                    in_range: flags & 2 != 0,
                    x: r.u16()?,
                    y: r.u16()?,
                    pressure: r.u16()?,
                    tilt_x: r.u8()? as i8,
                    tilt_y: r.u8()? as i8,
                })
            }
            other => return Err(bad(&format!("unknown message kind {other}"))),
        };
        Ok(m)
    }

    pub fn write_to<W: Write>(&self, w: &mut W) -> io::Result<()> {
        w.write_all(&self.encode())
    }
}

/// Blocking read of exactly one message.
pub fn read_msg<R: Read>(r: &mut R) -> io::Result<Msg> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > MAX_MESSAGE {
        return Err(bad(&format!("bad message length {len}")));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Msg::decode(&body)
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        if self.0.len() < N {
            return Err(bad("truncated message"));
        }
        let (a, rest) = self.0.split_at(N);
        self.0 = rest;
        Ok(a.try_into().unwrap())
    }
    fn u8(&mut self) -> io::Result<u8> { Ok(self.take::<1>()?[0]) }
    fn u16(&mut self) -> io::Result<u16> { Ok(u16::from_be_bytes(self.take()?)) }
    fn u32(&mut self) -> io::Result<u32> { Ok(u32::from_be_bytes(self.take()?)) }
    fn u64(&mut self) -> io::Result<u64> { Ok(u64::from_be_bytes(self.take()?)) }
    fn rest(&mut self) -> &'a [u8] { std::mem::take(&mut self.0) }
}

/// CLOCK_MONOTONIC in microseconds. Same clock KWin/PipeWire use, never jumps.
pub fn now_us() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: valid pointer to a timespec; CLOCK_MONOTONIC always exists on Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1_000
}

/// NTP-style offset estimate between host and client clocks.
///
/// The client sends `Ping{t0}`, the host answers `Pong{t0, t1}`, the client
/// receives it at `t3`. Assuming a symmetric path, `offset = t1 - (t0+t3)/2`.
/// A Pong can get stuck behind a large video frame on the socket, which
/// inflates the RTT and skews the estimate, so we keep the sample with the
/// smallest RTT out of the recent window.
#[derive(Debug, Default)]
pub struct ClockSync {
    samples: Vec<(u64, i64)>, // (rtt_us, offset_us)
}

impl ClockSync {
    const WINDOW: usize = 16;

    pub fn add(&mut self, t0_client: u64, t1_host: u64, t3_client: u64) {
        if t3_client < t0_client {
            return;
        }
        let rtt = t3_client - t0_client;
        let mid = (t0_client + t3_client) / 2;
        let offset = t1_host as i64 - mid as i64;
        if self.samples.len() == Self::WINDOW {
            self.samples.remove(0);
        }
        self.samples.push((rtt, offset));
    }

    /// host_clock - client_clock, from the best (lowest-RTT) recent sample.
    pub fn offset_us(&self) -> Option<i64> {
        self.samples.iter().min_by_key(|s| s.0).map(|s| s.1)
    }

    pub fn best_rtt_us(&self) -> Option<u64> {
        self.samples.iter().map(|s| s.0).min()
    }

    /// Convert a host timestamp to the client clock.
    pub fn host_to_client(&self, host_us: u64) -> Option<u64> {
        self.offset_us().map(|o| (host_us as i64 - o) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(m: Msg) {
        let bytes = m.encode();
        let len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert_eq!(len, bytes.len() - 4, "length prefix");
        let back = read_msg(&mut &bytes[..]).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn all_messages_roundtrip() {
        roundtrip(Msg::Config { version: 1, width: 2160, height: 1620, fps: 60 });
        roundtrip(Msg::Video {
            seq: 7,
            flags: FLAG_KEYFRAME,
            capture_us: 1,
            encoded_us: u64::MAX,
            send_us: 3,
            data: vec![0, 0, 0, 1, 0x67, 1, 2, 3],
        });
        roundtrip(Msg::Video { seq: 0, flags: 0, capture_us: 0, encoded_us: 0, send_us: 0, data: vec![] });
        roundtrip(Msg::Pong { client_us: 5, host_us: 6 });
        roundtrip(Msg::Ping { client_us: 42 });
        roundtrip(Msg::KeyframeRequest);
        roundtrip(Msg::Stats(Stats {
            fps_x10: 600, encode_us: 1, queue_us: 2, transfer_us: 3, decode_us: 4,
            display_us: 5, total_us: 6, total_max_us: 7, dropped: 8,
        }));
        roundtrip(Msg::Touch(vec![
            TouchPoint { slot: 0, down: true, x: 0, y: COORD_MAX },
            TouchPoint { slot: 9, down: false, x: 1234, y: 5678 },
        ]));
        roundtrip(Msg::Touch(vec![]));
        roundtrip(Msg::Pen(Pen { touching: true, in_range: true, x: 1, y: 2, pressure: 65535, tilt_x: -90, tilt_y: 45 }));
        roundtrip(Msg::Pen(Pen::default()));
    }

    #[test]
    fn wire_layout_is_stable() {
        // Pinned bytes: the Swift implementation is tested against the same vector.
        let b = Msg::Ping { client_us: 0x0102030405060708 }.encode();
        assert_eq!(b, [0, 0, 0, 9, 16, 1, 2, 3, 4, 5, 6, 7, 8]);
        let b = Msg::Config { version: 1, width: 2160, height: 1620, fps: 60 }.encode();
        assert_eq!(b, [0, 0, 0, 9, 1, 0, 1, 0x08, 0x70, 0x06, 0x54, 0, 60]);
        let b = Msg::Pen(Pen { touching: true, in_range: true, x: 0x0102, y: 0x0304, pressure: 0x0506, tilt_x: -1, tilt_y: 2 })
            .encode();
        assert_eq!(b, [0, 0, 0, 10, 33, 3, 1, 2, 3, 4, 5, 6, 0xff, 2]);
        let b = Msg::Touch(vec![TouchPoint { slot: 2, down: true, x: 0x0a0b, y: 0x0c0d }]).encode();
        assert_eq!(b, [0, 0, 0, 8, 32, 1, 2, 1, 0x0a, 0x0b, 0x0c, 0x0d]);
    }

    #[test]
    fn several_messages_in_one_stream() {
        let mut s = Msg::KeyframeRequest.encode();
        s.extend(Msg::Ping { client_us: 9 }.encode());
        let mut r = &s[..];
        assert_eq!(read_msg(&mut r).unwrap(), Msg::KeyframeRequest);
        assert_eq!(read_msg(&mut r).unwrap(), Msg::Ping { client_us: 9 });
        assert!(read_msg(&mut r).is_err(), "EOF after last message");
    }

    #[test]
    fn rejects_garbage() {
        assert!(read_msg(&mut &[0u8, 0, 0, 0][..]).is_err(), "zero length");
        assert!(read_msg(&mut &[0xffu8, 0xff, 0xff, 0xff][..]).is_err(), "huge length");
        assert!(read_msg(&mut &[0u8, 0, 0, 1, 99][..]).is_err(), "unknown kind");
        assert!(read_msg(&mut &[0u8, 0, 0, 3, 16, 0, 0][..]).is_err(), "truncated ping");
        assert!(read_msg(&mut &[0u8, 0, 0, 9, 16][..]).is_err(), "short read");
    }

    #[test]
    fn clock_sync_prefers_lowest_rtt() {
        let mut c = ClockSync::default();
        assert_eq!(c.offset_us(), None);
        // Host clock is 1000us ahead. Clean sample: rtt 100.
        c.add(10_000, 11_050, 10_100);
        // Delayed pong (stuck behind a frame): rtt 5000, skewed estimate.
        c.add(20_000, 21_100, 25_000);
        assert_eq!(c.best_rtt_us(), Some(100));
        assert_eq!(c.offset_us(), Some(1000));
        assert_eq!(c.host_to_client(51_000), Some(50_000));
    }

    #[test]
    fn clock_sync_window_forgets_old_samples() {
        let mut c = ClockSync::default();
        c.add(0, 500, 10); // best but old
        for i in 0..ClockSync::WINDOW as u64 {
            c.add(1000 * i, 1000 * i + 200, 1000 * i + 50);
        }
        assert_eq!(c.best_rtt_us(), Some(50));
        assert_eq!(c.offset_us(), Some(175));
    }

    #[test]
    fn now_us_is_monotonic() {
        let a = now_us();
        let b = now_us();
        assert!(b >= a && a > 0);
    }
}
