// Copyright 2025 Paradee contributors (Apache-2.0) & MAOS Sovereign contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.
//
// Derived from Paradee-8M-v1.3 (`C:\maos-research\paradee\paradee\tts.py`,
// Apache-2.0): CPU-only ONNX Runtime synthesis (24 kHz) with local SHA-256
// verification, zero network downloads, and cpal audio playback.

//! Native pure-Rust CPU-only Paradee-8M-v1.3 TTS engine, playback gate, and outcome sanitizer.

use crate::config::{default_paradee_model_dir, VoiceConfig};
use crate::tts_g2p::ParadeeG2p;
use crate::voice::{resample_linear, verify_file_sha256};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use serde::Deserialize;
use sovereign_dive::Mode;
use sovereign_kb::ort::logging::LogLevel;
use sovereign_kb::ort::session::Session;
use sovereign_kb::ort::value::{DynValue, Tensor};
use sovereign_kb::shared_ort_environment;
use sovereign_safety::redaction::redact_sensitive_string;
use sovereign_types::{Result, SovereignError};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const PARADEE_SAMPLE_RATE: u32 = 24_000;
pub const PARADEE_MAX_PHONEMES: usize = 510;
pub const PARADEE_DRAIN_MS: u64 = 150;
pub const POST_PLAYBACK_COOLDOWN_MS: u64 = 450;
pub const BARGE_IN_DRAIN_WAIT_MS: u64 = 120;
pub const MAX_SPOKEN_CHARS: usize = 240;

/// Verified paths for a local Paradee-8M-v1.3 model directory.
#[derive(Debug, Clone)]
pub struct ParadeeBundlePaths {
    pub model_dir: PathBuf,
    pub config_json: PathBuf,
    pub paradee_int8_onnx: PathBuf,
    pub g2p_onnx: PathBuf,
    pub g2p_json_gz: PathBuf,
}

