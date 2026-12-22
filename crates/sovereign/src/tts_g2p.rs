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
// Ported from Paradee-8M-v1.3 (`C:\maos-research\paradee\paradee\g2p.py` and
// `paradee\tts.py`, Apache-2.0) to 100% safe pure Rust with zero Python and
// zero GPL eSpeak dependencies.

//! Pure-Rust Grapheme-to-Phoneme (G2P) pipeline for Paradee-8M-v1.3.

use flate2::read::GzDecoder;
use serde::Deserialize;
use sovereign_kb::ort::logging::LogLevel;
use sovereign_kb::ort::session::Session;
use sovereign_kb::ort::value::Tensor;
use sovereign_kb::shared_ort_environment;
use sovereign_types::{Result, SovereignError};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Mutex;

const MAX_G2P_WORD_CHARS: usize = 60;
pub const PARADEE_MAX_PHONEME_CHARS: usize = 510;

#[derive(Debug, Deserialize)]
struct RawG2pJson {
    vocab: RawVocab,
    numbers: HashMap<String, HashMap<String, String>>,
    lexicon: HashMap<String, RawLexiconLang>,
}

#[derive(Debug, Deserialize)]
struct RawVocab {
    #[serde(rename = "in")]
    input: Vec<String>,
    #[serde(rename = "out")]
    output: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawLexiconLang {
    w: HashMap<String, String>,
    c: HashMap<String, String>,
}

#[derive(Debug, Clone)]
struct LexiconLang {
    words: HashMap<String, String>,
    context: HashMap<(String, String, String), String>,
}

/// Parsed contents of Paradee's `g2p.json.gz`.
#[derive(Debug, Clone)]
pub struct G2pAssets {
    pub vocab_in: HashMap<String, i64>,
    pub vocab_out: Vec<String>,
    pub unk_id: i64,
    pub s1_id: i64,
    pub s2_id: i64,
    pub numbers: HashMap<String, HashMap<String, String>>,
    lexicon: HashMap<String, LexiconLang>,
}

impl G2pAssets {
    /// Load and parse `g2p.json.gz` from disk without any network access.
    pub fn from_gzip_file(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| {
            SovereignError::Unavailable(format!(
                "failed opening Paradee g2p.json.gz '{}': {e}",
                path.display()
            ))
        })?;
        let gz = GzDecoder::new(BufReader::new(file));
        let raw: RawG2pJson = serde_json::from_reader(gz).map_err(|e| {
            SovereignError::InvalidInput(format!(
                "invalid Paradee g2p.json.gz '{}': {e}",
                path.display()
            ))
        })?;
        Self::from_raw(raw)
    }

    /// Load and parse gzipped JSON bytes (primarily for deterministic unit tests).
    pub fn from_gzip_bytes(bytes: &[u8]) -> Result<Self> {
        let gz = GzDecoder::new(bytes);
        let raw: RawG2pJson = serde_json::from_reader(gz).map_err(|e| {
            SovereignError::InvalidInput(format!("invalid gzipped g2p JSON: {e}"))
        })?;
        Self::from_raw(raw)
    }

    fn from_raw(raw: RawG2pJson) -> Result<Self> {
        let mut vocab_in = HashMap::with_capacity(raw.vocab.input.len());
        for (idx, tok) in raw.vocab.input.into_iter().enumerate() {
            vocab_in.insert(tok, idx as i64);
        }
        let unk_id = *vocab_in.get("<unk>").ok_or_else(|| {
            SovereignError::InvalidInput("Paradee g2p.json.gz missing <unk> input token".to_owned())
        })?;
        let s1_id = *vocab_in.get("<s1>").ok_or_else(|| {
            SovereignError::InvalidInput("Paradee g2p.json.gz missing <s1> input token".to_owned())
        })?;
        let s2_id = *vocab_in.get("<s2>").ok_or_else(|| {
            SovereignError::InvalidInput("Paradee g2p.json.gz missing <s2> input token".to_owned())
        })?;

        let mut lexicon = HashMap::with_capacity(raw.lexicon.len());
        for (lang, entry) in raw.lexicon {
            let mut context = HashMap::with_capacity(entry.c.len());
            for (k, v) in entry.c {
                let mut parts = k.splitn(3, '\t');
                if let (Some(w), Some(before), Some(after)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    context.insert(
                        (w.to_owned(), before.to_owned(), after.to_owned()),
                        v,
                    );
                }
            }
            lexicon.insert(
                lang,
                LexiconLang {
                    words: entry.w,
                    context,
                },
            );
        }

        Ok(Self {
            vocab_in,
            vocab_out: raw.vocab.output,
            unk_id,
            s1_id,
            s2_id,
            numbers: raw.numbers,
            lexicon,
        })
    }

    pub fn lookup_context(&self, lang: &str, word: &str, before: &str, after: &str) -> Option<&str> {
        let lang_lex = self.lexicon.get(lang)?;
        if let Some(hit) =
            lang_lex
                .context
                .get(&(word.to_owned(), before.to_owned(), after.to_owned()))
        {
            return Some(hit.as_str());
        }
        let lower = word.to_lowercase();
        if lower != word {
            if let Some(hit) = lang_lex
                .context
                .get(&(lower, before.to_owned(), after.to_owned()))
            {
                return Some(hit.as_str());
            }
        }
        None
    }

    pub fn lookup_word(&self, lang: &str, word: &str) -> Option<&str> {
        let lang_lex = self.lexicon.get(lang)?;
        if let Some(hit) = lang_lex.words.get(word) {
            return Some(hit.as_str());
        }
        let lower = word.to_lowercase();
        if lower != word {
            if let Some(hit) = lang_lex.words.get(&lower) {
                return Some(hit.as_str());
            }
        }
        None
    }

    pub fn encode_row(&self, lang: &str, before: &str, word: &str, after: &str) -> Vec<i64> {
        let lang_key = format!("<{lang}>");
        let lang_id = *self.vocab_in.get(&lang_key).unwrap_or(&self.unk_id);
        let before_id = *self.vocab_in.get(before).unwrap_or(&self.unk_id);
        let after_id = *self.vocab_in.get(after).unwrap_or(&self.unk_id);

        let lowered = word.to_lowercase();
        let mut row = Vec::with_capacity(5 + lowered.chars().count().min(MAX_G2P_WORD_CHARS));
        row.push(lang_id);
        row.push(before_id);
        row.push(self.s1_id);
        let mut buf = [0u8; 4];
        for ch in lowered.chars().take(MAX_G2P_WORD_CHARS) {
            let key = ch.encode_utf8(&mut buf);
            row.push(*self.vocab_in.get(key).unwrap_or(&self.unk_id));
        }
        row.push(self.s2_id);
        row.push(after_id);
        row
    }
}

