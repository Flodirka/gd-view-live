# Removes every task worktree whose branch is merged into develop, with its
# folder, and deletes the merged branch. A worktree with uncommitted changes is
# kept and reported. A branch with no commits of its own (its tip is on the
# first-parent line of develop) is a task not started yet and is kept. Run from
# the main checkout when a task branch is merged.
param([string]$Into = 'develop')

$ErrorActionPreference = 'Stop'
$merged = @(git branch --merged $Into --format '%(refname:short)')
$mainLine = @{}
git rev-list --first-parent $Into | ForEach-Object { $mainLine[$_] = $true }
$blocks = (git worktree list --porcelain) -join "`n" -split "`n`n"

foreach ($block in $blocks | Select-Object -Skip 1) {
    $path = ($block -split "`n" | Where-Object { $_ -like 'worktree *' }) -replace '^worktree ', ''
    $branch = ($block -split "`n" | Where-Object { $_ -like 'branch refs/heads/*' }) -replace '^branch refs/heads/', ''
    if (-not $branch -or $merged -notcontains $branch -or $branch -eq $Into) { continue }
    if ($mainLine.ContainsKey((git rev-parse $branch))) { continue }
    if (Test-Path -LiteralPath $path) {
        git worktree remove $path
        if ($LASTEXITCODE -ne 0) { Write-Output "kept $path ($branch): uncommitted changes"; continue }
    }
    git branch -d $branch | Out-Null
    Write-Output "removed $path ($branch)"
}
git worktree prune