/// Fail-closed SHA-256 verification of all 4 Paradee-8M-v1.3 local bundle files.
/// Never attempts any network or Hugging Face download.
pub fn verify_paradee_bundle_files(
    model_dir: &Path,
    config_sha256: &str,
    model_sha256: &str,
    g2p_onnx_sha256: &str,
    g2p_json_sha256: &str,
) -> Result<ParadeeBundlePaths> {
    if !model_dir.is_dir() {
        return Err(SovereignError::Unavailable(format!(
            "Paradee TTS model directory not found: {}",
            model_dir.display()
        )));
    }
    let config_json = model_dir.join("config.json");
    let paradee_int8_onnx = model_dir.join("paradee_int8.onnx");
    let g2p_onnx = model_dir.join("g2p.onnx");
    let g2p_json_gz = model_dir.join("g2p.json.gz");

    verify_file_sha256(&config_json, config_sha256, "tts.config_json")?;
    verify_file_sha256(&paradee_int8_onnx, model_sha256, "tts.paradee_int8_onnx")?;
    verify_file_sha256(&g2p_onnx, g2p_onnx_sha256, "tts.g2p_onnx")?;
    verify_file_sha256(&g2p_json_gz, g2p_json_sha256, "tts.g2p_json_gz")?;

    Ok(ParadeeBundlePaths {
        model_dir: model_dir.to_path_buf(),
        config_json,
        paradee_int8_onnx,
        g2p_onnx,
        g2p_json_gz,
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct ParadeeConfigJson {
    pub sample_rate: u32,
    pub voices: Vec<String>,
    pub vocab: HashMap<String, i64>,
    #[serde(default)]
    pub languages: HashMap<String, String>,
}

/// Build `[0, ...ids, 0]` for `paradee_int8.onnx`, returning `None` if `0` valid vocab IDs match
/// or if the chunk contains no spoken alphanumeric/phoneme characters (e.g. pure punctuation `"..."`, `"!!!"`)
/// so callers never feed empty or punctuation-only tensors into `paradee_int8.onnx`.
pub fn build_paradee_input_ids(vocab: &HashMap<String, i64>, phonemes: &str) -> Option<Vec<i64>> {
    let mut inner = Vec::with_capacity(phonemes.chars().count().min(PARADEE_MAX_PHONEMES));
    let mut has_spoken_phoneme = false;
    let mut buf = [0u8; 4];
    for ch in phonemes.chars() {
        if inner.len() >= PARADEE_MAX_PHONEMES {
            break;
        }
        let key = ch.encode_utf8(&mut buf);
        if let Some(&id) = vocab.get(key) {
            if ch.is_alphanumeric() {
                has_spoken_phoneme = true;
            }
            inner.push(id);
        }
    }
    if inner.is_empty() || !has_spoken_phoneme {
        return None;
    }
    let mut ids = Vec::with_capacity(inner.len() + 2);
    ids.push(0);
    ids.extend(inner);
    ids.push(0);
    Some(ids)
}

/// Abstract neural waveform backend for `paradee_int8.onnx` (CPU ORT in production, stub in tests).
pub trait ParadeeWaveformBackend: Send + Sync {
    fn synthesize_ids(&self, input_ids: &[i64], speed: f32, voice_idx: i64) -> Result<Vec<f32>>;
}

struct OrtParadeeWaveform {
    session: Mutex<Session>,
    multi_voice: bool,
}

impl OrtParadeeWaveform {
    fn load(onnx_path: &Path, threads: u32, multi_voice: bool) -> Result<Self> {
        let env = shared_ort_environment()?;
        let session = Session::builder(env)
            .map_err(|e| SovereignError::Unavailable(format!("ORT paradee builder: {e}")))?
            .with_log_level(LogLevel::Error)
            .map_err(|e| SovereignError::Unavailable(format!("ORT paradee log level: {e}")))?
            .with_intra_threads(threads.clamp(1, 8) as usize)
            .map_err(|e| SovereignError::Unavailable(format!("ORT paradee threads: {e}")))?
            .commit_from_file(onnx_path)
            .map_err(|e| {
                SovereignError::Unavailable(format!(
                    "failed loading Paradee ONNX '{}': {e}",
                    onnx_path.display()
                ))
            })?;
        Ok(Self {
            session: Mutex::new(session),
            multi_voice,
        })
    }
}

impl ParadeeWaveformBackend for OrtParadeeWaveform {
    fn synthesize_ids(&self, input_ids: &[i64], speed: f32, voice_idx: i64) -> Result<Vec<f32>> {
        let seq_len = input_ids.len();
        let ids_t = Tensor::from_array(([1usize, seq_len], input_ids.to_vec()))
            .map_err(|e| SovereignError::Internal(format!("ORT paradee input_ids: {e}")))?;
        let speed_t = Tensor::from_array(([1usize], vec![speed]))
            .map_err(|e| SovereignError::Internal(format!("ORT paradee speed: {e}")))?;

        let mut feed: Vec<(Cow<'static, str>, DynValue)> = Vec::with_capacity(3);
        feed.push((Cow::Borrowed("input_ids"), ids_t.into_dyn()));
        feed.push((Cow::Borrowed("speed"), speed_t.into_dyn()));
        if self.multi_voice {
            let voice_t = Tensor::from_array(([1usize], vec![voice_idx]))
                .map_err(|e| SovereignError::Internal(format!("ORT paradee voice: {e}")))?;
            feed.push((Cow::Borrowed("voice"), voice_t.into_dyn()));
        }

        let mut session = self
            .session
            .lock()
            .map_err(|_| SovereignError::Internal("Paradee session mutex poisoned".to_owned()))?;
        let outputs = session
            .run(feed)
            .map_err(|e| SovereignError::Internal(format!("ORT paradee run failed: {e}")))?;
        let wave_val = outputs.get("waveform").ok_or_else(|| {
            SovereignError::Internal("Paradee ONNX missing 'waveform' output".to_owned())
        })?;
        let (_shape, data) = wave_val
            .try_extract_tensor::<f32>()
            .map_err(|e| SovereignError::Internal(format!("ORT paradee waveform extract: {e}")))?;

        let samples: Vec<f32> = data
            .iter()
            .copied()
            .map(|s| if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 })
            .collect();
        Ok(samples)
    }
}

/// CPU-only Paradee-8M-v1.3 synthesizer (G2P + acoustic model).
pub struct ParadeeSynthesizer {
    config: ParadeeConfigJson,
    g2p: Option<ParadeeG2p>,
    waveform: Box<dyn ParadeeWaveformBackend>,
}

impl ParadeeSynthesizer {
    /// Verify SHA-256 checksums for all 4 local model files and load CPU-only ORT sessions.
    pub fn load(cfg: &VoiceConfig) -> Result<Self> {
        let model_dir = cfg
            .tts_model_dir
            .clone()
            .unwrap_or_else(default_paradee_model_dir);
        let paths = verify_paradee_bundle_files(
            &model_dir,
            &cfg.tts_config_sha256,
            &cfg.tts_model_sha256,
            &cfg.tts_g2p_onnx_sha256,
            &cfg.tts_g2p_json_sha256,
        )?;

        let cfg_raw = std::fs::read_to_string(&paths.config_json).map_err(|e| {
            SovereignError::Unavailable(format!(
                "failed reading Paradee config.json '{}': {e}",
                paths.config_json.display()
            ))
        })?;
        let parsed_cfg: ParadeeConfigJson = serde_json::from_str(&cfg_raw).map_err(|e| {
            SovereignError::InvalidInput(format!(
                "invalid Paradee config.json '{}': {e}",
                paths.config_json.display()
            ))
        })?;
        if !parsed_cfg.voices.iter().any(|v| v == &cfg.tts_voice) {
            return Err(SovereignError::InvalidInput(format!(
                "configured tts_voice '{}' not present in Paradee config.json",
                cfg.tts_voice
            )));
        }

        let threads = cfg.tts_threads.clamp(1, 8);
        let g2p = ParadeeG2p::load(&paths.g2p_json_gz, &paths.g2p_onnx, threads)?;
        let multi_voice = parsed_cfg.voices.len() > 1;
        let waveform = OrtParadeeWaveform::load(&paths.paradee_int8_onnx, threads, multi_voice)?;

        tracing::info!(
            target: "sovereign::tts",
            model_dir = %paths.model_dir.display(),
            voice = %cfg.tts_voice,
            sample_rate = parsed_cfg.sample_rate,
            threads,
            "loaded CPU Paradee-8M-v1.3 TTS engine"
        );

        Ok(Self {
            config: parsed_cfg,
            g2p: Some(g2p),
            waveform: Box::new(waveform),
        })
    }

    /// Construct with a custom waveform backend (for unit testing without ONNX files on disk).
    pub fn with_backends(
        config: ParadeeConfigJson,
        g2p: Option<ParadeeG2p>,
        waveform: Box<dyn ParadeeWaveformBackend>,
    ) -> Self {
        Self {
            config,
            g2p,
            waveform,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        if self.config.sample_rate == 0 {
            PARADEE_SAMPLE_RATE
        } else {
            self.config.sample_rate
        }
    }

    pub fn voice_index_and_lang(&self, voice: &str) -> Result<(i64, String)> {
        let idx = self
            .config
            .voices
            .iter()
            .position(|v| v == voice)
            .ok_or_else(|| {
                SovereignError::InvalidInput(format!("unknown Paradee voice '{voice}'"))
            })?;
        let lang = self
            .config
            .languages
            .get(voice)
            .cloned()
            .unwrap_or_else(|| match voice.chars().next() {
                Some('b') => "en-gb".to_owned(),
                Some('h') => "hi".to_owned(),
                Some('f') => "fr-fr".to_owned(),
                Some('e') => "es".to_owned(),
                _ => "en-us".to_owned(),
            });
        Ok((idx as i64, lang))
    }

    /// Synthesize 24 kHz mono `f32` audio from already-computed phonemes.
    /// Skips invoking `paradee_int8.onnx` if 0 valid vocab IDs are produced.
    pub fn synthesize_phonemes(&self, phonemes: &str, voice: &str, speed: f32) -> Result<Vec<f32>> {
        let (voice_idx, _) = self.voice_index_and_lang(voice)?;
        let Some(input_ids) = build_paradee_input_ids(&self.config.vocab, phonemes) else {
            return Ok(Vec::new());
        };
        let clamped_speed = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        self.waveform
            .synthesize_ids(&input_ids, clamped_speed, voice_idx)
    }

    /// Synthesize 24 kHz mono `f32` audio from plain text on CPU.
    pub fn synthesize_text(&self, text: &str, voice: &str, speed: f32) -> Result<Vec<f32>> {
        let Some(ref g2p) = self.g2p else {
            return Err(SovereignError::Unavailable(
                "Paradee G2P engine not initialized".to_owned(),
            ));
        };
        let (voice_idx, lang) = self.voice_index_and_lang(voice)?;
        let clamped_speed = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        let chunks = g2p.phonemize_chunks(text, &lang)?;
        let mut all_samples = Vec::new();
        for chunk in chunks {
            let Some(input_ids) = build_paradee_input_ids(&self.config.vocab, &chunk) else {
                continue;
            };
            let part = self
                .waveform
                .synthesize_ids(&input_ids, clamped_speed, voice_idx)?;
            all_samples.extend_from_slice(&part);
        }
        Ok(all_samples)
    }
}

/// Shared acoustic gate coordinating TTS playback and push-to-talk microphone capture
/// so Whisper never self-transcribes MAOS's own spoken output.
#[derive(Debug)]
pub struct VoiceSpeechGate {
    origin: Instant,
    test_clock_offset_ms: AtomicU64,
    is_speaking: AtomicBool,
    cooldown_until_ms: AtomicU64,
    cancel_generation: AtomicU64,
    /// Serializes state writers (`begin_speaking`, `finish_speaking`, `request_barge_in`)
    /// while keeping `is_muted()` / `is_speaking()` lock-free for `cpal` callbacks.
    write_lock: Mutex<()>,
}

impl Default for VoiceSpeechGate {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceSpeechGate {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            test_clock_offset_ms: AtomicU64::new(0),
            is_speaking: AtomicBool::new(false),
            cooldown_until_ms: AtomicU64::new(0),
            cancel_generation: AtomicU64::new(0),
            write_lock: Mutex::new(()),
        }
    }

    /// Monotonic milliseconds starting at `1` so `cooldown_until_ms == 0` is never muted.
    pub fn now_ms(&self) -> u64 {
        let elapsed = self.origin.elapsed().as_millis() as u64;
        let offset = self.test_clock_offset_ms.load(Ordering::Acquire);
        1u64.saturating_add(elapsed).saturating_add(offset)
    }

    pub fn is_speaking(&self) -> bool {
        self.is_speaking.load(Ordering::Acquire)
    }

    pub fn cancel_generation(&self) -> u64 {
        self.cancel_generation.load(Ordering::Acquire)
    }

    pub fn cooldown_until_ms(&self) -> u64 {
        self.cooldown_until_ms.load(Ordering::Acquire)
    }

    /// Returns `true` when TTS is actively speaking OR within the post-playback acoustic cooldown.
    pub fn is_muted(&self) -> bool {
        if self.is_speaking.load(Ordering::Acquire) {
            return true;
        }
        let until = self.cooldown_until_ms.load(Ordering::Acquire);
        until > 0 && self.now_ms() < until
    }

    /// Begin a spoken utterance and return an RAII [`SpeakingGuard`].
    pub fn begin_speaking(self: &Arc<Self>, cooldown_ms: u64) -> SpeakingGuard {
        let _lock = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let generation = self.cancel_generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.is_speaking.store(true, Ordering::Release);
        SpeakingGuard {
            gate: Arc::clone(self),
            generation,
            cooldown_ms,
            finished: false,
        }
    }

    fn finish_speaking(&self, generation: u64, cooldown_ms: u64) {
        let _lock = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancel_generation.load(Ordering::Acquire) == generation
            && self.is_speaking.load(Ordering::Acquire)
        {
            self.is_speaking.store(false, Ordering::Release);
            let until = if cooldown_ms > 0 {
                self.now_ms().saturating_add(cooldown_ms)
            } else {
                0
            };
            self.cooldown_until_ms.store(until, Ordering::Release);
        }
    }

    /// Immediately cancel active TTS playback and clear both `is_speaking` and
    /// `cooldown_until_ms = 0` so a new push-to-talk capture is never muted by an
    /// older winding-down utterance.
    pub fn request_barge_in(&self) -> u64 {
        let _lock = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let generation = self.cancel_generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.is_speaking.store(false, Ordering::Release);
        self.cooldown_until_ms.store(0, Ordering::Release);
        generation
    }

    #[cfg(test)]
    pub(crate) fn advance_test_clock_ms(&self, ms: u64) {
        self.test_clock_offset_ms.fetch_add(ms, Ordering::AcqRel);
    }
}

/// RAII guard ensuring `is_speaking` is cleared even on panic or audio-device error,
/// and cooldown is armed only if this utterance was not superseded or barged in.
#[derive(Debug)]
pub struct SpeakingGuard {
    gate: Arc<VoiceSpeechGate>,
    generation: u64,
    cooldown_ms: u64,
    finished: bool,
}

impl SpeakingGuard {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn finish(mut self) {
        self.finished = true;
        self.gate.finish_speaking(self.generation, self.cooldown_ms);
    }
}

impl Drop for SpeakingGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.gate.finish_speaking(self.generation, self.cooldown_ms);
        }
    }
}