/// Abstract word-level neural G2P backend so unit tests can stub `g2p.onnx`.
pub trait G2pModelBackend: Send + Sync {
    fn infer_batch(
        &self,
        assets: &G2pAssets,
        items: &[(String, String, String, String)],
    ) -> Result<Vec<String>>;
}

/// CPU-only ONNX Runtime implementation of Paradee's `g2p.onnx`.
pub struct OrtG2pModel {
    session: Mutex<Session>,
}

impl OrtG2pModel {
    pub fn load(onnx_path: &Path, threads: u32) -> Result<Self> {
        let env = shared_ort_environment()?;
        let session = Session::builder(env)
            .map_err(|e| SovereignError::Unavailable(format!("ORT g2p builder: {e}")))?
            .with_log_level(LogLevel::Error)
            .map_err(|e| SovereignError::Unavailable(format!("ORT g2p log level: {e}")))?
            .with_intra_threads(threads.max(1) as usize)
            .map_err(|e| SovereignError::Unavailable(format!("ORT g2p threads: {e}")))?
            .commit_from_file(onnx_path)
            .map_err(|e| {
                SovereignError::Unavailable(format!(
                    "failed loading Paradee g2p.onnx '{}': {e}",
                    onnx_path.display()
                ))
            })?;
        Ok(Self {
            session: Mutex::new(session),
        })
    }
}

impl G2pModelBackend for OrtG2pModel {
    fn infer_batch(
        &self,
        assets: &G2pAssets,
        items: &[(String, String, String, String)],
    ) -> Result<Vec<String>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<Vec<i64>> = items
            .iter()
            .map(|(lang, before, word, after)| assets.encode_row(lang, before, word, after))
            .collect();
        let batch = rows.len();
        let max_len = rows.iter().map(Vec::len).max().unwrap_or(0);
        if max_len == 0 {
            return Ok(vec![String::new(); batch]);
        }

        let mut chars_flat = vec![0i64; batch * max_len];
        let mut pad_flat = vec![true; batch * max_len];
        for (i, row) in rows.iter().enumerate() {
            let offset = i * max_len;
            chars_flat[offset..offset + row.len()].copy_from_slice(row);
            for slot in &mut pad_flat[offset..offset + row.len()] {
                *slot = false;
            }
        }

        let chars_tensor = Tensor::from_array(([batch, max_len], chars_flat))
            .map_err(|e| SovereignError::Internal(format!("ORT g2p chars tensor: {e}")))?;
        let pad_tensor = Tensor::from_array(([batch, max_len], pad_flat))
            .map_err(|e| SovereignError::Internal(format!("ORT g2p pad tensor: {e}")))?;

        let mut session = self
            .session
            .lock()
            .map_err(|_| SovereignError::Internal("Paradee g2p session mutex poisoned".to_owned()))?;
        let outputs = session
            .run(vec![
                (Cow::Borrowed("chars"), chars_tensor.into_dyn()),
                (Cow::Borrowed("pad"), pad_tensor.into_dyn()),
            ])
            .map_err(|e| SovereignError::Internal(format!("ORT g2p inference failed: {e}")))?;
        let best_val = outputs.get("best").ok_or_else(|| {
            SovereignError::Internal("Paradee g2p.onnx missing 'best' output".to_owned())
        })?;
        let (shape, data) = best_val
            .try_extract_tensor::<i64>()
            .map_err(|e| SovereignError::Internal(format!("ORT g2p extract best: {e}")))?;
        let stride = shape
            .get(1)
            .copied()
            .map(|d| d.max(0) as usize)
            .unwrap_or_else(|| data.len() / batch.max(1));

        let mut results = Vec::with_capacity(batch);
        for (i, row) in rows.iter().enumerate() {
            let start = i.saturating_mul(stride);
            let end = (start + stride).min(data.len());
            if start >= end {
                results.push(String::new());
            } else {
                results.push(ctc_decode(&data[start..end], row.len(), &assets.vocab_out));
            }
        }
        Ok(results)
    }
}

/// CTC decode one row: merge consecutive repeats, drop blank (`0`), bounded to `3 * row_len`.
pub fn ctc_decode(best_row: &[i64], row_len: usize, vocab_out: &[String]) -> String {
    let limit = best_row.len().min(row_len.saturating_mul(3));
    let mut out = String::new();
    let mut prev = 0i64;
    for &k in &best_row[..limit] {
        if k != prev && k != 0 {
            if let Ok(idx) = usize::try_from(k) {
                if let Some(tok) = vocab_out.get(idx) {
                    out.push_str(tok);
                }
            }
        }
        prev = k;
    }
    out
}

/// Pure-Rust Paradee G2P engine combining `g2p.json.gz` lexicons/numbers with `g2p.onnx`.
pub struct ParadeeG2p {
    assets: G2pAssets,
    backend: Box<dyn G2pModelBackend>,
}

impl ParadeeG2p {
    pub fn load(g2p_json_gz: &Path, g2p_onnx: &Path, threads: u32) -> Result<Self> {
        let assets = G2pAssets::from_gzip_file(g2p_json_gz)?;
        let backend = OrtG2pModel::load(g2p_onnx, threads)?;
        Ok(Self {
            assets,
            backend: Box::new(backend),
        })
    }

    pub fn with_backend(assets: G2pAssets, backend: Box<dyn G2pModelBackend>) -> Self {
        Self { assets, backend }
    }

    /// Map `config.json` language codes (`"fr-fr"` -> `"fr"`) to `g2p.json.gz` keys.
    pub fn normalize_lang(lang: &str) -> &str {
        match lang {
            "fr-fr" | "fr" => "fr",
            "hi" => "hi",
            "es" => "es",
            "en-gb" => "en-gb",
            _ => "en-us",
        }
    }

    /// Convert a single sentence into Paradee phonemes.
    pub fn phonemize_sentence(&self, text: &str, lang: &str) -> Result<String> {
        let norm_lang = Self::normalize_lang(lang);
        match norm_lang {
            "en-us" | "en-gb" => self.phonemize_english_sentence(text, norm_lang),
            "hi" | "fr" | "es" => self.phonemize_romance_or_hindi_sentence(text, norm_lang),
            _ => self.phonemize_english_sentence(text, "en-us"),
        }
    }

