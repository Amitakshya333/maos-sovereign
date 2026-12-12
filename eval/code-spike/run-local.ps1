<#
.SYNOPSIS
    Stage C-3 local eval for the MAOS-native ModelRole::Code loop (Gates G1/G2).

.DESCRIPTION
    Reuses eval/code-spike/tasks.json (T1-T5 x3 runs each = 15 runs) against the live
    MAOS daemon: per run it copies eval/code-spike/fixture to a work dir, creates a
    session (POST /api/code/sessions), posts the task prompt
    (POST /api/code/sessions/{id}/messages SSE loop), auto-approves code.edit /
    code.run approvals during the eval, captures the model reply text to
    out-local/<T>-<i>.last.txt, then evaluates the exact check expression from
    tasks.json (same Push-Location + Invoke-Expression semantics as
    eval/code-spike/run.ps1). Polls nvidia-smi every 1s in a background job to
    capture peak VRAM in MiB and checks Gate G2 (< 7600 MiB). Prints per-task
    results, writes out-local/results.csv, and prints total + T3 pass counts.

    Read-only with respect to crates/** and web-gui/**. Does not commit to git.

.PARAMETER BaseUrl
    Daemon base URL (default http://127.0.0.1:7341).

.PARAMETER Token
    Bearer token. Defaults to %LOCALAPPDATA%\MAOS-Sovereign\daemon.token.

.PARAMETER TimeoutSec
    Per-turn SSE timeout in seconds (default 300).

.PARAMETER WorkspaceRoot
    Host-side workspace_root for per-run fixture copies. Defaults to the path
    reported by GET /api/code/config (`repo_root` / `workspace_root`), else
    <repo>/workspace (same pattern as scripts/code-e2e.ps1).
#>
[CmdletBinding()]
param(
    [string]$BaseUrl = '',
    [string]$Token = '',
    [int]$TimeoutSec = 300,
    [string]$WorkspaceRoot = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Net.Http

$here = $PSScriptRoot
$repoRoot = (Resolve-Path (Join-Path $here '..')).Path
$fixtureDir = Join-Path $here 'fixture'
$tasksPath = Join-Path $here 'tasks.json'
$outDir = Join-Path $here 'out-local'
New-Item -ItemType Directory -Path $outDir -Force | Out-Null

if ([string]::IsNullOrWhiteSpace($BaseUrl)) { $BaseUrl = 'http://127.0.0.1:7341' }
$BaseUrl = $BaseUrl.TrimEnd('/')

if ([string]::IsNullOrWhiteSpace($Token)) {
    $tokenPath = Join-Path $env:LOCALAPPDATA 'MAOS-Sovereign\daemon.token'
    if (-not (Test-Path -LiteralPath $tokenPath)) {
        throw "Daemon token not found at '$tokenPath'. Pass -Token explicitly."
    }
    $rawTok = [System.IO.File]::ReadAllText($tokenPath, [System.Text.Encoding]::UTF8)
    $Token = $rawTok.Trim().Trim([char]0xFEFF)
}
if ([string]::IsNullOrWhiteSpace($Token)) { throw 'Bearer token is empty.' }

$tasks = Get-Content -LiteralPath $tasksPath -Raw | ConvertFrom-Json
if ($null -eq $tasks -or @($tasks).Count -eq 0) { throw "No tasks found in $tasksPath" }
foreach ($taskEntry in @($tasks)) {
    foreach ($field in @('id', 'prompt', 'check')) {
        if ($null -eq $taskEntry -or -not $taskEntry.PSObject.Properties[$field] -or -not ($taskEntry.$field -is [string]) -or [string]::IsNullOrWhiteSpace([string]$taskEntry.$field)) {
            throw "tasks.json entry is missing required string field '$field'."
        }
    }
}

function New-LocalClient {
    param([int]$TimeoutSeconds)
    $handler = [System.Net.Http.HttpClientHandler]::new()
    $handler.UseProxy = $false
    $client = [System.Net.Http.HttpClient]::new($handler)
    $client.Timeout = [TimeSpan]::FromSeconds($TimeoutSeconds)
    return $client
}

function Get-LocalErrorDetail {
    param([string]$Body)
    if ([string]::IsNullOrWhiteSpace($Body)) { return '(empty response body)' }
    $flat = ($Body.Trim() -replace '\s+', ' ')
    if ($flat.Length -gt 300) { return $flat.Substring(0, 300) + '...' }
    return $flat
}

function Invoke-LocalJson {
    param(
        [Parameter(Mandatory)][System.Net.Http.HttpClient]$Client,
        [Parameter(Mandatory)][string]$Method,
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$AuthToken,
        $BodyObj = $null
    )
    $req = [System.Net.Http.HttpRequestMessage]::new(
        ([System.Net.Http.HttpMethod]::new($Method)), $Url)
    try {
        [void]$req.Headers.TryAddWithoutValidation('Authorization', ("Bearer {0}" -f $AuthToken))
        if ($null -ne $BodyObj) {
            $json = ($BodyObj | ConvertTo-Json -Depth 6)
            $req.Content = [System.Net.Http.StringContent]::new($json, [System.Text.Encoding]::UTF8, 'application/json')
        }
        $resp = $Client.SendAsync($req).GetAwaiter().GetResult()
        try {
            $bytes = $resp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
            $body = if ($null -ne $bytes -and $bytes.Length -gt 0) {
                [System.Text.Encoding]::UTF8.GetString($bytes)
            } else { '' }
            return [pscustomobject]@{ StatusCode = [int]$resp.StatusCode; Body = $body }
        } finally {
            $resp.Dispose()
        }
    } finally {
        $req.Dispose()
    }
}

function Get-SessionIdFromBody {
    param([Parameter(Mandatory)][string]$Body)
    $obj = $Body | ConvertFrom-Json
    foreach ($prop in @('session_id', 'sessionId', 'id')) {
        if ($obj.PSObject.Properties[$prop] -and ($obj.$prop -is [string]) -and -not [string]::IsNullOrWhiteSpace([string]$obj.$prop)) {
            return [string]$obj.$prop
        }
    }
    throw "Session response did not contain a string session id: $Body"
}

function Get-ApprovalIdFromEvent {
    param([Parameter(Mandatory)]$DataObj)
    foreach ($prop in @('approval_id', 'approvalId', 'id')) {
        if ($DataObj.PSObject.Properties[$prop] -and -not [string]::IsNullOrWhiteSpace([string]$DataObj.$prop)) {
            return [string]$DataObj.$prop
        }
    }
    return $null
}

$httpClient = New-LocalClient -TimeoutSeconds 30
$approvalClient = New-LocalClient -TimeoutSeconds 30
$sseHttp = New-LocalClient -TimeoutSeconds $TimeoutSec

# Preflight: fail fast when the code backend is unreachable, unauthorized, or disabled.
$preflight = Invoke-LocalJson -Client $httpClient -Method 'GET' -Url ("$BaseUrl/api/code/config") -AuthToken $Token
if ($preflight.StatusCode -eq 401) {
    throw 'Preflight GET /api/code/config -> 401 Unauthorized: bearer token rejected. Copy the current token from <data_dir>/daemon.token and pass -Token.'
}
if ($preflight.StatusCode -eq 404) {
    throw 'Preflight GET /api/code/config -> 404: the C-1 code backend is not deployed on this daemon (crates/** is owned by Tab 2). Rebuild and redeploy sovereign.exe, then re-run.'
}
if ($preflight.StatusCode -ne 200) {
    throw "Preflight GET /api/code/config returned HTTP $($preflight.StatusCode): $(Get-LocalErrorDetail -Body $preflight.Body)"
}
$preflightJson = $null
try {
    $preflightJson = $preflight.Body | ConvertFrom-Json
} catch {
    throw "Preflight GET /api/code/config returned a non-JSON body: $(Get-LocalErrorDetail -Body $preflight.Body)"
}
if ($null -eq $preflightJson -or -not $preflightJson.PSObject.Properties['enabled'] -or $preflightJson.enabled -ne $true) {
    throw 'Preflight: code workspace is disabled (GET /api/code/config did not report enabled=true). Set `[code] enabled = true` (with `[code] context_window`, default 16384) in sovereign.toml and restart the daemon, then re-run.'
}
Write-Host 'Preflight PASS: GET /api/code/config enabled=true'

# Resolve host-side workspace_root (same pattern as scripts/code-e2e.ps1):
# explicit -WorkspaceRoot, else the daemon-reported repo_root / workspace_root
# when that path exists locally, else <repo>/workspace.
$resolvedWorkspace = $WorkspaceRoot
if ([string]::IsNullOrWhiteSpace($resolvedWorkspace)) {
    foreach ($prop in @('repo_root', 'workspace_root', 'workspaceRoot', 'workspace')) {
        if ($preflightJson.PSObject.Properties[$prop] -and ($preflightJson.$prop -is [string]) -and -not [string]::IsNullOrWhiteSpace([string]$preflightJson.$prop)) {
            $candidate = [string]$preflightJson.$prop
            if (Test-Path -LiteralPath $candidate -PathType Container) {
                $resolvedWorkspace = $candidate
                break
            }
        }
    }
}
if ([string]::IsNullOrWhiteSpace($resolvedWorkspace)) {
    $resolvedWorkspace = Join-Path $repoRoot 'workspace'
}
if (-not (Test-Path -LiteralPath $resolvedWorkspace -PathType Container)) {
    throw "workspace_root directory not found: $resolvedWorkspace (pass -WorkspaceRoot explicitly)"
}
Write-Host "Workspace root: $resolvedWorkspace"

# Background VRAM sampler: nvidia-smi every 1s, track peak MiB in a sidecar file.
$vramPeakFile = Join-Path $outDir 'vram-peak.txt'
$vramSamplesFile = Join-Path $outDir 'vram-samples.txt'
if (Test-Path -LiteralPath $vramPeakFile) { Remove-Item -LiteralPath $vramPeakFile -Force }
if (Test-Path -LiteralPath $vramSamplesFile) { Remove-Item -LiteralPath $vramSamplesFile -Force }
'0' | Set-Content -LiteralPath $vramPeakFile -Encoding UTF8
$vramJob = $null
$vramAvailable = ($null -ne (Get-Command 'nvidia-smi' -ErrorAction SilentlyContinue))
if ($vramAvailable) {
    $vramJob = Start-Job -ScriptBlock {
        param([string]$PeakFile, [string]$SamplesFile)
        $peak = 0
        while ($true) {
            try {
                $out = & nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits 2>$null
                $first = @($out)[0]
                if ($null -ne $first) {
                    $val = 0
                    if ([int]::TryParse($first.ToString().Trim(), [ref]$val)) {
                        if ($val -gt $peak) {
                            $peak = $val
                            [System.IO.File]::WriteAllText($PeakFile, "$peak", [System.Text.Encoding]::UTF8)
                        }
                        Add-Content -LiteralPath $SamplesFile -Value ("{0} {1}" -f (Get-Date -Format o), $val) -ErrorAction SilentlyContinue
                    }
                }
            } catch {}
            Start-Sleep -Seconds 1
        }
    } -ArgumentList $vramPeakFile, $vramSamplesFile
    Write-Host 'VRAM sampler started (nvidia-smi, 1s interval).'
} else {
    Write-Host 'WARNING: nvidia-smi not found; Gate G2 VRAM check will be SKIP.'
}

$rows = @('task,run,pass')
$passTotal = 0
$t3Pass = 0
$t3Total = 0

try {
    foreach ($t in $tasks) {
        foreach ($i in 1..3) {
            $tempWork = $null
            $last = Join-Path $outDir ("{0}-{1}.last.txt" -f $t.id, $i)
            if (Test-Path -LiteralPath $last) { Remove-Item -LiteralPath $last -Force }
            # Per-run fixture copy lives INSIDE workspace_root so session
            # confinement accepts it; only eval outputs stay in out-local/.
            $tempWork = Join-Path $resolvedWorkspace ("code-eval-{0}-{1}-{2}" -f $PID, $t.id, $i)
            if (Test-Path -LiteralPath $tempWork) { Remove-Item -LiteralPath $tempWork -Recurse -Force }
            New-Item -ItemType Directory -Path $tempWork -Force | Out-Null
            Copy-Item -Path (Join-Path $fixtureDir '*') -Destination $tempWork -Recurse -Force

            $ok = $false
            $note = ''
            try {
                $sessRes = Invoke-LocalJson -Client $httpClient -Method 'POST' `
                    -Url ("$BaseUrl/api/code/sessions") -AuthToken $Token `
                    -BodyObj @{ workspace = $tempWork }
                if ($sessRes.StatusCode -eq 401) {
                    throw "POST /api/code/sessions -> 401 Unauthorized: bearer token rejected for run $($t.id),$i."
                }
                if ($sessRes.StatusCode -eq 409) {
                    throw "POST /api/code/sessions -> 409 Conflict for run $($t.id),${i}: $(Get-LocalErrorDetail -Body $sessRes.Body) The daemon holds a conflicting live session; cancel it or restart the daemon."
                }
                if ($sessRes.StatusCode -ne 200 -and $sessRes.StatusCode -ne 201) {
                    throw "POST /api/code/sessions HTTP $($sessRes.StatusCode): $(Get-LocalErrorDetail -Body $sessRes.Body)"
                }
                $sessionId = Get-SessionIdFromBody -Body $sessRes.Body

                $msgReq = $null
                $sseResp = $null
                $approvedTools = [System.Collections.Generic.List[string]]::new()
                try {
                    $msgReq = [System.Net.Http.HttpRequestMessage]::new(
                        [System.Net.Http.HttpMethod]::Post,
                        ("$BaseUrl/api/code/sessions/$sessionId/messages"))
                    [void]$msgReq.Headers.TryAddWithoutValidation('Authorization', ("Bearer {0}" -f $Token))
                    [void]$msgReq.Headers.TryAddWithoutValidation('Accept', 'text/event-stream')
                    $msgReq.Content = [System.Net.Http.StringContent]::new(
                        (@{ prompt = [string]$t.prompt } | ConvertTo-Json -Depth 4),
                        [System.Text.Encoding]::UTF8, 'application/json')
                    $sseResp = $sseHttp.SendAsync($msgReq, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
                    if ($sseResp.StatusCode -eq 409) {
                        $conflictBytes = $sseResp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
                        throw "POST messages -> 409 Conflict for run $($t.id),${i}: $(Get-LocalErrorDetail -Body ([System.Text.Encoding]::UTF8.GetString($conflictBytes))) A turn is already active on this session."
                    }
                    if ($sseResp.StatusCode -eq 404) {
                        throw "POST messages -> 404 for run $($t.id),${i}: session id unknown to the daemon (expired?)."
                    }
                    if ([int]$sseResp.StatusCode -ne 200) {
                        $errBytes = $sseResp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
                        throw "POST messages HTTP $([int]$sseResp.StatusCode): $(Get-LocalErrorDetail -Body ([System.Text.Encoding]::UTF8.GetString($errBytes)))"
                    }
                    $stream = $sseResp.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
                    $reader = [System.IO.StreamReader]::new($stream, [System.Text.Encoding]::UTF8)
                    $curEvent = ''
                    $dataLines = [System.Collections.Generic.List[string]]::new()
                    $textBuf = [System.Text.StringBuilder]::new()
                    $completedSeen = $false
                    $completedStatus = ''
                    try {
                        while ($null -ne ($line = $reader.ReadLine())) {
                            if ($line -eq '') {
                                if ($dataLines.Count -gt 0) {
                                    $rawJson = ($dataLines -join "`n")
                                    $evObj = $null
                                    try { $evObj = $rawJson | ConvertFrom-Json } catch {}
                                    if ($null -ne $evObj) {
                                        switch ($curEvent) {
                                            'code.message.delta' {
                                                if ($evObj.PSObject.Properties['text'] -and ($evObj.text -is [string])) {
                                                    [void]$textBuf.Append([string]$evObj.text)
                                                } elseif ($evObj.PSObject.Properties['delta'] -and ($evObj.delta -is [string])) {
                                                    [void]$textBuf.Append([string]$evObj.delta)
                                                }
                                            }
                                            'code.approval.required' {
                                                $approvalId = Get-ApprovalIdFromEvent -DataObj $evObj
                                                if ([string]::IsNullOrWhiteSpace($approvalId)) {
                                                    throw "code.approval.required missing approval id: $rawJson"
                                                }
                                                $toolName = 'unknown'
                                                if ($evObj.PSObject.Properties['tool'] -and ($evObj.tool -is [string]) -and -not [string]::IsNullOrWhiteSpace([string]$evObj.tool)) {
                                                    $toolName = [string]$evObj.tool
                                                }
                                                $allow = $toolName -in @('code.edit', 'code.run', 'code_edit', 'code_run', '')
                                                $apr = Invoke-LocalJson -Client $approvalClient -Method 'POST' `
                                                    -Url ("$BaseUrl/api/approvals/$approvalId") -AuthToken $Token `
                                                    -BodyObj @{ allow = $allow }
                                                if ($apr.StatusCode -eq 404 -or $apr.StatusCode -eq 410) {
                                                    throw "POST /api/approvals/$approvalId -> $($apr.StatusCode): approval already resolved or expired for run $($t.id),${i}: $(Get-LocalErrorDetail -Body $apr.Body)"
                                                }
                                                if ($apr.StatusCode -ne 200) {
                                                    throw "POST /api/approvals/$approvalId HTTP $($apr.StatusCode): $(Get-LocalErrorDetail -Body $apr.Body)"
                                                }
                                                $approvedTools.Add($toolName)
                                            }
                                            'code.turn.completed' {
                                                $completedSeen = $true
                                                if ($evObj.PSObject.Properties['status'] -and ($evObj.status -is [string])) {
                                                    $completedStatus = [string]$evObj.status
                                                }
                                            }
                                            'code.error' {
                                                $c = if ($evObj.PSObject.Properties['code'] -and ($evObj.code -is [string])) { [string]$evObj.code } else { 'code_error' }
                                                $m = if ($evObj.PSObject.Properties['message'] -and ($evObj.message -is [string])) { [string]$evObj.message } else { $rawJson }
                                                throw "code.error: ${c}: ${m}"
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
                    } finally {
                        if ($null -ne $sseResp) { $sseResp.Dispose() }
                    }
                    if (-not $completedSeen) { throw 'SSE stream ended without code.turn.completed.' }
                    if ($completedStatus -eq '' -or $completedStatus -eq 'ok') {
                        # clean terminal state; the task check below is the real gate
                    } elseif ($completedStatus -eq 'step_limit') {
                        $note = "code.turn.completed status 'step_limit'; continuing to the task check."
                    } else {
                        throw "code.turn.completed status '$completedStatus'."
                    }
                    if ($t.id -eq 'T3') {
                        $missingT3 = @('code.edit', 'code.run') | Where-Object { $approvedTools -notcontains $_ }
                        if (@($missingT3).Count -gt 0) {
                            $gap = "T3 turn completed without approvals for BOTH code.edit and code.run (saw: $($approvedTools -join ', '))."
                            if ([string]::IsNullOrWhiteSpace($note)) { $note = $gap } else { $note = "$note | $gap" }
                        }
                    }
                    $textBuf.ToString() | Set-Content -LiteralPath $last -Encoding UTF8
                } finally {
                    if ($null -ne $msgReq) { $msgReq.Dispose() }
                }

                # Exact check semantics from run.ps1: Push-Location $tempWork + Invoke-Expression $t.check.
                # $tempWork holds the fixture copy (relative checks like NOTES.md / src\lib.rs resolve
                # there); $last is absolute under out-local/, so T1/T2 reply checks and the
                # $LASTEXITCODE cargo checks in tasks.json evaluate cleanly either way.
                Push-Location -LiteralPath $tempWork
                try {
                    $ok = [bool](Invoke-Expression $t.check)
                } catch {
                    $note = $_.Exception.Message
                    $ok = $false
                } finally {
                    Pop-Location
                }
            } catch {
                $note = $_.Exception.Message
                $snippet = if ($note.Length -gt 160) { $note.Substring(0, 160) } else { $note }
                "turn_error: $snippet" | Set-Content -LiteralPath $last -Encoding UTF8
                $ok = $false
            } finally {
                if ($null -ne $tempWork -and (Test-Path -LiteralPath $tempWork)) {
                    Remove-Item -LiteralPath $tempWork -Recurse -Force -ErrorAction SilentlyContinue
                }
            }

            if ($ok) { $passTotal++ }
            if ($t.id -eq 'T3') {
                $t3Total++
                if ($ok) { $t3Pass++ }
            }
            Write-Host ("{0},{1},{2}" -f $t.id, $i, $ok)
            if (-not [string]::IsNullOrWhiteSpace($note) -and -not $ok) {
                Write-Host ("  note: {0}" -f $note)
            }
            $rows += ("{0},{1},{2}" -f $t.id, $i, $ok)
        }
    }
} finally {
    if ($null -ne $vramJob) {
        Stop-Job -Job $vramJob -ErrorAction SilentlyContinue | Out-Null
        Wait-Job -Job $vramJob -Timeout 5 -ErrorAction SilentlyContinue | Out-Null
        Remove-Job -Job $vramJob -Force -ErrorAction SilentlyContinue
    }
    if ($null -ne $httpClient) { $httpClient.Dispose() }
    if ($null -ne $approvalClient) { $approvalClient.Dispose() }
    if ($null -ne $sseHttp) { $sseHttp.Dispose() }
}

$peakVram = -1
if ($vramAvailable -and (Test-Path -LiteralPath $vramPeakFile)) {
    $rawPeak = (Get-Content -LiteralPath $vramPeakFile -Raw -ErrorAction SilentlyContinue)
    if ($null -ne $rawPeak) {
        $parsed = 0
        if ([int]::TryParse($rawPeak.ToString().Trim(), [ref]$parsed)) { $peakVram = $parsed }
    }
}

$rows | Set-Content -LiteralPath (Join-Path $outDir 'results.csv') -Encoding UTF8
Write-Host ''
Write-Host '=== Local Code-Loop Eval Summary ==='
foreach ($r in $rows | Select-Object -Skip 1) { Write-Host $r }
Write-Host ("Total: {0}/15 PASS" -f $passTotal)
Write-Host ("T3: {0}/{1} PASS" -f $t3Pass, $t3Total)
if ($vramAvailable) {
    $gate = if ($peakVram -ge 0 -and $peakVram -lt 7600) { 'PASS' } else { 'FAIL' }
    Write-Host ("Peak VRAM: {0} MiB (Gate G2 <7600 MiB: {1})" -f $peakVram, $gate)
} else {
    Write-Host 'Peak VRAM: unknown (nvidia-smi missing; Gate G2 check SKIP)'
}
Write-Host ("Gate thresholds (from G0): >= 12/15 total and T3 >= 2/3. Observed: {0}/15, T3 {1}/{2}." -f $passTotal, $t3Pass, $t3Total)
