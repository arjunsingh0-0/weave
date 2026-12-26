# Weave

**Seamless Apple-Continuity-grade ecosystem built natively for KDE Plasma 6, GNOME Linux, and Android.**

Designed from the ground up for multi-device Linux + Phone workflows (such as **CachyOS KDE Plasma 6 Laptop ↔ Ubuntu GNOME Desktop ↔ Android Phone**), without legacy utility-app clutter or cloud dependencies.

## Architecture

| Component | Path | Responsibility |
| --- | --- | --- |
| **Protocol & Crypto** | `crates/weave-protocol` | Ed25519 identity, X25519 ephemeral key exchange, ChaCha20-Poly1305 AEAD framing, 6-digit SAS pairing verification, 2FA OTP detection |
| **Background Daemon** | `crates/weave-daemon` (`weaved`) | Zero-config UDP LAN multicast/broadcast discovery, encrypted persistent mesh, Universal Clipboard, chunked SHA-256 AirDrop, App Handoff, Focus/DND sync, D-Bus service (`org.weave.Daemon1`) |
| **CLI Client** | `crates/weave-cli` (`weave`) | Terminal control for pairing, AirDrop, clipboard, Handoff, Focus sync, and diagnostics |
| **KDE Plasma 6 Plasmoid & Bridge** | `kde-plasmoid/org.weave.plasma`, `crates/weave-daemon/src/desktop_bridge.rs` | Native Plasma 6 System Tray widget, zero-dependency Klipper Universal Clipboard, interactive Plasma notifications, Dolphin Places & right-click AirDrop |
| **GNOME Shell Extension** | `gnome-extension/weave@weave.local` | Native Quick Settings split pill, Top Bar live transfer/Handoff pill, Wayland Universal Clipboard bridge (`Meta.Selection`/`St.Clipboard`), Two-way Focus/DND sync, Audio Relay, GNOME 46–51 support |
| **Audio Relay Engine** | `crates/weave-daemon/src/audio_relay.rs`, `android/.../WeaveAudioRelay.kt` | AudioRelay-style low-latency real-time 48kHz stereo PCM audio streaming over authenticated UDP (`42423`) between Linux PCs and Android |
| **Libadwaita Settings** | `apps/weave-settings` | Native GTK4 + Libadwaita device mesh manager and Continuity preferences |
| **Nautilus Integration** | `integrations/nautilus` | 1-click right-click "Send via Weave" AirDrop in GNOME Files |

## Quickstart (CachyOS & Ubuntu GNOME)

```bash
./packaging/install-local.sh
systemctl --user daemon-reload
systemctl --user enable --now weaved
gnome-extensions enable weave@weave.local
```

> On Wayland, log out and log back in once after installing a brand-new GNOME Shell extension so GNOME Shell discovers `weave@weave.local`.

### CLI Examples

```bash
weave status
weave pair "Ubuntu Desktop"
weave send ./photo.png --to "Ubuntu Desktop"
weave clip "Copied from CachyOS"
weave clip --image ./screenshot.png
weave handoff https://wayland.app --title "Wayland Docs"
weave dnd on
weave camera start --device "Pixel" --lens rear_wide
weave hotspot on --device "Pixel"
weave audio start --device "motorola"
weave audio start --device "Ubuntu Desktop" --direction receive
weave audio stop
weave photos --device "Pixel"
```

### Ubuntu GNOME Desktop (`.deb` Package)
```bash
./packaging/debian/build-deb.sh
# Copy dist/weave-gnome_0.1.0_amd64.deb to your Ubuntu GNOME Desktop and run:
sudo apt install ./weave-gnome_0.1.0_amd64.deb
```

## Implemented Phases
- **Phase 1**: Encrypted peer mesh, zero-config LAN discovery, SAS pairing, D-Bus API, GNOME Shell 46–51 extension (Quick Settings + Wayland Universal Clipboard + Focus Sync + Live Handoff/Transfer pills), Libadwaita Settings app, Nautilus 1-click AirDrop, CachyOS PKGBUILD.
- **Phase 2**: Android companion app (Kotlin + Jetpack Compose + exact wire-compatible Ed25519/X25519/ChaCha20-Poly1305 crypto), unified notifications with `RemoteInput` inline replies, native incoming call banner + Live Green Top Bar Call Pill + MPRIS/PipeWire audio coordination.
- **Phase 3**: Continuity Camera & Mic — Android Camera2 JPEG + 48kHz PCM16 mic streamer wired into a native PipeWire virtual webcam (`gst-launch-1.0 pipewiresink`) with live GNOME Top Bar Camera Pill (Rear Wide, Ultra-Wide Desk View, Front, Studio Light).
- **Phase 4**: Instant Hotspot (Android LocalOnlyHotspot → NetworkManager auto-connect) & Proximity Auto-Lock/Unlock (`org.gnome.ScreenSaver` / `loginctl` + PAM helper in `integrations/pam/weave-proximity-check.sh`).
- **Phase 5**: Rich PNG image clipboard sync (`St.Clipboard`), native FUSE3 `~/Weave` Phone Albums browser in GNOME Files, and portable Ubuntu `.deb` packager (`packaging/debian/build-deb.sh`).

## Next Up (Phase 6 Roadmap)
1. **Universal Control (Desktop ↔ Laptop Mouse & Keyboard Sharing)**: Glide your mouse off the screen edge between CachyOS Laptop and Ubuntu Desktop with shared keyboard & clipboard using native GNOME Wayland `xdg-desktop-portal` (`InputCapture` + `RemoteDesktop` / `libei`).
2. **Desktop ↔ Laptop Webcam Sharing**: Share your laptop/desktop webcam over Weave into the other machine's `v4l2loopback` virtual camera (same pipeline as Continuity Camera).
3. **Linux-to-Linux `~/Weave` File Server & First-Pair Timing Fix**: Browse Pictures & Downloads directly between CachyOS and Ubuntu in GNOME Files, and send `FileServerInfo` strictly after `PairAccept`.
4. **Routerless P2P Polish**: Seamless Wi-Fi Direct / BLE link without needing a shared router.
5. **GitHub Repo & Seamless Auto-Updates**: Push Weave to GitHub with GitHub Actions CI building release artifacts (`.deb` for Ubuntu, CachyOS/Arch package, and signed Android APK) plus built-in update notifications & one-click updater (`weave update` + in-app updater in `weave-settings` and Android) so all 3 devices stay up to date without manual reinstalls.
