//! Touch and Apple Pencil from the iPad -> virtual Linux input devices.
//!
//! Two uinput devices per session:
//! - "tether Touch": multitouch touchscreen (protocol B slots).
//! - "tether Pen":   drawing tablet pen with pressure and tilt (the
//!   RemoteDesktop portal has no pressure, so the pen must be uinput anyway;
//!   touch uses the same path so both behave identically).
//!
//! Both are `INPUT_PROP_DIRECT` absolute devices covering 0..=COORD_MAX. KWin
//! maps an absolute device onto one output via the device's `outputName`
//! (D-Bus org.kde.KWin.InputDevice), which takes care of KDE scaling and the
//! screen arrangement for us, in extend and mirror mode alike.
//!
//! Access: /dev/uinput needs a `uaccess` udev rule (scripts/install.sh adds
//! 60-tether-uinput.rules); the host never runs as root. Devices disappear
//! when the session drops this struct (or the process dies: the kernel
//! destroys uinput devices when the fd closes).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::process::Command;
use std::time::Duration;

use tether_proto::{Pen, TouchPoint, COORD_MAX};

// <linux/input-event-codes.h>
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0;
const BTN_TOOL_PEN: u16 = 0x140;
const BTN_TOOL_FINGER: u16 = 0x145;
const BTN_TOUCH: u16 = 0x14a;
const BTN_STYLUS: u16 = 0x14b;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_PRESSURE: u16 = 0x18;
const ABS_TILT_X: u16 = 0x1a;
const ABS_TILT_Y: u16 = 0x1b;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const INPUT_PROP_DIRECT: libc::c_ulong = 0x01;
const BUS_VIRTUAL: u16 = 0x06;

// <linux/uinput.h> ioctls (_IO/_IOW('U', n, ...)), x86_64/aarch64 encoding.
const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503; // struct uinput_setup (92 bytes)
const UI_ABS_SETUP: libc::c_ulong = 0x401c_5504; // struct uinput_abs_setup (28 bytes)
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
const UI_SET_PROPBIT: libc::c_ulong = 0x4004_556e;

const PRESSURE_MAX: i32 = 4095;
const SLOTS: usize = 10;
// iPad 7th gen panel is ~207 x 155 mm; resolution in units/mm lets libinput
// know the physical size (it uses this for tablets).
const RES_X: i32 = COORD_MAX as i32 / 207;
const RES_Y: i32 = COORD_MAX as i32 / 155;

pub const TOUCH_NAME: &str = "tether Touch";
pub const PEN_NAME: &str = "tether Pen";

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct AbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
struct UinputAbsSetup {
    code: u16,
    absinfo: AbsInfo,
}

struct Device {
    file: File,
}

