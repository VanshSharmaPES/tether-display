# Phase 0 — Feasibility findings (tether-display)

Checked on 2026-12-07 on the actual laptop. "Verified" = run or read from source on this machine / for this exact version.

## Machine
| Item | Version |
|---|---|
| OS / kernel | Fedora 44, 7.2.15-200.fc44 |
| Plasma / KWin | 6.8.4 (Wayland), Qt 6.11.2 |
| xdg-desktop-portal / -kde | 1.22.1 / 6.8.4 |
| PipeWire / WirePlumber | 1.6.12 / 0.5.19 |
| Mesa | 26.2.8 (stock Fedora) |
| GStreamer | 1.28.9 (good, bad-free, bad-freeworld, ugly, pipewire-gstreamer) |
| FFmpeg | 8.1.3 (RPM Fusion) |
| NVIDIA driver | 620.73.04 |
| usbmuxd / libimobiledevice | 1.1.1^20251205git / 1.4.0 |
| RAM | 7.2 GB total, ~1.9 GB available at idle desktop |

KWin composites on the **AMD iGPU** (`OpenGL renderer: radeonsi, renoir`). Laptop panel: eDP-1 1920×1080@144, scale 1.25.

## 1. Virtual monitor + capture — PICKED: KWin `zkde_screencast_unstable_v1` directly
- Portal ScreenCast v6 advertises `AvailableSourceTypes = 7` (MONITOR|WINDOW|VIRTUAL) — VIRTUAL **works**, but
  xdg-desktop-portal-kde 6.8.4 only offers a fixed preset list in the dialog (`PipeWireDelegate.qml`):
  no 2160×1620 or 1620×1215; the only 4:3 entries are 1600×1200 and 1024×768. Scale is fixed at 1. → **rejected as primary.**
- KWin 6.8.4 restricts `zkde_screencast_unstable_v1` **only for sandboxed clients** (`src/wayland_server.cpp`, `allowInterface`).
  A native host binary may call `stream_virtual_output` with any size and scale. No permission dialog.
- **Verified live** (via the installed `krfb-virtualmonitor`, which uses this protocol):
  - `Virtual-<name>` output created at **2160×1620@60** (KWin hard-codes 60 Hz for virtual outputs, `drm_virtual_output.cpp:29`).
  - Removed on normal exit **and on SIGKILL** (KWin removes the output when the stream resource dies, `screencastmanager.cpp:87`) → no ghost monitor on crash.
  - Output UUID is stable for the same name → KScreen remembers its position and scale (e.g. 200%).
- Mirror mode: the same protocol's `stream_output` on an existing `wl_output` (one code path, no dialog).
- Risk: it is a KDE-private "unstable" protocol. If a future Plasma restricts it, the fallback is the portal (VIRTUAL at 1600×1200 + `persist_mode=2` restore token).

## 2. Encoder — PICKED: VAAPI H.264 on the Vega iGPU (verified)
- Stock Mesa: `vainfo` on renderD128 listed **no H.264 entrypoints at all** (encode and decode are patent-stripped).
- Installed `mesa-va-drivers-freeworld 26.2.8` (RPM Fusion). libva loads it from `/usr/lib64/dri-freeworld/`. Now available:
  H.264 ConstrainedBaseline/Main/High `EncSlice`, plus HEVC. GStreamer `vah264enc` appeared after clearing `~/.cache/gstreamer-1.0/registry.*.bin`.
  The install script must also clear that cache.
- `vah264enc` (1.28.9) exposes `b-frames`, `ref-frames`, `rate-control=cbr`, `cpb-size`, `key-int-max`, `target-usage`, `num-slices`, `aud`. It has **no intra-refresh**, so we use rare IDRs (on connect / on request).
  In live mode it adds **zero output delay** (`gstvah264enc.c:1605`; non-live adds 4 frames).
