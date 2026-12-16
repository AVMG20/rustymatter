# Windows release zip: run on Windows after `cargo build --release` (fxc.exe compiles GPUI's
# shaders there). From macOS: scripts/windows-release.sh. The icon is embedded by build.rs.
#   pwsh scripts/windows-package.ps1   → dist/rustymatter-<version>-windows-x86_64.zip
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }
$dir = "dist/rustymatter-$version"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
Copy-Item "$target/release/rustymatter.exe" "$dir/Rustymatter.exe"
Copy-Item "packaging/windows/README.txt" "$dir/README.txt"
Compress-Archive -Force -Path $dir -DestinationPath "dist/rustymatter-$version-windows-x86_64.zip"
Write-Host "dist/rustymatter-$version-windows-x86_64.zip"
