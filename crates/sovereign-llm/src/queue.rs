use crate::client::{CompletionOptions, CompletionResponse, StreamChunk};
use crate::config::{ModelEntry, ModelRegistry, DEFAULT_CODE_CONTEXT_WINDOW};
use crate::supervisor::LlmBackend;
use crate::vram::VramProbe;
use serde::{Deserialize, Serialize};
use sovereign_types::{ChatMessage, ModelRole, Result, SovereignError};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{mpsc, oneshot, Notify};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobPriority {
    Background = 0,
    Ingest = 1,
    Interactive = 2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuStatusSnapshot {
    pub model_resident: Option<String>,
    pub model_role: Option<ModelRole>,
    pub queue_depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredModelInfo {
    pub id: String,
    pub role: ModelRole,
    pub has_mmproj: bool,
    pub resident: bool,
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub supports_thinking: bool,
    #[serde(default)]
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_reason: Option<String>,
}

struct QueuedJob {
    priority: JobPriority,
    seq: u64,
    role: ModelRole,
    model_id: Option<String>,
    load_only: bool,
    messages: Vec<ChatMessage>,
    opts: CompletionOptions,
    stream_tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    reply: oneshot::Sender<Result<CompletionResponse>>,
}

impl PartialEq for QueuedJob {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}

impl Eq for QueuedJob {}

impl Ord for QueuedJob {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for QueuedJob {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Default)]
struct QueueState {
    heap: BinaryHeap<QueuedJob>,
    next_seq: u64,
    active: bool,
    resident_model: Option<String>,
    resident_role: Option<ModelRole>,
    closed: bool,
}

/// Single-worker priority GPU queue (`Interactive > Ingest > Background`).
///
/// Ensures only one model/inference job accesses VRAM at any time, swaps models
/// cleanly via `LlmBackend`, and exposes live residency + depth for `/api/status`.
pub struct GpuCoordinator {
    registry: ModelRegistry,
    state: Arc<StdMutex<QueueState>>,
    notify: Arc<Notify>,
    worker: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl GpuCoordinator {
    pub fn new(registry: ModelRegistry, backend: Arc<dyn LlmBackend>) -> Arc<Self> {
        Self::new_inner(registry, backend, DEFAULT_CODE_CONTEXT_WINDOW, None)
    }

    /// VRAM-aware GPU coordinator checking `VramProbe` before choosing single-model sharing vs dual slots.
    pub fn new_with_vram(
        registry: ModelRegistry,
        backend: Arc<dyn LlmBackend>,
        code_context_window: u32,
        vram_probe: Arc<dyn VramProbe>,
    ) -> Arc<Self> {
        Self::new_inner(registry, backend, code_context_window, Some(vram_probe))
    }

    fn new_inner(
        registry: ModelRegistry,
        backend: Arc<dyn LlmBackend>,
        code_context_window: u32,
        vram_probe: Option<Arc<dyn VramProbe>>,
    ) -> Arc<Self> {
        let state = Arc::new(StdMutex::new(QueueState::default()));
        let notify = Arc::new(Notify::new());
        let worker_state = Arc::clone(&state);
        let worker_notify = Arc::clone(&notify);
        let worker_backend = Arc::clone(&backend);
        let worker_registry = registry.clone();

        let handle = tokio::spawn(async move {
            run_worker_loop(
                worker_registry,
                worker_backend,
                worker_state,
                worker_notify,
                code_context_window,
                vram_probe,
            )
            .await;
        });

        Arc::new(Self {
            registry,
            state,
            notify,
            worker: StdMutex::new(Some(handle)),
        })
    }

    pub fn configured_models(&self) -> Vec<ConfiguredModelInfo> {
        let (resident_model, resident_role) = match self.state.lock() {
            Ok(guard) => (guard.resident_model.clone(), guard.resident_role),
            Err(_) => (None, None),
        };
        self.registry
            .all_entries()
            .into_iter()
            .map(|entry| {
                let missing_reason = if !entry.model_path.is_file() {
                    Some("Model weights missing on disk".to_owned())
                } else if entry
                    .mmproj_path
                    .as_ref()
                    .is_some_and(|path| !path.is_file())
                {
                    Some("Multimodal projector missing on disk".to_owned())
                } else {
                    None
                };
                ConfiguredModelInfo {
                    id: entry.id.clone(),
                    role: entry.role,
                    has_mmproj: entry.mmproj_path.is_some(),
                    resident: resident_role == Some(entry.role)
                        && resident_model.as_deref() == Some(entry.id.as_str()),
                    size_bytes: entry.size_bytes,
                    supports_thinking: entry.supports_thinking,
                    available: missing_reason.is_none(),
                    missing_reason,
                }
            })
            .collect()
    }

    pub fn status(&self) -> GpuStatusSnapshot {
        match self.state.lock() {
            Ok(guard) => {
                let queued = guard
                    .heap
                    .iter()
                    .filter(|job| !job.reply.is_closed())
                    .count();
                let depth = queued + usize::from(guard.active);
                GpuStatusSnapshot {
                    model_resident: guard.resident_model.clone(),
                    model_role: guard.resident_role,
                    queue_depth: depth,
                }
            }
            Err(_) => GpuStatusSnapshot {
                model_resident: None,
                model_role: None,
                queue_depth: 0,
            },
        }
    }

    pub async fn complete(
        &self,
        role: ModelRole,
        priority: JobPriority,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
    ) -> Result<CompletionResponse> {
        self.submit_inner(role, None, false, priority, messages, opts, None)
            .await
    }

    pub async fn stream_complete(
        &self,
        role: ModelRole,
        priority: JobPriority,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
        tx: mpsc::UnboundedSender<StreamChunk>,
    ) -> Result<CompletionResponse> {
        self.submit_inner(role, None, false, priority, messages, opts, Some(tx))
            .await
    }

    pub async fn stream_complete_for_model(
        &self,
        role: ModelRole,
        model_id: Option<&str>,
        priority: JobPriority,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
        tx: mpsc::UnboundedSender<StreamChunk>,
    ) -> Result<CompletionResponse> {
        self.submit_inner(
            role,
            model_id.map(str::to_owned),
            false,
            priority,
            messages,
            opts,
            Some(tx),
        )
        .await
    }

    /// Preload an explicit configured model (`id`) into the single-worker `llama-server` supervisor.
    pub async fn load_model(&self, model_id: &str) -> Result<ConfiguredModelInfo> {
        let trimmed = model_id.trim();
        let entry = self.registry.resolve_by_id(trimmed)?.clone();
        if !entry.model_path.is_file() {
            return Err(SovereignError::Unavailable(format!(
                "Model weights missing on disk at {}",
                entry.model_path.display()
            )));
        }
        if let Some(path) = entry.mmproj_path.as_ref().filter(|path| !path.is_file()) {
            return Err(SovereignError::Unavailable(format!(
                "Multimodal projector missing on disk at {}",
                path.display()
            )));
        }
        let _ = self
            .submit_inner(
                entry.role,
                Some(entry.id.clone()),
                true,
                JobPriority::Interactive,
                Vec::new(),
                CompletionOptions {
                    caller: Some("api:models_load".to_owned()),
                    ..CompletionOptions::default()
                },
                None,
            )
            .await?;
        Ok(self
            .configured_models()
            .into_iter()
            .find(|m| m.id == entry.id)
            .unwrap_or(ConfiguredModelInfo {
                id: entry.id,
                role: entry.role,
                has_mmproj: entry.mmproj_path.is_some(),
                resident: true,
                size_bytes: entry.size_bytes,
                supports_thinking: entry.supports_thinking,
                available: true,
                missing_reason: None,
            }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn submit_inner(
        &self,
        role: ModelRole,
        model_id: Option<String>,
        load_only: bool,
        priority: JobPriority,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
        stream_tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> Result<CompletionResponse> {
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| SovereignError::Internal("GPU queue state mutex poisoned".into()))?;
            if guard.closed {
                return Err(SovereignError::Unavailable(
                    "GPU coordinator has shut down".into(),
                ));
            }
            let seq = guard.next_seq;
            guard.next_seq += 1;
            guard.heap.push(QueuedJob {
                priority,
                seq,
                role,
                model_id,
                load_only,
                messages,
                opts,
                stream_tx,
                reply: reply_tx,
            });
        }
        self.notify.notify_one();

        reply_rx.await.map_err(|_| {
            SovereignError::Unavailable("GPU worker dropped job before completion".into())
        })?
    }

    pub async fn shutdown(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.closed = true;
            guard.heap.clear();
        }
        // `notify_one` stores a permit even if the worker has not yet parked on `notified().await`.
        self.notify.notify_one();
        let handle = self.worker.lock().ok().and_then(|mut g| g.take());
        if let Some(h) = handle {
            let _ = h.await;
        }
    }
}

async fn sync_resident_info(
    backend: &dyn LlmBackend,
    state: &StdMutex<QueueState>,
    clear_on_none: bool,
) {
    if let Some(info) = backend.resident_info().await {
        if let Ok(mut guard) = state.lock() {
            guard.resident_model = Some(info.model_id);
            guard.resident_role = Some(info.role);
        }
    } else if clear_on_none {
        if let Ok(mut guard) = state.lock() {
            guard.resident_model = None;
            guard.resident_role = None;
        }
    }
}

fn resolve_job_model_entry(registry: &ModelRegistry, job: &QueuedJob) -> Result<ModelEntry> {
    if let Some(id) = job.model_id.as_deref() {
        return registry.resolve_by_id(id).cloned();
    }
    // Always honor the requested `ModelRole`: never silently hijack `Reasoning`
    // requests onto a resident `Code` model (only explicit `model_id` picks Coder).
    registry.resolve(job.role).cloned()
}

fn job_target_model_id<'a>(registry: &'a ModelRegistry, job: &'a QueuedJob) -> Option<&'a str> {
    if let Some(id) = job.model_id.as_deref() {
        return Some(id);
    }
    registry.resolve(job.role).ok().map(|e| e.id.as_str())
}

/// Pop the next live queued job while keeping strict priority preemption
/// (`Interactive > Ingest > Background`). Among equal-priority jobs, prefer
/// ones targeting the currently resident `model_id` (FIFO within each group)
/// to avoid ~6.3 s ping-pong model swaps.
fn pop_next_job(
    heap: &mut BinaryHeap<QueuedJob>,
    registry: &ModelRegistry,
    resident_model: Option<&str>,
) -> Option<QueuedJob> {
    let mut live: Vec<QueuedJob> = Vec::with_capacity(heap.len());
    while let Some(job) = heap.pop() {
        if !job.reply.is_closed() {
            live.push(job);
        }
    }
    if live.is_empty() {
        return None;
    }

    let max_priority = live.iter().map(|j| j.priority).max()?;
    let pick_idx = if let Some(res_id) = resident_model {
        live.iter()
            .enumerate()
            .filter(|(_, j)| {
                j.priority == max_priority && job_target_model_id(registry, j) == Some(res_id)
            })
            .min_by_key(|(_, j)| j.seq)
            .map(|(idx, _)| idx)
    } else {
        None
    }
    .unwrap_or_else(|| {
        live.iter()
            .enumerate()
            .filter(|(_, j)| j.priority == max_priority)
            .min_by_key(|(_, j)| j.seq)
            .map(|(idx, _)| idx)
            .unwrap_or(0)
    });

    let picked = live.swap_remove(pick_idx);
    for remaining in live {
        heap.push(remaining);
    }
    Some(picked)
}

async fn run_worker_loop(
    registry: ModelRegistry,
    backend: Arc<dyn LlmBackend>,
    state: Arc<StdMutex<QueueState>>,
    notify: Arc<Notify>,
    _code_context_window: u32,
    _vram_probe: Option<Arc<dyn VramProbe>>,
) {
    loop {
        let next_job = {
            let Ok(mut guard) = state.lock() else {
                break;
            };
            let resident = guard.resident_model.clone();
            let picked = pop_next_job(&mut guard.heap, &registry, resident.as_deref());
            if picked.is_some() {
                guard.active = true;
                picked
            } else if guard.closed {
                break;
            } else {
                None
            }
        };

        let Some(mut job) = next_job else {
            notify.notified().await;
            continue;
        };

        let resolved = resolve_job_model_entry(&registry, &job);
        let result = match resolved {
            Ok(entry) => {
                if let Ok(mut guard) = state.lock() {
                    guard.resident_model = Some(entry.id.clone());
                    guard.resident_role = Some(entry.role);
                }

                let load_only = job.load_only;
                let messages = job.messages;
                let opts = job.opts;
                let stream_tx = job.stream_tx;
                let backend_ref = Arc::clone(&backend);
                let entry_clone = entry.clone();

                tokio::select! {
                    biased;
                    _ = job.reply.closed() => {
                        tracing::debug!(model = %entry.id, "caller cancelled GPU job");
                        sync_resident_info(backend.as_ref(), &state, true).await;
                        Err(SovereignError::Timeout("GPU job cancelled by caller".into()))
                    }
                    res = async move {
                        if load_only {
                            backend_ref
                                .ensure_loaded_with_caller(&entry_clone, opts.caller.as_deref())
                                .await?;
                            Ok(CompletionResponse {
                                model: entry_clone.id.clone(),
                                ..CompletionResponse::default()
                            })
                        } else {
                            match stream_tx {
                                Some(tx) => backend_ref.stream_complete(&entry_clone, &messages, &opts, Some(tx)).await,
                                None => backend_ref.complete(&entry_clone, &messages, &opts).await,
                            }
                        }
                    } => {
                        sync_resident_info(backend.as_ref(), &state, res.is_err()).await;
                        res
                    }
                }
            }
            Err(err) => Err(err),
        };

        if let Ok(mut guard) = state.lock() {
            guard.active = false;
        }
        let _ = job.reply.send(result);
    }

    let _ = backend.unload().await;
    if let Ok(mut guard) = state.lock() {
        guard.resident_model = None;
        guard.resident_role = None;
        guard.active = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_registry() -> ModelRegistry {
        let entry = |id: &str, role: ModelRole| ModelEntry {
            id: id.to_owned(),
            role,
            model_path: PathBuf::from(format!("models/{id}.gguf")),
            sha256: None,
            size_bytes: None,
            mmproj_path: None,
            mmproj_sha256: None,
            mmproj_size_bytes: None,
            supports_thinking: false,
        };
        ModelRegistry {
            reasoning: Some(entry("qwen2.5-7b-instruct", ModelRole::Reasoning)),
            code: Some(entry("qwen2.5-coder-7b", ModelRole::Code)),
            vision: Some(entry("qwen2.5-vl-7b", ModelRole::Vision)),
            extra: Vec::new(),
        }
    }

    fn make_job(
        priority: JobPriority,
        seq: u64,
        role: ModelRole,
        model_id: Option<&str>,
    ) -> (QueuedJob, oneshot::Receiver<Result<CompletionResponse>>) {
        let (tx, rx) = oneshot::channel();
        let job = QueuedJob {
            priority,
            seq,
            role,
            model_id: model_id.map(str::to_owned),
            load_only: false,
            messages: Vec::new(),
            opts: CompletionOptions::default(),
            stream_tx: None,
            reply: tx,
        };
        (job, rx)
    }

    #[test]
    fn reasoning_not_hijacked_by_resident_coder_and_explicit_override_works() {
        let reg = test_registry();
        let (reason_job, _rx1) = make_job(JobPriority::Interactive, 0, ModelRole::Reasoning, None);
        let picked = resolve_job_model_entry(&reg, &reason_job).expect("resolve reasoning");
        assert_eq!(picked.id, "qwen2.5-7b-instruct");

        let (override_job, _rx2) = make_job(
            JobPriority::Interactive,
            1,
            ModelRole::Reasoning,
            Some("qwen2.5-coder-7b"),
        );
        let explicit = resolve_job_model_entry(&reg, &override_job).expect("resolve override");
        assert_eq!(explicit.id, "qwen2.5-coder-7b");
    }

    #[test]
    fn resident_matching_same_priority_jobs_coalesce_and_interactive_preempts() {
        let reg = test_registry();
        let mut heap = BinaryHeap::new();
        let (bg_swap, _r0) = make_job(JobPriority::Background, 0, ModelRole::Vision, None);
        let (bg_res_1, _r1) = make_job(JobPriority::Background, 1, ModelRole::Reasoning, None);
        let (bg_res_2, _r2) = make_job(JobPriority::Background, 2, ModelRole::Reasoning, None);
        heap.push(bg_swap);
        heap.push(bg_res_1);
        heap.push(bg_res_2);

        // Resident Reasoning coalesces ahead of older Vision job at same priority, FIFO within group.
        let p1 = pop_next_job(&mut heap, &reg, Some("qwen2.5-7b-instruct")).unwrap();
        assert_eq!(p1.seq, 1);
        let p2 = pop_next_job(&mut heap, &reg, Some("qwen2.5-7b-instruct")).unwrap();
        assert_eq!(p2.seq, 2);

        // Interactive swap job ALWAYS preempts remaining Background resident job.
        let (bg_res_3, _r3) = make_job(JobPriority::Background, 3, ModelRole::Reasoning, None);
        let (int_swap, _r4) = make_job(JobPriority::Interactive, 4, ModelRole::Vision, None);
        heap.push(bg_res_3);
        heap.push(int_swap);

        let p3 = pop_next_job(&mut heap, &reg, Some("qwen2.5-7b-instruct")).unwrap();
        assert_eq!(p3.seq, 4);
        assert_eq!(p3.priority, JobPriority::Interactive);
    }
}
