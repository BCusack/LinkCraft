# Windows development setup

LinkCraft is a Windows app, so develop and test on Windows. Builds from a `\\wsl$\` path are slow; clone to a normal folder.

## Install

1. **Rust:** run `rustup-init.exe` from <https://rustup.rs> with the default MSVC toolchain. Let it install the Visual Studio C++ Build Tools ("Desktop development with C++"). `rust-toolchain.toml` adds rustfmt and clippy automatically.
2. **Node.js 22+** (LTS) and **Git**.
3. **GitHub CLI** (`winget install GitHub.cli`), then `gh auth login` and `gh auth refresh -h github.com -s workflow`.
4. **cargo-deny** (licence checks): `cargo install cargo-deny --locked`.
5. WebView2 ships with Windows 11; nothing to install.

## Get the code

```powershell
git clone https://github.com/BCusack/LinkCraft.git C:\dev\LinkCraft
cd C:\dev\LinkCraft
gh pr list            # pick up any open PR branch: gh pr checkout <number>
cd app; npm ci; npm run build; cd ..
cargo test --workspace
```

## Phone

- Stock **KDE Connect** app (Play Store or F-Droid) until the LinkCraft companion exists.
- Phone and PC on the same Wi-Fi; set that network to **Private** in Windows (Settings → Network & internet → Wi-Fi → your network → Network profile type).
- First run of `linkcraft-cli`: allow the Windows Firewall prompt for **Private networks only**.
- Developer mode / USB debugging is **not** needed until mirroring (#6, scrcpy over adb). Leave it off until then.

## Data

`linkcraft-cli info` prints the data folder (certificate, private key and paired devices), normally `%APPDATA%\ArtCraft\LinkCraft\data`. Deleting it resets the PC's identity; the phone then needs to unpair and pair again.