    /// Split `text` into sentences and 510-phoneme-char chunks ready for `paradee_int8.onnx`.
    pub fn phonemize_chunks(&self, text: &str, lang: &str) -> Result<Vec<String>> {
        let mut chunks = Vec::new();
        for sentence in split_sentences(text) {
            let phonemes = self.phonemize_sentence(&sentence, lang)?;
            for chunk in chunk_phonemes(&phonemes, PARADEE_MAX_PHONEME_CHARS) {
                if !chunk.is_empty() {
                    chunks.push(chunk);
                }
            }
        }
        Ok(chunks)
    }

    fn resolve_word_batch(
        &self,
        lang: &str,
        jobs: &[(String, String, String)],
    ) -> Result<Vec<String>> {
        let mut out: Vec<Option<String>> = vec![None; jobs.len()];
        let mut todo_indices = Vec::new();
        let mut todo_items = Vec::new();

        for (idx, (word, before, after)) in jobs.iter().enumerate() {
            if let Some(hit) = self.assets.lookup_context(lang, word, before, after) {
                out[idx] = Some(hit.to_owned());
                continue;
            }
            if let Some(hit) = self.assets.lookup_word(lang, word) {
                out[idx] = Some(hit.to_owned());
                continue;
            }
            if matches!(lang, "en-us" | "en-gb") && word.eq_ignore_ascii_case("a") {
                out[idx] = Some("ɐ".to_owned());
                continue;
            }
            todo_indices.push(idx);
            todo_items.push((
                lang.to_owned(),
                before.clone(),
                word.clone(),
                after.clone(),
            ));
        }

        if !todo_items.is_empty() {
            let inferred = self.backend.infer_batch(&self.assets, &todo_items)?;
            for (idx, phonemes) in todo_indices.into_iter().zip(inferred) {
                out[idx] = Some(phonemes);
            }
        }

        Ok(out
            .into_iter()
            .map(|opt| opt.unwrap_or_default())
            .collect())
    }

    fn phonemize_english_sentence(&self, text: &str, lang: &str) -> Result<String> {
        let prepared = preprocess_english(text);
        if prepared.trim().is_empty() {
            return Ok(String::new());
        }

        let raw_tokens: Vec<&str> = prepared.split_whitespace().collect();
        let words = extract_words(&raw_tokens);
        let contexts = compute_contexts(&words);

        enum EngPart {
            Job(usize),
        }
        struct PlanEntry {
            lead: String,
            parts: Option<Vec<EngPart>>,
            trail: String,
        }

        let mut jobs: Vec<(String, String, String)> = Vec::new();
        let mut plan: Vec<PlanEntry> = Vec::with_capacity(raw_tokens.len());

        for ((raw, winfo), ctx) in raw_tokens.iter().zip(words.iter()).zip(contexts.iter()) {
            let Some(ref core) = winfo.core else {
                plan.push(PlanEntry {
                    lead: (*raw).to_owned(),
                    parts: None,
                    trail: String::new(),
                });
                continue;
            };
            let byte_start = raw.find(core.as_str()).unwrap_or(0);
            let lead = raw[..byte_start].to_owned();
            let trail = raw[byte_start + core.len()..].to_owned();
            let (before, after) = ctx.clone().unwrap_or_else(|| ("#".to_owned(), "#".to_owned()));

            // Keep hyphenated words intact if present in lexicon, otherwise split on '-'
            // so compound words like "dry-run" or "read-only" sound natural.
            let subwords: Vec<&str> = if core.contains('-') && self.assets.lookup_word(lang, core).is_none()
            {
                core.split('-')
                    .map(|s| s.trim_matches('\''))
                    .filter(|s| s.chars().any(char::is_alphanumeric))
                    .collect()
            } else {
                vec![core.as_str()]
            };

            if subwords.is_empty() {
                plan.push(PlanEntry {
                    lead: (*raw).to_owned(),
                    parts: None,
                    trail: String::new(),
                });
                continue;
            }

            let mut parts = Vec::with_capacity(subwords.len());
            for (k, sub) in subwords.iter().enumerate() {
                let b = if k == 0 { before.clone() } else { "#".to_owned() };
                let a = if k + 1 == subwords.len() {
                    after.clone()
                } else {
                    "#".to_owned()
                };
                let job_id = jobs.len();
                jobs.push(((*sub).to_owned(), b, a));
                parts.push(EngPart::Job(job_id));
            }
            plan.push(PlanEntry {
                lead,
                parts: Some(parts),
                trail,
            });
        }

        let resolved = self.resolve_word_batch(lang, &jobs)?;
        let mut out = Vec::with_capacity(plan.len());
        for entry in plan {
            match entry.parts {
                None => out.push(entry.lead),
                Some(parts) => {
                    let joined: Vec<&str> = parts
                        .into_iter()
                        .map(|EngPart::Job(id)| resolved[id].as_str())
                        .collect();
                    out.push(format!("{}{}{}", entry.lead, joined.join(" "), entry.trail));
                }
            }
        }
        Ok(out.join(" ").replace('-', ""))
    }

