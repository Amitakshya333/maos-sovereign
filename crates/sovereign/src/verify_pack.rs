use serde::{Deserialize, Serialize};
use sovereign::config::SovereignConfig;
use sovereign_ingest::PdfiumExtractor;
use sovereign_llm::{CachedHashRecord, LlmRuntimeConfig, ShaCacheStore};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone)]
pub struct VerifyPackArgs {
    pub pack_dir: Option<PathBuf>,
    pub manifest: Option<PathBuf>,
    pub json: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AssetCheckResult {
    pub id: String,
    pub category: String,
    pub path: String,
    pub status: &'static str,
    pub expected_size_bytes: Option<u64>,
    pub actual_size_bytes: Option<u64>,
    pub expected_sha256: Option<String>,
    pub actual_sha256: Option<String>,
    pub cached: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyPackReport {
    pub ok: bool,
    pub mode: String,
    pub source: String,
    pub data_dir: String,
    pub cache_path: String,
    pub total_assets: usize,
    pub passed_assets: usize,
    pub failed_assets: usize,
    pub skipped_assets: usize,
    pub cache_hits: usize,
    pub error: Option<String>,
    pub assets: Vec<AssetCheckResult>,
}

#[derive(Debug, Deserialize)]
struct PackManifest {
    #[serde(default = "default_schema_version")]
    schema_version: u32,
    #[serde(default)]
    assets: Vec<PackManifestAsset>,
}

fn default_schema_version() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
struct PackManifestAsset {
    id: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(alias = "path")]
    relative_path: String,
    #[serde(default)]
    size_bytes: Option<u64>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default = "default_required_true")]
    required: bool,
}

fn default_required_true() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct RawTomlCheck {
    #[serde(default)]
    runtime: RawRuntimeCheck,
    #[serde(default)]
    pdf: RawPdfCheck,
    #[serde(default)]
    ocr: RawOcrCheck,
    #[serde(default)]
    embeddings: RawEmbeddingsCheck,
    #[serde(default)]
    models: RawModelsCheck,
    #[serde(default)]
    ring: RawRingCheck,
}

#[derive(Debug, Default, Deserialize)]
struct RawRingCheck {
    #[serde(default)]
    mail: RawRingMailCheck,
}

