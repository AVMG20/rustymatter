Rustymatter for Windows (64-bit, Windows 10 or later)

1. Unzip this folder anywhere, for example to your Desktop or Documents.
2. Double-click Rustymatter.exe.
3. The app is not code-signed, so Windows SmartScreen may say "Windows protected your PC".
   Click "More info", then "Run anyway". This is only asked the first time.
4. Enter your Mattermost server address (for example https://chat.example.com) and sign in.

Session tokens and encryption keys are stored in the Windows Credential Manager
(Windows Credentials, entries ending in .Rustymatter.mattermost-token and
.Rustymatter.e2ee-device). Data: %APPDATA%\dev.rustymatter.app,
cache: %LOCALAPPDATA%\dev.rustymatter.app. To uninstall, delete the folder and those two
directories.