    fn compose_number(&self, n: u64, lang: &str, before: &str) -> Result<String> {
        let table = self.assets.numbers.get(lang).ok_or_else(|| {
            SovereignError::InvalidInput(format!(
                "Paradee g2p.json.gz missing numbers table for '{lang}'"
            ))
        })?;
        let mut parts = match lang {
            "hi" => compose_hi(n, table),
            "fr" => compose_fr(n, table, true),
            "es" => compose_es(n, table),
            _ => Vec::new(),
        };
        if lang == "es" {
            let mut soft: Vec<String> = Vec::with_capacity(parts.len());
            for (k, p) in parts.into_iter().enumerate() {
                let prev_ch = if k == 0 {
                    before.to_owned()
                } else {
                    soft[k - 1]
                        .chars()
                        .last()
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "#".to_owned())
                };
                soft.push(spanish_soften(&p, &prev_ch));
            }
            parts = soft;
        }
        Ok(parts.join(" "))
    }

    fn phonemize_romance_or_hindi_sentence(&self, text: &str, lang: &str) -> Result<String> {
        let normalized = preprocess_romance_or_hindi(text, lang);
        if normalized.trim().is_empty() {
            return Ok(String::new());
        }

        let raw_tokens: Vec<&str> = normalized.split_whitespace().collect();
        let words = extract_words(&raw_tokens);
        let contexts = compute_contexts(&words);

        enum PieceKind {
            Text(String),
            Job(usize),
        }
        struct PlanEntry {
            lead: String,
            ids: Option<Vec<PieceKind>>,
            trail: String,
        }

        let mut jobs: Vec<(String, String, String)> = Vec::new();
        let mut plan: Vec<PlanEntry> = Vec::with_capacity(raw_tokens.len());

        for ((raw, winfo), ctx) in raw_tokens.iter().zip(words.iter()).zip(contexts.iter()) {
            let Some(ref core) = winfo.core else {
                plan.push(PlanEntry {
                    lead: (*raw).to_owned(),
                    ids: None,
                    trail: String::new(),
                });
                continue;
            };
            let byte_start = raw.find(core.as_str()).unwrap_or(0);
            let lead = raw[..byte_start].to_owned();
            let trail = raw[byte_start + core.len()..].to_owned();
            let (before, after) = ctx.clone().unwrap_or_else(|| ("#".to_owned(), "#".to_owned()));

            let segments = split_digits_and_nondigits(core);
            let mut filtered_parts: Vec<(bool, &str)> = Vec::new();
            for (is_digits, seg) in segments {
                if is_digits {
                    filtered_parts.push((true, seg));
                } else {
                    let trimmed = seg.trim_matches(|c| matches!(c, '-' | '.' | ',' | '/' | ':'));
                    if trimmed.chars().any(char::is_alphanumeric) {
                        filtered_parts.push((false, trimmed));
                    }
                }
            }

            if filtered_parts.is_empty() {
                plan.push(PlanEntry {
                    lead: (*raw).to_owned(),
                    ids: None,
                    trail: String::new(),
                });
                continue;
            }

            let mut ids = Vec::with_capacity(filtered_parts.len());
            for (idx, (is_digits, piece)) in filtered_parts.iter().enumerate() {
                let first = idx == 0;
                let last = idx + 1 == filtered_parts.len();
                if *is_digits {
                    if piece.len() < 10 {
                        let val = piece.parse::<u64>().unwrap_or(0);
                        let spoken = self.compose_number(
                            val,
                            lang,
                            if first { &before } else { "#" },
                        )?;
                        ids.push(PieceKind::Text(spoken));
                    } else {
                        let mut digit_words = Vec::with_capacity(piece.len());
                        for ch in piece.chars() {
                            if let Some(d) = ch.to_digit(10) {
                                digit_words.push(self.compose_number(u64::from(d), lang, "#")?);
                            }
                        }
                        ids.push(PieceKind::Text(digit_words.join(" ")));
                    }
                } else {
                    let job_id = jobs.len();
                    jobs.push((
                        (*piece).to_owned(),
                        if first { before.clone() } else { "#".to_owned() },
                        if last { after.clone() } else { "#".to_owned() },
                    ));
                    ids.push(PieceKind::Job(job_id));
                }
            }
            plan.push(PlanEntry {
                lead,
                ids: Some(ids),
                trail,
            });
        }

        let resolved = self.resolve_word_batch(lang, &jobs)?;
        let mut out = Vec::with_capacity(plan.len());
        for entry in plan {
            match entry.ids {
                None => out.push(entry.lead),
                Some(ids) => {
                    let joined: Vec<&str> = ids
                        .iter()
                        .map(|p| match p {
                            PieceKind::Text(s) => s.as_str(),
                            PieceKind::Job(id) => resolved[*id].as_str(),
                        })
                        .collect();
                    out.push(format!("{}{}{}", entry.lead, joined.join(" "), entry.trail));
                }
            }
        }
        Ok(out.join(" ").replace('-', ""))
    }
}

/// Normalize smart apostrophes (`’` -> `'`) and strip zero-width format characters.
pub fn normalize_apostrophes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{2019}' | '\u{2018}' => out.push('\''),
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Match `paradee/g2p.py:_is_edge` (`PSZ` categories + zero-width format chars)
/// while preserving letters, digits, and Unicode combining marks (e.g. Hindi matras).
pub fn is_edge_char(c: char) -> bool {
    if c.is_whitespace() || matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}') {
        return true;
    }
    if c.is_ascii_punctuation() {
        return true;
    }
    if c.is_alphanumeric() {
        return false;
    }
    let cp = c as u32;
    matches!(
        cp,
        0x00A0..=0x00BF
            | 0x00D7
            | 0x00F7
            | 0x0964..=0x0965
            | 0x09F2..=0x09F3
            | 0x2000..=0x206F
            | 0x20A0..=0x20CF
            | 0x2100..=0x27BF
            | 0x2E00..=0x2E7F
            | 0x3000..=0x303F
            | 0xFE00..=0xFE0F
            | 0xFE10..=0xFE6F
            | 0xFF01..=0xFF0F
            | 0xFF1A..=0xFF20
            | 0xFF3B..=0xFF40
            | 0xFF5B..=0xFF65
            | 0x1F000..=0x1FAFF
            | 0xE0020..=0xE007F
    )
}

/// Trim edge punctuation/symbols/apostrophes while keeping word-internal apostrophes (`don't`, `it's`).
pub fn strip_word_edges(word: &str) -> &str {
    let start = word
        .char_indices()
        .find(|&(_, c)| !is_edge_char(c))
        .map(|(idx, _)| idx)
        .unwrap_or(word.len());
    if start >= word.len() {
        return "";
    }
    let end = word[start..]
        .char_indices()
        .rev()
        .find(|&(_, c)| !is_edge_char(c))
        .map(|(idx, c)| start + idx + c.len_utf8())
        .unwrap_or(start);
    &word[start..end]
}

#[derive(Debug, Clone)]
struct WordInfo {
    core: Option<String>,
    lead: bool,
    trail: bool,
}

fn extract_words(raw_tokens: &[&str]) -> Vec<WordInfo> {
    raw_tokens
        .iter()
        .map(|raw| {
            let core = strip_word_edges(raw);
            if core.is_empty() || !core.chars().any(char::is_alphanumeric) {
                WordInfo {
                    core: None,
                    lead: true,
                    trail: true,
                }
            } else {
                let idx = raw.find(core).unwrap_or(0);
                WordInfo {
                    core: Some(core.to_owned()),
                    lead: idx > 0,
                    trail: idx + core.len() < raw.len(),
                }
            }
        })
        .collect()
}

fn compute_contexts(words: &[WordInfo]) -> Vec<Option<(String, String)>> {
    let mut res = Vec::with_capacity(words.len());
    for (i, w) in words.iter().enumerate() {
        if w.core.is_none() {
            res.push(None);
            continue;
        }
        let before = if i == 0 || w.lead || words[i - 1].core.is_none() || words[i - 1].trail {
            "#".to_owned()
        } else {
            words[i - 1]
                .core
                .as_deref()
                .and_then(|s| s.chars().last())
                .map(|c| c.to_lowercase().collect())
                .unwrap_or_else(|| "#".to_owned())
        };
        let after =
            if i + 1 == words.len() || w.trail || words[i + 1].core.is_none() || words[i + 1].lead {
                "#".to_owned()
            } else {
                words[i + 1]
                    .core
                    .as_deref()
                    .and_then(|s| s.chars().next())
                    .map(|c| c.to_lowercase().collect())
                    .unwrap_or_else(|| "#".to_owned())
            };
        res.push(Some((before, after)));
    }
    res
}

