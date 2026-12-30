#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "▶ Building Weave daemon (weaved) and CLI (weave)..."
for tool in cargo gjs; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "ERROR: '$tool' is missing. Install the dependencies first:" >&2
    echo "  Fedora:  sudo dnf install cargo rust gjs gtk4 libadwaita fuse3 wl-clipboard v4l-utils" >&2
    echo "  Ubuntu:  sudo apt install cargo gjs gir1.2-adw-1 gir1.2-gtk-4.0 fuse3 wl-clipboard v4l-utils" >&2
    echo "  Arch:    sudo pacman -S rust gjs gtk4 libadwaita fuse3 wl-clipboard v4l-utils" >&2
    exit 1
  fi
done
cargo build --release --locked --manifest-path "$ROOT_DIR/Cargo.toml"

echo "▶ Installing binaries to ~/.local/bin..."
mkdir -p "$HOME/.local/bin" "$HOME/.config/weave"
# Record which release this checkout is based on, so auto-update only replaces this build with a
# genuinely newer release instead of immediately overwriting it.
if tag="$(git -C "$ROOT_DIR" describe --tags --abbrev=0 --match 'v*' 2>/dev/null)"; then
  marker="$HOME/.config/weave/installed_release_tag"
  current="$(cat "$marker" 2>/dev/null || true)"
  if [[ "$(printf '%s\n%s\n' "$current" "$tag" | sort -V | tail -1)" == "$tag" ]]; then
    printf '%s' "$tag" > "$marker"
  fi
fi
install -m 755 "$ROOT_DIR/target/release/weaved" "$HOME/.local/bin/weaved"
install -m 755 "$ROOT_DIR/target/release/weave" "$HOME/.local/bin/weave"
install -m 755 "$ROOT_DIR/apps/weave-settings/weave-settings" "$HOME/.local/bin/weave-settings"
install -m 755 "$ROOT_DIR/apps/weave-control/weave-control" "$HOME/.local/bin/weave-control"
install -m 755 "$ROOT_DIR/apps/weave-airdrop/weave-airdrop" "$HOME/.local/bin/weave-airdrop"

echo "▶ Installing desktop entry & Tri-Mesh Knot icons..."
mkdir -p "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/scalable/apps" "$HOME/.local/share/pixmaps"
install -m 644 "$ROOT_DIR/assets/icons/org.weave.svg" \
  "$HOME/.local/share/icons/hicolor/scalable/apps/org.weave.svg"
install -m 644 "$ROOT_DIR/assets/icons/org.weave-symbolic.svg" \
  "$HOME/.local/share/icons/hicolor/scalable/apps/org.weave-symbolic.svg"
install -m 644 "$ROOT_DIR/assets/icons/org.weave.svg" \
  "$HOME/.local/share/pixmaps/org.weave.svg"
sed -e "s|^Icon=org.weave$|Icon=$HOME/.local/share/icons/hicolor/scalable/apps/org.weave.svg|" \
    -e "s|^Exec=weave-settings$|Exec=$HOME/.local/bin/weave-settings|" \
  "$ROOT_DIR/apps/weave-settings/org.weave.Settings.desktop" \
  > "$HOME/.local/share/applications/org.weave.Settings.desktop"
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" || true
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$HOME/.local/share/applications" || true
command -v kbuildsycoca6 >/dev/null 2>&1 && kbuildsycoca6 --noincremental || true

echo "▶ Installing systemd user service..."
mkdir -p "$HOME/.config/systemd/user"
install -m 644 "$ROOT_DIR/integrations/systemd/weaved.service" \
  "$HOME/.config/systemd/user/weaved.service"

# KDE Plasma 6 & Dolphin integration
if command -v kpackagetool6 >/dev/null 2>&1 || [[ "${XDG_CURRENT_DESKTOP:-}" == *KDE* ]]; then
  echo "▶ Installing KDE Plasma 6 System Tray widget (org.weave.plasma)..."
  if kpackagetool6 -t Plasma/Applet -s org.weave.plasma >/dev/null 2>&1; then
    kpackagetool6 -t Plasma/Applet -u "$ROOT_DIR/kde-plasmoid/org.weave.plasma"
  else
    kpackagetool6 -t Plasma/Applet -i "$ROOT_DIR/kde-plasmoid/org.weave.plasma"
  fi
fi

echo "▶ Installing KDE Dolphin right-click AirDrop Service Menu..."
mkdir -p "$HOME/.local/share/kio/servicemenus"
install -m 755 "$ROOT_DIR/integrations/dolphin/weave-airdrop.desktop" \
  "$HOME/.local/share/kio/servicemenus/weave-airdrop.desktop"

# GNOME Shell & Nautilus integration
echo "▶ Installing GNOME Shell extension (weave@weave.local)..."
EXT_DIR="$HOME/.local/share/gnome-shell/extensions/weave@weave.local"
mkdir -p "$EXT_DIR"
install -m 644 "$ROOT_DIR/gnome-extension/weave@weave.local/metadata.json" "$EXT_DIR/metadata.json"
install -m 644 "$ROOT_DIR/gnome-extension/weave@weave.local/extension.js" "$EXT_DIR/extension.js"
install -m 644 "$ROOT_DIR/gnome-extension/weave@weave.local/stylesheet.css" "$EXT_DIR/stylesheet.css"

echo "▶ Installing Nautilus AirDrop extension..."
mkdir -p "$HOME/.local/share/nautilus-python/extensions"
install -m 644 "$ROOT_DIR/integrations/nautilus/weave_nautilus.py" \
  "$HOME/.local/share/nautilus-python/extensions/weave_nautilus.py"

print_firewall_hint() {
  if command -v firewall-cmd >/dev/null 2>&1; then
    # Fedora Workstation/KDE zones already allow ports 1025-65535; other zones need these.
    echo "  3. Firewall (only if devices can't connect):  sudo firewall-cmd --permanent --add-port={42420/udp,42421/tcp,42422/tcp,42423/udp} && sudo firewall-cmd --reload"
  else
    echo "  3. Firewall (if UFW is active):  sudo ufw allow 42420/udp && sudo ufw allow 42421:42422/tcp && sudo ufw allow 42423/udp"
  fi
}

echo ""
echo "✓ Weave installed locally (KDE Plasma 6 + GNOME)!"
echo "Next steps:"
echo "  1. Start/restart daemon:  systemctl --user daemon-reload && systemctl --user enable --now weaved && systemctl --user restart weaved"
if [[ "${XDG_CURRENT_DESKTOP:-}" == *KDE* ]]; then
  echo "  2. KDE Plasma 6 Widget:   Right-click System Tray → Configure System Tray → Entries → enable 'Weave Continuity' (or Add Widgets → Weave Continuity)"
  print_firewall_hint
else
  echo "  2. GNOME Extension:       gnome-extensions enable weave@weave.local   (re-login on Wayland if newly installed)"
  print_firewall_hint
fi
echo "  4. Open settings:         weave-settings"
echo "  5. Check status:          weave status"
