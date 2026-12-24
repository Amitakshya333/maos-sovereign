use crate::client::{CompletionOptions, CompletionResponse, OpenAiCompatClient, StreamChunk};
use crate::config::{LlmRuntimeConfig, ModelEntry, ShaCacheStore};
use crate::job::ChildProcessGuard;
use crate::vram::{can_hold_dual_models, SystemVramProbe, VramProbe, VramSnapshot};
use async_trait::async_trait;
use reqwest::Client;
use sovereign_types::{ChatMessage, ModelRole, Result, SovereignError};
use std::fs::OpenOptions;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex};

/// Maximum context window passed to `llama-server` for `ModelRole::Vision`.
/// Dive frames + prompts fit comfortably inside 4096 tokens while cutting KV VRAM
/// so Qwen2.5-VL-7B + mmproj stays under the 7.4 GiB cap on 8 GB GPUs.
pub const VISION_MAX_CONTEXT_WINDOW: u32 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidentModelInfo {
    pub model_id: String,
    pub role: ModelRole,
}

/// Log a model swap (`previous -> next`) with the initiating caller before stopping the previous instance.
pub fn log_model_swap(previous_model: &str, next_model: &str, caller: Option<&str>) {
    let caller_label = caller
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    tracing::info!(
        previous_model = %previous_model,
        next_model = %next_model,
        caller = %caller_label,
        "stopping resident llama-server before model swap: {} -> {} (caller={})",
        previous_model,
        next_model,
        caller_label
    );
}

fn append_swap_log_line(
    log_path: &Path,
    previous_model: &str,
    next_model: &str,
    caller: Option<&str>,
) {
    let caller_label = caller
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    if let Some(parent) = log_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(
            file,
            "[supervisor] stopping resident llama-server before model swap: {previous_model} -> {next_model} (caller={caller_label})"
        );
    }
}

/// Decide whether `existing` live `llama-server` slots can stay resident alongside `next` under `vram`.
pub fn can_add_supervisor_slot(
    existing: &[&ModelEntry],
    next: &ModelEntry,
    vram: Option<VramSnapshot>,
    code_context_window: u32,
) -> bool {
    if existing.is_empty() {
        return true;
    }
    if existing.len() >= 2 {
        return false;
    }
    can_hold_dual_models(vram, existing[0], next, code_context_window, true)
}

/// Abstract inference backend so the single-worker GPU queue can be tested without a GPU.
#[async_trait]
pub trait LlmBackend: Send + Sync {
    async fn ensure_loaded(&self, model: &ModelEntry) -> Result<()>;

    async fn ensure_loaded_with_caller(
        &self,
        model: &ModelEntry,
        _caller: Option<&str>,
    ) -> Result<()> {
        self.ensure_loaded(model).await
    }

    async fn complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
    ) -> Result<CompletionResponse>;

    async fn stream_complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> Result<CompletionResponse>;

    async fn unload(&self) -> Result<()>;

    async fn resident_info(&self) -> Option<ResidentModelInfo>;
}

struct RunningServer {
    entry: ModelEntry,
    base_url: String,
    guard: ChildProcessGuard,
}

/// Manages up to two concurrent `llama-server` child processes (when VRAM fits) under Windows JobObjects.
pub struct LlamaServerSupervisor {
    config: LlmRuntimeConfig,
    sha_cache: ShaCacheStore,
    client: OpenAiCompatClient,
    health_http: Client,
    vram_probe: Arc<dyn VramProbe>,
    slots: Arc<Mutex<Vec<RunningServer>>>,
}

impl LlamaServerSupervisor {
    pub fn new(config: LlmRuntimeConfig) -> Self {
        Self::with_vram_probe(config, Arc::new(SystemVramProbe::default()))
    }

