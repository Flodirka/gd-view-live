param(
    [string]$Exe = (Join-Path (cargo metadata --format-version 1 --no-deps --manifest-path (Join-Path $PSScriptRoot '../rust/Cargo.toml') | ConvertFrom-Json).target_directory 'release/examples/twitch-load.exe'),
    [int]$Seconds = 600
)

$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$Output = Join-Path ([IO.Path]::GetTempPath()) ('gdv-twitch-load-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
New-Item -ItemType Directory -Path $Output | Out-Null
$Profile = Join-Path $Output 'profile'
$Stdout = Join-Path $Output 'stdout.log'
$Stderr = Join-Path $Output 'stderr.log'
$ArgList = @($Seconds, ('"' + $Profile + '"'))
$Core = Start-Process -FilePath $Exe -ArgumentList $ArgList -WindowStyle Hidden -PassThru `
    -RedirectStandardOutput $Stdout -RedirectStandardError $Stderr
$Clock = [Diagnostics.Stopwatch]::StartNew()
$Samples = [Collections.Generic.List[object]]::new()
$NextSample = 0

while (-not $Core.HasExited) {
    if ($Clock.Elapsed.TotalSeconds -ge $NextSample) {
        $Core.Refresh()
        if ($Core.HasExited) { break }
        $Samples.Add([ordered]@{
            elapsed_seconds = [Math]::Round($Clock.Elapsed.TotalSeconds, 2)
            private_bytes = $Core.PrivateMemorySize64
        })
        $NextSample += 15
    }
    Start-Sleep -Milliseconds 250
}
$Samples | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Output 'private-bytes.json')
Get-Content -LiteralPath $Stdout
Write-Output "Measurements: $Output"
if ($Core.ExitCode -ne 0) {
    Get-Content -LiteralPath $Stderr
    throw "Twitch load check exited with code $($Core.ExitCode)"
}
