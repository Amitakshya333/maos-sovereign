<#
.SYNOPSIS
    Build the MAOS Sovereign Windows desktop installer bundle (NSIS .exe + WiX .msi).

.DESCRIPTION
    1. Restores and builds web-gui/dist offline via npm ci --offline --ignore-scripts + npm run build.
    2. Builds the release sovereign.exe daemon/CLI offline (`cargo build --release --offline -p sovereign`).
    3. Stages sovereign.exe as the Tauri sidecar at
       desktop/src-tauri/binaries/sovereign-x86_64-pc-windows-msvc.exe.
    4. Runs `cargo tauri build --config tauri.bundle.conf.json` (offline) to bundle:
       - maos-sovereign-desktop.exe
       - sovereign.exe (sidecar)
       - web-gui/dist/, bots/, assets/templates/, recipes/, and sovereign.example.toml
       with `webviewInstallMode = { type = "skip" }`.
    5. Copies built installer(s) and writes a checksum manifest under OutDir (default: dist/windows).
#>
[CmdletBinding()]
param(
    [string]$OutDir = '',
    [ValidateSet('all', 'nsis', 'msi')]
    [string]$Targets = 'all',
    [switch]$SkipWebGui,
    [switch]$SkipReleaseBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$webGuiDir = Join-Path $repoRoot 'web-gui'
$tauriDir = Join-Path $repoRoot 'desktop\src-tauri'
$binariesDir = Join-Path $tauriDir 'binaries'
$sidecarDest = Join-Path $binariesDir 'sovereign-x86_64-pc-windows-msvc.exe'

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $repoRoot 'dist\windows'
}

function Invoke-StepCommand {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [Parameter(Mandatory)][string[]]$Arguments,
        [Parameter(Mandatory)][string]$WorkingDirectory,
        [Parameter(Mandatory)][string]$Label
    )
    Write-Host "==> $Label"
    Write-Host ("    [{0}] {1} {2}" -f $WorkingDirectory, $FilePath, ($Arguments -join ' '))
    Push-Location $WorkingDirectory
    try {
        & $FilePath @Arguments
        if ($LASTEXITCODE -ne 0) {
            throw "$Label failed with exit code $LASTEXITCODE."
        }
    } finally {
        Pop-Location
    }
}

foreach ($tool in @('cargo', 'node', 'npm')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "Required build tool '$tool' was not found on PATH."
    }
}

if ([string]::IsNullOrWhiteSpace($env:ORT_LIB_LOCATION)) {
    $ortCacheRoot = if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        Join-Path $env:LOCALAPPDATA 'ort.pyke.io\dfbin'
    } else {
        ''
    }
    if (-not [string]::IsNullOrWhiteSpace($ortCacheRoot) -and (Test-Path -LiteralPath $ortCacheRoot)) {
        $ortLib = Get-ChildItem -LiteralPath $ortCacheRoot -Recurse -Filter 'onnxruntime.lib' -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($ortLib) {
            $env:ORT_LIB_LOCATION = $ortLib.DirectoryName
            Write-Host "Resolved ORT_LIB_LOCATION: $($env:ORT_LIB_LOCATION)"
        }
    }
}

$tauriVersionOut = & cargo tauri --version 2>&1
if ($LASTEXITCODE -ne 0) {
    throw "cargo-tauri CLI is not installed (`cargo install tauri-cli --version ^2`). Output: $tauriVersionOut"
}
Write-Host "Using $tauriVersionOut"

if (-not $SkipWebGui) {
    Invoke-StepCommand -FilePath 'npm' -Arguments @('ci', '--prefix', $webGuiDir, '--offline', '--ignore-scripts') -WorkingDirectory $repoRoot -Label 'Restore web-gui dependencies offline'
    Invoke-StepCommand -FilePath 'npm' -Arguments @('--prefix', $webGuiDir, 'run', 'build') -WorkingDirectory $repoRoot -Label 'Build web-gui/dist'
}

$webGuiIndex = Join-Path $webGuiDir 'dist\index.html'
if (-not (Test-Path -LiteralPath $webGuiIndex)) {
    throw "web-gui/dist/index.html is missing at '$webGuiIndex'. Re-run without -SkipWebGui."
}

$cargoTargetDir = if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $env:CARGO_TARGET_DIR
} else {
    Join-Path $repoRoot 'target'
}

