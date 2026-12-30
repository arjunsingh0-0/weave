#!/usr/bin/env bash
# Enables Weave Mouse & Keyboard Sharing ON THE BOOT LOGIN SCREEN (SDDM / GDM) AND
# grants your desktop user zero-popup kernel `/dev/uinput` access (no more RemoteDesktop "Allow" dialogs!).
#
# Run once with sudo on your Desktop/Secondary PC:
#   sudo ./packaging/setup-login-control.sh
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "Please run with sudo: sudo $0"
  exit 1
fi

TARGET_USER="${SUDO_USER:-$(logname 2>/dev/null || echo arjun)}"
TARGET_UID="$(id -u "$TARGET_USER")"
TARGET_HOME="$(eval echo "~$TARGET_USER")"
WEAVED_BIN="$TARGET_HOME/.local/bin/weaved"
if [ ! -x "$WEAVED_BIN" ] && [ -x /usr/bin/weaved ]; then
  WEAVED_BIN="/usr/bin/weaved"
fi

if [ ! -x "$WEAVED_BIN" ]; then
  echo "ERROR: weaved binary not found at $TARGET_HOME/.local/bin/weaved or /usr/bin/weaved" >&2
  exit 1
fi

# SELinux (Fedora) forbids system services from executing binaries in a home directory.
if command -v getenforce >/dev/null 2>&1 && [ "$(getenforce)" != "Disabled" ]; then
  install -D -m 755 "$WEAVED_BIN" /usr/local/bin/weaved-login
  restorecon /usr/local/bin/weaved-login
  WEAVED_BIN=/usr/local/bin/weaved-login
  echo "▶ SELinux detected: using a system copy of weaved (re-run this script after updating Weave)"
fi

echo "▶ Enabling kernel uinput module + zero-popup user access for '$TARGET_USER' (UID $TARGET_UID)..."
cat > /etc/modules-load.d/weave-uinput.conf <<'EOF'
uinput
EOF
modprobe uinput || true

cat > /etc/udev/rules.d/99-weave-uinput.rules <<'EOF'
KERNEL=="uinput", SUBSYSTEM=="misc", MODE="0660", TAG+="uaccess"
EOF
udevadm control --reload-rules
udevadm trigger /dev/uinput || true

echo "▶ Installing weave-login.service (SDDM/GDM boot login-screen Mouse & Keyboard sharing)..."
cat > /etc/systemd/system/weave-login.service <<EOF
[Unit]
Description=Weave Login-Screen Mouse & Keyboard Sharing (SDDM/GDM Boot Handover)
After=network-online.target systemd-udev-settle.service
Wants=network-online.target

[Service]
Type=simple
ExecStart=${WEAVED_BIN} --login-screen --config-dir ${TARGET_HOME}/.config/weave --handover-uid ${TARGET_UID}
Restart=always
RestartSec=2
Environment=RUST_LOG=weave_daemon=info

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now weave-login.service

echo ""
echo "✓ Weave Boot Login-Screen Mouse & Keyboard Sharing enabled!"
echo "  • On boot (SDDM/GDM login screen): weave-login.service automatically connects to your paired primary PC"
echo "    so you can glide your mouse onto the login screen and type your password with ONE keyboard!"
echo "  • On login: weave-login hands port 42421 cleanly over to your user weaved.service."
echo "  • After login: /dev/uinput uaccess eliminates all Wayland RemoteDesktop 'Allow' popups!"
