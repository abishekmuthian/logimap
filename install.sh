#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
force=0
downgrade=0
for arg in "$@"; do
  case "$arg" in
    --force) force=1; downgrade=1 ;;
    --downgrade) downgrade=1 ;;
    --help|-h) echo 'Usage: ./install.sh [--force] [--downgrade]'; exit 0 ;;
    *) echo "Unknown option $arg" >&2; exit 2 ;;
  esac
done
if (( EUID == 0 )); then echo 'Run as your desktop user.' >&2; exit 1; fi
if (( !force )) && [[ ${XDG_SESSION_TYPE:-} != wayland || ${XDG_CURRENT_DESKTOP:-} != *KDE* ]]; then
  echo 'Requires Plasma Wayland. Use --force to bypass the desktop check.' >&2; exit 1
fi
if [[ ! -f logilinux/Cargo.toml ]]; then git submodule update --init -- logilinux; fi
cargo build --locked --release
cargo build --locked --profile daemon --no-default-features
binary="${CARGO_TARGET_DIR:-target}/release/logimap"
launcher="$HOME/.local/bin/logimap"
service_binary="$HOME/.local/libexec/logimap-daemon"
unit="$HOME/.config/systemd/user/logimap.service"
desktop="$HOME/.local/share/applications/logimap.desktop"
icon="$HOME/.local/share/icons/hicolor/256x256/apps/logimap.png"
profiles="${XDG_CONFIG_HOME:-$HOME/.config}/logimap/profiles.json"
version=$("$binary" --version | awk '{print $NF}')
if [[ -x "$launcher" ]] && (( !downgrade )); then
  old=$("$launcher" --version | awk '{print $NF}')
  if [[ $(printf '%s\n' "$version" "$old" | sort -Vr | head -1) != "$version" ]]; then
    echo 'Use --downgrade to replace a newer version.' >&2; exit 1
  fi
fi
if [[ -f "$profiles" ]]; then "$binary" check; fi
backup="$HOME/.local/share/logimap/backups"
mkdir -p "$backup"
backup=$(mktemp -d "$backup/upgrade.XXXXXXXX")
for file in "$launcher" "$service_binary" "$profiles" "$desktop" "$icon" "$unit"; do
  if [[ -f "$file" ]]; then cp -p -- "$file" "$backup/"; fi
done
echo "Rollback files: $backup"
getent group logimap >/dev/null || sudo groupadd --system logimap
if ! id -nG "$(id -un)" | tr ' ' '\n' | grep -qx logimap; then
  sudo usermod -aG logimap "$(id -un)"
fi
sudo install -m644 packaging/99-logimap-uinput.rules packaging/99-logitech-creator.rules /etc/udev/rules.d/
sudo udevadm control --reload
sudo modprobe uinput
for device in /sys/class/hidraw/hidraw*; do
  [[ -r "$device/device/uevent" ]] || continue
  grep -Eq '^HID_ID=0003:0000046D:0000(C354|BC00)$' "$device/device/uevent" || continue
  sudo udevadm trigger --action=change --settle "$device"
  node="/dev/${device##*/}"
  [[ -c "$node" ]] || continue
  if [[ $(stat -c '%G:%a' "$node") != logimap:660 ]]; then
    echo "Unexpected access on $node. Expected group logimap and mode 0660. Check conflicting udev rules." >&2
    exit 1
  fi
done
sudo udevadm trigger --name-match=uinput || true
install -Dm644 packaging/logimap.service "$unit"
install -Dm644 packaging/logimap.png "$icon"
install -Dm644 packaging/logimap.desktop "$desktop"
install -Dm755 "${CARGO_TARGET_DIR:-target}/daemon/logimap" "$service_binary.new"
mv -fT "$service_binary.new" "$service_binary"
install -Dm755 "$binary" "$launcher.new"
mv -fT "$launcher.new" "$launcher"
systemctl --user daemon-reload
if id -nG | tr ' ' '\n' | grep -qx logimap; then
  systemctl --user try-restart logimap.service
else
  echo 'Log out and back in to activate new group permissions. Reconnect the console.'
fi
echo 'Start on login with systemctl --user enable --now logimap.service'
