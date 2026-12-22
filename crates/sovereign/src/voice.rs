//! Push-to-talk local voice capture and Whisper ONNX transcription (DV-06).
//!
//! - Captures audio via `cpal` on demand (push-to-talk only: no VAD, no wake word).
//! - Downmixes and resamples to 16 kHz mono with deliberate gain staging for quiet mics.
//! - Transcribes on CPU via ONNX Runtime (`sovereign_kb::shared_ort_environment`),
//!   verifying model SHA-256 at startup before enabling capture.
//! - Emits `dive_caption` events matching `docs/dive/CONTRACTS.md` §3 (`engine = "whisper"`).

use crate::config::VoiceConfig;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sovereign_kb::ort::logging::LogLevel;
use sovereign_kb::ort::session::Session;
use sovereign_kb::ort::value::{DynValue, Tensor};
use sovereign_kb::shared_ort_environment;
use sovereign_llm::compute_file_sha256_chunked;
use sovereign_types::{Result, SovereignError};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

pub const WHISPER_SAMPLE_RATE: u32 = 16_000;
pub const WHISPER_N_FFT: usize = 400;
pub const WHISPER_N_FREQS: usize = WHISPER_N_FFT / 2 + 1; // 201
pub const WHISPER_HOP_LENGTH: usize = 160;
pub const WHISPER_N_MELS: usize = 80;
pub const WHISPER_CHUNK_SAMPLES: usize = 480_000; // 30 s @ 16 kHz
pub const WHISPER_MAX_FRAMES: usize = 3_000;
const MAX_DECODE_TOKENS: usize = 128;
/// Reject sub-250 ms taps so accidental clicks never run Whisper or trigger hallucinated commands.
const MIN_VOICE_SAMPLES: usize = (WHISPER_SAMPLE_RATE as usize) / 4;
/// Minimum post-gain-stage RMS required to run Whisper (real quiet speech stages to >= 0.04).
const MIN_WHISPER_RMS: f32 = 0.0015;

fn pcm_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Detect common Whisper `base.en` silence/ambient hallucinations (such as lone `"you"`
/// or `"[BLANK_AUDIO]"`) so they never overwrite user text or fire accidental Dive runs.
pub fn is_silence_hallucination(text: &str, audio_ms: u64, rms: f32) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lowered = trimmed.to_ascii_lowercase();
    if matches!(
        lowered.as_str(),
        "[blank_audio]"
            | "(blank audio)"
            | "[silence]"
            | "(silence)"
            | "[music]"
            | "(music)"
            | "[inaudible]"
            | "(inaudible)"
            | "[no audio]"
    ) {
        return true;
    }
    let norm: String = lowered
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c.is_whitespace() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if norm.is_empty() {
        return true;
    }
    // Lone "you" is Whisper base.en's dominant hallucination on silence/breath/short taps.
    if norm == "you" {
        return true;
    }
    // Short/quiet phantom outro phrases.
    if (audio_ms < 2_500 || rms < 0.025)
        && matches!(
            norm.as_str(),
            "thank you"
                | "thank you for watching"
                | "thanks for watching"
                | "bye"
                | "okay"
                | "ok"
                | "blank audio"
                | "silence"
        )
    {
        return true;
    }
    false
}

/// Gain-staging parameters tuned for very quiet laptop microphones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GainStageConfig {
    pub target_rms: f32,
    pub max_gain: f32,
    pub peak_limit: f32,
    pub noise_gate_rms: f32,
}

impl Default for GainStageConfig {
    fn default() -> Self {
        Self {
            target_rms: 0.06,
            max_gain: 16.0,
            peak_limit: 0.85,
            noise_gate_rms: 0.0005,
        }
    }
}

/// SSE payload for `dive_caption` (`docs/dive/CONTRACTS.md` §3).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiveCaptionEvent {
    pub session_id: String,
    pub text: String,
    pub is_final: bool,
    pub engine: String,
    pub confidence: Option<f32>,
    pub ts: String,
}

impl DiveCaptionEvent {
    pub fn new(
        session_id: impl Into<String>,
        text: impl Into<String>,
        is_final: bool,
        engine: impl Into<String>,
        confidence: Option<f32>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            text: text.into(),
            is_final,
            engine: engine.into(),
            confidence,
            ts: sovereign_agent::ring::now_utc_rfc3339(),
        }
    }
}

/// Result of a single push-to-talk transcription.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptResult {
    pub text: String,
    pub audio_ms: u64,
    pub elapsed_ms: u64,
    pub rtf: f64,
    pub tokens: Vec<i64>,
}

/// Response payload matching `POST /api/dive/voice/stop` (`CONTRACTS.md` §4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VoiceStopResponse {
    pub session_id: String,
    pub final_text: String,
    pub rtf: f64,
    pub duration_ms: u64,
    pub cancelled: bool,
}

/// Resolved Whisper ONNX asset bundle on disk.
#[derive(Debug, Clone)]
pub struct WhisperModelPaths {
    pub encoder_onnx: PathBuf,
    pub decoder_onnx: PathBuf,
    pub tokenizer_json: PathBuf,
    pub generation_config_json: Option<PathBuf>,
}

/// Verify `path` matches `expected_sha256` (case-insensitive hex).
pub fn verify_file_sha256(path: &Path, expected_sha256: &str, label: &str) -> Result<()> {
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if expected.is_empty() {
        return Err(SovereignError::PolicyDenied(format!(
            "{label} requires a non-empty sha256"
        )));
    }
    if !path.is_file() {
        return Err(SovereignError::Unavailable(format!(
            "{label} file not found: {}",
            path.display()
        )));
    }
    let actual = compute_file_sha256_chunked(path).map_err(|e| {
        SovereignError::Unavailable(format!(
            "failed hashing {label} '{}': {e}",
            path.display()
        ))
    })?;
    if actual != expected {
        return Err(SovereignError::PolicyDenied(format!(
            "{label} sha256 mismatch: expected {expected}, got {actual}"
        )));
    }
    Ok(())
}

/// Resolve and SHA-256 verify the configured Whisper ONNX bundle files.
///
/// Accepts `[voice].model_path` as either:
/// - a directory containing `onnx/encoder_model.onnx` (or `encoder_model.onnx`),
///   `onnx/decoder_model_merged.onnx` (or `decoder_model_merged.onnx`),
///   `tokenizer.json`, and optional `generation_config.json`; or
/// - the encoder ONNX file itself, resolving sibling/parent assets automatically.
pub fn resolve_and_verify_model_paths(cfg: &VoiceConfig) -> Result<WhisperModelPaths> {
    let Some(ref configured) = cfg.model_path else {
        return Err(SovereignError::Unavailable(
            "[voice].model_path is not configured".to_owned(),
        ));
    };

    let (base_dir, onnx_dir, encoder_onnx) = if configured.is_dir() {
        let onnx_sub = configured.join("onnx");
        let enc = if onnx_sub.join("encoder_model.onnx").is_file() {
            onnx_sub.join("encoder_model.onnx")
        } else {
            configured.join("encoder_model.onnx")
        };
        let od = if enc.parent().is_some() {
            enc.parent().unwrap().to_path_buf()
        } else {
            configured.clone()
        };
        (configured.clone(), od, enc)
    } else {
        let parent = configured
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let root = if parent
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("onnx"))
        {
            parent.parent().map(Path::to_path_buf).unwrap_or_else(|| parent.clone())
        } else {
            parent.clone()
        };
        (root, parent, configured.clone())
    };

    let decoder_onnx = cfg.decoder_path.clone().unwrap_or_else(|| {
        let p = onnx_dir.join("decoder_model_merged.onnx");
        if p.is_file() {
            p
        } else {
            base_dir.join("decoder_model_merged.onnx")
        }
    });
    let tokenizer_json = cfg.tokenizer_path.clone().unwrap_or_else(|| {
        let p = base_dir.join("tokenizer.json");
        if p.is_file() {
            p
        } else {
            onnx_dir.join("tokenizer.json")
        }
    });
    let gen_cfg_candidate = base_dir.join("generation_config.json");
    let generation_config_json = if gen_cfg_candidate.is_file() {
        Some(gen_cfg_candidate)
    } else {
        None
    };

    if let Some(ref sha) = cfg.model_sha256 {
        verify_file_sha256(&encoder_onnx, sha, "voice.model_path")?;
    } else if !encoder_onnx.is_file() {
        return Err(SovereignError::Unavailable(format!(
            "voice encoder model not found: {}",
            encoder_onnx.display()
        )));
    }
    if let Some(ref sha) = cfg.decoder_sha256 {
        verify_file_sha256(&decoder_onnx, sha, "voice.decoder_path")?;
    } else if !decoder_onnx.is_file() {
        return Err(SovereignError::Unavailable(format!(
            "voice decoder model not found: {}",
            decoder_onnx.display()
        )));
    }
    if let Some(ref sha) = cfg.tokenizer_sha256 {
        verify_file_sha256(&tokenizer_json, sha, "voice.tokenizer_path")?;
    } else if !tokenizer_json.is_file() {
        return Err(SovereignError::Unavailable(format!(
            "voice tokenizer not found: {}",
            tokenizer_json.display()
        )));
    }

    Ok(WhisperModelPaths {
        encoder_onnx,
        decoder_onnx,
        tokenizer_json,
        generation_config_json,
    })
}

