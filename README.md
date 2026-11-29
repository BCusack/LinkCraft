# LinkCraft

A fast, local-first link between your Windows PC and your Android phone — part of the ArtCraft app family.

LinkCraft is an open-source alternative to Windows Phone Link. Everything stays on your local network: no Microsoft account, no cloud relay.

> **Status:** planning. No code yet — see [docs/development-plan.md](docs/development-plan.md).

## Features (planned)

| Feature | Release |
| --- | --- |
| Pairing, auto-reconnect, battery status | v0.2 (MVP) |
| Phone notifications as Windows toasts, with reply | v0.2 |
| Clipboard sync | v0.2 |
| Send files and links both ways | v0.2 |
| Screen mirroring with mouse and keyboard (scrcpy) | v0.2 |
| SMS inbox and threads, media controls | v0.3 |
| Photo browser, single phone apps in their own window | v0.4 |
| Own LinkCraft Android companion app | v1.0 |

Out of scope for v1: iPhone, Bluetooth calls, use outside the local network, macOS/Linux.

## How it works

- **Windows app:** [Tauri 2](https://v2.tauri.app/) (Rust core + React/TypeScript UI), running as a tray service.
- **Sync protocol:** the open [KDE Connect](https://kdeconnect.kde.org/) protocol over TLS on your LAN, via the MIT-licensed [kdeconnect-proto](https://docs.rs/crate/kdeconnect-proto/latest) crate.
- **Phone app:** the stock KDE Connect Android app until v1.0, then LinkCraft's own Kotlin companion (installed outside the Play Store).
- **Mirroring:** [scrcpy](https://github.com/Genymobile/scrcpy) 5.0+, bundled.

See [docs/architecture.md](docs/architecture.md).

## Docs

- [Development plan](docs/development-plan.md) — goals, stack, features, build order, risks
- [Architecture](docs/architecture.md)
- [Roadmap](docs/roadmap.md)
- [Technical deep dive](docs/technical-deep-dive.md) — per-feature design, edge cases, "done when" criteria
- [Contributing](CONTRIBUTING.md)

## Licence

[MIT](LICENSE)
