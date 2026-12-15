#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
systemctl --user disable --now logimap.service || true
rm -f "$HOME/.local/bin/logimap" "$HOME/.local/libexec/logimap-daemon" \
  "$HOME/.local/share/applications/logimap.desktop" \
  "$HOME/.local/share/icons/hicolor/256x256/apps/logimap.png" \
  "$HOME/.config/systemd/user/logimap.service"
systemctl --user daemon-reload
for rule in packaging/99-logimap-uinput.rules packaging/99-logitech-creator.rules; do
  dest="/etc/udev/rules.d/${rule##*/}"
  if cmp -s "$rule" "$dest"; then sudo rm -f "$dest"; fi
done
sudo udevadm control --reload
echo 'Kept profiles, logs, rollback files, legacy venv and group membership.'
echo 'Remove your access with sudo gpasswd -d "$USER" logimap and log out.'
