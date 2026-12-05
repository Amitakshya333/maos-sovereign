<#
.SYNOPSIS
    Clean-profile offline Windows installer end-to-end verification for MAOS Sovereign.

.DESCRIPTION
    Tests an isolated, zero-network, zero-GPU-call offline install and execution flow on Windows:
      1. Creates an isolated clean user profile (`USERPROFILE`, `LOCALAPPDATA`, `APPDATA`, `HOME`,
         `MAOS_DATA_DIR`, `SOVEREIGN_CONFIG`, `MAOS_AUDIT_KEY_DIR`) under `%TEMP%\maos-clean-e2e-<pid>`
         while preserving Cargo/Rustup offline toolchain caches for `scripts/e2e.ps1`.
      2. Silently installs the built Windows installer (`.exe` NSIS via `/S /NS /D=<clean_install_dir>`
         or `.msi` WiX via administrative `msiexec /a ... /qn TARGETDIR=<clean_install_dir>`).
      3. Verifies installed payload files (`maos-sovereign-desktop.exe`, `sovereign.exe`,
         `web-gui/dist/index.html`, `bots/*.toml`, `assets/templates/base.{docx,pptx}`).
      4. Stages a separate model pack via `scripts/package-model-pack.ps1` (`HardLink` by default,
         or `Copy`), without modifying `C:\maos\demo\industrial` or `~/.cache`.
      5. Generates an installed `sovereign.toml` pointing to the staged model pack + installed
         resources, and runs `<installed>\sovereign.exe verify-pack` (`--pack-dir` and `--config`).
      6. Executes installed `<installed>\sovereign.exe` CLI (`ingest --no-vision`, `search`,
         `audit verify`) and daemon (`/api/health`, `/api/status` hybrid+audit_ok, `/api/bots` 5 bots,
         `/api/netmon` clean + 0 external connections, `/api/kb/search`, `/api/audit/verify`, `/`,
         401/403 security & ingest confinement checks), plus Ring demo checks when
         `-EnableRingDemo` (`/api/ring/config` enabled, Mailpit UI `:8025`,
         `sovereign ring --dry-run` plan, overlay markers in the desktop binary).
      7. Runs `cargo test -p sovereign-netmon --offline` canary/socket snapshot verification and
         records host NIC/elevation status (including Windows 11 Home unelevated Admin NIC-disable
         prerequisite when physical adapters remain Up).
      8. Runs `scripts/e2e.ps1` (CPU-only, zero GPU calls).
      9. Cleans up spawned daemon processes, silent NSIS uninstall/registry entries created by the
         run, and temporary install/profile directories in `finally` unless `-KeepTemp` is set.

