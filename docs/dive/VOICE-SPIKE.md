# DV-V0 voice spike: Earlybird-29M ONNX conversion, parity, WER, RTF

**Verdict: FAIL — ship Whisper base.en (ONNX) for DV-06, per PLAN §6.**
Earlybird-29M converts cleanly and matches PyTorch token-for-token (gate 1 PASS),
and the ONNX graph is fast enough at 2 threads (gate 3 PASS for the shipping path),
but its accuracy on the owner's own voice is 44–185% WER against a ≤10% gate
(gate 2 FAIL by 4–18×). Even the author's native PyTorch streaming decoder —
the path the model was trained for — scores 44.3% WER. This is a model failure,
not an export artifact: a Whisper small.en reference transcribes the same clips
at 8.25% WER.

| PLAN §6 gate | Criterion | Result |
|---|---|---|
| 1. Parity | ONNX transcripts identical to PyTorch on 20 clips | **PASS** — 20/20 identical tokens and text vs PyTorch greedy (full-sequence); logits max diff ≤ 2.6e-05 |
| 2. WER quiet | ≤ 10% on owner's 30 commands | **FAIL** — best observed: 44.3% (author streaming, raw level); ONNX full-sequence: 184.5% (peak-normalized) |
| 2. WER noisy | ≤ 20% with fan/office noise | **FAIL** — no real noisy set recorded; PROXY mixes (filtered noise, 20 dB / 10 dB SNR): 225.8% / 155.7% (ONNX, commands). A real noisy set remains optional follow-up |
| 3. RTF | ≤ 0.5 on this laptop's CPU | **PASS (ONNX path)** — encoder-only RTF 0.011 @2thr; pessimistic full-recompute greedy 0.233 @2thr. Author PyTorch streaming FAILS (2.24 @2thr) |

## Method

- Isolated venv `C:\maos-research\earlybird-convert\.venv` (Python 3.12), every run via
  `python -I`. No `.pt`/`.bin` pickle was ever loaded: Earlybird weights come from
  `earlybird.safetensors` (HF revision `b24d6bd6b92ab2a0ef31e438b775662d495c0860`, pinned)
  through the author's own `earlybird.py` unpacker; the Whisper reference likewise used
  `model.safetensors` only (`openai/whisper-small.en`, `use_safetensors=True`).
- Conversion: whole-model dynamo export (`export_full.py`) — one ONNX graph
  `(input_values [1,T] float32, decoder_input_ids [1,S] int64) -> logits`, opset 18,
  dynamic time/dec_len. A split encoder/decoder dynamo export was tried first: the
  encoder graph is correct (max diff 3.8e-05) but the decoder-only graph diverged
  (logits max diff ≈ 10.8) and must NOT be used. The legacy tracer is blocked by
  unsupported `aten::asinh` (encoder) and `aten::diff` (decoder).
- Parity clips are synthetic (harmonic-burst signals, 1.5–6 s, 20 clips): numerical
  parity (logits) plus token identity vs PyTorch greedy with the identical loop.
  Synthetic audio proves export correctness; real-speech accuracy is measured in the
  WER section below (ONNX vs PyTorch-greedy identical by construction).
- CPU: AMD Ryzen 7 7435HS (this laptop). No GPU used.

## Parity (gate 1)

- Encoder (split dynamo graph, diagnostic): ORT vs PyTorch max abs diff 2.8e-05 (1.5 s),
  3.8e-05 (3.0 s).
- Whole-model graph logits vs PyTorch at prefix lengths 1/3/5/9: max diff ≤ 2.6e-05,
  argmax identical at every length.
- Greedy transcripts (identical loop both sides): **20/20 clips identical tokens and text**.
- Context, not part of the criterion: the author's *streaming* decoder
  (`eb.transcribe`, incremental cache) matches full-sequence PyTorch on only 1/20
  synthetic clips — it is a different decoding regime (truncated lookahead by design).
  DV-06 implication: push-to-talk can use full-sequence ONNX per utterance; live
  partial captions would need a streaming-shaped export (not built here).

