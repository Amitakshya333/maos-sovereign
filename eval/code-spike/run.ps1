param([string]$Variant = "A", [int]$TimeoutSec = 600)
$here = $PSScriptRoot
$codex = "$env:LOCALAPPDATA\Programs\OpenAI\Codex\bin\codex.exe"
$env:CODEX_HOME = "$here\codex-home-$Variant"
$out = "$here\out-$Variant"; New-Item -ItemType Directory -Force $out | Out-Null
$rows = @("task,run,pass")
foreach ($t in (Get-Content "$here\tasks.json" -Raw | ConvertFrom-Json)) { foreach ($i in 1..3) {
  $work = "$out\$($t.id)-$i"; $last = "$out\$($t.id)-$i.last.txt"
  if (Test-Path $work) { Remove-Item -Recurse -Force $work }
  if (Test-Path $last) { Remove-Item -Force $last }
  Copy-Item -Recurse "$here\fixture" $work
  $jsonl = "$out\$($t.id)-$i.jsonl"
  $errLog = "$out\$($t.id)-$i.err.log"
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $codex
  $psi.Arguments = "exec --json --skip-git-repo-check -C `"$work`" -o `"$last`" `"$($t.prompt.Replace('"', '\"'))`""
  $psi.UseShellExecute = $false
  $psi.RedirectStandardInput = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.Environment["CODEX_HOME"] = "$here\codex-home-$Variant"
  $p = [System.Diagnostics.Process]::Start($psi)
  $p.StandardInput.Close()
  $outTask = $p.StandardOutput.ReadToEndAsync()
  $errTask = $p.StandardError.ReadToEndAsync()
  $timedOut = -not $p.WaitForExit($TimeoutSec * 1000)
  if ($timedOut) {
    try { $p.Kill($true) } catch {}
    $p.WaitForExit(5000) | Out-Null
  }
  $stdoutTxt = $outTask.GetAwaiter().GetResult()
  $stderrTxt = $errTask.GetAwaiter().GetResult()
  Set-Content -Path $jsonl -Value $stdoutTxt
  if ($stderrTxt) { Set-Content -Path $errLog -Value $stderrTxt }
  Push-Location $work; $ok = $false; if (-not $timedOut -and (Test-Path $last)) { try { $ok = [bool](Invoke-Expression $t.check) } catch {} } elseif (-not $timedOut -and ($t.id -in @('T3','T4','T5'))) { try { $ok = [bool](Invoke-Expression $t.check) } catch {} }; Pop-Location
  Write-Host "$($t.id),$i,$ok"
  $rows += "$($t.id),$i,$ok"
}}
$rows | Set-Content "$out\results.csv"; $rows
