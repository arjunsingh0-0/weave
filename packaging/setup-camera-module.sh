#!/usr/bin/env bash
# One-time setup to enable the Linux kernel v4l2loopback virtual camera ("Weave Phone Camera")
# Usage:
#   sudo ./packaging/setup-camera-module.sh        # Full HD 1920x1080 @ 30fps (Recommended)
#   sudo ./packaging/setup-camera-module.sh 4k     # True 4K UHD 3840x2160 @ 24fps
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "Please run with sudo: sudo $0 [1080p|4k]"
  exit 1
fi

MODE="${1:-1080p}"
if [ "$MODE" = "4k" ] || [ "$MODE" = "4K" ]; then
  RES="3840x2160"
  FPS="24"
else
  RES="1920x1080"
  FPS="30"
fi

echo "▶ Configuring persistent v4l2loopback module ('Weave Phone Camera' on /dev/video10 @ ${RES} ${FPS}fps)..."
cat > /etc/modules-load.d/weave-camera.conf <<'EOF'
v4l2loopback
EOF

cat > /etc/modprobe.d/weave-camera.conf <<'EOF'
options v4l2loopback devices=1 video_nr=10 card_label="Weave Phone Camera" exclusive_caps=0
EOF

modprobe -r v4l2loopback 2>/dev/null || true
modprobe v4l2loopback devices=1 video_nr=10 card_label="Weave Phone Camera" exclusive_caps=0
sleep 0.3

# Set desired 1080p/4K YUY2 format FIRST, then lock keep_format=1 so PipeWire sees ONLY that exact format!
v4l2-ctl -d /dev/video10 -c keep_format=0 || true
ffmpeg -hide_banner -loglevel error -f lavfi -i "color=c=black:s=${RES}:r=${FPS}" -frames:v 2 -pix_fmt yuyv422 -f v4l2 /dev/video10 || true
v4l2-ctl -d /dev/video10 -c keep_format=1 -c sustain_framerate=1 || true

echo "✓ Weave Phone Camera locked at /dev/video10 (${RES} YUY2 ${FPS}fps)!"
v4l2-ctl -d /dev/video10 --list-formats-ext | head -n 10 || true
