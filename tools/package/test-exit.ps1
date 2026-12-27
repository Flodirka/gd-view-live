#requires -Version 5.1
# Run against a Diagnostic build on an interactive Windows desktop.
[CmdletBinding()]
param([string] $App = (Join-Path $PSScriptRoot '../../build/gdv-live.exe'))

$ErrorActionPreference = 'Stop'
if (-not ('GdvExitWindow' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class GdvExitWindow {
    private delegate bool Visit(IntPtr window, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(Visit callback, IntPtr param);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] private static extern int GetClassName(IntPtr hwnd, System.Text.StringBuilder cls, int size);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, int msg, int w, int l);
    public static IntPtr Find(int process, string name) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((window, param) => {
            uint pid;
            GetWindowThreadProcessId(window, out pid);
            if (pid != process) return true;
            var cls = new System.Text.StringBuilder(128);
            GetClassName(window, cls, cls.Capacity);
            if (cls.ToString() != name) return true;
            found = window;
            return false;
        }, IntPtr.Zero);
        return found;
    }
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hwnd, int cmd);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hwnd);
}
'@
}
$profileDir = Join-Path ([IO.Path]::GetTempPath()) ("gdv-exit-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $profileDir | Out-Null
$start = New-Object Diagnostics.ProcessStartInfo
$start.FileName = (Resolve-Path -LiteralPath $App).Path
$start.UseShellExecute = $false
$start.EnvironmentVariables['GDV_PROFILE_DIR'] = $profileDir
$start.EnvironmentVariables['GDV_OVERLAY_PORT'] = '0'
$start.EnvironmentVariables['GDV_RELAY_PORT'] = '0'
$start.EnvironmentVariables['GDV_DIAGNOSTICS'] = '1'

# Reuse the profile to exercise single-instance release and separate recordings.
$run = 0
foreach ($mode in 'event-target', 'minimized', 'autostart', 'open') {
    $run++
    $minimized = $mode -ne 'open'
    $start.Arguments = if ($mode -eq 'autostart') { '--gdv-autostart' } else { '' }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(15)
        do {
            Start-Sleep -Milliseconds 100
            $process.Refresh()
            if ($process.HasExited -or [DateTime]::UtcNow -gt $deadline) { throw 'No main window' }
            $hwnd = [GdvExitWindow]::Find($process.Id, 'Window Class')
        } until ($hwnd -ne [IntPtr]::Zero)
        $ports = @(Get-NetTCPConnection -OwningProcess $process.Id -State Listen)
        if ($ports.Count -lt 2) { throw 'Missing overlay or relay listener' }
        if ($minimized -and $mode -ne 'autostart') {
            [void][GdvExitWindow]::ShowWindowAsync($hwnd, 6) # SW_MINIMIZE
        }
        Start-Sleep -Milliseconds 750
        if ([GdvExitWindow]::IsIconic($hwnd) -ne $minimized) { throw 'Unexpected window state' }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        # The process API may choose either window. Exercise both destinations explicitly.
        $sent = switch ($mode) {
            'event-target' {
                $target = [GdvExitWindow]::Find($process.Id, 'Winit Thread Event Target')
                if ($target -eq [IntPtr]::Zero) { throw 'No event target' }
                [GdvExitWindow]::PostMessage($target, 16, 0, 0) # WM_CLOSE
            }
            'minimized' { [GdvExitWindow]::PostMessage($hwnd, 16, 0, 0) }
            default { $process.Refresh(); $process.CloseMainWindow() }
        }
        if (!$sent -or !$process.WaitForExit(10000)) {
            throw "Close timed out ($mode)"
        }
        $timer.Stop()
        if ($process.ExitCode -ne 0) { throw "Exit code $($process.ExitCode)" }
        $open = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners()
        if ($open | Where-Object { $_.Port -in $ports.LocalPort }) { throw 'Listener still open' }
        $runs = @(Get-ChildItem "$profileDir/diagnostics/run-*.jsonl" | Sort-Object Name)
        if ($runs.Count -ne $run) { throw 'Missing recording' }
        $samples = @(Get-Content -LiteralPath $runs[-1].FullName | ForEach-Object { ConvertFrom-Json $_ })
        if (!$samples[-1].finished -or @($samples | Where-Object finished).Count -ne 1) {
            throw 'Expected exactly one final sample at the end of the run'
        }
        "mode=$mode exit_ms=$($timer.ElapsedMilliseconds) samples=$($samples.Count) finished=true"
    } finally {
        if (!$process.HasExited) { $process.Kill(); $process.WaitForExit() }
        $process.Dispose()
    }
}
if ((Resolve-Path -LiteralPath $profileDir).Path -eq [IO.Path]::GetFullPath($profileDir)) {
    Remove-Item -LiteralPath $profileDir -Recurse -Force
}