## Owner recordings and labeling

- Intake: 36 takes (owner recorded 38; take11/take16 were 0.1 s silent mis-taps, excluded
  by Claude). 48 kHz stereo 16-bit WAV, 2.0–5.4 s each, very low level (peak 0.029–0.073,
  RMS ≈ 0.005–0.008). Converted to 16 kHz mono: `16k_raw` (original level) and `16k_norm`
  (peak → 0.95, gain ×13–33).
- Labeling: Whisper small.en (safetensors) reference transcripts, fuzzy-matched
  (normalized character + token-sort ratio) to the 30 requested commands. Best score
  < 0.72 → extra, labelled from the reference text. Recorded order is preserved in take
  numbers, which resolves several weak cases positionally (flagged below).
- Coverage: 29 commands matched directly; `zoom out` (cmd 12) recovered from take14
  (weak — see flags). 6 extras: take08 (unknown, weak), take34 "Open terminal",
  take35 "Open PowerPoint", take36 "Open Excel", take37 "Open Microsoft Word",
  take38 "Open Microsoft Paint".
- **Flags for the owner (via Claude):**
  - take08 (extra, WEAK): Whisper heard "Enter.", streaming Earlybird "Entered praise
    and turf." — intended text unknown; excluded from command WER, scored as extra vs
    the Whisper label "Enter." Please confirm what was said.
  - take14 (WEAK, relabeled): Whisper "Jumu." (0.33 vs zoom out); streaming Earlybird
    "Jummer out"; sits between zoom-in (take13) and copy-that (take15). Scored as
    intended = "zoom out" (cmd 12). Please confirm.
  - take18 (WEAK): "undo that" vs "copy that" tie at 0.75; position (after paste-it-here)
    supports undo. Scored as cmd 15.
  - take32 (note): Whisper heard "Watch the video" (0.73 vs pause the video); position
    (cmd 29 slot) supports intended = "pause the video" as scored.
  - Extras take34–38 are flagged WEAK only by the <0.72-vs-command-list rule; their
    reference labels are confident (proper nouns clear).

## Take table (intended vs reference vs Earlybird)

