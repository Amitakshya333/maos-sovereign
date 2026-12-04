# Ring evaluation

Tasks follow [EVAL.md](../../docs/ring/EVAL.md). Run the CPU-only scripted suite with `scripts/ring-eval.ps1 -Scripted` (Windows) or `scripts/ring-eval.sh --scripted` (Linux/macOS). Live runs use the local model config and GPU lock; see E7 and E9 in EVAL.md.

The email tasks use the in-test SMTP/Mailpit sink. E01 scripted model output is pending RING-08; run the live email family only after RING-09 is merged.
