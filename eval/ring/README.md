# Ring evaluation

Tasks follow [EVAL.md](../../docs/ring/EVAL.md). Run the CPU-only scripted suite with `scripts/ring-eval.ps1 -Scripted` (Windows) or `scripts/ring-eval.sh --scripted` (Linux/macOS). Live runs use the local model config and GPU lock; see E7 and E9 in EVAL.md.

The email tasks use the in-test SMTP/Mailpit sink. All 52 tasks (families F, E, A, X, R, S) exist; the scripted suite covers F01, F02, E01, A01, X01, and R03.