/// Downmix interleaved multi-channel PCM into mono.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 || interleaved.is_empty() {
        return interleaved.to_vec();
    }
    let frames = interleaved.len() / channels;
    let inv = 1.0 / channels as f32;
    let mut out = Vec::with_capacity(frames);
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        out.push(sum * inv);
    }
    out
}

/// Linearly resample mono audio from `src_rate` to `dst_rate`.
pub fn resample_linear(samples: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if samples.is_empty() || src_rate == 0 || dst_rate == 0 || src_rate == dst_rate {
        return samples.to_vec();
    }
    if samples.len() == 1 {
        return samples.to_vec();
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((samples.len() as f64) * (dst_rate as f64) / (src_rate as f64))
        .round()
        .max(1.0) as usize;
    let last = samples.len() - 1;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(last);
        let frac = (pos - idx as f64) as f32;
        let next = (idx + 1).min(last);
        out.push(samples[idx] + (samples[next] - samples[idx]) * frac);
    }
    out
}

/// Apply DC removal and deliberate, peak-limited gain staging for quiet microphones.
pub fn gain_stage_pcm(samples: &[f32], cfg: GainStageConfig) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mean = samples.iter().copied().map(f64::from).sum::<f64>() / samples.len() as f64;
    let mean_f32 = mean as f32;
    let mut centered: Vec<f32> = samples.iter().map(|&s| s - mean_f32).collect();
    let sum_sq = centered
        .iter()
        .map(|&s| f64::from(s) * f64::from(s))
        .sum::<f64>();
    let rms = (sum_sq / centered.len() as f64).sqrt() as f32;
    if rms < cfg.noise_gate_rms || rms <= f32::EPSILON {
        return centered;
    }
    let peak = centered.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    let mut gain = (cfg.target_rms / rms).min(cfg.max_gain);
    if peak > f32::EPSILON && peak * gain > cfg.peak_limit {
        gain = cfg.peak_limit / peak;
    }
    for s in &mut centered {
        *s = (*s * gain).clamp(-1.0, 1.0);
    }
    centered
}

/// Read a PCM16/PCM24/PCM32/IEEE-float32 WAV file and resample to 16 kHz mono `f32`.
pub fn read_wav_mono_16k(path: &Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path).map_err(|e| {
        SovereignError::Unavailable(format!("failed reading WAV '{}': {e}", path.display()))
    })?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(SovereignError::InvalidInput(format!(
            "invalid WAV header in '{}'",
            path.display()
        )));
    }
    let mut pos = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        let end = pos.saturating_add(size).min(bytes.len());
        if id == b"fmt " && end - pos >= 16 {
            audio_format = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..end]);
            break;
        }
        pos = end + (size & 1);
    }

    let Some(data) = data_slice else {
        return Err(SovereignError::InvalidInput(format!(
            "WAV missing data chunk: '{}'",
            path.display()
        )));
    };
    if channels == 0 || sample_rate == 0 {
        return Err(SovereignError::InvalidInput(format!(
            "WAV missing valid fmt chunk: '{}'",
            path.display()
        )));
    }

    let interleaved: Vec<f32> = match (audio_format, bits_per_sample) {
        (1, 16) => data
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32_768.0)
            .collect(),
        (1, 24) => data
            .chunks_exact(3)
            .map(|c| {
                let raw = ((c[2] as i32) << 24 | (c[1] as i32) << 16 | (c[0] as i32) << 8) >> 8;
                raw as f32 / 8_388_608.0
            })
            .collect(),
        (1, 32) => data
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2_147_483_648.0)
            .collect(),
        (3, 32) => data
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
        _ => {
            return Err(SovereignError::InvalidInput(format!(
                "unsupported WAV format={audio_format} bits={bits_per_sample} in '{}'",
                path.display()
            )));
        }
    };

    let mono = downmix_to_mono(&interleaved, channels as usize);
    Ok(resample_linear(&mono, sample_rate, WHISPER_SAMPLE_RATE))
}

struct WhisperFrontend {
    hann: [f64; WHISPER_N_FFT],
    /// Slaney mel filterbank flattened `[WHISPER_N_MELS * WHISPER_N_FREQS]`.
    mel_filters: Vec<f64>,
    /// Even/odd folded DFT cosines for `k = 0..201`, `n = 0..=200`.
    cos_even: Vec<f64>,
    /// Odd-folded DFT sines for `k = 0..201`, `n = 1..200`.
    sin_odd: Vec<f64>,
}

fn hz_to_mel_slaney(f: f64) -> f64 {
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = min_log_hz / f_sp;
    let logstep = 6.4_f64.ln() / 27.0;
    if f >= min_log_hz {
        min_log_mel + (f / min_log_hz).ln() / logstep
    } else {
        f / f_sp
    }
}

fn mel_to_hz_slaney(m: f64) -> f64 {
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = min_log_hz / f_sp;
    let logstep = 6.4_f64.ln() / 27.0;
    if m >= min_log_mel {
        min_log_hz * (logstep * (m - min_log_mel)).exp()
    } else {
        f_sp * m
    }
}

fn whisper_frontend() -> &'static WhisperFrontend {
    static FRONTEND: OnceLock<WhisperFrontend> = OnceLock::new();
    FRONTEND.get_or_init(|| {
        let mut hann = [0.0f64; WHISPER_N_FFT];
        for (n, slot) in hann.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (2.0 * PI * n as f64 / WHISPER_N_FFT as f64).cos());
        }

        let nyquist = WHISPER_SAMPLE_RATE as f64 / 2.0;
        let fftfreqs: Vec<f64> = (0..WHISPER_N_FREQS)
            .map(|k| nyquist * k as f64 / (WHISPER_N_FREQS - 1) as f64)
            .collect();
        let mel_min = hz_to_mel_slaney(0.0);
        let mel_max = hz_to_mel_slaney(nyquist);
        let mel_f: Vec<f64> = (0..WHISPER_N_MELS + 2)
            .map(|i| {
                let m = mel_min + (mel_max - mel_min) * i as f64 / (WHISPER_N_MELS + 1) as f64;
                mel_to_hz_slaney(m)
            })
            .collect();

        let mut mel_filters = vec![0.0f64; WHISPER_N_MELS * WHISPER_N_FREQS];
        for m in 0..WHISPER_N_MELS {
            let f_left = mel_f[m];
            let f_center = mel_f[m + 1];
            let f_right = mel_f[m + 2];
            let d_left = f_center - f_left;
            let d_right = f_right - f_center;
            let enorm = 2.0 / (f_right - f_left);
            for k in 0..WHISPER_N_FREQS {
                let lower = (fftfreqs[k] - f_left) / d_left;
                let upper = (f_right - fftfreqs[k]) / d_right;
                let w = lower.min(upper).max(0.0) * enorm;
                mel_filters[m * WHISPER_N_FREQS + k] = w;
            }
        }

        let half = WHISPER_N_FFT / 2; // 200
        let stride = half + 1; // 201
        let mut cos_even = vec![0.0f64; WHISPER_N_FREQS * stride];
        let mut sin_odd = vec![0.0f64; WHISPER_N_FREQS * (half - 1)];
        for k in 0..WHISPER_N_FREQS {
            let base_c = k * stride;
            let base_s = k * (half - 1);
            for n in 0..=half {
                let angle = 2.0 * PI * k as f64 * n as f64 / WHISPER_N_FFT as f64;
                cos_even[base_c + n] = angle.cos();
                if n > 0 && n < half {
                    sin_odd[base_s + (n - 1)] = angle.sin();
                }
            }
        }

        WhisperFrontend {
            hann,
            mel_filters,
            cos_even,
            sin_odd,
        }
    })
}

