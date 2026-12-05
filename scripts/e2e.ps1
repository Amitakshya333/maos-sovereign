<#
.SYNOPSIS
    Repeatable end-to-end verification harness for MAOS Sovereign (§8 Definition of Done).

.DESCRIPTION
    Creates an isolated temporary data_dir and sovereign.toml derived from sovereign.example.toml
    (without mutating sovereign.example.toml or leaving stale data/ in the repository), then runs:
      (a) cargo test --workspace
      (b) cargo build -p sovereign
      (c) sovereign ingest C:\maos\demo\industrial
      (d) sovereign search "P-12 vibration"
      (e) optional GPU chat (`-WithGpuChat`) under C:\maos-sovereign-wt\gpu.lock
      (f) sovereign audit verify
      (g) sovereign daemon background lifecycle + HTTP API, static GUI, 401, and 403 checks

.PARAMETER WithGpuChat
    Also run `sovereign chat` against the analyst persona (acquires/releases gpu.lock).

.PARAMETER Port
    Daemon TCP port to bind on 127.0.0.1. Defaults to 7341 if free, otherwise an ephemeral free port.

.PARAMETER KeepData
    Preserve the temporary E2E workspace (sovereign.toml, data_dir, daemon logs) after completion.
#>
[CmdletBinding()]
param(
    [switch]$WithGpuChat,
    [int]$Port = 0,
    [switch]$KeepData
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Net.Http

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$localConfigPath = Join-Path $repoRoot 'sovereign.toml'
$exampleConfigPath = if (Test-Path -LiteralPath $localConfigPath -PathType Leaf) {
    $localConfigPath
} else {
    Join-Path $repoRoot 'sovereign.example.toml'
}
$webGuiDir = Join-Path $repoRoot 'web-gui'
$webGuiDist = Join-Path $webGuiDir 'dist'
$botsDir = Join-Path $repoRoot 'bots'
$templatesDir = Join-Path $repoRoot 'assets\templates'
$demoCorpusDir = 'C:\maos\demo\industrial'
$gpuLockPath = 'C:\maos-sovereign-wt\gpu.lock'
$isWindowsHost = ($env:OS -eq 'Windows_NT') -or ($PSVersionTable.PSVersion.Major -ge 6 -and $IsWindows)
$sovereignBinName = if ($isWindowsHost) { 'sovereign.exe' } else { 'sovereign' }
$sovereignExe = Join-Path $repoRoot ("target\debug\{0}" -f $sovereignBinName)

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
    for ($attempt = 0; $attempt -lt 10; $attempt++) {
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
    throw "Failed to allocate an unused loopback TCP port."
}

function Format-TomlPath {
    param([Parameter(Mandatory)][string]$PathValue)
    return (($PathValue -replace '\\', '/') -replace '"', '\"')
}

function Build-TempConfigFromExample {
    param(
        [Parameter(Mandatory)][string]$ExamplePath,
        [Parameter(Mandatory)][int]$BindPort,
        [Parameter(Mandatory)][string]$DataDir,
        [Parameter(Mandatory)][string]$WebGuiDistDir,
        [Parameter(Mandatory)][string]$WorkspaceDir,
        [Parameter(Mandatory)][string]$BotsDirPath,
        [Parameter(Mandatory)][string]$TemplatesDirPath
    )
    if (-not (Test-Path -LiteralPath $ExamplePath)) {
        throw "Missing template config: $ExamplePath"
    }

    $replacements = [ordered]@{
        'bind_host'      = '"127.0.0.1"'
        'port'           = "$BindPort"
        'data_dir'       = ('"{0}"' -f (Format-TomlPath $DataDir))
        'web_gui_dist'   = ('"{0}"' -f (Format-TomlPath $WebGuiDistDir))
        'workspace_root' = ('"{0}"' -f (Format-TomlPath $WorkspaceDir))
        'bots_dir'       = ('"{0}"' -f (Format-TomlPath $BotsDirPath))
        'templates_dir'  = ('"{0}"' -f (Format-TomlPath $TemplatesDirPath))
    }

    $exampleDir = Split-Path -Parent (Resolve-Path -LiteralPath $ExamplePath).Path
    $pathKeysBySection = @{
        'runtime'               = @('llama_server_bin')
        'pdf'                   = @('pdfium_lib_dir')
        'ocr'                   = @('det_model_path', 'rec_model_path', 'dict_path')
        'embeddings'            = @('model_onnx_path', 'tokenizer_json_path')
        'models'                = @('model_path', 'mmproj_path', 'draft_model_path')
        'ring'                  = @('recipes_dir')
        'ring.mail.demo_server' = @('bin')
    }

    $lines = [System.IO.File]::ReadAllLines($ExamplePath, [System.Text.Encoding]::UTF8)
    $outLines = [System.Collections.Generic.List[string]]::new()
    $sawServer = $false
    $inServer = $false
    $currentSection = ''
    $seenKeys = [System.Collections.Generic.HashSet[string]]::new()

    foreach ($line in $lines) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[([^\]\[]+)\](?:\s*#.*)?$') {
            $sectionName = $Matches[1].Trim()
            if ($inServer -and $sectionName -ne 'server') {
                foreach ($k in $replacements.Keys) {
                    if (-not $seenKeys.Contains($k)) {
                        $outLines.Add(("{0} = {1}" -f $k, $replacements[$k]))
                        [void]$seenKeys.Add($k)
                    }
                }
            }
            $currentSection = $sectionName
            $inServer = ($sectionName -eq 'server')
            if ($inServer) { $sawServer = $true }
            if ($sectionName -eq 'ring.mail.demo_server') {
                $outLines.Add("# $line # disabled by e2e.ps1 to avoid fixed Mailpit port collision")
                continue
            }
            $outLines.Add($line)
            continue
        }

        if ($currentSection -eq 'ring.mail.demo_server') {
            if (-not [string]::IsNullOrWhiteSpace($trimmed) -and -not $trimmed.StartsWith('#')) {
                $outLines.Add("# $line")
            } else {
                $outLines.Add($line)
            }
            continue
        }

        if ($inServer -and $trimmed -match '^([A-Za-z0-9_]+)\s*=') {
            $key = $Matches[1]
            if ($replacements.Contains($key)) {
                $outLines.Add(("{0} = {1}" -f $key, $replacements[$key]))
                [void]$seenKeys.Add($key)
                continue
            }
        } elseif (-not $inServer -and $line -match '^(\s*)([A-Za-z0-9_]+)\s*=\s*"([^"]+)"(\s*(?:#.*)?)$') {
            $indent = $Matches[1]
            $key = $Matches[2]
            $rawVal = $Matches[3]
            $suffix = $Matches[4]
            $normSection = if ($currentSection.StartsWith('models.')) { 'models' } else { $currentSection }
            $isPathKey = ($normSection -eq 'ring.roots' -and $rawVal.ToLowerInvariant() -ne 'auto') -or
                ($pathKeysBySection.ContainsKey($normSection) -and ($pathKeysBySection[$normSection] -contains $key))
            if ($isPathKey -and -not [System.IO.Path]::IsPathRooted($rawVal)) {
                $absVal = [System.IO.Path]::GetFullPath((Join-Path $exampleDir $rawVal))
                $outLines.Add(('{0}{1} = "{2}"{3}' -f $indent, $key, (Format-TomlPath $absVal), $suffix))
                continue
            }
        }
        $outLines.Add($line)
    }

    if (-not $sawServer) {
        if ($outLines.Count -gt 0 -and $outLines[$outLines.Count - 1] -ne '') {
            $outLines.Add('')
        }
        $outLines.Add('[server]')
        $inServer = $true
    }

    if ($inServer) {
        foreach ($k in $replacements.Keys) {
            if (-not $seenKeys.Contains($k)) {
                $outLines.Add(("{0} = {1}" -f $k, $replacements[$k]))
            }
        }
    }

    return ($outLines -join "`n") + "`n"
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
        if ($isWindowsHost) {
            try {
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
            } catch {}
        }
        if (-not $Process.HasExited) {
            Stop-Process -Id $rootPid -Force -ErrorAction SilentlyContinue
            [void]$Process.WaitForExit(5000)
        }
    } catch {}
}

