#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Test', 'Diagnostic', 'Public')]
    [string] $Variant,

    [Parameter(Mandatory)]
    [ValidatePattern('^[0-9]{1,5}\.[0-9]{1,5}\.[0-9]{1,5}(-rc[1-9][0-9]*)?$')]
    [string] $Version,

    [Parameter(Mandatory)]
    [string] $OutputDirectory,

    [string] $Repository = (Join-Path $PSScriptRoot '../..'),
    [string] $Makensis = 'makensis.exe',
    [string] $Bootstrapper,
    [string] $FontLicenseDirectory = (Join-Path $PSScriptRoot 'licenses'),
    [switch] $CheckOnly,
    [string] $AppExecutable
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$numericVersion = $Version.Split('-')[0]
if ($numericVersion.Split('.') | Where-Object { [int]$_ -gt 65535 }) {
    throw 'Each version field must fit in the Windows version resource.'
}
if ($CheckOnly -xor [bool]$AppExecutable) {
    throw 'CheckOnly requires AppExecutable. An installer always builds its own executable.'
}

$repo = (Resolve-Path -LiteralPath $Repository).Path
$compiler = (Get-Command $Makensis -CommandType Application).Source
$isTestBuild = $Variant -eq 'Test'
$isDiagnostic = $Variant -eq 'Diagnostic'
# The build ships the official OAuth client IDs (docs/PLATFORMS.md, API sign-in).
$officialClients = [ordered]@{
    GDV_TWITCH_CLIENT_ID = -not [string]::IsNullOrWhiteSpace($env:GDV_TWITCH_CLIENT_ID)
    GDV_GOOGLE_CLIENT_ID = -not [string]::IsNullOrWhiteSpace($env:GDV_GOOGLE_CLIENT_ID)
    GDV_GOOGLE_TOKEN_SERVICE = -not [string]::IsNullOrWhiteSpace($env:GDV_GOOGLE_TOKEN_SERVICE)
}
if (-not $isTestBuild -and -not $CheckOnly -and ($officialClients.Values -contains $false)) {
    throw 'A public build needs GDV_TWITCH_CLIENT_ID, GDV_GOOGLE_CLIENT_ID and GDV_GOOGLE_TOKEN_SERVICE.'
}
$displayVersion = if ($isTestBuild) { "$Version-test" } elseif ($isDiagnostic) { "$Version-diagnostic" } else { $Version }
$baseName = "GDViewLive-setup-$displayVersion-x64"
if ($CheckOnly) { $baseName += '-check' }
$installerName = "$baseName.exe"
$manifestName = "$baseName.manifest.json"
$manifestPath = Join-Path $OutputDirectory $manifestName
$buildId = [DateTime]::UtcNow.ToString("yyyyMMdd'T'HHmmss'Z'")
$revision = git -C $repo rev-parse --short=12 HEAD
if ($LASTEXITCODE -eq 0) {
    git -C $repo diff --quiet HEAD --
    if ($LASTEXITCODE -ne 0) { $revision += '-modified' }
    $buildId = "$revision-$buildId"
}
$installerPath = Join-Path $OutputDirectory $installerName
if ((Test-Path -LiteralPath $manifestPath) -or (Test-Path -LiteralPath $installerPath)) {
    throw 'The output already exists. Choose a new output directory.'
}

$overlayFiles = @(Get-Content -LiteralPath (Join-Path $PSScriptRoot 'overlay-files.txt'))
if (($overlayFiles | Sort-Object -Unique).Count -ne $overlayFiles.Count) {
    throw 'The overlay file list contains duplicate paths.'
}
foreach ($file in $overlayFiles) {
    if ($file -notmatch '^[a-z0-9][a-z0-9_-]*(/[a-z0-9][a-z0-9_-]*)*\.[a-z0-9]+(\.[a-z0-9]+)*$') {
        throw "Invalid overlay path: $file"
    }
}

