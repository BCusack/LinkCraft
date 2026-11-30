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

## Layout

```
crates/core/      Rust core: discovery, TLS, pairing, plugins (tray service later)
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

## Where work stands

Don't trust this file for status; ask GitHub:

- `gh issue list` and `gh pr list` show the current issue and any open PR.
- The open PR's description lists what is done and the unchecked "Done when" items.
- Issues #1–#7 are build steps 1–7 of `docs/development-plan.md`; milestones `v0.1 Core` and `v0.2 MVP`.

## Workflow

- Branch from `main` as `feat/<issue>-<short-name>` (e.g. `feat/2-discovery-pairing`).
- Before committing: `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace`, and `cargo deny check licenses bans sources` if dependencies changed.
- PR body: `Closes #N` only when every "Done when" item is met (including phone tests); otherwise `Refs #N` with a checklist.
- CI (`.github/workflows/ci.yml`): Linux fmt/clippy/test, cargo-deny licences, Windows workspace clippy/test + `tauri build` (NSIS installer uploaded as an artifact). It must be green before merge; the user merges.
- Pushing changes under `.github/workflows/` needs the `workflow` scope: `gh auth refresh -h github.com -s workflow`.

## Decisions and why

- **Own KDE Connect transport** (not `kdeconnect-proto` 0.2.1): its verifier skipped TLS handshake signature checks (paired-device spoofing), busy-looped on reconnect, dropped packets split across reads and logged packet text.
- **TLS roles:** the device that receives a UDP identity opens TCP, sends its identity in plain text, and is the TLS *server*. `tls::PeerVerifier` checks CN == announced device ID, the pinned certificate for paired devices, and the handshake signatures. Never weaken any of these.
- **Verification code** (`tls::verification_code`): SHA-256 over both DER SubjectPublicKeyInfos (sorted) + timestamp, first 8 hex chars upper case. The spec leaves the encoding open: **unverified against the stock app**; check during the #2 phone test.
- **UDP socket:** `SO_REUSEADDR` on Unix only. On Windows it would let another process bind the port and take our unicast packets.
- **Licences (`deny.toml`):** permissive list incl. ISC (ring/rustls). MPL-2.0 allowed per crate only, for the five Tauri/wry deps that use it; a new MPL dependency must fail CI until reviewed.
- **Fixtures** in `fixtures/` are synthetic until real recordings replace them (`--packet-log`, personal data removed).
- **Private networks:** today an RFC 1918 / link-local / ULA address filter (`NetworkPolicy`). The Windows network-profile check comes with the firewall rules in #4.

## Commands

- `cargo test --workspace` — all Rust tests (unit, fixtures, two-core loopback integration)
- `cargo run -p linkcraft-cli -- pair` then `-- battery` — end-to-end check against the stock KDE Connect Android app (same Wi-Fi, network set to Private, allow the firewall prompt for Private only)
- `cargo run -p linkcraft-cli -- --packet-log battery` — debug packet log (prints personal data; never paste its output into issues)
- `npm run tauri dev` (in `app/`) — run the Windows app

Develop on Windows (see `docs/dev-setup-windows.md`): the Tauri app, toasts, firewall and mirroring are Windows-only, and WSL's default NAT networking can't see phone broadcasts.
