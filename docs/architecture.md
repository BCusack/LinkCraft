# Architecture

Everything stays on your local network. LinkCraft uses two separate local links: a KDE Connect protocol link for sync, and a scrcpy link for mirroring.

```mermaid
flowchart LR
  subgraph PC["Windows PC"]
    UI["LinkCraft window<br/><small>Tauri + React, ArtCraft look</small>"]
    CORE["Core service<br/><small>Rust tray process: pairing and plugins</small>"]
    SCC["scrcpy client<br/><small>Mirror window with mouse and keyboard</small>"]
    UI <-->|local IPC| CORE
    CORE -->|launches| SCC
  end
  subgraph PHONE["Android phone"]
    APP["KDE Connect app<br/><small>Later: own LinkCraft companion</small>"]
    SCS["scrcpy server via ADB<br/><small>Screen capture and input</small>"]
  end
  CORE <-->|"sync protocol<br/>TLS, LAN only"| APP
  SCC <-->|"video and input<br/>USB or Wi-Fi"| SCS
```

The core service keeps the phone connected even with the window closed. Mirroring only runs when you open it, so it costs nothing the rest of the time.

## Components

| Component | Responsibility |
| --- | --- |
| `crates/core` | Discovery, TLS connection, pairing/trust store, feature plugins, tray service |
| `crates/cli` | Debug CLI for pairing and sending/receiving packets without the UI |
| `app/` (Tauri) | Window UI; talks to the core via Tauri commands and events only |
| scrcpy + adb sidecars | Mirroring; launched and supervised by the core |
| `android/` (v1.0) | Kotlin companion app speaking the same protocol |

## Protocol

KDE Connect protocol v8: UDP identity broadcast on port 1716, TCP connection on 1716–1764 upgraded to TLS with self-signed certificates, identity re-exchanged after TLS, certificate pinned at pairing. Packets are newline-delimited JSON with a `type` (for example `kdeconnect.notification`); file payloads go over a separate TLS connection. See the [technical deep dive](technical-deep-dive.md) for each feature.
