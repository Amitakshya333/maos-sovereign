<#
.SYNOPSIS
    Cold-boot SIH Demo Rehearsal harness for MAOS Sovereign (M3-4).

.DESCRIPTION
    Exercises the full offline cold-boot SIH demonstration sequence on real local assets:
      1. Optional `cargo build -p sovereign --offline` (skip via -SkipBuild)
      2. Clean temp data_dir + workspace + sovereign.toml (derived from sovereign.example.toml)
      3. `sovereign ingest C:\maos\demo\industrial` (timed)
      4. `sovereign daemon` startup + `/api/health` + `/api/status` (timed)
      5. `GET /api/kb/search?q=P-12+vibration&limit=5` (timed)
      6. Live GPU SSE `POST /api/chat` producing grounded `.docx` memo (`Sources & Verification` verified via ZipArchive)
      7. Live GPU SSE `POST /api/chat` producing `.xlsx` threshold chart workbook (timed + ZIP verified)
      8. `GET /api/status` (VRAM telemetry) + `GET /api/audit/verify` + clean daemon/llama-server teardown
      9. Appends timed CSV telemetry to `-CsvPath` (default: C:\maos-sovereign-wt\demo_rehearsal_timings.csv)

.PARAMETER Runs
    Number of consecutive cold-boot rehearsal runs to execute (default: 1; pass 3 for stability pass).

.PARAMETER CsvPath
    Destination CSV path for timed checkpoints and artifact telemetry.

.PARAMETER Port
    Optional TCP port for daemon; defaults to an ephemeral free loopback port.

.PARAMETER SkipBuild
    Reuse existing target\debug\sovereign.exe instead of invoking `cargo build -p sovereign --offline`.

.PARAMETER KeepData
    Keep temporary rehearsal directories instead of deleting them on completion.