| Take | Intended (kind) | Whisper small.en ref (score) | Earlybird streaming norm | Earlybird ONNX norm |
|---|---|---|---|---|
| take01.wav | open notepad and type hello (command) | Open Notepad and type Hello (1.00 vs open notepad and type hello) | Offering not fair and type alone |  |
| take02.wav | scroll down (command) | scroll down (1.00 vs scroll down) | Squirrelry down |  |
| take03.wav | scroll up (command) | Scroll up. (1.00 vs scroll up) | Squirrelly up |  |
| take04.wav | save this file (command) | Save this file (1.00 vs save this file) | Said this filed. | They say they say they say they say |
| take05.wav | close this window (command) | Close this window (1.00 vs close this window) | Flowed this window | So, so, so, so, so so so so so so so so so so so so so so so so so so so so so so so so so so so so |
| take06.wav | open the calculator (command) | Open calculator (0.88 vs open the calculator) | Opening calculator. | They're going to collect their collective |
| take07.wav | type the quick brown fox (command) | type the quick brown fox (1.00 vs type the quick brown fox) | Tied the Greek brown fox. |  |
| take08.wav | Enter. (extra WEAK) | Enter. (0.62 vs press enter) | Entered praise enter. |  |
| take09.wav | press enter (command) | Press Enter. (1.00 vs press enter) | Praise and birth |  |
| take10.wav | go back (command) | go back (1.00 vs go back) | Go back |  |
| take12.wav | open settings (command) | Open settings (1.00 vs open settings) | Open settings. |  |
| take13.wav | zoom in (command) | Zoom in. (1.00 vs zoom in) | Journeying. | You're going to do it to the |
| take14.wav | zoom out (command WEAK) | Jumu. (0.33 vs zoom out) | Jummer out | You're your |
| take15.wav | copy that (command) | copy that (1.00 vs copy that) | Cocke copied that. | The captain of the city |
| take17.wav | paste it here (command) | paste it here (1.00 vs paste it here) | Best it here. |  |
| take18.wav | undo that (command WEAK) | to that. (0.75 vs undo that) | Do that. | That's the |
| take19.wav | find the word hello (command) | Find the world hello (0.97 vs find the word hello) | Frying the dough, dried herd-love | But I'm not afraid of that, but I'm not afraid of that |
| take20.wav | select all text (command) | Select all text (1.00 vs select all text) | Select all text. | Select, select, select, select, select |
| take21.wav | delete the last word (command) | Delete the last word. (1.00 vs delete the last word) | The lake, the last word. | They suddenly fled. |
| take22.wav | switch to the next tab (command) | Switch to the next tab. (1.00 vs switch to the next tab) | Switch to the next tab. | It's a good thing to know that |
| take23.wav | open a new tab (command) | Open a new tab (1.00 vs open a new tab) | Open any old app. |  |
| take24.wav | move the window left (command) | Move the window left. (1.00 vs move the window left) | Move the window left. | No, no, no, no, no, no, no |
| take25.wav | make the window bigger (command) | Make the window bigger. (1.00 vs make the window bigger) | Make the window bigger. | Make a make, make a make, make a make |
| take26.wav | turn the volume up (command) | turn the volume up (1.00 vs turn the volume up) | Tad, we'll dance while we're moved up. |  |
| take27.wav | turn the volume down (command) | Turn the volume down (1.00 vs turn the volume down) | Turned the volume down. |  |
| take28.wav | open file explorer (command) | Open File Explorer (1.00 vs open file explorer) | Upon planning, explanation of. |  |
| take29.wav | create a new folder (command) | Create a new folder (1.00 vs create a new folder) | Create a new folder. | They've been dead, they've been dead, they've been |
| take30.wav | rename this file notes (command) | Rename these file nodes. (0.89 vs rename this file notes) | They name these trial notes. | They'll play the same song |
| take31.wav | play the next song (command) | Play the next song. (1.00 vs play the next song) | Play the next song. |  |
| take32.wav | pause the video (command) | Watch the video. (0.73 vs pause the video) | Pods the video. |  |
| take33.wav | take a screenshot (command) | Take a screenshot. (1.00 vs take a screenshot) | Take a screenshot. | They've been thinking so many |
| take34.wav | Open terminal (extra WEAK) | Open terminal (0.61 vs open settings) | Opened terminal. | And I'm not |
| take35.wav | Open PowerPoint (extra WEAK) | Open PowerPoint (0.57 vs open settings) | Open Powerpoint. | But what |
| take36.wav | Open Excel. (extra WEAK) | Open Excel. (0.64 vs open file explorer) | Opened excel. |  |
| take37.wav | Open Microsoft Word (extra WEAK) | Open Microsoft Word (0.49 vs open file explorer) | Open Microsoft Word. |  |
| take38.wav | Open Microsoft Paint (extra WEAK) | Open Microsoft Paint (0.55 vs open settings) | Open Microsoft Paint. | But when the government |

## WER results (vs INTENDED text; commands and extras separate)

Word-error rate = (substitutions + deletions + insertions) / reference words.
ONNX = shipped full graph, greedy loop. Streaming = author `eb.transcribe` (PyTorch).

| Engine / input | Commands (30 takes, 97 words) | Extras (6 takes, 13 words) |
|---|---|---|
| ONNX full, raw level | 388.7% (377) | 261.5% (34) |
| ONNX full, peak-normalized | 184.5% (179) | 123.1% (16) |
| ONNX full, norm + PROXY noise 20 dB SNR | 225.8% (219) | 200.0% (26) |
| ONNX full, norm + PROXY noise 10 dB SNR | 155.7% (151) | 246.2% (32) |
| Streaming (PyTorch), raw level | **44.3% (43)** | 69.2% (9) |
| Streaming (PyTorch), peak-normalized | 52.6% (51) | 30.8% (4) |
| Whisper small.en reference (sanity, norm) | 8.25% (8) | — (labels derive from it) |

