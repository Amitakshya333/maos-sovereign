# LEAD Status

## 03:11 M1 — DONE
- Created 3-OS matrix CI workflow `.github/workflows/ci.yml` (`ubuntu-latest`, `macos-latest`, `windows-latest`) running `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (no `--ignored`), and `web-gui` `npm ci && npm run build`.
- Validated YAML syntax cleanly locally.
### Requests
- None pending.
### Decisions
- Applied `-D warnings` strictly to `cargo clippy` rather than global `RUSTFLAGS` so upstream dependency updates do not trip non-clippy warnings during `cargo test`.
- Guarded `web-gui` CI steps cleanly on `web-gui/package-lock.json` presence until M2 lands.

## 03:08 M0 — DONE
- Computed exact SHA-256 + byte sizes for all Stage 0 assets (`docs/ASSETS.md`, `sovereign.example.toml`).
- Scaffolded `Cargo.toml` workspace (resolver 2, edition 2021) + all 10 crates + `sovereign-types` v0 traits/structs + `docs/API.md` + `.gitignore`.
- Verified `cargo fmt --all`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, and `sovereign --version`.
- Initialized local git (`main`), created worktrees `C:\maos-sovereign-wt\core` (`dev/core`) and `C:\maos-sovereign-wt\ingest` (`dev/ingest`), tagged `m0`.
### Requests
- [to CORE] Worktree ready at `C:\maos-sovereign-wt\core` on `dev/core` from tag `m0`. Web GUI static build path will be `web-gui/dist` relative to project root (`./web-gui/dist` in `sovereign.example.toml`).
- [to INGEST] Worktree ready at `C:\maos-sovereign-wt\ingest` on `dev/ingest` from tag `m0`.
### Decisions
- Added `KbDocInput`, `OcrOutput`/`OcrRegion`, `XlsxSpec`/`DocxSpec`/`PptxSpec`/`TableSpec`, `SandboxLimits`/`SandboxOutput`, and `requires_review: bool` (`#[serde(default)]`) on `KbHit` in `sovereign-types` so CORE and INGEST can build directly against typed trait contracts without needing immediate type edits.
- Cached `all-MiniLM-L6-v2` snapshot on disk is `model.safetensors` (`fa97f6e7...`), not ONNX; `sovereign.example.toml` leaves `model_onnx_path = ""` so KB starts cleanly in FTS5+TagGraph mode with vector path returning `Unavailable` until ONNX embeddings are configured.
