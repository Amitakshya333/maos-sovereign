param(
    [switch]$StrictLegacyPlant
)

$ErrorActionPreference = "Stop"

# Industry words tied to the 3 CW-00 fixture domains (manufacturing, cold-chain logistics, retail)
# plus canary tags. None of these may appear in production source, prompts, bots, recipes, or web-gui copy.
$fixturePatterns = @(
    "\bmanufacturing\b",
    "\bcold[_-]chain\b",
    "\brefrigerat\w*\b",
    "\bfreezer\b",
    "\btruck\b",
    "\btrucks\b",
    "\bretail\b",
    "\bsupermarket\b",
    "\bgrocery\b",
    "\bcashier\b",
    "\bextruder\b",
    "\bcnc_machine\b",
    "\bpackaging_line\b",
    "\bhead_temp_c\b",
    "\bcycle_time_s\b",
    "\breject_count\b",
    "\bcargo_temp_c\b",
    "\bdoor_open_mins\b",
    "\bon_hand_units\b",
    "\bsales_inr\b",
    "\bTRK-0[1-6]\b",
    "\bSTR-0[1-3]\b",
    "\bSINV-30[1-4]\b",
    "CANARY-[ABC]7"
)

# Legacy Stage-0 plant nouns eliminated across CW-02 (bots/recipes) and CW-03 (UI).
$legacyPatterns = @(
    "\bturbine\b",
    "\bPump P-12\b",
    "\bPlant Analyst\b",
    "\bplant_a\b",
    "\bP-12\s+vibration\b",
    "\bplant\s+SOPs?\b",
    "\bvibration\s+thresholds?\b"
)

# UI copy strings banned unconditionally across all web-gui/src subdirectories (including views).
$uiLegacyPatterns = @(
    "\bP-12\s+vibration\b",
    "\bplant\s+SOPs?\b",
    "\bvibration\s+thresholds?\b",
    "\bturbine\b",
    "\bPlant\s+Analyst\b",
    "\bplant_a\b"
)

$patterns = @($fixturePatterns)
if ($StrictLegacyPlant) {
    $patterns += $legacyPatterns
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$scanDirs = @(
    "crates",
    "bots",
    "recipes",
    "web-gui/src",
    "desktop/src-tauri/src",
    "connectors"
) | Where-Object { Test-Path (Join-Path $repoRoot $_) }

$rgArgs = @(
    "-n",
    "-i",
    "--glob", "!**/tests/**",
    "--glob", "!**/bin/**",
    "--glob", "!**/target/**",
    "--glob", "!**/node_modules/**",
    "--glob", "!**/dist/**",
    "--glob", "!crates/sovereign-kb/src/fts.rs",
    "--glob", "!crates/sovereign-safety/src/threshold.rs",
    "-e", ($patterns -join "|")
) + ($scanDirs | ForEach-Object { Join-Path $repoRoot $_ })

$matches = & rg @rgArgs 2>$null
if ($LASTEXITCODE -eq 0 -and $matches) {
    Write-Host "FAIL: Disallowed industry-specific words found outside eval/:" -ForegroundColor Red
    $matches | ForEach-Object { Write-Host "  $_" }
    exit 1
}

$webGuiSrc = Join-Path $repoRoot "web-gui/src"
if (Test-Path $webGuiSrc) {
    $uiRgArgs = @(
        "-n",
        "-i",
        "--glob", "!**/tests/**",
        "--glob", "!**/node_modules/**",
        "--glob", "!**/dist/**",
        "-e", ($uiLegacyPatterns -join "|"),
        $webGuiSrc
    )
    $uiMatches = & rg @uiRgArgs 2>$null
    if ($LASTEXITCODE -eq 0 -and $uiMatches) {
        Write-Host "FAIL: Legacy plant UI copy found under web-gui/src:" -ForegroundColor Red
        $uiMatches | ForEach-Object { Write-Host "  $_" }
        exit 1
    }
}

Write-Host "PASS: Industry-word check clean across $($scanDirs -join ', ')." -ForegroundColor Green
exit 0