impl Device {
    fn create(name: &str, product: u16, keys: &[u16], abs: &[(u16, i32, i32, i32)]) -> std::io::Result<Device> {
        let file = OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open("/dev/uinput")?;
        let fd = file.as_raw_fd();
        let ioctl = |req: libc::c_ulong, arg: libc::c_ulong| -> std::io::Result<()> {
            // SAFETY: uinput ioctls with integer arguments on a valid fd.
            if unsafe { libc::ioctl(fd, req as _, arg) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        };
        ioctl(UI_SET_PROPBIT, INPUT_PROP_DIRECT)?;
        ioctl(UI_SET_EVBIT, EV_KEY as _)?;
        for &k in keys {
            ioctl(UI_SET_KEYBIT, k as _)?;
        }
        ioctl(UI_SET_EVBIT, EV_ABS as _)?;
        for &(code, min, max, res) in abs {
            ioctl(UI_SET_ABSBIT, code as _)?;
            let a = UinputAbsSetup {
                code,
                absinfo: AbsInfo { value: 0, minimum: min, maximum: max, fuzz: 0, flat: 0, resolution: res },
            };
            // SAFETY: pointer to a correctly laid out uinput_abs_setup.
            if unsafe { libc::ioctl(fd, UI_ABS_SETUP as _, &a as *const UinputAbsSetup) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        let mut setup = UinputSetup {
            id: InputId { bustype: BUS_VIRTUAL, vendor: 0x1209, product, version: 1 },
            name: [0; 80],
            ff_effects_max: 0,
        };
        setup.name[..name.len()].copy_from_slice(name.as_bytes());
        // SAFETY: pointer to a correctly laid out uinput_setup.
        if unsafe { libc::ioctl(fd, UI_DEV_SETUP as _, &setup as *const UinputSetup) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        ioctl(UI_DEV_CREATE, 0)?;
        Ok(Device { file })
    }

    /// Write a batch of (type, code, value) events followed by SYN_REPORT, in one write().
    fn emit(&mut self, events: &[(u16, u16, i32)]) {
        let mut buf = Vec::with_capacity((events.len() + 1) * 24);
        for &(t, c, v) in events.iter().chain(std::iter::once(&(EV_SYN, SYN_REPORT, 0))) {
            buf.extend_from_slice(&[0u8; 16]); // struct timeval: kernel fills in the time
            buf.extend_from_slice(&t.to_ne_bytes());
            buf.extend_from_slice(&c.to_ne_bytes());
            buf.extend_from_slice(&v.to_ne_bytes());
        }
        if let Err(e) = self.file.write_all(&buf) {
            eprintln!("[host] input: write to uinput failed: {e}");
        }
    }
}

pub struct Input {
    touch: Device,
    pen: Device,
    tracking: [Option<i32>; SLOTS],
    next_id: i32,
    pen_in_range: bool,
}

impl Input {
    /// Create both devices and (in the background) pin them to `output`.
    pub fn new(output: &str) -> Result<Input, String> {
        let max = COORD_MAX as i32;
        let touch = Device::create(
            TOUCH_NAME,
            0x7e02,
            &[BTN_TOUCH, BTN_TOOL_FINGER],
            &[
                (ABS_X, 0, max, RES_X),
                (ABS_Y, 0, max, RES_Y),
                (ABS_MT_SLOT, 0, SLOTS as i32 - 1, 0),
                (ABS_MT_TRACKING_ID, 0, 65535, 0),
                (ABS_MT_POSITION_X, 0, max, RES_X),
                (ABS_MT_POSITION_Y, 0, max, RES_Y),
            ],
        );
        let pen = Device::create(
            PEN_NAME,
            0x7e01,
            &[BTN_TOOL_PEN, BTN_TOUCH, BTN_STYLUS],
            &[
                (ABS_X, 0, max, RES_X),
                (ABS_Y, 0, max, RES_Y),
                (ABS_PRESSURE, 0, PRESSURE_MAX, 0),
                (ABS_TILT_X, -90, 90, 0),
                (ABS_TILT_Y, -90, 90, 0),
            ],
        );
        let (touch, pen) = match (touch, pen) {
            (Ok(t), Ok(p)) => (t, p),
            (Err(e), _) | (_, Err(e)) => {
                return Err(format!(
                    "cannot create virtual input devices on /dev/uinput: {e}\n  \
                     Touch/Pencil won't work. Run scripts/install.sh once (adds a udev rule), then re-plug."
                ))
            }
        };
        let out = output.to_string();
        std::thread::Builder::new()
            .name("input-map".into())
            .spawn(move || {
                for name in [TOUCH_NAME, PEN_NAME] {
                    if let Err(e) = map_to_output(name, &out) {
                        eprintln!("[host] warning: {e}");
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Input { touch, pen, tracking: [None; SLOTS], next_id: 1, pen_in_range: false })
    }

    pub fn touch(&mut self, points: &[TouchPoint]) {
        let mut ev = Vec::with_capacity(points.len() * 4 + 2);
        for p in points {
            let slot = p.slot as usize;
            if slot >= SLOTS {
                continue;
            }
            ev.push((EV_ABS, ABS_MT_SLOT, slot as i32));
            if p.down {
                if self.tracking[slot].is_none() {
                    self.tracking[slot] = Some(self.next_id);
                    ev.push((EV_ABS, ABS_MT_TRACKING_ID, self.next_id));
                    self.next_id = self.next_id % 65535 + 1;
                }
                ev.push((EV_ABS, ABS_MT_POSITION_X, p.x as i32));
                ev.push((EV_ABS, ABS_MT_POSITION_Y, p.y as i32));
            } else if self.tracking[slot].take().is_some() {
                ev.push((EV_ABS, ABS_MT_TRACKING_ID, -1));
            }
        }
        // Single-touch emulation (first active finger) for clients that want it.
        let any = self.tracking.iter().any(Option::is_some);
        ev.push((EV_KEY, BTN_TOUCH, any as i32));
        ev.push((EV_KEY, BTN_TOOL_FINGER, any as i32));
        if let Some(p) = points.iter().find(|p| p.down) {
            ev.push((EV_ABS, ABS_X, p.x as i32));
            ev.push((EV_ABS, ABS_Y, p.y as i32));
        }
        self.touch.emit(&ev);
    }

    pub fn pen(&mut self, p: &Pen) {
        if !p.in_range {
            if self.pen_in_range {
                // Proximity out: libinput ends the tool session.
                self.pen.emit(&[(EV_KEY, BTN_TOUCH, 0), (EV_ABS, ABS_PRESSURE, 0), (EV_KEY, BTN_TOOL_PEN, 0)]);
                self.pen_in_range = false;
            }
            return;
        }
        let pressure = if p.touching { (p.pressure as i32 * PRESSURE_MAX) / COORD_MAX as i32 } else { 0 };
        self.pen.emit(&[
            (EV_KEY, BTN_TOOL_PEN, 1),
            (EV_ABS, ABS_X, p.x as i32),
            (EV_ABS, ABS_Y, p.y as i32),
            (EV_ABS, ABS_PRESSURE, pressure),
            (EV_ABS, ABS_TILT_X, p.tilt_x as i32),
            (EV_ABS, ABS_TILT_Y, p.tilt_y as i32),
            (EV_KEY, BTN_TOUCH, p.touching as i32),
        ]);
        self.pen_in_range = true;
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // Lift everything so nothing stays "pressed" if the cable is pulled mid-stroke.
        let lift: Vec<TouchPoint> = (0..SLOTS as u8).map(|slot| TouchPoint { slot, down: false, x: 0, y: 0 }).collect();
        self.touch(&lift);
        self.pen(&Pen::default());
        // Closing the fds destroys the devices.
    }
}

/// Ask KWin to confine an absolute input device to one output. KWin needs a
/// moment to notice a new uinput device, so retry for a few seconds.
fn map_to_output(device_name: &str, output: &str) -> Result<(), String> {
    for _ in 0..30 {
        if let Some(path) = kwin_device_path(device_name) {
            let ok = Command::new("gdbus")
                .args(["call", "--session", "--dest", "org.kde.KWin", "--object-path", &path, "--method"])
                .args(["org.freedesktop.DBus.Properties.Set", "org.kde.KWin.InputDevice", "outputName"])
                .arg(format!("<'{output}'>"))
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            return if ok {
                eprintln!("[host] input: {device_name} mapped to {output}");
                Ok(())
            } else {
                Err(format!("could not map {device_name} to {output} via KWin D-Bus"))
            };
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("KWin never listed input device {device_name:?}"))
}

fn kwin_device_path(device_name: &str) -> Option<String> {
    let gdbus = |path: &str, args: &[&str]| -> Option<String> {
        let o = Command::new("gdbus")
            .args(["call", "--session", "--dest", "org.kde.KWin", "--object-path", path, "--method"])
            .args(args)
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let list = gdbus(
        "/org/kde/KWin/InputDevice",
        &["org.freedesktop.DBus.Properties.Get", "org.kde.KWin.InputDeviceManager", "devicesSysNames"],
    )?;
    for sys in parse_event_names(&list) {
        let path = format!("/org/kde/KWin/InputDevice/{sys}");
        let name = gdbus(&path, &["org.freedesktop.DBus.Properties.Get", "org.kde.KWin.InputDevice", "name"])?;
        if name.contains(&format!("'{device_name}'")) {
            return Some(path);
        }
    }
    None
}

/// "(<['event3', 'event20']>,)" -> ["event3", "event20"]
fn parse_event_names(s: &str) -> Vec<&str> {
    s.split('\'').filter(|t| t.starts_with("event") && t[5..].chars().all(|c| c.is_ascii_digit())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_layouts_match_kernel_abi() {
        assert_eq!(std::mem::size_of::<UinputSetup>(), 92);
        assert_eq!(std::mem::size_of::<UinputAbsSetup>(), 28);
    }

    #[test]
    fn parses_kwin_device_list() {
        assert_eq!(parse_event_names("(<['event3', 'event20', 'event7']>,)"), vec!["event3", "event20", "event7"]);
        assert!(parse_event_names("(<@as []>,)").is_empty());
    }
}
