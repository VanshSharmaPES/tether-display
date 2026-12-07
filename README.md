# tether-display

Turn an iPad into a wired second screen for Fedora KDE Plasma (Wayland). It is light on resources, low latency, and works over the cable only.

- **Extend:** the iPad appears in KDE as a real monitor (`Virtual-tether`) that you arrange in System Settings → Display.
- **Mirror:** the iPad shows an existing screen.
- **Input:** finger touch and Apple Pencil (with pressure and tilt) act on the iPad's screen.
- **Hands-off:** a login service waits for the iPad, connects when you open the app, and cleans up when the cable is pulled.

How it works: KWin creates the virtual monitor → PipeWire DMA-BUF → VAAPI H.264 on the Ryzen iGPU (zero-copy) → usbmuxd over Lightning →
VideoToolbox on the iPad. Touch and Pencil travel back over the same cable into virtual uinput devices that KWin pins to the iPad's screen.

## Install
**Laptop** (Fedora 44 KDE, RPM Fusion free enabled):
```sh
scripts/install.sh        # packages, udev rule, build, ~/.local/bin/tether, login service
```
**iPad:** follow [docs/SIDELOAD.md](docs/SIDELOAD.md). It uses a free Apple ID and iloader from Linux, and needs a re-install every 7 days.

## Daily use
1. Open **tether** on the iPad. It shows *Waiting for laptop…*.
2. Plug in the cable. The iPad becomes a monitor within a second or two.
3. Unplug when done; the virtual monitor disappears. Plug back in and it reconnects by itself.

```sh
tether mode extend                 # iPad = extra monitor (default)
tether mode mirror eDP-1           # iPad = copy of the laptop panel
journalctl --user -u tether -f     # live log with fps/latency
```
Settings live in `~/.config/tether/config` (see `packaging/config.example`): resolution (`res = 1620x1215` by default; `2160x1620` is sharpest), bitrate, mode.
On the iPad, **three-finger double tap** toggles the latency overlay.

First time in extend mode, set the iPad's scale in **System Settings → Display**. 150% suits the 1620×1215 default. KDE remembers it.

## Troubleshooting
| Symptom | Fix |
|---|---|
| iPad stuck on *Waiting for laptop…* | `tether probe`. "refused" = the app isn't in the foreground. "no iPad" = unlock it, tap Trust, check the cable. Check `systemctl --user status tether`. |
| Log says `vah264enc not found` | `sudo dnf install mesa-va-drivers-freeworld && rm -f ~/.cache/gstreamer-1.0/registry.*.bin` |
| iPad shows the laptop screen in extend mode | A saved KDE layout set the iPad to mirror. tether switches it back automatically; if not: System Settings → Display → Virtual-tether → turn off mirroring. |
| Touch/Pencil do nothing | The log says "cannot create virtual input devices": run `scripts/install.sh` (udev rule) and re-plug. |
| Touch lands on the wrong screen | `scripts/test-input.sh` checks the mapping without the iPad. |
| Stutter at 2160×1620 | That resolution is at the iGPU encoder's limit. Use the default 1620×1215 (`res = 1620x1215`). |
| App won't open ("Untrusted Developer" / expired) | Re-sign with iloader (docs/SIDELOAD.md, weekly). |

## Development
| Path | What |
|---|---|
| `host/` | `tether`: KWin screencast, GStreamer/VAAPI pipeline, usbmux, uinput input, session |
| `proto/` | wire protocol (mirrored in Swift: `ios/TetherCore`) |
| `recv/` | `tether-recv`: Linux stand-in for the iPad, with per-stage latency stats and fake input |
| `ios/` | iPad app (Swift/UIKit). `project.yml` is the XcodeGen spec; CI builds the unsigned `.ipa` |
| `scripts/` | `install.sh`, `fetch-ipa.sh`, `measure.sh`, `g2g-screenshot.sh`, `test-input.sh` |

```sh
cargo test --release                                   # Rust unit tests
target/release/tether-recv & target/release/tether --connect 127.0.0.1:27183   # without the iPad
scripts/with-clock.sh Virtual-tether scripts/measure.sh 20 --extend          # latency / CPU / RSS
```
Design notes and measurements: `docs/PHASE0-FINDINGS.md`, `docs/PHASE1-RESULTS.md`, `docs/PHASE2-RESULTS.md`, `docs/PHASE3-5-RESULTS.md`.

## License
MIT (see `LICENSE`). `host/protocols/zkde-screencast-unstable-v1.xml` is from KDE's plasma-wayland-protocols (LGPL-2.1-or-later).
