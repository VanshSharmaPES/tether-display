#!/usr/bin/env bash
# Screenshot-based latency check on the laptop alone (no camera needed).
#
# Shows `tether clock` and a small tether-recv preview of the mirrored laptop
# screen side by side, then takes full-screen screenshots. Each screenshot
# freezes the live clock and its copy (captured -> encoded -> sent -> decoded ->
# drawn) in the same composited frame: the difference between the two readings
# is the pipeline latency, minus scanout (which is identical for both).
#
#   scripts/g2g-screenshot.sh [OUTPUT] [RECEIVER-SINK]   (default eDP-1 waylandsink)
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
out=${1:-eDP-1}
sink=${2:-waylandsink}
dir=${XDG_CACHE_HOME:-$HOME/.cache}/tether-g2g
mkdir -p "$dir"; rm -f "$dir"/shot*.png

target/release/tether clock >/dev/null 2>&1 & c=$!
sleep 1
target/release/tether-recv --window 960x540 --sink "$sink" --seconds 12 2>"$dir/recv.log" & r=$!
sleep 0.3
target/release/tether --connect 127.0.0.1:27183 --mirror "$out" 2>"$dir/host.log" & h=$!
trap 'kill $c $h 2>/dev/null || true' EXIT
sleep 1.5
# Clock top-left, preview bottom-right, so the clock's copy inside the
# preview (top-left of the preview) is not covered by anything.
place_window $c "$out" 30 60
place_window $r "$out" 700 380
sleep 3
for i in 1 2 3 4 5; do spectacle -b -n -f -o "$dir/shot$i.png" 2>/dev/null; sleep 0.7; done
wait $r
echo "screenshots: $dir/shot1.png .. shot5.png (compare the big clock with its copy in the preview)"
