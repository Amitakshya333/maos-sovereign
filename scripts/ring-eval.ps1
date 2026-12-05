[CmdletBinding()]
param(
    [string]$Filter,
    [ValidateRange(1, 100)][int]$Runs = 1,
    [switch]$Enforce,
    [switch]$Scripted,
    [switch]$SkipBuild,
    [string]$Config = 'C:\maos-sovereign\sovereign.toml',
    [string]$CsvPath = 'C:\maos-sovereign-wt\ring_eval_results.csv',
    [string]$MailpitBin,
    [switch]$KeepData
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$lockPath = 'C:\maos-sovereign-wt\gpu.lock'
$lockStartedAt = $null
$locked = $false

function Acquire-GpuLock {
    param([Parameter(Mandatory)][string]$LockPath)
    $parent = Split-Path -Parent $LockPath
    if (-not (Test-Path -LiteralPath $parent)) { throw "GPU lock directory not found: $parent" }
    if (Test-Path -LiteralPath $LockPath) {
        $age = ((Get-Date).ToUniversalTime() - (Get-Item -LiteralPath $LockPath).LastWriteTimeUtc).TotalMinutes
        if ($age -gt 30) { Remove-Item -LiteralPath $LockPath -Force }
        else {
            $holder = (Get-Content -LiteralPath $LockPath -Raw -ErrorAction SilentlyContinue).Trim()
            throw ("GPU lock is active ({0:N1} min old, holder='{1}'): {2}" -f $age, $holder, $LockPath)
        }
    }
    [void](New-Item -ItemType File -Path $LockPath -ErrorAction Stop)
    Set-Content -LiteralPath $LockPath -Value ("{0} {1} {2} RINGEVAL" -f $env:COMPUTERNAME, $PID, (Get-Date -Format o))
}
function Release-GpuLock {
    param([Parameter(Mandatory)][string]$LockPath, [Parameter(Mandatory)][datetime]$StartedAt)
    try {
        $procs = @(Get-Process -Name 'llama-server' -ErrorAction SilentlyContinue | Where-Object { try { $_.StartTime -ge $StartedAt.AddSeconds(-2) } catch { $false } })
        foreach ($proc in $procs) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        $until = (Get-Date).AddSeconds(5)
        while ((Get-Date) -lt $until) {
            $still = @(Get-Process -Name 'llama-server' -ErrorAction SilentlyContinue | Where-Object { try { $_.StartTime -ge $StartedAt.AddSeconds(-2) } catch { $false } })
            if ($still.Count -eq 0) { break }
            Start-Sleep -Milliseconds 150
        }
    } catch {}
    Remove-Item -LiteralPath $LockPath -Force -ErrorAction SilentlyContinue
}

try {
    if (-not $Scripted) {
        if (-not (Test-Path -LiteralPath $Config -PathType Leaf)) { throw "Config not found: $Config" }
        $Config = (Resolve-Path -LiteralPath $Config).Path
        $lockStartedAt = Get-Date
        Acquire-GpuLock -LockPath $lockPath
        $locked = $true
    }
    $extraCargoArgs = @()
    if ([string]::IsNullOrWhiteSpace($env:ORT_LIB_LOCATION)) {
        $ortLib = $null
        if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
            $ortCacheRoot = Join-Path $env:LOCALAPPDATA 'ort.pyke.io\dfbin'
            if (Test-Path -LiteralPath $ortCacheRoot) {
                $ortLib = Get-ChildItem -LiteralPath $ortCacheRoot -Recurse -Filter 'onnxruntime.lib' -ErrorAction SilentlyContinue | Select-Object -First 1
            }
        }
        if ($ortLib) {
            $env:ORT_LIB_LOCATION = $ortLib.DirectoryName
        } elseif ($Scripted) {
            $extraCargoArgs = @('--features', 'sovereign-kb/ort-load-dynamic')
        }
    }
    if (-not $SkipBuild) {
        Push-Location $repo
        try { cargo build -p sovereign --tests @extraCargoArgs; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE } }
        finally { Pop-Location }
    }
    $env:RING_EVAL_CONFIG = $Config
    $env:RING_EVAL_FILTER = $Filter
    $env:RING_EVAL_RUNS = "$Runs"
    $env:RING_EVAL_OUT = $CsvPath
    $env:RING_EVAL_ENFORCE = if ($Enforce) { '1' } else { '0' }
    $env:RING_EVAL_KEEP = if ($KeepData) { '1' } else { '0' }
    if ($MailpitBin) { $env:RING_EVAL_MAILPIT_BIN = $MailpitBin }
    Push-Location $repo
    try {
        if ($Scripted) { cargo test -p sovereign --test ring_eval @extraCargoArgs -- scripted --nocapture }
        else { cargo test -p sovereign --test ring_eval @extraCargoArgs -- live --ignored --nocapture --test-threads=1 }
        $code = $LASTEXITCODE
    } finally { Pop-Location }
    exit $code
} finally {
    if ($locked) { Release-GpuLock -LockPath $lockPath -StartedAt $lockStartedAt }
}
