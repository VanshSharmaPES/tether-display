#!/usr/bin/env bash
# Check that iPad input lands on the right spot, without the iPad.
#
# Puts the `tether clock` window on the target screen, focuses another window,
# then has tether-recv (pretending to be the iPad) tap the clock window's
# centre with a finger and then with the Pencil. If the clock window becomes
# the active window, the tap landed where it should. Only our own test window
# is ever tapped.
#
#   scripts/test-input.sh               extend mode (Virtual-tether)
#   scripts/test-input.sh eDP-1         mirror mode on eDP-1
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
R=target/release
log=$(mktemp -d)
mirror=${1:-}
if [[ -n $mirror ]]; then out=$mirror; args=(--mirror "$mirror"); else out=Virtual-tether; args=(--extend); fi

other=$(kscreen-doctor -o | sed 's/\x1b\[[0-9;]*m//g' | awk '/^Output:/{print $3}' | grep -vx "$out" | grep -v '^Virtual-' | head -1 || true)

for kind in tap tap-pen; do
  TETHER_FAKE_DELAY_MS=6000 "$R/tether-recv" --headless --seconds 9 --fake-$kind 0.5,0.5 2>"$log/recv.log" & rpid=$!
  sleep 0.3
  "$R/tether" --connect 127.0.0.1:27183 "${args[@]}" 2>"$log/host.log" & hpid=$!
  wait_output "$out"
  "$R/tether" clock >/dev/null 2>&1 & cpid=$!
  sleep 1
  # Clock window (720x180 px + title bar) centred on the target output.
  info=$(kscreen-doctor -o | sed 's/\x1b\[[0-9;]*m//g' | grep -A14 "Output: [0-9]* $out ")
  read -r gx gy gw gh <<<"$(echo "$info" | grep Geometry | sed 's/.*Geometry: //' | tr ',x' '  ')"
  scale=$(echo "$info" | grep "Scale:" | awk '{print $2}')
  ww=$(awk -v s="$scale" 'BEGIN{printf "%d", 720/s}'); wh=$(awk -v s="$scale" 'BEGIN{printf "%d", 210/s}')
  place_window $cpid "$out" $(( gw/2 - ww/2 )) $(( gh/2 - wh/2 ))
  # Decoy: a second clock on another screen; new windows get focus, so it ends up active.
  "$R/tether" clock >/dev/null 2>&1 & dpid=$!
  sleep 1
  if [[ -n $other ]]; then place_window $dpid "$other" 20 20; else place_window $dpid "$out" 20 20; fi
  for _ in $(seq 80); do grep -q "fake .* tap" "$log/recv.log" && break; sleep 0.1; done
  sleep 0.6
  js=$(mktemp --suffix=.js)
  echo "const a = workspace.activeWindow; console.warn('TETHERPID ' + (a ? a.pid : 0));" >"$js"
  id=$(gdbus call --session --dest org.kde.KWin --object-path /Scripting --method org.kde.kwin.Scripting.loadScript "$js" tpid | grep -o '[0-9]\+')
  gdbus call --session --dest org.kde.KWin --object-path "/Scripting/Script$id" --method org.kde.kwin.Script.run >/dev/null; sleep 0.3
  gdbus call --session --dest org.kde.KWin --object-path /Scripting --method org.kde.kwin.Scripting.unloadScript tpid >/dev/null; rm -f "$js"
  apid=$(journalctl --user --since "-5 s" --no-pager | grep -o "TETHERPID [0-9]*" | tail -1 | cut -d" " -f2)
  if [[ $apid == "$cpid" ]]; then res="PASS: the tap activated the clock window at the centre of $out"
  elif [[ $apid == "$dpid" ]]; then res="FAIL: decoy still active (tap missed or not delivered)"
  else res="FAIL: some other window ($apid) is active"; fi
  printf "%-8s %s\n" "$kind" "$res"
  kill $cpid $dpid $hpid $rpid 2>/dev/null || true
  wait $cpid $dpid $hpid $rpid 2>/dev/null || true
  sleep 0.5
done
grep -E "warning|error" "$log/host.log" || true
