#!/usr/bin/env bash
# Builds a portable Ubuntu/Debian .deb package for Weave (Ubuntu 24.04+ GNOME 46-51)
# Uses pure-Rust FUSE3 (no libfuse3.so ABI lock-in) and standard `ar` + `tar`.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="0.1.0"
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64) DEB_ARCH="amd64" ;;
  aarch64) DEB_ARCH="arm64" ;;
  *) DEB_ARCH="$ARCH" ;;
esac

echo "▶ Building portable Weave release binaries..."
cargo build --release --offline --manifest-path "$ROOT_DIR/Cargo.toml"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

mkdir -p "$STAGE/data/usr/bin" \
         "$STAGE/data/usr/share/applications" \
         "$STAGE/data/usr/share/icons/hicolor/scalable/apps" \
         "$STAGE/data/usr/share/gnome-shell/extensions/weave@weave.local" \
         "$STAGE/data/usr/share/nautilus-python/extensions" \
         "$STAGE/data/usr/share/plasma/plasmoids/org.weave.plasma/contents/ui" \
         "$STAGE/data/usr/share/plasma/plasmoids/org.weave.plasma/contents/icons" \
         "$STAGE/data/usr/share/kio/servicemenus" \
         "$STAGE/data/usr/share/weave" \
         "$STAGE/data/usr/lib/systemd/user" \
         "$STAGE/control"

install -m 755 "$ROOT_DIR/target/release/weaved" "$STAGE/data/usr/bin/weaved"
install -m 755 "$ROOT_DIR/target/release/weave" "$STAGE/data/usr/bin/weave"
install -m 755 "$ROOT_DIR/apps/weave-settings/weave-settings" "$STAGE/data/usr/bin/weave-settings"
install -m 755 "$ROOT_DIR/apps/weave-control/weave-control" "$STAGE/data/usr/bin/weave-control"
install -m 755 "$ROOT_DIR/apps/weave-airdrop/weave-airdrop" "$STAGE/data/usr/bin/weave-airdrop"
install -m 644 "$ROOT_DIR/apps/weave-settings/org.weave.Settings.desktop" \
  "$STAGE/data/usr/share/applications/org.weave.Settings.desktop"
install -m 644 "$ROOT_DIR/assets/icons/org.weave.svg" \
  "$STAGE/data/usr/share/icons/hicolor/scalable/apps/org.weave.svg"
install -m 644 "$ROOT_DIR/assets/icons/org.weave-symbolic.svg" \
  "$STAGE/data/usr/share/icons/hicolor/scalable/apps/org.weave-symbolic.svg"

install -m 644 "$ROOT_DIR/gnome-extension/weave@weave.local/metadata.json" \
  "$STAGE/data/usr/share/gnome-shell/extensions/weave@weave.local/metadata.json"
install -m 644 "$ROOT_DIR/gnome-extension/weave@weave.local/extension.js" \
  "$STAGE/data/usr/share/gnome-shell/extensions/weave@weave.local/extension.js"
install -m 644 "$ROOT_DIR/gnome-extension/weave@weave.local/stylesheet.css" \
  "$STAGE/data/usr/share/gnome-shell/extensions/weave@weave.local/stylesheet.css"

install -m 644 "$ROOT_DIR/integrations/nautilus/weave_nautilus.py" \
  "$STAGE/data/usr/share/nautilus-python/extensions/weave_nautilus.py"

install -m 644 "$ROOT_DIR/kde-plasmoid/org.weave.plasma/metadata.json" \
  "$STAGE/data/usr/share/plasma/plasmoids/org.weave.plasma/metadata.json"
install -m 644 "$ROOT_DIR/kde-plasmoid/org.weave.plasma/contents/ui/main.qml" \
  "$STAGE/data/usr/share/plasma/plasmoids/org.weave.plasma/contents/ui/main.qml"
install -m 644 "$ROOT_DIR/kde-plasmoid/org.weave.plasma/contents/icons/weave-symbolic.svg" \
  "$STAGE/data/usr/share/plasma/plasmoids/org.weave.plasma/contents/icons/weave-symbolic.svg"
