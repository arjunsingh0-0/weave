# Weave Stability & Performance Rules (Mandatory)

Every feature, fix, and PR in Weave MUST satisfy these non-negotiable engineering rules before merging or shipping:

## 1. Zero Compositor or System Freezes
- **Never create D-Bus proxies or perform blocking I/O on hot event loops** (mouse motion, keyboard input, audio packets, video frames, or the TCP mesh reader). Always cache a single `zbus::Proxy` with `CacheProperties::No` per session and bound every D-Bus call with a strict timeout (`<= 250ms`).
- **Coalesce high-frequency input**: Never forward raw 1000Hz mouse deltas 1-for-1 over the network or D-Bus. Coalesce motion deltas on both sender (`~125Hz` / 8ms) and receiver queue before injecting into Wayland portals.
- **Always provide guaranteed escape hatches & cleanup**:
  - Track every pressed key and mouse button on remote input receivers and release all of them on `leave`, `stop`, peer disconnect, or daemon shutdown.
  - Enforce an `enter_ack` watchdog (`<= 1.5s`) so an unready client can never trap the primary PC's mouse or keyboard.
  - Handle both `SIGINT` and `SIGTERM` in `weaved` to cleanly release `InputCapture`, `RemoteDesktop`, virtual audio sinks, and camera streams.

## 2. Near-Zero Idle Resource Usage (`< 0.5%` CPU, `< 25 MB` RAM)
- **No event spam**: Only emit D-Bus signals (`DevicesChanged`, etc.) when user-visible state actually changes — never on periodic UDP discovery beacons or heartbeats.
- **No aggressive subprocess polling**: Desktop widgets (KDE Plasma 6 Plasmoid, GNOME Shell) must use single-call snapshots or D-Bus signals, never spawning multiple subprocesses every few seconds while collapsed.
- **Bounded queues everywhere**: All channels (`mpsc`, jitter buffers, frame queues) must be strictly bounded and shed stale frames cleanly instead of growing memory or creating latency backlogs.

## 3. One Change Verified End-to-End Before Moving On
- Test every change live on real hardware (or integration tests) and verify zero warnings, clean `ldd` portability, and clean shutdown before shipping or starting the next feature.
