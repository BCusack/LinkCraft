# Technical deep dive

How each LinkCraft feature works, what can go wrong, and when it counts as done. Each "Done when" is the acceptance test for the matching GitHub issue. Bluetooth calls are out of scope for v1.

## 1. Discovery and pairing

Devices find each other over UDP broadcast, connect over TCP, upgrade to TLS, and trust is pinned to each device's certificate at pairing.

**How it works**

1. Each side broadcasts a `kdeconnect.identity` packet (device ID, name, type, protocol version, supported plugins) on UDP 1716.
2. The receiver opens TCP to the sender on a port in 1716–1764 and the link upgrades to TLS with self-signed certificates.
3. Protocol v8 repeats the identity exchange after TLS, so details are only trusted once encrypted.
4. Pairing: `kdeconnect.pair` request → user accepts on both devices → each stores the other's certificate. Show a short verification code (hash of both certificates) on both screens so the user can confirm a match.
5. After pairing, a certificate that doesn't match the stored one is rejected.

**Fallbacks when broadcast is blocked**

- Add by IP: user types the phone's address; LinkCraft connects directly.
- QR pairing: PC shows a QR with its IP, port and certificate fingerprint; the companion app (v1) scans it. The stock app only supports add-by-IP.

**Edge cases**

- Two network adapters (Wi-Fi + VPN): broadcast on every private-network adapter, never on public ones.
- Phone's IP changes: re-discover by device ID, not IP.
- Unpair on either side must remove the stored certificate on both.

**Done when:** a new phone pairs in under 30 seconds and reconnects without prompts after both devices restart.

## 2. Core service

A small Rust tray process owns the phone connection; the window is just a view onto it, so closing the window never drops the link.

**How it works**

- Starts at login (Tauri autostart plugin), shows a tray icon with connection state and battery.
- One async runtime (tokio) runs discovery, the TLS connection and every feature plugin.
- The window talks to the core through Tauri commands and events; it can be opened and closed freely.
- Listens for Windows sleep/resume and network-change events, then re-broadcasts identity straight away instead of waiting for the next timer.
- Keep-alive: if no packet arrives for a set time, drop the connection and rediscover.

**Firewall**

- Installer adds inbound rules for TCP and UDP 1714–1764, for the Private network profile only.
- If the current network is marked Public, show a one-click prompt explaining why LinkCraft can't connect.

**Edge cases**

- Two LinkCraft instances: a single-instance lock; the second launch just opens the window.
- Laptop lid closed: Windows Modern Standby may pause networking; reconnect on resume is the fix, not keeping it awake.

**Done when:** after sleep or a Wi-Fi switch, the phone reconnects within 5 seconds with no user action.

## 3. Notifications

Phone notifications arrive as native Windows toasts with the app's icon, and messaging apps get an inline reply box.

**How it works**

1. The phone app's notification listener sends a `kdeconnect.notification` packet: ID, app name, title, text, and whether it can be replied to.
2. The app icon arrives as a small payload; cache it by app name so it's sent only once.
3. The core shows a Windows toast through the WinRT toast API (`windows` crate), with an input box and Send button when a reply is possible.
4. Reply → a `kdeconnect.notification.reply` packet with the reply ID and text; the phone fires the app's own reply action.
5. Dismissing on either side sends a cancel, so the other side clears it too.
6. The LinkCraft window keeps a searchable feed of today's notifications.

**Settings**

