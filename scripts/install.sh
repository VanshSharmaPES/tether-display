#!/usr/bin/env bash
# One-command setup for tether on Fedora KDE Plasma. Run as your normal user;
# it asks for sudo only for system packages and one udev rule.
#
#   scripts/install.sh            install / update and start the login service
#   scripts/install.sh --remove   stop the service and remove what this installed
set -euo pipefail
cd "$(dirname "$0")/.."

RULE=/etc/udev/rules.d/60-tether-uinput.rules
UNIT=$HOME/.config/systemd/user/tether.service
BIN=$HOME/.local/bin/tether

if [[ ${1:-} == --remove ]]; then
  systemctl --user disable --now tether.service 2>/dev/null || true
  rm -f "$UNIT" "$BIN"
  systemctl --user daemon-reload
  [[ -f $RULE ]] && sudo rm -f "$RULE" && sudo udevadm control --reload
  echo "Removed. (Settings in ~/.config/tether kept; packages left installed.)"
  exit 0
fi

. /etc/os-release
[[ ${ID:-} == fedora ]] || { echo "This installer is for Fedora only." >&2; exit 1; }
[[ ${XDG_CURRENT_DESKTOP:-} == *KDE* ]] || echo "warning: not a KDE session; tether needs KDE Plasma (KWin) on Wayland." >&2

if ! dnf repolist --enabled 2>/dev/null | grep -q '^rpmfusion-free'; then
  cat >&2 <<MSG
RPM Fusion (free) is needed for H.264 hardware encoding (mesa-va-drivers-freeworld). Enable it with:
  sudo dnf install https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-\$(rpm -E %fedora).noarch.rpm
then run this script again.
MSG
  exit 1
fi

echo "== 1/5 packages"
pkgs=(usbmuxd libimobiledevice-utils pipewire-gstreamer gstreamer1-plugins-good gstreamer1-plugins-bad-free
      mesa-va-drivers-freeworld rust cargo gstreamer1-devel gstreamer1-plugins-base-devel)
missing=()
for p in "${pkgs[@]}"; do rpm -q "$p" >/dev/null 2>&1 || missing+=("$p"); done
if (( ${#missing[@]} )); then sudo dnf install -y "${missing[@]}"; else echo "all present"; fi

echo "== 2/5 udev rule for virtual touch/pen devices ($RULE)"
want='KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"'
if [[ -f $RULE ]] && grep -qF "$want" "$RULE"; then
  echo "already there"
else
  printf '# tether: let the logged-in user create virtual touch/pen devices (no root needed at runtime)\n%s\n' "$want" \
    | sudo tee "$RULE" >/dev/null
  sudo udevadm control --reload
  sudo udevadm trigger --sysname-match=uinput
  echo "added"
fi

echo "== 3/5 build"
rm -f "$HOME"/.cache/gstreamer-1.0/registry.*.bin   # so GStreamer sees the freeworld VA driver
cargo build --release
install -Dm755 target/release/tether "$BIN"

echo "== 4/5 settings"
if [[ -f $HOME/.config/tether/config ]]; then echo "keeping ~/.config/tether/config"
else install -Dm644 packaging/config.example "$HOME/.config/tether/config"; echo "created ~/.config/tether/config"; fi

echo "== 5/5 login service"
install -Dm644 packaging/tether.service "$UNIT"
systemctl --user daemon-reload
systemctl --user enable tether.service >/dev/null
systemctl --user restart tether.service
sleep 1
systemctl --user --no-pager --lines=3 status tether.service || true

cat <<MSG

Done. tether now starts with your KDE session and waits for the iPad.
  - Open the tether app on the iPad and plug in the cable.
  - Switch modes:   tether mode extend   |   tether mode mirror eDP-1
  - Logs:           journalctl --user -u tether -f
  - Stop / start:   systemctl --user stop tether   |   systemctl --user start tether
MSG
