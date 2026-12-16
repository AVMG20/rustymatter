Rustymatter for Linux

Install for the current user:
  install -Dm755 rustymatter ~/.local/bin/rustymatter
  cp -r share/* ~/.local/share/
  update-desktop-database ~/.local/share/applications 2>/dev/null || true

Needs: X11 or Wayland, Vulkan (Mesa is fine), fontconfig, a Secret Service provider
(GNOME Keyring, KWallet, KeePassXC) for the session token and encryption keys, and a
notification daemon for desktop notifications.

Data: ~/.local/share/dev.rustymatter.app   Cache: ~/.cache/dev.rustymatter.app