- **Measured** (live 60 fps moving test pattern, CBR 20 Mbps, b-frames=0, ref-frames=1, per-frame latency from the GStreamer latency tracer):

  | Resolution | target-usage | Encode avg / max |
  |---|---|---|
  | 2160×1620 | 4 (balanced) | 31.9 / 35.2 ms ✗ (can't keep 60 fps) |
  | 2160×1620 | 7 (speed) | **15.7 / 17.5 ms** |
  | 1620×1215 | 7 (speed) | **9.2 / 11.5 ms** |

  Encode cost scales with pixel count. At 2160×1620 the VCN block keeps up with 60 fps, with little headroom (~77 fps max on a static frame).
  Encode is the largest single item in the latency budget, so 1620×1215 is the latency-first option. Real DMA-BUF capture numbers come in Phase 1.
- NVENC works (`nvh264enc`, `h264_nvenc`), but frames live on the AMD GPU. Using NVENC means a ~14 MB/frame cross-GPU copy (~840 MB/s at 60 fps) → not chosen. It stays as a measured comparison in Phase 1 only if VAAPI misses the targets.
- CPU fallback available: `x264enc` (gst-plugins-ugly).
- Side finding (out of scope): `kwin_wayland` holds the RTX 3050 open, so the dGPU sits in P0 drawing ~10 W even at idle.

## 3. Host stack — PICKED: Rust + GStreamer
`pipewiresrc` (from pipewire-gstreamer 1.6.12) handles PipeWire format and DMA-BUF modifier negotiation, and `vah264enc` (gst va plugin, 1.28.9) imports DMA-BUF on the same GPU
with zero copy. FFmpeg has no PipeWire input, so we would hand-write PipeWire + DMA-BUF import + hwmap. The Wayland protocol is done in pure Rust (`wayland-client`), so there is no C Wayland dependency.
Build deps to install in Phase 1: `rust cargo gstreamer1-devel gstreamer1-plugins-base-devel` (Rust 1.100 in F44 repos).

## 4. Transport — PICKED: own small usbmux client in Rust
- Plist protocol over `/var/run/usbmuxd`: `Listen` (attach/detach events) + `Connect` (DeviceID, port). About 200 lines, with no C FFI to libusbmuxd.
- Fedora specifics (verified in `39-usbmuxd.rules`): usbmuxd is **started by udev when an Apple device is plugged in** and **exits when the last one is removed**,
  so the socket disappears when the cable is out. The host must treat "no socket" as "waiting for iPad" and watch for it to reappear.
- **Verified:** iPad7,11 (iPad 7th gen), **iPadOS 18.7.10**, paired (`idevicepair validate` = SUCCESS), socket `/run/usbmuxd` mode 0666 (no group needed).
- **Measured bandwidth:** 64 MiB AFC upload over usbmux = **23.4 MB/s (~187 Mbit/s)**, including the iPad's flash writes. That is ~9× the 20 Mbit/s video budget.
  At 20 Mbit/s a typical P-frame (~42 KB) is ~2 ms on the wire. An IDR (~200–300 KB) is ~10 ms, which is why IDRs stay rare.

### Rough latency budget (estimate, to be measured in Phases 1–3)
Capture 0–16 ms (compositor frame timing) + encode 16 ms (9 at 1620×1215) + USB ~2 ms + A10 decode ~5–8 ms (unverified) + present 8–17 ms ≈ **35–60 ms**.
That is within the 80 ms limit. The 50 ms target is plausible but not guaranteed at full resolution.

## 5. Input — PICKED: uinput for both pen and touch, mapped via KWin D-Bus
- `/dev/uinput` already has a `uaccess` ACL for your user (from KDE Connect's `40-kdeconnect-uinput.rules`). We will ship our own one-line rule so it doesn't depend on KDE Connect.
- **Verified live:** a uinput pen (ABS_X/Y/PRESSURE/TILT, BTN_TOOL_PEN) shows as `tabletTool=true`, and a uinput MT touchscreen shows as `touch=true`.
  `org.kde.KWin.InputDevice.outputName` is writable over D-Bus without root, so each device can be pinned to the iPad's output.
- RemoteDesktop portal (v2, device types 7) not used: in portal-kde 6.8.4, `NotifyTouchDown` ignores the stream argument and uses global coordinates (`remotedesktop.cpp:476`).
  It also needs a dialog and has no pressure. uinput gives one uniform path for touch and pen.

## 6. Sideloading from Linux (no Mac) — PICKED: iloader → SideStore (unverified until Phase 2)
- **iloader** (nab138/iloader, official SideStore installer for Linux, ships a Fedora RPM): installs SideStore plus its pairing file over USB with a free Apple ID.
  SideStore then refreshes the 7-day signature on the iPad itself, using the free LocalDevVPN App Store app. Requires iPadOS ≥ 15 and a device passcode.
- Backup: **Impactor** (khcrysalis, Flathub `dev.khcrysalis.PlumeImpactor`) signs and installs our .ipa directly from Linux.
- Rejected: AltServer-Linux (no release since ~2022, open issues unanswered).
- Slots: SideStore + tether-display = 2 of the 3 free-account app slots. Recommend a spare Apple ID, because these tools log in through Apple's servers (and an anisette server).

## 7. CI
GitHub Actions `macos` standard runners are free for public repos. Things that would break $0: making the repo private (macOS minutes bill at 10×), or using larger runners.
gh is logged in as `VanshSharmaPES` with git identity set.

## Status
All Phase 0 checks are done. No blockers. Not verified until later phases: the sideload tools (Phase 2) and A10 decode/present latency (Phase 3).
Before Phase 1: `sudo dnf install rust cargo gstreamer1-devel gstreamer1-plugins-base-devel`.
