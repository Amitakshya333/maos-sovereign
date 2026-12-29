#!/usr/bin/env pwsh
#Requires -Version 7.0
<#
.SYNOPSIS
  Capture Desk GUI screenshots across views, themes, and window sizes using headless Edge/Chromium.

.DESCRIPTION
  Theme selection uses ThemeContext's real storage key ('maos-theme' in localStorage and
  sessionStorage) via Chrome DevTools Protocol (Node built-in WebSocket; zero extra npm deps).
  Starts `npm run mock` (port 7341) and `npm run dev` (port 5173) only when -SkipServers is not
  set and those ports are not already listening, then stops only the exact PIDs it started.

.EXAMPLE
  pwsh -NoProfile -File scripts/gui-shots.ps1 -Out C:\tmp\maos-shots
  pwsh -NoProfile -File scripts/gui-shots.ps1 -Out C:\tmp\maos-shots -Views inbox,ring -Themes dark -Sizes 1440x900 -SkipServers
#>

[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)]
  [string]$Out,

  [switch]$AllowInsideRepo,

  [string[]]$Views = @(
    'ring',
    'code',
    'routines',
    'inbox',
    'mail',
    'contacts',
    'audit',
    'library',
    'vault',
    'memory',
    'settings',
    'chat',
    'cockpit',
    'evidence',
    'knowledge',
    'models',
    'approvals',
    'artifacts',
    'monitor'
  ),

  [string[]]$Themes = @('dark', 'light', 'high-contrast'),

  [string[]]$Sizes = @('1440x900', '1024x700'),

  [string]$BaseUrl = 'http://localhost:5173',

  [string]$Token = 'demo-token',

  [int]$MockPort = 7341,

  [int]$SettleMs = 1500,

  [switch]$SkipServers
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$webGuiDir = Join-Path $repoRoot 'web-gui'
$outFull = [System.IO.Path]::GetFullPath($Out)

# Refuse writing screenshots inside the repository unless explicitly opted in.
$repoPrefix = $repoRoot.TrimEnd([System.IO.Path]::DirectorySeparatorChar, [System.IO.Path]::AltDirectorySeparatorChar) + [System.IO.Path]::DirectorySeparatorChar
$insideRepo = $outFull.Equals($repoRoot, [System.StringComparison]::OrdinalIgnoreCase) -or
  $outFull.StartsWith($repoPrefix, [System.StringComparison]::OrdinalIgnoreCase)
if ($insideRepo -and -not $AllowInsideRepo) {
  throw "Refusing to write screenshots inside the repository ($outFull). Choose an external folder or pass -AllowInsideRepo."
}

New-Item -ItemType Directory -Force -Path $outFull | Out-Null

function Test-PortOpen {
  param(
    [string]$HostName,
    [int]$Port,
    [int]$TimeoutMs = 400
  )
  $client = [System.Net.Sockets.TcpClient]::new()
  try {
    $iar = $client.BeginConnect($HostName, $Port, $null, $null)
    if (-not $iar.AsyncWaitHandle.WaitOne($TimeoutMs, $false)) {
      return $false
    }
    $client.EndConnect($iar)
    return $true
  } catch {
    return $false
  } finally {
    $client.Dispose()
  }
}

function Wait-PortOpen {
  param(
    [string]$HostName,
    [int]$Port,
    [string]$Label,
    [int]$TimeoutSec = 30
  )
  $deadline = (Get-Date).AddSeconds($TimeoutSec)
  while ((Get-Date) -lt $deadline) {
    if (Test-PortOpen -HostName $HostName -Port $Port) {
      return
    }
    Start-Sleep -Milliseconds 250
  }
  throw "Timed out waiting for $Label on ${HostName}:${Port} after ${TimeoutSec}s."
}