#>
[CmdletBinding()]
param(
    [ValidateRange(1, 20)][int]$Runs = 1,
    [string]$CsvPath = 'C:\maos-sovereign-wt\demo_rehearsal_timings.csv',
    [int]$Port = 0,
    [switch]$SkipBuild,
    [switch]$KeepData
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Net.Http
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$exampleConfigPath = Join-Path $repoRoot 'sovereign.example.toml'
$webGuiDist = Join-Path $repoRoot 'web-gui\dist'
$botsDir = Join-Path $repoRoot 'bots'
$templatesDir = Join-Path $repoRoot 'assets\templates'
$demoCorpusDir = 'C:\maos\demo\industrial'
$gpuLockPath = 'C:\maos-sovereign-wt\gpu.lock'
$sovereignExe = Join-Path $repoRoot 'target\debug\sovereign.exe'

function Format-TomlPath {
    param([Parameter(Mandatory)][string]$PathValue)
    return (($PathValue -replace '\\', '/') -replace '"', '\"')
}

function Get-FreeLoopbackPort {
    for ($i = 0; $i -lt 10; $i++) {
        $listener = $null
        $portCandidate = 0
        try {
            $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
            $listener.Start()
            $portCandidate = ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
        } finally {
            if ($null -ne $listener) { try { $listener.Stop() } catch {} }
        }
        if ($portCandidate -gt 0) { return $portCandidate }
    }
    throw 'Failed to allocate free loopback TCP port.'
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
    $replacements = [ordered]@{
        'bind_host'      = '"127.0.0.1"'
        'port'           = "$BindPort"
        'data_dir'       = ('"{0}"' -f (Format-TomlPath $DataDir))
        'web_gui_dist'   = ('"{0}"' -f (Format-TomlPath $WebGuiDistDir))
        'workspace_root' = ('"{0}"' -f (Format-TomlPath $WorkspaceDir))
        'bots_dir'       = ('"{0}"' -f (Format-TomlPath $BotsDirPath))
        'templates_dir'  = ('"{0}"' -f (Format-TomlPath $TemplatesDirPath))
    }

    $lines = [System.IO.File]::ReadAllLines($ExamplePath, [System.Text.Encoding]::UTF8)
    $outLines = [System.Collections.Generic.List[string]]::new()
    $inServer = $false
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
            $inServer = ($sectionName -eq 'server')
            $outLines.Add($line)
            continue
        }
        if ($inServer -and $trimmed -match '^([A-Za-z0-9_]+)\s*=') {
            $key = $Matches[1]
            if ($replacements.Contains($key)) {
                $outLines.Add(("{0} = {1}" -f $key, $replacements[$key]))
                [void]$seenKeys.Add($key)
                continue
            }
        }
        $outLines.Add($line)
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

function Acquire-GpuLock {
    param([Parameter(Mandatory)][string]$LockPath)
    $parent = Split-Path -Parent $LockPath
    if (-not (Test-Path -LiteralPath $parent)) {
        throw "GPU lock directory not found: $parent"
    }
    if (Test-Path -LiteralPath $LockPath) {
        $ageMin = ((Get-Date).ToUniversalTime() - (Get-Item -LiteralPath $LockPath).LastWriteTimeUtc).TotalMinutes
        if ($ageMin -gt 30) {
            Remove-Item -LiteralPath $LockPath -Force
        } else {
            $holder = Get-Content -LiteralPath $LockPath -Raw -ErrorAction SilentlyContinue
            $holderLabel = if ($null -ne $holder) { $holder.Trim() } else { 'unknown' }
            throw ("GPU lock is active ({0:N1} min old, holder='{1}'): {2}" -f $ageMin, $holderLabel, $LockPath)
        }
    }
    [void](New-Item -ItemType File -Path $LockPath -ErrorAction Stop)
    Set-Content -LiteralPath $LockPath -Value ("{0} {1} {2} REHEARSAL" -f $env:COMPUTERNAME, $PID, (Get-Date -Format o))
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

function Get-NvidiaVramUsedMb {
    try {
        $cmd = Get-Command 'nvidia-smi' -ErrorAction SilentlyContinue
        if ($null -eq $cmd) { return $null }
        $raw = & nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits 2>$null
        $first = @($raw | Select-Object -First 1)
        if ($first.Count -gt 0 -and ([string]$first[0]).Trim() -match '^\d+$') {
            return [int]([string]$first[0]).Trim()
        }
    } catch {}
    return $null
}

function Invoke-HttpJson {
    param(
        [Parameter(Mandatory)][System.Net.Http.HttpClient]$Client,
        [Parameter(Mandatory)][string]$Url,
        [string]$Token = ''
    )
    $req = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Get, $Url)
    try {
        if (-not [string]::IsNullOrEmpty($Token)) {
            [void]$req.Headers.TryAddWithoutValidation('Authorization', "Bearer $Token")
        }
        $resp = $Client.SendAsync($req).GetAwaiter().GetResult()
        try {
            $body = $resp.Content.ReadAsStringAsync().GetAwaiter().GetResult()
            return [pscustomobject]@{
                StatusCode = [int]$resp.StatusCode
                Body       = $body
            }
        } finally {
            $resp.Dispose()
        }
    } finally {
        $req.Dispose()
    }
}

function Invoke-SseChatTurn {
    param(
        [Parameter(Mandatory)][System.Net.Http.HttpClient]$SseClient,
        [Parameter(Mandatory)][System.Net.Http.HttpClient]$ApiClient,
        [Parameter(Mandatory)][string]$BaseUrl,
        [Parameter(Mandatory)][string]$Token,
        [Parameter(Mandatory)][string]$Bot,
        [Parameter(Mandatory)][string]$Message,
        [Parameter(Mandatory)][string]$ExpectedExtPrefix
    )
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $payload = @{
        bot         = $Bot
        message     = $Message
        attachments = @()
    } | ConvertTo-Json -Depth 5

    $req = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Post, "$BaseUrl/api/chat")
    [void]$req.Headers.TryAddWithoutValidation('Authorization', "Bearer $Token")
    $req.Content = [System.Net.Http.StringContent]::new($payload, [System.Text.Encoding]::UTF8, 'application/json')

    $resp = $SseClient.SendAsync($req, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
    try {
        if ([int]$resp.StatusCode -ne 200) {
            throw "POST /api/chat returned HTTP $([int]$resp.StatusCode)"
        }
        $stream = $resp.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
        $reader = [System.IO.StreamReader]::new($stream, [System.Text.Encoding]::UTF8)

        $curEvent = ''
        $dataLines = [System.Collections.Generic.List[string]]::new()
        $approvals = 0
        $tools = [System.Collections.Generic.List[string]]::new()
        $artifacts = [System.Collections.Generic.List[string]]::new()
        $tokenBuf = [System.Text.StringBuilder]::new()
        $doneModel = ''
        $doneAuditSeq = 0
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
                                if ($evObj.PSObject.Properties['delta'] -and $tokenBuf.Length -lt 300) {
                                    [void]$tokenBuf.Append([string]$evObj.delta)
                                }
                            }
                            'tool_call' {
                                if ($evObj.PSObject.Properties['name']) { $tools.Add([string]$evObj.name) }
                            }
                            'approval_required' {
                                $approvals++
                                $aprId = [string]$evObj.id
                                $aprReq = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Post, "$BaseUrl/api/approvals/$aprId")
                                [void]$aprReq.Headers.TryAddWithoutValidation('Authorization', "Bearer $Token")
                                $aprReq.Content = [System.Net.Http.StringContent]::new('{"allow":true}', [System.Text.Encoding]::UTF8, 'application/json')
                                $aprRes = $ApiClient.SendAsync($aprReq).GetAwaiter().GetResult()
                                try {
                                    if ([int]$aprRes.StatusCode -ne 200) {
                                        throw "POST /api/approvals/$aprId failed HTTP $([int]$aprRes.StatusCode)"
                                    }
                                } finally {
                                    $aprRes.Dispose()
                                    $aprReq.Dispose()
                                }
                            }
                            'artifact' {
                                $artifacts.Add([string]$evObj.id)
                            }
                            'done' {
                                $doneModel = [string]$evObj.model_used
                                $doneAuditSeq = [int]$evObj.audit_seq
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

        if ($null -ne $sseErr) { throw "SSE error: $sseErr" }
        $matchingId = @($artifacts | Where-Object { $_.StartsWith($ExpectedExtPrefix) } | Select-Object -Last 1)
        if ($matchingId.Count -eq 0) {
            $snippet = ($tokenBuf.ToString().Trim() -replace '\s+', ' ')
            throw ("Missing expected '{0}' artifact (got=[{1}], tools=[{2}], snippet='{3}')" -f $ExpectedExtPrefix, ($artifacts -join ','), ($tools -join ','), $snippet)
        }

        $dlReq = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Get, "$BaseUrl/api/artifacts/$($matchingId[0])")
        [void]$dlReq.Headers.TryAddWithoutValidation('Authorization', "Bearer $Token")
        $dlResp = $ApiClient.SendAsync($dlReq).GetAwaiter().GetResult()
        try {
            if ([int]$dlResp.StatusCode -ne 200) {
                throw "GET /api/artifacts/$($matchingId[0]) failed HTTP $([int]$dlResp.StatusCode)"
            }
            $bytes = $dlResp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
            if ($bytes.Length -lt 4 -or $bytes[0] -ne 0x50 -or $bytes[1] -ne 0x4B) {
                throw "Artifact $($matchingId[0]) is not a valid ZIP/OOXML container ($($bytes.Length) B)"
            }
            return [pscustomobject]@{
                Seconds      = [Math]::Round($sw.Elapsed.TotalSeconds, 2)
                ArtifactId   = $matchingId[0]
                Bytes        = $bytes
                Approvals    = $approvals
                Tools        = ($tools -join '+')
                ModelUsed    = $doneModel
                AuditSeq     = $doneAuditSeq
            }
        } finally {
            $dlResp.Dispose()
            $dlReq.Dispose()
        }
    } finally {
        $resp.Dispose()
        $req.Dispose()
    }
}