/// Compute Whisper 80-bin log-mel spectrogram shaped `[1, 80, 3000]` (row-major).
///
/// Matches `openai/whisper` / `transformers.WhisperFeatureExtractor`:
/// right-pad to 30 s, reflect-pad 200 samples on both sides, periodic Hann window,
/// 400-pt rFFT power spectrum (dropping last frame), Slaney 80-mel filterbank,
/// `log10(max(x, 1e-10))`, clamp `max - 8.0`, scale `(x + 4.0) / 4.0`.
pub fn compute_whisper_log_mel(pcm_16k: &[f32]) -> Vec<f32> {
    let fe = whisper_frontend();
    let pad = WHISPER_N_FFT / 2; // 200
    let active_len = pcm_16k.len().min(WHISPER_CHUNK_SAMPLES);
    let mut padded = vec![0.0f64; WHISPER_CHUNK_SAMPLES + 2 * pad];
    for i in 0..active_len {
        padded[pad + i] = pcm_16k[i] as f64;
    }
    // Left reflection padding around index `pad`.
    for i in 0..pad {
        padded[i] = padded[2 * pad - i];
    }
    // Right reflection padding around index `pad + WHISPER_CHUNK_SAMPLES - 1`.
    let last_idx = pad + WHISPER_CHUNK_SAMPLES - 1;
    for i in 0..pad {
        padded[last_idx + 1 + i] = padded[last_idx - 1 - i];
    }

    // Only run DFT on frames that can overlap non-zero audio; trailing frames are exactly 0.
    let active_frames = if active_len == 0 {
        0
    } else {
        (active_len + pad).div_ceil(WHISPER_HOP_LENGTH).min(WHISPER_MAX_FRAMES)
    };

    let mut mel = vec![-10.0f64; WHISPER_N_MELS * WHISPER_MAX_FRAMES];
    let mut windowed = [0.0f64; WHISPER_N_FFT];
    let mut even = [0.0f64; WHISPER_N_FFT / 2 + 1];
    let mut odd = [0.0f64; WHISPER_N_FFT / 2 - 1];
    let mut power = [0.0f64; WHISPER_N_FREQS];
    let half = WHISPER_N_FFT / 2;
    let stride = half + 1;
    let mut max_log = -10.0f64;

    for frame in 0..active_frames {
        let start = frame * WHISPER_HOP_LENGTH;
        let mut energy = 0.0f64;
        for n in 0..WHISPER_N_FFT {
            let v = padded[start + n] * fe.hann[n];
            windowed[n] = v;
            energy += v * v;
        }
        if energy == 0.0 {
            continue;
        }
        even[0] = windowed[0];
        even[half] = windowed[half];
        for n in 1..half {
            let a = windowed[n];
            let b = windowed[WHISPER_N_FFT - n];
            even[n] = a + b;
            odd[n - 1] = a - b;
        }
        for (k, power_slot) in power.iter_mut().enumerate().take(WHISPER_N_FREQS) {
            let c_row = &fe.cos_even[k * stride..(k + 1) * stride];
            let mut re = 0.0f64;
            for n in 0..=half {
                re += even[n] * c_row[n];
            }
            let mut im = 0.0f64;
            if k > 0 && k < half {
                let s_row = &fe.sin_odd[k * (half - 1)..(k + 1) * (half - 1)];
                for n in 0..(half - 1) {
                    im -= odd[n] * s_row[n];
                }
            }
            *power_slot = re * re + im * im;
        }
        for m in 0..WHISPER_N_MELS {
            let f_row = &fe.mel_filters[m * WHISPER_N_FREQS..(m + 1) * WHISPER_N_FREQS];
            let mut acc = 0.0f64;
            for k in 0..WHISPER_N_FREQS {
                acc += f_row[k] * power[k];
            }
            let lv = acc.max(1e-10).log10();
            mel[m * WHISPER_MAX_FRAMES + frame] = lv;
            if lv > max_log {
                max_log = lv;
            }
        }
    }

    let floor = max_log - 8.0;
    mel.into_iter()
        .map(|v| ((v.max(floor) + 4.0) / 4.0) as f32)
        .collect()
}

/// GPT-2 byte-level BPE decoder loaded from Whisper `tokenizer.json`.
struct WhisperTokenizer {
    id_to_token: HashMap<i64, String>,
    special_ids: HashSet<i64>,
    unicode_to_byte: HashMap<char, u8>,
}