/// Non-blocking TTS speaker abstraction (`speak` returns immediately).
pub trait TtsSpeaker: Send + Sync {
    fn speak(&self, text: String);
    fn stop(&self);
    fn voice(&self) -> &str;
}

#[derive(Default)]
struct WorkerQueueState {
    pending: Option<(u64, String)>,
    shutdown: bool,
}

/// Non-blocking Paradee TTS worker backed by a dedicated playback thread.
/// Latest `speak()` requests supersede stale queued items without blocking callers.
pub struct ParadeeTtsSpeaker {
    voice: String,
    speech_gate: Arc<VoiceSpeechGate>,
    request_seq: Arc<AtomicU64>,
    queue: Arc<(Mutex<WorkerQueueState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl ParadeeTtsSpeaker {
    pub fn new(
        synth: Arc<ParadeeSynthesizer>,
        speech_gate: Arc<VoiceSpeechGate>,
        voice: impl Into<String>,
        speed: f32,
    ) -> Result<Self> {
        let voice = voice.into();
        let clamped_speed = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        let queue = Arc::new((Mutex::new(WorkerQueueState::default()), Condvar::new()));
        let request_seq = Arc::new(AtomicU64::new(0));

        let q_clone = Arc::clone(&queue);
        let gate_clone = Arc::clone(&speech_gate);
        let seq_clone = Arc::clone(&request_seq);
        let voice_clone = voice.clone();

        let join = std::thread::Builder::new()
            .name("maos-paradee-tts".to_owned())
            .spawn(move || {
                tts_worker_loop(
                    synth,
                    gate_clone,
                    q_clone,
                    seq_clone,
                    voice_clone,
                    clamped_speed,
                );
            })
            .map_err(|e| SovereignError::Internal(format!("spawn Paradee TTS thread: {e}")))?;

        Ok(Self {
            voice,
            speech_gate,
            request_seq,
            queue,
            worker: Mutex::new(Some(join)),
        })
    }

    pub fn speech_gate(&self) -> &Arc<VoiceSpeechGate> {
        &self.speech_gate
    }
}

impl TtsSpeaker for ParadeeTtsSpeaker {
    fn speak(&self, text: String) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let seq = self.request_seq.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut guard) = self.queue.0.lock() {
            if !guard.shutdown {
                guard.pending = Some((seq, trimmed.to_owned()));
                self.queue.1.notify_one();
            }
        }
    }

