# Platforms: macOS, Linux, Windows

macOS is the primary platform and behaves exactly as before the port. Linux and Windows build from
the same tree; the differences are all `cfg`-gated.

| Area | macOS | Linux | Windows |
|---|---|---|---|
| E2EE identity | Keychain item `Rustymatter.e2ee-device`, account `<server>\|<user id>` (`e2ee::storage::PlatformStorage`) | Secret Service, same service/account/blob | Credential Manager, same service/account/blob |
| E2EE trust data | `<data>/e2ee/<host>-<user>.json` (public keys only, 0600) | same file | same file (profile ACL) |
| Copy key… / Paste key… (Settings ▸ Encryption) | yes | yes | yes |
| Session tokens | Keychain `Rustymatter.mattermost-token` | Secret Service, same service/account | Credential Manager |
| Data dir (`dirs::data_dir`) | `~/Library/Application Support/dev.rustymatter.app` | `~/.local/share/dev.rustymatter.app` | `%APPDATA%\dev.rustymatter.app` |
| Cache (`dirs::cache_dir`) | `~/Library/Caches/dev.rustymatter.app` | `~/.cache/dev.rustymatter.app` | `%LOCALAPPDATA%\dev.rustymatter.app` |
| Downloads | `~/Downloads` | XDG download dir | Known folder Downloads (names sanitised for `\*?"<>\|`) |
| Notifications | NSUserNotificationCenter, click opens the post, dock badge, bounce | freedesktop notifications (notify-rust/zbus), click ("default" action) opens the post; no badge/bounce | toasts (notify-rust); no click routing, badge or bounce |
| Sleep/wake | NSWorkspace + SCDynamicStore network changes | 20 s timer gap check (`session::wake::gap`) | same |
| WebSocket wait | mio on the socket fd | same | mio on a cloned socket, re-armed per wait, woken at least every 2 s |
| Shortcuts | `cmd-…` | `ctrl-…` via `actions::key()`; labels via `actions::label()` (`Ctrl+Shift+N`) | same as Linux |
| ⌘H / ⌥⌘H / ⌘M | bound | not bound | not bound |
| ⌘W | hides the app | Ctrl+W minimizes | same |
| Last window closed | app keeps running | app quits | app quits |
| Title bar | traffic lights inset | client-side decorations (gpui-component draws buttons, border, resize) — falls back to server decorations without a compositor | caption buttons via gpui-component `TitleBar` |
| Menu bar | native | none (GPUI has no menu bar here; the actions keep their shortcuts and toolbar buttons) | none |
| Dev driver (`RUSTYMATTER_DRIVE`) | Unix socket + forced frames | Unix socket (`cmd-` in `key` = ctrl) | not available |
| `GPUI_SNAPSHOT` | yes (vendored Apple renderer) | no — use `xwd` under Xvfb | no |

Linux secret store: a Secret Service provider (GNOME Keyring, KWallet, KeePassXC) must be running.
Without one, sign-in still works but the token isn't saved (warning in the log) and E2EE shows the
error instead of loading keys. Windows Credential Manager blobs are limited to 2560 bytes: an
identity with many previous keys (after repeated resets) would no longer fit.

## Building

- macOS: `cargo build`, `./bundle.sh` (unchanged).
- Linux: `scripts/linux-build.sh build|test|run|release` (Docker, `rust:1-bookworm` + GPUI deps).
  `run` starts the debug build under Xvfb with Mesa llvmpipe (GL) against the local test server and
  writes a screenshot. Mesa lavapipe (Vulkan) renders but presents a black window under Xvfb, so the
  script hides the Vulkan ICDs (`VK=1` to try lavapipe anyway). `release` writes
  `dist/rustymatter-<version>-linux-<arch>.tar.gz` (binary, `.desktop` with the `mmauth://` /
  `rustymatter://` handlers, icon, README). No AppImage yet: `linuxdeploy --appdir AppDir -e
  rustymatter -d packaging/linux/rustymatter.desktop -i assets/icon/AppIcon.png --output appimage`
  on an x86_64 host would make one from the same files.
  Native deps (Debian names): `libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev
  libvulkan-dev libfontconfig-dev libfreetype-dev libssl-dev`; at runtime Vulkan or GL (Mesa).
- Windows: on Windows, `cargo build --release` then `pwsh scripts/windows-package.ps1` →
  `dist/rustymatter-<version>-windows-x86_64.exe` (the bare exe is the release; from macOS,
  `scripts/windows-release.sh` builds the same exe). From macOS/Linux, `scripts/windows-cross.sh
  check|build` cross-compiles with cargo-xwin in Docker; GPUI's D3D11 shaders need `fxc.exe`, so
  cross debug builds embed placeholder shaders (link, but render nothing) and cross release builds
  fail. Release builds hide the console (`windows_subsystem = "windows"`).
- CI: `.github/workflows/ci.yml` builds, tests and packages on macos/ubuntu/windows-latest.
  Tests run as `cargo test --bin rustymatter` plus the crates with `-p`: with `--workspace`, gpui
  turns on serde_json's `preserve_order` for the crypto crate too, and its
  `blob_round_trip_keeps_keys_and_history` key-order assertion fails (on every OS).