    pub fn with_vram_probe(config: LlmRuntimeConfig, vram_probe: Arc<dyn VramProbe>) -> Self {
        let sha_cache = ShaCacheStore::in_data_dir(&config.data_dir);
        let health_http = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_else(|_| Client::new());
        let cache_prompt = config.cache_prompt;
        Self {
            config,
            sha_cache,
            client: OpenAiCompatClient::new().with_cache_prompt(cache_prompt),
            health_http,
            vram_probe,
            slots: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn config(&self) -> &LlmRuntimeConfig {
        &self.config
    }

    /// Build exact §3 CLI flags for `llama-server`.
    pub fn build_llama_args(&self, model: &ModelEntry, port: u16) -> Vec<String> {
        let context_window = match model.role {
            ModelRole::Code => self.config.code_context_window,
            ModelRole::Vision => self.config.context_size.min(VISION_MAX_CONTEXT_WINDOW),
            ModelRole::Reasoning => self.config.context_size,
        };
        let mut args = vec![
            "--host".to_owned(),
            "127.0.0.1".to_owned(),
            "--port".to_owned(),
            port.to_string(),
            "--jinja".to_owned(),
            "--reasoning-format".to_owned(),
            "deepseek".to_owned(),
            "--parallel".to_owned(),
            self.config.parallel_slots.to_string(),
            "-ngl".to_owned(),
            self.config.gpu_layers.to_string(),
            "-fa".to_owned(),
            "on".to_owned(),
            "-ctk".to_owned(),
            "q8_0".to_owned(),
            "-ctv".to_owned(),
            "q8_0".to_owned(),
            "-c".to_owned(),
            context_window.to_string(),
            "-m".to_owned(),
            model.model_path.to_string_lossy().into_owned(),
            "--alias".to_owned(),
            model.id.clone(),
        ];

        if let Some(ref mmproj) = model.mmproj_path {
            args.push("--mmproj".to_owned());
            args.push(mmproj.to_string_lossy().into_owned());
            args.push("--image-min-tokens".to_owned());
            args.push(self.config.vlm_image_min_tokens.to_string());
        }
        if model.mmproj_path.is_none() {
            if let Some(ref draft) = self.config.draft_model_path {
                args.push("--spec-draft-model".to_owned());
                args.push(draft.to_string_lossy().into_owned());
            }
        }
        args
    }

    async fn ensure_running(&self, model: &ModelEntry, caller: Option<&str>) -> Result<String> {
        let mut guard = self.slots.lock().await;
        guard.retain_mut(|slot| slot.guard.try_wait().ok().flatten().is_none());

        if let Some(pos) = guard.iter().position(|slot| slot.entry == *model) {
            let base_url = guard[pos].base_url.clone();
            if probe_health(&self.health_http, &base_url).await {
                let reused = guard.remove(pos);
                guard.push(reused);
                return Ok(base_url);
            }
            let mut dead = guard.remove(pos);
            dead.guard.shutdown();
        }

        let log_path = self.config.data_dir.join("llama-server.log");
        if !guard.is_empty() {
            let vram = self.vram_probe.snapshot().await;
            loop {
                let existing: Vec<&ModelEntry> = guard.iter().map(|s| &s.entry).collect();
                if existing.is_empty()
                    || can_add_supervisor_slot(
                        &existing,
                        model,
                        vram,
                        self.config.code_context_window,
                    )
                {
                    if let Some(first) = existing.first() {
                        tracing::info!(
                            resident_model = %first.id,
                            next_model = %model.id,
                            caller = caller.unwrap_or("unknown"),
                            "keeping resident llama-server and opening secondary slot on its own port: {} + {}",
                            first.id,
                            model.id
                        );
                    }
                    break;
                }
                let mut prev = guard.remove(0);
                log_model_swap(&prev.entry.id, &model.id, caller);
                append_swap_log_line(&log_path, &prev.entry.id, &model.id, caller);
                prev.guard.shutdown();
            }
        }

        let bin = {
            let model_clone = model.clone();
            let sha_cache = self.sha_cache.clone();
            let cfg_clone = self.config.clone();
            tokio::task::spawn_blocking(move || {
                verify_model_assets_sync(&cfg_clone, &sha_cache, &model_clone)
            })
            .await
            .map_err(|e| SovereignError::Internal(format!("asset verify task failed: {e}")))??
        };

        let port = allocate_free_loopback_port()?;
        let args = self.build_llama_args(model, port);
        let child_guard = spawn_llama_process(&bin, &args, &log_path)?;
        let base_url = format!("http://127.0.0.1:{port}");

        let mut running = RunningServer {
            entry: model.clone(),
            base_url: base_url.clone(),
            guard: child_guard,
        };

        let deadline = Instant::now() + Duration::from_millis(self.config.startup_timeout_ms);
        loop {
            if let Some(status) = running.guard.try_wait()? {
                let tail = read_log_tail(&log_path);
                return Err(SovereignError::Unavailable(format!(
                    "llama-server exited early with {status} while loading '{}'{}",
                    model.id,
                    if tail.is_empty() {
                        String::new()
                    } else {
                        format!(": {tail}")
                    }
                )));
            }
            if probe_health(&self.health_http, &base_url).await {
                break;
            }
            if Instant::now() >= deadline {
                running.guard.shutdown();
                return Err(SovereignError::Timeout(format!(
                    "timed out waiting for llama-server /health on {base_url} for '{}'",
                    model.id
                )));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        guard.push(running);
        Ok(base_url)
    }
}

fn verify_model_assets_sync(
    config: &LlmRuntimeConfig,
    sha_cache: &ShaCacheStore,
    model: &ModelEntry,
) -> Result<PathBuf> {
    let bin = config.llama_server_bin.as_ref().ok_or_else(|| {
        SovereignError::Unavailable("llama_server_bin is not configured in sovereign.toml".into())
    })?;
    sha_cache.verify_file(bin, None, config.llama_server_sha256.as_deref())?;
    sha_cache.verify_file(&model.model_path, model.size_bytes, model.sha256.as_deref())?;
    if let Some(ref mmproj) = model.mmproj_path {
        sha_cache.verify_file(
            mmproj,
            model.mmproj_size_bytes,
            model.mmproj_sha256.as_deref(),
        )?;
    }
    if let Some(ref draft) = config.draft_model_path {
        sha_cache.verify_file(draft, None, None)?;
    }
    Ok(bin.clone())
}

#[async_trait]
impl LlmBackend for LlamaServerSupervisor {
    async fn ensure_loaded(&self, model: &ModelEntry) -> Result<()> {
        self.ensure_loaded_with_caller(model, None).await
    }

    async fn ensure_loaded_with_caller(
        &self,
        model: &ModelEntry,
        caller: Option<&str>,
    ) -> Result<()> {
        let _ = self.ensure_running(model, caller).await?;
        Ok(())
    }

    async fn complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
    ) -> Result<CompletionResponse> {
        let base_url = self.ensure_running(model, opts.caller.as_deref()).await?;
        self.client
            .complete(&base_url, &model.id, messages, opts)
            .await
    }

    async fn stream_complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> Result<CompletionResponse> {
        let base_url = self.ensure_running(model, opts.caller.as_deref()).await?;
        self.client
            .stream_complete(&base_url, &model.id, messages, opts, tx)
            .await
    }

    async fn unload(&self) -> Result<()> {
        let mut guard = self.slots.lock().await;
        for mut active in guard.drain(..) {
            active.guard.shutdown();
        }
        Ok(())
    }

    async fn resident_info(&self) -> Option<ResidentModelInfo> {
        let mut guard = self.slots.lock().await;
        guard.retain_mut(|slot| slot.guard.try_wait().ok().flatten().is_none());
        guard.last().map(|active| ResidentModelInfo {
            model_id: active.entry.id.clone(),
            role: active.entry.role,
        })
    }
}

fn spawn_llama_process(bin: &Path, args: &[String], log_path: &Path) -> Result<ChildProcessGuard> {
    if let Some(parent) = log_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                SovereignError::Io(format!(
                    "failed creating llama log dir '{}': {e}",
                    parent.display()
                ))
            })?;
        }
    }

    let stdout_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| {
            SovereignError::Io(format!(
                "failed opening llama-server log '{}': {e}",
                log_path.display()
            ))
        })?;
    let stderr_file = stdout_file
        .try_clone()
        .map_err(|e| SovereignError::Io(format!("failed cloning llama-server log handle: {e}")))?;

    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));
    if let Some(bin_dir) = bin.parent().filter(|p| !p.as_os_str().is_empty()) {
        cmd.current_dir(bin_dir);
    }

    let child = cmd.spawn().map_err(|e| {
        SovereignError::Unavailable(format!(
            "failed spawning llama-server '{}': {e}",
            bin.display()
        ))
    })?;

    ChildProcessGuard::new(child)
}

