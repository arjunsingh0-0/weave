# Weave Roadmap: Apple-style continuity for Linux

Weave keeps your devices connected and makes moving between them simple. It is not trying to
replace cloud storage or password managers.

Apple's advantage is less the number of features than that they need no setup and rarely fail.
So the order here is: make it trustworthy, make it effortless, then add the big features.

Effort: **S** = small, **M** = medium, **L** = large.

## Start here

1. **Test protocol v2 on real devices.** The `protocol-v2-security` branch passes its automated tests
   but has not run on real hardware. Update every device together: file browsing and Mesh Passphrase
   linking do not work between v1 and v2. Check pairing, passphrase linking, `~/Weave` browsing and
   file sending, then merge. A push to `main` publishes a release that devices install automatically.
2. **Build the new pairing flow:** QR-code setup and confirming the code on both screens, together,
   because both change pairing. Later features such as phone approval depend on this trust.

## Phase 1: Foundations (chosen)

1. **Confirm the pairing code on both screens (M).** Today only the accepting device confirms. Also
   commit to keys before showing the code, so the 6 digits cannot be brute-forced.
2. **QR-code setup (M).** Scan to pair, then a checklist that tests each feature.
3. **Encrypt Audio Relay (S).** Audio is sent as unencrypted UDP.
4. **Signed releases (S).** Checksums catch bad downloads; a signing key kept off GitHub also
   protects every device if the GitHub account is compromised.
5. **Stable release channel (S).** Every push to `main` currently installs itself on every device.
6. **Faster file transfers that resume (M).** AirDrop sends Base64 inside JSON on the control
   connection. Move it to the encrypted stream on port 42422.

## Phase 2: Everyday magic (chosen)

1. **Texts on the desktop (L).** Read and send SMS from the PC. RCS has no public Android API, so it
   is limited to notification replies.
2. **Automatic Handoff (M).** A browser extension plus MPRIS: the page or song you were using
   appears on the other device.
3. **Phone mirroring and control (L).** The phone in a desktop window with mouse and keyboard.
   scrcpy is the proven base; doing it without USB debugging means MediaProjection plus accessibility.
4. **Headphones that switch devices (M).** Move Bluetooth audio to the device that starts playing.

## Phase 3: More continuity (ideas, not yet chosen)

Suggested first picks are marked with a star.

**Moving between devices**

- ★ **Media that follows you.** See and control what is playing on any device, then move it to
  another at the same timestamp. Spotify and browser video are easiest; other apps often do not
  expose a link to what is playing.
- **Continue where you left off.** Sit down at the other PC and it offers your open tabs, files and
  folders. Extends automatic Handoff.
- **Drag files across the screen edge** during mouse and keyboard sharing.
- **One clipboard history.** Pick from recent copies on any device, including files. The daemon
  already keeps a short text history.

**The phone as part of the PC**

- ★ **Approve with your phone.** Confirm `sudo` or unlock the PC with a fingerprint, tied to the
  device key. Safer than unlocking by Bluetooth signal strength, which can be relayed. Needs the new
  pairing flow first.
- **Take calls on the PC.** The PC acts as a Bluetooth headset for the phone. The hardest one here.
- **Scan or snap into a document.** Click "Insert from phone", take the photo, and it appears on the PC.
- **Phone as trackpad, keyboard or presentation remote.** Can reuse the mouse-sharing code on the PC.
- **Mobile internet when Wi-Fi drops.** The PC offers the phone's connection. Android restricts apps
  from turning on the real hotspot, so it may need one tap on the phone.

**One system**

- ★ **Alerts only where you are.** Notifications and calls appear on the device in use, and
  dismissing one clears it everywhere.
- **All batteries in one place,** including headphones, with a "phone is charged" alert.
- **Automatic actions.** Lock the PC when you walk away, pause music when a call comes in, silence
  everything when you start presenting.

## Later

- **Tablet as a second screen (L).** The Sidecar equivalent, with pen input.

## Out of scope for now

- **Cloud storage:** synced folders, photo backup and PC backups.
- **Passwords and passkeys.**
- **Quick Share compatibility.** Sharing goes through Weave instead.
- **Find My** (location, remote lock and wipe). Weave can already ring a connected device.

## Beyond features (earlier suggestions, not yet decided)

- **Easy installs:** Flatpak, AUR and an APT repository.
- **Independent security audit** before promoting it widely. Weave can type on people's computers.
- **Hardware test matrix:** GNOME, KDE, Hyprland and COSMIC; Pixel, Samsung, Xiaomi.
- **Open protocol and plugin API,** so others can build clients and features.
- **Accessibility and translations** from the start.