function Acquire-GpuLock {
    param([Parameter(Mandatory)][string]$LockPath)
    $parent = Split-Path -Parent $LockPath
    if (-not (Test-Path -LiteralPath $parent)) {
        throw "GPU lock directory not found: $parent"
    }
    if (Test-Path -LiteralPath $LockPath) {
        $lockAgeMinutes = ((Get-Date).ToUniversalTime() - (Get-Item -LiteralPath $LockPath).LastWriteTimeUtc).TotalMinutes
        if ($lockAgeMinutes -gt 30) {
            Write-Warning ("Removing stale GPU lock (>30 min old, {0:N1} min): {1}" -f $lockAgeMinutes, $LockPath)
            Remove-Item -LiteralPath $LockPath -Force
        } else {
            $holderInfo = (Get-Content -LiteralPath $LockPath -Raw -ErrorAction SilentlyContinue)
            $holderLabel = if ($null -ne $holderInfo) { $holderInfo.Trim() } else { 'unknown' }
            throw ("GPU lock is active ({0:N1} min old, holder='{1}'): {2}" -f $lockAgeMinutes, $holderLabel, $LockPath)
        }
    }
    [void](New-Item -ItemType File -Path $LockPath -ErrorAction Stop)
    Set-Content -LiteralPath $LockPath -Value ("{0} {1} {2} E2E" -f $env:COMPUTERNAME, $PID, (Get-Date -Format o))
}

function Release-GpuLock {
    param(
        [Parameter(Mandatory)][string]$LockPath,
        [Parameter(Mandatory)][datetime]$StartedAt
    )
    try {
        $procs = @(Get-Process -Name 'llama-server' -ErrorAction SilentlyContinue |
            Where-Object { try { $_.StartTime -ge $StartedAt.AddSeconds(-2) } catch { $false } })
        foreach ($p in $procs) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        }
        $deadline = (Get-Date).AddSeconds(5)
        while ((Get-Date) -lt $deadline) {
            $still = @(Get-Process -Name 'llama-server' -ErrorAction SilentlyContinue |
                Where-Object { try { $_.StartTime -ge $StartedAt.AddSeconds(-2) } catch { $false } })
            if ($still.Count -eq 0) { break }
            Start-Sleep -Milliseconds 150
        }
    } catch {}
    Remove-Item -LiteralPath $LockPath -Force -ErrorAction SilentlyContinue
}

$effectivePort = 0
if ($PSBoundParameters.ContainsKey('Port') -or $Port -ne 0) {
    if ($Port -lt 1 -or $Port -gt 65535) {
        throw "Invalid -Port value '$Port'. Must be between 1 and 65535."
    }
    $effectivePort = $Port
} else {
    if (Test-TcpPortAvailable -CandidatePort 7341) {
        $effectivePort = 7341
    } else {
        $effectivePort = Get-FreeLoopbackPort
    }
}

$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("maos-sovereign-e2e-{0}-{1}" -f (Get-Date -Format 'yyyyMMdd-HHmmss'), $PID)
$dataDir = Join-Path $tempRoot 'data'
$workspaceDir = Join-Path $tempRoot 'workspace'
$tempConfigPath = Join-Path $tempRoot 'sovereign.toml'
$daemonOutLog = Join-Path $tempRoot 'daemon.stdout.log'
$daemonErrLog = Join-Path $tempRoot 'daemon.stderr.log'

$hadPrevConfigEnv = Test-Path Env:SOVEREIGN_CONFIG
$prevConfigEnv = if ($hadPrevConfigEnv) { $env:SOVEREIGN_CONFIG } else { $null }
$hadPrevDataEnv = Test-Path Env:MAOS_DATA_DIR
$prevDataEnv = if ($hadPrevDataEnv) { $env:MAOS_DATA_DIR } else { $null }

$daemonProc = $null
$httpHandler = $null
$httpClient = $null

