<#
.SYNOPSIS
    Stage C-3 end-to-end check for the MAOS-native ModelRole::Code loop (Gate G1/G2).

.DESCRIPTION
    Verifies GET /api/code/config has enabled = true, creates a session scoped to a
    temporary copy of eval/code-spike/fixture inside workspace_root, posts one turn
    ("cargo test fails. Fix the bug in src/lib.rs so it passes."), auto-approves any
    code.approval.required SSE event via POST /api/approvals/{id} {"allow":true},
    asserts code.turn.completed, then runs cargo test --offline -q in the copy
    (expects exit 0), cleans up, and exits 0.

    Read-only with respect to crates/** and web-gui/**. Does not commit to git.

.PARAMETER BaseUrl
    Daemon base URL (default http://127.0.0.1:7341).

.PARAMETER Token
    Bearer token. Defaults to %LOCALAPPDATA%\MAOS-Sovereign\daemon.token.

.PARAMETER WorkspaceRoot
    Host-side workspace_root. Defaults to <repo>/workspace, or the workspace path
    reported by GET /api/code/config when that path exists locally.

.PARAMETER TimeoutSec
    Per-request SSE timeout in seconds (default 300).

.PARAMETER NoWait
    Fail fast when the daemon is not reachable. By default the script polls
    /api/health for up to -WaitSec seconds (slow boot / Tab 2 redeploy).

.PARAMETER WaitSec
    Seconds to wait for /api/health before giving up (default 30, ignored with -NoWait).
#>
[CmdletBinding()]
param(
    [string]$BaseUrl = '',
    [string]$Token = '',
    [string]$WorkspaceRoot = '',
    [int]$TimeoutSec = 300,
    [switch]$NoWait,
    [int]$WaitSec = 30
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Net.Http

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$fixtureDir = Join-Path $repoRoot 'eval\code-spike\fixture'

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

if (-not (Test-Path -LiteralPath $fixtureDir -PathType Container)) {
    throw "Fixture directory not found: $fixtureDir"
}

function New-CodeClient {
    param([int]$TimeoutSeconds)
    $handler = [System.Net.Http.HttpClientHandler]::new()
    $handler.UseProxy = $false
    $client = [System.Net.Http.HttpClient]::new($handler)
    $client.Timeout = [TimeSpan]::FromSeconds($TimeoutSeconds)
    return $client
}

function Get-ErrorDetail {
    param([string]$Body)
    if ([string]::IsNullOrWhiteSpace($Body)) { return '(empty response body)' }
    $flat = ($Body.Trim() -replace '\s+', ' ')
    if ($flat.Length -gt 300) { return $flat.Substring(0, 300) + '...' }
    return $flat
}

function Test-DaemonLive {
    param([Parameter(Mandatory)][string]$ProbeUrl)
    $probe = $null
    try {
        $probe = New-CodeClient -TimeoutSeconds 5
        $res = Invoke-CodeJson -Client $probe -Method 'GET' -Url ("$ProbeUrl/api/health") -AuthToken 'health-probe'
        return ($res.StatusCode -eq 200)
    } catch {
        return $false
    } finally {
        if ($null -ne $probe) { $probe.Dispose() }
    }
}

function Invoke-CodeJson {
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

function Resolve-SessionId {
    param([Parameter(Mandatory)][string]$Body)
    $obj = $Body | ConvertFrom-Json
    foreach ($prop in @('session_id', 'sessionId', 'id')) {
        if ($obj.PSObject.Properties[$prop] -and ($obj.$prop -is [string]) -and -not [string]::IsNullOrWhiteSpace([string]$obj.$prop)) {
            return [string]$obj.$prop
        }
    }
    throw "POST /api/code/sessions response did not contain a string session id: $Body"
}

function Resolve-ApprovalId {
    param([Parameter(Mandatory)]$DataObj)
    foreach ($prop in @('approval_id', 'approvalId', 'id')) {
        if ($DataObj.PSObject.Properties[$prop] -and -not [string]::IsNullOrWhiteSpace([string]$DataObj.$prop)) {
            return [string]$DataObj.$prop
        }
    }
    return $null
}

$httpClient = New-CodeClient -TimeoutSeconds 30
$approvalClient = New-CodeClient -TimeoutSeconds 30
$sseClient = $null
$tempDir = $null
try {
    # 0. Liveness probe: only start work when -BaseUrl is actually serving.
    $live = Test-DaemonLive -ProbeUrl $BaseUrl
    if (-not $live -and -not $NoWait -and $WaitSec -gt 0) {
        Write-Host "Daemon not up yet at $BaseUrl; waiting up to ${WaitSec}s for /api/health..."
        $deadline = (Get-Date).AddSeconds($WaitSec)
        while (-not $live -and (Get-Date) -lt $deadline) {
            Start-Sleep -Seconds 2
            $live = Test-DaemonLive -ProbeUrl $BaseUrl
        }
    }
    if (-not $live) {
        throw "Daemon not reachable at '$BaseUrl' (/api/health failed). Start it with 'sovereign daemon' (default http://127.0.0.1:7341), then re-run. Pass -NoWait to fail fast instead of waiting."
    }

    # 1. GET /api/code/config must report enabled = true.
    $cfg = Invoke-CodeJson -Client $httpClient -Method 'GET' -Url ("$BaseUrl/api/code/config") -AuthToken $Token
    if ($cfg.StatusCode -eq 401) {
        throw 'GET /api/code/config -> 401 Unauthorized: bearer token rejected. Copy the current token from <data_dir>/daemon.token (default %LOCALAPPDATA%\MAOS-Sovereign\daemon.token) and pass -Token.'
    }
    if ($cfg.StatusCode -eq 404) {
        throw 'GET /api/code/config -> 404: the C-1 code backend is not deployed on this daemon (crates/** is owned by Tab 2). Rebuild and redeploy sovereign.exe, then re-run.'
    }
    if ($cfg.StatusCode -ne 200) {
        throw "GET /api/code/config returned HTTP $($cfg.StatusCode): $(Get-ErrorDetail -Body $cfg.Body)"
    }
    $cfgJson = $null
    try {
        $cfgJson = $cfg.Body | ConvertFrom-Json
    } catch {
        throw "GET /api/code/config returned a non-JSON body: $(Get-ErrorDetail -Body $cfg.Body)"
    }
    if ($null -eq $cfgJson -or -not $cfgJson.PSObject.Properties['enabled'] -or $cfgJson.enabled -ne $true) {
        throw 'Code workspace is disabled (GET /api/code/config did not report enabled=true). Set `[code] enabled = true` (with `[code] context_window`, default 16384) in sovereign.toml and restart the daemon, then re-run.'
    }
    Write-Host 'PASS: GET /api/code/config enabled=true'

    # 2. Resolve host-side workspace_root.
    $resolvedWorkspace = $WorkspaceRoot
    if ([string]::IsNullOrWhiteSpace($resolvedWorkspace)) {
        foreach ($prop in @('workspace_root', 'workspaceRoot', 'workspace', 'repo_root')) {
            if ($cfgJson.PSObject.Properties[$prop] -and -not [string]::IsNullOrWhiteSpace([string]$cfgJson.$prop)) {
                $candidate = [string]$cfgJson.$prop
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

    # 3. Copy fixture into a temporary subfolder inside workspace_root.
    $stamp = (Get-Date -Format 'yyyyMMdd-HHmmss')
    $tempDir = Join-Path $resolvedWorkspace ("code-e2e-{0}-{1}" -f $stamp, $PID)
    New-Item -ItemType Directory -Path $tempDir -Force | Out-Null
    Copy-Item -Path (Join-Path $fixtureDir '*') -Destination $tempDir -Recurse -Force
    Write-Host "Fixture copied to: $tempDir"

    # 4. POST /api/code/sessions with that workspace path.
    $sessRes = Invoke-CodeJson -Client $httpClient -Method 'POST' `
        -Url ("$BaseUrl/api/code/sessions") -AuthToken $Token `
        -BodyObj @{ workspace = $tempDir }
    if ($sessRes.StatusCode -eq 401) {
        throw 'POST /api/code/sessions -> 401 Unauthorized: bearer token rejected. Copy the current token from <data_dir>/daemon.token and pass -Token.'
    }
    if ($sessRes.StatusCode -eq 409) {
        throw "POST /api/code/sessions -> 409 Conflict: $(Get-ErrorDetail -Body $sessRes.Body) The daemon holds a conflicting live session or workspace lock; cancel it (POST /api/code/sessions/{id}/cancel) or restart the daemon, then re-run."
    }
    if ($sessRes.StatusCode -ne 200 -and $sessRes.StatusCode -ne 201) {
        throw "POST /api/code/sessions returned HTTP $($sessRes.StatusCode): $(Get-ErrorDetail -Body $sessRes.Body)"
    }
    $sessionId = Resolve-SessionId -Body $sessRes.Body
    Write-Host "Session: $sessionId"

    # 5. POST one turn; stream SSE and auto-approve.
    $sseHandler = [System.Net.Http.HttpClientHandler]::new()
    $sseHandler.UseProxy = $false
    $sseClient = [System.Net.Http.HttpClient]::new($sseHandler)
    $sseClient.Timeout = [TimeSpan]::FromSeconds($TimeoutSec)

    $turnMessage = 'cargo test fails. Fix the bug in src/lib.rs so it passes.'
    $msgReq = $null
    $sseResp = $null
    try {
        $msgReq = [System.Net.Http.HttpRequestMessage]::new(
            [System.Net.Http.HttpMethod]::Post, ("$BaseUrl/api/code/sessions/$sessionId/messages"))
        [void]$msgReq.Headers.TryAddWithoutValidation('Authorization', ("Bearer {0}" -f $Token))
        [void]$msgReq.Headers.TryAddWithoutValidation('Accept', 'text/event-stream')
        $msgReq.Content = [System.Net.Http.StringContent]::new(
            (@{ prompt = $turnMessage } | ConvertTo-Json -Depth 4),
            [System.Text.Encoding]::UTF8, 'application/json')

        $sseResp = $sseClient.SendAsync($msgReq, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
        if ($sseResp.StatusCode -eq 409) {
            $conflictBytes = $sseResp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
            $conflictBody = [System.Text.Encoding]::UTF8.GetString($conflictBytes)
            throw "POST /api/code/sessions/$sessionId/messages -> 409 Conflict: $(Get-ErrorDetail -Body $conflictBody) A turn is already active on this session; cancel it first, then re-run."
        }
        if ($sseResp.StatusCode -eq 404) {
            throw "POST /api/code/sessions/$sessionId/messages -> 404: session id unknown to the daemon (it may have expired). Re-run to create a fresh session."
        }
        if ([int]$sseResp.StatusCode -ne 200) {
            $errBytes = $sseResp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
            $errBody = [System.Text.Encoding]::UTF8.GetString($errBytes)
            throw "POST /api/code/sessions/$sessionId/messages returned HTTP $([int]$sseResp.StatusCode): $(Get-ErrorDetail -Body $errBody)"
        }
        $stream = $sseResp.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
        $reader = [System.IO.StreamReader]::new($stream, [System.Text.Encoding]::UTF8)

        $curEvent = ''
        $dataLines = [System.Collections.Generic.List[string]]::new()
        $approvalCount = 0
        $approvedTools = [System.Collections.Generic.List[string]]::new()
        $completedSeen = $false
        $completedStatus = ''
        $completedToolCalls = 0
        $toolCallsSeen = [System.Collections.Generic.List[string]]::new()

        while ($null -ne ($line = $reader.ReadLine())) {
            if ($line -eq '') {
                if ($dataLines.Count -gt 0) {
                    $rawJson = ($dataLines -join "`n")
                    $evObj = $null
                    try { $evObj = $rawJson | ConvertFrom-Json } catch {}
                    if ($null -ne $evObj) {
                        switch ($curEvent) {
                            'code.tool.call' {
                                if ($evObj.PSObject.Properties['tool'] -and ($evObj.tool -is [string])) { $toolCallsSeen.Add([string]$evObj.tool) }
                            }
                            'code.approval.required' {
                                $approvalId = Resolve-ApprovalId -DataObj $evObj
                                if ([string]::IsNullOrWhiteSpace($approvalId)) {
                                    throw "code.approval.required event missing approval id: $rawJson"
                                }
                                $approvalTool = 'unknown'
                                if ($evObj.PSObject.Properties['tool'] -and ($evObj.tool -is [string]) -and -not [string]::IsNullOrWhiteSpace([string]$evObj.tool)) {
                                    $approvalTool = [string]$evObj.tool
                                }
                                $approvalCount++
                                $apr = Invoke-CodeJson -Client $approvalClient -Method 'POST' `
                                    -Url ("$BaseUrl/api/approvals/$approvalId") -AuthToken $Token `
                                    -BodyObj @{ allow = $true }
                                if ($apr.StatusCode -eq 404 -or $apr.StatusCode -eq 410) {
                                    throw "POST /api/approvals/$approvalId -> $($apr.StatusCode): approval already resolved or expired: $(Get-ErrorDetail -Body $apr.Body)"
                                }
                                if ($apr.StatusCode -ne 200) {
                                    throw "POST /api/approvals/$approvalId failed HTTP $($apr.StatusCode): $(Get-ErrorDetail -Body $apr.Body)"
                                }
                                $approvedTools.Add($approvalTool)
                                Write-Host "Approved $approvalId (tool=$approvalTool, code.approval.required #$approvalCount)"
                            }
                            'code.turn.completed' {
                                $completedSeen = $true
                                if ($evObj.PSObject.Properties['status'] -and ($evObj.status -is [string])) { $completedStatus = [string]$evObj.status }
                                if ($evObj.PSObject.Properties['tool_calls'] -and ($evObj.tool_calls -is [int] -or $evObj.tool_calls -is [long] -or $evObj.tool_calls -is [double])) { $completedToolCalls = [int]$evObj.tool_calls }
                            }
                            'code.error' {
                                $code = if ($evObj.PSObject.Properties['code'] -and ($evObj.code -is [string])) { [string]$evObj.code } else { 'code_error' }
                                $msg = if ($evObj.PSObject.Properties['message'] -and ($evObj.message -is [string])) { [string]$evObj.message } else { $rawJson }
                                throw "code.error event: ${code}: ${msg}"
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

        if (-not $completedSeen) {
            throw 'SSE stream ended without code.turn.completed.'
        }
        if ($completedStatus -eq '' -or $completedStatus -eq 'ok') {
            # clean terminal state; cargo test below is the real gate
        } elseif ($completedStatus -eq 'step_limit') {
            Write-Warning "code.turn.completed reported status 'step_limit' (tool_calls=$completedToolCalls); continuing to the cargo test gate."
        } else {
            throw "code.turn.completed reported status '$completedStatus' (tool_calls=$completedToolCalls)."
        }
        $missingApprovals = @('code.edit', 'code.run') | Where-Object { $approvedTools -notcontains $_ }
        if (@($missingApprovals).Count -gt 0) {
            throw "Expected approvals for BOTH code.edit and code.run, but only saw: $($approvedTools -join ', '). Missing: $($missingApprovals -join ', ')."
        }
        Write-Host ("PASS: code.turn.completed (tool_calls={0}, approvals={1}, tools={2})" -f $completedToolCalls, $approvalCount, ($toolCallsSeen -join ','))
    } finally {
        if ($null -ne $msgReq) { $msgReq.Dispose() }
        if ($null -ne $sseResp) { $sseResp.Dispose() }
    }

    # 6. Assert the fix: cargo test --offline -q must exit 0 in the copy.
    Push-Location -LiteralPath $tempDir
    try {
        & cargo test --offline -q *> $null
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test --offline -q failed with exit code $LASTEXITCODE in $tempDir"
        }
    } finally {
        Pop-Location
    }
    Write-Host 'PASS: cargo test --offline -q exit 0 in fixture copy'
    Write-Host 'E2E PASS'
    exit 0
} finally {
    if ($null -ne $sseClient) { $sseClient.Dispose() }
    if ($null -ne $httpClient) { $httpClient.Dispose() }
    if ($null -ne $approvalClient) { $approvalClient.Dispose() }
    if ($null -ne $tempDir -and (Test-Path -LiteralPath $tempDir)) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