if (-not $SkipReleaseBuild) {
    Invoke-StepCommand -FilePath 'cargo' -Arguments @('build', '--release', '--offline', '-p', 'sovereign') -WorkingDirectory $repoRoot -Label 'Build release sovereign.exe offline'
}

$sovereignReleaseExe = Join-Path $cargoTargetDir 'release\sovereign.exe'
if (-not (Test-Path -LiteralPath $sovereignReleaseExe)) {
    throw "Release binary not found at '$sovereignReleaseExe'."
}

New-Item -ItemType Directory -Path $binariesDir -Force | Out-Null
Copy-Item -LiteralPath $sovereignReleaseExe -Destination $sidecarDest -Force
Write-Host "Staged sidecar: $sidecarDest"

$tauriArgs = @('tauri', 'build', '--config', 'tauri.bundle.conf.json', '--no-sign')
if ($Targets -ne 'all') {
    $tauriArgs += @('--bundles', $Targets)
}
$tauriArgs += @('--', '--offline')

# `cargo tauri build` rewrites Cargo.toml (`features = []`) and gen/schemas/*.json (CRLF) in place;
# restore them afterward if they were clean before the build so the working tree stays clean.
$tauriGeneratedToRestore = @()
if (Get-Command git -ErrorAction SilentlyContinue) {
    Push-Location $repoRoot
    try {
        foreach ($relPath in @('desktop/src-tauri/Cargo.toml', 'desktop/src-tauri/gen')) {
            $dirty = & git status --porcelain -- $relPath 2>$null
            if ($LASTEXITCODE -eq 0 -and [string]::IsNullOrWhiteSpace(($dirty -join ''))) {
                $tauriGeneratedToRestore += $relPath
            }
        }
    } finally {
        Pop-Location
    }
}

try {
    Invoke-StepCommand -FilePath 'cargo' -Arguments $tauriArgs -WorkingDirectory $tauriDir -Label "Build Tauri Windows installer(s) ($Targets)"
} finally {
    if ($tauriGeneratedToRestore.Count -gt 0) {
        Push-Location $repoRoot
        try {
            & git checkout -- @tauriGeneratedToRestore 2>$null
        } finally {
            Pop-Location
        }
    }
}

$tauriTargetDir = if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $env:CARGO_TARGET_DIR
} else {
    Join-Path $tauriDir 'target'
}

$bundleRoot = Join-Path $tauriTargetDir 'release\bundle'
$builtInstallers = [System.Collections.Generic.List[System.IO.FileInfo]]::new()

if ($Targets -in @('all', 'nsis')) {
    $nsisDir = Join-Path $bundleRoot 'nsis'
    if (Test-Path -LiteralPath $nsisDir) {
        Get-ChildItem -LiteralPath $nsisDir -Filter '*.exe' -File | ForEach-Object { $builtInstallers.Add($_) }
    }
}
if ($Targets -in @('all', 'msi')) {
    $msiDir = Join-Path $bundleRoot 'msi'
    if (Test-Path -LiteralPath $msiDir) {
        Get-ChildItem -LiteralPath $msiDir -Filter '*.msi' -File | ForEach-Object { $builtInstallers.Add($_) }
    }
}

if ($builtInstallers.Count -eq 0) {
    throw "No Windows installer artifacts (.exe/.msi) were produced under '$bundleRoot'."
}

New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$stagedRecords = [System.Collections.Generic.List[object]]::new()
foreach ($file in $builtInstallers) {
    $destPath = Join-Path $OutDir $file.Name
    Copy-Item -LiteralPath $file.FullName -Destination $destPath -Force
    $hash = (Get-FileHash -LiteralPath $destPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $stagedRecords.Add([ordered]@{
        name       = $file.Name
        path       = $destPath
        size_bytes = $file.Length
        sha256     = $hash
    })
    Write-Host ("Staged installer: {0} ({1} bytes, sha256={2})" -f $destPath, $file.Length, $hash)
}

$manifest = [ordered]@{
    product     = 'MAOS Sovereign'
    target      = 'x86_64-pc-windows-msvc'
    targets     = $Targets
    sidecar     = $sidecarDest
    installers  = $stagedRecords
}
$manifestPath = Join-Path $OutDir 'installers-manifest.json'
$manifest | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $manifestPath -Encoding UTF8
Write-Host "Wrote installer manifest: $manifestPath"