try {
    [void](New-Item -ItemType Directory -Path $tempRoot -Force)
    [void](New-Item -ItemType Directory -Path $dataDir -Force)
    [void](New-Item -ItemType Directory -Path $workspaceDir -Force)

    $configText = Build-TempConfigFromExample `
        -ExamplePath $exampleConfigPath `
        -BindPort $effectivePort `
        -DataDir $dataDir `
        -WebGuiDistDir $webGuiDist `
        -WorkspaceDir $workspaceDir `
        -BotsDirPath $botsDir `
        -TemplatesDirPath $templatesDir
    [System.IO.File]::WriteAllText($tempConfigPath, $configText, [System.Text.UTF8Encoding]::new($false))

    Write-Host "MAOS Sovereign E2E Harness"
    Write-Host "  Repo root : $repoRoot"
    Write-Host "  Temp root : $tempRoot"
    Write-Host "  Config    : $tempConfigPath"
    Write-Host "  Data dir  : $dataDir"
    Write-Host "  Port      : $effectivePort"
    Write-Host ""

    # (a) cargo test --workspace runs cleanly without e2e env overrides (CI parity)
    Remove-Item Env:SOVEREIGN_CONFIG -ErrorAction SilentlyContinue
    Remove-Item Env:MAOS_DATA_DIR -ErrorAction SilentlyContinue
    if ([string]::IsNullOrWhiteSpace($env:ORT_LIB_LOCATION) -and -not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $ortCacheRoot = Join-Path $env:LOCALAPPDATA 'ort.pyke.io\dfbin'
        if (Test-Path -LiteralPath $ortCacheRoot) {
            $ortLib = Get-ChildItem -LiteralPath $ortCacheRoot -Recurse -Filter 'onnxruntime.lib' -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($ortLib) { $env:ORT_LIB_LOCATION = $ortLib.DirectoryName }
        }
    }
    try {
        $testRes = Invoke-NativeCommand -FilePath 'cargo' -Arguments @('test', '--workspace') -WorkingDirectory $repoRoot -StreamOutput
        if ($testRes.ExitCode -eq 0) {
            $summaryMatches = [regex]::Matches($testRes.Output, '(\d+)\s+passed;\s+(\d+)\s+failed;\s+(\d+)\s+ignored')
            $passedTotal = 0
            $ignoredTotal = 0
            foreach ($m in $summaryMatches) {
                $passedTotal += [int]$m.Groups[1].Value
                $ignoredTotal += [int]$m.Groups[3].Value
            }
            $detail = if ($summaryMatches.Count -gt 0) {
                "{0} passed, 0 failed, {1} ignored" -f $passedTotal, $ignoredTotal
            } else {
                "exit 0"
            }
            Add-StepResult -Step 'cargo test --workspace' -Status 'PASS' -Detail $detail
        } else {
            Add-StepResult -Step 'cargo test --workspace' -Status 'FAIL' -Detail ("exit {0}" -f $testRes.ExitCode)
        }
    } catch {
        Add-StepResult -Step 'cargo test --workspace' -Status 'FAIL' -Detail $_.Exception.Message
    }

    # (a2) ring scripted eval
    $ringEvalScript = Join-Path $PSScriptRoot 'ring-eval.ps1'
    $psHostExe = (Get-Process -Id $PID).Path
    try {
        $ringEvalRes = Invoke-NativeCommand -FilePath $psHostExe -Arguments @(
            '-NoProfile',
            '-ExecutionPolicy', 'Bypass',
            '-File', $ringEvalScript,
            '-Scripted',
            '-SkipBuild'
        ) -WorkingDirectory $repoRoot -StreamOutput
        if ($ringEvalRes.ExitCode -eq 0) {
            $detail = if ($ringEvalRes.Output -match 'Passed:\s*[^\r\n]+') {
                $Matches[0]
            } elseif ($ringEvalRes.Output -match 'test result:[^\r\n]+') {
                $Matches[0]
            } else {
                'exit 0'
            }
            Add-StepResult -Step 'ring scripted eval' -Status 'PASS' -Detail $detail
        } else {
            Add-StepResult -Step 'ring scripted eval' -Status 'FAIL' -Detail ("exit {0}" -f $ringEvalRes.ExitCode)
        }
    } catch {
        Add-StepResult -Step 'ring scripted eval' -Status 'FAIL' -Detail $_.Exception.Message
    }

    $env:SOVEREIGN_CONFIG = $tempConfigPath
    $env:MAOS_DATA_DIR = $dataDir

    # (b) build sovereign binary
    $buildPassed = $false
    try {
        $buildRes = Invoke-NativeCommand -FilePath 'cargo' -Arguments @('build', '-p', 'sovereign') -WorkingDirectory $repoRoot -StreamOutput
        if ($buildRes.ExitCode -eq 0 -and (Test-Path -LiteralPath $sovereignExe)) {
            $buildPassed = $true
            Add-StepResult -Step 'cargo build -p sovereign' -Status 'PASS' -Detail $sovereignExe
        } else {
            Add-StepResult -Step 'cargo build -p sovereign' -Status 'FAIL' -Detail ("exit {0}; binary present={1}" -f $buildRes.ExitCode, (Test-Path -LiteralPath $sovereignExe))
        }
    } catch {
        Add-StepResult -Step 'cargo build -p sovereign' -Status 'FAIL' -Detail $_.Exception.Message
    }

    if (-not $buildPassed) {
        Add-StepResult -Step 'sovereign ingest' -Status 'FAIL' -Detail 'Skipped because sovereign build failed'
        Add-StepResult -Step 'sovereign search' -Status 'FAIL' -Detail 'Skipped because sovereign build failed'
        if ($WithGpuChat) {
            Add-StepResult -Step 'sovereign chat (GPU)' -Status 'FAIL' -Detail 'Skipped because sovereign build failed'
        } else {
            Add-StepResult -Step 'sovereign chat (GPU)' -Status 'SKIP' -Detail 'CPU-only default; pass -WithGpuChat to run'
        }
        Add-StepResult -Step 'sovereign audit verify' -Status 'FAIL' -Detail 'Skipped because sovereign build failed'
        Add-StepResult -Step 'daemon /api/health' -Status 'FAIL' -Detail 'Skipped because sovereign build failed'
    } else {
        # (c) sovereign ingest C:\maos\demo\industrial
        $ingestGpuLocked = $false
        $ingestStart = Get-Date
        try {
            if (-not (Test-Path -LiteralPath $demoCorpusDir)) {
                Add-StepResult -Step 'sovereign ingest' -Status 'FAIL' -Detail "Demo corpus not found: $demoCorpusDir"
            } else {
                if ($WithGpuChat) {
                    Acquire-GpuLock -LockPath $gpuLockPath
                    $ingestGpuLocked = $true
                }
                $ingestArgs = if ($WithGpuChat) { @('ingest', $demoCorpusDir) } else { @('ingest', '--no-vision', $demoCorpusDir) }
                $ingestRes = Invoke-NativeCommand -FilePath $sovereignExe -Arguments $ingestArgs -WorkingDirectory $tempRoot
                $dataFiles = @(Get-ChildItem -LiteralPath $dataDir -Recurse -File -ErrorAction SilentlyContinue)
                $ingestedCount = -1
                if ($ingestRes.Output -match '(?i)\bingested\s+(\d+)\s+document') {
                    $ingestedCount = [int]$Matches[1]
                }
                $failedCount = -1
                if ($ingestRes.Output -match '(?i)\bfailed\s+(\d+)\s+file') {
                    $failedCount = [int]$Matches[1]
                }
                $hasCorruptReasons = ($ingestRes.Output -match '(?i)pid_drawing\.png') -and ($ingestRes.Output -match '(?i)(crc|ihdr|png)')
                if ($ingestRes.Output -match 'M0 bootstrap scaffold') {
                    Add-StepResult -Step 'sovereign ingest' -Status 'FAIL' -Detail 'sovereign binary is still M0 bootstrap stub'
                } elseif ($ingestRes.ExitCode -ne 0) {
                    Add-StepResult -Step 'sovereign ingest' -Status 'FAIL' -Detail ("exit {0}: {1}" -f $ingestRes.ExitCode, ($ingestRes.Output.Trim() -replace '\s+', ' '))
                } elseif ($dataFiles.Count -eq 0) {
                    Add-StepResult -Step 'sovereign ingest' -Status 'FAIL' -Detail "Exited 0 but created no files in data_dir ($dataDir)"
                } elseif ($ingestedCount -lt 27 -or $failedCount -ne 3 -or -not $hasCorruptReasons) {
                    Add-StepResult -Step 'sovereign ingest' -Status 'FAIL' -Detail ("Expected >=27 ingested and 3 failed PNGs with reasons; got ingested={0}, failed={1}" -f $ingestedCount, $failedCount)
                } else {
                    Add-StepResult -Step 'sovereign ingest' -Status 'PASS' -Detail ("ingested={0}, failed={1} corrupt PNG(s), {2} data file(s)" -f $ingestedCount, $failedCount, $dataFiles.Count)
                }
            }
        } catch {
            Add-StepResult -Step 'sovereign ingest' -Status 'FAIL' -Detail $_.Exception.Message
        } finally {
            if ($ingestGpuLocked) {
                Release-GpuLock -LockPath $gpuLockPath -StartedAt $ingestStart
            }
        }

        # (d) sovereign search "P-12 vibration"
        try {
            $searchRes = Invoke-NativeCommand -FilePath $sovereignExe -Arguments @('search', 'P-12 vibration') -WorkingDirectory $tempRoot
            $hasSourcePath = ($searchRes.Output -match '(?i)(sop_pump_p12|pump_p12)') -and ($searchRes.Output -match '(?i)\.(md|png|csv|pdf|txt)')
            $hasPage = ($searchRes.Output -match '(?i)(?:\bp\.|\bpage\b)\s*[:=]?\s*(?:\d+|none|n/a|-)')
            if ($searchRes.Output -match 'M0 bootstrap scaffold') {
                Add-StepResult -Step 'sovereign search' -Status 'FAIL' -Detail 'sovereign binary is still M0 bootstrap stub'
            } elseif ($searchRes.ExitCode -ne 0) {
                Add-StepResult -Step 'sovereign search' -Status 'FAIL' -Detail ("exit {0}: {1}" -f $searchRes.ExitCode, ($searchRes.Output.Trim() -replace '\s+', ' '))
            } elseif ($searchRes.Output -notmatch '(?i)P-12' -or -not $hasSourcePath -or -not $hasPage) {
                Add-StepResult -Step 'sovereign search' -Status 'FAIL' -Detail 'Output did not contain expected P-12 hit with source_path AND page'
            } else {
                Add-StepResult -Step 'sovereign search' -Status 'PASS' -Detail 'Matched P-12 hit with source_path and page'
            }
        } catch {
            Add-StepResult -Step 'sovereign search' -Status 'FAIL' -Detail $_.Exception.Message
        }

        # (e) optional sovereign chat CLI check under GPU lock
        if (-not $WithGpuChat) {
            Add-StepResult -Step 'sovereign chat (GPU)' -Status 'SKIP' -Detail 'CPU-only default; pass -WithGpuChat to run'
        } else {
            $lockAcquired = $false
            $chatStart = Get-Date
            try {
                Acquire-GpuLock -LockPath $gpuLockPath
                $lockAcquired = $true

                $chatPrompt = 'Use kb_search for P-12 vibration thresholds and summarise the findings briefly with source citations.'
                $chatRes = Invoke-NativeCommand -FilePath $sovereignExe -Arguments @('chat', $chatPrompt, '--bot', 'analyst') -WorkingDirectory $tempRoot
                if ($chatRes.Output -match 'M0 bootstrap scaffold') {
                    Add-StepResult -Step 'sovereign chat (GPU)' -Status 'FAIL' -Detail 'sovereign binary is still M0 bootstrap stub'
                } elseif ($chatRes.ExitCode -ne 0) {
                    Add-StepResult -Step 'sovereign chat (GPU)' -Status 'FAIL' -Detail ("exit {0}: {1}" -f $chatRes.ExitCode, ($chatRes.Output.Trim() -replace '\s+', ' '))
                } elseif ($chatRes.Output -notmatch '(?i)P-12') {
                    Add-StepResult -Step 'sovereign chat (GPU)' -Status 'FAIL' -Detail 'Chat output did not cite P-12 findings'
                } else {
                    Add-StepResult -Step 'sovereign chat (GPU)' -Status 'PASS' -Detail 'analyst CLI chat grounded with P-12 citations'
                }
            } catch {
                Add-StepResult -Step 'sovereign chat (GPU)' -Status 'FAIL' -Detail $_.Exception.Message
            } finally {
                if ($lockAcquired) {
                    Release-GpuLock -LockPath $gpuLockPath -StartedAt $chatStart
                }
            }
        }

        # (f) sovereign audit verify
        try {
            $auditCliRes = Invoke-NativeCommand -FilePath $sovereignExe -Arguments @('audit', 'verify') -WorkingDirectory $tempRoot
            if ($auditCliRes.Output -match 'M0 bootstrap scaffold') {
                Add-StepResult -Step 'sovereign audit verify' -Status 'FAIL' -Detail 'sovereign binary is still M0 bootstrap stub'
            } elseif ($auditCliRes.ExitCode -ne 0) {
                Add-StepResult -Step 'sovereign audit verify' -Status 'FAIL' -Detail ("exit {0}: {1}" -f $auditCliRes.ExitCode, ($auditCliRes.Output.Trim() -replace '\s+', ' '))
            } elseif ($auditCliRes.Output -match '(?i)\b(fail(ed)?|corrupt|tamper|invalid)\b' -or $auditCliRes.Output -notmatch '(?i)\b(ok|verified|valid|clean|pass(ed)?)\b') {
                Add-StepResult -Step 'sovereign audit verify' -Status 'FAIL' -Detail ("Unexpected output: {0}" -f ($auditCliRes.Output.Trim() -replace '\s+', ' '))
            } else {
                Add-StepResult -Step 'sovereign audit verify' -Status 'PASS' -Detail 'Audit hash chain verified'
            }
        } catch {
            Add-StepResult -Step 'sovereign audit verify' -Status 'FAIL' -Detail $_.Exception.Message
        }

        # Ensure web-gui/dist/index.html is built for `/` test
        $distIndexPath = Join-Path $webGuiDist 'index.html'
        if (-not (Test-Path -LiteralPath $distIndexPath)) {
            try {
                $npmRes = Invoke-NativeCommand -FilePath 'npm' -Arguments @('--prefix', $webGuiDir, 'run', 'build') -WorkingDirectory $repoRoot
                if ($npmRes.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $distIndexPath)) {
                    Add-StepResult -Step 'web-gui dist ready' -Status 'FAIL' -Detail ("npm build failed (exit {0})" -f $npmRes.ExitCode)
                } else {
                    Add-StepResult -Step 'web-gui dist ready' -Status 'PASS' -Detail 'Built web-gui/dist/index.html'
                }
            } catch {
                Add-StepResult -Step 'web-gui dist ready' -Status 'FAIL' -Detail $_.Exception.Message
            }
        }

        # (g) Start daemon in background and run HTTP/API/GUI/security assertions
        $daemonHealthy = $false
        $baseUrl = "http://127.0.0.1:$effectivePort"
        $httpHandler = [System.Net.Http.HttpClientHandler]::new()
        $httpHandler.UseProxy = $false
        $httpClient = [System.Net.Http.HttpClient]::new($httpHandler)
        $httpClient.Timeout = [TimeSpan]::FromSeconds(10)

        if (-not (Test-TcpPortAvailable -CandidatePort $effectivePort)) {
            Add-StepResult -Step 'daemon /api/health' -Status 'FAIL' -Detail "Port $effectivePort is already in use before starting daemon"
        } else {
            try {
                $daemonProc = Start-Process `
                    -FilePath $sovereignExe `
                    -ArgumentList @('daemon') `
                    -WorkingDirectory $tempRoot `
                    -NoNewWindow `
                    -PassThru `
                    -RedirectStandardOutput $daemonOutLog `
                    -RedirectStandardError $daemonErrLog

                $deadline = (Get-Date).AddSeconds(20)
                $lastHealthErr = 'timed out waiting for /api/health'
                while ((Get-Date) -lt $deadline) {
                    if ($daemonProc.HasExited) {
                        [void]$daemonProc.WaitForExit(1000)
                        $outSnippet = if (Test-Path -LiteralPath $daemonOutLog) { [System.IO.File]::ReadAllText($daemonOutLog, [System.Text.Encoding]::UTF8) } else { '' }
                        $errSnippet = if (Test-Path -LiteralPath $daemonErrLog) { [System.IO.File]::ReadAllText($daemonErrLog, [System.Text.Encoding]::UTF8) } else { '' }
                        $combined = ("{0} {1}" -f $outSnippet, $errSnippet).Trim() -replace '\s+', ' '
                        $codeLabel = if ($null -ne $daemonProc.ExitCode) { "code $($daemonProc.ExitCode)" } else { 'exited' }
                        $lastHealthErr = "daemon exited early ($codeLabel): $combined"
                        break
                    }
                    try {
                        $hResp = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/health"
                        if ($hResp.StatusCode -eq 200) {
                            $hJson = $hResp.Body | ConvertFrom-Json
                            if ($hJson.PSObject.Properties['status'] -and $hJson.status -eq 'ok') {
                                $verText = if ($hJson.PSObject.Properties['version']) { [string]$hJson.version } else { 'unknown' }
                                $modeText = if ($hJson.PSObject.Properties['mode']) { [string]$hJson.mode } else { 'unknown' }
                                $daemonHealthy = $true
                                Add-StepResult -Step 'daemon /api/health' -Status 'PASS' -Detail ("200 ok (version={0}, mode={1})" -f $verText, $modeText)
                                break
                            }
                            $lastHealthErr = "200 returned unexpected status field: $($hResp.Body)"
                        } else {
                            $lastHealthErr = "HTTP $($hResp.StatusCode)"
                        }
                    } catch {
                        $lastHealthErr = $_.Exception.Message
                    }
                    Start-Sleep -Milliseconds 250
                }
                if (-not $daemonHealthy) {
                    Add-StepResult -Step 'daemon /api/health' -Status 'FAIL' -Detail $lastHealthErr
                }
            } catch {
                Add-StepResult -Step 'daemon /api/health' -Status 'FAIL' -Detail $_.Exception.Message
            }
        }

        if ($daemonHealthy) {
            # Read <data_dir>/daemon.token
            $tokenPath = Join-Path $dataDir 'daemon.token'
            $daemonToken = $null
            $tokDeadline = (Get-Date).AddSeconds(3)
            while ((Get-Date) -lt $tokDeadline) {
                if (Test-Path -LiteralPath $tokenPath) {
                    $rawTok = try { [System.IO.File]::ReadAllText($tokenPath, [System.Text.Encoding]::UTF8) } catch { $null }
                    if ($null -ne $rawTok -and -not [string]::IsNullOrWhiteSpace($rawTok)) {
                        $daemonToken = $rawTok.Trim().Trim([char]0xFEFF)
                        break
                    }
                }
                Start-Sleep -Milliseconds 100
            }

            if ([string]::IsNullOrWhiteSpace($daemonToken)) {
                Add-StepResult -Step 'daemon.token read' -Status 'FAIL' -Detail "Missing or empty token at $tokenPath"
            } else {
                Add-StepResult -Step 'daemon.token read' -Status 'PASS' -Detail ("{0} chars" -f $daemonToken.Length)

                # GET /api/status
                try {
                    $r = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/status" -Token $daemonToken
                    if ($r.StatusCode -eq 200) {
                        $j = $r.Body | ConvertFrom-Json
                        $hasNet = $j.PSObject.Properties['net_status'] -and ($null -ne $j.net_status) -and $j.net_status.PSObject.Properties['status']
                        $hasAudit = $j.PSObject.Properties['audit_ok']
                        if ($hasNet -and $j.net_status.status -eq 'clean' -and $hasAudit -and $j.audit_ok -eq $true) {
                            Add-StepResult -Step 'GET /api/status' -Status 'PASS' -Detail "200 net=clean audit_ok=true"
                        } else {
                            Add-StepResult -Step 'GET /api/status' -Status 'FAIL' -Detail ("Unexpected payload: {0}" -f $r.Body)
                        }
                    } else {
                        Add-StepResult -Step 'GET /api/status' -Status 'FAIL' -Detail ("HTTP {0}" -f $r.StatusCode)
                    }
                } catch {
                    Add-StepResult -Step 'GET /api/status' -Status 'FAIL' -Detail $_.Exception.Message
                }

                # GET /api/bots
                try {
                    $r = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/bots" -Token $daemonToken
                    if ($r.StatusCode -eq 200) {
                        $j = $r.Body | ConvertFrom-Json
                        $botsList = @(if ($j.PSObject.Properties['bots'] -and $null -ne $j.bots) { $j.bots })
                        $botIds = @($botsList | Where-Object { $null -ne $_ -and $_.PSObject.Properties['id'] } | ForEach-Object { [string]$_.id })
                        $expectedIds = @('lead', 'analyst', 'engineer', 'doc-writer', 'inspector')
                        $missing = @($expectedIds | Where-Object { $botIds -notcontains $_ })
                        $strayIds = @($botIds | Where-Object { $_ -in @('drafter', 'reviewer') })
                        $allowedRoles = @('reasoning', 'code', 'vision')
                        $schemaErrors = [System.Collections.Generic.List[string]]::new()
                        foreach ($bot in $botsList) {
                            if ($null -eq $bot) { continue }
                            $bid = if ($bot.PSObject.Properties['id']) { [string]$bot.id } else { '<missing-id>' }
                            foreach ($reqProp in @('id', 'name', 'description', 'model_role', 'tools')) {
                                if (-not $bot.PSObject.Properties[$reqProp]) {
                                    $schemaErrors.Add("$bid missing $reqProp")
                                }
                            }
                            if ($bot.PSObject.Properties['model_role'] -and ([string]$bot.model_role -notin $allowedRoles)) {
                                $schemaErrors.Add("$bid invalid model_role '$($bot.model_role)'")
                            }
                            if ($bot.PSObject.Properties['tools'] -and (@($bot.tools) -contains 'inspect_image')) {
                                $schemaErrors.Add("$bid has stray tool 'inspect_image'")
                            }
                        }
                        if ($missing.Count -eq 0 -and $strayIds.Count -eq 0 -and $schemaErrors.Count -eq 0) {
                            Add-StepResult -Step 'GET /api/bots' -Status 'PASS' -Detail ("200 bots=[{0}]" -f ($botIds -join ','))
                        } else {
                            $errParts = @()
                            if ($missing.Count -gt 0) { $errParts += "missing=$($missing -join ',')" }
                            if ($strayIds.Count -gt 0) { $errParts += "stray=$($strayIds -join ',')" }
                            if ($schemaErrors.Count -gt 0) { $errParts += ($schemaErrors -join '; ') }
                            Add-StepResult -Step 'GET /api/bots' -Status 'FAIL' -Detail ($errParts -join ' | ')
                        }
                    } else {
                        Add-StepResult -Step 'GET /api/bots' -Status 'FAIL' -Detail ("HTTP {0}" -f $r.StatusCode)
                    }
                } catch {
                    Add-StepResult -Step 'GET /api/bots' -Status 'FAIL' -Detail $_.Exception.Message
                }

                # GET /api/kb/search
                try {
                    $q = [System.Uri]::EscapeDataString('P-12 vibration')
                    $r = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/kb/search?q=$q&limit=10" -Token $daemonToken
                    if ($r.StatusCode -eq 200) {
                        $j = $r.Body | ConvertFrom-Json
                        $hitsList = @(if ($j.PSObject.Properties['hits'] -and $null -ne $j.hits) { $j.hits })
                        $hitCount = $hitsList.Count
                        if ($hitCount -ge 1) {
                            $firstHit = $hitsList[0]
                            $hasFields = $null -ne $firstHit -and
                                $firstHit.PSObject.Properties['doc_id'] -and
                                $firstHit.PSObject.Properties['chunk_id'] -and
                                $firstHit.PSObject.Properties['text'] -and -not [string]::IsNullOrWhiteSpace([string]$firstHit.text) -and
                                $firstHit.PSObject.Properties['source_path'] -and -not [string]::IsNullOrWhiteSpace([string]$firstHit.source_path)
                            if ($hasFields) {
                                Add-StepResult -Step 'GET /api/kb/search' -Status 'PASS' -Detail ("200 hits={0}" -f $hitCount)
                            } else {
                                Add-StepResult -Step 'GET /api/kb/search' -Status 'FAIL' -Detail 'Hit missing required API.md fields (doc_id/chunk_id/text/source_path)'
                            }
                        } else {
                            Add-StepResult -Step 'GET /api/kb/search' -Status 'FAIL' -Detail '200 but returned 0 hits'
                        }
                    } else {
                        Add-StepResult -Step 'GET /api/kb/search' -Status 'FAIL' -Detail ("HTTP {0}" -f $r.StatusCode)
                    }
                } catch {
                    Add-StepResult -Step 'GET /api/kb/search' -Status 'FAIL' -Detail $_.Exception.Message
                }

                # GET /api/audit/verify
                try {
                    $r = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/audit/verify" -Token $daemonToken
                    if ($r.StatusCode -eq 200) {
                        $j = $r.Body | ConvertFrom-Json
                        $hasOk = $j.PSObject.Properties['ok']
                        $hasChecked = $j.PSObject.Properties['checked_events']
                        $noErr = (-not $j.PSObject.Properties['error']) -or ($null -eq $j.error) -or ([string]::IsNullOrEmpty([string]$j.error))
                        if ($hasOk -and $j.ok -eq $true -and $hasChecked -and [int]$j.checked_events -ge 1 -and $noErr) {
                            Add-StepResult -Step 'GET /api/audit/verify' -Status 'PASS' -Detail ("200 ok=true checked_events={0}" -f $j.checked_events)
                        } else {
                            Add-StepResult -Step 'GET /api/audit/verify' -Status 'FAIL' -Detail ("Unexpected payload: {0}" -f $r.Body)
                        }
                    } else {
                        Add-StepResult -Step 'GET /api/audit/verify' -Status 'FAIL' -Detail ("HTTP {0}" -f $r.StatusCode)
                    }
                } catch {
                    Add-StepResult -Step 'GET /api/audit/verify' -Status 'FAIL' -Detail $_.Exception.Message
                }

                # GET / serving web-gui/dist/index.html
                try {
                    $r = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/"
                    $expectedHtml = if (Test-Path -LiteralPath $distIndexPath) { [System.IO.File]::ReadAllText($distIndexPath, [System.Text.Encoding]::UTF8) } else { '' }
                    $isHtmlCt = ([string]::IsNullOrEmpty($r.ContentType)) -or ($r.ContentType -match 'text/html')
                    if ($r.StatusCode -eq 200 -and $isHtmlCt -and $r.Body -match 'MAOS Sovereign' -and $r.Body -match '<div id="root">' -and ($expectedHtml -eq '' -or $r.Body.Trim() -eq $expectedHtml.Trim())) {
                        Add-StepResult -Step 'GET / (web-gui/dist)' -Status 'PASS' -Detail '200 served web-gui/dist/index.html'
                    } else {
                        Add-StepResult -Step 'GET / (web-gui/dist)' -Status 'FAIL' -Detail ("HTTP {0} Content-Type={1}" -f $r.StatusCode, $r.ContentType)
                    }
                } catch {
                    Add-StepResult -Step 'GET / (web-gui/dist)' -Status 'FAIL' -Detail $_.Exception.Message
                }

                # 401 on missing Bearer token
                try {
                    $r = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/status"
                    if ($r.StatusCode -eq 401) {
                        Add-StepResult -Step 'Auth check (no Bearer -> 401)' -Status 'PASS' -Detail '401 Unauthorized'
                    } else {
                        Add-StepResult -Step 'Auth check (no Bearer -> 401)' -Status 'FAIL' -Detail ("Expected 401, got {0}" -f $r.StatusCode)
                    }
                } catch {
                    Add-StepResult -Step 'Auth check (no Bearer -> 401)' -Status 'FAIL' -Detail $_.Exception.Message
                }

                # 403 on foreign Origin
                try {
                    $r = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/status" -Token $daemonToken -Origin 'https://evil.example'
                    if ($r.StatusCode -eq 403) {
                        Add-StepResult -Step 'Origin check (foreign -> 403)' -Status 'PASS' -Detail '403 Forbidden'
                    } else {
                        Add-StepResult -Step 'Origin check (foreign -> 403)' -Status 'FAIL' -Detail ("Expected 403, got {0}" -f $r.StatusCode)
                    }
                } catch {
                    Add-StepResult -Step 'Origin check (foreign -> 403)' -Status 'FAIL' -Detail $_.Exception.Message
                }

                # 403 on confined KB ingest (foreign path, data_dir, and traversal)
                try {
                    $foreignDir = Join-Path $tempRoot 'foreign_secrets'
                    [void](New-Item -ItemType Directory -Path $foreignDir -Force)
                    [System.IO.File]::WriteAllText((Join-Path $foreignDir 'secret.txt'), 'private')
                    $rForeign = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/kb/ingest" -Token $daemonToken -Method 'POST' -JsonBody (@{ path = $foreignDir } | ConvertTo-Json)
                    $rData = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/kb/ingest" -Token $daemonToken -Method 'POST' -JsonBody (@{ path = $dataDir } | ConvertTo-Json)
                    $rTrav = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/kb/ingest" -Token $daemonToken -Method 'POST' -JsonBody (@{ path = '../foreign_secrets' } | ConvertTo-Json)
                    if ($rForeign.StatusCode -eq 403 -and $rData.StatusCode -eq 403 -and $rTrav.StatusCode -eq 403) {
                        Add-StepResult -Step 'Ingest confinement (foreign/data/.. -> 403)' -Status 'PASS' -Detail '403 Forbidden on foreign path, data_dir, and ..'
                    } else {
                        Add-StepResult -Step 'Ingest confinement (foreign/data/.. -> 403)' -Status 'FAIL' -Detail ("Expected 403/403/403, got {0}/{1}/{2}" -f $rForeign.StatusCode, $rData.StatusCode, $rTrav.StatusCode)
                    }
                } catch {
                    Add-StepResult -Step 'Ingest confinement (foreign/data/.. -> 403)' -Status 'FAIL' -Detail $_.Exception.Message
                }

                # (h) Live GPU SSE chat + interactive approval gate + xlsx download (only under -WithGpuChat)
                if ($WithGpuChat) {
                    $sseLock = $false
                    $sseStart = Get-Date
                    $sseClient = $null
                    try {
                        Acquire-GpuLock -LockPath $gpuLockPath
                        $sseLock = $true

                        $sseHandler = [System.Net.Http.HttpClientHandler]::new()
                        $sseHandler.UseProxy = $false
                        $sseClient = [System.Net.Http.HttpClient]::new($sseHandler)
                        $sseClient.Timeout = [TimeSpan]::FromSeconds(300)

                        $chatPayload = @{
                            bot = 'doc-writer'
                            message = "Search the KB for 'P-12 vibration' with kb_search, then generate an xlsx workbook using make_xlsx (sheet_name='P12', headers=['Metric','Value'], rows=[['Warning (mm/s)', 4.5],['Critical (mm/s)', 7.1]]) with a column chart."
                            attachments = @()
                        } | ConvertTo-Json -Depth 5

                        $chatReq = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Post, "$baseUrl/api/chat")
                        [void]$chatReq.Headers.TryAddWithoutValidation('Authorization', "Bearer $daemonToken")
                        $chatReq.Content = [System.Net.Http.StringContent]::new($chatPayload, [System.Text.Encoding]::UTF8, 'application/json')

                        $sseResp = $sseClient.SendAsync($chatReq, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
                        if ([int]$sseResp.StatusCode -ne 200) {
                            throw "POST /api/chat returned HTTP $([int]$sseResp.StatusCode)"
                        }

                        $sseStream = $sseResp.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
                        $reader = [System.IO.StreamReader]::new($sseStream, [System.Text.Encoding]::UTF8)

                        $curEvent = ''
                        $dataLines = [System.Collections.Generic.List[string]]::new()
                        $approvalCount = 0
                        $toolCallsSeen = [System.Collections.Generic.List[string]]::new()
                        $tokenBuf = [System.Text.StringBuilder]::new()
                        $artifactId = $null
                        $doneModel = $null
                        $doneAuditSeq = $null
                        $doneSummary = ''
                        $sseErr = $null

                        while ($null -ne ($line = $reader.ReadLine())) {
                            if ($line -eq '') {
                                if ($dataLines.Count -gt 0) {
                                    $rawJson = ($dataLines -join "`n")
                                    $evObj = $null
                                    try { $evObj = $rawJson | ConvertFrom-Json } catch {}
                                    if ($null -ne $evObj) {
                                        switch ($curEvent) {
                                            'token' {
                                                if ($evObj.PSObject.Properties['delta'] -and $tokenBuf.Length -lt 400) {
                                                    [void]$tokenBuf.Append([string]$evObj.delta)
                                                }
                                            }
                                            'tool_call' {
                                                if ($evObj.PSObject.Properties['name']) { $toolCallsSeen.Add([string]$evObj.name) }
                                            }
                                            'approval_required' {
                                                $approvalCount++
                                                $aprId = [string]$evObj.id
                                                $aprReq = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Post, "$baseUrl/api/approvals/$aprId")
                                                [void]$aprReq.Headers.TryAddWithoutValidation('Authorization', "Bearer $daemonToken")
                                                $aprReq.Content = [System.Net.Http.StringContent]::new('{"allow":true}', [System.Text.Encoding]::UTF8, 'application/json')
                                                $aprRes = $httpClient.SendAsync($aprReq).GetAwaiter().GetResult()
                                                if ([int]$aprRes.StatusCode -ne 200) {
                                                    throw "POST /api/approvals/$aprId failed HTTP $([int]$aprRes.StatusCode)"
                                                }
                                            }
                                            'artifact' {
                                                $artifactId = [string]$evObj.id
                                            }
                                            'done' {
                                                $doneModel = [string]$evObj.model_used
                                                $doneAuditSeq = [int]$evObj.audit_seq
                                                if ($evObj.PSObject.Properties['summary']) { $doneSummary = [string]$evObj.summary }
                                            }
                                            'error' {
                                                $sseErr = "$($evObj.code): $($evObj.message)"
                                            }
                                        }
                                    }
                                    $dataLines.Clear()
                                }
                                $curEvent = ''
                                continue
                            }
                            if ($line.StartsWith('event:')) {
                                $curEvent = $line.Substring(6).Trim()
                            } elseif ($line.StartsWith('data:')) {
                                $dataLines.Add($line.Substring(5).TrimStart())
                            }
                        }

                        if ($null -ne $sseErr) { throw "SSE error event: $sseErr" }
                        $snippet = ($doneSummary + ' ' + $tokenBuf.ToString()).Trim() -replace '\s+', ' '
                        if ($snippet.Length -gt 240) { $snippet = $snippet.Substring(0, 240) }
                        if ($approvalCount -lt 1) { throw "approval_required event was not emitted during GPU chat (tools=$($toolCallsSeen -join ',') output='$snippet')" }
                        if ([string]::IsNullOrWhiteSpace($artifactId)) { throw "artifact event was not emitted (tools=$($toolCallsSeen -join ',') output='$snippet')" }

                        # Verify artifact download by ID produces valid OOXML zip (PK header)
                        $dlReq = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Get, "$baseUrl/api/artifacts/$artifactId")
                        [void]$dlReq.Headers.TryAddWithoutValidation('Authorization', "Bearer $daemonToken")
                        $dlResp = $httpClient.SendAsync($dlReq).GetAwaiter().GetResult()
                        if ([int]$dlResp.StatusCode -ne 200) { throw "GET /api/artifacts/$artifactId failed HTTP $([int]$dlResp.StatusCode)" }
                        $dlBytes = $dlResp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
                        if ($dlBytes.Length -lt 4 -or $dlBytes[0] -ne 0x50 -or $dlBytes[1] -ne 0x4B) {
                            throw "Downloaded artifact $artifactId is not a valid XLSX/ZIP (len=$($dlBytes.Length))"
                        }

                        # Verify /api/status reports real resident model and GPU VRAM
                        $stAfter = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/status" -Token $daemonToken
                        $stJson = $stAfter.Body | ConvertFrom-Json
                        if ([string]::IsNullOrWhiteSpace([string]$stJson.model_resident)) {
                            throw "GET /api/status model_resident stayed null after GPU inference"
                        }

                        # Re-verify audit hash chain after live GPU chat, approvals, and artifact write
                        $audAfter = Invoke-HttpProbe -Client $httpClient -Url "$baseUrl/api/audit/verify" -Token $daemonToken
                        $audAfterJson = $audAfter.Body | ConvertFrom-Json
                        if ($audAfter.StatusCode -ne 200 -or $audAfterJson.ok -ne $true -or [int]$audAfterJson.checked_events -lt $doneAuditSeq) {
                            throw "Post-chat /api/audit/verify failed: $($audAfter.Body)"
                        }

                        Add-StepResult -Step 'POST /api/chat (GPU SSE + approval + xlsx)' -Status 'PASS' -Detail ("model={0} approvals={1} artifact={2} ({3} B) vram={4}/{5}MB audit_seq={6}" -f $stJson.model_resident, $approvalCount, $artifactId, $dlBytes.Length, $stJson.vram_used_mb, $stJson.vram_total_mb, $doneAuditSeq)
                    } catch {
                        Add-StepResult -Step 'POST /api/chat (GPU SSE + approval + xlsx)' -Status 'FAIL' -Detail $_.Exception.Message
                    } finally {
                        if ($null -ne $sseClient) { $sseClient.Dispose() }
                        if ($null -ne $sseHandler) { $sseHandler.Dispose() }
                        if ($null -ne $daemonProc) {
                            Stop-ProcessTree -Process $daemonProc
                            $daemonProc.Dispose()
                            $daemonProc = $null
                        }
                        if ($sseLock) {
                            Release-GpuLock -LockPath $gpuLockPath -StartedAt $sseStart
                        }
                    }
                }
            }
        }
    }
} finally {
    if ($null -ne $httpClient) { $httpClient.Dispose() }
    if ($null -ne $httpHandler) { $httpHandler.Dispose() }

    if ($null -ne $daemonProc) {
        Stop-ProcessTree -Process $daemonProc
        $daemonProc.Dispose()
    }

    if ($hadPrevConfigEnv) { $env:SOVEREIGN_CONFIG = $prevConfigEnv } else { Remove-Item Env:SOVEREIGN_CONFIG -ErrorAction SilentlyContinue }
    if ($hadPrevDataEnv) { $env:MAOS_DATA_DIR = $prevDataEnv } else { Remove-Item Env:MAOS_DATA_DIR -ErrorAction SilentlyContinue }

    if ($KeepData) {
        Write-Host ""
        Write-Host "[INFO] -KeepData set; preserved temp directory: $tempRoot"
    } elseif (Test-Path -LiteralPath $tempRoot) {
        for ($rmTry = 0; $rmTry -lt 3 -and (Test-Path -LiteralPath $tempRoot); $rmTry++) {
            Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $tempRoot) {
                Start-Sleep -Milliseconds 150
            }
        }
    }
}

Write-Host ""
Write-Host "=== E2E Verification Summary ==="
$tableText = ($results | Format-Table -AutoSize | Out-String).TrimEnd()
Write-Host $tableText

$passCount = @($results | Where-Object { $_.Status -eq 'PASS' }).Count
$failCount = @($results | Where-Object { $_.Status -eq 'FAIL' }).Count
$skipCount = @($results | Where-Object { $_.Status -eq 'SKIP' }).Count
Write-Host ""
Write-Host ("Totals: {0} PASS, {1} FAIL, {2} SKIP" -f $passCount, $failCount, $skipCount)

if ($failCount -gt 0) {
    exit 1
}
exit 0
