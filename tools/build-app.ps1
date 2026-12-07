# Builds the app from the checkout this script is in (the main checkout or a
# task worktree) and puts gdv-live.exe in that checkout's rust/bin. Only the
# compiled libraries stay in the shared Cargo cache.
$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot '..\rust\Cargo.toml'
cargo build --release -p gdv-app --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$target = (cargo metadata --format-version 1 --no-deps --manifest-path $manifest | ConvertFrom-Json).target_directory
$bin = Join-Path $PSScriptRoot '..\rust\bin'
New-Item -ItemType Directory -Force -Path $bin | Out-Null
Copy-Item -LiteralPath (Join-Path $target 'release\gdv-live.exe') -Destination $bin -Force
Get-Item -LiteralPath (Join-Path $bin 'gdv-live.exe') | Select-Object FullName, Length, LastWriteTime
