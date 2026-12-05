use reqwest::header::AUTHORIZATION;
use serde_json::Value;
use sovereign::config::SovereignConfig;
use sovereign_llm::compute_file_sha256_chunked;
use std::fs::{self, FileTimes};
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

struct TempDirGuard {
    dir: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_verify_pack_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct ChildKillGuard(Option<Child>);

impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn sovereign_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sovereign"))
}

fn write_asset(path: &Path, content: &[u8]) -> (u64, String) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
    let sha = compute_file_sha256_chunked(path).unwrap();
    (content.len() as u64, sha)
}

fn create_sample_pack(
    pack_dir: &Path,
) -> Vec<(&'static str, &'static str, &'static str, u64, String)> {
    let files: Vec<(&'static str, &'static str, &'static str, &[u8])> = vec![
        (
            "models.code",
            "gguf",
            "gguf/qwen2.5-coder-7b-instruct-q4_k_m.gguf",
            b"dummy-code-gguf-payload",
        ),
        (
            "models.reasoning",
            "gguf",
            "gguf/Qwen2.5-7B-Instruct-Q4_K_M.gguf",
            b"dummy-reasoning-gguf-payload",
        ),
        (
            "models.vision",
            "gguf",
            "gguf/Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf",
            b"dummy-vision-gguf-payload",
        ),
        (
            "models.vision.mmproj",
            "mmproj",
            "gguf/mmproj-F16.gguf",
            b"dummy-mmproj-payload",
        ),
        (
            "ocr.det",
            "ocr",
            "ocr/pp-ocrv5_mobile_det.onnx",
            b"dummy-ocr-det-onnx",
        ),
        (
            "ocr.rec",
            "ocr",
            "ocr/en_pp-ocrv5_mobile_rec.onnx",
            b"dummy-ocr-rec-onnx",
        ),
        ("ocr.dict", "ocr", "ocr/ppocrv5_en_dict.txt", b"a\nb\nc\n"),
        (
            "embeddings.model",
            "embeddings",
            "embeddings/all-MiniLM-L6-v2/model.onnx",
            b"dummy-minilm-onnx",
        ),
        (
            "embeddings.tokenizer",
            "embeddings",
            "embeddings/all-MiniLM-L6-v2/tokenizer.json",
            br#"{"version":"1.0"}"#,
        ),
        (
            "pdf.pdfium",
            "pdfium",
            if cfg!(windows) {
                "pdfium/bin/pdfium.dll"
            } else if cfg!(target_os = "macos") {
                "pdfium/bin/libpdfium.dylib"
            } else {
                "pdfium/bin/libpdfium.so"
            },
            b"dummy-pdfium-shared-lib",
        ),
        (
            "runtime.llama_server",
            "runtime",
            if cfg!(windows) {
                "llama/llama-server.exe"
            } else {
                "llama/llama-server"
            },
            b"dummy-llama-server-bin",
        ),
    ];

    let mut manifest_entries = Vec::new();
    let mut sha256sums = String::new();
    let mut out = Vec::new();

    for (id, category, rel, bytes) in files {
        let full = pack_dir.join(rel);
        let (size, sha) = write_asset(&full, bytes);
        manifest_entries.push(serde_json::json!({
            "id": id,
            "category": category,
            "required": true,
            "relative_path": rel,
            "size_bytes": size,
            "sha256": sha,
        }));
        sha256sums.push_str(&format!("{sha}  {rel}\n"));
        out.push((id, category, rel, size, sha));
    }

    let manifest = serde_json::json!({
        "schema_version": 1,
        "pack_name": "test-pack",
        "includes_llama_runtime": true,
        "assets": manifest_entries,
    });
    fs::write(
        pack_dir.join("pack-manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(pack_dir.join("SHA256SUMS.txt"), sha256sums).unwrap();

    out
}

fn toml_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

#[test]
fn config_parses_optional_sha_and_size_fields_and_defaults_cleanly() {
    let tmp = TempDirGuard::new("cfg_sha_fields");
    let ws = tmp.path().join("workspace");
    let data = tmp.path().join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();

    // Config omitting optional SHA/size fields must still parse cleanly.
    let minimal_cfg_path = tmp.path().join("minimal.toml");
    fs::write(
        &minimal_cfg_path,
        "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[pdf]\npdfium_lib_dir = \"./pdfium\"\n[embeddings]\nmodel_onnx_path = \"./emb/model.onnx\"\n",
    )
    .unwrap();
    let minimal = SovereignConfig::load(Some(&minimal_cfg_path), None).unwrap();
    assert_eq!(minimal.pdfium_sha256, None);
    assert_eq!(minimal.ocr_det_model_sha256, None);
    assert_eq!(minimal.ocr_rec_model_sha256, None);
    assert_eq!(minimal.ocr_dict_sha256, None);
    assert_eq!(minimal.embeddings_model_sha256, None);
    assert_eq!(minimal.embeddings_model_size_bytes, None);
    assert_eq!(minimal.embeddings_tokenizer_sha256, None);
    assert_eq!(minimal.embeddings_tokenizer_size_bytes, None);

    // The example must parse all new SHA/size fields with an isolated workspace.
    let example_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("sovereign.example.toml");
    let example_cfg_path = tmp.path().join("example.toml");
    let example_text = fs::read_to_string(example_path).unwrap();
    fs::write(
        &example_cfg_path,
        example_text.replace("workspace_root = \".\"", "workspace_root = \"./workspace\""),
    )
    .unwrap();
    let example = SovereignConfig::load(Some(&example_cfg_path), Some(&data)).unwrap();
    assert_eq!(
        example.pdfium_sha256.as_deref(),
        Some("b9324fe77556753e24443b8ff1d03b39a3aa01ccd6e56e7debb82922438e8965")
    );
    assert_eq!(
        example.ocr_det_model_sha256.as_deref(),
        Some("1eb7b4f7ab657ebd1c66d5f79bca7497f29768a2e3c15e52daecbba1a8e4a039")
    );
    assert_eq!(
        example.ocr_rec_model_sha256.as_deref(),
        Some("8307465d3c9ef2ba4055c3bd0be55aafe11f518630212b7598b70ccb376028ac")
    );
    assert_eq!(
        example.ocr_dict_sha256.as_deref(),
        Some("e025a66d31f327ba0c232e03f407ae8d105e1e709e7ccb3f408aa778c24e70d6")
    );
    assert_eq!(example.embeddings_model_size_bytes, Some(90_405_214));
    assert_eq!(
        example.embeddings_model_sha256.as_deref(),
        Some("6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452")
    );
    assert_eq!(example.embeddings_tokenizer_size_bytes, Some(466_247));
    assert_eq!(
        example.embeddings_tokenizer_sha256.as_deref(),
        Some("be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037")
    );
}

#[test]
fn installed_exe_dir_fallback_resolves_resources_without_overriding_explicit() {
    let tmp = TempDirGuard::new("exe_fallback");
    let exe_dir = tmp.path().join("install");
    let run_dir = tmp.path().join("outside_repo");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(exe_dir.join("web-gui").join("dist")).unwrap();
    fs::create_dir_all(exe_dir.join("bots")).unwrap();
    fs::create_dir_all(exe_dir.join("assets").join("templates")).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::create_dir_all(run_dir.join("workspace")).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    // Omitted resource paths fall back to <exe_dir>/{web-gui/dist, bots, assets/templates}.
    let omitted_cfg = run_dir.join("omitted.toml");
    fs::write(&omitted_cfg, "[server]\nworkspace_root = \"./workspace\"\n").unwrap();
    let loaded =
        SovereignConfig::load_with_exe_dir(Some(&omitted_cfg), Some(&data_dir), Some(&exe_dir))
            .unwrap();
    assert_eq!(loaded.web_gui_dist, exe_dir.join("web-gui").join("dist"));
    assert_eq!(loaded.bots_dir, exe_dir.join("bots"));
    assert_eq!(
        loaded.templates_dir,
        exe_dir.join("assets").join("templates")
    );

    // Explicit config values are preserved even when those explicit paths do not exist.
    let explicit_cfg = run_dir.join("explicit.toml");
    fs::write(
        &explicit_cfg,
        "[server]\nworkspace_root = \"./workspace\"\nweb_gui_dist = \"./custom-dist\"\nbots_dir = \"./custom-bots\"\ntemplates_dir = \"./custom-tpl\"\n",
    )
    .unwrap();
    let explicit =
        SovereignConfig::load_with_exe_dir(Some(&explicit_cfg), Some(&data_dir), Some(&exe_dir))
            .unwrap();
    assert_eq!(explicit.web_gui_dist, run_dir.join("custom-dist"));
    assert_eq!(explicit.bots_dir, run_dir.join("custom-bots"));
    assert_eq!(explicit.templates_dir, run_dir.join("custom-tpl"));
}

#[tokio::test]
async fn installed_sovereign_binary_uses_exe_dir_fallback_for_bots_and_web_gui() {
    let tmp = TempDirGuard::new("exe_binary_fallback");
    let install_dir = tmp.path().join("installed");
    let run_dir = tmp.path().join("outside_cwd");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(install_dir.join("web-gui").join("dist")).unwrap();
    fs::create_dir_all(install_dir.join("bots")).unwrap();
    fs::create_dir_all(install_dir.join("assets").join("templates")).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::create_dir_all(run_dir.join("workspace")).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    fs::write(
        install_dir.join("web-gui").join("dist").join("index.html"),
        "<!doctype html><html><body>INSTALLED-GUI-MARKER</body></html>",
    )
    .unwrap();
    fs::write(
        install_dir.join("bots").join("lead.toml"),
        "id = \"lead\"\nname = \"Installed Lead\"\ndescription = \"Bundled bot\"\nmodel_role = \"reasoning\"\ntools = [\"kb_search\"]\nsystem_prompt = \"Help.\"\n",
    )
    .unwrap();

    let installed_exe = install_dir.join(if cfg!(windows) {
        "sovereign.exe"
    } else {
        "sovereign"
    });
    fs::copy(sovereign_bin(), &installed_exe).unwrap();

    let cfg_path = run_dir.join("sovereign.toml");
    fs::write(&cfg_path, "[server]\nworkspace_root = \"./workspace\"\n").unwrap();

    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let child = Command::new(&installed_exe)
        .current_dir(&run_dir)
        .args([
            "--config",
            &cfg_path.to_string_lossy(),
            "--data-dir",
            &data_dir.to_string_lossy(),
            "daemon",
            "--port",
            &port.to_string(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _guard = ChildKillGuard(Some(child));

    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}");
    let mut ready = false;
    for _ in 0..40 {
        if let Ok(resp) = client.get(format!("{base}/api/health")).send().await {
            if resp.status().is_success() {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "installed sovereign daemon failed to start");

    let token = fs::read_to_string(data_dir.join("daemon.token"))
        .unwrap()
        .trim()
        .to_owned();

    let gui_resp = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(gui_resp.status(), reqwest::StatusCode::OK);
    let gui_body = gui_resp.text().await.unwrap();
    assert!(gui_body.contains("INSTALLED-GUI-MARKER"));

    let bots_resp = client
        .get(format!("{base}/api/bots"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bots_resp.status(), reqwest::StatusCode::OK);
    let bots_json: Value = bots_resp.json().await.unwrap();
    let bots = bots_json["bots"].as_array().unwrap();
    assert_eq!(bots.len(), 1);
    assert_eq!(bots[0]["id"], "lead");
}

#[test]
fn verify_pack_dir_valid_and_reuses_sha_cache() {
    let tmp = TempDirGuard::new("valid_cache");
    let pack_dir = tmp.path().join("pack");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let assets = create_sample_pack(&pack_dir);

    // First run hashes all 11 assets and writes sha256_cache.json.
    let out1 = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--data-dir",
            &data_dir.to_string_lossy(),
            "verify-pack",
            "--pack-dir",
            &pack_dir.to_string_lossy(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out1.status.success(),
        "first verify-pack failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr)
    );
    let rep1: Value = serde_json::from_slice(&out1.stdout).unwrap();
    assert_eq!(rep1["ok"], true);
    assert_eq!(rep1["mode"], "pack_manifest");
    assert_eq!(rep1["passed_assets"], assets.len() as u64);
    assert_eq!(rep1["failed_assets"], 0);
    assert_eq!(rep1["cache_hits"], 0);

    let cache_file = data_dir.join("sha256_cache.json");
    assert!(cache_file.is_file());
    let cache_mtime_1 = fs::metadata(&cache_file).unwrap().modified().unwrap();

    // Second run hits ShaCacheStore for all 11 assets without rewriting cache file.
    let out2 = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--data-dir",
            &data_dir.to_string_lossy(),
            "verify-pack",
            "--pack-dir",
            &pack_dir.to_string_lossy(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out2.status.success());
    let rep2: Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(rep2["ok"], true);
    assert_eq!(rep2["passed_assets"], assets.len() as u64);
    assert_eq!(rep2["cache_hits"], assets.len() as u64);
    let cache_mtime_2 = fs::metadata(&cache_file).unwrap().modified().unwrap();
    assert_eq!(cache_mtime_1, cache_mtime_2);

    // Explicit --manifest SHA256SUMS.txt also passes and reuses cache.
    let out3 = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--data-dir",
            &data_dir.to_string_lossy(),
            "verify-pack",
            "--manifest",
            &pack_dir.join("SHA256SUMS.txt").to_string_lossy(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out3.status.success());
    let rep3: Value = serde_json::from_slice(&out3.stdout).unwrap();
    assert_eq!(rep3["ok"], true);
    assert_eq!(rep3["mode"], "sha256sums");
    assert_eq!(rep3["passed_assets"], assets.len() as u64);
    assert_eq!(rep3["cache_hits"], assets.len() as u64);
}

#[test]
fn verify_pack_detects_tampered_bytes_and_wrong_size() {
    let tmp = TempDirGuard::new("tampered");
    let pack_dir = tmp.path().join("pack");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    create_sample_pack(&pack_dir);

    let warmup = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--data-dir",
            &data_dir.to_string_lossy(),
            "verify-pack",
            "--pack-dir",
            &pack_dir.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(warmup.status.success());

    // 1. Same-size 1-byte tamper + explicit mtime bump to invalidate cache deterministically.
    let det_path = pack_dir.join("ocr").join("pp-ocrv5_mobile_det.onnx");
    let mut det_bytes = fs::read(&det_path).unwrap();
    det_bytes[0] ^= 0xFF;
    fs::write(&det_path, &det_bytes).unwrap();
    let future = SystemTime::now() + Duration::from_secs(5);
    fs::OpenOptions::new()
        .write(true)
        .open(&det_path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(future))
        .unwrap();

    let out_sha = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--data-dir",
            &data_dir.to_string_lossy(),
            "verify-pack",
            "--pack-dir",
            &pack_dir.to_string_lossy(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!out_sha.status.success());
    let rep_sha: Value = serde_json::from_slice(&out_sha.stdout).unwrap();
    assert_eq!(rep_sha["ok"], false);
    assert_eq!(rep_sha["failed_assets"], 1);
    let det_res = rep_sha["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "ocr.det")
        .unwrap();
    assert_eq!(det_res["status"], "failed");
    assert!(det_res["error"]
        .as_str()
        .unwrap()
        .contains("SHA-256 mismatch"));

    // 2. Wrong byte length on another asset.
    let mut tok_file = fs::OpenOptions::new()
        .append(true)
        .open(
            pack_dir
                .join("embeddings")
                .join("all-MiniLM-L6-v2")
                .join("tokenizer.json"),
        )
        .unwrap();
    writeln!(tok_file, "extra").unwrap();

    let out_size = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--data-dir",
            &data_dir.to_string_lossy(),
            "verify-pack",
            "--pack-dir",
            &pack_dir.to_string_lossy(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!out_size.status.success());
    let rep_size: Value = serde_json::from_slice(&out_size.stdout).unwrap();
    assert_eq!(rep_size["ok"], false);
    assert_eq!(rep_size["failed_assets"], 2);
    let tok_res = rep_size["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "embeddings.tokenizer")
        .unwrap();
    assert_eq!(tok_res["status"], "failed");
    assert!(tok_res["error"].as_str().unwrap().contains("size mismatch"));
}

#[test]
fn verify_pack_detects_missing_file() {
    let tmp = TempDirGuard::new("missing");
    let pack_dir = tmp.path().join("pack");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    create_sample_pack(&pack_dir);

    let pdfium_name = if cfg!(windows) {
        "pdfium.dll"
    } else if cfg!(target_os = "macos") {
        "libpdfium.dylib"
    } else {
        "libpdfium.so"
    };
    fs::remove_file(pack_dir.join("pdfium").join("bin").join(pdfium_name)).unwrap();

    let out = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--data-dir",
            &data_dir.to_string_lossy(),
            "verify-pack",
            "--pack-dir",
            &pack_dir.to_string_lossy(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rep["ok"], false);
    assert_eq!(rep["passed_assets"], 10);
    assert_eq!(rep["failed_assets"], 1);
    let pdf_res = rep["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "pdf.pdfium")
        .unwrap();
    assert_eq!(pdf_res["status"], "failed");
    assert!(pdf_res["error"]
        .as_str()
        .unwrap()
        .contains("missing or unreadable"));
}

#[test]
fn verify_pack_config_mode_verifies_all_sections_and_detects_tamper() {
    let tmp = TempDirGuard::new("config_mode");
    let pack_dir = tmp.path().join("pack");
    let ws_dir = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&ws_dir).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    let assets = create_sample_pack(&pack_dir);
    let find_asset = |id: &str| {
        assets
            .iter()
            .find(|(aid, _, _, _, _)| *aid == id)
            .cloned()
            .unwrap()
    };

    let (_, _, code_rel, code_sz, code_sha) = find_asset("models.code");
    let (_, _, reason_rel, reason_sz, reason_sha) = find_asset("models.reasoning");
    let (_, _, vis_rel, vis_sz, vis_sha) = find_asset("models.vision");
    let (_, _, mm_rel, mm_sz, mm_sha) = find_asset("models.vision.mmproj");
    let (_, _, det_rel, _, det_sha) = find_asset("ocr.det");
    let (_, _, rec_rel, _, rec_sha) = find_asset("ocr.rec");
    let (_, _, dict_rel, _, dict_sha) = find_asset("ocr.dict");
    let (_, _, emb_rel, emb_sz, emb_sha) = find_asset("embeddings.model");
    let (_, _, tok_rel, tok_sz, tok_sha) = find_asset("embeddings.tokenizer");
    let (_, _, _, _, pdf_sha) = find_asset("pdf.pdfium");
    let (_, _, llama_rel, _, llama_sha) = find_asset("runtime.llama_server");

    let cfg_path = tmp.path().join("sovereign.toml");
    let cfg_toml = format!(
        r#"[server]
data_dir = "{data}"
workspace_root = "{ws}"

[runtime]
llama_server_bin = "{llama}"
llama_server_sha256 = "{llama_sha}"

[pdf]
pdfium_lib_dir = "{pdf_dir}"
pdfium_sha256 = "{pdf_sha}"

[ocr]
det_model_path = "{det}"
det_model_sha256 = "{det_sha}"
rec_model_path = "{rec}"
rec_model_sha256 = "{rec_sha}"
dict_path = "{dict}"
dict_sha256 = "{dict_sha}"

[embeddings]
model_onnx_path = "{emb}"
model_size_bytes = {emb_sz}
model_sha256 = "{emb_sha}"
tokenizer_json_path = "{tok}"
tokenizer_size_bytes = {tok_sz}
tokenizer_sha256 = "{tok_sha}"

[models.code]
id = "qwen2.5-coder-7b"
model_path = "{code}"
size_bytes = {code_sz}
sha256 = "{code_sha}"

[models.reasoning]
id = "qwen2.5-7b-instruct"
model_path = "{reason}"
size_bytes = {reason_sz}
sha256 = "{reason_sha}"

[models.vision]
id = "qwen2.5-vl-7b"
model_path = "{vis}"
size_bytes = {vis_sz}
sha256 = "{vis_sha}"
mmproj_path = "{mm}"
mmproj_size_bytes = {mm_sz}
mmproj_sha256 = "{mm_sha}"
"#,
        data = toml_path(&data_dir),
        ws = toml_path(&ws_dir),
        llama = toml_path(&pack_dir.join(llama_rel)),
        pdf_dir = toml_path(&pack_dir.join("pdfium").join("bin")),
        det = toml_path(&pack_dir.join(det_rel)),
        rec = toml_path(&pack_dir.join(rec_rel)),
        dict = toml_path(&pack_dir.join(dict_rel)),
        emb = toml_path(&pack_dir.join(emb_rel)),
        tok = toml_path(&pack_dir.join(tok_rel)),
        code = toml_path(&pack_dir.join(code_rel)),
        reason = toml_path(&pack_dir.join(reason_rel)),
        vis = toml_path(&pack_dir.join(vis_rel)),
        mm = toml_path(&pack_dir.join(mm_rel)),
    );
    fs::write(&cfg_path, cfg_toml).unwrap();

    let out1 = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--config",
            &cfg_path.to_string_lossy(),
            "verify-pack",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out1.status.success(),
        "config verify-pack failed: {}",
        String::from_utf8_lossy(&out1.stdout)
    );
    let rep1: Value = serde_json::from_slice(&out1.stdout).unwrap();
    assert_eq!(rep1["ok"], true);
    assert_eq!(rep1["mode"], "config");
    assert_eq!(rep1["passed_assets"], 11);
    assert_eq!(rep1["failed_assets"], 0);
    assert_eq!(rep1["skipped_assets"], 0);

    // Tamper model.onnx -> config verify-pack must fail on embeddings.model.
    fs::write(pack_dir.join(emb_rel), b"corrupt-onnx").unwrap();
    let out2 = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--config",
            &cfg_path.to_string_lossy(),
            "verify-pack",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!out2.status.success());
    let rep2: Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(rep2["ok"], false);
    assert_eq!(rep2["failed_assets"], 1);
    let emb_res = rep2["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "embeddings.model")
        .unwrap();
    assert_eq!(emb_res["status"], "failed");
}

#[test]
fn verify_pack_config_mode_rejects_empty_and_partial_configs() {
    let tmp = TempDirGuard::new("empty_partial");
    let ws = tmp.path().join("workspace");
    let data = tmp.path().join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();

    // Empty config (0 assets) must fail non-zero.
    let empty_cfg = tmp.path().join("empty.toml");
    fs::write(
        &empty_cfg,
        format!(
            "[server]\ndata_dir = \"{}\"\nworkspace_root = \"{}\"\n",
            toml_path(&data),
            toml_path(&ws)
        ),
    )
    .unwrap();
    let out_empty = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--config",
            &empty_cfg.to_string_lossy(),
            "verify-pack",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!out_empty.status.success());
    let rep_empty: Value = serde_json::from_slice(&out_empty.stdout).unwrap();
    assert_eq!(rep_empty["ok"], false);
    assert_eq!(rep_empty["passed_assets"], 0);

    // Partial OCR config (only det_model_path configured) must fail missing rec & dict.
    let det_file = tmp.path().join("det.onnx");
    fs::write(&det_file, b"det").unwrap();
    let partial_cfg = tmp.path().join("partial.toml");
    fs::write(
        &partial_cfg,
        format!(
            "[server]\ndata_dir = \"{}\"\nworkspace_root = \"{}\"\n[ocr]\ndet_model_path = \"{}\"\n",
            toml_path(&data),
            toml_path(&ws),
            toml_path(&det_file)
        ),
    )
    .unwrap();
    let out_partial = Command::new(sovereign_bin())
        .current_dir(tmp.path())
        .args([
            "--config",
            &partial_cfg.to_string_lossy(),
            "verify-pack",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!out_partial.status.success());
    let rep_partial: Value = serde_json::from_slice(&out_partial.stdout).unwrap();
    assert_eq!(rep_partial["ok"], false);
    assert_eq!(rep_partial["failed_assets"], 2);
}
