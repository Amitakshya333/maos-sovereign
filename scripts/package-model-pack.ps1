<#
.SYNOPSIS
    Assemble a portable offline MAOS Sovereign model pack directory.

.DESCRIPTION
    Stages GGUF weights, mmproj, PP-OCRv5 ONNX files, MiniLM embeddings,
    PDFium binary, and optionally llama-server runtime DLLs into a separate
    pack directory alongside `pack-manifest.json`, `SHA256SUMS.txt`, and
    `sovereign.pack.toml` (with relative pack paths).

.PARAMETER OutDir
    Destination model pack directory (defaults to `<repo>\dist\model-pack`, gitignored).

.PARAMETER Mode
    Staging mode: `Copy` (default) or `HardLink` (falls back to `Copy` if cross-volume).

.PARAMETER IncludeLlamaRuntime
    Also stage `llama-server.exe` and companion CUDA/GGML DLLs into `llama/`.

.PARAMETER MailpitBin
    Optional path to the Mailpit demo mail server binary. When given, it is
    staged to `mail/mailpit.exe` in the pack and its SHA-256 is added to the
    pack manifest the same way `llama-server` is listed. Without this
    parameter no `mail/` asset is staged.

.PARAMETER EnableRingDemo
    Write the demo Ring config (`[ring] enabled = true`, `[ring.mail]`
    loopback/Mailpit settings, `[ring.mail.demo_server]` bin + sha256 when
    `-MailpitBin` was staged) into `sovereign.pack.toml` automatically.
    Defaults to $true; pass `-EnableRingDemo:$false` for a pack identical to
    before (prints the two demo_server lines to paste instead).

.PARAMETER VerifyWith
    Optional path to `sovereign.exe` to verify both `--pack-dir` and `--config sovereign.pack.toml`.

.PARAMETER SourceConfig
    Source TOML registry to read asset paths and expected hashes from (defaults to local `sovereign.toml`, then `sovereign.example.toml`).
#>
[CmdletBinding()]
param(
    [string]$OutDir = '',
    [ValidateSet('Copy', 'HardLink')][string]$Mode = 'Copy',
    [switch]$IncludeLlamaRuntime,
    [string]$MailpitBin = '',
    [bool]$EnableRingDemo = $true,
    [string]$VerifyWith = '',
    [string]$SourceConfig = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $repoRoot 'dist\model-pack'
} elseif (-not [System.IO.Path]::IsPathRooted($OutDir)) {
    $OutDir = [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $OutDir))
} else {
    $OutDir = [System.IO.Path]::GetFullPath($OutDir)
}

if ([string]::IsNullOrWhiteSpace($SourceConfig)) {
    $localConfig = Join-Path $repoRoot 'sovereign.toml'
    $SourceConfig = if (Test-Path -LiteralPath $localConfig -PathType Leaf) {
        $localConfig
    } else {
        Join-Path $repoRoot 'sovereign.example.toml'
    }
} elseif (-not [System.IO.Path]::IsPathRooted($SourceConfig)) {
    $SourceConfig = [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $SourceConfig))
}

if (-not (Test-Path -LiteralPath $SourceConfig -PathType Leaf)) {
    throw "SourceConfig not found: $SourceConfig"
}

function Parse-TomlSections {
    param([Parameter(Mandatory)][string]$Path)
    $sections = @{}
    $current = ''
    $sections[$current] = @{}
    $lines = [System.IO.File]::ReadAllLines($Path, [System.Text.Encoding]::UTF8)
    foreach ($rawLine in $lines) {
        $line = $rawLine.Trim()
        if ($line -eq '' -or $line.StartsWith('#')) {
            continue
        }
        if ($line -match '^\[([^\[\]]+)\](?:\s*#.*)?$') {
            $current = $Matches[1].Trim()
            if (-not $sections.ContainsKey($current)) {
                $sections[$current] = @{}
            }
            continue
        }
        if ($line -match '^([A-Za-z0-9_]+)\s*=\s*(.+)$') {
            $key = $Matches[1].Trim()
            $valRaw = $Matches[2].Trim()
            if ($valRaw.StartsWith('"')) {
                # Extract double-quoted TOML string allowing escaped quotes/backslashes.
                if ($valRaw -match '^"((?:[^"\\]|\\.)*)"(?:\s*#.*)?$') {
                    $unescaped = $Matches[1] -replace '\\\\', '\' -replace '\\"', '"'
                    $sections[$current][$key] = $unescaped
                }
            } elseif ($valRaw.StartsWith("'")) {
                if ($valRaw -match "^'([^']*)'(?:\s*#.*)?$") {
                    $sections[$current][$key] = $Matches[1]
                }
            } else {
                $stripped = ($valRaw -replace '\s*#.*$', '').Trim()
                $sections[$current][$key] = $stripped
            }
        }
    }
    return $sections
}

