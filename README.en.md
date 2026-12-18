# MailAggregator

[简体中文](README.md) | English

A multi-account email client for Windows, Linux, macOS and Android, written in Rust with Tauri 2 and Svelte. It is a rewrite of [MailAggregator](https://github.com/wzxklm/MailAggregator).

## Features

- Unified inbox, with views by account and folder; mark read, star, move, delete, attachments
- Finds server settings automatically; supports browser sign-in (Gmail, Outlook, Fastmail), app passwords and authorization codes (QQ, 163 and others)
- Real-time delivery (IMAP IDLE) with new mail notifications, and an optional SOCKS5 proxy for each account
- Compose, reply and forward; sent mail is saved to the Sent folder
- Translate and summarize messages through any OpenAI-compatible service, using your own endpoint and key
- Two-step verification codes (TOTP)
- Export accounts and two-step codes to an encrypted file and import them on another device (passwords and sign-in tokens included)
- English and Chinese interface

Passwords, tokens and two-step verification secrets are stored encrypted, and the master key is kept in the system keystore (Windows Credential Manager, macOS Keychain, Linux Secret Service, Android Keystore). Mail is stored unencrypted in a local database. Message bodies are shown in an isolated view that runs no scripts and blocks remote images by default.

## Install

Download from [Releases](https://github.com/wzxklm/mailaggregator-rs/releases):

| System | File | Notes |
|---|---|---|
| Windows 10/11 | `*-setup.exe` | Not code-signed, so SmartScreen shows a warning: choose “More info → Run anyway” |
| macOS 11 or later | `*.dmg` (`aarch64` for Apple silicon, `x64` for Intel) | Not notarized by Apple: allow it in “System Settings → Privacy & Security” |
| Linux | `*.deb` or `*.AppImage` | Requires glibc 2.35 or later. Without Secret Service, you can use a master password instead |
| Android 7 or later | `*.apk` | Allow installing apps from unknown sources |

Each release includes `SHA256SUMS` for verifying downloads. The SHA-256 of the APK signing certificate is `fa6ebb7e7413c01832b8d39a6303359e6e75129f0c53544e458049ed2b178aa1`.

By default, Android checks for new mail about every 15 minutes. To be notified immediately, turn on “Receive new mail in real time” in Settings. Some Android phones close background apps aggressively; on those you may also need to allow auto-start and turn off battery optimization for the app.

## Client IDs for browser sign-in

The OAuth client IDs in [`crates/auth/providers.json`](crates/auth/providers.json) come from Thunderbird, so the sign-in page shows Thunderbird, and they may stop working at any time. To use your own, register client IDs with each provider and replace the values in that file. No other code needs to change.

## Build

Requires Rust stable, Node.js 22 and the [Tauri system dependencies](https://v2.tauri.app/start/prerequisites/).

```bash
cd app
npm ci
npx tauri build
```

The project layout and test commands are described in [CLAUDE.md](CLAUDE.md) (in Chinese).

## Releasing

1. Change `version` in `Cargo.toml`. It is the only place the version is set.
2. Optional: push a branch whose name starts with `release/` to build and check the packages without creating a release.
3. Push a tag with the same version, for example `v0.1.0`.
4. GitHub Actions builds and checks the packages for every platform, then creates a draft release. Review it and publish it by hand.

Windows and macOS signing certificates are optional. The Android signing key is required when pushing a tag. The repository secrets needed are listed at the top of [`release.yml`](.github/workflows/release.yml). If the Android key is lost, installed copies can no longer be updated, so keep a backup.

## License

[PolyForm Noncommercial 1.0.0](LICENSE): noncommercial use only.