#[derive(Debug, Default, Deserialize)]
struct RawRingMailCheck {
    demo_server: Option<toml::Value>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRuntimeCheck {
    llama_server_bin: Option<String>,
    llama_server_sha256: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawPdfCheck {
    pdfium_lib_dir: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawOcrCheck {
    det_model_path: Option<String>,
    rec_model_path: Option<String>,
    dict_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawEmbeddingsCheck {
    model_onnx_path: Option<String>,
    tokenizer_json_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawModelsCheck {
    code: Option<toml::Value>,
    reasoning: Option<toml::Value>,
    vision: Option<toml::Value>,
}

struct PlannedAsset {
    id: String,
    category: String,
    path: PathBuf,
    expected_size: Option<u64>,
    expected_sha256: Option<String>,
    required: bool,
}

pub fn run_verify_pack(
    cfg: Option<&SovereignConfig>,
    data_dir: &Path,
    explicit_config: bool,
    args: &VerifyPackArgs,
) -> ExitCode {
    let report = match execute_verify(cfg, data_dir, explicit_config, args) {
        Ok(rep) => rep,
        Err(err) => {
            if args.json {
                let err_report = VerifyPackReport {
                    ok: false,
                    mode: "error".to_owned(),
                    source: String::new(),
                    data_dir: data_dir.display().to_string(),
                    cache_path: data_dir.join("sha256_cache.json").display().to_string(),
                    total_assets: 0,
                    passed_assets: 0,
                    failed_assets: 0,
                    skipped_assets: 0,
                    cache_hits: 0,
                    error: Some(err),
                    assets: Vec::new(),
                };
                if let Ok(text) = serde_json::to_string_pretty(&err_report) {
                    println!("{text}");
                }
            } else {
                eprintln!("verify-pack error: {err}");
            }
            return ExitCode::FAILURE;
        }
    };

    if args.json {
        match serde_json::to_string_pretty(&report) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!("verify-pack JSON serialization error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print_human_report(&report);
    }

    if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn execute_verify(
    cfg: Option<&SovereignConfig>,
    data_dir: &Path,
    explicit_config: bool,
    args: &VerifyPackArgs,
) -> Result<VerifyPackReport, String> {
    let cwd = std::env::current_dir()
        .map_err(|e| format!("failed to determine current directory: {e}"))?;
    let has_pack_target = args.pack_dir.is_some() || args.manifest.is_some();

    let mut results = Vec::<AssetCheckResult>::new();
    let mut modes = Vec::<&str>::new();
    let mut sources = Vec::<String>::new();
    let mut top_error: Option<String> = None;

    if has_pack_target {
        let (pack_mode, pack_source, planned) = plan_pack_assets(&cwd, args)?;
        modes.push(pack_mode);
        sources.push(pack_source);
        verify_planned_assets(data_dir, &planned, &mut results);
    }

    if !has_pack_target || explicit_config {
        let cfg = cfg.ok_or_else(|| {
            "no --pack-dir, --manifest, or sovereign.toml found to verify (pass --pack-dir <DIR>, --manifest <FILE>, or --config <FILE>)"
                .to_owned()
        })?;
        let Some(ref config_path) = cfg.config_path else {
            return Err(
                "no --pack-dir, --manifest, or sovereign.toml found to verify (pass --pack-dir <DIR>, --manifest <FILE>, or --config <FILE>)"
                    .to_owned(),
            );
        };
        modes.push("config");
        sources.push(config_path.display().to_string());
        verify_config_assets(cfg, config_path, &mut results)?;
    }

    let passed_assets = results.iter().filter(|r| r.status == "ok").count();
    let failed_assets = results.iter().filter(|r| r.status == "failed").count();
    let skipped_assets = results.iter().filter(|r| r.status == "skipped").count();
    let cache_hits = results.iter().filter(|r| r.cached).count();
    let total_assets = results.len();

    if passed_assets + failed_assets == 0 && top_error.is_none() {
        top_error = Some("no verifiable assets configured or listed".to_owned());
    }

    let ok = failed_assets == 0 && passed_assets > 0 && top_error.is_none();
    let mode = match modes.as_slice() {
        [single] => (*single).to_owned(),
        _ => "pack_and_config".to_owned(),
    };

    Ok(VerifyPackReport {
        ok,
        mode,
        source: sources.join(" + "),
        data_dir: data_dir.display().to_string(),
        cache_path: data_dir.join("sha256_cache.json").display().to_string(),
        total_assets,
        passed_assets,
        failed_assets,
        skipped_assets,
        cache_hits,
        error: top_error,
        assets: results,
    })
}

fn plan_pack_assets(
    cwd: &Path,
    args: &VerifyPackArgs,
) -> Result<(&'static str, String, Vec<PlannedAsset>), String> {
    let abs_pack_dir = args.pack_dir.as_deref().map(|p| make_abs(cwd, p));
    if let Some(ref pd) = abs_pack_dir {
        if !pd.is_dir() {
            return Err(format!(
                "pack directory '{}' does not exist or is not a directory",
                pd.display()
            ));
        }
    }

    let (manifest_path, pack_root) = if let Some(ref raw_manifest) = args.manifest {
        let abs_manifest = make_abs(cwd, raw_manifest);
        if !abs_manifest.is_file() {
            return Err(format!(
                "manifest file '{}' does not exist or is not a file",
                abs_manifest.display()
            ));
        }
        let root = match abs_pack_dir {
            Some(pd) => pd,
            None => abs_manifest
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| cwd.to_path_buf()),
        };
        (abs_manifest, root)
    } else if let Some(pd) = abs_pack_dir {
        let json_manifest = pd.join("pack-manifest.json");
        let sums_manifest = pd.join("SHA256SUMS.txt");
        if json_manifest.is_file() {
            (json_manifest, pd)
        } else if sums_manifest.is_file() {
            (sums_manifest, pd)
        } else {
            return Err(format!(
                "neither pack-manifest.json nor SHA256SUMS.txt found in '{}'",
                pd.display()
            ));
        }
    } else {
        return Err("missing --pack-dir or --manifest".to_owned());
    };

    let raw = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed reading '{}': {e}", manifest_path.display()))?;
    let looks_json = manifest_path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        || raw.trim_start().starts_with('{');

    if looks_json {
        let parsed: PackManifest = serde_json::from_str(&raw).map_err(|e| {
            format!(
                "invalid pack-manifest JSON '{}': {e}",
                manifest_path.display()
            )
        })?;
        if parsed.schema_version != 1 {
            return Err(format!(
                "unsupported pack-manifest schema_version {} in '{}' (expected 1)",
                parsed.schema_version,
                manifest_path.display()
            ));
        }
        if parsed.assets.is_empty() {
            return Err(format!(
                "pack-manifest '{}' lists 0 assets",
                manifest_path.display()
            ));
        }

        let mut planned = Vec::with_capacity(parsed.assets.len());
        for entry in parsed.assets {
            let category = entry
                .category
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| infer_category(&entry.relative_path))
                .to_owned();
            let resolved = resolve_pack_relative_path(&pack_root, &entry.relative_path)?;
            let sha = entry
                .sha256
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase);
            planned.push(PlannedAsset {
                id: entry.id,
                category,
                path: resolved,
                expected_size: entry.size_bytes,
                expected_sha256: sha,
                required: entry.required,
            });
        }
        Ok((
            "pack_manifest",
            manifest_path.display().to_string(),
            planned,
        ))
    } else {
        let planned = parse_sha256sums(&pack_root, &manifest_path, &raw)?;
        Ok(("sha256sums", manifest_path.display().to_string(), planned))
    }
}

fn parse_sha256sums(
    pack_root: &Path,
    manifest_path: &Path,
    raw: &str,
) -> Result<Vec<PlannedAsset>, String> {
    let mut planned = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(ws_pos) = trimmed.find(char::is_whitespace) else {
            return Err(format!(
                "invalid SHA256SUMS line {} in '{}': missing path separator",
                idx + 1,
                manifest_path.display()
            ));
        };
        let hash = &trimmed[..ws_pos];
        if !is_valid_sha256_hex(hash) {
            return Err(format!(
                "invalid SHA-256 hex '{}' on line {} of '{}'",
                hash,
                idx + 1,
                manifest_path.display()
            ));
        }
        let rest = trimmed[ws_pos..].trim_start();
        let rel_str = rest.strip_prefix('*').unwrap_or(rest).trim();
        let resolved = resolve_pack_relative_path(pack_root, rel_str)?;
        let normalized_id = rel_str.replace('\\', "/");
        let category = infer_category(&normalized_id).to_owned();
        planned.push(PlannedAsset {
            id: normalized_id,
            category,
            path: resolved,
            expected_size: None,
            expected_sha256: Some(hash.to_ascii_lowercase()),
            required: true,
        });
    }
    if planned.is_empty() {
        return Err(format!(
            "SHA256SUMS manifest '{}' contains 0 entries",
            manifest_path.display()
        ));
    }
    Ok(planned)
}

fn verify_planned_assets(
    data_dir: &Path,
    planned: &[PlannedAsset],
    out: &mut Vec<AssetCheckResult>,
) {
    let store = ShaCacheStore::in_data_dir(data_dir);
    let cache_path = data_dir.join("sha256_cache.json");

    for asset in planned {
        if !asset.required && !asset.path.exists() {
            out.push(AssetCheckResult {
                id: asset.id.clone(),
                category: asset.category.clone(),
                path: asset.path.display().to_string(),
                status: "skipped",
                expected_size_bytes: asset.expected_size,
                actual_size_bytes: None,
                expected_sha256: asset.expected_sha256.clone(),
                actual_sha256: None,
                cached: false,
                error: Some("optional asset not present".to_owned()),
            });
            continue;
        }

        let Some(ref expected_sha) = asset.expected_sha256 else {
            out.push(AssetCheckResult {
                id: asset.id.clone(),
                category: asset.category.clone(),
                path: asset.path.display().to_string(),
                status: "failed",
                expected_size_bytes: asset.expected_size,
                actual_size_bytes: file_size_if_regular(&asset.path),
                expected_sha256: None,
                actual_sha256: None,
                cached: false,
                error: Some("missing expected sha256 in manifest".to_owned()),
            });
            continue;
        };

        if !is_valid_sha256_hex(expected_sha) {
            out.push(AssetCheckResult {
                id: asset.id.clone(),
                category: asset.category.clone(),
                path: asset.path.display().to_string(),
                status: "failed",
                expected_size_bytes: asset.expected_size,
                actual_size_bytes: file_size_if_regular(&asset.path),
                expected_sha256: Some(expected_sha.clone()),
                actual_sha256: None,
                cached: false,
                error: Some(format!(
                    "invalid expected sha256 '{expected_sha}' in manifest"
                )),
            });
            continue;
        }

        out.push(verify_with_cache(
            &store,
            &cache_path,
            &asset.id,
            &asset.category,
            &asset.path,
            asset.expected_size,
            Some(expected_sha),
        ));
    }
}

fn verify_config_assets(
    cfg: &SovereignConfig,
    config_path: &Path,
    out: &mut Vec<AssetCheckResult>,
) -> Result<(), String> {
    let raw_text = std::fs::read_to_string(config_path)
        .map_err(|e| format!("failed reading config '{}': {e}", config_path.display()))?;
    let raw_check: RawTomlCheck = toml::from_str(&raw_text)
        .map_err(|e| format!("invalid TOML in config '{}': {e}", config_path.display()))?;
    let llm_cfg =
        LlmRuntimeConfig::from_toml_file(config_path, Some(&cfg.data_dir)).map_err(|e| {
            format!(
                "failed parsing LLM runtime config '{}': {e}",
                config_path.display()
            )
        })?;

    let store = ShaCacheStore::in_data_dir(&cfg.data_dir);
    let cache_path = cfg.data_dir.join("sha256_cache.json");

    // 1. [runtime].llama_server_bin
    let has_empty_runtime_bin = raw_check
        .runtime
        .llama_server_bin
        .as_deref()
        .is_some_and(|s| s.trim().is_empty());
    let has_runtime_sha = raw_check
        .runtime
        .llama_server_sha256
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if let Some(ref bin_path) = llm_cfg.llama_server_bin {
        out.push(verify_with_cache(
            &store,
            &cache_path,
            "runtime.llama_server",
            "runtime",
            bin_path,
            None,
            llm_cfg.llama_server_sha256.as_deref(),
        ));
    } else if has_empty_runtime_bin || has_runtime_sha {
        out.push(failed_config_entry(
            "runtime.llama_server",
            "runtime",
            "",
            None,
            llm_cfg.llama_server_sha256.clone(),
            "[runtime].llama_server_bin is missing or empty".to_owned(),
        ));
    } else {
        out.push(skipped_config_entry(
            "runtime.llama_server",
            "runtime",
            "not configured",
        ));
    }

    // 2. [models.{code, reasoning, vision}]
    for (role_name, entry_opt, raw_table) in [
        ("code", &llm_cfg.registry.code, &raw_check.models.code),
        (
            "reasoning",
            &llm_cfg.registry.reasoning,
            &raw_check.models.reasoning,
        ),
        ("vision", &llm_cfg.registry.vision, &raw_check.models.vision),
    ] {
        let model_id = format!("models.{role_name}");
        let mmproj_id = format!("models.{role_name}.mmproj");
        if let Some(entry) = entry_opt {
            out.push(verify_with_cache(
                &store,
                &cache_path,
                &model_id,
                "gguf",
                &entry.model_path,
                entry.size_bytes,
                entry.sha256.as_deref(),
            ));

            let has_empty_mmproj = raw_table
                .as_ref()
                .and_then(|v| v.get("mmproj_path"))
                .and_then(toml::Value::as_str)
                .is_some_and(|s| s.trim().is_empty());
            if let Some(ref mmproj) = entry.mmproj_path {
                out.push(verify_with_cache(
                    &store,
                    &cache_path,
                    &mmproj_id,
                    "mmproj",
                    mmproj,
                    entry.mmproj_size_bytes,
                    entry.mmproj_sha256.as_deref(),
                ));
            } else if has_empty_mmproj
                || entry.mmproj_size_bytes.is_some()
                || entry.mmproj_sha256.is_some()
            {
                out.push(failed_config_entry(
                    &mmproj_id,
                    "mmproj",
                    "",
                    entry.mmproj_size_bytes,
                    entry.mmproj_sha256.clone(),
                    format!("[models.{role_name}].mmproj_path is missing or empty"),
                ));
            } else if role_name == "vision" {
                out.push(skipped_config_entry(&mmproj_id, "mmproj", "not configured"));
            }
        } else if raw_table.is_some() {
            out.push(failed_config_entry(
                &model_id,
                "gguf",
                "",
                None,
                None,
                format!("[models.{role_name}] has empty id or model_path"),
            ));
        } else {
            out.push(skipped_config_entry(&model_id, "gguf", "not configured"));
        }
    }

    // 3. [pdf]
    let has_empty_pdf = raw_check
        .pdf
        .pdfium_lib_dir
        .as_deref()
        .is_some_and(|s| s.trim().is_empty());
    if let Some(ref pdf_dir) = cfg.pdfium_lib_dir {
        let lib_path = PdfiumExtractor::new(pdf_dir).library_path();
        out.push(verify_with_cache(
            &store,
            &cache_path,
            "pdf.pdfium",
            "pdfium",
            &lib_path,
            None,
            cfg.pdfium_sha256.as_deref(),
        ));
    } else if has_empty_pdf || cfg.pdfium_sha256.is_some() {
        out.push(failed_config_entry(
            "pdf.pdfium",
            "pdfium",
            "",
            None,
            cfg.pdfium_sha256.clone(),
            "[pdf].pdfium_lib_dir is missing or empty".to_owned(),
        ));
    } else {
        out.push(skipped_config_entry(
            "pdf.pdfium",
            "pdfium",
            "not configured",
        ));
    }

    // 4. [ocr]
    let any_ocr_configured = cfg.ocr_det_model_path.is_some()
        || cfg.ocr_rec_model_path.is_some()
        || cfg.ocr_dict_path.is_some()
        || cfg.ocr_det_model_sha256.is_some()
        || cfg.ocr_rec_model_sha256.is_some()
        || cfg.ocr_dict_sha256.is_some()
        || raw_check.ocr.det_model_path.is_some()
        || raw_check.ocr.rec_model_path.is_some()
        || raw_check.ocr.dict_path.is_some();
    for (id, path_opt, sha_opt, key_name) in [
        (
            "ocr.det",
            &cfg.ocr_det_model_path,
            &cfg.ocr_det_model_sha256,
            "det_model_path",
        ),
        (
            "ocr.rec",
            &cfg.ocr_rec_model_path,
            &cfg.ocr_rec_model_sha256,
            "rec_model_path",
        ),
        (
            "ocr.dict",
            &cfg.ocr_dict_path,
            &cfg.ocr_dict_sha256,
            "dict_path",
        ),
    ] {
        if let Some(path) = path_opt {
            out.push(verify_with_cache(
                &store,
                &cache_path,
                id,
                "ocr",
                path,
                None,
                sha_opt.as_deref(),
            ));
        } else if any_ocr_configured {
            out.push(failed_config_entry(
                id,
                "ocr",
                "",
                None,
                sha_opt.clone(),
                format!("[ocr].{key_name} is missing or empty"),
            ));
        } else {
            out.push(skipped_config_entry(id, "ocr", "not configured"));
        }
    }

    // 5. [embeddings]
    let has_empty_emb_model = raw_check
        .embeddings
        .model_onnx_path
        .as_deref()
        .is_some_and(|s| s.trim().is_empty());
    let has_empty_emb_tok = raw_check
        .embeddings
        .tokenizer_json_path
        .as_deref()
        .is_some_and(|s| s.trim().is_empty());
    let any_emb_meta = cfg.embeddings_tokenizer_path.is_some()
        || cfg.embeddings_model_sha256.is_some()
        || cfg.embeddings_model_size_bytes.is_some()
        || cfg.embeddings_tokenizer_sha256.is_some()
        || cfg.embeddings_tokenizer_size_bytes.is_some()
        || has_empty_emb_model
        || has_empty_emb_tok;

    if let Some(ref model_path) = cfg.embeddings_onnx_path {
        out.push(verify_with_cache(
            &store,
            &cache_path,
            "embeddings.model",
            "embeddings",
            model_path,
            cfg.embeddings_model_size_bytes,
            cfg.embeddings_model_sha256.as_deref(),
        ));
        if has_empty_emb_tok {
            out.push(failed_config_entry(
                "embeddings.tokenizer",
                "embeddings",
                "",
                cfg.embeddings_tokenizer_size_bytes,
                cfg.embeddings_tokenizer_sha256.clone(),
                "[embeddings].tokenizer_json_path is empty".to_owned(),
            ));
        } else if let Some(tok_path) = cfg.resolved_embeddings_tokenizer_path() {
            out.push(verify_with_cache(
                &store,
                &cache_path,
                "embeddings.tokenizer",
                "embeddings",
                &tok_path,
                cfg.embeddings_tokenizer_size_bytes,
                cfg.embeddings_tokenizer_sha256.as_deref(),
            ));
        } else {
            out.push(failed_config_entry(
                "embeddings.tokenizer",
                "embeddings",
                "",
                cfg.embeddings_tokenizer_size_bytes,
                cfg.embeddings_tokenizer_sha256.clone(),
                "[embeddings].tokenizer_json_path could not be resolved".to_owned(),
            ));
        }
    } else if any_emb_meta {
        out.push(failed_config_entry(
            "embeddings.model",
            "embeddings",
            "",
            cfg.embeddings_model_size_bytes,
            cfg.embeddings_model_sha256.clone(),
            "[embeddings].model_onnx_path is missing or empty".to_owned(),
        ));
        if let Some(ref tok_path) = cfg.embeddings_tokenizer_path {
            out.push(verify_with_cache(
                &store,
                &cache_path,
                "embeddings.tokenizer",
                "embeddings",
                tok_path,
                cfg.embeddings_tokenizer_size_bytes,
                cfg.embeddings_tokenizer_sha256.as_deref(),
            ));
        }
    } else {
        out.push(skipped_config_entry(
            "embeddings.model",
            "embeddings",
            "not configured (FTS5-only mode)",
        ));
        out.push(skipped_config_entry(
            "embeddings.tokenizer",
            "embeddings",
            "not configured (FTS5-only mode)",
        ));
    }

    // 6. [ring.mail.demo_server]
    if let Some(ref demo_server) = cfg.ring.mail.demo_server {
        out.push(verify_with_cache(
            &store,
            &cache_path,
            "ring.mail.demo_server",
            "ring.mail",
            &demo_server.bin,
            None,
            Some(demo_server.sha256.as_str()),
        ));
    } else if raw_check.ring.mail.demo_server.is_some() {
        out.push(failed_config_entry(
            "ring.mail.demo_server",
            "ring.mail",
            "",
            None,
            None,
            "[ring.mail.demo_server].bin is missing or empty".to_owned(),
        ));
    } else {
        out.push(skipped_config_entry(
            "ring.mail.demo_server",
            "ring.mail",
            "not configured",
        ));
    }

    Ok(())
}

fn verify_with_cache(
    store: &ShaCacheStore,
    cache_path: &Path,
    id: &str,
    category: &str,
    path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
) -> AssetCheckResult {
    let actual_size_bytes = file_size_if_regular(path);
    let cache_hit = is_cache_hit(cache_path, path, actual_size_bytes);

    match store.verify_file(path, expected_size, expected_sha256) {
        Ok(actual_sha) => AssetCheckResult {
            id: id.to_owned(),
            category: category.to_owned(),
            path: path.display().to_string(),
            status: "ok",
            expected_size_bytes: expected_size,
            actual_size_bytes,
            expected_sha256: expected_sha256.map(str::to_ascii_lowercase),
            actual_sha256: Some(actual_sha),
            cached: cache_hit,
            error: None,
        },
        Err(err) => {
            let msg = err.to_string();
            let actual_sha = extract_got_sha(&msg);
            AssetCheckResult {
                id: id.to_owned(),
                category: category.to_owned(),
                path: path.display().to_string(),
                status: "failed",
                expected_size_bytes: expected_size,
                actual_size_bytes,
                expected_sha256: expected_sha256.map(str::to_ascii_lowercase),
                actual_sha256: actual_sha,
                cached: false,
                error: Some(msg),
            }
        }
    }
}

fn failed_config_entry(
    id: &str,
    category: &str,
    path: &str,
    expected_size: Option<u64>,
    expected_sha256: Option<String>,
    error: String,
) -> AssetCheckResult {
    AssetCheckResult {
        id: id.to_owned(),
        category: category.to_owned(),
        path: path.to_owned(),
        status: "failed",
        expected_size_bytes: expected_size,
        actual_size_bytes: None,
        expected_sha256,
        actual_sha256: None,
        cached: false,
        error: Some(error),
    }
}

fn skipped_config_entry(id: &str, category: &str, reason: &str) -> AssetCheckResult {
    AssetCheckResult {
        id: id.to_owned(),
        category: category.to_owned(),
        path: String::new(),
        status: "skipped",
        expected_size_bytes: None,
        actual_size_bytes: None,
        expected_sha256: None,
        actual_sha256: None,
        cached: false,
        error: Some(reason.to_owned()),
    }
}

fn file_size_if_regular(path: &Path) -> Option<u64> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.is_file() {
        Some(meta.len())
    } else {
        None
    }
}

fn is_cache_hit(cache_path: &Path, asset_path: &Path, actual_size: Option<u64>) -> bool {
    let Some(size_bytes) = actual_size else {
        return false;
    };
    let Ok(meta) = std::fs::metadata(asset_path) else {
        return false;
    };
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let Ok(raw) = std::fs::read_to_string(cache_path) else {
        return false;
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, CachedHashRecord>>(&raw) else {
        return false;
    };
    let key = std::fs::canonicalize(asset_path)
        .unwrap_or_else(|_| asset_path.to_path_buf())
        .to_string_lossy()
        .into_owned();
    map.get(&key)
        .is_some_and(|rec| rec.size_bytes == size_bytes && rec.mtime_nanos == mtime_nanos)
}

fn extract_got_sha(msg: &str) -> Option<String> {
    let (_, tail) = msg.rsplit_once(", got ")?;
    let trimmed = tail.trim();
    if is_valid_sha256_hex(trimmed) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn is_valid_sha256_hex(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

fn resolve_pack_relative_path(pack_root: &Path, raw_rel: &str) -> Result<PathBuf, String> {
    let trimmed = raw_rel.trim();
    if trimmed.is_empty() {
        return Err("empty relative path in manifest".to_owned());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || Path::new(trimmed).is_absolute() {
        return Err(format!(
            "absolute path '{trimmed}' is not allowed in pack manifest"
        ));
    }
    let mut rel = PathBuf::new();
    for segment in trimmed.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." || segment.contains(':') {
            return Err(format!("unsafe path segment '{trimmed}' in pack manifest"));
        }
        rel.push(segment);
    }
    if rel.as_os_str().is_empty() {
        return Err(format!(
            "invalid relative path '{trimmed}' in pack manifest"
        ));
    }
    Ok(pack_root.join(rel))
}

fn infer_category(rel_path: &str) -> &'static str {
    let lower = rel_path.replace('\\', "/").to_ascii_lowercase();
    if lower.starts_with("gguf/") || lower.ends_with(".gguf") {
        if lower.contains("mmproj") {
            "mmproj"
        } else {
            "gguf"
        }
    } else if lower.starts_with("ocr/") {
        "ocr"
    } else if lower.starts_with("embeddings/") {
        "embeddings"
    } else if lower.starts_with("pdfium/") || lower.contains("pdfium") {
        "pdfium"
    } else if lower.starts_with("llama/") || lower.contains("llama-server") {
        "runtime"
    } else {
        "asset"
    }
}

fn make_abs(base: &Path, raw: &Path) -> PathBuf {
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        base.join(raw)
    }
}

fn print_human_report(report: &VerifyPackReport) {
    println!(
        "verify-pack [{}] source={} data_dir={}",
        report.mode, report.source, report.data_dir
    );
    for asset in &report.assets {
        match asset.status {
            "ok" => {
                let sha_short = asset
                    .actual_sha256
                    .as_deref()
                    .map(|s| &s[..s.len().min(12)])
                    .unwrap_or("-");
                let cache_tag = if asset.cached { "cached" } else { "hashed" };
                let size_str = asset
                    .actual_size_bytes
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "-".to_owned());
                println!(
                    "  [OK]      {:<24} {:<10} size={} sha256={}.. ({}) {}",
                    asset.id, asset.category, size_str, sha_short, cache_tag, asset.path
                );
            }
            "skipped" => {
                println!(
                    "  [SKIP]    {:<24} {:<10} {}",
                    asset.id,
                    asset.category,
                    asset.error.as_deref().unwrap_or("skipped")
                );
            }
            _ => {
                println!(
                    "  [FAIL]    {:<24} {:<10} {} ({})",
                    asset.id,
                    asset.category,
                    asset.path,
                    asset.error.as_deref().unwrap_or("verification failed")
                );
            }
        }
    }
    if let Some(ref err) = report.error {
        eprintln!("verify-pack summary error: {err}");
    }
    println!(
        "Result: {} (passed={}, failed={}, skipped={}, cache_hits={}, cache={})",
        if report.ok { "PASS" } else { "FAIL" },
        report.passed_assets,
        report.failed_assets,
        report.skipped_assets,
        report.cache_hits,
        report.cache_path
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_pack_relative_path_rejects_traversal_and_absolute_paths() {
        let root = Path::new("/pack");
        assert!(resolve_pack_relative_path(root, "../secret.txt").is_err());
        assert!(resolve_pack_relative_path(root, "gguf/../../secret.txt").is_err());
        assert!(resolve_pack_relative_path(root, "/etc/passwd").is_err());
        assert!(resolve_pack_relative_path(root, r"\Windows\System32").is_err());
        assert!(resolve_pack_relative_path(root, r"C:\temp\a.gguf").is_err());
        assert_eq!(
            resolve_pack_relative_path(root, "./gguf/model.gguf").unwrap(),
            root.join("gguf").join("model.gguf")
        );
    }

    #[test]
    fn parse_sha256sums_supports_standard_and_binary_prefixes() {
        let root = Path::new("/pack");
        let manifest = Path::new("/pack/SHA256SUMS.txt");
        let sha_a = "0".repeat(64);
        let sha_b = "a".repeat(64);
        let raw =
            format!("# comment\n\n{sha_a}  gguf/model.gguf\n{sha_b} *pdfium/bin/pdfium.dll\n");
        let parsed = parse_sha256sums(root, manifest, &raw).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].path, root.join("gguf").join("model.gguf"));
        assert_eq!(parsed[0].expected_sha256.as_deref(), Some(sha_a.as_str()));
        assert_eq!(
            parsed[1].path,
            root.join("pdfium").join("bin").join("pdfium.dll")
        );
        assert_eq!(parsed[1].expected_sha256.as_deref(), Some(sha_b.as_str()));
    }