function Get-SectionValue {
    param(
        [Parameter(Mandatory)][hashtable]$Sections,
        [Parameter(Mandatory)][string]$Section,
        [Parameter(Mandatory)][string]$Key,
        [string]$Default = ''
    )
    if ($Sections.ContainsKey($Section) -and $Sections[$Section].ContainsKey($Key)) {
        return [string]$Sections[$Section][$Key]
    }
    return $Default
}

function Resolve-SourceAssetPath {
    param(
        [Parameter(Mandatory)][string]$BaseDir,
        [Parameter(Mandatory)][string]$RawPath
    )
    if ([string]::IsNullOrWhiteSpace($RawPath)) {
        return ''
    }
    if ([System.IO.Path]::IsPathRooted($RawPath)) {
        return [System.IO.Path]::GetFullPath($RawPath)
    }
    return [System.IO.Path]::GetFullPath((Join-Path $BaseDir $RawPath))
}

function Stage-File {
    param(
        [Parameter(Mandatory)][string]$SourcePath,
        [Parameter(Mandatory)][string]$DestPath,
        [Parameter(Mandatory)][string]$StageMode
    )
    if (-not (Test-Path -LiteralPath $SourcePath -PathType Leaf)) {
        throw "Required source asset not found: $SourcePath"
    }
    $destDir = Split-Path -Parent $DestPath
    if (-not (Test-Path -LiteralPath $destDir)) {
        [void](New-Item -ItemType Directory -Path $destDir -Force)
    }
    if (Test-Path -LiteralPath $DestPath) {
        Remove-Item -LiteralPath $DestPath -Force
    }
    if ($StageMode -eq 'HardLink') {
        try {
            [void](New-Item -ItemType HardLink -Path $DestPath -Value $SourcePath -Force)
            return 'HardLink'
        } catch {
            Write-Warning "HardLink failed for '$SourcePath' -> '$DestPath' ($($_.Exception.Message)); falling back to Copy."
            Copy-Item -LiteralPath $SourcePath -Destination $DestPath -Force
            return 'CopyFallback'
        }
    } else {
        Copy-Item -LiteralPath $SourcePath -Destination $DestPath -Force
        return 'Copy'
    }
}

function Verify-StagedAsset {
    param(
        [Parameter(Mandatory)][string]$DestPath,
        [string]$ExpectedSize = '',
        [string]$ExpectedSha = ''
    )
    $item = Get-Item -LiteralPath $DestPath
    $actualSize = [int64]$item.Length
    if (-not [string]::IsNullOrWhiteSpace($ExpectedSize)) {
        $expSizeNum = [int64]$ExpectedSize
        if ($actualSize -ne $expSizeNum) {
            throw "Size mismatch for '$DestPath': expected $expSizeNum bytes, got $actualSize bytes."
        }
    }
    $actualSha = (Get-FileHash -LiteralPath $DestPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if (-not [string]::IsNullOrWhiteSpace($ExpectedSha)) {
        $expShaLower = $ExpectedSha.Trim().ToLowerInvariant()
        if ($actualSha -ne $expShaLower) {
            throw "SHA-256 mismatch for '$DestPath': expected $expShaLower, got $actualSha."
        }
    }
    return [pscustomobject]@{
        SizeBytes = $actualSize
        Sha256    = $actualSha
    }
}

$cfgBaseDir = Split-Path -Parent $SourceConfig
$cfg = Parse-TomlSections -Path $SourceConfig

$pdfDir = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'pdf' 'pdfium_lib_dir')
$pdfSrc = Join-Path $pdfDir 'pdfium.dll'
$pdfExpSha = Get-SectionValue $cfg 'pdf' 'pdfium_sha256'

$ocrDetSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'ocr' 'det_model_path')
$ocrDetSha = Get-SectionValue $cfg 'ocr' 'det_model_sha256'
$ocrRecSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'ocr' 'rec_model_path')
$ocrRecSha = Get-SectionValue $cfg 'ocr' 'rec_model_sha256'
$ocrDictSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'ocr' 'dict_path')
$ocrDictSha = Get-SectionValue $cfg 'ocr' 'dict_sha256'
$ocrDetLimit = Get-SectionValue $cfg 'ocr' 'det_limit_side_len' '2200'
$ocrUnclip = Get-SectionValue $cfg 'ocr' 'det_unclip_ratio' '1.8'

$embModelSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'embeddings' 'model_onnx_path')
$embModelSize = Get-SectionValue $cfg 'embeddings' 'model_size_bytes'
$embModelSha = Get-SectionValue $cfg 'embeddings' 'model_sha256'
$embTokSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'embeddings' 'tokenizer_json_path')
$embTokSize = Get-SectionValue $cfg 'embeddings' 'tokenizer_size_bytes'
$embTokSha = Get-SectionValue $cfg 'embeddings' 'tokenizer_sha256'
$embFtsWeight = Get-SectionValue $cfg 'embeddings' 'fts_weight' '1.5'

$codeId = Get-SectionValue $cfg 'models.code' 'id' 'qwen2.5-coder-7b'
$codeSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'models.code' 'model_path')
$codeSize = Get-SectionValue $cfg 'models.code' 'size_bytes'
$codeSha = Get-SectionValue $cfg 'models.code' 'sha256'

$reasonId = Get-SectionValue $cfg 'models.reasoning' 'id' 'qwen2.5-7b-instruct'
$reasonSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'models.reasoning' 'model_path')
$reasonSize = Get-SectionValue $cfg 'models.reasoning' 'size_bytes'
$reasonSha = Get-SectionValue $cfg 'models.reasoning' 'sha256'

$visionId = Get-SectionValue $cfg 'models.vision' 'id' 'qwen2.5-vl-7b'
$visionSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'models.vision' 'model_path')
$visionSize = Get-SectionValue $cfg 'models.vision' 'size_bytes'
$visionSha = Get-SectionValue $cfg 'models.vision' 'sha256'

$mmprojSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'models.vision' 'mmproj_path')
$mmprojSize = Get-SectionValue $cfg 'models.vision' 'mmproj_size_bytes'
$mmprojSha = Get-SectionValue $cfg 'models.vision' 'mmproj_sha256'

$runtimeCtx = Get-SectionValue $cfg 'runtime' 'context_size' '8192'
$runtimeSlots = Get-SectionValue $cfg 'runtime' 'parallel_slots' '1'
$runtimeNgl = Get-SectionValue $cfg 'runtime' 'gpu_layers' '99'
$runtimeVlmMin = Get-SectionValue $cfg 'runtime' 'vlm_image_min_tokens' '1024'
$llamaBinSrc = Resolve-SourceAssetPath -BaseDir $cfgBaseDir -RawPath (Get-SectionValue $cfg 'runtime' 'llama_server_bin')
$llamaBinSha = Get-SectionValue $cfg 'runtime' 'llama_server_sha256'

$assetSpecs = [System.Collections.Generic.List[object]]::new()
$addSpec = {
    param([string]$Id, [string]$Category, [string]$Src, [string]$Rel, [string]$ExpSize, [string]$ExpSha)
    $assetSpecs.Add([pscustomobject]@{
        Id       = $Id
        Category = $Category
        Source   = $Src
        RelPath  = ($Rel -replace '\\', '/')
        ExpSize  = $ExpSize
        ExpSha   = $ExpSha
    })
}