fn split_digits_and_nondigits(input: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut cur_digit: Option<bool> = None;
    for (idx, ch) in input.char_indices() {
        let is_d = ch.is_ascii_digit();
        match cur_digit {
            None => {
                start = idx;
                cur_digit = Some(is_d);
            }
            Some(prev) if prev != is_d => {
                out.push((prev, &input[start..idx]));
                start = idx;
                cur_digit = Some(is_d);
            }
            Some(_) => {}
        }
    }
    if let Some(prev) = cur_digit {
        out.push((prev, &input[start..]));
    }
    out
}

/// Preprocess English text: normalize apostrophes, expand `%`, decimals, integers (`0..=999_999_999`),
/// long digit strings, and normalize unsupported symbols while keeping clause punctuation.
pub fn preprocess_english(text: &str) -> String {
    let normalized = normalize_apostrophes(text);
    // 1. Strip thousands commas strictly inside numbers (`1,234` -> `1234`).
    let no_thousands = strip_number_commas(&normalized);
    // 2. Replace `%` after digits (`50%` or `50 %`) -> `50 percent`.
    let with_percent = expand_english_percent(&no_thousands);

    // 3. Single-pass scan for decimals (`3.5`), currency (`$12`), integers/long digits, and symbols.
    let chars: Vec<char> = with_percent.chars().collect();
    let mut out = String::with_capacity(with_percent.len() + 16);
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_ascii_digit() {
            // Collect integer part.
            let int_start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let int_str: String = chars[int_start..i].iter().collect();

            // Check decimal `.digits` (not followed by `.digit`).
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                let frac_start = i + 1;
                let mut frac_end = frac_start;
                while frac_end < chars.len() && chars[frac_end].is_ascii_digit() {
                    frac_end += 1;
                }
                i = frac_end;
                let int_words = english_digits_or_number(&int_str);
                let frac_words = english_digit_by_digit(
                    &chars[frac_start..frac_end].iter().collect::<String>(),
                );
                push_spaced_words(&mut out, &format!("{int_words} point {frac_words}"));
            } else {
                let words = english_digits_or_number(&int_str);
                push_spaced_words(&mut out, &words);
            }
            continue;
        }

        match ch {
            '&' => push_spaced_words(&mut out, "and"),
            '+' => push_spaced_words(&mut out, "plus"),
            '@' => {
                let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
                let next_alnum = i + 1 < chars.len() && chars[i + 1].is_alphanumeric();
                if prev_alnum || next_alnum {
                    push_spaced_words(&mut out, "at");
                }
            }
            '%' => push_spaced_words(&mut out, "percent"),
            '/' | '\\' | '_' | '=' => {
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
            '*' | '#' | '~' | '^' | '`' | '[' | ']' | '{' | '}' | '<' | '>' | '|' | '$' => {}
            '–' => out.push('—'),
            _ => out.push(ch),
        }
        i += 1;
    }

    // Collapse multiple spaces cleanly.
    let mut collapsed = String::with_capacity(out.len());
    let mut prev_space = false;
    for ch in out.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    collapsed
}

fn push_spaced_words(out: &mut String, words: &str) {
    if !out.is_empty() && !out.ends_with(|c: char| c.is_whitespace() || matches!(c, '(' | '"' | '“')) {
        out.push(' ');
    }
    out.push_str(words);
    out.push(' ');
}

fn strip_number_commas(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    for i in 0..chars.len() {
        if chars[i] == ','
            && i > 0
            && chars[i - 1].is_ascii_digit()
            && i + 3 < chars.len()
            && chars[i + 1].is_ascii_digit()
            && chars[i + 2].is_ascii_digit()
            && chars[i + 3].is_ascii_digit()
            && (i + 4 == chars.len() || !chars[i + 4].is_ascii_digit())
        {
            continue;
        }
        out.push(chars[i]);
    }
    out
}

fn expand_english_percent(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len() + 8);
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            out.push(chars[i]);
            if i + 1 < chars.len() && chars[i + 1] == '%' {
                out.push_str(" percent");
                if chars.get(i + 2).is_some_and(|c| c.is_alphanumeric()) {
                    out.push(' ');
                }
                i += 2;
                continue;
            }
            if i + 2 < chars.len() && chars[i + 1] == ' ' && chars[i + 2] == '%' {
                out.push_str(" percent");
                if chars.get(i + 3).is_some_and(|c| c.is_alphanumeric()) {
                    out.push(' ');
                }
                i += 3;
                continue;
            }
        } else {
            out.push(chars[i]);
        }
        i += 1;
    }
    out
}

fn english_digits_or_number(digits: &str) -> String {
    if digits.len() >= 10 || (digits.len() > 1 && digits.starts_with('0')) {
        return english_digit_by_digit(digits);
    }
    match digits.parse::<u64>() {
        Ok(n) if n <= 999_999_999 => english_number_to_words(n),
        _ => english_digit_by_digit(digits),
    }
}

fn english_digit_by_digit(digits: &str) -> String {
    const DIGITS: [&str; 10] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ];
    digits
        .chars()
        .filter_map(|c| c.to_digit(10).map(|d| DIGITS[d as usize]))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Convert `0..=999_999_999` to English words.
pub fn english_number_to_words(n: u64) -> String {
    const ONES: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];

    fn under_thousand(n: u64, parts: &mut Vec<String>) {
        if n >= 100 {
            parts.push(ONES[(n / 100) as usize].to_owned());
            parts.push("hundred".to_owned());
        }
        let rem = n % 100;
        if rem >= 20 {
            parts.push(TENS[(rem / 10) as usize].to_owned());
            if !rem.is_multiple_of(10) {
                parts.push(ONES[(rem % 10) as usize].to_owned());
            }
        } else if rem > 0 {
            parts.push(ONES[rem as usize].to_owned());
        }
    }

    if n == 0 {
        return "zero".to_owned();
    }
    let mut parts = Vec::new();
    let millions = n / 1_000_000;
    let thousands = (n / 1_000) % 1_000;
    let rest = n % 1_000;
    if millions > 0 {
        under_thousand(millions, &mut parts);
        parts.push("million".to_owned());
    }
    if thousands > 0 {
        under_thousand(thousands, &mut parts);
        parts.push("thousand".to_owned());
    }
    if rest > 0 {
        under_thousand(rest, &mut parts);
    }
    parts.join(" ")
}