    fn stop(&self) {
        self.request_seq.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.queue.0.lock() {
            guard.pending = None;
        }
        self.speech_gate.request_barge_in();
    }

    fn voice(&self) -> &str {
        &self.voice
    }
}

impl Drop for ParadeeTtsSpeaker {
    fn drop(&mut self) {
        self.request_seq.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.queue.0.lock() {
            guard.shutdown = true;
            guard.pending = None;
            self.queue.1.notify_all();
        }
        self.speech_gate.request_barge_in();
        if let Ok(mut w) = self.worker.lock() {
            if let Some(handle) = w.take() {
                let _ = handle.join();
            }
        }
    }
}

fn tts_worker_loop(
    synth: Arc<ParadeeSynthesizer>,
    gate: Arc<VoiceSpeechGate>,
    queue: Arc<(Mutex<WorkerQueueState>, Condvar)>,
    request_seq: Arc<AtomicU64>,
    voice: String,
    speed: f32,
) {
    loop {
        let job = {
            let Ok(mut state) = queue.0.lock() else {
                return;
            };
            while state.pending.is_none() && !state.shutdown {
                let Ok(next) = queue.1.wait(state) else {
                    return;
                };
                state = next;
            }
            if state.shutdown {
                return;
            }
            state.pending.take()
        };

        let Some((seq, text)) = job else {
            continue;
        };

        let barge_before = gate.cancel_generation();
        let samples = match synth.synthesize_text(&text, &voice, speed) {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!(target: "sovereign::tts", error = %err, "Paradee TTS synthesis failed");
                continue;
            }
        };
        if samples.is_empty() {
            continue;
        }
        if request_seq.load(Ordering::Acquire) != seq || gate.cancel_generation() != barge_before {
            continue;
        }

        let guard = gate.begin_speaking(POST_PLAYBACK_COOLDOWN_MS);
        let play_gen = guard.generation();
        if let Err(err) = play_pcm_via_cpal(
            &samples,
            synth.sample_rate(),
            &gate,
            play_gen,
            &request_seq,
            seq,
        ) {
            tracing::warn!(target: "sovereign::tts", error = %err, "Paradee TTS playback failed");
        }
        guard.finish();
    }
}

/// Upmix mono PCM to interleaved multi-channel PCM.
pub fn upmix_mono_to_channels(mono: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return mono.to_vec();
    }
    let mut out = Vec::with_capacity(mono.len() * channels);
    for &sample in mono {
        for _ in 0..channels {
            out.push(sample);
        }
    }
    out
}