& $addSpec 'models.code' 'gguf' $codeSrc ('gguf/' + (Split-Path -Leaf $codeSrc)) $codeSize $codeSha
& $addSpec 'models.reasoning' 'gguf' $reasonSrc ('gguf/' + (Split-Path -Leaf $reasonSrc)) $reasonSize $reasonSha
& $addSpec 'models.vision' 'gguf' $visionSrc ('gguf/' + (Split-Path -Leaf $visionSrc)) $visionSize $visionSha
& $addSpec 'models.vision.mmproj' 'mmproj' $mmprojSrc ('gguf/' + (Split-Path -Leaf $mmprojSrc)) $mmprojSize $mmprojSha
& $addSpec 'ocr.det' 'ocr' $ocrDetSrc ('ocr/' + (Split-Path -Leaf $ocrDetSrc)) '' $ocrDetSha
& $addSpec 'ocr.rec' 'ocr' $ocrRecSrc ('ocr/' + (Split-Path -Leaf $ocrRecSrc)) '' $ocrRecSha
& $addSpec 'ocr.dict' 'ocr' $ocrDictSrc ('ocr/' + (Split-Path -Leaf $ocrDictSrc)) '' $ocrDictSha
& $addSpec 'embeddings.model' 'embeddings' $embModelSrc 'embeddings/all-MiniLM-L6-v2/model.onnx' $embModelSize $embModelSha
& $addSpec 'embeddings.tokenizer' 'embeddings' $embTokSrc 'embeddings/all-MiniLM-L6-v2/tokenizer.json' $embTokSize $embTokSha
& $addSpec 'pdf.pdfium' 'pdfium' $pdfSrc 'pdfium/bin/pdfium.dll' '' $pdfExpSha

if ($IncludeLlamaRuntime) {
    if ([string]::IsNullOrWhiteSpace($llamaBinSrc) -or -not (Test-Path -LiteralPath $llamaBinSrc -PathType Leaf)) {
        throw "IncludeLlamaRuntime requested, but [runtime].llama_server_bin was not found at '$llamaBinSrc'."
    }
    $llamaDir = Split-Path -Parent $llamaBinSrc
    $llamaLeaf = Split-Path -Leaf $llamaBinSrc
    & $addSpec 'runtime.llama_server' 'runtime' $llamaBinSrc ("llama/$llamaLeaf") '' $llamaBinSha

    $companions = @(Get-ChildItem -LiteralPath $llamaDir -File | Where-Object {
        $_.Name -ne $llamaLeaf -and ($_.Extension -ieq '.dll' -or $_.Name -like 'LICENSE*')
    } | Sort-Object Name)
    foreach ($comp in $companions) {
        & $addSpec ("runtime.companion." + $comp.Name) 'runtime' $comp.FullName ("llama/" + $comp.Name) '' ''
    }
}

if (-not [string]::IsNullOrWhiteSpace($MailpitBin)) {
    $mailpitSrc = $MailpitBin
    if (-not [System.IO.Path]::IsPathRooted($mailpitSrc)) {
        $mailpitSrc = [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $mailpitSrc))
    }
    if (-not (Test-Path -LiteralPath $mailpitSrc -PathType Leaf)) {
        throw "MailpitBin not found: $mailpitSrc"
    }
    & $addSpec 'ring.mailpit' 'mail' $mailpitSrc 'mail/mailpit.exe' '' ''
}

Write-Host "Packaging MAOS Sovereign model pack -> $OutDir (Mode=$Mode, IncludeLlamaRuntime=$IncludeLlamaRuntime)"
[void](New-Item -ItemType Directory -Path $OutDir -Force)

$manifestAssets = [System.Collections.Generic.List[object]]::new()
$shaSumsLines = [System.Collections.Generic.List[string]]::new()
$verifiedMap = @{}

