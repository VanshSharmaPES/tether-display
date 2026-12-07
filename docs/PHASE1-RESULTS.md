# Phase 1 — Host pipeline results

Measured 2026-12-07 on the HP Victus (Fedora 44, Plasma 6.8.4, VAAPI on the Vega iGPU), host → Linux test receiver over localhost TCP.

## What works
- **Extend mode:** `tether --extend` creates `Virtual-tether` (2160×1620@60, or `--res 1620x1215`) through KWin's screencast protocol. There is no dialog.
  KDE remembers its position and scale.
- **Mirror mode:** `tether --mirror eDP-1` streams an existing output. The 144 Hz panel is capped to 60 fps through PipeWire `max-framerate`.
- **Pipeline:** PipeWire DMA-BUF → `vapostproc` (to NV12) → `vah264enc` → `h264parse` → appsink. There are no queues and no CPU copies.
- **Session lifecycle:** the virtual monitor exists only while a client is connected. Verified: removed on client disconnect,
  host stop, SIGKILL (Phase 0), and re-created on reconnect.
- **Damage-aware:** a static screen sends ~1 fps (only the 1 s keepalive). In extend mode that costs **0.2% CPU**.
- **No video queueing:** a single "newest frame wins" slot. A dropped frame also drops dependent P-frames and requests an IDR (unit-tested).
- **Clock sync:** NTP-style ping/pong with a lowest-RTT filter, so per-stage latency is computed in one clock.
- **Bitstream:** 10 s of stream decoded by FFmpeg with zero errors.
- **Fallbacks:** `--no-dmabuf` and `--encoder x264` both work (resource cost below).
- **Unit tests:** 14 (framing, clock sync, frame slot, PTS mapping, pipeline settings, KScreen parsing).

## Measurements (20 s runs, clock animating on the captured screen, capped VBR ≤ 20 Mbit/s)
Stages: *encode* = frame left PipeWire → encoded (includes conversion, 0.3 ms). *Total* = left PipeWire → handed to the video sink.
Receiver decode is single-threaded software `avdec_h264`. The iPad uses its hardware decoder instead.

| Mode | Encode p50 / p95 | Transfer | Decode (sw) | Total p50 / p95 | Host CPU | Host RSS |
|---|---|---|---|---|---|---|
| Mirror eDP-1 1920×1080 | 10.6 / 20.2 ms | 0.1 ms | 2.4 ms | 13.1 / 23.8 ms | 4.6% | 68 MB |
| Extend 2160×1620 | 16.6 / 17.2 ms | 0.1 ms | 9.7 ms | 26.5 / 31.3 ms | 5.0% | 70 MB |
| Extend 1620×1215 | 10.4 / 19.1 ms | 0.1 ms | 7.3 ms | 18.5 / 27.1 ms | 4.5% | 69 MB |
| Extend 2160×1620, idle | — | — | — | — | **0.2%** | 68 MB |
| Mirror, `--no-dmabuf` | | | | 16.5 / 18.0 ms | 17% | 70 MB |
| Mirror, `--encoder x264` | | | | 13.6 / 15.7 ms | 147% | 53 MB |

Targets: CPU < 15% ✅ (4–5%), RSS < 150 MB ✅ (~70 MB).

### Glass-to-glass on the laptop (screenshot method, `scripts/g2g-screenshot.sh`)
The live `tether clock` and its copy in a receiver preview window are frozen in the same screenshot. The difference covers everything:
the app draws → KWin composites → capture → encode → decode → preview window → KWin composites.
- With `waylandsink`: **~33 ms** (readings 25, 33, 33, 33, 34, 34 ms).
- With `autovideosink`: ~60 ms. That sink adds ~27 ms of display buffering, so the receiver now defaults to `waylandsink`.

That leaves roughly 15–20 ms for the iPad side (USB ≈ 1–2 ms, VideoToolbox decode, display) within the 50 ms target. Phase 3 measures this.

## Findings worth remembering
- **KDE saved layouts can turn extend into mirror.** KWin had a saved layout for "eDP-1 + Virtual-tether" with mirroring on.
  The iPad would show the laptop screen and stream 60 fps even when idle. The host now checks with `kscreen-doctor` and turns mirroring off
  for its own output only (`host/src/display.rs`).
- **Encoder floor ~10 ms per frame** even for tiny changes. It reaches ~16 ms at 2160×1620 with whole-frame detail. Conversion is only 0.3 ms.
  1620×1215 is the latency-first option.
- **vah264enc rebases timestamps** (`min_pts` = 1000 h). Capture-time matching inverts that (`pipeline.rs`).
- **KWin 6.8.4's PipeWire timestamps are stream-relative**, not CLOCK_MONOTONIC. So KWin's own capture delay can't be read from them.
  By source reading it is 0–16.7 ms of 60 Hz pacing plus render time. It is covered by the screenshot loop above.
- **Capped VBR vs CBR:** same latency, but a mostly static desktop drops from 20 to ~0.6 Mbit/s (less USB time, less power).
  A gradient wallpaper still pushes VBR close to the 20 Mbit/s cap. That is fine for USB (~1.8 ms per frame); tune in Phase 3 if needed.
- **Konsole is useless as a latency clock** (repaints about every 40 ms), so `tether clock` renders with GStreamer at 120 fps.

## Not done / next
- usbmux transport and the iPad app (Phase 2).
- Encoder tuning (bitrate on gradients, 10 ms floor) only if Phase 3's real glass-to-glass number needs it.
- `rustfmt` / `clippy` aren't installed (`sudo dnf install rustfmt clippy` to enable).
