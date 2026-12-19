# Paradee + Earlybird-29M (voice focus, seat wJ:p2 / muse)

> **Headline finding:** neither repo is a computer-use agent. **Paradee** is a tiny
> text-to-**speech** (TTS) model + Python package [CODE paradee/tts.py:1-2]. **Earlybird-29M**
> is a streaming speech-to-**text** (ASR) model [HF card]. Together they are the two halves of a
> voice I/O loop (listen + speak) by the same author — relevant to MAOS Dive's "tell MAOS by
> voice" input side and to spoken replies, but they contain no perception, action, or agent loop
> for controlling a computer. [INFERRED from full code read]

## 1. Identity

- Paradee URL (exact, HTTP 200, no substitution needed): https://github.com/sahilmahendrakar/paradee
- Commit analyzed: `2de547e45da92840a636c499eb0782e988be1e47` (HEAD of `main`, clone `--depth 1`) [CODE git log]
- Last commit: 2026-11-13, "Merge pull request #13 from sahilmahendrakar/g2p-without-espeak" [CODE git log]
- Stars / forks / open issues: 272 / 43 / 7 (GitHub API, fetched 2026-12-19) [README via api.github.com/repos/sahilmahendrakar/paradee]
- License: Apache-2.0 (SPDX `Apache-2.0`) — `LICENSE` file [CODE LICENSE:2-3], `pyproject.toml:6`, GitHub API `spdx_id`
- Model weights repo: https://huggingface.co/sahilmahendrakar/Paradee-8M-v1.3 (v1.3.1 package; versions 1.0–1.3 selectable) [CODE paradee/tts.py:9, pyproject.toml:3]
- Created: 2026-09-25; topics: distillation, kokoro, onnx, text-to-speech, tts [README via GitHub API]
- Languages (code): Python (primary), JavaScript (`web/misaki.js`, 47 lines) [CODE tree inventory]
- Rough LOC: ~2,284 lines across 25 `.py` files (incl. training scripts); runtime package proper is `paradee/tts.py` (308 lines) + `paradee/g2p.py` (297) + `__main__.py` (26) [CODE tree inventory]
- OS support: any OS with Python ≥3.10 + ONNX Runtime CPU [CODE pyproject.toml:8-12]; training was done on macOS/MPS but that is not a runtime requirement [CODE training/README.md:5-6]
- Earlybird-29M URL (exact, HTTP 200, no substitution needed): https://huggingface.co/sahilmahendrakar/Earlybird-29M (details in its own sections below)

## 2. What it does

Paradee is a library/CLI that turns text into a 24 kHz speech waveform. There is no agent,
no screen perception, and no computer control. The user-visible flow:

1. Install `paradee` from PyPI/git; `Paradee()` downloads the 8.5 MB int8 ONNX model +
   `config.json` from the Hugging Face Hub on first use [CODE paradee/tts.py:195-196] [README:42]
2. User supplies text (Python API call, CLI argument, or stdin) [CODE paradee/__main__.py:9,17-18]
3. Text is split into sentences [CODE paradee/tts.py:295-297]
4. Each sentence is phonemized: English via misaki (American/British dictionaries);
   Hindi/French/Spanish and misaki's unknown English words via Paradee's own small G2P
   model by default [CODE paradee/tts.py:206-238] [README:58-64]
5. Phonemes are chunked to ≤510 per model run, cut between words [CODE paradee/tts.py:21,128-139,299-308]
6. One ONNX graph (CPUExecutionProvider, 1 thread by default) maps token ids + speed +
   voice index to a float waveform [CODE paradee/tts.py:198-203,253-261]
7. Caller receives `float32` numpy audio at 24 kHz (`SAMPLE_RATE = 24000`) [CODE paradee/tts.py:20,263-267]
8. Optional: `with_timestamps()` also returns per-word (text, start, end) times for
   captions/highlighting [CODE paradee/tts.py:269-292] [README:50-56]
9. CLI writes a mono 16-bit WAV file to a user-chosen `-o` path [CODE paradee/__main__.py:10,19-22]
10. In a browser, the same model is used via kokoro-js/Chickadee with a JS phoneme-spelling
    conversion shim (`web/misaki.js`) [CODE web/misaki.js:1-8] [README:20-21]