function Read-DocxDocumentXml {
    param([Parameter(Mandatory)][byte[]]$ZipBytes)
    $ms = [System.IO.MemoryStream]::new($ZipBytes, $false)
    try {
        $archive = [System.IO.Compression.ZipArchive]::new($ms, [System.IO.Compression.ZipArchiveMode]::Read, $false)
        try {
            $entry = $archive.GetEntry('word/document.xml')
            if ($null -eq $entry) { return '' }
            $reader = [System.IO.StreamReader]::new($entry.Open(), [System.Text.Encoding]::UTF8)
            try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
        } finally {
            $archive.Dispose()
        }
    } finally {
        $ms.Dispose()
    }
}

if (-not (Test-Path -LiteralPath $demoCorpusDir)) {
    throw "Demo corpus directory missing: $demoCorpusDir"
}
if (-not (Test-Path -LiteralPath (Join-Path $webGuiDist 'index.html'))) {
    throw "web-gui/dist/index.html missing; run 'npm --prefix web-gui run build' first."
}

if (-not $SkipBuild) {
    Write-Host "Building sovereign binary offline..."
    Push-Location $repoRoot
    try {
        & cargo build -p sovereign --offline
        if ($LASTEXITCODE -ne 0) { throw "cargo build -p sovereign --offline failed (exit $LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
}
if (-not (Test-Path -LiteralPath $sovereignExe)) {
    throw "Missing binary: $sovereignExe"
}

$csvParent = Split-Path -Parent $CsvPath
if (-not [string]::IsNullOrWhiteSpace($csvParent)) {
    [void](New-Item -ItemType Directory -Path $csvParent -Force)
}
$csvHeaders = @(
    'timestamp', 'run_index', 'status', 'total_s', 'ingest_s', 'daemon_boot_s',
    'kb_search_s', 'chat_docx_s', 'chat_xlsx_s', 'audit_verify_s',
    'ingested_docs', 'docx_artifact_id', 'docx_bytes', 'docx_has_sources',
    'xlsx_artifact_id', 'xlsx_bytes', 'vram_peak_mb', 'vram_post_stop_mb',
    'audit_events', 'notes'
)
if (-not (Test-Path -LiteralPath $CsvPath)) {
    [System.IO.File]::WriteAllText($CsvPath, (($csvHeaders -join ',') + "`n"), [System.Text.Encoding]::UTF8)
}

$hadPrevConfig = Test-Path Env:SOVEREIGN_CONFIG
$prevConfig = if ($hadPrevConfig) { $env:SOVEREIGN_CONFIG } else { $null }
$hadPrevData = Test-Path Env:MAOS_DATA_DIR
$prevData = if ($hadPrevData) { $env:MAOS_DATA_DIR } else { $null }

$allPassed = $true
$runSummaries = [System.Collections.Generic.List[object]]::new()

try {
    for ($runIdx = 1; $runIdx -le $Runs; $runIdx++) {
        $totalSw = [System.Diagnostics.Stopwatch]::StartNew()
        $effectivePort = if ($Port -gt 0) { $Port } else { Get-FreeLoopbackPort }
        $runRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("maos-rehearsal-{0}-r{1}-{2}" -f (Get-Date -Format 'yyyyMMdd-HHmmss'), $runIdx, $PID)
        $dataDir = Join-Path $runRoot 'data'
        $workspaceDir = Join-Path $runRoot 'workspace'
        $cfgPath = Join-Path $runRoot 'sovereign.toml'
        $outLog = Join-Path $runRoot 'daemon.stdout.log'
        $errLog = Join-Path $runRoot 'daemon.stderr.log'
        [void](New-Item -ItemType Directory -Path $dataDir -Force)
        [void](New-Item -ItemType Directory -Path $workspaceDir -Force)

        $cfgText = Build-TempConfigFromExample `
            -ExamplePath $exampleConfigPath `
            -BindPort $effectivePort `
            -DataDir $dataDir `
            -WebGuiDistDir $webGuiDist `
            -WorkspaceDir $workspaceDir `
            -BotsDirPath $botsDir `
            -TemplatesDirPath $templatesDir
        [System.IO.File]::WriteAllText($cfgPath, $cfgText, [System.Text.Encoding]::UTF8)

        $env:SOVEREIGN_CONFIG = $cfgPath
        $env:MAOS_DATA_DIR = $dataDir

        $gpuLocked = $false
        $gpuStart = Get-Date
        $daemonProc = $null
        $apiClient = $null
        $sseClient = $null

        $ingestS = 0.0; $bootS = 0.0; $searchS = 0.0; $docxS = 0.0; $xlsxS = 0.0; $auditS = 0.0
        $ingestedDocs = 0; $docxId = ''; $docxBytesLen = 0; $docxHasSources = $false
        $xlsxId = ''; $xlsxBytesLen = 0; $vramPeakMb = ''; $vramPostStopMb = ''
        $auditEvents = 0; $statusLabel = 'PASS'; $notes = ''

        try {
            Acquire-GpuLock -LockPath $gpuLockPath
            $gpuLocked = $true

            # 1. Cold-boot ingest
            $swStep = [System.Diagnostics.Stopwatch]::StartNew()
            $ingestOut = (& $sovereignExe ingest $demoCorpusDir 2>&1 | ForEach-Object { $_.ToString() }) -join "`n"
            $ingestExit = $LASTEXITCODE
            $ingestS = [Math]::Round($swStep.Elapsed.TotalSeconds, 2)
            if ($ingestExit -ne 0) {
                throw ("ingest failed exit {0}: {1}" -f $ingestExit, ($ingestOut -replace '\s+', ' '))
            }
            if ($ingestOut -match '(?i)\bingested\s+(\d+)\s+document') {
                $ingestedDocs = [int]$Matches[1]
            }
            if ($ingestedDocs -lt 27) {
                throw ("Expected >= 27 ingested docs, got {0}" -f $ingestedDocs)
            }

            # 2. Daemon start + /api/health + /api/status
            $swStep.Restart()
            $psi = [System.Diagnostics.ProcessStartInfo]::new()
            $psi.FileName = $sovereignExe
            $psi.Arguments = 'daemon'
            $psi.WorkingDirectory = $runRoot
            $psi.UseShellExecute = $false
            $psi.CreateNoWindow = $true
            $psi.RedirectStandardOutput = $true
            $psi.RedirectStandardError = $true
            $daemonProc = [System.Diagnostics.Process]::Start($psi)
            $outJob = Start-Job -ScriptBlock { param($p, $f) while ($null -ne ($l = $p.StandardOutput.ReadLine())) { [System.IO.File]::AppendAllText($f, $l + "`n") } } -ArgumentList $daemonProc, $outLog
            $errJob = Start-Job -ScriptBlock { param($p, $f) while ($null -ne ($l = $p.StandardError.ReadLine())) { [System.IO.File]::AppendAllText($f, $l + "`n") } } -ArgumentList $daemonProc, $errLog

            $handler = [System.Net.Http.HttpClientHandler]::new()
            $handler.UseProxy = $false
            $apiClient = [System.Net.Http.HttpClient]::new($handler)
            $apiClient.Timeout = [TimeSpan]::FromSeconds(15)

            $sseHandler = [System.Net.Http.HttpClientHandler]::new()
            $sseHandler.UseProxy = $false
            $sseClient = [System.Net.Http.HttpClient]::new($sseHandler)
            $sseClient.Timeout = [TimeSpan]::FromSeconds(240)

            $baseUrl = "http://127.0.0.1:$effectivePort"
            $tokenPath = Join-Path $dataDir 'daemon.token'
            $ready = $false
            $deadline = (Get-Date).AddSeconds(25)
            while ((Get-Date) -lt $deadline) {
                if ($daemonProc.HasExited) { throw "Daemon exited early ($($daemonProc.ExitCode))" }
                if (Test-Path -LiteralPath $tokenPath) {
                    try {
                        $h = Invoke-HttpJson -Client $apiClient -Url "$baseUrl/api/health"
                        if ($h.StatusCode -eq 200) { $ready = $true; break }
                    } catch {}
                }
                Start-Sleep -Milliseconds 150
            }
            if (-not $ready) { throw "Timed out waiting for daemon /api/health" }
            $token = ([System.IO.File]::ReadAllText($tokenPath, [System.Text.Encoding]::UTF8)).Trim()
            $bootS = [Math]::Round($swStep.Elapsed.TotalSeconds, 2)

            # 3. KB search API check
            $swStep.Restart()
            $q = [System.Uri]::EscapeDataString('P-12 vibration')
            $sr = Invoke-HttpJson -Client $apiClient -Url "$baseUrl/api/kb/search?q=$q&limit=5" -Token $token
            if ($sr.StatusCode -ne 200) { throw "GET /api/kb/search HTTP $($sr.StatusCode)" }
            $sj = $sr.Body | ConvertFrom-Json
            if (@($sj.hits).Count -lt 1) { throw 'KB search returned 0 hits' }
            $searchS = [Math]::Round($swStep.Elapsed.TotalSeconds, 2)

            # 4. Live GPU chat -> grounded .docx memo
            $docxPrompt = "Search the KB for 'P-12 vibration' with kb_search, then generate a Word memo using make_docx (title='Pump P-12 Vibration Inspection Memo', filename='p12_inspection_memo', sections=[{'heading':'Threshold Summary','paragraphs':['Pump P-12 warning vibration is 4.5 mm/s RMS and critical shutdown is 7.1 mm/s RMS.']}])."
            $docxRes = Invoke-SseChatTurn `
                -SseClient $sseClient -ApiClient $apiClient -BaseUrl $baseUrl -Token $token `
                -Bot 'doc-writer' -Message $docxPrompt -ExpectedExtPrefix 'art_docx_'
            $docxS = $docxRes.Seconds
            $docxId = $docxRes.ArtifactId
            $docxBytesLen = $docxRes.Bytes.Length
            $docxXml = Read-DocxDocumentXml -ZipBytes $docxRes.Bytes
            $docxHasSources = ($docxXml -match 'Sources &amp; Verification' -or $docxXml -match 'Sources & Verification')
            if (-not $docxHasSources) {
                throw "Generated docx $docxId missing 'Sources & Verification' section"
            }

            # 5. Live GPU chat -> .xlsx chart deliverable
            $xlsxPrompt = "Search the KB for 'P-12 vibration' with kb_search, then generate an Excel workbook using make_xlsx (filename='p12_vibration_chart', sheet_name='P12 Thresholds', headers=['State','RMS_mm_s'], rows=[['Warning',4.5],['Critical',7.1],['Measured',7.4]]) with a column chart."
            $xlsxRes = Invoke-SseChatTurn `
                -SseClient $sseClient -ApiClient $apiClient -BaseUrl $baseUrl -Token $token `
                -Bot 'doc-writer' -Message $xlsxPrompt -ExpectedExtPrefix 'art_xlsx_'
            $xlsxS = $xlsxRes.Seconds
            $xlsxId = $xlsxRes.ArtifactId
            $xlsxBytesLen = $xlsxRes.Bytes.Length

            # 6. Status VRAM + Audit verification
            $stResp = Invoke-HttpJson -Client $apiClient -Url "$baseUrl/api/status" -Token $token
            $stJson = $stResp.Body | ConvertFrom-Json
            $smiVram = Get-NvidiaVramUsedMb
            if ($null -ne $stJson.vram_used_mb) {
                $vramPeakMb = [string]$stJson.vram_used_mb
            } elseif ($null -ne $smiVram) {
                $vramPeakMb = [string]$smiVram
            }

            $swStep.Restart()
            $audResp = Invoke-HttpJson -Client $apiClient -Url "$baseUrl/api/audit/verify" -Token $token
            $audJson = $audResp.Body | ConvertFrom-Json
            if ($audResp.StatusCode -ne 200 -or $audJson.ok -ne $true) {
                throw "Audit verification failed: $($audResp.Body)"
            }
            $auditEvents = [int]$audJson.checked_events
            $auditS = [Math]::Round($swStep.Elapsed.TotalSeconds, 2)
            $notes = "model=$($xlsxRes.ModelUsed) docx_tools=$($docxRes.Tools) xlsx_tools=$($xlsxRes.Tools)"
        } catch {
            $statusLabel = 'FAIL'
            $allPassed = $false
            $notes = ($_.Exception.Message -replace '[,\r\n]+', ' ').Trim()
        } finally {
            if ($null -ne $sseClient) { $sseClient.Dispose() }
            if ($null -ne $apiClient) { $apiClient.Dispose() }
            if ($null -ne $daemonProc) {
                Stop-ProcessTree -Process $daemonProc
                $daemonProc.Dispose()
            }
            Get-Job -ErrorAction SilentlyContinue | Remove-Job -Force -ErrorAction SilentlyContinue
            if ($gpuLocked) {
                Release-GpuLock -LockPath $gpuLockPath -StartedAt $gpuStart
            }
            $postVram = Get-NvidiaVramUsedMb
            if ($null -ne $postVram) { $vramPostStopMb = [string]$postVram }
            if (-not $KeepData -and (Test-Path -LiteralPath $runRoot)) {
                Remove-Item -LiteralPath $runRoot -Recurse -Force -ErrorAction SilentlyContinue
            }
        }

        $totalS = [Math]::Round($totalSw.Elapsed.TotalSeconds, 2)
        $rowValues = @(
            (Get-Date -Format o), $runIdx, $statusLabel, $totalS, $ingestS, $bootS,
            $searchS, $docxS, $xlsxS, $auditS,
            $ingestedDocs, $docxId, $docxBytesLen, $docxHasSources,
            $xlsxId, $xlsxBytesLen, $vramPeakMb, $vramPostStopMb,
            $auditEvents, ('"' + ($notes -replace '"', '""') + '"')
        )
        [System.IO.File]::AppendAllText($CsvPath, (($rowValues -join ',') + "`n"), [System.Text.Encoding]::UTF8)

        $summaryObj = [pscustomobject]@{
            Run             = $runIdx
            Status          = $statusLabel
            TotalSeconds    = $totalS
            IngestSeconds   = $ingestS
            BootSeconds     = $bootS
            SearchSeconds   = $searchS
            DocxSeconds     = $docxS
            XlsxSeconds     = $xlsxS
            AuditSeconds    = $auditS
            IngestedDocs    = $ingestedDocs
            DocxArtifact    = $docxId
            DocxHasSources  = $docxHasSources
            XlsxArtifact    = $xlsxId
            VramPeakMb      = $vramPeakMb
            VramPostStopMb  = $vramPostStopMb
            AuditEvents     = $auditEvents
            Notes           = $notes
        }
        $runSummaries.Add($summaryObj)
        Write-Host ("[{0}] Run {1}/{2}: total={3}s ingest={4}s boot={5}s docx={6}s({7}, sources={8}) xlsx={9}s({10}) vram={11}->{12}MB audit={13} notes={14}" -f `
            $statusLabel, $runIdx, $Runs, $totalS, $ingestS, $bootS, $docxS, $docxId, $docxHasSources, $xlsxS, $xlsxId, $vramPeakMb, $vramPostStopMb, $auditEvents, $notes)
    }
} finally {
    if ($hadPrevConfig) { $env:SOVEREIGN_CONFIG = $prevConfig } else { Remove-Item Env:SOVEREIGN_CONFIG -ErrorAction SilentlyContinue }
    if ($hadPrevData) { $env:MAOS_DATA_DIR = $prevData } else { Remove-Item Env:MAOS_DATA_DIR -ErrorAction SilentlyContinue }
}

Write-Host "Timing CSV written to: $CsvPath"
if (-not $allPassed) {
    exit 1
}
