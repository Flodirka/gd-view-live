#Requires -Version 7.4
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][uri]$TwitchUrl,
    [Parameter(Mandatory)][uri]$YouTubeUrl,
    [Parameter(Mandatory)][string]$Output,
    [ValidateSet('smoke', 'matrix', 'soak', 'full')][string]$Mode = 'matrix',
    [ValidateRange(1, 10)][int]$Runs = 3
)

$ErrorActionPreference = 'Stop'
if ($TwitchUrl.Scheme -ne 'https' -or $TwitchUrl.Host -ne 'www.twitch.tv' -or
    $TwitchUrl.AbsolutePath -notmatch '^/popout/[^/]+/chat/?$' -or
    $YouTubeUrl.Scheme -ne 'https' -or $YouTubeUrl.Host -ne 'www.youtube.com' -or
    $YouTubeUrl.AbsolutePath -ne '/live_chat') {
    throw 'Pass public Twitch popout chat and YouTube live chat HTTPS URLs.'
}
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$Output = (New-Item -ItemType Directory -Path $Output).FullName
if ($Mode -eq 'full') {
    $argsForPhase = @{ Exe = $Exe; TwitchUrl = $TwitchUrl; YouTubeUrl = $YouTubeUrl; Runs = $Runs }
    foreach ($phase in @('matrix', 'soak')) {
        & $PSCommandPath @argsForPhase -Mode $phase -Output (Join-Path $Output $phase)
    }
    return
}
$combined = @('--shared', '--no-gpu', '--no-images', '--no-media', '--no-fonts', '--low', '--cleanup')
$cases = [ordered]@{
    'baseline' = @()
    'combined' = $combined
    'shared' = @('--shared')
    'no-gpu' = @('--no-gpu')
    'no-images' = @('--no-images')
    'no-media' = @('--no-media')
    'no-fonts' = @('--no-fonts')
    'low' = @('--low')
    'cleanup' = @('--cleanup')
}
if ($Mode -eq 'smoke') { $cases = [ordered]@{ 'combined' = $combined } }
if ($Mode -eq 'soak') { $cases = [ordered]@{ 'combined' = $combined } }

function Get-BrowserTree([int]$Root) {
    $all = Get-CimInstance Win32_Process -Filter "ProcessId=$Root OR Name='msedgewebview2.exe'" |
        Select-Object ProcessId, ParentProcessId, CommandLine, WorkingSetSize, PrivatePageCount, KernelModeTime, UserModeTime
    $rootProcess = $all | Where-Object ProcessId -eq $Root
    if (!$rootProcess) { throw 'The benchmark host exited before sampling.' }
    $queue = [Collections.Generic.Queue[object]]::new()
    $tree = [Collections.Generic.List[object]]::new()
    $queue.Enqueue($rootProcess)
    while ($queue.Count) {
        $process = $queue.Dequeue()
        $tree.Add($process)
        foreach ($child in $all | Where-Object ParentProcessId -eq $process.ProcessId) {
            $queue.Enqueue($child)
        }
    }
    $tree
}

$sampleSeconds = if ($Mode -eq 'soak') { @(1..180 | ForEach-Object { $_ * 60 }) } else { @(60) }
$repeats = if ($Mode -eq 'matrix') { $Runs } else { 1 }
for ($repeat = 1; $repeat -le $repeats; $repeat++) {
    foreach ($case in $cases.Keys) {
        $dir = (New-Item -ItemType Directory -Path (Join-Path $Output "$case-$repeat")).FullName
        $launch = @{
            FilePath = $Exe
            PassThru = $true
            WindowStyle = 'Hidden'
            Environment = @{
                GDV_T158_RUN_DIR = $dir
                GDV_T158_TWITCH_URL = $TwitchUrl.AbsoluteUri
                GDV_T158_YOUTUBE_URL = $YouTubeUrl.AbsoluteUri
            }
        }
        if ($cases[$case].Count) { $launch.ArgumentList = $cases[$case] }
        $process = Start-Process @launch
        $elapsed = [Diagnostics.Stopwatch]::StartNew()
        try {
            foreach ($target in $sampleSeconds) {
                $wait = [Math]::Max(0, $target - 10 - $elapsed.Elapsed.TotalSeconds)
                if ($process.WaitForExit([int]($wait * 1000))) { throw "$case probe exited early." }
                $before = @{}
                foreach ($entry in Get-BrowserTree $process.Id) {
                    $before[$entry.ProcessId] = [double]$entry.KernelModeTime + [double]$entry.UserModeTime
                }
                $cpuStart = $elapsed.Elapsed.TotalSeconds
                if ($process.WaitForExit(10000)) { throw "$case probe exited during sampling." }
                $tree = @(Get-BrowserTree $process.Id)
                $sample = $elapsed.Elapsed.TotalSeconds
                $ticks = 0.0
                foreach ($entry in $tree) {
                    $ticks += [Math]::Max(0, [double]$entry.KernelModeTime + [double]$entry.UserModeTime - $before[$entry.ProcessId])
                }
                [pscustomobject]@{
                    case = $case
                    run = $repeat
                    seconds = [Math]::Round($sample, 2)
                    processes = $tree.Count
                    browserProcesses = @($tree | Where-Object { $_.ProcessId -ne $process.Id -and $_.CommandLine -notmatch '--type=' }).Count
                    gpuProcesses = @($tree | Where-Object CommandLine -Match '--type=gpu-process').Count
                    privateMiB = [Math]::Round((($tree | Measure-Object PrivatePageCount -Sum).Sum / 1MB), 2)
                    workingSetMiB = [Math]::Round((($tree | Measure-Object WorkingSetSize -Sum).Sum / 1MB), 2)
                    cpuPercent = [Math]::Round($ticks / 1e5 / ($sample - $cpuStart), 2)
                } | ConvertTo-Json -Compress | Add-Content -LiteralPath (Join-Path $Output 'samples.jsonl')
            }
            $captureLog = Join-Path $dir 'capture.log'
            $counts = @{ twitch = 0; youtube = 0 }
            if (Test-Path -LiteralPath $captureLog) {
                foreach ($line in Get-Content -LiteralPath $captureLog) {
                    $fields = $line -split ' '
                    $counts[$fields[1]] = [Math]::Max($counts[$fields[1]], [int]$fields[2])
                }
            }
            [pscustomobject]@{
                case = $case
                run = $repeat
                twitchCaptured = $counts.twitch
                youtubeCaptured = $counts.youtube
            } | ConvertTo-Json -Compress | Add-Content -LiteralPath (Join-Path $Output 'capture.jsonl')
            if (!$counts.twitch -or !$counts.youtube) {
                Write-Warning "$case run $repeat did not capture public chat on both platforms."
                if ($Mode -eq 'smoke') { throw 'Choose active public chat URLs before benchmarking.' }
            }
        } finally {
            if (!$process.HasExited) { $process.Kill($true); $process.WaitForExit() }
            foreach ($name in @('twitch', 'youtube')) {
                $profile = Get-Item -LiteralPath (Join-Path $dir $name) -ErrorAction SilentlyContinue
                if ($profile -and $profile.PSIsContainer -and $profile.Parent.FullName -eq $dir -and
                    !($profile.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                    for ($attempt = 0; $attempt -lt 4; $attempt++) {
                        try {
                            Remove-Item -LiteralPath $profile.FullName -Recurse -Force -ErrorAction Stop
                            break
                        } catch {
                            if ($attempt -eq 3) { Write-Warning "Temporary profile cleanup failed for $case run $repeat." }
                            else { Start-Sleep -Milliseconds 500 }
                        }
                    }
                }
            }
        }
    }
}