fn preprocess_romance_or_hindi(text: &str, lang: &str) -> String {
    let normalized_quotes = normalize_apostrophes(text);
    let mut out = String::with_capacity(normalized_quotes.len());
    let chars: Vec<char> = normalized_quotes.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        let mapped = match ch {
            '०' => '0',
            '१' => '1',
            '२' => '2',
            '३' => '3',
            '४' => '4',
            '५' => '5',
            '६' => '6',
            '७' => '7',
            '८' => '8',
            '९' => '9',
            '«' => '“',
            '»' => '”',
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' => continue,
            _ => ch,
        };
        out.push(mapped);
        if matches!(mapped, '।' | '॥') {
            if let Some(&next) = chars.get(idx + 1) {
                if !next.is_whitespace() {
                    out.push(' ');
                }
            }
        }
    }

    if lang == "fr" {
        out = collapse_french_thousands(&out);
    }

    let percent_word = match lang {
        "hi" => "प्रतिशत",
        "fr" => "pour cent",
        "es" => "por ciento",
        _ => "percent",
    };
    let pchars: Vec<char> = out.chars().collect();
    let mut final_out = String::with_capacity(out.len() + 16);
    let mut i = 0usize;
    while i < pchars.len() {
        if pchars[i].is_ascii_digit() {
            final_out.push(pchars[i]);
            if i + 1 < pchars.len() && pchars[i + 1] == '%' {
                final_out.push(' ');
                final_out.push_str(percent_word);
                i += 2;
                continue;
            }
            if i + 2 < pchars.len() && pchars[i + 1] == ' ' && pchars[i + 2] == '%' {
                final_out.push(' ');
                final_out.push_str(percent_word);
                i += 3;
                continue;
            }
        } else {
            final_out.push(pchars[i]);
        }
        i += 1;
    }
    final_out
}

fn collapse_french_thousands(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    for i in 0..chars.len() {
        if matches!(chars[i], ' ' | '\u{00A0}' | '\u{202F}')
            && i > 0
            && chars[i - 1].is_ascii_digit()
            && i + 3 < chars.len()
            && chars[i + 1].is_ascii_digit()
            && chars[i + 2].is_ascii_digit()
            && chars[i + 3].is_ascii_digit()
            && (i + 4 == chars.len() || !chars[i + 4].is_alphanumeric())
        {
            continue;
        }
        out.push(chars[i]);
    }
    out
}

fn unstress(s: &str) -> String {
    s.replace(['ˈ', 'ˌ'], "")
}

fn compose_hi(mut n: u64, table: &HashMap<String, String>) -> Vec<String> {
    if n < 100 {
        return table.get(&n.to_string()).cloned().into_iter().collect();
    }
    let mut out = Vec::new();
    for (div, name) in [(10_000_000u64, "crore"), (100_000, "lakh"), (1_000, "thousand")] {
        if n >= div {
            out.extend(compose_hi(n / div, table));
            if let Some(unit) = table.get(name) {
                out.push(unit.clone());
            }
            n %= div;
        }
    }
    if n >= 100 {
        if let Some(h) = table.get(&((n / 100) * 100).to_string()) {
            out.push(h.clone());
        }
        n %= 100;
    }
    if n > 0 {
        if let Some(rem) = table.get(&n.to_string()) {
            out.push(rem.clone());
        }
    }
    out
}

fn compose_fr(mut n: u64, table: &HashMap<String, String>, top: bool) -> Vec<String> {
    let mut out = Vec::new();
    for (div, one, many) in [
        (1_000_000_000u64, "milliard", "milliards"),
        (1_000_000u64, "million", "millions"),
    ] {
        if n >= div {
            let q = n / div;
            if q == 1 {
                out.push("œ̃".to_owned());
            } else {
                out.extend(compose_fr(q, table, false));
            }
            if let Some(unit) = table.get(if q == 1 { one } else { many }) {
                out.push(unit.clone());
            }
            n %= div;
        }
    }
    if n >= 1000 {
        let q = n / 1000;
        if q != 1 {
            out.extend(compose_fr(q, table, false));
        }
        if let Some(unit) = table.get("thousand") {
            out.push(unit.clone());
        }
        n %= 1000;
    }
    if n >= 100 {
        if let Some(h) = table.get(&((n / 100) * 100).to_string()) {
            out.push(h.clone());
        }
        n %= 100;
    }
    if n > 0 || out.is_empty() {
        if let Some(rem) = table.get(&n.to_string()) {
            out.push(rem.clone());
        }
    }
    if top && out.len() > 1 {
        let last = out.pop().unwrap();
        out = out.into_iter().map(|s| unstress(&s)).collect();
        out.push(last);
    }
    out
}

fn compose_es(mut n: u64, table: &HashMap<String, String>) -> Vec<String> {
    let mut out = Vec::new();
    if n >= 1_000_000 {
        let q = n / 1_000_000;
        if q == 1 {
            if let Some(m) = table.get("millón") {
                out.push(m.clone());
            }
        } else {
            out.extend(compose_es(q, table));
            if let Some(m) = table.get("millones") {
                out.push(m.clone());
            }
        }
        n %= 1_000_000;
    }
    if n >= 1000 {
        let q = n / 1000;
        if q == 1 {
            if let Some(t) = table.get("thousand") {
                out.push(t.clone());
            }
        } else {
            let mut p = compose_es(q, table);
            if q % 10 == 1 && q % 100 != 11 {
                if let Some(last) = p.last_mut() {
                    if let Some(stripped) = last.strip_suffix('o') {
                        *last = stripped.to_owned();
                    }
                }
            }
            out.extend(p);
            if let Some(t) = table.get("thousand") {
                out.push(t.clone());
            }
        }
        n %= 1000;
    }
    if n >= 100 {
        let h = (n / 100) * 100;
        n %= 100;
        let key = if h == 100 && n > 0 {
            "100+".to_owned()
        } else {
            h.to_string()
        };
        if let Some(w) = table.get(&key) {
            out.push(w.clone());
        }
    }
    if n > 0 || out.is_empty() {
        if let Some(rem) = table.get(&n.to_string()) {
            out.push(rem.clone());
        }
    }
    out
}