foreach ($entry in @('overlay.html', 'preview.html')) {
    $html = Get-Content -Raw -LiteralPath (Join-Path $repo "app/$entry")
    $references = [regex]::Matches($html, '(?i)\b(?:src|href)\s*=\s*["'']([^"'']+)["'']')
    foreach ($reference in $references) {
        $relative = $reference.Groups[1].Value -replace '^\./', ''
        if ($overlayFiles -cnotcontains $relative) {
            throw "$entry references a file outside the overlay allowlist: $relative"
        }
    }
}

$fontLicenses = @('roboto.txt', 'courier-prime.txt', 'merriweather.txt')
$missingFontLicenses = @($fontLicenses | Where-Object {
    -not (Test-Path -LiteralPath (Join-Path $FontLicenseDirectory $_) -PathType Leaf)
})
if ($missingFontLicenses.Count -and -not $CheckOnly) {
    throw "Missing font license text files in the font license directory: $($missingFontLicenses -join ', ')"
}
if (-not $CheckOnly -and -not $Bootstrapper) {
    throw 'Pass the Microsoft WebView2 Evergreen bootstrapper with -Bootstrapper.'
}

$features = [ordered]@{
    'gdv-core' = 'diagnostics'
    'gdv-adapter-twitch' = 'dev-read-other-channel'
    'gdv-adapter-youtube' = 'dev-read-other-channel'
}
$rustManifest = Join-Path $repo 'rust/Cargo.toml'
$cargoArguments = @('--locked', '--manifest-path', $rustManifest, '-p', 'gdv-app', '--no-default-features')
if ($isTestBuild) {
    $cargoArguments += '--features'
    $cargoArguments += ($features.Keys | ForEach-Object { "$_/$($features[$_])" }) -join ','
} elseif ($isDiagnostic) {
    $cargoArguments += @('--features', 'gdv-core/live-diagnostics')
}

