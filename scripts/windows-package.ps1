# Windows release exe: run on Windows after `cargo build --release` (fxc.exe compiles GPUI's
# shaders there). From macOS: scripts/windows-release.sh. The icon is embedded by build.rs.
#   pwsh scripts/windows-package.ps1   → dist/rustymatter-<version>-windows-x86_64.exe
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }
New-Item -ItemType Directory -Force -Path dist | Out-Null
Copy-Item "$target/release/rustymatter.exe" "dist/rustymatter-$version-windows-x86_64.exe"
Write-Host "dist/rustymatter-$version-windows-x86_64.exe"
