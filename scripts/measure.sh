#!/usr/bin/env bash
# Measure the host pipeline end to end on localhost.
#
#   scripts/measure.sh SECONDS [tether options...]
#   e.g. scripts/measure.sh 20 --mirror eDP-1
#        scripts/measure.sh 20 --extend --res 1620x1215
#
# Runs tether-recv (headless decode) and tether, then prints the receiver's
# latency summary and the host's CPU (% of one core) and memory (RSS).
# Put something animated on the captured screen first (e.g. `tether clock`),
# otherwise KWin sends almost no frames: it only sends frames when something changes.
set -euo pipefail
cd "$(dirname "$0")/.."
secs=${1:?usage: measure.sh SECONDS [tether options]}; shift
bin=target/release
log=$(mktemp -d)

"$bin/tether-recv" --headless --seconds "$secs" 2>"$log/recv.log" &
rpid=$!
sleep 0.3
"$bin/tether" --connect 127.0.0.1:27183 "$@" 2>"$log/host.log" &
hpid=$!

clk=$(getconf CLK_TCK)
cpu() { awk '{print $14+$15}' "/proc/$1/stat"; }
sleep 3                               # skip startup (GStreamer/VA init, first IDR)
t0=$(date +%s.%N); c0=$(cpu $hpid)
rss_max=0
while kill -0 $rpid 2>/dev/null; do
  rss=$(awk '/VmRSS/{print $2}' /proc/$hpid/status 2>/dev/null || echo 0)
  (( rss > rss_max )) && rss_max=$rss
  t1=$(date +%s.%N); c1=$(cpu $hpid)
  sleep 0.5
done
kill $hpid 2>/dev/null; wait $hpid 2>/dev/null || true

echo "== host log (last 5 lines)"; tail -5 "$log/host.log"
echo "== receiver"; grep -E "config|summary|stage|^\[recv\] (encode|queue|transfer|decode|display|total)" "$log/recv.log"
awk -v c0="$c0" -v c1="$c1" -v t0="$t0" -v t1="$t1" -v clk="$clk" -v rss="$rss_max" 'BEGIN{
  printf "== host process: CPU %.1f%% of one core over %.1f s, max RSS %.1f MB\n", (c1-c0)/clk/(t1-t0)*100, t1-t0, rss/1024 }'
echo "(full logs in $log)"
