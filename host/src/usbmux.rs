//! Minimal usbmuxd client: reach a TCP port on the iPad over the Lightning cable.
//!
//! usbmuxd (Fedora package `usbmuxd`) owns the USB connection to Apple devices
//! and multiplexes TCP-like streams over it. We speak its "plist" protocol on
//! the Unix socket /var/run/usbmuxd:
//!
//! ```text
//! packet = [u32 LE total length][u32 LE version=1][u32 LE type=8 (plist)][u32 LE tag][XML plist]
//! ```
//!
//! - `ListDevices` -> every attached device and how it is connected.
//! - `Connect{DeviceID, PortNumber}` -> on success the same Unix socket
//!   becomes a raw byte stream to that port on the device.
//!
//! Why our own ~150 lines instead of libusbmuxd: no C FFI/bindgen, and we only
//! need these two requests. The plist parsing uses the `plist` crate.
//!
//! Fedora specifics (39-usbmuxd.rules): udev starts usbmuxd when an Apple
//! device is plugged in and stops it when the last one is removed, so the
//! socket simply doesn't exist while the cable is out.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use plist::{Dictionary, Value};

pub const SOCKET: &str = "/var/run/usbmuxd";
const VERSION_PLIST: u32 = 1;
const TYPE_PLIST: u32 = 8;
const PROG_NAME: &str = "tether";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: u64,
    pub serial: String,
}

#[derive(Debug)]
pub enum Error {
    /// usbmuxd isn't running: no Apple device is plugged in.
    NoDaemon,
    /// The iPad is there but nothing listens on that port (app not open).
    Refused,
    /// Device went away between listing and connecting.
    BadDevice,
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::NoDaemon => write!(f, "usbmuxd not running (no iPad plugged in)"),
            Error::Refused => write!(f, "iPad refused the connection (tether app not open?)"),
            Error::BadDevice => write!(f, "iPad disconnected"),
            Error::Other(e) => write!(f, "usbmux: {e}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => Error::NoDaemon,
            _ => Error::Other(e.to_string()),
        }
    }
}

/// Attached devices connected over **USB** only. Wi-Fi sync devices are
/// ignored on purpose: this tool is wired-only.
pub fn list_usb_devices() -> Result<Vec<Device>, Error> {
    if !Path::new(SOCKET).exists() {
        return Err(Error::NoDaemon);
    }
    let mut s = open()?;
    send(&mut s, request("ListDevices"), 1)?;
    let reply = recv(&mut s)?;
    Ok(parse_device_list(&reply))
}

/// Open a stream to `port` on the device. The returned socket carries raw
/// bytes from then on.
pub fn connect(device: u64, port: u16) -> Result<UnixStream, Error> {
    let mut s = open()?;
    let mut req = request("Connect");
    req.insert("DeviceID".into(), Value::Integer(device.into()));
    // usbmuxd wants the port in network byte order, stored as an integer.
    req.insert("PortNumber".into(), Value::Integer(u64::from(port.to_be()).into()));
    send(&mut s, req, 2)?;
    let reply = recv(&mut s)?;
    match result_number(&reply) {
        Some(0) => {
            // Handshake timeouts are only for the plist exchange; the stream
            // itself must block normally.
            s.set_read_timeout(None)?;
            s.set_write_timeout(None)?;
            Ok(s)
        }
        Some(2) => Err(Error::BadDevice),
        Some(3) => Err(Error::Refused),
        other => Err(Error::Other(format!("Connect failed, result {other:?}"))),
    }
}

fn open() -> Result<UnixStream, Error> {
    let s = UnixStream::connect(SOCKET)?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    Ok(s)
}

fn request(kind: &str) -> Dictionary {
    let mut d = Dictionary::new();
    d.insert("MessageType".into(), kind.into());
    d.insert("ClientVersionString".into(), concat!("tether ", env!("CARGO_PKG_VERSION")).into());
    d.insert("ProgName".into(), PROG_NAME.into());
    d.insert("kLibUSBMuxVersion".into(), Value::Integer(3.into()));
    d
}