.PARAMETER InstallerPath
    Path to the built NSIS `.exe` or WiX `.msi` installer. When omitted, discovers the newest
    installer under `dist\windows\` or `desktop\src-tauri\target\release\bundle\`.

.PARAMETER PackMode
    Model pack staging mode passed to `scripts/package-model-pack.ps1`: `HardLink` (default,
    zero extra NTFS disk space on same volume) or `Copy`.

.PARAMETER ModelPackDir
    Destination directory for the staged model pack (defaults to `<TempRoot>\model-pack`).

.PARAMETER TempRoot
    Isolated temp root for clean profile, install target, data_dir, and workspace
    (defaults to `%TEMP%\maos-clean-e2e-<pid>`).

.PARAMETER SourceConfig
    Optional source TOML passed to `scripts/package-model-pack.ps1` (defaults to local `sovereign.toml`, then `sovereign.example.toml`).

.PARAMETER Port
    Loopback TCP port for the installed `sovereign.exe daemon` (0 = 7341 if free, else ephemeral).

.PARAMETER SkipLlamaRuntimeInPack
    Do not pass `-IncludeLlamaRuntime` to `scripts/package-model-pack.ps1`.

.PARAMETER EnableRingDemo
    Stage the demo Ring config (`[ring] enabled = true`, `[ring.mail]`, and
    `[ring.mail.demo_server]` from `-MailpitBin`) into the model pack and
    installed `sovereign.toml`, and run the Ring install checks (config
    endpoint, Mailpit UI, `sovereign ring --dry-run`, overlay registration).
    Defaults to $true; pass `-EnableRingDemo:$false` to skip Ring entirely.

.PARAMETER MailpitBin
    Path to the Mailpit demo mail server binary, staged into the model pack
    when `-EnableRingDemo` is set (defaults to the staged
    `C:\maos-sovereign\mail\mailpit.exe`).

.PARAMETER ReuseExistingPack
    If `-ModelPackDir` already contains `pack-manifest.json` and `sovereign.pack.toml`, skip staging.

.PARAMETER SkipRepoE2e
    Skip invoking `scripts/e2e.ps1`.

.PARAMETER KeepTemp
    Preserve temporary directories and skip uninstalling the temp install directory on exit.
#>
[CmdletBinding()]
param(
    [string]$InstallerPath = '',
    [ValidateSet('HardLink', 'Copy')][string]$PackMode = 'HardLink',
    [string]$ModelPackDir = '',
    [string]$TempRoot = '',
    [string]$SourceConfig = '',
    [int]$Port = 0,
    [switch]$SkipLlamaRuntimeInPack,
    [bool]$EnableRingDemo = $true,
    [string]$MailpitBin = 'C:\maos-sovereign\mail\mailpit.exe',
    [switch]$ReuseExistingPack,
    [switch]$SkipRepoE2e,
    [switch]$KeepTemp
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Net.Http

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$demoCorpusDir = 'C:\maos\demo\industrial'
$packagePackScript = Join-Path $PSScriptRoot 'package-model-pack.ps1'
$repoE2eScript = Join-Path $PSScriptRoot 'e2e.ps1'
$isWindowsHost = ($env:OS -eq 'Windows_NT') -or ($PSVersionTable.PSVersion.Major -ge 6 -and $IsWindows)

if (-not $isWindowsHost) {
    throw 'scripts/offline-install-e2e.ps1 targets Windows NSIS/MSI offline installation.'
}

$results = [System.Collections.Generic.List[object]]::new()
function Add-StepResult {
    param(
        [Parameter(Mandatory)][string]$Step,
        [Parameter(Mandatory)][ValidateSet('PASS', 'FAIL', 'SKIP')][string]$Status,
        [Parameter(Mandatory)][string]$Detail
    )
    $script:results.Add([pscustomobject]@{
        Step   = $Step
        Status = $Status
        Detail = $Detail
    })
    $tag = "[$Status]"
    Write-Host ("{0,-6} {1}: {2}" -f $tag, $Step, $Detail)
}

function Format-TomlPath {
    param([Parameter(Mandatory)][string]$PathValue)
    return (($PathValue -replace '\\', '/') -replace '"', '\"')
}

function Resolve-CallerPath {
    param([Parameter(Mandatory)][string]$RawPath)
    if ([System.IO.Path]::IsPathRooted($RawPath)) {
        return [System.IO.Path]::GetFullPath($RawPath)
    }
    return [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $RawPath))
}

function Find-DefaultInstaller {
    param([Parameter(Mandatory)][string]$RepoRootPath)
    $searchDirs = @(
        (Join-Path $RepoRootPath 'dist\windows'),
        (Join-Path $RepoRootPath 'desktop\src-tauri\target\release\bundle\nsis'),
        (Join-Path $RepoRootPath 'desktop\src-tauri\target\release\bundle\msi')
    )
    if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $searchDirs += @(
            (Join-Path $env:CARGO_TARGET_DIR 'release\bundle\nsis'),
            (Join-Path $env:CARGO_TARGET_DIR 'release\bundle\msi')
        )
    }

    $candidates = [System.Collections.Generic.List[System.IO.FileInfo]]::new()
    foreach ($dir in $searchDirs) {
        if (-not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        Get-ChildItem -LiteralPath $dir -File -ErrorAction SilentlyContinue | Where-Object {
            $_.Extension -in @('.exe', '.msi')
        } | ForEach-Object { $candidates.Add($_) }
    }

    $exePick = @($candidates | Where-Object { $_.Extension -ieq '.exe' } | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1)
    if ($exePick.Count -gt 0) { return $exePick[0].FullName }

    $msiPick = @($candidates | Where-Object { $_.Extension -ieq '.msi' } | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1)
    if ($msiPick.Count -gt 0) { return $msiPick[0].FullName }

    return ''
}

function Test-TcpPortAvailable {
    param([Parameter(Mandatory)][int]$CandidatePort)
    try {
        $ipProps = [System.Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties()
        $active = @($ipProps.GetActiveTcpListeners() | Where-Object { $_.Port -eq $CandidatePort })
        if ($active.Count -gt 0) {
            return $false
        }
    } catch {}

    $listener = $null
    try {
        $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, $CandidatePort)
        $listener.ExclusiveAddressUse = $true
        $listener.Start()
        return $true
    } catch {
        return $false
    } finally {
        if ($null -ne $listener) {
            try { $listener.Stop() } catch {}
        }
    }
}

function Get-FreeLoopbackPort {
    for ($attempt = 0; $attempt -lt 12; $attempt++) {
        $listener = $null
        $candidate = 0
        try {
            $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
            $listener.Start()
            $candidate = ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
        } finally {
            if ($null -ne $listener) {
                try { $listener.Stop() } catch {}
            }
        }
        if ($candidate -gt 0 -and (Test-TcpPortAvailable -CandidatePort $candidate)) {
            return $candidate
        }
    }
    throw 'Failed to allocate an unused loopback TCP port.'
}

function Invoke-NativeCommand {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [Parameter()][string[]]$Arguments = @(),
        [Parameter(Mandatory)][string]$WorkingDirectory,
        [switch]$StreamOutput
    )
    if (-not (Test-Path -LiteralPath $FilePath) -and -not (Get-Command $FilePath -ErrorAction SilentlyContinue)) {
        throw "Executable not found: $FilePath"
    }
    $prevLocation = Get-Location
    $prevEap = $ErrorActionPreference
    $lines = [System.Collections.Generic.List[string]]::new()
    $exitCode = -1
    try {
        Set-Location -LiteralPath $WorkingDirectory
        $ErrorActionPreference = 'Continue'
        $global:LASTEXITCODE = -1
        & $FilePath @Arguments 2>&1 | ForEach-Object {
            $text = if ($null -eq $_) {
                ''
            } elseif ($_ -is [System.Management.Automation.ErrorRecord]) {
                $_.Exception.Message
            } else {
                $_.ToString()
            }
            $lines.Add($text)
            if ($StreamOutput) {
                Write-Host $text
            }
        }
        $exitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
        Set-Location -LiteralPath $prevLocation
    }
    return [pscustomobject]@{
        ExitCode = $exitCode
        Output   = ($lines -join [Environment]::NewLine)
        Lines    = $lines
    }
}

function Invoke-HttpProbe {
    param(
        [Parameter(Mandatory)][System.Net.Http.HttpClient]$Client,
        [Parameter(Mandatory)][string]$Url,
        [object]$Token = $null,
        [object]$Origin = $null,
        [string]$Method = 'GET',
        [object]$JsonBody = $null
    )
    $req = $null
    $resp = $null
    try {
        $httpMethod = if ($Method.ToUpperInvariant() -eq 'POST') {
            [System.Net.Http.HttpMethod]::Post
        } else {
            [System.Net.Http.HttpMethod]::Get
        }
        $req = [System.Net.Http.HttpRequestMessage]::new($httpMethod, $Url)
        if ($null -ne $Token -and -not [string]::IsNullOrEmpty([string]$Token)) {
            [void]$req.Headers.TryAddWithoutValidation('Authorization', ("Bearer {0}" -f [string]$Token))
        }
        if ($null -ne $Origin) {
            [void]$req.Headers.TryAddWithoutValidation('Origin', [string]$Origin)
        }
        if ($null -ne $JsonBody) {
            $req.Content = [System.Net.Http.StringContent]::new([string]$JsonBody, [System.Text.Encoding]::UTF8, 'application/json')
        }
        $resp = $Client.SendAsync($req).GetAwaiter().GetResult()
        $bytes = $resp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
        $body = if ($null -ne $bytes -and $bytes.Length -gt 0) {
            [System.Text.Encoding]::UTF8.GetString($bytes)
        } else {
            ''
        }
        $contentType = ''
        if ($null -ne $resp.Content.Headers.ContentType) {
            $contentType = $resp.Content.Headers.ContentType.ToString()
        }
        return [pscustomobject]@{
            StatusCode  = [int]$resp.StatusCode
            ContentType = $contentType
            Body        = $body
        }
    } finally {
        if ($null -ne $resp) { $resp.Dispose() }
        if ($null -ne $req) { $req.Dispose() }
    }
}

function Stop-ProcessTree {
    param([Parameter(Mandatory)][System.Diagnostics.Process]$Process)
    try {
        $rootPid = $Process.Id
        $allProcs = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Select-Object ProcessId, ParentProcessId)
        $toKill = [System.Collections.Generic.List[int]]::new()
        $queue = [System.Collections.Generic.Queue[int]]::new()
        $seen = [System.Collections.Generic.HashSet[int]]::new()
        $queue.Enqueue($rootPid)
        [void]$seen.Add($rootPid)
        while ($queue.Count -gt 0) {
            $curr = $queue.Dequeue()
            foreach ($p in $allProcs) {
                $childPid = [int]$p.ProcessId
                if ([int]$p.ParentProcessId -eq $curr -and $seen.Add($childPid)) {
                    $toKill.Add($childPid)
                    $queue.Enqueue($childPid)
                }
            }
        }
        for ($i = $toKill.Count - 1; $i -ge 0; $i--) {
            Stop-Process -Id $toKill[$i] -Force -ErrorAction SilentlyContinue
        }
        if (-not $Process.HasExited) {
            Stop-Process -Id $rootPid -Force -ErrorAction SilentlyContinue
            [void]$Process.WaitForExit(5000)
        }
    } catch {}
}

function Build-InstalledConfigFromPackToml {
    param(
        [Parameter(Mandatory)][string]$PackTomlPath,
        [Parameter(Mandatory)][string]$PackDirPath,
        [Parameter(Mandatory)][int]$BindPort,
        [Parameter(Mandatory)][string]$DataDirPath,
        [Parameter(Mandatory)][string]$WorkspaceDirPath,
        [Parameter(Mandatory)][string]$WebGuiDistPath,
        [Parameter(Mandatory)][string]$BotsDirPath,
        [Parameter(Mandatory)][string]$TemplatesDirPath,
        [Parameter(Mandatory)][string]$IngestRootPath
    )
    if (-not (Test-Path -LiteralPath $PackTomlPath -PathType Leaf)) {
        throw "Pack config not found: $PackTomlPath"
    }

    $serverOverrides = [ordered]@{
        'bind_host'      = '"127.0.0.1"'
        'port'           = "$BindPort"
        'data_dir'       = ('"{0}"' -f (Format-TomlPath $DataDirPath))
        'workspace_root' = ('"{0}"' -f (Format-TomlPath $WorkspaceDirPath))
        'ingest_roots'   = ('["{0}"]' -f (Format-TomlPath $IngestRootPath))
        'web_gui_dist'   = ('"{0}"' -f (Format-TomlPath $WebGuiDistPath))
        'bots_dir'       = ('"{0}"' -f (Format-TomlPath $BotsDirPath))
        'templates_dir'  = ('"{0}"' -f (Format-TomlPath $TemplatesDirPath))
    }

    $pathKeys = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($pk in @(
        'llama_server_bin',
        'pdfium_lib_dir',
        'det_model_path',
        'rec_model_path',
        'dict_path',
        'model_onnx_path',
        'tokenizer_json_path',
        'model_path',
        'mmproj_path'
    )) {
        [void]$pathKeys.Add($pk)
    }

    $lines = [System.IO.File]::ReadAllLines($PackTomlPath, [System.Text.Encoding]::UTF8)
    $outLines = [System.Collections.Generic.List[string]]::new()
    $currentSection = ''
    $seenServerKeys = [System.Collections.Generic.HashSet[string]]::new()

    foreach ($line in $lines) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[([^\[\]]+)\](?:\s*#.*)?$') {
            if ($currentSection -eq 'server') {
                foreach ($k in $serverOverrides.Keys) {
                    if (-not $seenServerKeys.Contains($k)) {
                        $outLines.Add(("{0} = {1}" -f $k, $serverOverrides[$k]))
                        [void]$seenServerKeys.Add($k)
                    }
                }
            }
            $currentSection = $Matches[1].Trim()
            $outLines.Add($line)
            continue
        }

        if ($currentSection -eq 'server' -and $trimmed -match '^([A-Za-z0-9_]+)\s*=') {
            $k = $Matches[1]
            if ($serverOverrides.Contains($k)) {
                $outLines.Add(("{0} = {1}" -f $k, $serverOverrides[$k]))
                [void]$seenServerKeys.Add($k)
                continue
            }
        }

        if ($currentSection -ne 'server' -and $trimmed -match '^([A-Za-z0-9_]+)\s*=\s*"((?:[^"\\]|\\.)*)"(?:\s*#.*)?$') {
            $k = $Matches[1]
            $rawVal = ($Matches[2] -replace '\\\\', '\' -replace '\\"', '"')
            $isDemoBin = ($currentSection -eq 'ring.mail.demo_server' -and $k -eq 'bin')
            if (($pathKeys.Contains($k) -or $isDemoBin) -and -not [string]::IsNullOrWhiteSpace($rawVal)) {
                $absVal = if ([System.IO.Path]::IsPathRooted($rawVal)) {
                    [System.IO.Path]::GetFullPath($rawVal)
                } else {
                    [System.IO.Path]::GetFullPath((Join-Path $PackDirPath ($rawVal -replace '/', '\')))
                }
                $outLines.Add(('{0} = "{1}"' -f $k, (Format-TomlPath $absVal)))
                continue
            }
        }

        $outLines.Add($line)
    }

    if ($currentSection -eq 'server') {
        foreach ($k in $serverOverrides.Keys) {
            if (-not $seenServerKeys.Contains($k)) {
                $outLines.Add(("{0} = {1}" -f $k, $serverOverrides[$k]))
            }
        }
    }

    return ($outLines -join "`n") + "`n"
}

$resolvedInstaller = if ([string]::IsNullOrWhiteSpace($InstallerPath)) {
    Find-DefaultInstaller -RepoRootPath $repoRoot
} else {
    Resolve-CallerPath -RawPath $InstallerPath
}

if ([string]::IsNullOrWhiteSpace($resolvedInstaller) -or -not (Test-Path -LiteralPath $resolvedInstaller -PathType Leaf)) {
    throw "Installer not found. Run scripts/package-windows.ps1 first or pass -InstallerPath <.exe|.msi>. Resolved: '$resolvedInstaller'"
}
$installerExt = [System.IO.Path]::GetExtension($resolvedInstaller).ToLowerInvariant()
if ($installerExt -notin @('.exe', '.msi')) {
    throw "Unsupported installer extension '$installerExt' (expected .exe NSIS or .msi WiX): $resolvedInstaller"
}

if ([string]::IsNullOrWhiteSpace($TempRoot)) {
    $candidateRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("maos-clean-e2e-{0}" -f $PID)
    if (Test-Path -LiteralPath $candidateRoot) {
        $candidateRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("maos-clean-e2e-{0}-{1}" -f $PID, (Get-Date -Format 'yyyyMMddHHmmss'))
    }
    $TempRoot = $candidateRoot
} else {
    $TempRoot = Resolve-CallerPath -RawPath $TempRoot
}

$profileDir = Join-Path $TempRoot 'profile'
$localAppDataDir = Join-Path $profileDir 'AppData\Local'
$appDataDir = Join-Path $profileDir 'AppData\Roaming'
$installStageDir = (Join-Path $TempRoot 'install').TrimEnd('\')
$cleanDataDir = Join-Path $TempRoot 'data'
$cleanWorkspaceDir = Join-Path $TempRoot 'workspace'
$cleanAuditKeyDir = Join-Path $TempRoot 'audit-keys'
$daemonOutLog = Join-Path $TempRoot 'installed-daemon.stdout.log'
$daemonErrLog = Join-Path $TempRoot 'installed-daemon.stderr.log'

$customPackDir = $false
if ([string]::IsNullOrWhiteSpace($ModelPackDir)) {
    $ModelPackDir = Join-Path $TempRoot 'model-pack'
} else {
    $ModelPackDir = Resolve-CallerPath -RawPath $ModelPackDir
    $customPackDir = $true
}
$createdCustomPackDir = $false

$effectivePort = 0
if ($PSBoundParameters.ContainsKey('Port') -or $Port -ne 0) {
    if ($Port -lt 1 -or $Port -gt 65535) {
        throw "Invalid -Port '$Port'. Must be between 1 and 65535."
    }
    $effectivePort = $Port
} else {
    if (Test-TcpPortAvailable -CandidatePort 7341) {
        $effectivePort = 7341
    } else {
        $effectivePort = Get-FreeLoopbackPort
    }
}

$envKeys = @(
    'USERPROFILE', 'HOME', 'LOCALAPPDATA', 'APPDATA',
    'MAOS_DATA_DIR', 'SOVEREIGN_CONFIG', 'MAOS_AUDIT_KEY_DIR',
    'MAOS_DAEMON_ADDR', 'MAOS_SOVEREIGN_TOKEN',
    'CARGO_HOME', 'RUSTUP_HOME', 'CARGO_NET_OFFLINE',
    'npm_config_cache', 'npm_config_offline'
)
$savedEnv = @{}
foreach ($k in $envKeys) {
    $envItem = Get-Item -Path ("Env:{0}" -f $k) -ErrorAction SilentlyContinue
    $savedEnv[$k] = if ($null -ne $envItem) { $envItem.Value } else { $null }
}

$origUserProfile = $savedEnv['USERPROFILE']
$origLocalAppData = $savedEnv['LOCALAPPDATA']

$hkcuUninstallPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\MAOS Sovereign'
$hkcuProductPath = 'HKCU:\Software\MAOS\MAOS Sovereign'
$hkcuVendorPath = 'HKCU:\Software\MAOS'
$hadUninstallKeyBefore = Test-Path -LiteralPath $hkcuUninstallPath
$hadProductKeyBefore = Test-Path -LiteralPath $hkcuProductPath
$hadVendorKeyBefore = Test-Path -LiteralPath $hkcuVendorPath

$daemonProc = $null
$httpHandler = $null
$httpClient = $null
$appInstallDir = ''

try {
    foreach ($dir in @($TempRoot, $profileDir, $localAppDataDir, $appDataDir, $installStageDir, $cleanDataDir, $cleanWorkspaceDir, $cleanAuditKeyDir)) {
        [void](New-Item -ItemType Directory -Path $dir -Force)
    }

    # Preserve offline Cargo/Rustup/npm/ORT caches before isolating profile env vars.
    if ([string]::IsNullOrWhiteSpace($env:ORT_LIB_LOCATION) -and -not [string]::IsNullOrWhiteSpace($origLocalAppData)) {
        $ortCacheRoot = Join-Path $origLocalAppData 'ort.pyke.io\dfbin'
        if (Test-Path -LiteralPath $ortCacheRoot) {
            $ortLib = Get-ChildItem -LiteralPath $ortCacheRoot -Recurse -Filter 'onnxruntime.lib' -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($ortLib) {
                $env:ORT_LIB_LOCATION = $ortLib.DirectoryName
            }
        }
    }
    $env:CARGO_NET_OFFLINE = 'true'
    if ([string]::IsNullOrWhiteSpace($savedEnv['CARGO_HOME']) -and -not [string]::IsNullOrWhiteSpace($origUserProfile)) {
        $env:CARGO_HOME = Join-Path $origUserProfile '.cargo'
    }
    if ([string]::IsNullOrWhiteSpace($savedEnv['RUSTUP_HOME']) -and -not [string]::IsNullOrWhiteSpace($origUserProfile)) {
        $env:RUSTUP_HOME = Join-Path $origUserProfile '.rustup'
    }
    if ([string]::IsNullOrWhiteSpace($savedEnv['npm_config_cache']) -and -not [string]::IsNullOrWhiteSpace($origLocalAppData)) {
        $env:npm_config_cache = Join-Path $origLocalAppData 'npm-cache'
    }
    $env:npm_config_offline = 'true'

    # Apply isolated clean profile environment.
    $env:USERPROFILE = $profileDir
    $env:HOME = $profileDir
    $env:LOCALAPPDATA = $localAppDataDir
    $env:APPDATA = $appDataDir
    $env:MAOS_DATA_DIR = $cleanDataDir
    $env:MAOS_AUDIT_KEY_DIR = $cleanAuditKeyDir
    Remove-Item Env:MAOS_DAEMON_ADDR -ErrorAction SilentlyContinue
    Remove-Item Env:MAOS_SOVEREIGN_TOKEN -ErrorAction SilentlyContinue
    Remove-Item Env:SOVEREIGN_CONFIG -ErrorAction SilentlyContinue

    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    $physicalAdapters = @(Get-NetAdapter -Physical -ErrorAction SilentlyContinue | Select-Object Name, Status, InterfaceDescription)
    $upAdapters = @($physicalAdapters | Where-Object { [string]$_.Status -eq 'Up' })

    Write-Host 'MAOS Sovereign Offline Install & Clean-Profile E2E'
    Write-Host "  Repo root       : $repoRoot"
    Write-Host "  Installer       : $resolvedInstaller ($installerExt)"
    Write-Host "  Temp clean root : $TempRoot"
    Write-Host "  Profile root    : $profileDir"
    Write-Host "  Install stage   : $installStageDir"
    Write-Host "  Clean data_dir  : $cleanDataDir"
    Write-Host "  Model pack dir  : $ModelPackDir (PackMode=$PackMode)"
    Write-Host "  Daemon port     : $effectivePort"
    Write-Host "  Elevated Admin  : $isAdmin"
    if ($upAdapters.Count -gt 0) {
        $upSummary = ($upAdapters | ForEach-Object { "$($_.Name) ($($_.Status))" }) -join ', '
        Write-Host "  Physical NIC(s) : $upSummary"
        if (-not $isAdmin) {
            Write-Host '  [INFO] Windows 11 Home / unelevated session detected: NIC disable requires an elevated Administrator shell.'
            Write-Host '  [INFO] Admin offline pre-demo prerequisite: Disable-NetAdapter -Name "Wi-Fi" -Confirm:$false (or enable Airplane Mode); re-enable with Enable-NetAdapter -Name "Wi-Fi" -Confirm:$false.'
        }
    } else {
        Write-Host '  Physical NIC(s) : all physical adapters disconnected/disabled'
    }
    Write-Host ''

    Add-StepResult -Step 'Clean profile isolation' -Status 'PASS' -Detail ("USERPROFILE={0}; LOCALAPPDATA={1}; MAOS_DATA_DIR={2}" -f $env:USERPROFILE, $env:LOCALAPPDATA, $env:MAOS_DATA_DIR)

    # 1. Silent install into clean temp directory
    $installOk = $false
    try {
        if ($installerExt -eq '.exe') {
            # NSIS /D= MUST be the final parameter and MUST NOT be quoted even when path contains spaces.
            $proc = Start-Process -FilePath $resolvedInstaller -ArgumentList "/S /NS /D=$installStageDir" -Wait -PassThru
            if ($proc.ExitCode -ne 0) {
                throw "NSIS silent install exited with code $($proc.ExitCode)"
            }
        } else {
            # Administrative MSI extract avoids perMachine elevation/Program Files mutation on Windows 11 Home.
            $msiArgs = '/a "{0}" /qn TARGETDIR="{1}"' -f $resolvedInstaller, $installStageDir
            $proc = Start-Process -FilePath 'msiexec.exe' -ArgumentList $msiArgs -Wait -PassThru
            if ($proc.ExitCode -ne 0) {
                throw "msiexec /a /qn exited with code $($proc.ExitCode)"
            }
        }

        if (Test-Path -LiteralPath (Join-Path $installStageDir 'maos-sovereign-desktop.exe') -PathType Leaf) {
            $appInstallDir = $installStageDir
        } else {
            $foundDesktop = @(Get-ChildItem -LiteralPath $installStageDir -Filter 'maos-sovereign-desktop.exe' -Recurse -File -ErrorAction SilentlyContinue | Select-Object -First 1)
            if ($foundDesktop.Count -gt 0) {
                $appInstallDir = $foundDesktop[0].Directory.FullName
            }
        }

        if ([string]::IsNullOrWhiteSpace($appInstallDir)) {
            throw "Silent install succeeded but maos-sovereign-desktop.exe was not found under $installStageDir"
        }

        $installOk = $true
        Add-StepResult -Step 'Silent installer execution' -Status 'PASS' -Detail ("{0} -> {1}" -f (Split-Path -Leaf $resolvedInstaller), $appInstallDir)

        Write-Host ''
        Write-Host "Installed directory tree ($appInstallDir):"
        Get-ChildItem -LiteralPath $appInstallDir -Recurse -File | Sort-Object FullName | ForEach-Object {
            $rel = $_.FullName.Substring($appInstallDir.Length).TrimStart('\')
            Write-Host ("  {0} ({1} bytes)" -f $rel, $_.Length)
        }
        Write-Host ''
    } catch {
        Add-StepResult -Step 'Silent installer execution' -Status 'FAIL' -Detail $_.Exception.Message
    }

    # 2. Verify required installed files exist
    $installedSovereignExe = if ($appInstallDir) { Join-Path $appInstallDir 'sovereign.exe' } else { '' }
    $installedDesktopExe = if ($appInstallDir) { Join-Path $appInstallDir 'maos-sovereign-desktop.exe' } else { '' }
    $installedWebGuiIndex = if ($appInstallDir) { Join-Path $appInstallDir 'web-gui\dist\index.html' } else { '' }
    $installedBotsDir = if ($appInstallDir) { Join-Path $appInstallDir 'bots' } else { '' }
    $installedRecipesDir = if ($appInstallDir) { Join-Path $appInstallDir 'recipes' } else { '' }
    $installedTemplatesDir = if ($appInstallDir) { Join-Path $appInstallDir 'assets\templates' } else { '' }
    $layoutOk = $false

    if (-not $installOk) {
        Add-StepResult -Step 'Installed payload layout' -Status 'FAIL' -Detail 'Skipped because silent install failed'
    } else {
        try {
            $missingItems = [System.Collections.Generic.List[string]]::new()
            foreach ($reqFile in @(
                $installedDesktopExe,
                $installedSovereignExe,
                $installedWebGuiIndex,
                (Join-Path $installedTemplatesDir 'base.docx'),
                (Join-Path $installedTemplatesDir 'base.pptx'),
                (Join-Path $appInstallDir 'sovereign.example.toml')
            )) {
                if (-not (Test-Path -LiteralPath $reqFile -PathType Leaf) -or (Get-Item -LiteralPath $reqFile).Length -le 0) {
                    $missingItems.Add($reqFile)
                }
            }
            $botFiles = @(Get-ChildItem -LiteralPath $installedBotsDir -Filter '*.toml' -File -ErrorAction SilentlyContinue)
            $recipeFiles = @(Get-ChildItem -LiteralPath $installedRecipesDir -Filter '*.toml' -File -ErrorAction SilentlyContinue)
            foreach ($expectedRecipe in @('file_organize.toml', 'email_summarize.toml')) {
                if (-not ($recipeFiles.Name -contains $expectedRecipe)) {
                    $missingItems.Add((Join-Path $installedRecipesDir $expectedRecipe))
                }
            }
            foreach ($expectedBot in @('lead.toml', 'analyst.toml', 'engineer.toml', 'doc-writer.toml', 'inspector.toml')) {
                if (-not ($botFiles.Name -contains $expectedBot)) {
                    $missingItems.Add((Join-Path $installedBotsDir $expectedBot))
                }
            }
            if ($missingItems.Count -gt 0) {
                throw ("Missing or empty installed resource(s): {0}" -f ($missingItems -join '; '))
            }
            $layoutOk = $true
            Add-StepResult -Step 'Installed payload layout' -Status 'PASS' -Detail ("desktop+sovereign exes, web-gui/dist, {0} bots/*.toml, base.docx/pptx present" -f $botFiles.Count)
        } catch {
            Add-StepResult -Step 'Installed payload layout' -Status 'FAIL' -Detail $_.Exception.Message
        }
    }

    # 3. Stage separate model pack without modifying ~/.cache or C:\maos\demo\industrial
    $packOk = $false
    $packManifestPath = Join-Path $ModelPackDir 'pack-manifest.json'
    $packTomlPath = Join-Path $ModelPackDir 'sovereign.pack.toml'
    try {
        if ($ReuseExistingPack -and (Test-Path -LiteralPath $packManifestPath -PathType Leaf) -and (Test-Path -LiteralPath $packTomlPath -PathType Leaf)) {
            $packOk = $true
            Add-StepResult -Step 'Stage model pack' -Status 'PASS' -Detail ("Reused existing pack at {0}" -f $ModelPackDir)
        } else {
            if ($customPackDir -and -not (Test-Path -LiteralPath $ModelPackDir)) {
                $createdCustomPackDir = $true
            }
            $packArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $packagePackScript, '-OutDir', $ModelPackDir, '-Mode', $PackMode)
            if (-not $SkipLlamaRuntimeInPack) {
                $packArgs += '-IncludeLlamaRuntime'
            }
            if ($EnableRingDemo) {
                if (-not (Test-Path -LiteralPath $MailpitBin -PathType Leaf)) {
                    throw "Ring demo install needs Mailpit at '$MailpitBin' (missing). Stage it per docs/ASSETS.md, pass -MailpitBin <path>, or use -EnableRingDemo:`$false."
                }
                $packArgs += @('-MailpitBin', (Resolve-CallerPath -RawPath $MailpitBin))
            } else {
                $packArgs += '-EnableRingDemo:$false'
            }
            if (-not [string]::IsNullOrWhiteSpace($SourceConfig)) {
                $packArgs += @('-SourceConfig', (Resolve-CallerPath -RawPath $SourceConfig))
            }
            $pwshBin = (Get-Process -Id $PID).Path
            $packRes = Invoke-NativeCommand -FilePath $pwshBin -Arguments $packArgs -WorkingDirectory $repoRoot -StreamOutput
            if ($packRes.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $packManifestPath -PathType Leaf) -or -not (Test-Path -LiteralPath $packTomlPath -PathType Leaf)) {
                throw ("package-model-pack.ps1 failed (exit {0})" -f $packRes.ExitCode)
            }
            $packManifestObj = [System.IO.File]::ReadAllText($packManifestPath, [System.Text.Encoding]::UTF8) | ConvertFrom-Json
            $assetCount = @($packManifestObj.assets).Count
            $packOk = $true
            Add-StepResult -Step 'Stage model pack' -Status 'PASS' -Detail ("Mode={0}, assets={1}, dir={2}" -f $PackMode, $assetCount, $ModelPackDir)
        }
    } catch {
        Add-StepResult -Step 'Stage model pack' -Status 'FAIL' -Detail $_.Exception.Message
    }

    # 4. Generate installed sovereign.toml + run installed sovereign.exe verify-pack (--pack-dir and --config)
    $installedConfigPath = if ($appInstallDir) { Join-Path $appInstallDir 'sovereign.toml' } else { Join-Path $TempRoot 'sovereign.toml' }
    $verifyOk = $false
    if (-not $layoutOk -or -not $packOk) {
        Add-StepResult -Step 'Installed verify-pack (--pack-dir & --config)' -Status 'FAIL' -Detail 'Skipped because install layout or model pack failed'
    } else {
        try {
            $cfgText = Build-InstalledConfigFromPackToml `
                -PackTomlPath $packTomlPath `
                -PackDirPath $ModelPackDir `
                -BindPort $effectivePort `
                -DataDirPath $cleanDataDir `
                -WorkspaceDirPath $cleanWorkspaceDir `
                -WebGuiDistPath (Join-Path $appInstallDir 'web-gui\dist') `
                -BotsDirPath $installedBotsDir `
                -TemplatesDirPath $installedTemplatesDir `
                -IngestRootPath $demoCorpusDir
            [System.IO.File]::WriteAllText($installedConfigPath, $cfgText, [System.Text.UTF8Encoding]::new($false))
            $env:SOVEREIGN_CONFIG = $installedConfigPath

            $vpPackRes = Invoke-NativeCommand -FilePath $installedSovereignExe -Arguments @('--data-dir', $cleanDataDir, 'verify-pack', '--pack-dir', $ModelPackDir) -WorkingDirectory $TempRoot -StreamOutput
            if ($vpPackRes.ExitCode -ne 0) {
                throw ("verify-pack --pack-dir exited {0}" -f $vpPackRes.ExitCode)
            }

            $vpCfgRes = Invoke-NativeCommand -FilePath $installedSovereignExe -Arguments @('--data-dir', $cleanDataDir, 'verify-pack', '--config', $installedConfigPath) -WorkingDirectory $TempRoot -StreamOutput
            if ($vpCfgRes.ExitCode -ne 0) {
                throw ("verify-pack --config exited {0}" -f $vpCfgRes.ExitCode)
            }

            $vpJsonRes = Invoke-NativeCommand -FilePath $installedSovereignExe -Arguments @('--data-dir', $cleanDataDir, 'verify-pack', '--config', $installedConfigPath, '--json') -WorkingDirectory $TempRoot
            if ($vpJsonRes.ExitCode -ne 0) {
                throw ("verify-pack --config --json exited {0}" -f $vpJsonRes.ExitCode)
            }
            $vpJson = $vpJsonRes.Output | ConvertFrom-Json
            if (-not $vpJson.ok -or [int]$vpJson.failed_assets -ne 0 -or [int]$vpJson.passed_assets -lt 10) {
                throw ("Unexpected verify-pack JSON summary: ok=$($vpJson.ok) passed=$($vpJson.passed_assets) failed=$($vpJson.failed_assets)")
            }

            $verifyOk = $true
            Add-StepResult -Step 'Installed verify-pack (--pack-dir & --config)' -Status 'PASS' -Detail ("passed={0}, failed=0, cache_hits={1}" -f $vpJson.passed_assets, $vpJson.cache_hits)
        } catch {
            Add-StepResult -Step 'Installed verify-pack (--pack-dir & --config)' -Status 'FAIL' -Detail $_.Exception.Message
        }
    }

    # 5. Installed sovereign.exe CLI ingest (--no-vision), search, audit verify, and live daemon checks
    if (-not $verifyOk) {
        Add-StepResult -Step 'Installed CLI ingest/search/audit' -Status 'FAIL' -Detail 'Skipped because verify-pack failed'
        Add-StepResult -Step 'Installed daemon API & /api/netmon' -Status 'FAIL' -Detail 'Skipped because verify-pack failed'
    } else {
        $cliOk = $false
        try {
            $ingRes = Invoke-NativeCommand -FilePath $installedSovereignExe -Arguments @('ingest', '--no-vision', $demoCorpusDir) -WorkingDirectory $TempRoot -StreamOutput
            $ingestedCount = -1
            $failedCount = -1
            if ($ingRes.Output -match '(?i)\bingested\s+(\d+)\s+document') { $ingestedCount = [int]$Matches[1] }
            if ($ingRes.Output -match '(?i)\bfailed\s+(\d+)\s+file') { $failedCount = [int]$Matches[1] }
            $hasCorrupt = ($ingRes.Output -match '(?i)pid_drawing\.png') -and ($ingRes.Output -match '(?i)(crc|ihdr|png)')
            if ($ingRes.ExitCode -ne 0 -or $ingestedCount -lt 27 -or $failedCount -ne 3 -or -not $hasCorrupt) {
                throw ("Expected >=27 ingested & 3 failed corrupt PNGs; exit=$($ingRes.ExitCode) ingested=$ingestedCount failed=$failedCount")
            }

            $srcRes = Invoke-NativeCommand -FilePath $installedSovereignExe -Arguments @('search', 'P-12 vibration') -WorkingDirectory $TempRoot
            if ($srcRes.ExitCode -ne 0 -or $srcRes.Output -notmatch '(?i)P-12' -or $srcRes.Output -notmatch '(?i)(sop_pump_p12|pump_p12)') {
                throw ("Installed search failed (exit=$($srcRes.ExitCode))")
            }

            $audRes = Invoke-NativeCommand -FilePath $installedSovereignExe -Arguments @('audit', 'verify') -WorkingDirectory $TempRoot
            if ($audRes.ExitCode -ne 0 -or $audRes.Output -notmatch '(?i)Audit chain OK') {
                throw ("Installed audit verify failed (exit=$($audRes.ExitCode)): $($audRes.Output)")
            }

            $cliOk = $true
            Add-StepResult -Step 'Installed CLI ingest/search/audit' -Status 'PASS' -Detail ("ingested={0}, failed={1} corrupt PNG(s), search+audit verified" -f $ingestedCount, $failedCount)
        } catch {
            Add-StepResult -Step 'Installed CLI ingest/search/audit' -Status 'FAIL' -Detail $_.Exception.Message
        }

        if ($cliOk) {
            $baseUrl = "http://127.0.0.1:$effectivePort"
            $httpHandler = [System.Net.Http.HttpClientHandler]::new()
            $httpHandler.UseProxy = $false
            $httpClient = [System.Net.Http.HttpClient]::new($httpHandler)
            $httpClient.Timeout = [TimeSpan]::FromSeconds(10)

            try {
                if (-not (Test-TcpPortAvailable -CandidatePort $effectivePort)) {
                    throw "Loopback port $effectivePort is already in use before starting installed daemon"
                }

                $daemonProc = Start-Process `
                    -FilePath $installedSovereignExe `
                    -ArgumentList @('daemon') `
                    -WorkingDirectory $TempRoot `
                    -NoNewWindow `
                    -PassThru `
                    -RedirectStandardOutput $daemonOutLog `
                    -RedirectStandardError $daemonErrLog

                $daemonHealthy = $false
                $healthVersion = ''
                $deadline = (Get-Date).AddSeconds(25)
                $lastErr = 'timed out waiting for /api/health'
                while ((Get-Date) -lt $deadline) {
                    if ($daemonProc.HasExited) {
                        $outText = if (Test-Path -LiteralPath $daemonOutLog) { [System.IO.File]::ReadAllText($daemonOutLog) } else { '' }
                        $errText = if (Test-Path -LiteralPath $daemonErrLog) { [System.IO.File]::ReadAllText($daemonErrLog) } else { '' }
                        throw "Installed daemon exited early (code $($daemonProc.ExitCode)): $outText $errText"
                    }
                    try {
                        $h = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/health"
                        if ($h.StatusCode -eq 200) {
                            $hj = $h.Body | ConvertFrom-Json
                            if ($hj.PSObject.Properties['status'] -and $hj.status -eq 'ok') {
                                $healthVersion = if ($hj.PSObject.Properties['version']) { [string]$hj.version } else { 'unknown' }
                                $daemonHealthy = $true
                                break
                            }
                        }
                        $lastErr = "HTTP $($h.StatusCode)"
                    } catch {
                        $lastErr = $_.Exception.Message
                    }
                    Start-Sleep -Milliseconds 250
                }
                if (-not $daemonHealthy) {
                    throw "Installed daemon /api/health failed: $lastErr"
                }

                # Allow background netmon ticker (1s cadence) to sample live daemon process tree.
                Start-Sleep -Milliseconds 1500

                $tokenPath = Join-Path $cleanDataDir 'daemon.token'
                if (-not (Test-Path -LiteralPath $tokenPath -PathType Leaf)) {
                    throw "daemon.token not created in clean data_dir: $tokenPath"
                }
                $daemonToken = ([System.IO.File]::ReadAllText($tokenPath, [System.Text.Encoding]::UTF8)).Trim().Trim([char]0xFEFF)
                if ([string]::IsNullOrWhiteSpace($daemonToken)) {
                    throw "daemon.token is empty at $tokenPath"
                }

                $stResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/status" -Token $daemonToken
                if ($stResp.StatusCode -ne 200) { throw "/api/status returned HTTP $($stResp.StatusCode)" }
                $st = $stResp.Body | ConvertFrom-Json
                if ($st.kb_mode -ne 'hybrid' -or $st.audit_ok -ne $true -or $st.net_status.status -ne 'clean') {
                    throw "Unexpected /api/status payload: $($stResp.Body)"
                }

                $botsResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/bots" -Token $daemonToken
                if ($botsResp.StatusCode -ne 200) { throw "/api/bots returned HTTP $($botsResp.StatusCode)" }
                $botsJson = $botsResp.Body | ConvertFrom-Json
                $botIds = @($botsJson.bots | ForEach-Object { [string]$_.id })
                $expectedBots = @('lead', 'analyst', 'engineer', 'doc-writer', 'inspector')
                $missingBots = @($expectedBots | Where-Object { $botIds -notcontains $_ })
                if ($botIds.Count -ne 5 -or $missingBots.Count -gt 0) {
                    throw ("Expected 5 bots ({0}); got [{1}]" -f ($expectedBots -join ','), ($botIds -join ','))
                }

                $netResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/netmon" -Token $daemonToken
                if ($netResp.StatusCode -ne 200) { throw "/api/netmon returned HTTP $($netResp.StatusCode)" }
                $netJson = $netResp.Body | ConvertFrom-Json
                $obsCount = @(if ($netJson.PSObject.Properties['observations'] -and $null -ne $netJson.observations) { $netJson.observations }).Count
                if ([int]$netJson.root_pid -ne $daemonProc.Id -or $netJson.net_status.status -ne 'clean' -or $obsCount -ne 0) {
                    throw "Unexpected /api/netmon payload: $($netResp.Body)"
                }

                $kbResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/kb/search?q=P-12+vibration&limit=10" -Token $daemonToken
                if ($kbResp.StatusCode -ne 200) { throw "/api/kb/search returned HTTP $($kbResp.StatusCode)" }
                $kbJson = $kbResp.Body | ConvertFrom-Json
                if (@($kbJson.hits).Count -lt 1) { throw "GET /api/kb/search returned 0 hits" }

                $avResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/audit/verify" -Token $daemonToken
                if ($avResp.StatusCode -ne 200) { throw "/api/audit/verify returned HTTP $($avResp.StatusCode)" }
                $avJson = $avResp.Body | ConvertFrom-Json
                if ($avJson.ok -ne $true -or [int]$avJson.checked_events -lt 1) {
                    throw "GET /api/audit/verify failed: $($avResp.Body)"
                }

                $guiResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/"
                $expectedHtml = [System.IO.File]::ReadAllText($installedWebGuiIndex, [System.Text.Encoding]::UTF8)
                if ($guiResp.StatusCode -ne 200 -or $guiResp.Body.Trim() -ne $expectedHtml.Trim()) {
                    throw "GET / did not serve installed web-gui/dist/index.html (HTTP $($guiResp.StatusCode))"
                }

                $unauthResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/status"
                $evilOrigResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/status" -Token $daemonToken -Origin 'https://evil.example'
                $foreignDir = Join-Path $TempRoot 'foreign_secrets'
                [void](New-Item -ItemType Directory -Path $foreignDir -Force)
                [System.IO.File]::WriteAllText((Join-Path $foreignDir 'secret.txt'), 'private')
                $rForeign = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/kb/ingest" -Token $daemonToken -Method 'POST' -JsonBody (@{ path = $foreignDir } | ConvertTo-Json)
                $rData = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/kb/ingest" -Token $daemonToken -Method 'POST' -JsonBody (@{ path = $cleanDataDir } | ConvertTo-Json)
                $rTrav = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/kb/ingest" -Token $daemonToken -Method 'POST' -JsonBody (@{ path = '../foreign_secrets' } | ConvertTo-Json)
                if ($unauthResp.StatusCode -ne 401 -or $evilOrigResp.StatusCode -ne 403 -or $rForeign.StatusCode -ne 403 -or $rData.StatusCode -ne 403 -or $rTrav.StatusCode -ne 403) {
                    throw "Security check mismatch: unauth=$($unauthResp.StatusCode) origin=$($evilOrigResp.StatusCode) ingest=$($rForeign.StatusCode)/$($rData.StatusCode)/$($rTrav.StatusCode)"
                }

                if (-not $EnableRingDemo) {
                    Add-StepResult -Step 'Installed Ring API & Mailpit UI' -Status 'SKIP' -Detail 'Skipped via -EnableRingDemo:$false'
                } else {
                    try {
                        $ringCfgResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/ring/config" -Token $daemonToken
                        if ($ringCfgResp.StatusCode -ne 200) { throw "/api/ring/config returned HTTP $($ringCfgResp.StatusCode)" }
                        $ringCfg = $ringCfgResp.Body | ConvertFrom-Json
                        if ($ringCfg.enabled -ne $true) { throw "/api/ring/config enabled=$($ringCfg.enabled), expected true" }
                        $mpUp = $false
                        $mpDeadline = (Get-Date).AddSeconds(15)
                        $mpLast = 'no response'
                        while ((Get-Date) -lt $mpDeadline -and -not $mpUp) {
                            try {
                                $mpResp = Invoke-HttpProbe -Client $httpClient -Url 'http://127.0.0.1:8025/'
                                if ($mpResp.StatusCode -eq 200) { $mpUp = $true } else { $mpLast = "HTTP $($mpResp.StatusCode)" }
                            } catch {
                                $mpLast = $_.Exception.Message
                            }
                            if (-not $mpUp) { Start-Sleep -Milliseconds 500 }
                        }
                        if (-not $mpUp) { throw "Mailpit UI did not answer HTTP 200: $mpLast" }
                        Add-StepResult -Step 'Installed Ring API & Mailpit UI' -Status 'PASS' -Detail 'ring enabled=true, Mailpit UI HTTP 200'
                    } catch {
                        Add-StepResult -Step 'Installed Ring API & Mailpit UI' -Status 'FAIL' -Detail $_.Exception.Message
                    }
                }

                Write-Host ("  [NETMON] Live daemon pid={0}: net_status.status={1}, external_connections={2}" -f $netJson.root_pid, $netJson.net_status.status, $obsCount)
                Add-StepResult -Step 'Installed daemon API & /api/netmon' -Status 'PASS' -Detail ("health={0}, kb_mode=hybrid, audit_ok=true, bots=5, netmon=clean (0 external connections), 401/403 ok" -f $healthVersion)
            } catch {
                Add-StepResult -Step 'Installed daemon API & /api/netmon' -Status 'FAIL' -Detail $_.Exception.Message
            } finally {
                if ($null -ne $daemonProc) {
                    Stop-ProcessTree -Process $daemonProc
                    $daemonProc.Dispose()
                    $daemonProc = $null
                }
                if ($null -ne $httpClient) { $httpClient.Dispose(); $httpClient = $null }
                if ($null -ne $httpHandler) { $httpHandler.Dispose(); $httpHandler = $null }
            }
        } else {
            Add-StepResult -Step 'Installed daemon API & /api/netmon' -Status 'FAIL' -Detail 'Skipped because installed CLI ingest/search/audit failed'
        }
    }

    # 5b. Installed `sovereign ring --dry-run` plan + desktop overlay registration
    if (-not $EnableRingDemo) {
        Add-StepResult -Step 'Installed Ring dry-run CLI & overlay' -Status 'SKIP' -Detail 'Skipped via -EnableRingDemo:$false'
    } elseif (-not $verifyOk) {
        Add-StepResult -Step 'Installed Ring dry-run CLI & overlay' -Status 'FAIL' -Detail 'Skipped because verify-pack failed'
    } else {
        try {
            $ringRes = Invoke-NativeCommand -FilePath $installedSovereignExe -Arguments @('ring', '--dry-run', 'Find all PDF files in Downloads.') -WorkingDirectory $TempRoot -StreamOutput
            if ($ringRes.ExitCode -ne 0 -or $ringRes.Output -notmatch 'ring rr_' -or $ringRes.Output -notmatch '(?i)done') {
                throw ("ring --dry-run failed (exit=$($ringRes.ExitCode)); expected a plan ending in done")
            }
            $deskBytes = [System.IO.File]::ReadAllBytes($installedDesktopExe)
            $deskText = [System.Text.Encoding]::ASCII.GetString($deskBytes)
            foreach ($marker in @('#/ring-overlay', '[ring] overlay window created')) {
                if ($deskText -notmatch [regex]::Escape($marker)) {
                    throw "Installed desktop binary lacks overlay registration marker: $marker"
                }
            }
            Add-StepResult -Step 'Installed Ring dry-run CLI & overlay' -Status 'PASS' -Detail 'dry-run plan completed, overlay markers present in desktop binary'
        } catch {
            Add-StepResult -Step 'Installed Ring dry-run CLI & overlay' -Status 'FAIL' -Detail $_.Exception.Message
        }
    }

    # 6. sovereign-netmon canary / socket snapshot unit verification
    try {
        $netmonTestRes = Invoke-NativeCommand -FilePath 'cargo' -Arguments @('test', '-p', 'sovereign-netmon', '--offline') -WorkingDirectory $repoRoot -StreamOutput
        if ($netmonTestRes.ExitCode -ne 0) {
            throw ("cargo test -p sovereign-netmon --offline exited {0}" -f $netmonTestRes.ExitCode)
        }
        $nmPassed = 0
        foreach ($m in [regex]::Matches($netmonTestRes.Output, '(\d+)\s+passed;\s+(\d+)\s+failed')) {
            $nmPassed += [int]$m.Groups[1].Value
        }
        $nicNote = if ($upAdapters.Count -gt 0 -and -not $isAdmin) {
            '; Windows 11 Home unelevated: physical NIC disable requires Admin'
        } else {
            ''
        }
        Add-StepResult -Step 'sovereign-netmon canary & snapshot tests' -Status 'PASS' -Detail ("{0} passed, 0 failed; netmon observed 0 external connections on installed daemon{1}" -f $nmPassed, $nicNote)
    } catch {
        Add-StepResult -Step 'sovereign-netmon canary & snapshot tests' -Status 'FAIL' -Detail $_.Exception.Message
    }

    # 7. Run scripts/e2e.ps1 (CPU-only, zero GPU calls)
    if ($SkipRepoE2e) {
        Add-StepResult -Step 'scripts/e2e.ps1 (CPU-only)' -Status 'SKIP' -Detail 'Skipped via -SkipRepoE2e'
    } else {
        try {
            $pwshBin = (Get-Process -Id $PID).Path
            $e2ePort = Get-FreeLoopbackPort
            $e2eRes = Invoke-NativeCommand -FilePath $pwshBin -Arguments @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $repoE2eScript, '-Port', "$e2ePort") -WorkingDirectory $repoRoot -StreamOutput
            if ($e2eRes.ExitCode -ne 0) {
                throw ("scripts/e2e.ps1 exited {0}" -f $e2eRes.ExitCode)
            }
            $totalsMatch = [regex]::Match($e2eRes.Output, 'Totals:\s*(\d+\s+PASS,\s*0\s+FAIL,\s*\d+\s+SKIP)')
            $detailText = if ($totalsMatch.Success) { $totalsMatch.Groups[1].Value } else { 'exit 0' }
            Add-StepResult -Step 'scripts/e2e.ps1 (CPU-only)' -Status 'PASS' -Detail $detailText
        } catch {
            Add-StepResult -Step 'scripts/e2e.ps1 (CPU-only)' -Status 'FAIL' -Detail $_.Exception.Message
        }
    }
} finally {
    if ($null -ne $httpClient) { try { $httpClient.Dispose() } catch {} }
    if ($null -ne $httpHandler) { try { $httpHandler.Dispose() } catch {} }
    if ($null -ne $daemonProc) {
        Stop-ProcessTree -Process $daemonProc
        try { $daemonProc.Dispose() } catch {}
    }

    if ($KeepTemp) {
        Write-Host ''
        Write-Host "[INFO] -KeepTemp set; preserved temp directory: $TempRoot"
        if ($customPackDir) {
            Write-Host "[INFO] -KeepTemp set; preserved model pack directory: $ModelPackDir"
        }
    } else {
        if (-not [string]::IsNullOrWhiteSpace($appInstallDir)) {
            $uninstallExe = Join-Path $appInstallDir 'uninstall.exe'
            if (Test-Path -LiteralPath $uninstallExe -PathType Leaf) {
                try {
                    $uProc = Start-Process -FilePath $uninstallExe -ArgumentList "/S _?=$appInstallDir" -Wait -PassThru
                    if ($uProc.ExitCode -ne 0) {
                        Write-Warning "Silent uninstall exited with code $($uProc.ExitCode)"
                    }
                } catch {
                    Write-Warning "Silent uninstall failed: $($_.Exception.Message)"
                }
            }
        }

        if (-not $hadUninstallKeyBefore -and (Test-Path -LiteralPath $hkcuUninstallPath)) {
            Remove-Item -LiteralPath $hkcuUninstallPath -Recurse -Force -ErrorAction SilentlyContinue
        }
        if (-not $hadProductKeyBefore -and (Test-Path -LiteralPath $hkcuProductPath)) {
            Remove-Item -LiteralPath $hkcuProductPath -Recurse -Force -ErrorAction SilentlyContinue
        }
        if (-not $hadVendorKeyBefore -and (Test-Path -LiteralPath $hkcuVendorPath)) {
            $subItems = @(Get-ChildItem -LiteralPath $hkcuVendorPath -ErrorAction SilentlyContinue)
            $props = (Get-Item -LiteralPath $hkcuVendorPath -ErrorAction SilentlyContinue).Property
            if ($subItems.Count -eq 0 -and ($null -eq $props -or $props.Count -eq 0)) {
                Remove-Item -LiteralPath $hkcuVendorPath -Force -ErrorAction SilentlyContinue
            }
        }

        if ($createdCustomPackDir -and (Test-Path -LiteralPath $ModelPackDir)) {
            Remove-Item -LiteralPath $ModelPackDir -Recurse -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $TempRoot) {
            for ($rmTry = 0; $rmTry -lt 3 -and (Test-Path -LiteralPath $TempRoot); $rmTry++) {
                Remove-Item -LiteralPath $TempRoot -Recurse -Force -ErrorAction SilentlyContinue
                if (Test-Path -LiteralPath $TempRoot) {
                    Start-Sleep -Milliseconds 200
                }
            }
        }
    }

    foreach ($k in $envKeys) {
        $prev = $savedEnv[$k]
        if ($null -eq $prev) {
            Remove-Item -Path ("Env:{0}" -f $k) -ErrorAction SilentlyContinue
        } else {
            Set-Item -Path ("Env:{0}" -f $k) -Value $prev
        }
    }
}

Write-Host ''
Write-Host '=== Offline Clean-Profile Install E2E Summary ==='
$tableText = ($results | Format-Table -AutoSize | Out-String).TrimEnd()
Write-Host $tableText

$passCount = @($results | Where-Object { $_.Status -eq 'PASS' }).Count
$failCount = @($results | Where-Object { $_.Status -eq 'FAIL' }).Count
$skipCount = @($results | Where-Object { $_.Status -eq 'SKIP' }).Count
Write-Host ''
Write-Host ("Totals: {0} PASS, {1} FAIL, {2} SKIP" -f $passCount, $failCount, $skipCount)

if ($failCount -gt 0) {
    exit 1
}
exit 0