function Find-BrowserExecutable {
  if ($IsWindows) {
    $candidates = @(
      (Join-Path ${env:ProgramFiles(x86)} 'Microsoft\Edge\Application\msedge.exe'),
      (Join-Path ${env:ProgramFiles} 'Microsoft\Edge\Application\msedge.exe'),
      (Join-Path ${env:LocalAppData} 'Microsoft\Edge\Application\msedge.exe')
    )
    foreach ($p in $candidates) {
      if ($p -and (Test-Path -LiteralPath $p -PathType Leaf)) {
        return $p
      }
    }
    foreach ($name in @('msedge.exe', 'msedge', 'chrome.exe', 'chrome', 'chromium.exe', 'chromium')) {
      $cmd = Get-Command $name -ErrorAction SilentlyContinue | Select-Object -First 1
      if ($cmd -and $cmd.Source) {
        return $cmd.Source
      }
    }
  } else {
    foreach ($name in @('chromium', 'chromium-browser', 'google-chrome', 'microsoft-edge')) {
      $cmd = Get-Command $name -ErrorAction SilentlyContinue | Select-Object -First 1
      if ($cmd -and $cmd.Source) {
        return $cmd.Source
      }
    }
  }
  throw 'Could not locate Microsoft Edge or Chromium. Install Edge/Chromium or add it to PATH.'
}

function Get-FreeTcpPort {
  $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
  $listener.Start()
  try {
    return ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
  } finally {
    $listener.Stop()
  }
}

function Stop-ExactProcess {
  param([int]$ProcessId)
  if ($ProcessId -le 0) { return }
  try {
    if ($IsWindows) {
      & taskkill.exe /PID $ProcessId /T /F 2>&1 | Out-Null
    } else {
      Stop-Process -Id $ProcessId -Force -ErrorAction SilentlyContinue
    }
  } catch {
    # Process already exited.
  }
}

$parsedUri = [System.Uri]$BaseUrl
$devHost = if ($parsedUri.Host) { $parsedUri.Host } else { '127.0.0.1' }
$devPort = if ($parsedUri.Port -gt 0) { $parsedUri.Port } else { 5173 }

$browserExe = Find-BrowserExecutable
$nodeCmd = Get-Command node -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $nodeCmd) {
  throw 'Node.js is required to drive headless CDP screenshots.'
}

$startedPids = [System.Collections.Generic.List[int]]::new()
$browserPid = 0
$tempProfile = Join-Path ([System.IO.Path]::GetTempPath()) ("maos-gui-shots-" + [Guid]::NewGuid().ToString('N'))
$tempCdpScript = Join-Path ([System.IO.Path]::GetTempPath()) ("maos-gui-shots-cdp-" + [Guid]::NewGuid().ToString('N') + '.mjs')

try {
  if (-not $SkipServers) {
    if (-not (Test-PortOpen -HostName '127.0.0.1' -Port $MockPort)) {
      Write-Host "Starting mock API (npm run mock) on port $MockPort..."
      $mockProc = if ($IsWindows) {
        Start-Process -FilePath 'cmd.exe' -ArgumentList '/c', 'npm', 'run', 'mock' -WorkingDirectory $webGuiDir -PassThru -WindowStyle Hidden
      } else {
        Start-Process -FilePath 'npm' -ArgumentList 'run', 'mock' -WorkingDirectory $webGuiDir -PassThru
      }
      $startedPids.Add($mockProc.Id)
      Wait-PortOpen -HostName '127.0.0.1' -Port $MockPort -Label 'mock API'
    } else {
      Write-Host "Mock API already listening on port $MockPort."
    }

    if (-not (Test-PortOpen -HostName $devHost -Port $devPort)) {
      Write-Host "Starting Vite dev server (npm run dev) on ${devHost}:${devPort}..."
      $devProc = if ($IsWindows) {
        Start-Process -FilePath 'cmd.exe' -ArgumentList '/c', 'npm', 'run', 'dev' -WorkingDirectory $webGuiDir -PassThru -WindowStyle Hidden
      } else {
        Start-Process -FilePath 'npm' -ArgumentList 'run', 'dev' -WorkingDirectory $webGuiDir -PassThru
      }
      $startedPids.Add($devProc.Id)
      Wait-PortOpen -HostName $devHost -Port $devPort -Label 'Vite dev server'
    } else {
      Write-Host "Vite dev server already listening on ${devHost}:${devPort}."
    }
  }

  $cdpPort = Get-FreeTcpPort
  New-Item -ItemType Directory -Force -Path $tempProfile | Out-Null

  $browserArgs = @(
    '--headless=new',
    '--disable-gpu-sandbox',
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-extensions',
    "--remote-debugging-port=$cdpPort",
    ("--user-data-dir=`"{0}`"" -f $tempProfile),
    'about:blank'
  )

  Write-Host "Launching browser: $browserExe (CDP port $cdpPort)"
  $browserProc = Start-Process -FilePath $browserExe -ArgumentList $browserArgs -PassThru
  $browserPid = $browserProc.Id
  Wait-PortOpen -HostName '127.0.0.1' -Port $cdpPort -Label 'browser CDP' -TimeoutSec 20

  $cdpJs = @'
import fs from 'node:fs';
import path from 'node:path';

const cfg = JSON.parse(process.argv[2]);
const listRes = await fetch(`http://127.0.0.1:${cfg.cdpPort}/json/list`);
const targets = await listRes.json();
const page = targets.find((t) => t.type === 'page') ?? targets[0];
if (!page?.webSocketDebuggerUrl) {
  throw new Error('No CDP page target found.');
}

const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  ws.addEventListener('open', resolve, { once: true });
  ws.addEventListener('error', reject, { once: true });
});

let nextId = 1;
const pending = new Map();
ws.addEventListener('message', (ev) => {
  const msg = JSON.parse(String(ev.data));
  if (msg.id && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) reject(new Error(msg.error.message || JSON.stringify(msg.error)));
    else resolve(msg.result);
  }
});

