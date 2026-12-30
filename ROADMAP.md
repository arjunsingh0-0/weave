# Weave Roadmap: an Apple-grade ecosystem for Linux

Apple's advantage is less the number of features than that they need no setup and rarely fail.
So the order here is: make it trustworthy, make it effortless, then add the big features.

Effort: **S** = small, **M** = medium, **L** = large, **XL** = a project of its own.

## Where Weave stands

| Apple feature | Weave today | Gap |
| --- | --- | --- |
| Universal Clipboard | Text and PNG images | Files, rich text, reliable background sync on Android |
| AirDrop | Between paired devices | Sending to people who are not paired |
| Handoff | Send a link or title by hand | Automatic "continue on this device" |
| Universal Control | Desktop and laptop, including the login screen | More than two PCs, drag files across the edge |
| Continuity Camera | Phone or PC as webcam | Document scan, insert photo into a document |
| Phone calls | Banner, answer, decline | Talking through the PC |
| iPhone notifications | Mirroring, reply, per-app filter | Actions other than reply |
| Instant Hotspot | Local-only hotspot | Sharing the phone's mobile internet |
| Auto Unlock | Proximity unlock helper | Real distance checks |
| Find My | Ring a connected device | Location, offline devices |
| iPhone Mirroring, Sidecar, AirPlay | None | Everything |
| iCloud Drive, Photos, Keychain, Messages | Browse phone photos and downloads | Everything else |

## Phase 1: Foundations (do these first)

1. **Confirm the pairing code on both screens (M).** Today only the accepting device confirms. Also
   commit to keys before showing the code, so the 6 digits cannot be brute-forced.
2. **Signed releases (S).** Checksums catch bad downloads; a signing key kept off GitHub also
   protects every device if the GitHub account is compromised.
3. **Encrypt Audio Relay (S).** Audio is sent as unencrypted UDP.
4. **Stable release channel (S).** Every push to `main` currently installs itself on every device.
5. **Binary file transfer with resume (M).** AirDrop sends Base64 inside JSON on the control
   connection. Move it to the encrypted stream on port 42422: faster, and it can resume.
6. **Guided setup (M).** Scan a QR code to pair, then a checklist that tests each feature.
7. **Flatpak, AUR and an APT repository (M).** Today Ubuntu and Arch users install by hand.

## Phase 2: The everyday magic

1. **SMS and RCS on the desktop (L).** Read and send texts from the PC. RCS has no public Android
   API, so it is limited to notification replies.
2. **Automatic Handoff (M).** A browser extension plus MPRIS: the page or song you were using
   appears on the other device.
3. **Phone mirroring and control (L).** The phone in a desktop window with mouse and keyboard.
   scrcpy is the proven base; doing it without USB debugging means MediaProjection plus accessibility.
4. **Send to nearby people (L).** Quick Share compatibility would reach every Android user without
   asking them to install Weave.
5. **Media and volume control across devices (S).**
6. **Headphones that follow you (M).** Move Bluetooth audio to the device that starts playing.
7. **Copy text from the camera or screen (M).** Local OCR, straight to the clipboard.
8. **Drag files across the screen edge (M)** during mouse and keyboard sharing.

## Phase 3: Your own private cloud

1. **Synced folders (L).** Files that stay in step on all devices. Build on Syncthing rather than
   writing a new sync engine.
2. **Photo backup from the phone (M).** Automatic over Wi-Fi. Consider Immich for the library.
3. **Passwords and passkeys (XL).** Integrate Bitwarden/Vaultwarden or KeePassXC. Do not write a vault.
4. **Shared settings (M).** Wi-Fi networks, wallpaper, theme and shortcuts follow you to a new PC.
5. **Optional self-hosted relay (L).** Works away from home without needing Tailscale.
6. **Encrypted backups between your PCs (M).** Built on restic or Borg.

## Phase 4: The showpieces

1. **Tablet as a second display (L).** The Sidecar equivalent, with pen input.
2. **Cast to any screen (M).** Miracast, Google Cast, and TVs running Weave.
3. **Find My for your devices (L).** Last known location, and remote ring, lock and wipe.
4. **Approve sudo and logins on the phone (M).** With fingerprint, tied to the device key. Safer
   than unlocking by Bluetooth signal strength, which can be relayed.
5. **Calls through the PC (L).** The PC acts as a Bluetooth headset for the phone.
6. **Watch and earbud support (L).** Battery, unlock, quick controls.
7. **Shortcuts-style automation (L).** "When I get home, unlock and resume my music."
8. **iPhone app (XL).** iOS blocks background clipboard, SMS and notification access, so this could
   only offer sharing, files and camera.

## Becoming a competitor, not just an app

- **Open protocol.** Publish the wire format so others can build clients.
- **Plugin API.** Let the community add features without touching the daemon.
- **Independent security audit** before promoting it widely. Weave can type on people's computers.
- **Hardware test matrix.** GNOME, KDE, Hyprland and COSMIC; Pixel, Samsung, Xiaomi.
- **Distribution partners.** Preinstalled on a distro or a Linux laptop is the closest match to
  Apple's biggest advantage.
- **Accessibility and translations** from the start.