Reading: full-sequence decoding loops/hallucinates on real speech (repetitions,
empty outputs) — Earlybird was trained for streaming decoding, and whole-utterance
greedy is out-of-regime. The native streaming decoder is far better but still
44.3% at best (raw level beats normalized: 43 vs 51 errors — blind peak
normalization hurts). Whisper small.en on identical audio: 8.25% — the recordings
are intelligible; the gap is the model. Proxy noise = one-pole-lowpassed noise mixed
by whole-clip RMS at the stated SNR (clearly a proxy, not a fan recording); ONNX
numbers are so far past the gate that the proxy-vs-real distinction does not
change the verdict. A real noisy set remains optional if the gate is ever re-run
for another model.

## RTF (wall ÷ audio seconds, Ryzen 7 7435HS, synthetic 30 s audio)

| Path | 1 thread | 2 threads |
|---|---|---|
| Author streaming (PyTorch, 80 ms steps) | 3.350 FAIL | 2.238 FAIL |
| ONNX encoder only (split graph, 30 s) | 0.040 | 0.011 |
| ONNX full graph greedy, 5 s clip (encoder recomputed per token — pessimistic) | 0.782 | 0.233 PASS |

Gate 3 (≤ 0.5) passes on the shipping ONNX path at 2 threads even in the
pessimistic shape; a split encoder-cached decode in DV-06 would sit near the
encoder-only row. The author's PyTorch streaming loop must not ship.

## Verdict and consequences for DV-06

**FAIL against PLAN §6 → ship Whisper base.en (ONNX) behind the same
`fn transcribe(...)` boundary** (PLAN §6 fallback; ~150 MB, already proven in
Freefall/OpenWorker). Evidence strength: gate 2 misses by 4.4× in the model's own
native decoding mode (44.3% vs ≤10%) and by 18× in the exported full-sequence
mode; Whisper small.en scores 8.25% on the same audio, so base.en (weaker than
small.en but the plan's named fallback) is credibly inside the gate — DV-06
should still re-measure base.en on these same takes before shipping.

Earlybird could only return if (a) a streaming-shaped ONNX export (encoder step +
decoder with caches) were built — the split decoder dynamo graph currently
diverges and must not be used — and (b) its streaming WER on the owner's voice
were fixed, which no export can do (44.3% is PyTorch-native). Recommend closing
the Earlybird line for v1.

## Artifacts (in C:\maos-research\earlybird-convert, NOT in repo)

- `earlybird_full.onnx` — 2,808,841 bytes, sha256 `2c56d7be603567994f6fda1c6f083ffd9e90110001b5090b558a7a1d05ebc1af`
  + `earlybird_full.onnx.data` — 116,663,040 bytes (fp32 external data),
  sha256 `1adf42541a4be6d5cd68270a3fc6fc3396aa817db5ffd74be672b6c65d38de25`
- Split encoder (diagnostic only): `earlybird_encoder.onnx` sha256
  `6908abc10d43ce1ea5e7c89f3368d4a6f2a81b19784385dda902e8d28be477e3` (+ `.data`
  `ff043962d5ad459835b4d7d29b23aeb2072ab4ac5b21ccda87b39624ee78739a`).
  Split decoder dynamo graph **diverged — do not use**.
- Source weights: `model/earlybird.safetensors` 16,786,038 bytes, sha256
  `ef56c731f5270515e27f2fbd32a95b86b47b34874a58fccd1800d4f154695be2`
  (HF rev `b24d6bd6b92ab2a0ef31e438b775662d495c0860`).
- Scripts: `export_full.py` (keeper export), `parity_final.py`, `rtf2.py`,
  `label_ref.py`, `score_wer.py`, `score_streaming.py`, `convert_takes.py`;
  data: `labels.json`, `wer_results.json`, `wer_streaming.json`, `take_table.md`.

Note for DV-06: the fp32 full graph is ~117 MB on disk; an fp16 conversion would
halve that but was not parity-tested here (out of spike scope).
