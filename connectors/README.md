# Connectors (CW-07)

SIH connectors live in `crates/sovereign-vault/src/connectors.rs`. Both are
poll-based (no watcher crate) and idempotent.

## Drop folder (`kind = "drop_folder"`)

- Flat directory; only top-level files are read (subdirs, symlinks, dotfiles
  and `done/` are skipped).
- Supported files are ingested, then moved to `<drop>/done/` (name
  de-duplicated). Processed files always move, even when unchanged.
- Unsupported files stay in place and count as `skipped_unsupported`; failed
  files stay in place and count as `failed` with per-file errors.
- Poll cadence is `[vault].poll_interval_secs` (default 30 s); each poll stamps
  `vault_sources.last_polled_at`.

## Watched folders (`kind = "watched_folder"`)

- Existing shares/folders registered read-only via `[vault].watched_folders`
  (`{ path, scope, labels?, clearance?, retention_days? }`).
- Scanned recursively (sorted, dotfiles/dot-dirs and symlinks skipped) and
  never modified.

## Ingest semantics (both)

- Manifest key `(source_id, source_path, sha256)`; unchanged files skip,
  changed paths supersede, `deleted` rows reactivate.
- Tabular files (CSV, XLSX first sheet, JSON, NDJSON) write one `records` row
  per table row plus one `series_points` row per non-null numeric cell
  (entity key = entity columns joined by `|`, metric = full column name).
- Documents (MD, TXT, PDF, DOCX, images) write manifest rows only.
- Every row carries the source scope + labels (+ detector hits on document
  text and record JSON); writes authorize through `DocAccess`.
- Audit: `source_file_ingest_started` (pre-write, fails the file closed) +
  `source_file_ingested` per file, `source_file_ingest_failed` on errors,
  `retention_purge` per retention run.
