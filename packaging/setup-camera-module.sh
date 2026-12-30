#!/usr/bin/env bash
# One-time setup to enable dual Linux kernel v4l2loopback virtual cameras:
#   /dev/video10 -> "Weave Phone Camera"    (Android Phone)
#   /dev/video11 -> "Weave Desktop Webcam"  (Remote Linux PC)
# Usage:
#   sudo ./packaging/setup-camera-module.sh
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "Please run with sudo: sudo $0"
  exit 1
fi

if ! modinfo v4l2loopback >/dev/null 2>&1; then
  echo "ERROR: the v4l2loopback kernel module is not installed. Install it, then re-run this script:" >&2
  echo "  Fedora:  enable RPM Fusion Free, then: sudo dnf install akmod-v4l2loopback && sudo akmods" >&2
  echo "  Ubuntu:  sudo apt install v4l2loopback-dkms" >&2
  echo "  Arch:    sudo pacman -S v4l2loopback-dkms" >&2
  exit 1
fi

echo "▶ Configuring persistent dual v4l2loopback virtual cameras..."
cat > /etc/modules-load.d/weave-camera.conf <<'EOF'
v4l2loopback
EOF

cat > /etc/modprobe.d/weave-camera.conf <<'EOF'
options v4l2loopback devices=2 video_nr=10,11 card_label="Weave Phone Camera,Weave Desktop Webcam" exclusive_caps=1,1
EOF

# Stop any running weaved ffmpeg writers briefly if possible (non-fatal)
pkill -f "v4l2 /dev/video1" 2>/dev/null || true
sleep 0.2

modprobe -r v4l2loopback 2>/dev/null || true
modprobe v4l2loopback devices=2 video_nr=10,11 card_label="Weave Phone Camera,Weave Desktop Webcam" exclusive_caps=1,1
sleep 0.3

for dev in /dev/video10 /dev/video11; do
  if [ -e "$dev" ]; then
    v4l2-ctl -d "$dev" -c keep_format=0 -c sustain_framerate=1 || true
  fi
done

echo "✓ Virtual cameras ready:"
echo "  • /dev/video10 → Weave Phone Camera"
echo "  • /dev/video11 → Weave Desktop Webcam"
echo "  (On-demand auto-start/stop: cameras stay OFF until Google Meet / Chrome / OBS opens them!)"
