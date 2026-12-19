# Dive gate parity fixtures (ported, MIT)

These JSON files are byte-identical copies from Freefall (MIT License,
Copyright (c) 2026 Freefall contributors):

- `gate_cases.json.gz` — gzip-compressed (stored under Git's 5 MB limit) byte-identical copy of `freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/brain/gate/tests/fixtures/gate_cases.json`
  (decompressed SHA-256 `8ABD0DB29FCFB3C796EAA9961B73CCFDCEBE1F2A2420C242942452B379D0AE4A`).
  Differential corpus: the Python gate's verdicts for every rule-layer input
  of its test suite, mutations, key-combination sweeps, code-point sweeps in
  deny templates, and Python case-folding tables. Sections used by
  `tests/dive_gate_parity.rs`: `texts`, `probes`, `fuzz`, `cases`, `domain`,
  `sweeps`, `fold`.
- `decoys.json` — ported from `freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/brain/gate/tests/fixtures/decoys.json`.
  93 reviewer decoy shapes; every one must deny.
- `backtracking.json` — ported from `freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/brain/gate/tests/fixtures/backtracking.json`.
  Adversarial repeats; the gate must stay linear-time at the 2,000-char cap.

## Scope notes (deliberate deviations from `parity.rs`)

- `texts`: MAOS asserts the 3 deny-flag bits only, NOT the `normalize_for_deny`
  output string — the native normalizer is a different implementation, and the
  security property is the verdict, not the intermediate string.
- `reported` (held-key naming): NOT ported. It tests Freefall's line-parser key
  namespace (`freefall-lines`) plus Python `str.strip`/`lower` per code point.
  MAOS key names come from the frozen `sovereign-dive` grammar (CONTRACTS §2);
  held-key combination logic is covered by the `cases` section and MAOS's own
  `reported_held` unit tests instead.
- `fold`: used to verify MAOS's case-fold equivalence classes for ASCII
  letters (the only letters the deny matchers fold), not a pattern translator.
- `classes`/`unidata`: engine-internals checks for `pycompat`; not applicable
  to the native port (equivalent coverage comes from `sweeps`).
- `pending_rust.json`: not ported. MAOS deviations, if any, are documented in
  `crates/sovereign-safety/src/dive_gate.rs` header docs after triage.
