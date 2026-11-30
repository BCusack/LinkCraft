# CLAUDE.md — LinkCraft

Guidance for Claude Code working in this repo.

## Project

LinkCraft is a local-first Windows ↔ Android link app (open-source Phone Link alternative), part of the ArtCraft app family. Read `docs/development-plan.md` and `docs/technical-deep-dive.md` before starting any issue.

## Stack

- Windows app: Tauri 2 (2.12+), Rust core, React + TypeScript UI.
- Protocol: KDE Connect protocol v8, implemented in `crates/core` (tokio + rustls), written from the protocol description (kdeconnect-meta `protocol.md`). `kdeconnect-proto` was dropped: its TLS layer skips handshake signature checks.
- Windows notifications: WinRT toast API through the `windows` crate (not the Tauri notification plugin — it can't add a reply box).
- Mirroring: scrcpy 5.0+ and adb, bundled as sidecars, launched by the core.
- Android companion (v1.0): Kotlin + Jetpack Compose, distributed as an APK outside the Play Store.

## Planned layout

```
crates/core/      Rust core: discovery, TLS, plugins, tray service
crates/cli/       Debug CLI (pair, battery, send packets)
app/              Tauri app (src-tauri/ + React UI)
android/          Kotlin companion (v1.0)
fixtures/         Recorded protocol packets for tests (personal data removed)
docs/             Plan, architecture, roadmap, deep dive
```

## Rules

- Work on one GitHub issue at a time; its "Done when" section is the acceptance test.
- Core logic lives in `crates/core`, never in the UI. The UI talks to the core only through Tauri commands and events.
- Every packet type gets a parse/serialise unit test against a fixture in `fixtures/`.
- Network listeners bind only on Private-profile networks. No cloud calls, no telemetry.
- Never log notification text, SMS content or clipboard content outside the opt-in debug packet log.
- Keep dependencies MIT/Apache-2.0 compatible. No GPL code (do not copy from KDE Connect's GPL sources; implement from the protocol).
- Bluetooth calls are out of scope for v1.

## Commands (once scaffolded)

- `cargo test --workspace` — Rust tests
- `cargo run -p linkcraft-cli -- battery` — v0.1 end-to-end check against a paired phone
- `npm run tauri dev` (in `app/`) — run the Windows app
