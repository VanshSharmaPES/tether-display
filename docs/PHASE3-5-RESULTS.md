# Phases 3–5 — Video on the iPad, input, daily use

Measured 2026-12-07: iPad 7th gen (iPadOS 18.7.10, app v0.3.0) on the Lightning cable, host as a systemd user service, extend mode 1620×1215@60.

## Phase 3 — video on the iPad
- **Decode:** VideoToolbox (hardware), synchronous on the socket thread, `RealTime` on, no B-frames (no reordering).
  Annex-B → AVCC conversion; the session is rebuilt when SPS/PPS change. A keyframe is requested on any decode error.
- **Display:** decoded `CVPixelBuffer` (IOSurface, zero-copy) → `AVSampleBufferDisplayLayer` with `DisplayImmediately`.
  If the layer isn't ready it is flushed, so frames never queue on the iPad.
  A separate Metal path was **not built**: this one already lets us time decode, and the display hand-off measures 3–4 ms. Revisit only if the latency target is missed.
- **Overlay:** three-finger double tap. It shows encode + usb + decode + display = total, fps, Mbit/s, RTT and dropped frames, all clock-synced.

### Measured over the cable (60 fps `tether clock` on the iPad's monitor)
| Stage | Time |
|---|---|
| Encode (laptop) | 12–13 ms |
| USB (usbmux + cable) | 1.3–4.4 ms |
| Decode (iPad, VideoToolbox) | 8.6–9.5 ms |
| Display hand-off | 3.0–4.4 ms |
| **Laptop capture → iPad display layer** | **26–30 ms** (max 37–49 ms) |
| fps / dropped | 59–61 / 0 |

Not included: KWin's capture before our first timestamp (0–16.7 ms of 60 Hz pacing plus render) and the iPad's screen refresh (0–16.7 ms).
**Estimated glass-to-glass: ~35–55 ms.** That is under the 80 ms limit; the 50 ms target is met on average.
**The phone slow-motion measurement (`tether mode mirror eDP-1` + `tether clock`) has not been done yet.**

## Phase 4 — touch and Apple Pencil
- **iPad:** every finger gets a slot (0–9). The Pencil sends coalesced 240 Hz samples with force → pressure and altitude/azimuth → tilt.
  Fingers are ignored while the Pencil is down (palm rejection). Coordinates are normalized over the video's aspect-fit rect, so mirror mode's letterbox bars are handled.
- **Host:** two uinput devices, `tether Touch` (multitouch, protocol B) and `tether Pen` (pressure 0–4095, tilt ±90°).
  Both are pinned to the streamed output with KWin's D-Bus `outputName`, so KDE scaling and screen arrangement are KWin's job. Input is injected on the socket reader thread.
- **Verified without the iPad** (`scripts/test-input.sh`): finger and pen taps at the screen centre activate the window there, in **extend (Virtual-tether) and mirror (eDP-1)**.
- **Verified on the iPad by the user:** touch and Pencil work. Pressure in a drawing app was not separately confirmed.

## Phase 5 — daily use
- **Login service:** `~/.config/systemd/user/tether.service` (graphical-session.target). It waits for the iPad and reconnects when the app is reopened.
  Seen in the log: 2 app close/reopen cycles, reconnected 3–12 s after reopening.
- **Dropped link:** 3 s read/write timeouts end the session, which removes the virtual monitor. When the cable is out, usbmuxd exits and the host waits for it to return.
  **A physical unplug/replug with the service running has not been seen in the log yet.**
- **Clean shutdown:** stopping the process (SIGTERM or even SIGKILL) removes the virtual monitor (KWin) and the input devices (kernel). Verified in Phase 0/1.
- **Mode switch:** `tether mode extend` / `tether mode mirror eDP-1` rewrites `~/.config/tether/config` and restarts the service (unit-tested; not yet used live).
- **Settings:** `~/.config/tether/config`, with CLI flags taking precedence (unit-tested).
- **Install:** `scripts/install.sh` installs packages, the uinput udev rule, the binary, settings and the service. It was run by the user.
- **Resource use (service, streaming):** about 1.5% CPU averaged over its lifetime, **30 MB RSS**. Targets: < 15% CPU, < 150 MB.
- **Not done (outside the spec's "if cheap"):** tray icon.

## Known limits / possible next steps
- 2160×1620 is at the iGPU encoder's limit (it can drop to 30 fps). 1620×1215 is the default.
- The first frame after a still screen encodes slower (17–35 ms) while the GPU clocks back up.
- Display hand-off (3–4 ms) could shrink by caching the per-frame CMVideoFormatDescription.
- Re-sign the app every 7 days with iloader (next by 2026-12-14).