foreach ($spec in $assetSpecs) {
    $destPath = Join-Path $OutDir ($spec.RelPath -replace '/', '\')
    $usedMode = Stage-File -SourcePath $spec.Source -DestPath $destPath -StageMode $Mode
    $verified = Verify-StagedAsset -DestPath $destPath -ExpectedSize $spec.ExpSize -ExpectedSha $spec.ExpSha
    $verifiedMap[$spec.Id] = [pscustomobject]@{
        RelPath   = ('./' + $spec.RelPath)
        SizeBytes = $verified.SizeBytes
        Sha256    = $verified.Sha256
    }
    $manifestAssets.Add([ordered]@{
        id            = $spec.Id
        category      = $spec.Category
        required      = $true
        relative_path = $spec.RelPath
        size_bytes    = $verified.SizeBytes
        sha256        = $verified.Sha256
    })
    $shaSumsLines.Add(("{0}  {1}" -f $verified.Sha256, $spec.RelPath))
    Write-Host ("  [{0,-12}] {1} ({2} bytes) -> {3}" -f $usedMode, $spec.Id, $verified.SizeBytes, $spec.RelPath)
}

$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

$manifestObj = [ordered]@{
    schema_version         = 1
    pack_name              = 'maos-sovereign-model-pack'
    created_at             = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    includes_llama_runtime = [bool]$IncludeLlamaRuntime
    assets                 = $manifestAssets
}
$manifestJson = ($manifestObj | ConvertTo-Json -Depth 6) -replace "`r`n", "`n"
$manifestPath = Join-Path $OutDir 'pack-manifest.json'
[System.IO.File]::WriteAllText($manifestPath, $manifestJson + "`n", $utf8NoBom)

$shaSumsPath = Join-Path $OutDir 'SHA256SUMS.txt'
[System.IO.File]::WriteAllText($shaSumsPath, ($shaSumsLines -join "`n") + "`n", $utf8NoBom)

$runtimeSectionLines = if ($IncludeLlamaRuntime) {
    $rt = $verifiedMap['runtime.llama_server']
    @(
        ('llama_server_bin = "{0}"' -f $rt.RelPath)
        ('llama_server_sha256 = "{0}"' -f $rt.Sha256)
    )
} else {
    @(
        '# llama_server_bin omitted (package-model-pack.ps1 ran without -IncludeLlamaRuntime)'
    )
}

$packTomlLines = @(
    '# Portable MAOS Sovereign model pack config (relative paths inside pack directory).'
    '# web_gui_dist, bots_dir, and templates_dir are omitted so installed sovereign.exe resolves them from <exe_dir>.'
    '# IMPORTANT: Keep [server].workspace_root outside %LOCALAPPDATA%\MAOS-Sovereign (data_dir), outside <install_dir>, and outside <pack_dir>.'
    ''
    '[server]'
    'bind_host = "127.0.0.1"'
    'port = 7341'
    'workspace_root = "../MAOS-Workspace"'
    ''
    '[runtime]'
) + $runtimeSectionLines + @(
    "context_size = $runtimeCtx"
    "parallel_slots = $runtimeSlots"
    "gpu_layers = $runtimeNgl"
    "vlm_image_min_tokens = $runtimeVlmMin"
    ''
    '[pdf]'
    'pdfium_lib_dir = "./pdfium/bin"'
    ('pdfium_sha256 = "{0}"' -f $verifiedMap['pdf.pdfium'].Sha256)
    ''
    '[ocr]'
    ('det_model_path = "{0}"' -f $verifiedMap['ocr.det'].RelPath)
    ('det_model_sha256 = "{0}"' -f $verifiedMap['ocr.det'].Sha256)
    ('rec_model_path = "{0}"' -f $verifiedMap['ocr.rec'].RelPath)
    ('rec_model_sha256 = "{0}"' -f $verifiedMap['ocr.rec'].Sha256)
    ('dict_path = "{0}"' -f $verifiedMap['ocr.dict'].RelPath)
    ('dict_sha256 = "{0}"' -f $verifiedMap['ocr.dict'].Sha256)
    "det_limit_side_len = $ocrDetLimit"
    "det_unclip_ratio = $ocrUnclip"
    ''
    '[embeddings]'
    ('model_onnx_path = "{0}"' -f $verifiedMap['embeddings.model'].RelPath)
    ('model_size_bytes = {0}' -f $verifiedMap['embeddings.model'].SizeBytes)
    ('model_sha256 = "{0}"' -f $verifiedMap['embeddings.model'].Sha256)
    ('tokenizer_json_path = "{0}"' -f $verifiedMap['embeddings.tokenizer'].RelPath)
    ('tokenizer_size_bytes = {0}' -f $verifiedMap['embeddings.tokenizer'].SizeBytes)
    ('tokenizer_sha256 = "{0}"' -f $verifiedMap['embeddings.tokenizer'].Sha256)
    "fts_weight = $embFtsWeight"
    ''
    '[models.code]'
    ('id = "{0}"' -f $codeId)
    'role = "code"'
    ('model_path = "{0}"' -f $verifiedMap['models.code'].RelPath)
    ('size_bytes = {0}' -f $verifiedMap['models.code'].SizeBytes)
    ('sha256 = "{0}"' -f $verifiedMap['models.code'].Sha256)
    ''
    '[models.reasoning]'
    ('id = "{0}"' -f $reasonId)
    'role = "reasoning"'
    ('model_path = "{0}"' -f $verifiedMap['models.reasoning'].RelPath)
    ('size_bytes = {0}' -f $verifiedMap['models.reasoning'].SizeBytes)
    ('sha256 = "{0}"' -f $verifiedMap['models.reasoning'].Sha256)
    ''
    '[models.vision]'
    ('id = "{0}"' -f $visionId)
    'role = "vision"'
    ('model_path = "{0}"' -f $verifiedMap['models.vision'].RelPath)
    ('size_bytes = {0}' -f $verifiedMap['models.vision'].SizeBytes)
    ('sha256 = "{0}"' -f $verifiedMap['models.vision'].Sha256)
    ('mmproj_path = "{0}"' -f $verifiedMap['models.vision.mmproj'].RelPath)
    ('mmproj_size_bytes = {0}' -f $verifiedMap['models.vision.mmproj'].SizeBytes)
    ('mmproj_sha256 = "{0}"' -f $verifiedMap['models.vision.mmproj'].Sha256)
)
$wroteDemoServer = $false
if ($EnableRingDemo) {
    $packTomlLines += @(
        ''
        '[ring]'
        'enabled = true'
        ''
        '[ring.mail]'
        'enabled = true'
        'smtp_host = "127.0.0.1"'
        'smtp_port = 1025'
        'smtp_tls = "none"'
        'from_address = "ring@plant.local"'
        'reader = "mailpit"'
        'mailpit_api = "http://127.0.0.1:8025"'
        ''
        '[ring.mail.demo_server]'
    )
    if ($verifiedMap.ContainsKey('ring.mailpit')) {
        $mp = $verifiedMap['ring.mailpit']
        $packTomlLines += @(
            ('bin = "{0}"' -f $mp.RelPath)
            ('sha256 = "{0}"' -f $mp.Sha256)
        )
        $wroteDemoServer = $true
    } else {
        $packTomlLines += '# bin/sha256 omitted (pack staged without -MailpitBin)'
    }
}
$packTomlPath = Join-Path $OutDir 'sovereign.pack.toml'
[System.IO.File]::WriteAllText($packTomlPath, ($packTomlLines -join "`n") + "`n", $utf8NoBom)

if (-not [string]::IsNullOrWhiteSpace($VerifyWith)) {
    if (-not (Test-Path -LiteralPath $VerifyWith -PathType Leaf)) {
        throw "VerifyWith executable not found: $VerifyWith"
    }
    $tmpVerifyData = Join-Path ([System.IO.Path]::GetTempPath()) ("maos-verify-pack-" + [guid]::NewGuid().ToString('N'))
    try {
        Write-Host "Running verify-pack --pack-dir with $VerifyWith ..."
        & $VerifyWith --data-dir $tmpVerifyData verify-pack --pack-dir $OutDir
        if ($LASTEXITCODE -ne 0) {
            throw "sovereign verify-pack --pack-dir failed with exit code $LASTEXITCODE"
        }

        Write-Host "Running verify-pack --config sovereign.pack.toml (cache reuse check) ..."
        & $VerifyWith --data-dir $tmpVerifyData verify-pack --config $packTomlPath
        if ($LASTEXITCODE -ne 0) {
            throw "sovereign verify-pack --config failed with exit code $LASTEXITCODE"
        }
    } finally {
        if (Test-Path -LiteralPath $tmpVerifyData) {
            Remove-Item -LiteralPath $tmpVerifyData -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

if ($verifiedMap.ContainsKey('ring.mailpit') -and -not $wroteDemoServer) {
    $mp = $verifiedMap['ring.mailpit']
    Write-Host '[ring.mail.demo_server] config lines to paste into sovereign.toml:'
    Write-Host ('bin = "{0}"' -f $mp.RelPath)
    Write-Host ('sha256 = "{0}"' -f $mp.Sha256)
}

Write-Host "Model pack ready: $OutDir ($($assetSpecs.Count) asset(s) staged)"
