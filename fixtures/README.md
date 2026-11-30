# Fixtures

Recorded KDE Connect protocol packets used by unit tests, so tests never need a phone.

## Layout

```
fixtures/
  <packet-type>/          e.g. kdeconnect.identity/, kdeconnect.battery/
    <name>.json           one packet per file, exactly as sent on the wire (one JSON object)
```

Name files after what they show, for example `stock-app-1.32-charging.json`, and note the KDE Connect app version they came from.

## Rules

- Remove personal data before committing: device names, device IDs, phone numbers, contact names, notification and SMS text, clipboard content, file names. Replace with obvious placeholders (`"Test Phone"`, `"00000000-0000-0000-0000-000000000001"`, `"Hello"`).
- Every packet type the core parses or sends has at least one fixture and a parse/serialise test against it.
- Record packets with the opt-in debug packet log only.

## Current fixtures

The files below were written by hand from the protocol description, not recorded from a phone. Replace each with a recorded packet (same file name, personal data removed) once the stock app is paired, and note the app version here.

| File | Source |
| --- | --- |
| `kdeconnect.identity/android-udp.json` | synthetic |
| `kdeconnect.identity/pre-tls.json` | synthetic (LinkCraft's own pre-TLS identity) |
| `kdeconnect.pair/request.json`, `reject.json` | synthetic |
| `kdeconnect.battery/charging.json`, `low.json` | synthetic |
| `kdeconnect.battery.request/request.json` | synthetic |
| `kdeconnect.notification/full.json`, `conversation.json`, `cancel.json` | synthetic |
| `kdeconnect.notification.request/cancel.json` | synthetic |
| `kdeconnect.notification.reply/reply.json` | synthetic |
| `kdeconnect.notification.action/open.json` | synthetic |
| `kdeconnect.clipboard/text.json`, `kdeconnect.clipboard.connect/text.json` | synthetic |