    #[test]
    fn verify_config_assets_checks_ring_mail_demo_server() {
        let dir =
            std::env::temp_dir().join(format!("verify-pack-mailpit-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("workspace");
        let data = dir.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let fake_mp = dir.join("mailpit.exe");
        std::fs::write(&fake_mp, b"not-a-real-mailpit").unwrap();
        let sha = sovereign_llm::compute_file_sha256_chunked(&fake_mp).unwrap();
        let cfg_path = dir.join("sovereign.toml");
        std::fs::write(
            &cfg_path,
            format!(
                "[server]\nworkspace_root = \"./workspace\"\n\n[ring]\nenabled = true\n\n[ring.mail]\nenabled = true\n\n[ring.mail.demo_server]\nbin = \"./mailpit.exe\"\nsha256 = \"{sha}\"\n"
            ),
        )
        .unwrap();
        let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data)).unwrap();
        let args = VerifyPackArgs {
            pack_dir: None,
            manifest: None,
            json: true,
        };
        let report = execute_verify(Some(&cfg), &data, true, &args).unwrap();
        let entry = report
            .assets
            .iter()
            .find(|a| a.id == "ring.mail.demo_server")
            .expect("expected ring.mail.demo_server entry in verify_config_assets report");
        assert_eq!(entry.status, "ok");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