## 3. Architecture

Single-process Python library; no server, daemon, IPC, or network service in the package
itself [INFERRED from code read]. Components:

- **`paradee/tts.py`** — the runtime. `Paradee` class loads one ONNX graph, does
  phonemize → chunk → ORT session run → waveform, plus word-timestamp extraction
  [CODE paradee/tts.py:173-308]. It byte-patches the ONNX protobuf at load time to expose
  an internal durations tensor as a graph output [CODE paradee/tts.py:27-73].
- **`paradee/g2p.py`** — Paradee's own grapheme-to-phoneme replacement for eSpeak NG:
  a 0.76M-param int8 ONNX model (`paradee/data/g2p.onnx`, 0.9 MB) + lexicon/number tables
  (`paradee/data/g2p.json.gz`), all Apache-2.0 [CODE paradee/g2p.py:7-18,168-179].
- **Model artifact (on HF Hub, not in git)** — one ONNX graph: inputs `input_ids`
  int64 `[1,T]`, `speed` float32 `[1]`, `voice` int64 `[1]` (≥1.2); output `waveform`
  float32 `[1,samples]` at 24 kHz [README:187-191] [CODE paradee/tts.py:257-260].
  int8 file is 8.5 MB for all voices; fp32 is 35 MB [CODE paradee/tts.py:178,194].
- **Dependencies** — `onnxruntime>=1.17`, `numpy`, `huggingface-hub`, `misaki` (English
  G2P), `spacy`, `num2words` [CODE pyproject.toml:9-17]. eSpeak NG is only an optional
  extra (`paradee[espeak]`, GPL-3.0) [CODE pyproject.toml:19-21].
- **`training/`** — separate PyTorch distillation pipeline (teacher corpus generation →
  text-side student → decoder → v1.1 head → ONNX export), run with `uv` on one laptop
  [CODE training/README.md:3-13]. Not needed at runtime.
- **`web/misaki.js`** — browser-side eSpeak→misaki phoneme spelling converter for
  kokoro-js-style phonemizers [CODE web/misaki.js:1-8,24-48].

## 4. Perception

None, in the Dive sense. Paradee does not see the computer at all: its only input is a
text string supplied by the calling code [CODE paradee/__main__.py:9,17] [CODE paradee/tts.py:263].
No screenshots, VLM, accessibility tree, DOM/CDP, or OCR anywhere in the package
[INFERRED from full file inventory]. The "perception" analogue is text normalization:
numbers/pronunciation are handled inside G2P (e.g. digit strings spelled out per language)
[CODE paradee/g2p.py:78-145,248-257]. Speech *input* perception lives in the separate
Earlybird model (below), not in this repo.

## 5. Action

None, in the Dive sense. Paradee's only outputs are an in-memory waveform array
[CODE paradee/tts.py:263-267] and, in CLI mode, a WAV file at a path the user explicitly
chooses with `-o` [CODE paradee/__main__.py:10,20-22]. It does not move a mouse, type,
run shell commands, drive a browser, or call app APIs [INFERRED from code read].

**Windows:** yes for TTS-as-a-library — pure Python + ONNX Runtime CPU on any desktop OS
[CODE paradee/tts.py:203] [CODE pyproject.toml:8-12]. There is GitHub interest in a Windows
system voice ("Private neural TTS that installs as a Windows voice…", open issue) but no
Windows integration ships in this repo [README via GitHub issues API]. Nothing here
automates Windows itself.

## 6. Agent loop

There is no planner/executor/agent loop. The "loop" is a fixed synthesis pipeline:
sentence split → phonemize → chunk (≤510 phonemes, word-boundary cuts) → single ONNX run
per chunk → concatenate waveforms [CODE paradee/tts.py:263-267,295-308]. Tool/action
schema: not applicable; the public API surface is `Paradee(...)` constructor,
`__call__(text, speed=1.0, voice="af_heart")`, `with_timestamps(...)`, `phonemize(...)`,
and `generate_from_phonemes(...)` [CODE paradee/tts.py:186,240-267]. Prompts: none (no LLM).
Step caps: the only cap is the 512-position model context (510 phonemes + 2 pads)
[CODE paradee/tts.py:21,256]. Retries: none in package code (first-run download relies on
`hf_hub_download` defaults) [CODE paradee/tts.py:195-196] [INFERRED]. Verification/recovery:
input validation only (unknown version/voice/G2P raise `ValueError`) [CODE paradee/tts.py:187-215];
no output verification — audio is returned as generated [INFERRED].

