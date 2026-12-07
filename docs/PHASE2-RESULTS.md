# Phase 2 — usbmux transport + iPad app

Measured 2026-12-07: iPad 7th gen (iPadOS 18.7.10) on the Lightning cable, host in extend mode, `tether clock` animating on the iPad's virtual monitor.
The app doesn't decode video yet (Phase 3), so "total" here ends when the iPad **receives** a frame.

## What works
- **usbmux client** (`host/src/usbmux.rs`): `ListDevices` (USB only, Wi-Fi sync ignored) and `Connect`. It is the host's default transport.
  `tether probe [PORT]` is for troubleshooting.
- **iPad app** (`ios/`): listens on 127.0.0.1:27183 (loopback only, no Local Network prompt). It shows *Waiting for laptop…* / *Connected* / *Error: …*,
  a test pattern, and live stats. It keeps the screen awake while connected, hides the status bar and home indicator, and is landscape only.
- **Clock sync over USB** and per-second stats sent back to the host log.
- **Reconnect:** stopping and starting the host → the app accepts the new connection by itself. The virtual monitor is removed when the host stops.
- **CI:** `.github/workflows/ios.yml` runs the TetherCore tests (5, the same byte vectors as Rust) and builds an unsigned 61 KB arm64 `tether.ipa`.
- **Sideload:** installed with iloader 2.4.3 and a free Apple ID (`docs/SIDELOAD.md`).

## Measurements over the cable
| Mode | fps | Bitrate | Encode | USB transfer | Capture → iPad received |
|---|---|---|---|---|---|
| Extend 1620×1215 | **60** | ~20 Mbit/s | 9.5 ms | **1.8–2.6 ms** | **~12 ms** |
| Extend 2160×1620, good periods | 60 | ~18 Mbit/s | 16 ms | ~2.2 ms | ~18 ms |
| Extend 2160×1620, bad periods | **30** | ~10 Mbit/s | 32 ms | 2.2 ms | ~35 ms |
| Idle (static screen) | 1 | <0.2 Mbit/s | 17–35 ms | 0.8–1.8 ms | — |

## Findings
- **USB is not the bottleneck:** ~2 ms per frame at 20 Mbit/s, ~187 Mbit/s available (Phase 0).
- **2160×1620 sits on the encoder's limit.** It needs ~16 ms per frame against a 16.7 ms budget. For minutes at a time it fell into a steady 30 fps with 32 ms "encode",
  then recovered by itself. It wasn't caused by the power profile, and USB was idle. 1620×1215 (9.5 ms) never wavered.
  Options in Phase 3: make 1620×1215 the default, cap 2160×1620 at 30 fps, or keep investigating GPU clock behaviour.
- **First frame after idle is slow** (17–35 ms encode at 1 fps vs ~10 ms at 60 fps). The GPU and video engine clock down between sparse frames.
  This is felt when you start moving something on a still screen. Investigate in Phase 3.
- **iloader's "Import IPA" didn't open a file picker** on KDE Wayland. Running it under XWayland fixed it (`GDK_BACKEND=x11 iloader`); added to SIDELOAD.md.
- iloader turns on *Wi-Fi debugging* on the iPad when it connects. tether ignores non-USB devices, so it never streams over Wi-Fi.
