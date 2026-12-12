use crate::client::{CompletionOptions, CompletionResponse, OpenAiCompatClient, StreamChunk};
use crate::config::{LlmRuntimeConfig, ModelEntry, ShaCacheStore};
use crate::job::ChildProcessGuard;
use async_trait::async_trait;
use reqwest::Client;
use sovereign_types::{ChatMessage, ModelRole, Result, SovereignError};
use std::fs::OpenOptions;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidentModelInfo {
    pub model_id: String,
    pub role: ModelRole,
}

/// Abstract inference backend so the single-worker GPU queue can be tested without a GPU.
#[async_trait]
pub trait LlmBackend: Send + Sync {
    async fn ensure_loaded(&self, model: &ModelEntry) -> Result<()>;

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

/// Manages at most one resident `llama-server` child process bound to a Windows JobObject.
pub struct LlamaServerSupervisor {
    config: LlmRuntimeConfig,
    sha_cache: ShaCacheStore,
    client: OpenAiCompatClient,
    health_http: Client,
    running: Arc<Mutex<Option<RunningServer>>>,
}

impl LlamaServerSupervisor {
    pub fn new(config: LlmRuntimeConfig) -> Self {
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
            running: Arc::new(Mutex::new(None)),
        }
    }

    pub fn config(&self) -> &LlmRuntimeConfig {
        &self.config
    }

    /// Build exact §3 CLI flags for `llama-server`.
    pub fn build_llama_args(&self, model: &ModelEntry, port: u16) -> Vec<String> {
        let context_window = if model.role == ModelRole::Code {
            self.config.code_context_window
        } else {
            self.config.context_size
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

    fn verify_assets_sync(&self, model: &ModelEntry) -> Result<PathBuf> {
        let bin = self.config.llama_server_bin.as_ref().ok_or_else(|| {
            SovereignError::Unavailable(
                "llama_server_bin is not configured in sovereign.toml".into(),
            )
        })?;
        self.sha_cache
            .verify_file(bin, None, self.config.llama_server_sha256.as_deref())?;
        self.sha_cache
            .verify_file(&model.model_path, model.size_bytes, model.sha256.as_deref())?;
        if let Some(ref mmproj) = model.mmproj_path {
            self.sha_cache.verify_file(
                mmproj,
                model.mmproj_size_bytes,
                model.mmproj_sha256.as_deref(),
            )?;
        }
        if let Some(ref draft) = self.config.draft_model_path {
            self.sha_cache.verify_file(draft, None, None)?;
        }
        Ok(bin.clone())
    }

    async fn ensure_running(&self, model: &ModelEntry) -> Result<String> {
        let mut guard = self.running.lock().await;
        if let Some(ref mut active) = *guard {
            if active.entry == *model {
                let alive = active.guard.try_wait()?.is_none()
                    && probe_health(&self.health_http, &active.base_url).await;
                if alive {
                    return Ok(active.base_url.clone());
                }
            }
            tracing::info!(
                previous_model = %active.entry.id,
                next_model = %model.id,
                "stopping resident llama-server before model swap"
            );
            active.guard.shutdown();
            *guard = None;
        }

        let bin = {
            let model_clone = model.clone();
            let this_bin = self.config.llama_server_bin.clone();
            let sha = self.config.llama_server_sha256.clone();
            let cache = self.sha_cache.clone();
            let cfg_clone = self.config.clone();
            tokio::task::spawn_blocking(move || {
                let sup = LlamaServerSupervisor {
                    config: LlmRuntimeConfig {
                        llama_server_bin: this_bin,
                        llama_server_sha256: sha,
                        ..cfg_clone
                    },
                    sha_cache: cache,
                    client: OpenAiCompatClient::new().with_cache_prompt(cfg_clone.cache_prompt),
                    health_http: Client::new(),
                    running: Arc::new(Mutex::new(None)),
                };
                sup.verify_assets_sync(&model_clone)
            })
            .await
            .map_err(|e| SovereignError::Internal(format!("asset verify task failed: {e}")))??
        };

        let port = allocate_free_loopback_port()?;
        let args = self.build_llama_args(model, port);
        let log_path = self.config.data_dir.join("llama-server.log");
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

        *guard = Some(running);
        Ok(base_url)
    }
}

#[async_trait]
impl LlmBackend for LlamaServerSupervisor {
    async fn ensure_loaded(&self, model: &ModelEntry) -> Result<()> {
        let _ = self.ensure_running(model).await?;
        Ok(())
    }

    async fn complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
    ) -> Result<CompletionResponse> {
        let base_url = self.ensure_running(model).await?;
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
        let base_url = self.ensure_running(model).await?;
        self.client
            .stream_complete(&base_url, &model.id, messages, opts, tx)
            .await
    }

    async fn unload(&self) -> Result<()> {
        let mut guard = self.running.lock().await;
        if let Some(mut active) = guard.take() {
            active.guard.shutdown();
        }
        Ok(())
    }

    async fn resident_info(&self) -> Option<ResidentModelInfo> {
        let mut guard = self.running.lock().await;
        let active = guard.as_mut()?;
        if active.guard.try_wait().ok().flatten().is_some() {
            *guard = None;
            return None;
        }
        Some(ResidentModelInfo {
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