fn allocate_free_loopback_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| SovereignError::Io(format!("failed allocating free loopback port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| SovereignError::Io(format!("failed reading allocated port: {e}")))?
        .port();
    drop(listener);
    Ok(port)
}

async fn probe_health(http: &Client, base_url: &str) -> bool {
    let url = format!("{base_url}/health");
    match http.get(url).send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

fn read_log_tail(log_path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(log_path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().rev().take(8).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ModelRegistry;

    fn test_entry(id: &str, role: ModelRole, has_mmproj: bool) -> ModelEntry {
        ModelEntry {
            id: id.to_owned(),
            role,
            model_path: PathBuf::from(format!("models/{id}.gguf")),
            sha256: None,
            size_bytes: None,
            mmproj_path: has_mmproj.then(|| PathBuf::from("models/mmproj.gguf")),
            mmproj_sha256: None,
            mmproj_size_bytes: None,
            supports_thinking: false,
        }
    }

    fn test_config(context_size: u32, code_context_window: u32) -> LlmRuntimeConfig {
        LlmRuntimeConfig {
            data_dir: PathBuf::from("target/test-data"),
            llama_server_bin: None,
            llama_server_sha256: None,
            context_size,
            code_context_window,
            parallel_slots: 1,
            gpu_layers: 99,
            vlm_image_min_tokens: 256,
            cache_prompt: true,
            draft_model_path: None,
            startup_timeout_ms: 5000,
            registry: ModelRegistry {
                reasoning: Some(test_entry("qwen2.5-7b-instruct", ModelRole::Reasoning, false)),
                code: Some(test_entry("qwen2.5-coder-7b", ModelRole::Code, false)),
                vision: Some(test_entry("qwen2.5-vl-7b", ModelRole::Vision, true)),
                extra: Vec::new(),
            },
        }
    }

    #[test]
    fn build_llama_args_enables_flash_attn_kv_quant_and_caps_vision_ctx() {
        let sup = LlamaServerSupervisor::new(test_config(8192, 16384));

        let vl = sup.config().registry.vision.as_ref().unwrap();
        let vl_args = sup.build_llama_args(vl, 18080);
        assert!(vl_args.windows(2).any(|w| w == ["-fa", "on"]));
        assert!(vl_args.windows(2).any(|w| w == ["-ctk", "q8_0"]));
        assert!(vl_args.windows(2).any(|w| w == ["-ctv", "q8_0"]));
        assert!(vl_args.windows(2).any(|w| w == ["-c", "4096"]));
        assert!(vl_args.windows(2).any(|w| w == ["--image-min-tokens", "256"]));

        // Reasoning and Code keep their configured context windows.
        let r_args = sup.build_llama_args(sup.config().registry.reasoning.as_ref().unwrap(), 18081);
        assert!(r_args.windows(2).any(|w| w == ["-c", "8192"]));
        assert!(r_args.windows(2).any(|w| w == ["-fa", "on"]));
        assert!(r_args.windows(2).any(|w| w == ["-ctk", "q8_0"]));
        assert!(r_args.windows(2).any(|w| w == ["-ctv", "q8_0"]));

        let c_args = sup.build_llama_args(sup.config().registry.code.as_ref().unwrap(), 18082);
        assert!(c_args.windows(2).any(|w| w == ["-c", "16384"]));
        assert!(c_args.windows(2).any(|w| w == ["-fa", "on"]));

        // Vision never exceeds `config.context_size` when configured smaller than 4096.
        let small_sup = LlamaServerSupervisor::new(test_config(2048, 8192));
        let small_vl_args =
            small_sup.build_llama_args(small_sup.config().registry.vision.as_ref().unwrap(), 18083);
        assert!(small_vl_args.windows(2).any(|w| w == ["-c", "2048"]));
    }
}