/// Spanish intervocalic/post-consonant softening (`b/d/g -> β/ð/ɣ`).
pub fn spanish_soften(phonemes: &str, before: &str) -> String {
    let chars: Vec<char> = phonemes.chars().collect();
    let mut i = 0usize;
    while i < chars.len() && matches!(chars[i], 'ˈ' | 'ˌ') {
        i += 1;
    }
    if i >= chars.len() {
        return phonemes.to_owned();
    }
    let replacement = match chars[i] {
        'b' => Some('β'),
        'd' => Some('ð'),
        'ɡ' => Some('ɣ'),
        _ => None,
    };
    let Some(rep) = replacement else {
        return phonemes.to_owned();
    };
    let prev = before.chars().last().unwrap_or('#');
    if matches!(prev, '#' | 'n' | 'm' | 'ɲ' | 'ŋ') || (chars[i] == 'd' && prev == 'l') {
        return phonemes.to_owned();
    }
    let mut out = String::with_capacity(phonemes.len() + 2);
    for (idx, ch) in chars.into_iter().enumerate() {
        out.push(if idx == i { rep } else { ch });
    }
    out
}

/// Split text into sentences on `. ! ? …` followed by whitespace, Hindi `।` / `॥`, or newlines.
pub fn split_sentences(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut sentences = Vec::new();
    let mut cur = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' || ch == '\r' {
            let s = cur.trim();
            if !s.is_empty() {
                sentences.push(s.to_owned());
            }
            cur.clear();
            while i < chars.len() && matches!(chars[i], '\n' | '\r' | ' ' | '\t') {
                i += 1;
            }
            continue;
        }
        cur.push(ch);
        if matches!(ch, '।' | '॥') {
            let s = cur.trim();
            if !s.is_empty() {
                sentences.push(s.to_owned());
            }
            cur.clear();
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            continue;
        }
        if matches!(ch, '.' | '!' | '?' | '…') {
            if let Some(&next) = chars.get(i + 1) {
                if next.is_whitespace() {
                    let s = cur.trim();
                    if !s.is_empty() {
                        sentences.push(s.to_owned());
                    }
                    cur.clear();
                    i += 1;
                    while i < chars.len() && chars[i].is_whitespace() {
                        i += 1;
                    }
                    continue;
                }
            }
        }
        i += 1;
    }
    let tail = cur.trim();
    if !tail.is_empty() {
        sentences.push(tail.to_owned());
    }
    sentences
}

