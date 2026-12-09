# Measures any program the same way: start it, wait, then sum its whole process tree.
# Working set = RAM in use now. Private = memory no other program shares (commit).
# CPU = average over the last 10 seconds, in percent of one core.
# Window = time from process start until Windows reports its main window; empty for a program with no window.
# Usage: .\measure.ps1 -Exe <path> [-ArgList a,b] [-Seconds 30] [-Runs 3] [-ProfileVar NAME] [-EnvVars @{K='V'}]
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [string[]]$ArgList = @(),
    [int]$Seconds = 30,
    [int]$Runs = 3,
    [string]$ProfileVar = '',
    [hashtable]$EnvVars = @{}
)

function Get-Tree([int]$RootId) {
    $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, WorkingSetSize, PrivatePageCount, KernelModeTime, UserModeTime
    $byParent = $all | Group-Object ParentProcessId -AsHashTable -AsString
    $tree = @()
    $queue = New-Object System.Collections.Queue
    $root = $all | Where-Object ProcessId -eq $RootId
    if (-not $root) { return @() }
    $queue.Enqueue($root)
    while ($queue.Count -gt 0) {
        $p = $queue.Dequeue()
        $tree += $p
        $kids = $byParent["$($p.ProcessId)"]
        if ($kids) { foreach ($k in $kids) { if ($k.ProcessId -ne $p.ProcessId) { $queue.Enqueue($k) } } }
    }
    return $tree
}

function Get-CpuTicks($tree) {
    ($tree | Measure-Object -Property KernelModeTime -Sum).Sum + ($tree | Measure-Object -Property UserModeTime -Sum).Sum
}

function Get-Median([double[]]$values) {
    if ($null -eq $values -or $values.Count -eq 0) { return $null }
    $sorted = $values | Sort-Object
    return $sorted[[math]::Floor($sorted.Count / 2)]
}

$results = @()
for ($run = 1; $run -le $Runs; $run++) {
    $profileDir = $null
    if ($ProfileVar) {
        $profileDir = Join-Path $env:TEMP ("gdv-measure-" + [guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $profileDir | Out-Null
        Set-Item -Path "env:$ProfileVar" -Value $profileDir
    }
    foreach ($k in $EnvVars.Keys) { Set-Item -Path "env:$k" -Value $EnvVars[$k] }

    if ($ArgList.Count -gt 0) { $proc = Start-Process -FilePath $Exe -ArgumentList $ArgList -PassThru }
    else { $proc = Start-Process -FilePath $Exe -PassThru }
    $start = [Diagnostics.Stopwatch]::StartNew()
    $windowMs = $null
    while ($start.Elapsed.TotalSeconds -lt ($Seconds - 10)) {
        $proc.Refresh()
        if ($proc.MainWindowHandle -ne [IntPtr]::Zero) { $windowMs = [math]::Round(((Get-Date) - $proc.StartTime).TotalMilliseconds, 1); break }
        Start-Sleep -Milliseconds 5
    }

    $rest = ($Seconds - 10) - $start.Elapsed.TotalSeconds
    if ($rest -gt 0) { Start-Sleep -Milliseconds ([int]($rest * 1000)) }
    $t1 = Get-CpuTicks (Get-Tree $proc.Id)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds 10
    $tree = Get-Tree $proc.Id
    $t2 = Get-CpuTicks $tree
    $elapsed = $clock.Elapsed.TotalSeconds

    $results += [pscustomobject]@{
        run          = $run
        processes    = @($tree).Count
        windowMs     = $windowMs
        names        = (($tree | Group-Object Name | ForEach-Object { "$($_.Name) x$($_.Count)" }) -join ', ')
        workingSetMiB = [math]::Round((($tree | Measure-Object WorkingSetSize -Sum).Sum) / 1MB, 1)
        privateMiB   = [math]::Round((($tree | Measure-Object PrivatePageCount -Sum).Sum) / 1MB, 1)
        cpuPercent   = [math]::Round((($t2 - $t1) / 1e7) / $elapsed * 100, 2)
    }

    & taskkill.exe /PID $proc.Id /T /F | Out-Null
    Start-Sleep -Seconds 3
    foreach ($k in $EnvVars.Keys) { Remove-Item -Path "env:$k" -ErrorAction SilentlyContinue }
    if ($profileDir) {
        Remove-Item -Path "env:$ProfileVar" -ErrorAction SilentlyContinue
        Remove-Item -Recurse -Force $profileDir -ErrorAction SilentlyContinue
    }
}

[pscustomobject]@{
    exe           = Split-Path $Exe -Leaf
    args          = ($ArgList -join ' ')
    seconds       = $Seconds
    runs          = $results
    medianWorkingSetMiB = Get-Median ($results | ForEach-Object workingSetMiB)
    medianPrivateMiB    = Get-Median ($results | ForEach-Object privateMiB)
    medianCpuPercent    = Get-Median ($results | ForEach-Object cpuPercent)
    medianProcesses     = Get-Median ($results | ForEach-Object processes)
    medianWindowMs      = Get-Median ($results | Where-Object { $null -ne $_.windowMs } | ForEach-Object windowMs)
} | ConvertTo-Json -Depth 4