fn play_pcm_via_cpal(
    samples_mono: &[f32],
    src_rate: u32,
    gate: &VoiceSpeechGate,
    play_gen: u64,
    request_seq: &AtomicU64,
    expected_seq: u64,
) -> Result<()> {
    if samples_mono.is_empty() {
        return Ok(());
    }
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or_else(|| {
        SovereignError::Unavailable("audio output unavailable: no default output device".to_owned())
    })?;
    let supported = device.default_output_config().map_err(|e| {
        SovereignError::Unavailable(format!("audio output config unavailable: {e}"))
    })?;
    let sample_format = supported.sample_format();
    let stream_cfg: StreamConfig = supported.into();
    let dst_rate = stream_cfg.sample_rate.0.max(1);
    let channels = usize::from(stream_cfg.channels).max(1);

    let resampled = resample_linear(samples_mono, src_rate, dst_rate);
    let interleaved = Arc::new(upmix_mono_to_channels(&resampled, channels));
    let cursor = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(AtomicBool::new(false));
    let aborted = Arc::new(AtomicBool::new(false));

    let err_cb = |err: cpal::StreamError| {
        tracing::warn!(target: "sovereign::tts", error = %err, "cpal output stream error");
    };

    let data_f32 = Arc::clone(&interleaved);
    let cursor_cb = Arc::clone(&cursor);
    let done_cb = Arc::clone(&done);
    let aborted_cb = Arc::clone(&aborted);

    let stream = match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            &stream_cfg,
            move |out: &mut [f32], _| {
                if aborted_cb.load(Ordering::Acquire) {
                    out.fill(0.0);
                    done_cb.store(true, Ordering::Release);
                    return;
                }
                let start = cursor_cb.load(Ordering::Acquire);
                let avail = data_f32.len().saturating_sub(start);
                let to_copy = avail.min(out.len());
                if to_copy > 0 {
                    out[..to_copy].copy_from_slice(&data_f32[start..start + to_copy]);
                }
                if to_copy < out.len() {
                    out[to_copy..].fill(0.0);
                    done_cb.store(true, Ordering::Release);
                }
                cursor_cb.store(start + to_copy, Ordering::Release);
            },
            err_cb,
            None,
        ),
        SampleFormat::I16 => {
            let data = Arc::clone(&interleaved);
            let cur = Arc::clone(&cursor);
            let d_flag = Arc::clone(&done);
            let a_flag = Arc::clone(&aborted);
            device.build_output_stream(
                &stream_cfg,
                move |out: &mut [i16], _| {
                    if a_flag.load(Ordering::Acquire) {
                        out.fill(0);
                        d_flag.store(true, Ordering::Release);
                        return;
                    }
                    let start = cur.load(Ordering::Acquire);
                    let avail = data.len().saturating_sub(start);
                    let to_copy = avail.min(out.len());
                    for (dst, &src) in out[..to_copy]
                        .iter_mut()
                        .zip(&data[start..start + to_copy])
                    {
                        *dst = (src.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                    }
                    if to_copy < out.len() {
                        out[to_copy..].fill(0);
                        d_flag.store(true, Ordering::Release);
                    }
                    cur.store(start + to_copy, Ordering::Release);
                },
                err_cb,
                None,
            )
        }
        SampleFormat::U16 => {
            let data = Arc::clone(&interleaved);
            let cur = Arc::clone(&cursor);
            let d_flag = Arc::clone(&done);
            let a_flag = Arc::clone(&aborted);
            device.build_output_stream(
                &stream_cfg,
                move |out: &mut [u16], _| {
                    if a_flag.load(Ordering::Acquire) {
                        out.fill(32_768);
                        d_flag.store(true, Ordering::Release);
                        return;
                    }
                    let start = cur.load(Ordering::Acquire);
                    let avail = data.len().saturating_sub(start);
                    let to_copy = avail.min(out.len());
                    for (dst, &src) in out[..to_copy]
                        .iter_mut()
                        .zip(&data[start..start + to_copy])
                    {
                        let scaled = (src.clamp(-1.0, 1.0) * 32_767.0 + 32_768.0).round();
                        *dst = scaled.clamp(0.0, u16::MAX as f32) as u16;
                    }
                    if to_copy < out.len() {
                        out[to_copy..].fill(32_768);
                        d_flag.store(true, Ordering::Release);
                    }
                    cur.store(start + to_copy, Ordering::Release);
                },
                err_cb,
                None,
            )
        }
        other => {
            return Err(SovereignError::Unavailable(format!(
                "audio output unsupported sample format {other:?}"
            )));
        }
    }
    .map_err(|e| SovereignError::Unavailable(format!("failed opening audio output stream: {e}")))?;

    stream
        .play()
        .map_err(|e| SovereignError::Unavailable(format!("failed starting audio output: {e}")))?;

    let mut barged_in = false;
    let max_wait = Duration::from_secs(30);
    let started = Instant::now();
    while !done.load(Ordering::Acquire) && started.elapsed() < max_wait {
        if gate.cancel_generation() != play_gen
            || request_seq.load(Ordering::Acquire) != expected_seq
        {
            aborted.store(true, Ordering::Release);
            barged_in = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    if !barged_in && gate.cancel_generation() == play_gen {
        std::thread::sleep(Duration::from_millis(PARADEE_DRAIN_MS));
    }
    let _ = stream.pause();
    drop(stream);
    Ok(())
}

/// Build a safe, non-leaky structural spoken fallback phrase for any Dive outcome.
pub fn structural_spoken_fallback(
    status: &str,
    mode: Mode,
    verify_reason: Option<&str>,
    target_app: Option<&str>,
) -> String {
    match status {
        "done" => {
            if matches!(mode, Mode::DryRun) {
                "Dry run preview ready. Nothing was changed.".to_owned()
            } else if let Some(app) = sanitize_target_app_label(target_app) {
                format!("Finished in {app}.")
            } else {
                "Task complete.".to_owned()
            }
        }
        "done_unverified" => "Finished, though I could not confirm it on screen.".to_owned(),
        "stopped" => {
            let timed_out = verify_reason.is_some_and(|r| {
                let lower = r.to_ascii_lowercase();
                lower.contains("timeout")
                    || lower.contains("timed out")
                    || lower.contains("expired")
            });
            if timed_out {
                "Run approval timed out.".to_owned()
            } else {
                "Stopped.".to_owned()
            }
        }
        "could_not" | "stuck" => "Could not finish.".to_owned(),
        "timeout" => "Timed out.".to_owned(),
        _ => "Task complete.".to_owned(),
    }
}

fn sanitize_target_app_label(target_app: Option<&str>) -> Option<String> {
    let raw = target_app?.trim();
    if raw.is_empty() {
        return None;
    }
    let stripped = raw
        .strip_suffix(".exe")
        .or_else(|| raw.strip_suffix(".EXE"))
        .unwrap_or(raw)
        .trim();
    if stripped.is_empty() || stripped.len() > 64 {
        return None;
    }
    if contains_secret_or_redacted(stripped) || contains_url(stripped) {
        return None;
    }
    let clean: String = stripped
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Sanitize a Dive outcome for spoken TTS output.
///
/// Fail-closed invariants:
/// - If `had_typed_input` is true, `model_summary` is NEVER spoken.
/// - Any echoed `typed_inputs` substring, quoted literal (`>= 3` chars), secret,
///   `[REDACTED]` marker, PEM/Bearer/Basic token, long hex/base64 token (`>= 20` chars),
///   or `redacted_count > 0` replaces the utterance with the safe structural fallback.
/// - Strips markdown/backticks/URLs and clamps cleanly to `<= 240` chars.
pub fn sanitize_spoken_outcome(
    status: &str,
    mode: Mode,
    model_summary: Option<&str>,
    verify_reason: Option<&str>,
    target_app: Option<&str>,
    had_typed_input: bool,
    typed_inputs: &[String],
) -> String {
    let fallback = structural_spoken_fallback(status, mode, verify_reason, target_app);

    if had_typed_input || status != "done" || matches!(mode, Mode::DryRun) {
        return fallback;
    }

    let Some(raw_summary) = model_summary.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };

    let lower = raw_summary.to_ascii_lowercase();
    for typed in typed_inputs {
        let t = typed.trim();
        if !t.is_empty() && lower.contains(&t.to_ascii_lowercase()) {
            return fallback;
        }
    }

    if contains_quoted_literal(raw_summary) {
        return fallback;
    }

    let redacted = redact_sensitive_string(raw_summary);
    if redacted.redacted_count > 0 {
        return fallback;
    }

    if contains_secret_or_redacted(raw_summary) {
        return fallback;
    }

    let stripped = strip_markdown_and_urls(raw_summary);
    if stripped.is_empty() || contains_secret_or_redacted(&stripped) || contains_url(&stripped) {
        return fallback;
    }

    clamp_spoken_chars(&stripped, MAX_SPOKEN_CHARS)
}

fn contains_quoted_literal(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    while i < n {
        let ch = chars[i];
        match ch {
            '"' | '“' | '`' => {
                let close_match = if ch == '“' { '”' } else { ch };
                let mut j = i + 1;
                while j < n {
                    if chars[j] == close_match || (ch == '"' && chars[j] == '”') {
                        if j - (i + 1) >= 3 {
                            return true;
                        }
                        break;
                    }
                    j += 1;
                }
                i = if j < n { j + 1 } else { i + 1 };
            }
            '\'' | '‘' => {
                // Only treat single quote as opening quote when NOT preceded by alphanumeric
                // (so contractions/possessives like `It's` or `user's` do not trigger).
                let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
                if !prev_alnum {
                    let mut j = i + 1;
                    while j < n {
                        let is_close = chars[j] == '\'' || chars[j] == '’';
                        let next_alnum = j + 1 < n && chars[j + 1].is_alphanumeric();
                        if is_close && !next_alnum {
                            if j - (i + 1) >= 3 {
                                return true;
                            }
                            break;
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    false
}

fn contains_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["http://", "https://", "ftp://", "file://", "ws://", "wss://"]
        .iter()
        .any(|p| lower.contains(p))
}

fn has_auth_scheme_keyword(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    for scheme in [b"bearer".as_slice(), b"basic".as_slice()] {
        let mut idx = 0usize;
        while idx + scheme.len() < bytes.len() {
            if let Some(rel) = lower[idx..].find(std::str::from_utf8(scheme).unwrap_or("")) {
                let pos = idx + rel;
                let prev_alnum = pos > 0 && bytes[pos - 1].is_ascii_alphanumeric();
                let next_idx = pos + scheme.len();
                if !prev_alnum && next_idx < bytes.len() && bytes[next_idx].is_ascii_whitespace() {
                    return true;
                }
                idx = pos + 1;
            } else {
                break;
            }
        }
    }
    false
}

fn contains_secret_or_redacted(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("[redacted")
        || lower.contains("-----begin ")
        || lower.contains("private key")
        || has_auth_scheme_keyword(&lower)
    {
        return true;
    }

    const SENSITIVE_TERMS: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "secret",
        "api_key",
        "apikey",
        "access_token",
        "auth_token",
        "daemon_token",
        "private_key",
        "secret_key",
        "token",
        "credential",
        "sk-",
        "akia",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "aiza",
        "key-",
    ];
    for term in SENSITIVE_TERMS {
        if lower.contains(term) {
            return true;
        }
    }

    const SECRET_FILENAMES: &[&str] = &[
        ".env",
        ".pem",
        ".p12",
        ".pfx",
        "id_rsa",
        "id_ed25519",
        "credentials.json",
        "secrets.toml",
        ".netrc",
        ".npmrc",
        ".pypirc",
    ];
    for fname in SECRET_FILENAMES {
        if lower.contains(fname) {
            return true;
        }
    }

    // Long opaque hex/base64/token strings (`>= 20` non-space chars).
    for raw_tok in text.split_whitespace() {
        let tok = raw_tok.trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '(' | ')' | '<' | '>'));
        if tok.len() >= 20 && !tok.contains("://") {
            let is_hex = tok.bytes().all(|b| b.is_ascii_hexdigit());
            let is_token_charset = tok
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'));
            let has_digit_or_sym = tok
                .bytes()
                .any(|b| b.is_ascii_digit() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'));
            if is_hex || (is_token_charset && has_digit_or_sym) {
                return true;
            }
        }
    }
    false
}

fn strip_markdown_and_urls(text: &str) -> String {
    // 1. Convert markdown links `[label](url)` -> `label`, supporting nested parens inside `(url)`.
    let mut no_links = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(close_br) = chars[i + 1..].iter().position(|&c| c == ']') {
                let label_end = i + 1 + close_br;
                if label_end + 1 < chars.len() && chars[label_end + 1] == '(' {
                    let mut depth = 1usize;
                    let mut j = label_end + 2;
                    while j < chars.len() && depth > 0 {
                        match chars[j] {
                            '(' => depth += 1,
                            ')' => depth -= 1,
                            _ => {}
                        }
                        j += 1;
                    }
                    if depth == 0 {
                        let label: String = chars[i + 1..label_end].iter().collect();
                        no_links.push_str(&label);
                        i = j;
                        continue;
                    }
                }
            }
        }
        no_links.push(chars[i]);
        i += 1;
    }

    // 2. Drop URLs (including wrapped/prefixed forms like `(https://...)`, `<https://...>`,
    // `url:https://...`) and markdown formatting chars (`*`, `_`, `` ` ``, `#`).
    let mut words = Vec::new();
    for raw in no_links.split_whitespace() {
        if contains_url(raw) {
            continue;
        }
        let cleaned: String = raw
            .chars()
            .filter(|&c| !matches!(c, '*' | '_' | '`' | '#'))
            .collect();
        let trimmed = cleaned.trim();
        if !trimmed.is_empty() {
            words.push(trimmed.to_owned());
        }
    }
    words.join(" ")
}

fn clamp_spoken_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(max_chars).collect();
    if let Some(idx) = prefix.rfind(['.', '!', '?']) {
        if idx > 20 {
            return prefix[..=idx].trim().to_owned();
        }
    }
    if let Some(idx) = prefix.rfind(' ') {
        if idx > 0 {
            return prefix[..idx].trim_end().to_owned();
        }
    }
    prefix
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        PARADEE_CONFIG_SHA256, PARADEE_G2P_JSON_GZ_SHA256, PARADEE_G2P_ONNX_SHA256,
        PARADEE_INT8_ONNX_SHA256,
    };
    use std::sync::atomic::AtomicUsize;

    struct CountingWaveformBackend {
        calls: Arc<AtomicUsize>,
    }

    impl CountingWaveformBackend {
        fn new(calls: Arc<AtomicUsize>) -> Self {
            Self { calls }
        }
    }

    impl ParadeeWaveformBackend for CountingWaveformBackend {
        fn synthesize_ids(&self, _input_ids: &[i64], _speed: f32, _voice_idx: i64) -> Result<Vec<f32>> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            Ok(vec![0.1, -0.1, 0.2])
        }
    }

    fn test_paradee_config() -> ParadeeConfigJson {
        let mut vocab = HashMap::new();
        vocab.insert(".".to_owned(), 4);
        vocab.insert("!".to_owned(), 5);
        vocab.insert(" ".to_owned(), 16);
        vocab.insert("h".to_owned(), 50);
        vocab.insert("ˈ".to_owned(), 156);
        vocab.insert("ɛ".to_owned(), 86);
        vocab.insert("l".to_owned(), 54);
        vocab.insert("O".to_owned(), 31);
        let mut languages = HashMap::new();
        languages.insert("af_heart".to_owned(), "en-us".to_owned());
        ParadeeConfigJson {
            sample_rate: 24_000,
            voices: vec!["af_heart".to_owned()],
            vocab,
            languages,
        }
    }

    #[test]
    fn bundle_sha256_verification_fails_closed_on_missing_or_mismatched_files() {
        let dir = std::env::temp_dir().join(format!("maos_tts_sha_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        // Missing files -> Unavailable.
        let err = verify_paradee_bundle_files(&dir, "aa", "bb", "cc", "dd").unwrap_err();
        assert!(matches!(err, SovereignError::Unavailable(_)), "err={err}");

        let f_cfg = dir.join("config.json");
        let f_mod = dir.join("paradee_int8.onnx");
        let f_g2p = dir.join("g2p.onnx");
        let f_gz = dir.join("g2p.json.gz");
        std::fs::write(&f_cfg, b"cfg").unwrap();
        std::fs::write(&f_mod, b"mod").unwrap();
        std::fs::write(&f_g2p, b"g2p").unwrap();
        std::fs::write(&f_gz, b"gz").unwrap();

        let s_cfg = sovereign_llm::compute_file_sha256_chunked(&f_cfg).unwrap();
        let s_mod = sovereign_llm::compute_file_sha256_chunked(&f_mod).unwrap();
        let s_g2p = sovereign_llm::compute_file_sha256_chunked(&f_g2p).unwrap();
        let s_gz = sovereign_llm::compute_file_sha256_chunked(&f_gz).unwrap();

        verify_paradee_bundle_files(&dir, &s_cfg, &s_mod, &s_g2p, &s_gz).unwrap();

        // Mismatched hash -> PolicyDenied.
        let err_bad =
            verify_paradee_bundle_files(&dir, &s_cfg, "deadbeef", &s_g2p, &s_gz).unwrap_err();
        assert!(matches!(err_bad, SovereignError::PolicyDenied(_)), "err={err_bad}");

        // Empty hash -> PolicyDenied.
        let err_empty = verify_paradee_bundle_files(&dir, &s_cfg, "", &s_g2p, &s_gz).unwrap_err();
        assert!(matches!(err_empty, SovereignError::PolicyDenied(_)), "err={err_empty}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_phoneme_ids_skip_paradee_model_invocation() {
        let calls = Arc::new(AtomicUsize::new(0));
        let synth = ParadeeSynthesizer::with_backends(
            test_paradee_config(),
            None,
            Box::new(CountingWaveformBackend::new(Arc::clone(&calls))),
        );
        // Only characters absent from vocab -> 0 valid IDs -> must NOT invoke backend.
        let out = synth.synthesize_phonemes("¿¡@#$%", "af_heart", 1.0).unwrap();
        assert!(out.is_empty());
        assert!(build_paradee_input_ids(&synth.config.vocab, "¿¡").is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Pure punctuation/whitespace present in vocab -> still 0 spoken phoneme chars -> skip.
        let punct = synth.synthesize_phonemes("... !!!  ", "af_heart", 1.0).unwrap();
        assert!(punct.is_empty());
        assert!(build_paradee_input_ids(&synth.config.vocab, "... !!!").is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Valid phonemes -> invokes backend once.
        let out2 = synth.synthesize_phonemes("hˈɛlO", "af_heart", 1.0).unwrap();
        assert_eq!(out2, vec![0.1, -0.1, 0.2]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn voice_speech_gate_raii_drop_generation_and_barge_in_behave_safely() {
        let gate = Arc::new(VoiceSpeechGate::new());
        assert!(!gate.is_speaking());
        assert!(!gate.is_muted());

        // Normal speaking -> muted while active -> exact 450ms cooldown boundary -> unmuted after cooldown.
        {
            let _guard = gate.begin_speaking(450);
            assert!(gate.is_speaking());
            assert!(gate.is_muted());
        }
        assert!(!gate.is_speaking());
        assert!(gate.is_muted(), "must remain muted during 450ms cooldown");
        gate.advance_test_clock_ms(440);
        assert!(gate.is_muted(), "must remain muted before 450ms elapses");
        gate.advance_test_clock_ms(11);
        assert!(!gate.is_muted(), "must unmute once 450ms cooldown expires");

        // Panic safety: RAII Drop clears is_speaking even when unwinding.
        let gate_panic = Arc::clone(&gate);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = gate_panic.begin_speaking(450);
            assert!(gate_panic.is_speaking());
            panic!("simulated cpal failure");
        }));
        assert!(res.is_err());
        assert!(!gate.is_speaking());

        // Clear cooldown before testing barge-in.
        gate.advance_test_clock_ms(500);
        assert!(!gate.is_muted());

        // Barge-in clears BOTH is_speaking AND cooldown_until_ms = 0, and prevents stale
        // guard drop from re-arming cooldown.
        let stale_guard = gate.begin_speaking(450);
        assert!(gate.is_muted());
        gate.request_barge_in();
        assert!(!gate.is_speaking());
        assert_eq!(gate.cooldown_until_ms(), 0);
        assert!(!gate.is_muted());
        drop(stale_guard);
        assert!(!gate.is_speaking());
        assert_eq!(gate.cooldown_until_ms(), 0);
        assert!(!gate.is_muted(), "stale guard drop must not re-arm cooldown after barge-in");

        // Stale guard from generation 1 must not clear generation 2's is_speaking.
        let g1 = gate.begin_speaking(450);
        let g2 = gate.begin_speaking(450);
        assert!(gate.is_speaking());
        drop(g1);
        assert!(gate.is_speaking(), "stale guard must not clear newer utterance");
        g2.finish();
        assert!(!gate.is_speaking());
    }

    #[test]
    fn voice_speech_gate_multithreaded_barge_in_stress_leaves_clean_state() {
        let gate = Arc::new(VoiceSpeechGate::new());
        let mut handles = Vec::new();
        for t in 0..4 {
            let g = Arc::clone(&gate);
            handles.push(std::thread::spawn(move || {
                for i in 0..100 {
                    let guard = g.begin_speaking(450);
                    if (t + i) % 3 == 0 {
                        g.request_barge_in();
                    }
                    if i % 5 == 0 {
                        guard.finish();
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        gate.request_barge_in();
        assert!(!gate.is_speaking());
        assert_eq!(gate.cooldown_until_ms(), 0);
        assert!(!gate.is_muted());
    }

    #[test]
    fn sanitize_spoken_outcome_never_speaks_typed_text_quotes_or_secrets() {
        // Typed input flag blocks model_summary completely.
        assert_eq!(
            sanitize_spoken_outcome(
                "done",
                Mode::Drive,
                Some("Typed notes in Notepad."),
                None,
                Some("Notepad.exe"),
                true,
                &[],
            ),
            "Finished in Notepad."
        );

        // Echoed typed_inputs substring blocks model_summary.
        assert_eq!(
            sanitize_spoken_outcome(
                "done",
                Mode::Drive,
                Some("Entered hello world in the editor."),
                None,
                Some("Notepad"),
                false,
                &["hello world".to_owned()],
            ),
            "Finished in Notepad."
        );

        // Quoted literal >= 3 chars blocks model_summary.
        assert_eq!(
            sanitize_spoken_outcome(
                "done",
                Mode::Drive,
                Some("Saved \"quarterly report\" to Documents."),
                None,
                Some("Notepad"),
                false,
                &[],
            ),
            "Finished in Notepad."
        );
        assert_eq!(
            sanitize_spoken_outcome(
                "done",
                Mode::Drive,
                Some("Typed 'alpha beta' in field."),
                None,
                Some("Notepad"),
                false,
                &[],
            ),
            "Finished in Notepad."
        );

        // Contractions/possessives MUST NOT trigger quoted literal rejection.
        assert_eq!(
            sanitize_spoken_outcome(
                "done",
                Mode::Drive,
                Some("It's saved in user's Documents folder."),
                None,
                Some("Notepad"),
                false,
                &[],
            ),
            "It's saved in user's Documents folder."
        );

        // Secrets & redact_sensitive_string (redacted_count > 0) block model_summary.
        for leaky in [
            "Used key sk-proj-1234567890abcdef12345678.",
            "Header Bearer my_secret_token_1234567890 worked.",
            "Header Bearer\tmy_secret_token_1234567890 worked.",
            "Header Basic\tdXNlcjpwYXNzd29yZA== worked.",
            "Pushed ghp_1234567890abcdefghijklmnopqrstuvwx to git.",
            "Bot xoxb-123456789012-1234567890123-abcdefghij worked.",
            "GitLab glpat-1234567890abcdefghij worked.",
            "Generic key-1234567890abcdef worked.",
            "Google AIzaSyDummyKeyValue1234567890123 worked.",
            "Opaque abcd-efgh-ijkl-mnop-qrst-uvwx leaked.",
            "Value is [REDACTED] in Settings.",
            "Updated password field successfully.",
            "Copied token 0123456789abcdef01234567.",
            "Opened .env file.",
        ] {
            assert_eq!(
                sanitize_spoken_outcome(
                    "done",
                    Mode::Drive,
                    Some(leaky),
                    None,
                    Some("App"),
                    false,
                    &[],
                ),
                "Finished in App.",
                "secret summary leaked: {leaky}"
            );
        }

        // DryRun, done_unverified, stopped/timeout fallbacks.
        assert_eq!(
            sanitize_spoken_outcome("done", Mode::DryRun, Some("Ignored"), None, None, false, &[]),
            "Dry run preview ready. Nothing was changed."
        );
        assert_eq!(
            sanitize_spoken_outcome("done_unverified", Mode::Drive, Some("Done"), None, None, false, &[]),
            "Finished, though I could not confirm it on screen."
        );
        assert_eq!(
            sanitize_spoken_outcome("stopped", Mode::Drive, None, Some("approval_timeout"), None, false, &[]),
            "Run approval timed out."
        );
        assert_eq!(
            sanitize_spoken_outcome("could_not", Mode::Drive, None, None, None, false, &[]),
            "Could not finish."
        );

        // Strips markdown (including nested parens) & wrapped/prefixed URLs and clamps <= 240 chars.
        let wrapped_urls = sanitize_spoken_outcome(
            "done",
            Mode::Drive,
            Some("**Saved** [report](https://example.com/a(b)) at (https://example.com) <https://a.test> url:https://b.test done."),
            None,
            Some("Notepad"),
            false,
            &[],
        );
        assert_eq!(wrapped_urls, "Saved report at done.");

        let long_summary = format!(
            "**Saved** [file](https://example.com/a/b) and visited http://127.0.0.1:7341 {}.",
            "word ".repeat(60)
        );
        let sanitized = sanitize_spoken_outcome(
            "done",
            Mode::Drive,
            Some(&long_summary),
            None,
            Some("Notepad"),
            false,
            &[],
        );
        assert!(!sanitized.contains("https://"));
        assert!(!sanitized.contains("http://"));
        assert!(!sanitized.contains("**"));
        assert!(sanitized.chars().count() <= MAX_SPOKEN_CHARS);

        // Mixed-case typed input echo must still be blocked even if had_typed_input were false.
        assert_eq!(
            sanitize_spoken_outcome(
                "done",
                Mode::Drive,
                Some("Entered MySecretValue in Notepad."),
                None,
                Some("Notepad"),
                false,
                &["mysecretvalue".to_owned()],
            ),
            "Finished in Notepad."
        );
    }

    #[test]
    fn paradee_synthesizer_rejects_invalid_voice_clamps_nan_speed_and_handles_empty_text() {
        struct RecordingWaveform {
            seen_speeds: Mutex<Vec<f32>>,
        }
        impl ParadeeWaveformBackend for RecordingWaveform {
            fn synthesize_ids(
                &self,
                _input_ids: &[i64],
                speed: f32,
                _voice_idx: i64,
            ) -> Result<Vec<f32>> {
                self.seen_speeds.lock().unwrap().push(speed);
                Ok(vec![0.1, -0.1])
            }
        }

        let rec = Arc::new(RecordingWaveform {
            seen_speeds: Mutex::new(Vec::new()),
        });
        struct ArcWaveform(Arc<RecordingWaveform>);
        impl ParadeeWaveformBackend for ArcWaveform {
            fn synthesize_ids(&self, ids: &[i64], speed: f32, voice_idx: i64) -> Result<Vec<f32>> {
                self.0.synthesize_ids(ids, speed, voice_idx)
            }
        }

        let synth = ParadeeSynthesizer::with_backends(
            test_paradee_config(),
            None,
            Box::new(ArcWaveform(Arc::clone(&rec))),
        );

        let err = synth
            .synthesize_phonemes("hˈɛlO", "invalid_voice", 1.0)
            .unwrap_err();
        assert!(matches!(err, SovereignError::InvalidInput(_)), "err={err}");

        assert!(synth.synthesize_phonemes("   \t\n ", "af_heart", 1.0).unwrap().is_empty());
        assert!(!synth.synthesize_phonemes("hˈɛlO", "af_heart", f32::NAN).unwrap().is_empty());
        assert!(!synth.synthesize_phonemes("hˈɛlO", "af_heart", 0.1).unwrap().is_empty());
        assert!(!synth.synthesize_phonemes("hˈɛlO", "af_heart", 9.0).unwrap().is_empty());

        let speeds = rec.seen_speeds.lock().unwrap().clone();
        assert_eq!(speeds, vec![1.0, 0.5, 2.0]);
    }

    #[test]
    #[ignore = "requires local Paradee-8M-v1.3 ONNX bundle at %LOCALAPPDATA%\\MAOS-Sovereign\\models\\paradee-8m-v1.3"]
    fn live_paradee_cpu_synthesis_produces_finite_24khz_audio() {
        let model_dir = default_paradee_model_dir();
        let cfg = VoiceConfig {
            tts_enabled: true,
            tts_model_dir: Some(model_dir),
            tts_voice: "af_heart".to_owned(),
            tts_speed: 1.0,
            tts_threads: 1,
            tts_config_sha256: PARADEE_CONFIG_SHA256.to_owned(),
            tts_model_sha256: PARADEE_INT8_ONNX_SHA256.to_owned(),
            tts_g2p_onnx_sha256: PARADEE_G2P_ONNX_SHA256.to_owned(),
            tts_g2p_json_sha256: PARADEE_G2P_JSON_GZ_SHA256.to_owned(),
            ..VoiceConfig::default()
        };
        let synth = ParadeeSynthesizer::load(&cfg).unwrap();
        let audio = synth
            .synthesize_text("Finished in Notepad. It's 100% done.", "af_heart", 1.0)
            .unwrap();
        assert!(audio.len() > 2_400, "expected >= 100ms of 24kHz audio, got {}", audio.len());
        assert!(audio.iter().all(|s| s.is_finite()));
        let rms = (audio.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>()
            / audio.len() as f64)
            .sqrt();
        assert!(rms > 1e-4, "synthesized waveform is silent: rms={rms}");
    }
}