/// Chunk a phoneme string into slices of at most `max_chars` Unicode characters,
/// cutting at the last `' '` within `max_chars` when available.
pub fn chunk_phonemes(phonemes: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 {
        return Vec::new();
    }
    let mut rest = phonemes.trim();
    let mut chunks = Vec::new();
    while !rest.is_empty() {
        let total_chars = rest.chars().count();
        if total_chars <= max_chars {
            chunks.push(rest.to_owned());
            break;
        }
        let mut last_space_byte: Option<usize> = None;
        let mut max_byte = rest.len();
        for (char_idx, (byte_idx, ch)) in rest.char_indices().enumerate() {
            if char_idx >= max_chars {
                max_byte = byte_idx;
                break;
            }
            if ch == ' ' && char_idx > 0 {
                last_space_byte = Some(byte_idx);
            }
        }
        let cut_byte = last_space_byte.unwrap_or(max_byte);
        let head = rest[..cut_byte].trim_end();
        if !head.is_empty() {
            chunks.push(head.to_owned());
        }
        rest = rest[cut_byte..].trim_start();
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    use std::sync::Mutex as StdMutex;

    struct StubModel {
        calls: StdMutex<Vec<(String, String, String, String)>>,
    }

    impl StubModel {
        fn new() -> Self {
            Self {
                calls: StdMutex::new(Vec::new()),
            }
        }
    }

    impl G2pModelBackend for StubModel {
        fn infer_batch(
            &self,
            _assets: &G2pAssets,
            items: &[(String, String, String, String)],
        ) -> Result<Vec<String>> {
            self.calls.lock().unwrap().extend(items.iter().cloned());
            Ok(items
                .iter()
                .map(|(_, _, w, _)| format!("m_{}", w.to_lowercase()))
                .collect())
        }
    }

    fn synthetic_assets() -> G2pAssets {
        let payload = serde_json::json!({
            "vocab": {
                "in": ["<pad>", "<s1>", "<s2>", "<hi>", "<fr>", "<es>", "<en-us>", "<en-gb>", "a", "b", "c", "d", "e", "o", "n", "t", "'", "<unk>"],
                "out": ["<blank>", "h", "ɛ", "l", "O", "ˈ", "d", "ʌ", "n"]
            },
            "numbers": {
                "hi": { "0": "ʃˈuːnjə", "1": "ˈeːk", "5": "pˈaːnʧ", "100": "sˈɔː", "thousand": "həzˈaːɾ", "lakh": "lˈaːkʰ", "crore": "kəɾˈoːɽ" },
                "fr": { "0": "zeʁˈo", "1": "ˈœ̃", "2": "dˈø", "100": "sˈɑ̃", "thousand": "mˈil", "million": "miljˈɔ̃", "millions": "miljˈɔ̃", "milliard": "miljˈaʁ", "milliards": "miljˈaʁ" },
                "es": { "0": "θˈeɾo", "1": "ˈuno", "2": "dˈos", "21": "bˌAntiˈuno", "100": "θjˈen", "100+": "θjˈento", "thousand": "mˈil", "millón": "miʎˈon", "millones": "miʎˈones", "un": "un" }
            },
            "lexicon": {
                "en-us": {
                    "w": {
                        "done": "dˈʌn",
                        "Retrosheet's": "ɹˌɛtɹOʃˈits",
                        "apple": "ˈæpəl",
                        "hello": "hˈɛlO",
                        "world": "wˈɜɹld"
                    },
                    "c": {
                        "read\t#\t#": "ɹˈid",
                        "read\ti\t#": "ɹˈɛd"
                    }
                },
                "en-gb": { "w": { "done": "dˈʌn" }, "c": {} },
                "hi": { "w": {}, "c": {} },
                "fr": { "w": {}, "c": {} },
                "es": { "w": {}, "c": {} }
            }
        });
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(payload.to_string().as_bytes()).unwrap();
        let gz_bytes = enc.finish().unwrap();
        G2pAssets::from_gzip_bytes(&gz_bytes).unwrap()
    }

    #[test]
    fn smart_apostrophes_and_edge_stripping_preserve_internal_apostrophes() {
        assert_eq!(normalize_apostrophes("It\u{2019}s don\u{2019}t\u{200B}"), "It's don't");
        assert_eq!(strip_word_edges("'don't,'"), "don't");
        assert_eq!(strip_word_edges("\"Retrosheet's!\""), "Retrosheet's");
        assert_eq!(strip_word_edges("🔥hello👍🏽"), "hello");
        assert_eq!(strip_word_edges("⚠️warning"), "warning");
        assert_eq!(strip_word_edges("..."), "");
        // Preserves Hindi combining marks / matras at word edges.
        assert_eq!(strip_word_edges("हिन्दी।"), "हिन्दी");
    }

    #[test]
    fn english_number_and_symbol_preprocessor_handles_numbers_decimals_percent_and_long_digits() {
        assert_eq!(english_number_to_words(0), "zero");
        assert_eq!(english_number_to_words(42), "forty two");
        assert_eq!(english_number_to_words(1_205_009), "one million two hundred five thousand nine");

        assert_eq!(preprocess_english("Saved 1,234 files."), "Saved one thousand two hundred thirty four files.");
        assert_eq!(preprocess_english("Version 3.14 is 95% done."), "Version three point one four is ninety five percent done.");
        assert_eq!(preprocess_english("50%done"), "fifty percent done");
        assert_eq!(preprocess_english("ID 1234567890"), "ID one two three four five six seven eight nine zero");
        assert_eq!(preprocess_english("A & B"), "A and B");
        assert_eq!(preprocess_english("user@host"), "user at host");
        assert_eq!(preprocess_english("!@#$"), "!");
    }

    #[test]
    fn lexicon_priority_checks_context_then_exact_case_then_lowercase_then_article_a_then_model() {
        let assets = synthetic_assets();
        let stub = StubModel::new();
        let g2p = ParadeeG2p::with_backend(assets, Box::new(stub));

        // Exact-case proper noun in `w`, lowercase lookup for capitalized word, standalone "a"/"A" -> "ɐ",
        // contraction sent to model with internal apostrophe preserved, and context `c` priority.
        let out = g2p
            .phonemize_sentence("Hello, Retrosheet\u{2019}s A a don\u{2019}t!", "en-us")
            .unwrap();
        assert_eq!(out, "hˈɛlO, ɹˌɛtɹOʃˈits ɐ ɐ m_don't!");

        // Pure punctuation passes through without invoking word model.
        assert_eq!(g2p.phonemize_sentence("...", "en-us").unwrap(), "...");

        // Context `c` matches ("read", "#", "#") -> "ɹˈid", vs ("read", "i", "#") -> "ɹˈɛd".
        assert_eq!(g2p.phonemize_sentence("read", "en-us").unwrap(), "ɹˈid");
    }

    #[test]
    fn ctc_decode_merges_repeats_drops_blanks_and_caps_at_3x_row_len() {
        let assets = synthetic_assets();
        // row_len = 3 -> limit 9 steps. Tokens after step 9 must be ignored.
        let best = [0, 1, 1, 0, 2, 3, 3, 4, 0, 6, 7, 8];
        let decoded = ctc_decode(&best, 3, &assets.vocab_out);
        assert_eq!(decoded, "hɛlO");
    }

    #[test]
    fn split_sentences_and_chunk_phonemes_respect_510_char_limit() {
        let sents = split_sentences("First sentence. Second sentence!\nThird line? Yes…");
        assert_eq!(
            sents,
            vec!["First sentence.", "Second sentence!", "Third line?", "Yes…"]
        );

        // 600 chars with space at index 500 -> splits cleanly at 500.
        let mut long = "a".repeat(500);
        long.push(' ');
        long.push_str(&"b".repeat(99));
        let chunks = chunk_phonemes(&long, PARADEE_MAX_PHONEME_CHARS);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].chars().count(), 500);
        assert_eq!(chunks[1].chars().count(), 99);

        // Multi-byte IPA chars with no spaces > 510 chars -> hard-cut by char count, never splits UTF-8 codepoint.
        let ipa = "ˈ".repeat(600);
        let ipa_chunks = chunk_phonemes(&ipa, PARADEE_MAX_PHONEME_CHARS);
        assert_eq!(ipa_chunks.len(), 2);
        assert_eq!(ipa_chunks[0].chars().count(), 510);
        assert_eq!(ipa_chunks[1].chars().count(), 90);
    }

    #[test]
    fn romance_and_hindi_numbers_and_spanish_softening_work() {
        let assets = synthetic_assets();
        let g2p = ParadeeG2p::with_backend(assets, Box::new(StubModel::new()));

        let fr = g2p.phonemize_sentence("1 000 % c\u{2019}est l\u{2019}homme", "fr-fr").unwrap();
        assert!(fr.contains("mˈil"), "fr={fr}");
        assert!(fr.contains("m_c'est"), "French curly apostrophe not normalized: fr={fr}");
        assert!(fr.contains("m_l'homme"), "French curly apostrophe not normalized: fr={fr}");
        let es = g2p.phonemize_sentence("21%", "es").unwrap();
        assert!(!es.is_empty(), "es={es}");
        assert_eq!(spanish_soften("ˈboka", "a"), "ˈβoka");
        assert_eq!(spanish_soften("ˈdoka", "l"), "ˈdoka");
        assert_eq!(spanish_soften("ˈboka", "#"), "ˈboka");
    }

    #[test]
    fn adversarial_numbers_smart_quotes_contractions_and_unspaced_long_words() {
        let assets = synthetic_assets();
        let g2p = ParadeeG2p::with_backend(assets.clone(), Box::new(StubModel::new()));

        assert!(g2p.phonemize_chunks("", "en-us").unwrap().is_empty());
        assert!(g2p.phonemize_chunks("   \n\t ", "en-us").unwrap().is_empty());

        assert_eq!(
            preprocess_english("0 and 1000000 and 3.1415 at 99% for 123456789012345."),
            "zero and one million and three point one four one five at ninety nine percent for one two three four five six seven eight nine zero one two three four five ."
        );

        let quoted = g2p
            .phonemize_sentence(
                "\u{201C}Couldn\u{2019}t\u{201D}, it\u{2019}s MAOS\u{2019}s don\u{2019}t.",
                "en-us",
            )
            .unwrap();
        assert!(quoted.contains("m_couldn't"), "quoted={quoted}");
        assert!(quoted.contains("m_it's"), "quoted={quoted}");
        assert!(quoted.contains("m_maos's"), "quoted={quoted}");
        assert!(quoted.contains("m_don't"), "quoted={quoted}");

        // Long unspaced word > 60 chars and > 510 chars must cap encode_row cleanly and chunk cleanly.
        let huge_word = "a".repeat(700);
        let row = assets.encode_row("en-us", "#", &huge_word, "#");
        // lang + before + <s1> + 60 chars + <s2> + after = 65 tokens.
        assert_eq!(row.len(), 5 + MAX_G2P_WORD_CHARS);
        let chunks = g2p.phonemize_chunks(&huge_word, "en-us").unwrap();
        assert!(!chunks.is_empty());
        assert!(chunks.iter().all(|c| c.chars().count() <= PARADEE_MAX_PHONEME_CHARS));
    }
}
