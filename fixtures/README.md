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
