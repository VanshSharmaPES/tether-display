# Shared helpers for the test scripts (sourced, not run).

# place_window PID OUTPUT X Y
# Move the window owned by PID onto OUTPUT and to logical position X,Y inside
# it (X < 0 keeps the position). Uses a throwaway KWin script over D-Bus.
place_window() {
  local pid=$1 out=$2 x=$3 y=$4 js id
  js=$(mktemp --suffix=.js)
  cat >"$js" <<JS
const out = workspace.screens.find(s => s.name === "$out");
for (const w of workspace.windowList()) {
  if (w.pid !== $pid || !out) continue;
  if (w.output !== out) workspace.sendClientToScreen(w, out);
  if ($x >= 0) {
    const g = w.frameGeometry;
    w.frameGeometry = { x: out.geometry.x + $x, y: out.geometry.y + $y, width: g.width, height: g.height };
  }
}
JS
  id=$(gdbus call --session --dest org.kde.KWin --object-path /Scripting \
        --method org.kde.kwin.Scripting.loadScript "$js" "tether-place-$pid" | grep -o '[0-9]\+')
  gdbus call --session --dest org.kde.KWin --object-path "/Scripting/Script$id" --method org.kde.kwin.Script.run >/dev/null
  sleep 0.2
  gdbus call --session --dest org.kde.KWin --object-path /Scripting \
        --method org.kde.kwin.Scripting.unloadScript "tether-place-$pid" >/dev/null
  rm -f "$js"
}

# wait_output NAME: wait up to 10 s for a KWin output to exist.
wait_output() {
  for _ in $(seq 50); do
    kscreen-doctor -o 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | grep -q "Output: [0-9]* $1 " && return 0
    sleep 0.2
  done
  echo "output $1 did not appear" >&2; return 1
}

# cursor_pos: print KWin's pointer position in logical coordinates ("x,y").
cursor_pos() {
  local js id tag="TETHERCUR$$"
  js=$(mktemp --suffix=.js)
  echo "console.warn(\"$tag \" + workspace.cursorPos.x + \",\" + workspace.cursorPos.y);" >"$js"
  id=$(gdbus call --session --dest org.kde.KWin --object-path /Scripting \
        --method org.kde.kwin.Scripting.loadScript "$js" "$tag" | grep -o '[0-9]\+')
  gdbus call --session --dest org.kde.KWin --object-path "/Scripting/Script$id" --method org.kde.kwin.Script.run >/dev/null
  sleep 0.3
  gdbus call --session --dest org.kde.KWin --object-path /Scripting --method org.kde.kwin.Scripting.unloadScript "$tag" >/dev/null
  rm -f "$js"
  journalctl --user --since "-10 s" --no-pager 2>/dev/null | grep -o "$tag .*" | tail -1 | cut -d" " -f2
}

# active_window: caption of the focused window.
active_window() {
  local js id tag="TETHERACT$$"
  js=$(mktemp --suffix=.js)
  echo "console.warn(\"$tag \" + (workspace.activeWindow ? workspace.activeWindow.caption : \"none\"));" >"$js"
  id=$(gdbus call --session --dest org.kde.KWin --object-path /Scripting \
        --method org.kde.kwin.Scripting.loadScript "$js" "$tag" | grep -o '[0-9]\+')
  gdbus call --session --dest org.kde.KWin --object-path "/Scripting/Script$id" --method org.kde.kwin.Script.run >/dev/null
  sleep 0.3
  gdbus call --session --dest org.kde.KWin --object-path /Scripting --method org.kde.kwin.Scripting.unloadScript "$tag" >/dev/null
  rm -f "$js"
  journalctl --user --since "-10 s" --no-pager 2>/dev/null | grep -o "$tag .*" | tail -1 | cut -d" " -f2-
}