fn encode_packet(d: Dictionary, tag: u32) -> Vec<u8> {
    let mut body = Vec::new();
    Value::Dictionary(d).to_writer_xml(&mut body).expect("plist to memory");
    let mut p = Vec::with_capacity(16 + body.len());
    for v in [(16 + body.len()) as u32, VERSION_PLIST, TYPE_PLIST, tag] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p.extend_from_slice(&body);
    p
}

fn send(s: &mut UnixStream, d: Dictionary, tag: u32) -> Result<(), Error> {
    s.write_all(&encode_packet(d, tag)).map_err(|e| Error::Other(e.to_string()))
}

fn recv(s: &mut UnixStream) -> Result<Dictionary, Error> {
    let mut hdr = [0u8; 16];
    s.read_exact(&mut hdr).map_err(|e| Error::Other(format!("reading reply: {e}")))?;
    let len = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
    if !(16..=1 << 20).contains(&len) {
        return Err(Error::Other(format!("bad reply length {len}")));
    }
    let mut body = vec![0u8; len - 16];
    s.read_exact(&mut body).map_err(|e| Error::Other(format!("reading reply: {e}")))?;
    parse_body(&body)
}

fn parse_body(body: &[u8]) -> Result<Dictionary, Error> {
    Value::from_reader(io::Cursor::new(body))
        .map_err(|e| Error::Other(format!("bad plist: {e}")))?
        .into_dictionary()
        .ok_or_else(|| Error::Other("reply is not a dictionary".into()))
}

fn result_number(d: &Dictionary) -> Option<u64> {
    d.get("Number").and_then(Value::as_unsigned_integer)
}

fn parse_device_list(d: &Dictionary) -> Vec<Device> {
    let Some(list) = d.get("DeviceList").and_then(Value::as_array) else { return vec![] };
    list.iter()
        .filter_map(|e| {
            let e = e.as_dictionary()?;
            let props = e.get("Properties")?.as_dictionary()?;
            if props.get("ConnectionType")?.as_string()? != "USB" {
                return None;
            }
            Some(Device {
                id: e.get("DeviceID")?.as_unsigned_integer()?,
                serial: props.get("SerialNumber").and_then(Value::as_string).unwrap_or("?").to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_header_layout() {
        let p = encode_packet(request("ListDevices"), 7);
        assert_eq!(u32::from_le_bytes(p[0..4].try_into().unwrap()) as usize, p.len());
        assert_eq!(&p[4..16], &[1, 0, 0, 0, 8, 0, 0, 0, 7, 0, 0, 0]);
        let d = parse_body(&p[16..]).unwrap();
        assert_eq!(d.get("MessageType").unwrap().as_string(), Some("ListDevices"));
        assert_eq!(d.get("kLibUSBMuxVersion").unwrap().as_unsigned_integer(), Some(3));
    }

    #[test]
    fn connect_port_is_network_byte_order() {
        // 27183 = 0x6A2F -> usbmuxd expects 0x2F6A = 12138 on little-endian hosts.
        assert_eq!(u64::from(27183u16.to_be()), 12138);
    }

    #[test]
    fn parses_device_list_and_ignores_wifi() {
        // Shape of a real usbmuxd ListDevices reply (trimmed).
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>DeviceList</key><array>
 <dict><key>DeviceID</key><integer>3</integer><key>MessageType</key><string>Attached</string>
  <key>Properties</key><dict><key>ConnectionType</key><string>USB</string>
  <key>DeviceID</key><integer>3</integer><key>ProductID</key><integer>4779</integer>
  <key>SerialNumber</key><string>ad4e414e</string></dict></dict>
 <dict><key>DeviceID</key><integer>9</integer><key>MessageType</key><string>Attached</string>
  <key>Properties</key><dict><key>ConnectionType</key><string>Network</string>
  <key>SerialNumber</key><string>wifi-one</string></dict></dict>
</array></dict></plist>"#;
        let d = parse_body(xml).unwrap();
        assert_eq!(parse_device_list(&d), vec![Device { id: 3, serial: "ad4e414e".into() }]);
    }

    #[test]
    fn parses_result_numbers() {
        let xml = br#"<?xml version="1.0"?><plist version="1.0"><dict>
<key>MessageType</key><string>Result</string><key>Number</key><integer>3</integer></dict></plist>"#;
        assert_eq!(result_number(&parse_body(xml).unwrap()), Some(3));
    }
}