- Per-app on/off, and a "do not disturb follows the phone" option.
- Mute while mirroring (you're already looking at the phone).

**Edge cases**

- Grouped and ongoing notifications (music, downloads): skip ongoing ones by default.
- Newer Android versions may hide one-time codes from third-party notification listeners; show the toast without the code rather than failing.
- Windows needs an app identity (AUMID) for toasts with actions; register it in the installer.

**Done when:** a WhatsApp or SMS message shows on the PC in under a second, and a reply typed in the toast arrives on the phone.

## 4. Clipboard

PC → phone is automatic; phone → PC needs a tap, because Android stops background apps reading the clipboard.

**How it works**

- PC side: listen for Windows clipboard changes; send text as a `kdeconnect.clipboard` packet with a timestamp.
- On connect, send `kdeconnect.clipboard.connect` with the latest content, so whichever side is newer wins.
- Phone side: the stock app offers a "send clipboard" action in its notification and a quick-settings tile; the companion app adds a share-sheet target.

**Loop prevention**

- Remember the hash and timestamp of the last item received; don't send it back when Windows reports the change it caused.

**Edge cases**

- Images and rich text: v0.2 is text only; images go through file sharing.
- Passwords: skip content that password managers mark as sensitive (Windows clipboard history exclusion flag).
- Very large text: cap the size and offer to send it as a file instead.

**Done when:** text copied on the PC can be pasted on the phone within a second, with no echo back.

## 5. File and link sharing

Files travel on their own TLS connection beside the main link, so a big transfer never blocks notifications.

**How it works**

1. Sender sends `kdeconnect.share.request` with filename, size and the port of a fresh TLS listener (`payloadTransferInfo`).
2. Receiver connects to that port and streams the bytes to a temp file, then renames it on completion.
3. Links and text go in the same packet type with a `url` or `text` field, no payload; a received link opens in the default browser (or asks first, per setting).
4. PC send paths: drag onto the LinkCraft window, a "Send to phone" entry in the Explorer right-click menu, and the tray menu.

**Progress and limits**

- Progress bar per file from bytes received against the size header; several files run one after another.
- Save to `Downloads\LinkCraft` by default, with a setting to change it.
- No resume after a dropped transfer in v0.2: delete the partial file and offer a retry.

**Edge cases**

- Name clashes: add (1), (2) rather than overwrite.
- Disk full or file locked: fail cleanly and tell the phone.

**Done when:** a 1 GB video moves PC → phone and back on home Wi-Fi with a working progress bar, and notifications still arrive during the transfer.

## 6. Mirroring

LinkCraft wraps scrcpy 5.0+ rather than reimplementing it: the core manages ADB and launches scrcpy with the right flags; scrcpy draws its own window.

**First-run setup (Wi-Fi)**

1. Guided screen: turn on Developer options and Wireless debugging on the phone.
2. User enters the pairing code shown on the phone; LinkCraft runs `adb pair` with the bundled adb.
3. LinkCraft saves the device and reconnects later with `adb connect`, finding the phone's address through the KDE Connect link.
4. USB fallback: plug in once, accept the USB debugging prompt, then switch to Wi-Fi with `scrcpy --tcpip`.

**Launching**

- "Mirror" button → start scrcpy with LinkCraft's window title and icon, sensible bitrate, and screen-off-while-mirroring on.
- Hardware decoding (new in 5.0) on by default, with a software fallback setting.
- Audio forwarding switch (Android 11+).
- scrcpy runs as a child process; LinkCraft reads its output to show errors in plain words.

**App windows (v0.4)**

- Launch one phone app in its own window on a virtual display (`--new-display` with the app's package name), so it doesn't take over the phone's screen.
- An app picker in LinkCraft lists the phone's installed apps.

**Edge cases**

- Wireless debugging turns off after a reboot on some phones: detect it and show the one tap needed.
- Some phones' encoders lack H.264: scrcpy can fall back to other codecs.

**Done when:** mirroring starts in under 3 seconds over Wi-Fi and stays smooth at low CPU use.

## 7. SMS and media controls (v0.3)

The SMS view is a two-pane message app on the PC; media controls are a small player in the tray menu.

**SMS: how it works**

1. On open, request the conversation list; the phone returns the newest message of each thread.
2. Opening a thread requests its messages in pages (newest first, older loaded on scroll).
3. New messages arrive as pushed updates and also raise a toast.
4. Sending: a send request with the recipient and text; the phone sends it as a normal SMS and it appears in the thread.
5. Cache threads locally (SQLite) so the view opens instantly, then refresh.

**SMS edge cases**

- Group MMS and pictures: show images as attachments; sending MMS can wait until after v0.3.
- Dual-SIM phones: show which SIM a thread uses; let the user pick when sending.
- Contacts: names and photos come from the phone's contacts sync, not a PC address book.

**Media controls**

- The phone reports its active players (title, artist, album art, position).
- PC shows play/pause, next, previous, volume and a seek bar; they map to the Windows media keys too.
- Optional: pause phone music automatically when a PC call or video starts.

**Done when:** a thread with 1,000+ messages scrolls smoothly, and a message sent from the PC shows on the phone within a few seconds.

## 8. Photo browser (v0.4)

The phone opens a temporary SFTP server; LinkCraft browses the camera folder over it and shows a fast thumbnail grid.

**How it works**

1. LinkCraft asks the phone to start its SFTP server; the phone replies with IP, port, username and a one-time password over the encrypted link.
2. The core connects with a Rust SFTP client and lists DCIM/Camera and Screenshots, newest first.
3. Thumbnails: read each image, make a small preview on the PC, and cache it on disk keyed by path + size + date, so later visits are instant.
4. Open, save, drag to Explorer, or copy to clipboard; drag-out copies the full file.

**Edge cases**

- HEIC photos: Windows needs the HEIF extension to decode them; detect it and offer the link, or decode in Rust.
- Videos: show a play badge and a frame grab; open with the default player after download.
- Thousands of photos: load the grid in pages as you scroll.
- Delete from the PC is out of scope for v0.4 (read-only is safer).

**Done when:** the last 200 photos show as thumbnails in under 3 seconds on a second visit.

## 9. Own Android companion (v1.0)

A Kotlin + Jetpack Compose app that speaks the same protocol, so the PC side needs no changes when users switch from the stock app.

**Structure**

- A foreground service holds the connection, with a quiet ongoing notification (Android requires one).
- Modules mirror the PC plugins: notifications, clipboard, share, SMS, media, SFTP, battery.
- Compose UI: pair screen with QR scanner, device status, per-feature toggles, ArtCraft styling.

**Permissions, asked only when a feature is turned on**

| Feature | Android permission |
| --- | --- |
| Notifications | Notification access (system settings screen) |
| SMS | Read/send SMS, contacts |
| Photos | Read media images and video |
| Staying alive | Ignore battery optimisation; Android 14+ needs a declared foreground-service type |

**Distribution**

- Installed outside the Play Store, so SMS permissions aren't restricted.
- Signed APK published on GitHub Releases.
- The Windows app installs and updates the phone app over ADB (already set up for mirroring), so no manual APK download is needed.
- Setup walks the user through Android 13+ "Allow restricted settings" in the app's info screen; without it, notification access can't be granted to an app installed outside a store.
- Register a free limited-distribution (hobbyist) developer account before verification goes global in 2027 ([Android developer verification](https://developer.android.com/developer-verification/guides)); ADB installs keep working either way.

**Edge cases**

- Phone makers' aggressive battery killers (Samsung, Xiaomi): link to per-brand instructions during onboarding.

**Done when:** a user can uninstall the stock KDE Connect app, install LinkCraft, scan one QR code, and every v0.4 feature still works.

## 10. Installer, updates and signing

One signed installer that sets up everything the app needs, then updates itself quietly.

**Installer**

- Tauri's NSIS bundler: per-user install, no admin needed except for the firewall rules (one elevation prompt).
- Bundles scrcpy 5.x and adb; registers the toast app identity, autostart and the Explorer "Send to phone" entry.
- Uninstall removes firewall rules, autostart and the context-menu entry; keeps paired devices unless the user ticks "remove data".

**Updates**

- Tauri updater plugin checking GitHub Releases; updates are signed with LinkCraft's own update key and refused if the signature fails.
- Bundled scrcpy/adb update with LinkCraft releases, not separately.

**Code signing**

- Unsigned installers trigger SmartScreen warnings. Sign with Azure Trusted Signing or a standard code-signing certificate, from the CI pipeline.
- Microsoft Store (optional): it accepts a signed EXE/MSI installer, which gives an easy install path later.

**Done when:** a clean Windows 11 PC goes from download to paired phone with one installer run and no security warnings.

## 11. Security model

Only paired devices on a private network can talk to LinkCraft, everything is encrypted, and nothing leaves the local network.

- **Identity:** each install makes its own key pair and self-signed certificate on first run; the private key is stored encrypted with Windows DPAPI.
- **Trust:** a peer is trusted only if its certificate matches the one pinned at pairing; pairing needs a click on both devices plus the matching verification code.
- **Network:** listens only on Private-profile networks; no cloud relay, no account, no telemetry.
- **ADB:** the adb key stays in LinkCraft's data folder; mirroring needs the user's approval on the phone the first time.
- **SFTP:** one-time credentials per session, sent only over the encrypted link.
- **Updates:** signed releases only (section 10).
- **Received links and files:** links ask before opening (default); downloaded files keep Windows' "from another device" mark so SmartScreen still checks them.

**Done when:** an unpaired device on the same Wi-Fi gets nothing beyond discovery, and a changed certificate on a paired device forces re-pairing.

## 12. Testing strategy

Most tests run without a phone, using recorded packets; a short real-phone checklist gates each release.

| Layer | What | How |
| --- | --- | --- |
| Packet parsing | Every packet type in and out | Rust unit tests against recorded JSON packets in a `fixtures/` folder |
| Plugins | Notification, clipboard, share logic | Unit tests with a fake connection |
| Connection | Discovery, TLS, reconnect | Integration test: two LinkCraft cores talking to each other on localhost |
| Phone compatibility | Stock KDE Connect app, pinned version | Android emulator in a local test run; manual check on a real phone |
| UI | Window, toasts, tray | Playwright-style tests through tauri-driver for the main flows |
| Release | Full user journey | Checklist: install, pair, each feature's "done when", sleep/resume, uninstall |

**Recording fixtures:** a debug setting logs every decrypted packet the core sends and receives; copy real sessions into `fixtures/` (with personal content replaced) as new cases.
