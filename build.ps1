# Builds TinyNotch.exe with Rust. The GNU toolchain brings its own linker, so Visual Studio isn't needed.
$ErrorActionPreference = 'Stop'
if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) { throw 'Install Rust from https://rustup.rs first, then open a new terminal.' }
rustup run --install stable-x86_64-pc-windows-gnu cargo build --release --locked --manifest-path "$PSScriptRoot\Cargo.toml" --target-dir "$PSScriptRoot\target"
if ($LASTEXITCODE) { throw 'Build failed' }
Copy-Item "$PSScriptRoot\target\release\TinyNotch.exe" "$PSScriptRoot\TinyNotch.exe"
'Built TinyNotch.exe'