function send(method, params = {}) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

await send('Page.enable');
let themeScriptId = null;

for (const theme of cfg.themes) {
  if (themeScriptId) {
    await send('Page.removeScriptToEvaluateOnNewDocument', { identifier: themeScriptId });
  }
  const source = `try { localStorage.setItem('maos-theme', ${JSON.stringify(theme)}); sessionStorage.setItem('maos-theme', ${JSON.stringify(theme)}); } catch {}`;
  const added = await send('Page.addScriptToEvaluateOnNewDocument', { source });
  themeScriptId = added.identifier;

  for (const size of cfg.sizes) {
    const m = /^(\d+)x(\d+)$/.exec(size);
    if (!m) throw new Error(`Invalid size '${size}', expected WxH (e.g. 1440x900).`);
    const width = Number(m[1]);
    const height = Number(m[2]);
    await send('Emulation.setDeviceMetricsOverride', {
      width,
      height,
      deviceScaleFactor: 1,
      mobile: false,
    });

    for (const view of cfg.views) {
      const url = `${cfg.baseUrl.replace(/\/$/, '')}/?token=${encodeURIComponent(cfg.token)}#/${view}`;
      await send('Page.navigate', { url });
      await sleep(cfg.settleMs);
      await send('Runtime.evaluate', {
        expression: `try { localStorage.setItem('maos-theme', ${JSON.stringify(theme)}); document.documentElement.setAttribute('data-theme', ${JSON.stringify(theme)}); document.documentElement.style.colorScheme = ${JSON.stringify(theme === 'light' ? 'light' : 'dark')}; } catch {}`,
      });
      await sleep(150);
      const shot = await send('Page.captureScreenshot', { format: 'png' });
      const file = path.join(cfg.out, `${theme}_${size}_${view}.png`);
      fs.writeFileSync(file, Buffer.from(shot.data, 'base64'));
      console.log(`saved ${file}`);
    }
  }
}

ws.close();
'@

  Set-Content -LiteralPath $tempCdpScript -Value $cdpJs -Encoding utf8NoBOM

  $payload = @{
    cdpPort  = $cdpPort
    out      = $outFull
    baseUrl  = $BaseUrl
    token    = $Token
    themes   = @($Themes)
    sizes    = @($Sizes)
    views    = @($Views)
    settleMs = $SettleMs
  } | ConvertTo-Json -Compress

  & $nodeCmd.Source $tempCdpScript $payload
  if ($LASTEXITCODE -ne 0) {
    throw "CDP capture failed with exit code $LASTEXITCODE."
  }
} finally {
  if ($browserPid -gt 0) {
    Stop-ExactProcess -ProcessId $browserPid
  }
  foreach ($procId in $startedPids) {
    Stop-ExactProcess -ProcessId $procId
  }
  if (Test-Path -LiteralPath $tempCdpScript) {
    Remove-Item -LiteralPath $tempCdpScript -Force -ErrorAction SilentlyContinue
  }
  if (Test-Path -LiteralPath $tempProfile) {
    Remove-Item -LiteralPath $tempProfile -Recurse -Force -ErrorAction SilentlyContinue
  }
}
