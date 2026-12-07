# tether-display

Wired iPad second screen for Fedora KDE Plasma (Wayland). Low resource use, low latency, cable only.

**Status: Phase 2 of 5.** The host streams over the Lightning cable (usbmux). The iPad app connects and shows a test pattern with live link stats.
Video decoding on the iPad is Phase 3.

Docs: `docs/PHASE0-FINDINGS.md` (design decisions) · `docs/PHASE1-RESULTS.md` (host measurements) · `docs/PHASE2-RESULTS.md` (over the cable) ·
**`docs/SIDELOAD.md` (install the iPad app from Linux with a free Apple ID)**

## Layout
| Path | What |
|---|---|
| `host/` | `tether`: KWin virtual monitor / mirror → VAAPI H.264 → client |
| `proto/` | wire protocol shared with the receiver (and mirrored in Swift on the iPad) |
| `recv/` | `tether-recv`: Linux stand-in for the iPad app, with per-stage latency stats |
| `ios/` | iPad app (Swift/UIKit). `project.yml` is the XcodeGen spec; `TetherCore/` holds the protocol and its tests |
| `.github/workflows/ios.yml` | builds the unsigned `tether.ipa` on a macOS runner |
| `scripts/` | measurement helpers, `fetch-ipa.sh` |

## Build (Fedora 44)
```sh
sudo dnf install rust cargo gstreamer1-devel gstreamer1-plugins-base-devel \
                 mesa-va-drivers-freeworld   # RPM Fusion: H.264 encode on AMD
rm -f ~/.cache/gstreamer-1.0/registry.*.bin  # so GStreamer sees the new VA driver
cargo build --release
```

## Try it
```sh
target/release/tether --extend             # iPad over the cable (default): new 2160x1620 monitor
target/release/tether --mirror eDP-1       # or mirror the laptop panel
target/release/tether --help

# Without the iPad: Linux test receiver over localhost TCP (two terminals)
target/release/tether-recv
target/release/tether --connect 127.0.0.1:27183 --extend
```

## Measure
```sh
scripts/with-clock.sh eDP-1 scripts/measure.sh 20 --mirror eDP-1
scripts/with-clock.sh Virtual-tether scripts/measure.sh 20 --extend
scripts/g2g-screenshot.sh                  # glass-to-glass via screenshots
target/release/tether clock                # ms clock for the phone slow-motion test
```

## License
MIT (see `LICENSE`). `host/protocols/zkde-screencast-unstable-v1.xml` is from KDE's plasma-wayland-protocols (LGPL-2.1-or-later).
