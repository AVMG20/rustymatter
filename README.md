# Rustymatter

A desktop client for [Mattermost](https://mattermost.com), written in Rust with [GPUI](https://www.gpui.rs).
It runs on macOS, Linux and Windows. MIT licensed.

![Rustymatter showing a channel with code blocks, a collapsed thread and reactions](site/img/channel.png)

The layout follows Discord: servers and people with unread direct messages in a rail on the left,
channels next to it, and threads, search and pinned messages in a panel on the right. It connects to
any Mattermost server through the standard REST API and WebSocket, without a server plugin.

## Features

- Channels, direct and group messages, collapsed reply threads, a Threads view and drafts (synced with the server).
- Markdown with syntax-highlighted code blocks, images, link previews, an emoji picker with custom emoji, and a Giphy GIF picker.
- Search for messages and files (`from:`, `in:`, `before:`, `after:`), recent mentions, pinned and saved messages.
- Custom status, Do Not Disturb with an end time, typing indicators, desktop notifications.
- Voice calls on servers with Mattermost's [Calls](https://docs.mattermost.com/end-user-guide/collaborate/make-calls.html) plugin: ringing, mute, who is speaking, echo cancellation and noise suppression. No screen sharing or video.
- Several servers at once. A local SQLite cache shows your messages before the app reconnects and queues messages sent while offline.
- End-to-end encrypted direct and group messages (see below).
- Keyboard shortcuts: `⌘K` jumps to a channel, person or setting, `⌘⇧F` searches everywhere. The full list is in Settings.

## Download

Ready-made builds are on the [releases page](https://github.com/AVMG20/rustymatter/releases):

- macOS (Apple silicon): `Rustymatter-macos-arm64.zip`. Unzip and move Rustymatter to Applications.
  The app is not notarized yet: the first time, right-click it and choose **Open**.
- Windows (64-bit, Windows 10 or later): `Rustymatter-windows-x86_64.exe`. Put it anywhere and
  run it; there is nothing to install. It is not signed yet: when SmartScreen warns, click
  **More info** and then **Run anyway**. Sign-in tokens and encryption keys are kept in the
  Windows Credential Manager, data in `%APPDATA%\dev.rustymatter.app` and the cache in
  `%LOCALAPPDATA%\dev.rustymatter.app`; to uninstall, delete the exe and those two folders.

Linux users build it from source (below).

## Build

You need a current stable Rust toolchain ([rustup.rs](https://rustup.rs)).

### macOS

Needs the Xcode command line tools (`xcode-select --install`). macOS 13 or later.

```sh
./bundle.sh            # builds target/Rustymatter.app
./bundle.sh --install  # and copies it to /Applications
```

### Linux

<!-- TODO(port): confirm the package list and any desktop-file/icon steps once the Linux port lands. -->
Needs the development packages for Vulkan, Wayland, X11 (xkbcommon), fontconfig and ALSA. On Debian or Ubuntu:

```sh
sudo apt install libvulkan-dev libwayland-dev libxkbcommon-x11-dev libfontconfig-dev libasound2-dev
cargo build --release
./target/release/rustymatter
```

### Windows

<!-- TODO(port): confirm once the Windows port lands. -->
Needs the MSVC build tools (Visual Studio Build Tools with the C++ workload).

```powershell
cargo build --release
.\target\release\rustymatter.exe
```

## End-to-end encryption

Rustymatter encrypts direct and group messages end to end, in an existing Mattermost E2EE format
that other clients also use, so people on different clients can read each other's encrypted
messages. The format is described in [docs/e2ee-format.md](docs/e2ee-format.md).

- Each device has an X25519 key for key agreement and an Ed25519 key for signatures. Public keys are
  published in the user's Mattermost profile; the server only ever stores ciphertext.
- A message key encrypts the text and attachments with AES-256-GCM and is wrapped for each recipient
  device with HPKE.
- Keys are trusted on first use. When someone's keys change, the app warns you and does not use the new
  keys until you accept them. Compare the 60-digit code in the **Compare keys** dialog to mark a person
  as verified.
- The lock in the composer turns encryption on or off for each conversation. Channels are never encrypted.
- Keys move to another computer of the same user by key transfer, confirmed with a short code, or by
  hand with **Copy key…** and **Paste key…** in Settings → Encryption.
- Envelopes and key transfers are cross-checked against Apple's CryptoKit in `crates/crypto/tests/cryptokit/`.

The crypto lives in `crates/crypto`; the app side in `src/e2ee`.

### Bring your existing encryption key (macOS)

If another app on this Mac already has an encryption key for your account, you can use that key in
Rustymatter, so the encrypted messages sent to it are readable here too.

1. Copy the key to the clipboard without showing it:

   ```sh
   security find-generic-password -s Swiftymost.e2ee-device -w | pbcopy
   ```

   macOS asks for permission to use the keychain item; allow it. If you have keys for more than one
   account, add `-a '<account>'` to pick one. Keychain Access shows the account (server address and
   user id, `https://chat.example.com|abc123…`) when you search for the item name in the command.
2. In Rustymatter open Settings → Encryption, click **Paste key…** for that account, paste, check the
   device id it shows and confirm.
3. Empty the clipboard: `pbcopy < /dev/null`.

Rustymatter keeps its previous key for reading older messages. Contacts you marked as verified in the
other app are not copied: compare keys with them again to get the check mark back.

## Development

A local Mattermost server in Docker, with test users, for development and tests:

```sh
scripts/dev-server.sh                 # start and seed http://127.0.0.1:8065
scripts/demo-seed.sh                  # the invented "Quillfish Labs" demo team used for screenshots
scripts/shots.sh                      # screenshots for the website → site/img/
```

`RUSTYMATTER_DEV_URL` and `RUSTYMATTER_DEV_TOKEN` make the app connect to a server without the login
screen or the Keychain. `RUSTYMATTER_DRIVE=/tmp/rm.sock` lets `scripts/drive.py` click and type in the app
for UI tests (`src/devdrive.rs` lists the commands). `RUSTYMATTER_DEV_FAULTS=/tmp/faults` makes requests to a
local server fail or wait while that file exists (lines like `fail POST /posts` or `delay 7000 POST /posts`). `RUSTYMATTER_PERF=1 RUST_LOG=info` logs the
CPU time of every frame and how many message rows it rendered. The architecture is described in `DESIGN.md`.

The website is in `site/`: static HTML and CSS, no build step.

## License

MIT, see [LICENSE](LICENSE).

`vendor/gpui_platform_apple` is a modified copy of a crate from the Zed project and keeps its Apache-2.0
license. Icons are from [Lucide](https://lucide.dev) (ISC). Emoji data is from
[emojibase](https://emojibase.dev) (MIT). The full list of third-party code and data, with the
licenses of all Rust dependencies, is in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Rustymatter is not affiliated with Mattermost, Inc.
