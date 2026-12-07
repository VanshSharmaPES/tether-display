#!/usr/bin/env bash
# Run a command while the `tether clock` window animates on OUTPUT.
#
#   scripts/with-clock.sh OUTPUT COMMAND...
#   e.g. scripts/with-clock.sh eDP-1          scripts/measure.sh 20 --mirror eDP-1
#        scripts/with-clock.sh Virtual-tether scripts/measure.sh 20 --extend
#
# The window is moved with a throwaway KWin script once OUTPUT exists (a
# virtual output only appears after tether connects).
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
output=${1:?usage: with-clock.sh OUTPUT COMMAND...}; shift

target/release/tether clock >/dev/null 2>&1 &
kpid=$!
trap 'kill $kpid 2>/dev/null || true' EXIT
sleep 1.5

"$@" &
cmd=$!

wait_output "$output" && place_window $kpid "$output" 40 60
wait $cmd