install -m 755 "$ROOT_DIR/integrations/dolphin/weave-airdrop.desktop" \
  "$STAGE/data/usr/share/kio/servicemenus/weave-airdrop.desktop"

install -m 755 "$ROOT_DIR/packaging/setup-camera-module.sh" \
  "$STAGE/data/usr/share/weave/setup-camera-module.sh"
install -m 755 "$ROOT_DIR/packaging/setup-login-control.sh" \
  "$STAGE/data/usr/share/weave/setup-login-control.sh"

cat > "$STAGE/data/usr/lib/systemd/user/weaved.service" <<'EOF'
[Unit]
Description=Weave — Seamless Linux (KDE & GNOME) & Phone Continuity Daemon
After=graphical-session.target network-online.target
PartOf=graphical-session.target

[Service]
Type=simple
ExecStart=/bin/sh -c 'if [ -x "$HOME/.local/bin/weaved" ]; then exec "$HOME/.local/bin/weaved"; else exec /usr/bin/weaved; fi'
ExecStopPost=-/bin/sh -c 'fusermount3 -uz "$HOME/Weave" 2>/dev/null || true'
Restart=on-failure
RestartSec=2
TimeoutStopSec=12
Environment=RUST_LOG=weaved=info,weave_daemon=info,weave_protocol=info

[Install]
WantedBy=graphical-session.target
EOF
chmod 644 "$STAGE/data/usr/lib/systemd/user/weaved.service"

cat > "$STAGE/control/control" <<EOF
Package: weave-gnome
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${DEB_ARCH}
Maintainer: Weave Contributors <dev@weave.local>
Depends: gjs, gir1.2-adw-1, gir1.2-gtk-4.0, fuse3
Recommends: gnome-shell, python3-nautilus, pipewire, pipewire-bin, ffmpeg, v4l-utils, v4l2loopback-dkms
Description: Weave — Seamless Linux (KDE Plasma 6 & GNOME) & Android Continuity
 Encrypted Apple-Continuity-grade integration for KDE Plasma 6, GNOME, and Android:
 Universal Clipboard (text, images & 2FA OTP), AirDrop, App Handoff,
 Real-time Audio Relay, Unified Notifications & Calls, Native FUSE3 Phone Photos
 in Dolphin/Files, 1080p/4K Continuity Camera, Instant Hotspot, and Proximity Lock.
EOF

cat > "$STAGE/control/postinst" <<'EOF'
#!/bin/sh
set -e
echo ""
echo "✓ Weave installed on Ubuntu!"
echo "Next steps (run as your normal desktop user):"
echo "  1. Allow Weave LAN ports (if UFW is enabled):"
echo "       sudo ufw allow 42420/udp && sudo ufw allow 42421/tcp && sudo ufw allow 42423/udp"
echo "  2. Optional — enable Continuity Camera virtual webcam:"
echo "       sudo apt install -y v4l2loopback-dkms v4l-utils ffmpeg"
echo "       sudo /usr/share/weave/setup-camera-module.sh"
echo "  3. Start Weave daemon:"
echo "       systemctl --user daemon-reload && systemctl --user enable --now weaved"
echo "  4. Log out and back in once on Wayland, then enable the GNOME extension:"
echo "       gnome-extensions enable weave@weave.local"
echo ""
EOF
chmod 755 "$STAGE/control/postinst"

echo "2.0" > "$STAGE/debian-binary"
tar -C "$STAGE/control" -czf "$STAGE/control.tar.gz" .
tar -C "$STAGE/data" -czf "$STAGE/data.tar.gz" .

OUT_DIR="$ROOT_DIR/dist"
mkdir -p "$OUT_DIR"
OUT_DEB="$OUT_DIR/weave-gnome_${VERSION}_${DEB_ARCH}.deb"
rm -f "$OUT_DEB"
ar rcs "$OUT_DEB" "$STAGE/debian-binary" "$STAGE/control.tar.gz" "$STAGE/data.tar.gz"

echo "✓ Built portable Ubuntu package: $OUT_DEB"
ls -lh "$OUT_DEB"