impl WhisperTokenizer {
    fn from_file(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            SovereignError::Unavailable(format!(
                "failed reading Whisper tokenizer '{}': {e}",
                path.display()
            ))
        })?;
        let json: Value = serde_json::from_str(&raw).map_err(|e| {
            SovereignError::InvalidInput(format!(
                "invalid Whisper tokenizer JSON '{}': {e}",
                path.display()
            ))
        })?;
        let mut id_to_token = HashMap::new();
        let mut special_ids = HashSet::new();

        if let Some(vocab) = json
            .get("model")
            .and_then(|m| m.get("vocab"))
            .and_then(Value::as_object)
        {
            for (tok, id_val) in vocab {
                if let Some(id) = id_val.as_i64() {
                    id_to_token.insert(id, tok.clone());
                }
            }
        }
        if let Some(added) = json.get("added_tokens").and_then(Value::as_array) {
            for entry in added {
                if let (Some(id), Some(content)) = (
                    entry.get("id").and_then(Value::as_i64),
                    entry.get("content").and_then(Value::as_str),
                ) {
                    id_to_token.insert(id, content.to_owned());
                    if entry
                        .get("special")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        special_ids.insert(id);
                    }
                }
            }
        }
        Ok(Self {
            id_to_token,
            special_ids,
            unicode_to_byte: build_gpt2_unicode_to_byte(),
        })
    }

    fn decode(&self, token_ids: &[i64]) -> String {
        let mut bytes = Vec::with_capacity(token_ids.len() * 4);
        for &id in token_ids {
            if self.special_ids.contains(&id) {
                continue;
            }
            let Some(piece) = self.id_to_token.get(&id) else {
                continue;
            };
            if piece.starts_with("<|") && piece.ends_with("|>") {
                continue;
            }
            for ch in piece.chars() {
                if let Some(&b) = self.unicode_to_byte.get(&ch) {
                    bytes.push(b);
                } else {
                    let mut buf = [0u8; 4];
                    bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }
}

fn build_gpt2_unicode_to_byte() -> HashMap<char, u8> {
    let mut bs: Vec<u32> = Vec::with_capacity(256);
    bs.extend(u32::from(b'!')..=u32::from(b'~'));
    bs.extend(0xA1u32..=0xACu32);
    bs.extend(0xAEu32..=0xFFu32);
    let mut cs = bs.clone();
    let mut n = 0u32;
    for b in 0u32..256u32 {
        if !bs.contains(&b) {
            bs.push(b);
            cs.push(256 + n);
            n += 1;
        }
    }
    let mut map = HashMap::with_capacity(256);
    for (b, c) in bs.into_iter().zip(cs) {
        if let Some(ch) = char::from_u32(c) {
            map.insert(ch, b as u8);
        }
    }
    map
}

#[derive(Debug, Clone)]
struct WhisperGenConfig {
    decoder_start_token_id: i64,
    no_timestamps_token_id: i64,
    eos_token_id: i64,
    suppress_tokens: Vec<usize>,
    begin_suppress_tokens: Vec<usize>,
}

impl Default for WhisperGenConfig {
    fn default() -> Self {
        Self {
            decoder_start_token_id: 50_257,
            no_timestamps_token_id: 50_362,
            eos_token_id: 50_256,
            suppress_tokens: vec![50_257, 50_357, 50_358, 50_359, 50_360, 50_361],
            begin_suppress_tokens: vec![220, 50_256],
        }
    }
}

impl WhisperGenConfig {
    fn load(path: Option<&Path>) -> Self {
        let Some(p) = path else {
            return Self::default();
        };
        let Ok(raw) = std::fs::read_to_string(p) else {
            return Self::default();
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            return Self::default();
        };
        let mut cfg = Self::default();
        if let Some(n) = v.get("decoder_start_token_id").and_then(Value::as_i64) {
            cfg.decoder_start_token_id = n;
        }
        if let Some(n) = v.get("no_timestamps_token_id").and_then(Value::as_i64) {
            cfg.no_timestamps_token_id = n;
        }
        if let Some(n) = v.get("eos_token_id").and_then(Value::as_i64) {
            cfg.eos_token_id = n;
        }
        if let Some(arr) = v.get("suppress_tokens").and_then(Value::as_array) {
            cfg.suppress_tokens = arr
                .iter()
                .filter_map(Value::as_u64)
                .map(|x| x as usize)
                .collect();
        }
        if let Some(arr) = v.get("begin_suppress_tokens").and_then(Value::as_array) {
            cfg.begin_suppress_tokens = arr
                .iter()
                .filter_map(Value::as_u64)
                .map(|x| x as usize)
                .collect();
        }
        cfg
    }
}

struct WhisperSessionState {
    encoder: Session,
    decoder: Session,
    tokenizer: WhisperTokenizer,
    gen_cfg: WhisperGenConfig,
    num_layers: usize,
    num_heads: usize,
    head_dim: usize,
}

/// CPU-only ONNX Runtime Whisper transcriber (`whisper-base.en` / `whisper-small.en`).
pub struct WhisperOnnxEngine {
    engine: String,
    state: Mutex<WhisperSessionState>,
}

impl WhisperOnnxEngine {
    /// Load and SHA-256 verify Whisper ONNX models strictly on CPU (no GPU providers).
    pub fn load(cfg: &VoiceConfig) -> Result<Self> {
        let paths = resolve_and_verify_model_paths(cfg)?;
        let env = shared_ort_environment()?;
        let threads = cfg.threads.max(1) as usize;

        let encoder = Session::builder(env)
            .map_err(|e| SovereignError::Unavailable(format!("ORT encoder builder: {e}")))?
            .with_log_level(LogLevel::Error)
            .map_err(|e| SovereignError::Unavailable(format!("ORT encoder log level: {e}")))?
            .with_intra_threads(threads)
            .map_err(|e| SovereignError::Unavailable(format!("ORT encoder threads: {e}")))?
            .commit_from_file(&paths.encoder_onnx)
            .map_err(|e| {
                SovereignError::Unavailable(format!(
                    "failed loading Whisper encoder '{}': {e}",
                    paths.encoder_onnx.display()
                ))
            })?;

        let decoder = Session::builder(env)
            .map_err(|e| SovereignError::Unavailable(format!("ORT decoder builder: {e}")))?
            .with_log_level(LogLevel::Error)
            .map_err(|e| SovereignError::Unavailable(format!("ORT decoder log level: {e}")))?
            .with_intra_threads(threads)
            .map_err(|e| SovereignError::Unavailable(format!("ORT decoder threads: {e}")))?
            .commit_from_file(&paths.decoder_onnx)
            .map_err(|e| {
                SovereignError::Unavailable(format!(
                    "failed loading Whisper decoder '{}': {e}",
                    paths.decoder_onnx.display()
                ))
            })?;

        // Auto-detect layer count, attention heads, and head dimension from decoder metadata.
        let mut max_layer = 0usize;
        let mut num_heads = 8usize;
        let mut head_dim = 64usize;
        for inp in decoder.inputs() {
            let name = inp.name();
            if let Some(rest) = name.strip_prefix("past_key_values.") {
                if let Some((idx_str, suffix)) = rest.split_once('.') {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if idx + 1 > max_layer {
                            max_layer = idx + 1;
                        }
                        if idx == 0 && suffix == "decoder.key" {
                            if let Some(shape) = inp.dtype().tensor_shape() {
                                if shape.len() == 4 {
                                    if shape[1] > 0 {
                                        num_heads = shape[1] as usize;
                                    }
                                    if shape[3] > 0 {
                                        head_dim = shape[3] as usize;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if max_layer == 0 {
            return Err(SovereignError::InvalidInput(
                "Whisper decoder ONNX missing past_key_values.* inputs".to_owned(),
            ));
        }

        let tokenizer = WhisperTokenizer::from_file(&paths.tokenizer_json)?;
        let gen_cfg = WhisperGenConfig::load(paths.generation_config_json.as_deref());

        tracing::info!(
            target: "sovereign::voice",
            encoder = %paths.encoder_onnx.display(),
            decoder = %paths.decoder_onnx.display(),
            layers = max_layer,
            heads = num_heads,
            head_dim,
            threads,
            "loaded CPU Whisper ONNX engine"
        );

        Ok(Self {
            engine: cfg.engine.clone(),
            state: Mutex::new(WhisperSessionState {
                encoder,
                decoder,
                tokenizer,
                gen_cfg,
                num_layers: max_layer,
                num_heads,
                head_dim,
            }),
        })
    }
}

fn argmax_with_suppress(logits: &[f32], suppress: &[usize], extra_suppress: &[usize]) -> i64 {
    let mut masked = logits.to_vec();
    for &idx in suppress {
        if let Some(slot) = masked.get_mut(idx) {
            *slot = f32::NEG_INFINITY;
        }
    }
    for &idx in extra_suppress {
        if let Some(slot) = masked.get_mut(idx) {
            *slot = f32::NEG_INFINITY;
        }
    }
    let mut best_idx = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (i, &v) in masked.iter().enumerate() {
        if v > best_val {
            best_val = v;
            best_idx = i;
        }
    }
    best_idx as i64
}

fn make_empty_kv(num_heads: usize, head_dim: usize) -> Result<DynValue> {
    let t = Tensor::from_array(([1usize, num_heads, 0usize, head_dim], Vec::<f32>::new()))
        .map_err(|e| SovereignError::Internal(format!("ORT empty KV tensor: {e}")))?;
    Ok(t.into_dyn())
}

impl VoiceTranscriber for WhisperOnnxEngine {
    fn engine_name(&self) -> &str {
        &self.engine
    }

    fn transcribe(
        &self,
        session_id: &str,
        pcm_16k: &[f32],
        emit: &mut dyn FnMut(DiveCaptionEvent),
    ) -> Result<TranscriptResult> {
        let audio_ms = (pcm_16k.len() as u64 * 1000) / WHISPER_SAMPLE_RATE as u64;
        let rms = pcm_rms(pcm_16k);
        if pcm_16k.len() < MIN_VOICE_SAMPLES || rms < MIN_WHISPER_RMS {
            tracing::debug!(
                target: "sovereign::voice",
                audio_ms,
                rms,
                "skipping Whisper transcription for short or silent audio"
            );
            return Ok(TranscriptResult {
                text: String::new(),
                audio_ms,
                elapsed_ms: 0,
                rtf: 0.0,
                tokens: Vec::new(),
            });
        }
        let t0 = Instant::now();
        let mel = compute_whisper_log_mel(pcm_16k);

        let mut guard = self
            .state
            .lock()
            .map_err(|_| SovereignError::Internal("Whisper session mutex poisoned".to_owned()))?;
        let WhisperSessionState {
            encoder,
            decoder,
            tokenizer,
            gen_cfg,
            num_layers,
            num_heads,
            head_dim,
        } = &mut *guard;

        // 1. Run encoder once.
        let feat_tensor =
            Tensor::from_array(([1usize, WHISPER_N_MELS, WHISPER_MAX_FRAMES], mel))
                .map_err(|e| SovereignError::Internal(format!("ORT input_features tensor: {e}")))?;
        let mut enc_outputs = encoder
            .run(vec![(
                Cow::Borrowed("input_features"),
                feat_tensor.into_dyn(),
            )])
            .map_err(|e| SovereignError::Internal(format!("ORT Whisper encoder run: {e}")))?;
        let enc_hidden_dyn = enc_outputs
            .remove("last_hidden_state")
            .ok_or_else(|| {
                SovereignError::Internal("Whisper encoder missing last_hidden_state".to_owned())
            })?;
        let (enc_shape, enc_data) = enc_hidden_dyn
            .try_extract_tensor::<f32>()
            .map_err(|e| SovereignError::Internal(format!("ORT encoder output extract: {e}")))?;
        let enc_dims: Vec<usize> = enc_shape.iter().map(|&d| d as usize).collect();
        let enc_vec: Vec<f32> = enc_data.to_vec();
        drop(enc_outputs);

        // 2. Step 0 (`use_cache_branch = false`).
        let prompt_ids = vec![
            gen_cfg.decoder_start_token_id,
            gen_cfg.no_timestamps_token_id,
        ];
        let prompt_len = prompt_ids.len();
        let input_ids_t = Tensor::from_array(([1usize, prompt_len], prompt_ids))
            .map_err(|e| SovereignError::Internal(format!("ORT input_ids tensor: {e}")))?;
        let enc_hidden_t = Tensor::from_array((enc_dims.clone(), enc_vec.clone()))
            .map_err(|e| SovereignError::Internal(format!("ORT encoder_hidden_states: {e}")))?;
        let use_cache_false = Tensor::from_array(([1usize], vec![false]))
            .map_err(|e| SovereignError::Internal(format!("ORT use_cache_branch: {e}")))?;

        let mut feed: Vec<(Cow<'static, str>, DynValue)> =
            Vec::with_capacity(3 + *num_layers * 4);
        feed.push((Cow::Borrowed("input_ids"), input_ids_t.into_dyn()));
        feed.push((
            Cow::Borrowed("encoder_hidden_states"),
            enc_hidden_t.into_dyn(),
        ));
        feed.push((
            Cow::Borrowed("use_cache_branch"),
            use_cache_false.into_dyn(),
        ));
        for i in 0..*num_layers {
            feed.push((
                Cow::Owned(format!("past_key_values.{i}.decoder.key")),
                make_empty_kv(*num_heads, *head_dim)?,
            ));
            feed.push((
                Cow::Owned(format!("past_key_values.{i}.decoder.value")),
                make_empty_kv(*num_heads, *head_dim)?,
            ));
            feed.push((
                Cow::Owned(format!("past_key_values.{i}.encoder.key")),
                make_empty_kv(*num_heads, *head_dim)?,
            ));
            feed.push((
                Cow::Owned(format!("past_key_values.{i}.encoder.value")),
                make_empty_kv(*num_heads, *head_dim)?,
            ));
        }

        let mut out = decoder
            .run(feed)
            .map_err(|e| SovereignError::Internal(format!("ORT Whisper decoder step 0: {e}")))?;

        let mut next_token = {
            let logits_val = out.get("logits").ok_or_else(|| {
                SovereignError::Internal("Whisper decoder missing logits output".to_owned())
            })?;
            let (shape, data) = logits_val
                .try_extract_tensor::<f32>()
                .map_err(|e| SovereignError::Internal(format!("ORT logits extract: {e}")))?;
            let vocab_size = *shape.last().unwrap_or(&0) as usize;
            if vocab_size == 0 || data.len() < vocab_size {
                return Err(SovereignError::Internal(
                    "Whisper decoder returned empty logits".to_owned(),
                ));
            }
            let last_slice = &data[data.len() - vocab_size..];
            argmax_with_suppress(
                last_slice,
                &gen_cfg.suppress_tokens,
                &gen_cfg.begin_suppress_tokens,
            )
        };

        type RawTensor = (Vec<usize>, Vec<f32>);
        let mut dec_kv: Vec<(DynValue, DynValue)> = Vec::with_capacity(*num_layers);
        let mut enc_kv_raw: Vec<(RawTensor, RawTensor)> = Vec::with_capacity(*num_layers);
        for i in 0..*num_layers {
            let dk = out
                .remove(format!("present.{i}.decoder.key"))
                .ok_or_else(|| {
                    SovereignError::Internal(format!("missing present.{i}.decoder.key"))
                })?;
            let dv = out
                .remove(format!("present.{i}.decoder.value"))
                .ok_or_else(|| {
                    SovereignError::Internal(format!("missing present.{i}.decoder.value"))
                })?;
            let ek = out
                .remove(format!("present.{i}.encoder.key"))
                .ok_or_else(|| {
                    SovereignError::Internal(format!("missing present.{i}.encoder.key"))
                })?;
            let ev = out
                .remove(format!("present.{i}.encoder.value"))
                .ok_or_else(|| {
                    SovereignError::Internal(format!("missing present.{i}.encoder.value"))
                })?;
            let (ek_s, ek_d) = ek
                .try_extract_tensor::<f32>()
                .map_err(|e| SovereignError::Internal(format!("extract ek.{i}: {e}")))?;
            let (ev_s, ev_d) = ev
                .try_extract_tensor::<f32>()
                .map_err(|e| SovereignError::Internal(format!("extract ev.{i}: {e}")))?;
            enc_kv_raw.push((
                (ek_s.iter().map(|&d| d as usize).collect(), ek_d.to_vec()),
                (ev_s.iter().map(|&d| d as usize).collect(), ev_d.to_vec()),
            ));
            dec_kv.push((dk, dv));
        }
        drop(out);

        // 3. Cached greedy decoding loop (`use_cache_branch = true`).
        let mut tokens: Vec<i64> = Vec::new();
        let mut last_partial = String::new();
        for _ in 0..MAX_DECODE_TOKENS {
            if next_token == gen_cfg.eos_token_id {
                break;
            }
            tokens.push(next_token);
            let partial = tokenizer.decode(&tokens);
            if !partial.is_empty()
                && partial != last_partial
                && !is_silence_hallucination(&partial, audio_ms, rms)
            {
                last_partial = partial.clone();
                emit(DiveCaptionEvent::new(
                    session_id,
                    partial,
                    false,
                    &self.engine,
                    None,
                ));
            }

            let step_id_t = Tensor::from_array(([1usize, 1usize], vec![next_token]))
                .map_err(|e| SovereignError::Internal(format!("ORT step input_ids: {e}")))?;
            let enc_h_t = Tensor::from_array((enc_dims.clone(), enc_vec.clone()))
                .map_err(|e| SovereignError::Internal(format!("ORT step enc hidden: {e}")))?;
            let use_cache_true = Tensor::from_array(([1usize], vec![true]))
                .map_err(|e| SovereignError::Internal(format!("ORT step use_cache: {e}")))?;

            let mut step_feed: Vec<(Cow<'static, str>, DynValue)> =
                Vec::with_capacity(3 + *num_layers * 4);
            step_feed.push((Cow::Borrowed("input_ids"), step_id_t.into_dyn()));
            step_feed.push((
                Cow::Borrowed("encoder_hidden_states"),
                enc_h_t.into_dyn(),
            ));
            step_feed.push((
                Cow::Borrowed("use_cache_branch"),
                use_cache_true.into_dyn(),
            ));
            for (i, (dk, dv)) in dec_kv.drain(..).enumerate() {
                let ((ek_s, ek_d), (ev_s, ev_d)) = &enc_kv_raw[i];
                let ek_t = Tensor::from_array((ek_s.clone(), ek_d.clone()))
                    .map_err(|e| SovereignError::Internal(format!("ORT ek.{i}: {e}")))?;
                let ev_t = Tensor::from_array((ev_s.clone(), ev_d.clone()))
                    .map_err(|e| SovereignError::Internal(format!("ORT ev.{i}: {e}")))?;
                step_feed.push((Cow::Owned(format!("past_key_values.{i}.decoder.key")), dk));
                step_feed.push((Cow::Owned(format!("past_key_values.{i}.decoder.value")), dv));
                step_feed.push((
                    Cow::Owned(format!("past_key_values.{i}.encoder.key")),
                    ek_t.into_dyn(),
                ));
                step_feed.push((
                    Cow::Owned(format!("past_key_values.{i}.encoder.value")),
                    ev_t.into_dyn(),
                ));
            }

            let mut step_out = decoder.run(step_feed).map_err(|e| {
                SovereignError::Internal(format!("ORT Whisper decoder step: {e}"))
            })?;

            next_token = {
                let logits_val = step_out.get("logits").ok_or_else(|| {
                    SovereignError::Internal("Whisper decoder missing logits".to_owned())
                })?;
                let (shape, data) = logits_val
                    .try_extract_tensor::<f32>()
                    .map_err(|e| SovereignError::Internal(format!("ORT step logits: {e}")))?;
                let vocab_size = *shape.last().unwrap_or(&0) as usize;
                let last_slice = &data[data.len() - vocab_size..];
                argmax_with_suppress(last_slice, &gen_cfg.suppress_tokens, &[])
            };

            for i in 0..*num_layers {
                let dk = step_out
                    .remove(format!("present.{i}.decoder.key"))
                    .ok_or_else(|| {
                        SovereignError::Internal(format!("missing present.{i}.decoder.key"))
                    })?;
                let dv = step_out
                    .remove(format!("present.{i}.decoder.value"))
                    .ok_or_else(|| {
                        SovereignError::Internal(format!("missing present.{i}.decoder.value"))
                    })?;
                dec_kv.push((dk, dv));
            }
        }

        let raw_text = tokenizer.decode(&tokens);
        let text = if is_silence_hallucination(&raw_text, audio_ms, rms) {
            tracing::debug!(
                target: "sovereign::voice",
                raw_text = %raw_text,
                audio_ms,
                rms,
                "suppressed Whisper silence hallucination"
            );
            String::new()
        } else {
            emit(DiveCaptionEvent::new(
                session_id,
                &raw_text,
                true,
                &self.engine,
                None,
            ));
            raw_text
        };
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        let rtf = if audio_ms == 0 {
            0.0
        } else {
            elapsed_ms as f64 / audio_ms as f64
        };
        Ok(TranscriptResult {
            text,
            audio_ms,
            elapsed_ms,
            rtf,
            tokens,
        })
    }
}

/// Trait abstracting transcription for push-to-talk unit tests.
pub trait VoiceTranscriber: Send + Sync {
    fn engine_name(&self) -> &str;
    fn transcribe(
        &self,
        session_id: &str,
        pcm_16k: &[f32],
        emit: &mut dyn FnMut(DiveCaptionEvent),
    ) -> Result<TranscriptResult>;
}

/// Active capture handle returned by [`AudioCapture::start_capture`].
pub trait CaptureHandle: Send {
    fn stop(self: Box<Self>) -> Result<Vec<f32>>;
}

/// Trait abstracting `cpal` microphone capture so tests can simulate mic-denied & fixtures.
pub trait AudioCapture: Send + Sync {
    fn start_capture(&self, target_rate: u32) -> Result<Box<dyn CaptureHandle>>;
}

struct CpalCaptureHandle {
    stop_tx: Option<std::sync::mpsc::SyncSender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
    buffer: Arc<Mutex<Vec<f32>>>,
    src_rate: u32,
    target_rate: u32,
}

impl CaptureHandle for CpalCaptureHandle {
    fn stop(mut self: Box<Self>) -> Result<Vec<f32>> {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        let raw = self
            .buffer
            .lock()
            .map_err(|_| SovereignError::Internal("audio capture buffer poisoned".to_owned()))?
            .clone();
        Ok(resample_linear(&raw, self.src_rate, self.target_rate))
    }
}

impl Drop for CpalCaptureHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Default `cpal`-backed push-to-talk microphone capture (no VAD, no wake word).
#[derive(Debug, Default, Clone)]
pub struct CpalAudioCapture {
    speech_gate: Option<Arc<crate::tts::VoiceSpeechGate>>,
}

impl CpalAudioCapture {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_speech_gate(speech_gate: Arc<crate::tts::VoiceSpeechGate>) -> Self {
        Self {
            speech_gate: Some(speech_gate),
        }
    }
}

pub(crate) fn push_captured_mono_if_unmuted(
    buffer: &Mutex<Vec<f32>>,
    mono: &[f32],
    speech_gate: Option<&crate::tts::VoiceSpeechGate>,
) {
    if speech_gate.is_some_and(crate::tts::VoiceSpeechGate::is_muted) {
        return;
    }
    if let Ok(mut b) = buffer.lock() {
        b.extend_from_slice(mono);
    }
}

impl AudioCapture for CpalAudioCapture {
    fn start_capture(&self, target_rate: u32) -> Result<Box<dyn CaptureHandle>> {
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(u32, Arc<Mutex<Vec<f32>>>)>>(1);
        let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let gate_thread = self.speech_gate.clone();

        let join = std::thread::Builder::new()
            .name("maos-dive-audio".to_owned())
            .spawn(move || {
                let host = cpal::default_host();
                let Some(device) = host.default_input_device() else {
                    let _ = ready_tx.send(Err(SovereignError::Unavailable(
                        "mic denied or unavailable: no default input device".to_owned(),
                    )));
                    return;
                };
                let supported = match device.default_input_config() {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ready_tx.send(Err(SovereignError::Unavailable(format!(
                            "mic denied or unavailable: {e}"
                        ))));
                        return;
                    }
                };
                let sample_format = supported.sample_format();
                let stream_cfg: StreamConfig = supported.into();
                let channels = usize::from(stream_cfg.channels).max(1);
                let src_rate = stream_cfg.sample_rate.0;
                let buffer = Arc::new(Mutex::new(Vec::<f32>::with_capacity(
                    src_rate as usize * 10,
                )));
                let err_cb = |err: cpal::StreamError| {
                    tracing::warn!(target: "sovereign::voice", error = %err, "cpal input stream error");
                };

                let buf_clone = Arc::clone(&buffer);
                let stream_res = match sample_format {
                    SampleFormat::F32 => {
                        let gate_cb = gate_thread.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[f32], _| {
                                if gate_cb
                                    .as_deref()
                                    .is_some_and(crate::tts::VoiceSpeechGate::is_muted)
                                {
                                    return;
                                }
                                let mono = downmix_to_mono(data, channels);
                                push_captured_mono_if_unmuted(
                                    &buf_clone,
                                    &mono,
                                    gate_cb.as_deref(),
                                );
                            },
                            err_cb,
                            None,
                        )
                    }
                    SampleFormat::I16 => {
                        let gate_cb = gate_thread.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[i16], _| {
                                if gate_cb
                                    .as_deref()
                                    .is_some_and(crate::tts::VoiceSpeechGate::is_muted)
                                {
                                    return;
                                }
                                let f32s: Vec<f32> =
                                    data.iter().map(|&s| s as f32 / 32_768.0).collect();
                                let mono = downmix_to_mono(&f32s, channels);
                                push_captured_mono_if_unmuted(
                                    &buf_clone,
                                    &mono,
                                    gate_cb.as_deref(),
                                );
                            },
                            err_cb,
                            None,
                        )
                    }
                    SampleFormat::U16 => {
                        let gate_cb = gate_thread.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[u16], _| {
                                if gate_cb
                                    .as_deref()
                                    .is_some_and(crate::tts::VoiceSpeechGate::is_muted)
                                {
                                    return;
                                }
                                let f32s: Vec<f32> = data
                                    .iter()
                                    .map(|&s| (s as f32 - 32_768.0) / 32_768.0)
                                    .collect();
                                let mono = downmix_to_mono(&f32s, channels);
                                push_captured_mono_if_unmuted(
                                    &buf_clone,
                                    &mono,
                                    gate_cb.as_deref(),
                                );
                            },
                            err_cb,
                            None,
                        )
                    }
                    other => {
                        let _ = ready_tx.send(Err(SovereignError::Unavailable(format!(
                            "mic unavailable: unsupported sample format {other:?}"
                        ))));
                        return;
                    }
                };
                let stream = match stream_res {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(SovereignError::Unavailable(format!(
                            "mic denied or unavailable: {e}"
                        ))));
                        return;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(SovereignError::Unavailable(format!(
                        "mic denied or unavailable: {e}"
                    ))));
                    return;
                }
                if ready_tx.send(Ok((src_rate, buffer))).is_err() {
                    let _ = stream.pause();
                    return;
                }
                let _ = stop_rx.recv();
                let _ = stream.pause();
                drop(stream);
            })
            .map_err(|e| SovereignError::Internal(format!("spawn audio capture thread: {e}")))?;

        let (src_rate, buffer) = ready_rx
            .recv()
            .map_err(|_| SovereignError::Unavailable("mic capture thread exited unexpectedly".to_owned()))??;

        Ok(Box::new(CpalCaptureHandle {
            stop_tx: Some(stop_tx),
            join: Some(join),
            buffer,
            src_rate,
            target_rate,
        }))
    }
}

struct ActiveSession {
    session_id: String,
    handle: Box<dyn CaptureHandle>,
}

/// Push-to-talk coordinator managing a single active capture session at a time.
pub struct PushToTalkVoice {
    capture: Arc<dyn AudioCapture>,
    transcriber: Arc<dyn VoiceTranscriber>,
    gain_cfg: GainStageConfig,
    engine: String,
    hotkey: String,
    speech_gate: Option<Arc<crate::tts::VoiceSpeechGate>>,
    active: Mutex<Option<ActiveSession>>,
}

impl PushToTalkVoice {
    pub fn new(
        capture: Arc<dyn AudioCapture>,
        transcriber: Arc<dyn VoiceTranscriber>,
        gain_cfg: GainStageConfig,
        engine: impl Into<String>,
        hotkey: impl Into<String>,
    ) -> Self {
        Self {
            capture,
            transcriber,
            gain_cfg,
            engine: engine.into(),
            hotkey: hotkey.into(),
            speech_gate: None,
            active: Mutex::new(None),
        }
    }

    pub fn with_speech_gate(mut self, speech_gate: Arc<crate::tts::VoiceSpeechGate>) -> Self {
        self.speech_gate = Some(speech_gate);
        self
    }

    pub fn engine(&self) -> &str {
        &self.engine
    }

    pub fn hotkey(&self) -> &str {
        &self.hotkey
    }

    pub fn start(&self, session_id: impl Into<String>) -> Result<String> {
        let mut slot = self
            .active
            .lock()
            .map_err(|_| SovereignError::Internal("voice session mutex poisoned".to_owned()))?;
        if slot.is_some() {
            return Err(SovereignError::InvalidInput(
                "voice capture already active".to_owned(),
            ));
        }
        if let Some(ref gate) = self.speech_gate {
            let was_speaking = gate.is_speaking();
            gate.request_barge_in();
            if was_speaking {
                std::thread::sleep(std::time::Duration::from_millis(
                    crate::tts::BARGE_IN_DRAIN_WAIT_MS,
                ));
            }
        }
        let sid = session_id.into();
        let handle = self.capture.start_capture(WHISPER_SAMPLE_RATE)?;
        *slot = Some(ActiveSession {
            session_id: sid.clone(),
            handle,
        });
        Ok(sid)
    }

    pub fn stop(
        &self,
        session_id: Option<&str>,
        cancel: bool,
        emit: &mut dyn FnMut(DiveCaptionEvent),
    ) -> Result<VoiceStopResponse> {
        let active = {
            let mut slot = self
                .active
                .lock()
                .map_err(|_| SovereignError::Internal("voice session mutex poisoned".to_owned()))?;
            let Some(cur) = slot.as_ref() else {
                return Err(SovereignError::InvalidInput(
                    "no active voice capture session".to_owned(),
                ));
            };
            if let Some(expected) = session_id {
                if cur.session_id != expected {
                    return Err(SovereignError::InvalidInput(format!(
                        "voice capture session '{expected}' not active"
                    )));
                }
            }
            slot.take().unwrap()
        };

        let raw_pcm = active.handle.stop()?;
        let duration_ms = (raw_pcm.len() as u64 * 1000) / WHISPER_SAMPLE_RATE as u64;
        if cancel {
            return Ok(VoiceStopResponse {
                session_id: active.session_id,
                final_text: String::new(),
                rtf: 0.0,
                duration_ms,
                cancelled: true,
            });
        }
        if raw_pcm.len() < MIN_VOICE_SAMPLES {
            return Ok(VoiceStopResponse {
                session_id: active.session_id,
                final_text: String::new(),
                rtf: 0.0,
                duration_ms,
                cancelled: false,
            });
        }

        let staged = gain_stage_pcm(&raw_pcm, self.gain_cfg);
        let result = self.transcriber.transcribe(&active.session_id, &staged, emit)?;
        Ok(VoiceStopResponse {
            session_id: active.session_id,
            final_text: result.text,
            rtf: result.rtf,
            duration_ms: result.audio_ms,
            cancelled: false,
        })
    }
}

fn normalize_wer_words(text: &str) -> Vec<String> {
    let mut cleaned = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            cleaned.push(ch.to_ascii_lowercase());
        } else {
            cleaned.push(' ');
        }
    }
    cleaned
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Compute `(edit_distance, reference_word_count)` between normalized words.
pub fn compute_wer(reference: &str, hypothesis: &str) -> (usize, usize) {
    let r = normalize_wer_words(reference);
    let h = normalize_wer_words(hypothesis);
    let mut dp: Vec<usize> = (0..=h.len()).collect();
    for (i, rw) in r.iter().enumerate() {
        let mut prev = dp[0];
        dp[0] = i + 1;
        for (j, hw) in h.iter().enumerate() {
            let cur = dp[j + 1];
            dp[j + 1] = if rw == hw {
                prev
            } else {
                1 + prev.min(dp[j + 1]).min(dp[j])
            };
            prev = cur;
        }
    }
    (dp[h.len()], r.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DeniedCapture;
    impl AudioCapture for DeniedCapture {
        fn start_capture(&self, _target_rate: u32) -> Result<Box<dyn CaptureHandle>> {
            Err(SovereignError::Unavailable(
                "mic denied: permission refused by OS".to_owned(),
            ))
        }
    }

    struct FixedCapture(Vec<f32>);
    struct FixedHandle(Vec<f32>);
    impl CaptureHandle for FixedHandle {
        fn stop(self: Box<Self>) -> Result<Vec<f32>> {
            Ok(self.0)
        }
    }
    impl AudioCapture for FixedCapture {
        fn start_capture(&self, _target_rate: u32) -> Result<Box<dyn CaptureHandle>> {
            Ok(Box::new(FixedHandle(self.0.clone())))
        }
    }

    struct EchoTranscriber;
    impl VoiceTranscriber for EchoTranscriber {
        fn engine_name(&self) -> &str {
            "whisper"
        }
        fn transcribe(
            &self,
            session_id: &str,
            pcm_16k: &[f32],
            emit: &mut dyn FnMut(DiveCaptionEvent),
        ) -> Result<TranscriptResult> {
            emit(DiveCaptionEvent::new(
                session_id,
                "open",
                false,
                "whisper",
                None,
            ));
            let text = "open notepad".to_owned();
            emit(DiveCaptionEvent::new(
                session_id,
                &text,
                true,
                "whisper",
                None,
            ));
            Ok(TranscriptResult {
                text,
                audio_ms: (pcm_16k.len() as u64 * 1000) / WHISPER_SAMPLE_RATE as u64,
                elapsed_ms: 50,
                rtf: 0.05,
                tokens: vec![1, 2],
            })
        }
    }

    #[test]
    fn dive_caption_matches_contracts_s3_shape() {
        let ev = DiveCaptionEvent::new("sess_1", "scroll down", true, "whisper", Some(0.95));
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["session_id"], "sess_1");
        assert_eq!(v["text"], "scroll down");
        assert_eq!(v["is_final"], true);
        assert_eq!(v["engine"], "whisper");
        assert!(v["ts"].as_str().unwrap().contains('T'));
    }

    #[test]
    fn gain_staging_boosts_quiet_mic_removes_dc_and_never_clips() {
        let mut quiet = vec![0.0f32; 1600];
        for (i, s) in quiet.iter_mut().enumerate() {
            let t = i as f32 / 16_000.0;
            *s = 0.01 + 0.008 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
        }
        let staged = gain_stage_pcm(&quiet, GainStageConfig::default());
        let mean: f32 = staged.iter().sum::<f32>() / staged.len() as f32;
        let peak = staged.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        let rms = (staged.iter().map(|&x| x * x).sum::<f32>() / staged.len() as f32).sqrt();
        assert!(mean.abs() < 1e-4, "DC offset not removed: {mean}");
        assert!(peak <= 0.851, "peak clipped: {peak}");
        assert!(rms > 0.04, "quiet signal was not boosted enough: {rms}");

        let silence = vec![0.0001f32; 1600];
        let staged_sil = gain_stage_pcm(&silence, GainStageConfig::default());
        assert!(staged_sil.iter().all(|&x| x.abs() < 0.001));
    }

    #[test]
    fn downmix_and_resample_produce_16k_mono() {
        let stereo: Vec<f32> = (0..480)
            .flat_map(|i| {
                let v = i as f32 / 480.0;
                [v, -v]
            })
            .collect();
        let mono = downmix_to_mono(&stereo, 2);
        assert_eq!(mono.len(), 480);
        assert!(mono.iter().all(|&x| x.abs() < 1e-6));

        let src: Vec<f32> = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
        let dst = resample_linear(&src, 48_000, 16_000);
        assert!((dst.len() as isize - 16_000).abs() <= 1);
    }

    #[test]
    fn verify_sha256_rejects_mismatch_and_missing() {
        let dir = std::env::temp_dir().join(format!("maos_voice_sha_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("model.onnx");
        std::fs::write(&file, b"hello").unwrap();
        let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        verify_file_sha256(&file, good, "voice.model_path").unwrap();
        let err = verify_file_sha256(&file, "deadbeef", "voice.model_path").unwrap_err();
        assert!(err.to_string().to_lowercase().contains("sha256"));
        let err_missing =
            verify_file_sha256(&dir.join("missing.onnx"), good, "voice.model_path").unwrap_err();
        assert!(err_missing.to_string().to_lowercase().contains("voice"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mic_denied_returns_clear_error() {
        let voice = PushToTalkVoice::new(
            Arc::new(DeniedCapture),
            Arc::new(EchoTranscriber),
            GainStageConfig::default(),
            "whisper",
            "Ctrl+Alt+M",
        );
        let err = voice.start("sess_denied").unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("mic denied"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn push_to_talk_emits_partial_and_final_captions_and_supports_cancel() {
        let voice = PushToTalkVoice::new(
            Arc::new(FixedCapture(vec![0.02; 16_000])),
            Arc::new(EchoTranscriber),
            GainStageConfig::default(),
            "whisper",
            "Ctrl+Alt+M",
        );
        let sid = voice.start("sess_ok").unwrap();
        assert!(voice.start("sess_dup").is_err());
        let events = Mutex::new(Vec::new());
        let resp = voice
            .stop(Some(&sid), false, &mut |ev| events.lock().unwrap().push(ev))
            .unwrap();
        assert!(!resp.cancelled);
        assert_eq!(resp.final_text, "open notepad");
        let captured = events.into_inner().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(!captured[0].is_final);
        assert!(captured[1].is_final);
        assert_eq!(captured[1].engine, "whisper");

        let sid2 = voice.start("sess_cancel").unwrap();
        let mut cancel_events = Vec::new();
        let resp2 = voice
            .stop(Some(&sid2), true, &mut |ev| cancel_events.push(ev))
            .unwrap();
        assert!(resp2.cancelled);
        assert!(resp2.final_text.is_empty());
        assert!(cancel_events.is_empty());
    }

    #[test]
    fn wer_computation_handles_punctuation_and_case() {
        assert_eq!(compute_wer("Open Notepad!", "open notepad"), (0, 2));
        assert_eq!(
            compute_wer("rename this file notes", "rename these file nodes"),
            (2, 4)
        );
    }

    #[test]
    fn silence_hallucinations_and_short_taps_are_suppressed() {
        assert!(is_silence_hallucination("you", 900, 0.05));
        assert!(is_silence_hallucination("You.", 1200, 0.05));
        assert!(is_silence_hallucination("[BLANK_AUDIO]", 1500, 0.05));
        assert!(is_silence_hallucination("Thank you.", 1200, 0.03));
        assert!(is_silence_hallucination("...", 800, 0.02));
        assert!(!is_silence_hallucination("open calculator", 900, 0.05));
        assert!(!is_silence_hallucination("you open calculator", 1500, 0.05));
        assert!(!is_silence_hallucination("scroll down", 800, 0.05));

        let voice = PushToTalkVoice::new(
            Arc::new(FixedCapture(vec![0.05; 1000])), // 62 ms tap (< 250 ms)
            Arc::new(EchoTranscriber),
            GainStageConfig::default(),
            "whisper",
            "Ctrl+Shift+S",
        );
        let sid = voice.start("sess_tap").unwrap();
        let mut events = Vec::new();
        let resp = voice.stop(Some(&sid), false, &mut |ev| events.push(ev)).unwrap();
        assert!(resp.final_text.is_empty());
        assert!(!resp.cancelled);
        assert!(events.is_empty(), "short tap must emit no caption events");
    }

    #[test]
    fn cpal_capture_gate_discards_frames_while_speaking_and_during_cooldown() {
        let gate = Arc::new(crate::tts::VoiceSpeechGate::new());
        let buffer = Mutex::new(Vec::<f32>::new());
        let frame = [0.25f32; 320];

        // 1. Active TTS playback -> 0 samples captured.
        let guard = gate.begin_speaking(crate::tts::POST_PLAYBACK_COOLDOWN_MS);
        push_captured_mono_if_unmuted(&buffer, &frame, Some(&gate));
        assert!(
            buffer.lock().unwrap().is_empty(),
            "audio frames during TTS speaking must be discarded"
        );

        // 2. Immediately after playback ends, within acoustic cooldown -> 0 samples captured.
        guard.finish();
        assert!(gate.is_muted());
        push_captured_mono_if_unmuted(&buffer, &frame, Some(&gate));
        assert!(
            buffer.lock().unwrap().is_empty(),
            "audio frames during post-playback cooldown must be discarded"
        );

        // 3. After cooldown expires -> frames are captured normally.
        gate.advance_test_clock_ms(crate::tts::POST_PLAYBACK_COOLDOWN_MS + 1);
        assert!(!gate.is_muted());
        push_captured_mono_if_unmuted(&buffer, &frame, Some(&gate));
        assert_eq!(buffer.lock().unwrap().len(), frame.len());
    }

    #[test]
    fn push_to_talk_start_barges_in_and_unmutes_capture() {
        let gate = Arc::new(crate::tts::VoiceSpeechGate::new());
        let _speaking = gate.begin_speaking(crate::tts::POST_PLAYBACK_COOLDOWN_MS);
        assert!(gate.is_speaking());
        assert!(gate.is_muted());

        let voice = PushToTalkVoice::new(
            Arc::new(FixedCapture(vec![0.02; 16_000])),
            Arc::new(EchoTranscriber),
            GainStageConfig::default(),
            "whisper",
            "Ctrl+Shift+S",
        )
        .with_speech_gate(Arc::clone(&gate));

        let sid = voice.start("sess_barge").unwrap();
        assert!(!gate.is_speaking(), "barge-in must clear active TTS speaking");
        assert!(!gate.is_muted(), "barge-in must clear cooldown and unmute mic");
        assert_eq!(gate.cooldown_until_ms(), 0);

        let mut events = Vec::new();
        let resp = voice.stop(Some(&sid), false, &mut |ev| events.push(ev)).unwrap();
        assert_eq!(resp.final_text, "open notepad");

        // Also test barge-in while inside post-playback cooldown.
        let guard2 = gate.begin_speaking(crate::tts::POST_PLAYBACK_COOLDOWN_MS);
        guard2.finish();
        assert!(gate.is_muted());
        let sid2 = voice.start("sess_barge_cooldown").unwrap();
        assert!(!gate.is_muted());
        let _ = voice.stop(Some(&sid2), true, &mut |_| {}).unwrap();
    }

    #[test]
    #[ignore = "requires local whisper-base.en ONNX bundle at C:\\maos-research\\whisper-base.en-onnx"]
    fn whisper_wav_fixture_exact_transcript_and_wer_gate() {
        let model_dir = std::env::var("MAOS_WHISPER_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(r"C:\maos-research\whisper-base.en-onnx"));
        let raw_dir = std::env::var("MAOS_VOICE_WAV_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(r"C:\maos-research\earlybird-convert\recordings\quiet\16k_raw"));
        let labels_path = std::env::var("MAOS_VOICE_LABELS")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(r"C:\maos-research\earlybird-convert\labels.json"));

        let enc_path = model_dir.join("onnx").join("encoder_model.onnx");
        let enc_sha = compute_file_sha256_chunked(&enc_path).unwrap();
        let dec_path = model_dir.join("onnx").join("decoder_model_merged.onnx");
        let dec_sha = compute_file_sha256_chunked(&dec_path).unwrap();
        let tok_path = model_dir.join("tokenizer.json");
        let tok_sha = compute_file_sha256_chunked(&tok_path).unwrap();

        let cfg = VoiceConfig {
            enabled: true,
            hotkey: "Ctrl+Alt+M".to_owned(),
            engine: "whisper".to_owned(),
            model_path: Some(model_dir),
            model_sha256: Some(enc_sha.clone()),
            decoder_path: Some(dec_path),
            decoder_sha256: Some(dec_sha.clone()),
            tokenizer_path: Some(tok_path),
            tokenizer_sha256: Some(tok_sha.clone()),
            sample_rate: 16_000,
            threads: 2,
            ..VoiceConfig::default()
        };
        let engine = WhisperOnnxEngine::load(&cfg).unwrap();

        // 1. Exact WAV fixture check (take01.wav -> "open notepad and type hello").
        let take01 = gain_stage_pcm(
            &read_wav_mono_16k(&raw_dir.join("take01.wav")).unwrap(),
            GainStageConfig::default(),
        );
        let mut fixture_events = Vec::new();
        let res01 = engine
            .transcribe("fixture_01", &take01, &mut |ev| fixture_events.push(ev))
            .unwrap();
        assert_eq!(
            normalize_wer_words(&res01.text),
            normalize_wer_words("open notepad and type hello"),
            "take01 mismatch: {:?}",
            res01.text
        );
        assert!(fixture_events.iter().any(|e| e.is_final && e.engine == "whisper"));

        // 2. Full 32-take WER + RTF gate (excluding take08, take14, take18, take32).
        let excluded: HashSet<&str> =
            ["take08.wav", "take14.wav", "take18.wav", "take32.wav"]
                .into_iter()
                .collect();
        let labels_raw = std::fs::read_to_string(&labels_path).unwrap();
        let labels: Value = serde_json::from_str(&labels_raw).unwrap();
        let map = labels.as_object().unwrap();

        let mut total_errs = 0usize;
        let mut total_words = 0usize;
        let mut total_audio_ms = 0u64;
        let mut total_elapsed_ms = 0u64;
        let mut evaluated = 0usize;
        let mut names: Vec<&String> = map.keys().collect();
        names.sort();

        for fname in names {
            if excluded.contains(fname.as_str()) {
                continue;
            }
            let row = &map[fname];
            let intended = row.get("intended").and_then(Value::as_str).unwrap_or("");
            if intended.is_empty() {
                continue;
            }
            let wav_path = raw_dir.join(fname);
            if !wav_path.is_file() {
                continue;
            }
            let pcm = gain_stage_pcm(&read_wav_mono_16k(&wav_path).unwrap(), GainStageConfig::default());
            let mut evs = Vec::new();
            let res = engine.transcribe(fname, &pcm, &mut |ev| evs.push(ev)).unwrap();
            let (d, n) = compute_wer(intended, &res.text);
            total_errs += d;
            total_words += n;
            total_audio_ms += res.audio_ms;
            total_elapsed_ms += res.elapsed_ms;
            evaluated += 1;
            if d > 0 {
                eprintln!(
                    "MISS {fname}: ref={intended:?} hyp={:?} (d={d}/{n}) rtf={:.3}",
                    res.text, res.rtf
                );
            }
        }

        let wer = 100.0 * total_errs as f64 / total_words.max(1) as f64;
        let rtf = total_elapsed_ms as f64 / total_audio_ms.max(1) as f64;
        eprintln!(
            "DV-06 WHISPER BASE.EN (RUST, GAIN-STAGED): takes={evaluated} errs={total_errs}/{total_words} WER={wer:.2}% elapsed={total_elapsed_ms}ms audio={total_audio_ms}ms RTF={rtf:.3}"
        );
        eprintln!("SHA256 encoder={enc_sha} decoder={dec_sha} tokenizer={tok_sha}");
        assert!(evaluated == 32, "expected 32 takes, got {evaluated}");
        assert!(wer <= 10.0, "WER gate failed: {wer:.2}% > 10.0%");
        assert!(rtf <= 0.5, "RTF gate failed: {rtf:.3} > 0.500");
    }
}
