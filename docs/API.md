# MAOS Sovereign HTTP & SSE API Contract (`v0.1`)

All endpoints (except static GUI assets at `/` and `GET /api/health`, with `/health` as an optional alias) are served under `/api` on `127.0.0.1:7341` by default (configurable in `sovereign.toml`).

## Security & Authentication
- **Loopback Enforcement (Default):** Requests MUST present a valid loopback `Host` (`127.0.0.1:<port>` or `localhost:<port>`) and if `Origin` is set, it MUST match loopback. Foreign `Host` / `Origin` headers are rejected with `403 Forbidden`.
- **`--lan` Mode:** When `sovereign daemon --lan` is passed, daemon binds `0.0.0.0:<port>` and lifts the loopback-only `Host`/`Origin` restriction while continuing to require Bearer auth on all `/api/*` endpoints (except `/api/health`).
- **Session Token:** Generated on daemon startup (32-byte hex) and written to `<data_dir>/daemon.token`. Web GUI reads `?token=<tok>` from URL on first load and stores it in `sessionStorage`, removing it from browser history (`history.replaceState`).
- **Headers:** `Authorization: Bearer <token>` required on all protected routes (`401 Unauthorized` on missing/mismatch).

---

## Endpoints

### `GET /api/health` *(no auth)*
Returns `200 OK`:
```json
{ "status": "ok", "version": "0.1.0", "mode": "loopback" }
```

### `GET /api/status`
```json
{
  "model_resident": "qwen2.5-coder-7b",
  "model_role": "code",
  "gpu_queue_depth": 0,
  "vram_used_mb": 5824,
  "vram_total_mb": 8188,
  "net_status": { "status": "clean" },
  "audit_ok": true,
  "sandbox_tier": "appcontainer",
  "kb_mode": "fts_only"
}
```

### `GET /api/bots`
Returns configured personas from `bots/*.toml`:
```json
{
  "bots": [
    {
      "id": "lead",
      "name": "Ring Lead",
      "description": "Auto-routes tasks by intent and coordinates deliverables",
      "model_role": "reasoning",
      "tools": ["kb_search", "read_file", "write_file", "run_sandbox", "make_xlsx", "make_docx", "make_pptx", "verify_calculation"]
    }
  ]
}
```

### `POST /api/chat` *(SSE stream: `text/event-stream`)*
Request:
```json
{
  "bot": "analyst",
  "message": "Summarise the P-12 vibration log against SOP thresholds and make an xlsx with a chart",
  "attachments": []
}
```
SSE event stream (`event: <name>\ndata: <json>\n\n`):
- `event: token` → `{ "delta": "..." }`
- `event: tool_call` → `{ "id": "tc_1", "name": "kb_search", "arguments": { ... } }`
- `event: approval_required` → `{ "id": "apr_1", "tool": "write_file", "args": { ... }, "risk": "medium" }`
- `event: artifact` → `{ "id": "art_1", "kind": "xlsx", "path": "...", "sha256": "..." }`
- `event: done` → `{ "summary": "...", "model_used": "qwen2.5-coder-7b", "audit_seq": 12 }`
- `event: error` → `{ "code": "unavailable", "message": "..." }`

### `POST /api/approvals/{id}`
Request: `{ "allow": true }`  
Response: `{ "ok": true, "id": "apr_1", "decision": "allowed" }`

### `GET /api/kb/search?q=<query>&limit=10`
```json
{
  "hits": [
    {
      "doc_id": "doc_1",
      "chunk_id": "chk_3",
      "text": "...",
      "score": 0.032,
      "source_path": "demo/industrial/sop_pump_p12_monitoring.md",
      "page": 1,
      "requires_review": false
    }
  ]
}
```

### `POST /api/kb/ingest`
Request: `{ "path": "C:\\path\\to\\file_or_dir" }`  
Response:
```json
{
  "ok": true,
  "ingested_docs": 4,
  "requires_review_count": 1,
  "failed_files": [
    { "path": "C:\\path\\to\\corrupt.png", "reason": "invalid PNG IHDR CRC" }
  ],
  "warnings": [
    { "path": "C:\\path\\to\\drawing.png", "page": null, "code": "vision_unavailable", "message": "OCR fallback only" }
  ]
}
```

### `GET /api/approvals`
Returns pending consequential-tool approvals currently waiting for human Allow/Deny:
```json
{
  "pending": [
    {
      "id": "apr_0123456789",
      "tool": "make_xlsx",
      "args": { "sheet_name": "Findings" },
      "risk": "Generate deliverable spreadsheet"
    }
  ]
}
```

### `GET /api/artifacts`
Returns all registered generated artifacts (`Artifact` records ordered by ID):
```json
{
  "artifacts": [
    {
      "id": "art_xlsx_01234567",
      "kind": "xlsx",
      "path": "artifacts/report.xlsx",
      "sha256": "..."
    }
  ]
}
```

### `GET /api/artifacts/{id}`
Downloads artifact bytes cleanly with safe `Content-Disposition` (path verified inside workspace artifact dir).

### `GET /api/models`
Returns configured model roles (omitting filesystem paths), current residency state, GPU queue depth, and VRAM readings:
```json
{
  "models": [
    {
      "id": "qwen3.5-27b",
      "role": "reasoning",
      "has_mmproj": false,
      "resident": true,
      "size_bytes": 18500000000
    }
  ],
  "model_resident": "qwen3.5-27b",
  "model_role": "reasoning",
  "gpu_queue_depth": 0,
  "vram_used_mb": 4200,
  "vram_total_mb": 32607
}
```

### `GET /api/kb/status`
Returns read-only counts from the local SQLite KB store (`kb_mode`, `doc_count`, `chunk_count`, `vector_count`, `requires_review_count`):
```json
{
  "kb_mode": "hybrid",
  "doc_count": 12,
  "chunk_count": 48,
  "vector_count": 48,
  "requires_review_count": 1
}
```

### `GET /api/audit?since=0`
Returns `{ "events": [ AuditEvent ] }`.

### `GET /api/audit/verify`
Returns `{ "ok": true, "checked_events": 12, "error": null }`.

### `GET /api/netmon`
Returns `{ "root_pid": 1234, "net_status": { "status": "clean" }, "observations": [] }`.

### Ring (optional, off by default)

Available only when `[ring] enabled = true` in `sovereign.toml`; otherwise every route below returns `404 { "error": "ring_disabled" }`. All routes require `Authorization: Bearer` session auth and loopback `Host`/`Origin` headers. Schemas, event frames, and error codes are defined in `docs/ring/CONTRACTS.md` (C3 HTTP endpoints, C4 SSE events):

- `GET /api/ring/config`
- `POST /api/ring/runs`, `GET /api/ring/runs`
- `GET /api/ring/runs/{run_id}`
- `GET /api/ring/runs/{run_id}/events` *(SSE stream: `text/event-stream`)*
- `POST /api/ring/runs/{run_id}/plan`
- `POST /api/ring/runs/{run_id}/cancel`
- `POST /api/ring/runs/{run_id}/resume`
- `GET /api/ring/undo`
- `POST /api/ring/undo/{journal_id}`
- `GET /api/ring/recipes`
- `GET /api/ring/memory`, `POST /api/ring/memory`
- `DELETE /api/ring/memory/{id}`
- `GET /api/ring/contacts`, `POST /api/ring/contacts`
- `DELETE /api/ring/contacts/{id}`

Ring approvals use the existing `POST /api/approvals/{id}` route above.
