# LinkCraft — Development Plan

## Overview

LinkCraft is a local-first Windows ↔ Android link app for the ArtCraft family, built to replace Windows Phone Link with something faster and more reliable.

**Why:** Phone Link routes much of its sync through a Microsoft account and cloud relay, so pairing drops, notifications lag and mirroring stutters. LinkCraft keeps everything on the local network (or USB), with no account.

**Goals**

- Pair once, reconnect instantly on the same Wi-Fi
- Notifications, SMS, clipboard and files with sub-second delivery
- Smooth, low-latency screen mirroring with full mouse and keyboard control
- Matches the ArtCraft look and feel

**Non-goals (v1)**

- iPhone support (iOS blocks the needed access)
- Bluetooth calls
- Cloud sync or use outside the local network
- macOS or Linux desktop clients

See also: [Architecture](architecture.md) · [Roadmap](roadmap.md) · [Technical deep dive](technical-deep-dive.md)

## Tech stack

Tauri 2 app (Rust core, web UI), speaking the KDE Connect protocol, with scrcpy for mirroring.

| Layer | Choice | Why |
| --- | --- | --- |
| Windows UI | Tauri 2.12+ with React/TypeScript | Small, fast native window; easy to share the ArtCraft look |
| Core service | Rust (tray process, runs at login) | Keeps the connection alive when the window is closed |
| Sync protocol | KDE Connect protocol v8, own implementation in `crates/core` (tokio + rustls) | Open, TLS-encrypted, LAN-only; written from the protocol description, so no GPL code. kdeconnect-proto 0.2.1 was evaluated and dropped: its TLS layer skips handshake signature checks (see issue #2) |
| Phone app (v0.x) | Stock KDE Connect Android app | No Android code needed for the MVP |
| Phone app (v1) | Own app in Kotlin + Jetpack Compose, installed outside the Play Store (APK) | ArtCraft branding and extra features |
| Mirroring | [scrcpy](https://github.com/Genymobile/scrcpy) 5.0+, bundled as a sidecar | Apache 2.0, USB or Wi-Fi; v5.0 GPU decoding cuts CPU use to about a tenth |
| Notifications on PC | Windows toast API, called from Rust via the `windows` crate | Tauri's notification plugin can't add a reply box |

Network notes: KDE Connect needs TCP and UDP ports 1714–1764 open, and auto-discovery relies on UDP broadcast. The installer adds Windows Firewall rules for these.

scrcpy needs Android 5.0+, and audio forwarding needs Android 11+. It can also run apps on a separate virtual display. Version 5.0 also ships native Windows on ARM builds.

## Features

The MVP covers what people use Phone Link for daily; everything else waits until the core is solid.

| Feature | Release | Built on |
| --- | --- | --- |
| Pairing, auto-reconnect, battery status | MVP (v0.2) | KDE Connect identity + pair packets |
| Notifications mirrored, with dismiss | MVP | Notification packets |
| Reply to messages from a notification | MVP | Notification reply |
| Clipboard sync both ways | MVP | Clipboard packets |
| Send files and links both ways | MVP | Share packets |
| Screen mirroring with mouse and keyboard | MVP | scrcpy |
| SMS inbox and threads | v0.3 | SMS plugin |
| Media controls for phone audio | v0.3 | MPRIS plugin |
| Photo browser (recent photos) | v0.4 | SFTP |
| Run a single phone app in its own window | v0.4 | scrcpy virtual display |
| Own branded Android companion | v1.0 | Kotlin, same protocol |
| Calls through PC speakers and mic | Out of scope for v1 | Bluetooth HFP |

## Build order with Claude Code

Build the Rust core first and test it against the stock KDE Connect app on your phone, then add the UI on top.

1. Scaffold the code: Tauri 2 app, Rust workspace (`crates/core`, `crates/cli`, `app`), CI build for Windows.
2. Core: UDP discovery, TLS pairing, saved trusted devices. A CLI test that prints the phone's battery level proves it works end to end.
3. Core plugins one at a time: notifications, clipboard, share. Each with unit tests on packet parsing.
4. Tray service: start at login, reconnect on wake and Wi-Fi change, Windows Firewall rules in the installer.
5. UI: device page, notification feed, toasts with reply, drag-and-drop file send.
6. Mirroring: bundle scrcpy, a "Mirror" button that starts it over Wi-Fi ADB, with USB fallback.
7. Installer (NSIS), auto-update, v0.2 release.

**GitHub Projects board**

- Columns: Backlog → Ready → In progress → Review → Done
- One issue per numbered step above, split further when one Claude Code session can't finish it
- Labels: `core`, `ui`, `mirroring`, `installer`, `android`, `docs`, `bug`
- Milestones match the [roadmap](roadmap.md) releases

**Tips for Claude Code sessions**

- Point it at one issue at a time, with the acceptance test written in the issue
- Keep a captured-packets folder (`fixtures/`) of real phone traffic so tests don't need the phone

## Risks

| Risk | Fallback |
| --- | --- |
| Router or public Wi-Fi blocks UDP broadcast, so discovery fails | Add-by-IP and a QR-code pairing screen |
| Android battery saver kills the companion in the background | Onboarding step to exempt it; foreground service in own companion |
| Wi-Fi ADB pairing for scrcpy is fiddly for non-developers | Guided setup screen; USB as the first-run path |
| Own protocol implementation drifts from the stock app's behaviour | Recorded-packet fixtures; acceptance tests against the stock Android app |
| Notification reply needs Windows toast code outside Tauri | Small Rust module on the `windows` crate; build it early in v0.2 |
| A new KDE Connect app release changes packet details | Pin a tested app version; recorded-packet tests catch breaks |
| Android developer verification for installs outside the Play Store goes global in 2027 | Register a free limited-distribution (hobbyist) developer account; installing over ADB keeps working regardless |

## Decisions

- Stack: Tauri 2 (Windows), Kotlin + Jetpack Compose (Android companion).
- Open source under the MIT licence.
- Android companion is distributed outside the Play Store.
- Bluetooth calls are out of scope for v1.

## Open questions

- [ ] Is the Microsoft Store a release channel, or GitHub Releases only?