$stage = Join-Path ([System.IO.Path]::GetTempPath()) "gdv-package-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    $bootstrapperRecord = $null
    if ($Bootstrapper) {
        $source = Get-Item -LiteralPath $Bootstrapper
        if ($source.Name -ne 'MicrosoftEdgeWebview2Setup.exe' -or $source.PSIsContainer) {
            throw 'The bootstrapper must be MicrosoftEdgeWebview2Setup.exe.'
        }
        Copy-Item -LiteralPath $source.FullName -Destination (Join-Path $stage 'MicrosoftEdgeWebview2Setup.exe')
        $bootstrapperPath = Join-Path $stage 'MicrosoftEdgeWebview2Setup.exe'
        $signature = Get-AuthenticodeSignature -LiteralPath $bootstrapperPath
        if ($signature.Status -ne 'Valid' -or
            $signature.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'Microsoft Corporation') {
            throw 'The WebView2 bootstrapper must have a valid Microsoft Corporation signature.'
        }
        $bootstrapperRecord = [ordered]@{
            file = $source.Name
            bytes = (Get-Item -LiteralPath $bootstrapperPath).Length
            sha256 = (Get-FileHash -LiteralPath $bootstrapperPath -Algorithm SHA256).Hash
        }
    }

    $featureEvidence = $null
    if (-not $CheckOnly) {
        $hostInfo = & rustc -vV
        if ($LASTEXITCODE -ne 0 -or $hostInfo -notcontains 'host: x86_64-pc-windows-msvc' -or
            ($env:CARGO_BUILD_TARGET -and $env:CARGO_BUILD_TARGET -ne 'x86_64-pc-windows-msvc')) {
            throw 'Use the x86_64-pc-windows-msvc Rust toolchain and build target.'
        }

        $tree = & cargo tree @cargoArguments --target x86_64-pc-windows-msvc --edges normal,build --prefix none --format '{p}|{f}'
        if ($LASTEXITCODE -ne 0) { throw 'Cargo could not resolve the package features.' }
        $featureEvidence = [ordered]@{}
        foreach ($package in $features.Keys) {
            $resolved = @($tree | Where-Object { $_ -clike "$package v*|*" } | ForEach-Object {
                (($_ -split '\|', 2)[1] -replace ' \(\*\)$', '').Split(',')
            } | Where-Object { $_ } | Sort-Object -Unique)
            $expected = $isTestBuild -or ($isDiagnostic -and $package -eq 'gdv-core')
            if (-not ($tree -clike "$package v*|*") -or
                ($resolved -ccontains $features[$package]) -ne $expected -or
                ($package -eq 'gdv-core' -and ($resolved -ccontains 'live-diagnostics') -ne $isDiagnostic)) {
                throw "Unexpected feature resolution for $package."
            }
            if ($resolved -match '^(testkit|test-control|standin)$') {
                throw "Fixture features reached the installer build for $package."
            }
            $featureEvidence[$package] = $resolved
        }
        # Panic messages keep the source path of every library. Neutral names replace this PC's folders.
        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
        $metadata = & cargo metadata --locked --manifest-path $rustManifest --no-deps --format-version 1 | ConvertFrom-Json
        $previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
        $previousBuild = $env:GDV_BUILD_ID
        $previousVersion = $env:GDV_BUILD_VERSION
        try {
            $env:GDV_BUILD_ID = $buildId
            $env:GDV_BUILD_VERSION = $displayVersion
            $env:CARGO_ENCODED_RUSTFLAGS = @(
                "--remap-path-prefix=$cargoHome=cargo"
                "--remap-path-prefix=$($metadata.target_directory)=target"
                "--remap-path-prefix=$repo=gd-view-live"
            ) -join [char]0x1F
            $artifacts = & cargo build @cargoArguments --release --bin gdv-live --message-format json-render-diagnostics |
                ForEach-Object {
                    $message = ConvertFrom-Json -InputObject $_
                    if ($message.reason -eq 'compiler-artifact' -and $message.target.name -eq 'gdv-live' -and $message.executable) {
                        $message.executable
                    }
                }
        } finally {
            $env:GDV_BUILD_ID = $previousBuild
            $env:GDV_BUILD_VERSION = $previousVersion
            $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
        }
        if ($LASTEXITCODE -ne 0 -or @($artifacts).Count -ne 1) {
            throw 'Cargo did not produce the release executable.'
        }
        $AppExecutable = $artifacts
    }

    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead((Resolve-Path -LiteralPath $AppExecutable).Path))
    try {
        if ($reader.ReadUInt16() -ne 0x5A4D) { throw 'The executable must be a Windows PE file.' }
        $reader.BaseStream.Position = 0x3C
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'The executable must target Windows x64.'
        }
    } finally {
        $reader.Dispose()
    }

    $payload = [ordered]@{
        'gdv-live.exe' = $AppExecutable
        'LICENSE.txt' = Join-Path $repo 'LICENSE'
        'THIRD_PARTY_NOTICES.md' = Join-Path $repo 'THIRD_PARTY_NOTICES.md'
        'licenses/lucide.txt' = Join-Path $repo 'rust/crates/app/design/icons/LICENSE'
    }
    foreach ($file in $overlayFiles) {
        $payload["overlays/$file"] = Join-Path $repo "app/$file"
    }
    foreach ($license in $fontLicenses) {
        if ($license -notin $missingFontLicenses) {
            $payload["licenses/$license"] = Join-Path $FontLicenseDirectory $license
        }
    }

    $installedFiles = @()
    $installation = @()
    $uninstallation = @()
    $directories = @()
    foreach ($relative in $payload.Keys) {
        $path = $relative.Replace('/', '\')
        $destination = Join-Path $stage "payload\$path"
        $directory = Split-Path -Parent $path
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $destination) | Out-Null
        Copy-Item -LiteralPath $payload[$relative] -Destination $destination
        $installPath = '$INSTDIR'
        if ($directory) { $installPath += "\$directory" }
        $installation += '!insertmacro InstallFile "' + $installPath + '" "' + $path + '"'
        if ($relative -ne 'gdv-live.exe') { $uninstallation += 'Delete "$INSTDIR\' + $path + '"' }
        while ($directory) {
            if ($directory -notin $directories) { $directories += $directory }
            $directory = Split-Path -Parent $directory
        }
        $installedFiles += [ordered]@{
            file = $relative
            bytes = (Get-Item -LiteralPath $destination).Length
            sha256 = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash
        }
    }
    $installation | Set-Content -Encoding Ascii -LiteralPath (Join-Path $stage 'install-files.nsh')
    $uninstallation | Set-Content -Encoding Ascii -LiteralPath (Join-Path $stage 'uninstall-files.nsh')
    $directories | Sort-Object Length -Descending | ForEach-Object { 'RMDir "$INSTDIR\' + $_ + '"' } |
        Set-Content -Encoding Ascii -LiteralPath (Join-Path $stage 'uninstall-directories.nsh')

    $embedded = foreach ($platform in @('twitch', 'youtube')) {
        $source = "rust/crates/adapter-$platform/src/website.js"
        [ordered]@{
            source = $source
            sha256 = (Get-FileHash -LiteralPath (Join-Path $repo $source) -Algorithm SHA256).Hash
        }
    }
    $estimatedKiB = [Math]::Ceiling(($installedFiles.bytes | Measure-Object -Sum).Sum / 1KB)
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'gdv-live.nsi') -Destination $stage
    Push-Location -LiteralPath $stage
    try {
        $defines = @("/DOUTPUT_FILE=$installerName", "/DDISPLAY_VERSION=$displayVersion",
            "/DFILE_VERSION=$numericVersion.0", "/DESTIMATED_KIB=$estimatedKiB",
            '/DBOOTSTRAPPER=MicrosoftEdgeWebview2Setup.exe')
        if ($CheckOnly -and -not $bootstrapperRecord) {
            & $compiler /PPO @defines gdv-live.nsi | Out-Null
        } else {
            & $compiler /WX @defines gdv-live.nsi
        }
        if ($LASTEXITCODE -ne 0) { throw 'NSIS failed to process the installer script.' }
    } finally {
        Pop-Location
    }

    # A public file must not name the account or the folders of the build PC.
    if (-not $CheckOnly) {
        $private = @($env:USERPROFILE, $repo, $metadata.target_directory) | ForEach-Object {
            [regex]::Escape($_.Replace('\', '/')).Replace('/', '[\\/]+')
        }
        foreach ($file in Get-ChildItem -LiteralPath (Join-Path $stage 'payload') -Recurse -File) {
            $bytes = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($file.FullName)).Replace("`0", '')
            if ($bytes -match "(?i)$($private -join '|')") { throw "$($file.Name) contains a local path: $($Matches[0])" }
        }
    }

    $manifest = [ordered]@{
        version = $displayVersion
        build_id = if ($CheckOnly) { $null } else { $buildId }
        variant = $Variant
        check_only = [bool]$CheckOnly
        nsis_check = if ($CheckOnly -and -not $bootstrapperRecord) { 'preprocess' } else { 'compile' }
        cargo_features = $featureEvidence
        official_clients_set = $officialClients
        installed_files = $installedFiles
        generated_installed_files = @('uninstall.exe')
        website_capture_inputs = @($embedded)
        webview2_bootstrapper = $bootstrapperRecord
        missing_font_license_files = $missingFontLicenses
        installer_sha256 = if ($CheckOnly) { $null } else {
            (Get-FileHash -LiteralPath (Join-Path $stage $installerName) -Algorithm SHA256).Hash
        }
    }
    $manifest | ConvertTo-Json -Depth 6 | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $stage $manifestName)
    New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
    if (-not $CheckOnly) {
        [IO.File]::Copy((Join-Path $stage $installerName), (Join-Path (Get-Item -LiteralPath $OutputDirectory).FullName $installerName))
    }
    [IO.File]::Copy((Join-Path $stage $manifestName), (Join-Path (Get-Item -LiteralPath $OutputDirectory).FullName $manifestName))
    Write-Output "Manifest: $manifestPath"
    if (-not $CheckOnly) { Write-Output "Installer: $installerPath" }
} finally {
    $resolvedStage = (Get-Item -LiteralPath $stage).FullName
    if ((Split-Path -Parent $resolvedStage) -eq ([System.IO.Path]::GetTempPath().TrimEnd('\')) -and
        (Split-Path -Leaf $resolvedStage) -match '^gdv-package-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $resolvedStage -Recurse -Force
    }
}