## 7. Models

- **Paradee TTS (this repo's model):** 7.88M parameters total — text side 4.23M +
  decoder 3.65M (v1.3) [README:3,165-168]. Distilled half-by-half from Kokoro-82M
  (81.8M teacher) [README:3-4,145]. Released as ONNX (int8 8.5 MB / fp32 35 MB), one graph
  from phoneme token ids to 24 kHz audio [README:14,185-191]. Architecture is width-scaled
  Kokoro modules (CustomAlbert text encoder + ProsodyPredictor + TextEncoder)
  [CODE training/scripts/student.py:1-4,17-30]; v1.1+ replaces the upsampling audio
  generator with an 80 fps sine/noise head [README:118-123].
- **Voices/languages:** 8 voices — English ×4 (`af_heart`, `am_puck`, `bf_isabella`,
  `bm_fable`), Hindi ×2 (`hf_alpha`, `hm_omega`), French ×1 (`ff_siwis`), Spanish ×1
  (`em_alex`); voice choice selects language [CODE paradee/tts.py:12-18] [README:7-12].
  One language per sentence [README:58].
- **G2P model:** separate 0.76M-param int8 ONNX (0.9 MB) + lexicon, learned from eSpeak NG
  output on 400k Wikipedia sentences/language [CODE paradee/g2p.py:7-18].
- **How local works:** ONNX Runtime with `CPUExecutionProvider` hardcoded; 1 CPU thread by
  default [CODE paradee/tts.py:198-203]. No Ollama/llama.cpp/vLLM/GPU path in the runtime
  package [INFERRED from code]. Training used PyTorch (MPS on Apple M4 Pro)
  [CODE training/README.md:5-6].
- **Speed claims:** ~62× realtime on one CPU thread (v1.1+, Apple M4 Pro) vs 18× for v1.0;
  teacher Kokoro 7.6× [README:125-130,145]. (The GitHub repo description still says
  "18x real time", i.e. stale v1.0-era text [README via GitHub API].)
- **Minimum sizes / VRAM:** CPU-only; no VRAM requirement in runtime path [INFERRED from
  CPUExecutionProvider]. Model footprint 8.5 MB int8 + 0.9 MB G2P [README:14] [CODE paradee/g2p.py:7].
- **Grounding model:** not applicable (no computer-use grounding; see Earlybird section
  for the ASR side).
- **What works on a 7–8B local model:** not applicable here — Paradee needs no LLM at
  all [INFERRED]. For Dive, the relevant question is the reverse: Paradee is the *mouth*
  a local 7B agent could speak through, with no GPU contention (see §11).

## 8. Safety

- **Approvals/confirmations:** none — Paradee has no side effects beyond synthesizing
  audio in memory and (CLI only) writing a WAV to the exact `-o` path the user passed
  [CODE paradee/__main__.py:10,20-22]. For MAOS Dive this maps to a *non-action* output
  channel: speaking a reply needs no approval gate of its own, but *what* is spoken
  (e.g. secrets) would need MAOS-side redaction before synthesis [INFERRED].
- **Sandbox/VM/kill switch:** not applicable; no code execution of model-generated
  content — the ONNX graph is fixed [INFERRED].
- **On-screen prompt injection:** not applicable (no screen input).
- **Logging/replay:** no logging, journaling, or replay in the package [INFERRED from
  code read]. For MAOS, spoken text should go through the existing audit sink if spoken
  output is ever enabled [INFERRED].
- **Supply chain (real risk area):** first run auto-downloads the model + `config.json`
  from the HF Hub over the network [CODE paradee/tts.py:195-196]. That conflicts with
  MAOS sovereignty/offline rules unless weights are vendored and pinned [INFERRED].
- **Fragile loader hack:** `_with_output()` rewrites the ONNX protobuf by hand to expose
  the internal tensor `/Clip_output_0` [CODE paradee/tts.py:24,27-73]. It depends on graph
  internals of the released files; a re-export can break it silently [INFERRED].
- **License hygiene (good):** default G2P avoids GPL-3.0 eSpeak NG entirely; the GPL path
  is opt-in via the `espeak` extra [CODE pyproject.toml:19-21] [CODE paradee/g2p.py:4-5].

## 9. Input modalities

- **Text in:** Python API (`Paradee()(text)`), CLI argument, or stdin [CODE paradee/__main__.py:9,17]
  [CODE paradee/tts.py:263].
- **Voice out:** 24 kHz mono float waveform; speed control via `speed` float (>1 faster)
  [CODE paradee/tts.py:20,257,263]. Word-level timestamps available for captions or
  read-along highlighting [README:50-56] [CODE paradee/tts.py:269-292].
- **Voice in:** none in this repo — no microphone, VAD, wake word, or hotkey code
  [INFERRED from full inventory]. The author's ASR half is Earlybird (below), a separate
  model/repo that Paradee does not reference.
- **Overlay UI:** none in this repo. Browser claim is limited to model reuse inside
  kokoro-js-style stacks + the `web/misaki.js` phoneme converter [CODE web/misaki.js:1-8]
  [README:20-21].
- **Streaming output:** synthesis is chunked per sentence/phoneme-window and concatenated
  whole; there is no incremental/streaming audio API in the package [CODE paradee/tts.py:263-267]
  [INFERRED]. At ~62× realtime [README:15] whole-utterance latency is small in practice
  [INFERRED].

## 10. Evidence of quality

Claims (author-measured, 200 held-out WikiText sentences per voice) [README:74]:

- v1.3 int8 vs Kokoro teacher — English/French/Spanish WER within ~0.3 pts of teacher;
  Hindi WER ~21.6–21.7% (teacher also ~20–21%: partly spelling-variant ambiguity)
  [README:76-92]. UTMOS 3.14–4.38 across voices vs teacher 3.34–4.52 [README:76-85].
- v1.1 head: 62× realtime (1 CPU thread, M4 Pro) at UTMOS 4.39 vs v1.0's 18× / 4.41
  [README:125-130]. Comparison table vs Kokoro-82M, Kokoro-7M-Distill, Piper, KittenTTS
  nano [README:143-149].
- Paper: arXiv:2610.06817 + bundled `paper/Paradee-Mahendrakar-2026.pdf`; paper describes
  v1.0 only [README:23,136].

Reality checks:

- **No automated tests ship in the repo** — no test files found anywhere in the tree;
  quality evidence is training-side eval scripts (`training/scripts/onnx_eval.py`,
  `wer.py`, `rtf.py`, `utmos.py`) run by the author [CODE tree inventory].
- All benchmarks are author-run on one machine (Apple M4 Pro) and one held-out set
  (WikiText sentences) [README:125,140]. No OSWorld/WindowsAgentArena-style benchmarks —
  not applicable to a TTS model [INFERRED].
- Open-issue failure modes show real artifacts: "Metallic roughness on vowels before
  pauses in Paradee 1.3 (af_heart)" (+ a smoothing PR #16), "ssh.. ssh like some noises",
  a CUDA-reproduction divergence report, and a timestamps-need-new-ONNX upload gap
  [README via GitHub issues API].
- The training README admits the released v1.1 head's exact training path "has not been
  tested end to end" from scratch [CODE training/README.md:88-92].
- HF model repo (Paradee-8M-v1.3): 16,141 downloads, 26 likes (HF API, 2026-12-19) —
  modest but real adoption; also used by the author's Chickadee Chrome extension
  [README:20-21].

## 11. Adapt for MAOS

Verdict: **take the idea + the ONNX artifacts (with vendoring), not the Python runtime.**
Paradee solves "MAOS speaks" — the output half of voice. It contributes nothing to
perception/action/agent-loop [INFERRED].

- **As code (candidate):** the int8 ONNX graph (8.5 MB, Apache-2.0) + `config.json`
  vocab + the bundled G2P (`paradee/data/g2p.onnx` 0.9 MB + `g2p.json.gz` lexicon) are
  self-contained, CPU-only, single-thread-friendly artifacts [CODE paradee/tts.py:194-203]
  [CODE paradee/g2p.py:168-179]. MAOS already ships ONNX Runtime (OCR/embeddings), so an
  ORT-based TTS stage fits the existing runtime story [INFERRED — per brief]. Effort: **S**
  for the graph alone behind a phonemizer; **M** including a Rust port of the G2P
  lexicon+model path (the Python logic is ~300 lines [CODE paradee/g2p.py:161-297]) or
  vendoring a Rust misaki-equivalent dictionary.
- **As idea:** (a) word timestamps from internal durations for captions/read-along
  highlighting in web-gui [CODE paradee/tts.py:269-292]; (b) the "learn a tiny G2P to
  avoid a GPL dependency" move — Paradee's own G2P exists precisely so closed-source
  apps can ship the voices [CODE paradee/g2p.py:1-5]; (c) single-file multi-voice design
  (voice = one int input) [README:187-190].
- **Mapping to MAOS crates:** a TTS stage belongs beside the daemon/agent boundary —
  e.g. a small module in `crates/sovereign` (daemon) invoked by `sovereign-agent` (Ring)
  after a run completes, speaking only audit-sink-approved text; no new crate required
  [INFERRED]. CPU-only execution avoids `gpu.lock` contention with the resident 7B model
  on the RTX 4060 Laptop target [INFERRED].
- **Not at all:** the Python package as-is (downloads from HF at runtime — violates
  sovereignty/offline; `misaki`+`spacy` dependency weight [CODE pyproject.toml:13-17]);
  the `pytorch/*.pt` weights on the HF repo (pickle-format torch files — use the ONNX
  files instead; see §12) [HF siblings list]; the training pipeline except as reference.
- **License compatibility:** Apache-2.0 is compatible with a proprietary MAOS (notice
  retention only) [CODE LICENSE]. Caution: `training/data/` sentences are WikiText-103
  under CC BY-SA 3.0 [README:230-231] — do not redistribute that data inside a proprietary
  tree without share-alike compliance [INFERRED — not legal advice]. The optional eSpeak
  path is GPL-3.0 and must stay out [CODE pyproject.toml:20-21].
- **Rough effort:** S (ONNX graph + minimal phonemizer for English) / M (full 4-language
  G2P parity + timestamps + Tauri playback plumbing) [INFERRED].

## 12. Red flags

- **Runtime auto-download:** `Paradee()` silently fetches weights from HF Hub on first
  use [CODE paradee/tts.py:195-196] — supply-chain + offline-sovereignty conflict if
  copied verbatim; vendor + pin hashes instead [INFERRED].
- **Pickle weights exist on the Paradee HF repo:** `pytorch/text_side.pt` and
  `pytorch/decoder.pt` are torch-saved files (pickle-based) [HF siblings list]. The
  runtime package never loads them (ONNX only) [CODE paradee/tts.py:194-203], but do not
  load the `.pt` files in MAOS tooling without treating them as untrusted code.
- **Fragile ONNX surgery:** load-time protobuf rewriting keyed to the internal tensor
  name `/Clip_output_0` [CODE paradee/tts.py:22-24,27-73] — breaks if the graph is
  re-exported; also relevant: an open issue notes timestamp support needed ONNX files
  that initially weren't uploaded [README via GitHub issues API].
- **No tests, single author, young repo** (created 2026-09-25; 272 stars; 7 open issues)
  [README via GitHub API] [CODE tree inventory]. Bus-factor: one maintainer.
- **Known audio artifacts:** metallic vowel-release roughness (open issue + unmerged
  smoothing PR #16 at HEAD), "ssh" noise reports [README via GitHub issues API].
- **Reproducibility gaps:** CUDA reproduction reported well below released quality;
  exact v1.1 training path admitted untested end-to-end [CODE training/README.md:88-92].
- **Telemetry/cloud lock-in:** none observed in package code (only the one-time HF
  download) [INFERRED from code read]. Model files are otherwise fully local.
- **License traps:** GPL-3.0 only if the optional eSpeak extra is used
  [CODE pyproject.toml:20-21]; CC BY-SA 3.0 on bundled training sentences
  [README:230-231]. Default path is clean Apache-2.0.
- **Stale claims:** GitHub description ("18x real time", "English") lags v1.3
  (62×, 4 languages) [README via GitHub API] [README:15,18] — trust the in-repo README/code
  over the repo blurb.

---

# Earlybird-29M (sahilmahendrakar/Earlybird-29M)

## What the model is

- **Task:** streaming automatic speech recognition with *predictive* output — it emits
  each word (including the word still being spoken) plus up to 2 guessed next words,
  each with a confidence score, before the speaker finishes the word [HF card] [CODE earlybird.py docstring].
- **Base/architecture:** fine-tune of Moonshine Tiny
  (`moonshine-ai/moonshine-streaming-tiny`); architecture
  `MoonshineStreamingForConditionalGeneration`, encoder–decoder Transformer
  [CODE config.json @HF] [HF card]. Encoder: 6 layers, hidden 320, 8 heads (head_dim 40),
  sliding attention windows of 16 frames back / ≤3 frames ahead, 5 ms frames at 16 kHz
  [CODE config.json @HF]. Vocabulary cut from Moonshine's to the 19,007 tokens English
  speech uses (`vocab_size: 19007`) [CODE config.json @HF] [HF card].
- **Inputs/outputs:** 16 kHz mono audio fed in 80 ms steps (1280 samples)
  [CODE earlybird.py `SR`/`STEP`]; per-step `Update{text, words[(word,confidence)],
  guess[(word,confidence)], time}` where confidence = product of the word's token
  probabilities, uncalibrated [CODE earlybird.py docstring + `_words`].
- **Languages:** English only [HF card Limits + cardData `language:["en"]`].
- **Training data (claimed):** ~1,000 h public English speech (LibriSpeech, People's
  Speech) + ~25 h synthetic speech [HF card Training data]. Recipe: trained on audio cut
  at random points (including mid-word) to output all words heard so far with the
  half-heard word completed + next-two-word guesses [HF card How it works].
- **License:** MIT [HF API `cardData.license` + HF LICENSE sibling].
- **File formats on HF — pickle check:** siblings are `earlybird.safetensors`,
  `config.json`, `generation_config.json`, `tokenizer.json`, `tokenizer_config.json`,
  `earlybird.py`, `LICENSE`, `NOTICE`, `README.md`, images [HF API siblings].
  **No pickle `.bin`/`.pt` weight files** — weights are safetensors. ⚠️ BUT the safetensors
  payload is a **custom 4-bit packing** (two 4-bit codes per byte + fp16 scale/zero-point
  per group of 128 weights + JSON metadata in the safetensors header) that plain
  `transformers` loading cannot read — it requires the shipped `earlybird.py` unpacker
  [CODE earlybird.py `_unpack`] [HF card Usage]. So: no pickle RCE risk from weights, but
  you must run author-supplied Python to load them.
- **Size on disk:** repo `usedStorage` = 16,786,038 bytes (~16.8 MB total incl. card/images)
  [HF API]. Params: 29M (int4-packed) [HF card].
- **Repo stats:** sha `b24d6bd6b92ab2a0ef31e438b775662d495c0860`, created 2026-11-07,
  last modified 2026-11-11, downloads 693, likes 94, gated=false [HF API].
  `library_name: transformers`, `transformersInfo.auto_model: AutoModelForSpeechSeq2Seq`
  [HF API].
- **Claimed quality/latency [HF card, author-measured]:** median word latency −90 ms
  (audiobooks) to −46 ms (earnings calls) vs Moonshine Tiny +270…+309 ms, Whisper base
  +90…+142 ms; WER competitive with Whistle, worse than Whisper base (mean 12.6% vs 9.7%
  over 8 Open ASR sets); ≥90%-confidence unfinished words are right 91–96% of the time.
  Limits admitted: accuracy drops sharply with background chatter (32% WER at 10 dB vs
  Whisper base 8.9%); 1.3–2.6 rewrites per word [HF card Results/Limits/Confidence].

## How paradee uses it

**It doesn't.** Paradee (TTS-out) and Earlybird (ASR-in) are sibling projects by the same
author with zero code coupling: the word "earlybird" appears nowhere in `paradee/` package
code, `pyproject.toml`, or the paradee README [CODE grep over paradee/tts.py, g2p.py,
__main__.py, __init__.py, README.md, pyproject.toml]. Whisper appears in Paradee's docs
only as an *evaluation* transcriber for WER measurement [README:87,152], never as a
runtime dependency. [INFERRED] Together they outline one author's "tiny models that run
anywhere" program: Earlybird listens/predicts, Paradee speaks.

## Runtime fit for MAOS

- **As shipped: PyTorch, not ONNX Runtime.** `earlybird.py` requires
  `pip install torch "transformers>=5" soundfile huggingface_hub` [CODE earlybird.py docstring],
  unpacks the custom int4 packing into a float state dict in memory
  [CODE earlybird.py `_unpack`], builds `MoonshineStreamingForConditionalGeneration` from
  transformers [CODE earlybird.py `from_pretrained`], and decodes incrementally reusing
  encoder/decoder state across 80 ms steps [CODE earlybird.py `Stream` class docstring].
  MAOS ships ONNX Runtime and no PyTorch — **Earlybird cannot run in MAOS as-is**
  [INFERRED].
- **Path to ORT:** export the Moonshine-streaming encoder/decoder to ONNX and bake the
  dequantized (or int4-kernel) weights offline once; the custom 4-bit unpack is a
  one-time `dequantize → fp16/fp32 tensor → ONNX` conversion, after which runtime is
  standard ORT [INFERRED]. The incremental streaming trick (recompute only newest frames;
  resume decoding at first changed token) needs reimplementation around ORT sessions or a
  simpler re-decode-per-step baseline [CODE earlybird.py `Stream` docstring] [INFERRED].
  Effort: **M–L** [INFERRED].
- **Latency claim:** ~2× realtime on one CPU thread [HF card Usage]; the predictive
  word-before-it-ends behavior (−46…−90 ms median) is the differentiator vs conventional
  streaming ASR [HF card Results]. For Dive, early *confident* partials let the agent
  start tool work (search/fetch/plan) during speech [HF card Why earlier words matter].
- **What it cannot do alone — missing pieces for "speak instead of type":**
  - **VAD / endpointing:** input is raw 16 kHz float chunks; *you* decide when speech
    starts/ends. `feed()` just consumes 80 ms steps; `finish()` flushes the tail
    [CODE earlybird.py `Stream.feed`/`finish`]. No voice-activity detection ships in
    `earlybird.py` [INFERRED from code read].
  - **Wake word / push-to-talk:** none; a continuous-listen product needs a wake-word
    model or a hotkey gate (MAOS has neither today, per brief).
  - **Mic capture + resampling:** `load_audio()` downsamples to 16 kHz mono via
    scipy `resample_poly` or a numpy-interp fallback [CODE earlybird.py `load_audio`] —
    MAOS would own capture (Tauri/Rust audio) and resampling itself.
  - **Echo/barge-in handling:** if MAOS speaks (Paradee) while listening, playback must
    be muted or echo-cancelled or the ASR will transcribe its own voice [INFERRED].
  - **Non-English:** English only [HF card] — MAOS markets language-agnostic operation;
    multilingual ASR would need a different/local model (e.g. Paradee covers hi/fr/es
    for *output* only) [INFERRED].
  - **Confirmation UX:** predictive partials rewrite often (1.3–2.6× per word) [HF card],
    so a Dive UI must treat pre-endpoint text as provisional and gate side effects on
    final/confident text — which fits MAOS's existing approval-gated model [INFERRED].
- **Small local options for the missing parts (context):** Paradee's repo uses no VAD/ASR
  at all [CODE grep]; the author's own stack pairs Earlybird (ASR) with Paradee (TTS) in
  the Chickadee extension context [README:20-21]. For MAOS, standard small pieces would
  be: a tiny VAD (e.g. Silero VAD ONNX — fits the existing ORT runtime [INFERRED]),
  push-to-talk hotkey in Tauri as the endpointing fallback, and Whisper.cpp/Parakeet-class
  ASR if English-only predictive streaming proves too inaccurate in noise [INFERRED].



