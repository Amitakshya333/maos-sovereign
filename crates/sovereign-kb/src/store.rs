//! SQLite-backed FTS5 + vector cosine + deterministic tag graph knowledge base.

use crate::chunker::{chunk_text, ChunkConfig};
use crate::embedder::{
    cosine_similarity, decode_f32_le, encode_f32_le, Embedder, OnnxMiniLmEmbedder,
};
use crate::fts::{
    build_expanded_fts5_and_query, build_expanded_fts5_or_query, sanitize_fts5_content_query,
    sanitize_fts5_query,
};
use crate::tags::extract_tags;
use rusqlite::{params, params_from_iter, types::Value, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sovereign_vault::{
    authorize_write, build_caller_filter, builtin_packs, detect_labels, Caller, CallerFilter,
    DocAccess, LabelPack,
};
use sha2::{Digest, Sha256};
use sovereign_types::{KbDocInput, KbHit, KbStore, Result, SovereignError};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Reciprocal Rank Fusion constant (`k = 60`).
pub const RRF_K: f64 = 60.0;

/// Default Reciprocal Rank Fusion weight applied to FTS5 results (vector weight is `1.0`).
pub const DEFAULT_FTS_WEIGHT: f64 = 1.5;

const SCHEMA_SQL: &str = r#"
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS docs (
    doc_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    source_path TEXT NOT NULL,
    page INTEGER,
    requires_review INTEGER NOT NULL DEFAULT 0,
    sha256 TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS chunks (
    chunk_id TEXT PRIMARY KEY,
    doc_id TEXT NOT NULL REFERENCES docs(doc_id) ON DELETE CASCADE,
    chunk_index INTEGER NOT NULL,
    page INTEGER,
    requires_review INTEGER NOT NULL DEFAULT 0,
    text TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_chunks_doc_id ON chunks(doc_id);

CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
    doc_id UNINDEXED,
    chunk_id UNINDEXED,
    page UNINDEXED,
    text,
    tokenize='unicode61'
);

CREATE TABLE IF NOT EXISTS vectors (
    chunk_id TEXT PRIMARY KEY REFERENCES chunks(chunk_id) ON DELETE CASCADE,
    dims INTEGER NOT NULL,
    embedding BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS entities (
    tag TEXT PRIMARY KEY,
    kind TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS edges (
    src_tag TEXT NOT NULL,
    rel TEXT NOT NULL,
    dst_tag TEXT NOT NULL,
    source_doc_id TEXT NOT NULL,
    PRIMARY KEY (src_tag, rel, dst_tag, source_doc_id)
);

CREATE INDEX IF NOT EXISTS idx_edges_src ON edges(src_tag);
CREATE INDEX IF NOT EXISTS idx_edges_dst ON edges(dst_tag);
"#;

/// Entity stored in the `entities` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entity {
    pub tag: String,
    pub kind: String,
}

/// Directed or co-occurrence edge stored in the `edges` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub src_tag: String,
    pub rel: String,
    pub dst_tag: String,
    pub source_doc_id: String,
}

impl GraphEdge {
    /// Return the other endpoint of this edge given `tag` (case-insensitive).
    pub fn peer(&self, tag: &str) -> &str {
        if self.src_tag.eq_ignore_ascii_case(tag) {
            &self.dst_tag
        } else {
            &self.src_tag
        }
    }
}

/// Thread-safe embedded SQLite FTS5 + vector cosine + tag graph store.
pub struct SqliteKbStore {
    conn: Mutex<Connection>,
    embedder: Arc<dyn Embedder>,
    chunk_config: ChunkConfig,
    fts_weight: f64,
    label_packs: Vec<LabelPack>,
}

impl SqliteKbStore {
    /// Open or create a persistent SQLite KB database at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    SovereignError::Io(format!(
                        "failed to create KB directory '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        let conn = Connection::open(path).map_err(sqlite_err)?;
        conn.busy_timeout(std::time::Duration::from_millis(5000))
            .map_err(sqlite_err)?;
        conn.execute_batch("PRAGMA journal_mode = WAL;")
            .map_err(sqlite_err)?;
        Self::from_connection(conn)
    }

    /// Open an isolated in-memory SQLite KB database (useful for tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(sqlite_err)?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_millis(5000))
            .map_err(sqlite_err)?;
        conn.execute_batch(SCHEMA_SQL).map_err(sqlite_err)?;
        ensure_docs_scope_columns(&conn)?;
        ensure_caller_acl_columns(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            embedder: Arc::new(OnnxMiniLmEmbedder::default()),
            chunk_config: ChunkConfig::default(),
            fts_weight: DEFAULT_FTS_WEIGHT,
            label_packs: builtin_packs(),
        })
    }

    /// Return the total number of distinct indexed documents in the store.
    pub fn doc_count(&self) -> Result<usize> {
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM docs", [], |row| row.get(0))
            .map_err(sqlite_err)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Return the total number of indexed text chunks in the store.
    pub fn chunk_count(&self) -> Result<usize> {
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM chunks", [], |row| row.get(0))
            .map_err(sqlite_err)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Return the number of stored chunk embedding vectors.
    pub fn vector_count(&self) -> Result<usize> {
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM vectors", [], |row| row.get(0))
            .map_err(sqlite_err)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Backfill missing chunk embeddings for chunks not yet present in `vectors`.
    ///
    /// Computes embeddings outside the SQLite lock, skips gracefully (`Ok(inserted_so_far)`) if
    /// the configured embedder reports [`SovereignError::Unavailable`], and writes completed
    /// vectors in a single transaction. Returns the number of vectors written.
    pub fn backfill_missing_vectors(&self, batch_limit: usize) -> Result<usize> {
        if batch_limit == 0 {
            return Ok(0);
        }

        let pending: Vec<(String, String)> = {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT c.chunk_id, c.text
                     FROM chunks c
                     LEFT JOIN vectors v ON v.chunk_id = c.chunk_id
                     WHERE v.chunk_id IS NULL
                     ORDER BY c.doc_id ASC, c.chunk_index ASC
                     LIMIT ?1",
                )
                .map_err(sqlite_err)?;
            let rows = stmt
                .query_map(params![batch_limit as i64], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(sqlite_err)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(sqlite_err)?
        };

        if pending.is_empty() {
            return Ok(0);
        }

        let mut encoded = Vec::new();
        for (chunk_id, text) in pending {
            match self.embedder.embed(&text) {
                Ok(vec) if !vec.is_empty() => {
                    let dims = vec.len() as i64;
                    let blob = encode_f32_le(&vec);
                    encoded.push((chunk_id, dims, blob));
                }
                Ok(_) => {}
                Err(SovereignError::Unavailable(msg)) => {
                    tracing::warn!(
                        target: "sovereign_kb::store",
                        "Vector backfill paused because embedder is unavailable: {msg}"
                    );
                    break;
                }
                Err(err) => return Err(err),
            }
        }

        if encoded.is_empty() {
            return Ok(0);
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        let count = encoded.len();
        {
            let mut insert = tx
                .prepare(
                    "INSERT OR REPLACE INTO vectors (chunk_id, dims, embedding)
                     VALUES (?1, ?2, ?3)",
                )
                .map_err(sqlite_err)?;
            for (chunk_id, dims, blob) in encoded {
                insert
                    .execute(params![chunk_id, dims, blob])
                    .map_err(sqlite_err)?;
            }
        }
        tx.commit().map_err(sqlite_err)?;
        Ok(count)
    }

    /// Return the number of indexed documents flagged `requires_review = 1`.
    pub fn requires_review_count(&self) -> Result<usize> {
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM docs WHERE requires_review != 0",
                [],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Override the embedding provider (defaults to `OnnxMiniLmEmbedder`).
    pub fn with_embedder(mut self, embedder: Arc<dyn Embedder>) -> Self {
        self.embedder = embedder;
        self
    }

    /// Override chunking window/overlap parameters.
    pub fn with_chunk_config(mut self, chunk_config: ChunkConfig) -> Self {
        self.chunk_config = chunk_config;
        self
    }

    /// Override the Reciprocal Rank Fusion weight applied to FTS5 ranks (vector weight is `1.0`).
    ///
    /// Non-finite or negative values fall back to [`DEFAULT_FTS_WEIGHT`].
    pub fn with_fts_weight(mut self, fts_weight: f64) -> Self {
        if fts_weight.is_finite() && fts_weight >= 0.0 {
            self.fts_weight = fts_weight;
        } else {
            tracing::warn!(
                target: "sovereign_kb::store",
                fts_weight,
                fallback = DEFAULT_FTS_WEIGHT,
                "ignoring invalid FTS weight; using default"
            );
            self.fts_weight = DEFAULT_FTS_WEIGHT;
        }
        self
    }

    /// Override the label packs used for Caller filtering (defaults to builtins).
    pub fn with_label_packs(mut self, packs: Vec<LabelPack>) -> Self {
        self.label_packs = packs;
        self
    }

    /// Return the configured FTS5 Reciprocal Rank Fusion weight (vector weight is `1.0`).
    pub fn fts_weight(&self) -> f64 {
        self.fts_weight
    }

    /// Directly store a vector embedding for an existing `chunk_id` (useful for testing hybrid RRF).
    pub fn store_chunk_vector(&self, chunk_id: &str, embedding: &[f32]) -> Result<()> {
        if embedding.is_empty() {
            return Err(SovereignError::InvalidInput(
                "embedding vector must not be empty".into(),
            ));
        }
        let blob = encode_f32_le(embedding);
        let dims = embedding.len() as i64;
        let conn = self.lock_conn()?;
        let affected = conn
            .execute(
                "INSERT OR REPLACE INTO vectors (chunk_id, dims, embedding)
                 SELECT chunk_id, ?2, ?3 FROM chunks WHERE chunk_id = ?1",
                params![chunk_id, dims, blob],
            )
            .map_err(sqlite_err)?;
        if affected == 0 {
            return Err(SovereignError::InvalidInput(format!(
                "unknown chunk_id '{chunk_id}'"
            )));
        }
        Ok(())
    }

    /// List all `chunk_id` values belonging to `doc_id` in chunk order.
    pub fn get_chunk_ids_for_doc(&self, doc_id: &str) -> Result<Vec<String>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare("SELECT chunk_id FROM chunks WHERE doc_id = ?1 ORDER BY chunk_index ASC")
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![doc_id], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Fetch an entity from the `entities` table by tag name.
    pub fn get_entity(&self, tag: &str) -> Result<Option<Entity>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT tag, kind FROM entities WHERE UPPER(tag) = UPPER(?1)",
            params![tag],
            |row| {
                Ok(Entity {
                    tag: row.get(0)?,
                    kind: row.get(1)?,
                })
            },
        )
        .optional()
        .map_err(sqlite_err)
    }

    /// Return all graph edges incident to `tag` (`src_tag` or `dst_tag`, case-insensitive).
    pub fn graph_neighbors(&self, tag: &str) -> Result<Vec<GraphEdge>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT src_tag, rel, dst_tag, source_doc_id
                 FROM edges
                 WHERE UPPER(src_tag) = UPPER(?1) OR UPPER(dst_tag) = UPPER(?1)
                 ORDER BY rel ASC, src_tag ASC, dst_tag ASC, source_doc_id ASC",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![tag], |row| {
                Ok(GraphEdge {
                    src_tag: row.get(0)?,
                    rel: row.get(1)?,
                    dst_tag: row.get(2)?,
                    source_doc_id: row.get(3)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Perform vector cosine similarity search over stored chunk embeddings.
    pub fn search_vectors(&self, query_vec: &[f32], limit: usize) -> Result<Vec<KbHit>> {
        if limit == 0 || query_vec.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn()?;
        let mut hits = search_vectors_inner(&conn, query_vec, None, None, limit)?;
        hits.truncate(limit);
        Ok(hits)
    }

    /// Ingest a document tagged with optional `scope_id` and `event_time` metadata for scoped retrieval.
    pub fn ingest_scoped_text(
        &self,
        doc: &KbDocInput,
        scope_id: &str,
        event_time: Option<&str>,
    ) -> Result<String> {
        self.ingest_doc_internal(doc, scope_id, event_time)
    }

    /// Hybrid RRF search with mandatory SQL `scope_id` and optional `event_time >= since` pre-filters
    /// applied before FTS5/vector candidate limits.
    pub fn search_scoped(
        &self,
        query: &str,
        scope_id: Option<&str>,
        since: Option<&str>,
        limit: usize,
    ) -> Result<Vec<KbHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let query_vec = match self.embedder.embed(query) {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(SovereignError::Unavailable(msg)) => {
                tracing::warn!(
                    target: "sovereign_kb::store",
                    "Embedder unavailable during scoped search ({msg}); using FTS5-only ranking"
                );
                None
            }
            Err(err) => return Err(err),
        };
        self.search_hybrid_with_vector_scoped(query, query_vec.as_deref(), scope_id, since, limit)
    }

    /// Caller-filtered hybrid search: the SQL WHERE predicate runs before ranking/LIMIT.
    pub fn search_as(&self, caller: &Caller, query: &str, limit: usize) -> Result<Vec<KbHit>> {
        self.search_scoped_as(caller, query, None, None, limit)
    }

    /// Caller-filtered variant of [`Self::search_scoped`].
    pub fn search_scoped_as(
        &self,
        caller: &Caller,
        query: &str,
        scope_id: Option<&str>,
        since: Option<&str>,
        limit: usize,
    ) -> Result<Vec<KbHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let query_vec = match self.embedder.embed(query) {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(SovereignError::Unavailable(msg)) => {
                tracing::warn!(
                    target: "sovereign_kb::store",
                    "Embedder unavailable during scoped search ({msg}); using FTS5-only ranking"
                );
                None
            }
            Err(err) => return Err(err),
        };
        self.search_hybrid_with_vector_scoped_as(
            caller,
            query,
            query_vec.as_deref(),
            scope_id,
            since,
            limit,
        )
    }

    /// Caller-filtered variant of [`Self::search_hybrid_with_vector`].
    pub fn search_hybrid_with_vector_as(
        &self,
        caller: &Caller,
        query: &str,
        query_vec: Option<&[f32]>,
        limit: usize,
    ) -> Result<Vec<KbHit>> {
        self.search_hybrid_with_vector_scoped_as(caller, query, query_vec, None, None, limit)
    }

    /// Hybrid Reciprocal Rank Fusion (`k = 60`) search combining FTS5 BM25 and vector cosine
    /// similarity when `query_vec` is `Some` and stored vectors exist.
    pub fn search_hybrid_with_vector(
        &self,
        query: &str,
        query_vec: Option<&[f32]>,
        limit: usize,
    ) -> Result<Vec<KbHit>> {
        self.search_hybrid_with_vector_scoped(query, query_vec, None, None, limit)
    }

    /// Scoped variant of [`Self::search_hybrid_with_vector`], pre-filtering `docs.scope_id` and
    /// `docs.event_time >= since` before FTS5/vector limits and RRF fusion.
    pub fn search_hybrid_with_vector_scoped(
        &self,
        query: &str,
        query_vec: Option<&[f32]>,
        scope_id: Option<&str>,
        since: Option<&str>,
        limit: usize,
    ) -> Result<Vec<KbHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let norm_scope = scope_id.map(str::trim).filter(|s| !s.is_empty());
        let norm_since = since.map(str::trim).filter(|s| !s.is_empty());
        let candidate_limit = limit.saturating_mul(4).max(20);
        let conn = self.lock_conn()?;

        let fts_hits = search_fts_cascaded(&conn, query, norm_scope, norm_since, candidate_limit)?;

        let vec_hits = match query_vec {
            Some(qv) if !qv.is_empty() => {
                search_vectors_inner(&conn, qv, norm_scope, norm_since, limit)?
            }
            _ => Vec::new(),
        };

        Ok(fuse_rrf(fts_hits, vec_hits, self.fts_weight, limit))
    }

    /// Caller-filtered variant of [`Self::search_hybrid_with_vector_scoped`].
    /// Admin callers run the original unfiltered SQL (workstation-identical).
    pub fn search_hybrid_with_vector_scoped_as(
        &self,
        caller: &Caller,
        query: &str,
        query_vec: Option<&[f32]>,
        scope_id: Option<&str>,
        since: Option<&str>,
        limit: usize,
    ) -> Result<Vec<KbHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let norm_scope = scope_id.map(str::trim).filter(|s| !s.is_empty());
        let norm_since = since.map(str::trim).filter(|s| !s.is_empty());
        let candidate_limit = limit.saturating_mul(4).max(20);
        if caller.is_admin() {
            let conn = self.lock_conn()?;
            let fts_hits =
                search_fts_cascaded(&conn, query, norm_scope, norm_since, candidate_limit)?;
            let vec_hits = match query_vec {
                Some(qv) if !qv.is_empty() => {
                    search_vectors_inner(&conn, qv, norm_scope, norm_since, limit)?
                }
                _ => Vec::new(),
            };
            return Ok(fuse_rrf(fts_hits, vec_hits, self.fts_weight, limit));
        }
        let filter = build_caller_filter(
            caller,
            &self.label_packs,
            "c.scope",
            "c.clearance_level",
            "c.labels_json",
        );
        let conn = self.lock_conn()?;
        let fts_hits =
            search_fts_cascaded_as(&conn, query, norm_scope, norm_since, candidate_limit, &filter)?;
        let vec_hits = match query_vec {
            Some(qv) if !qv.is_empty() => {
                search_vectors_inner_as(&conn, qv, norm_scope, norm_since, limit, &filter)?
            }
            _ => Vec::new(),
        };
        Ok(fuse_rrf(fts_hits, vec_hits, self.fts_weight, limit))
    }

    /// Caller-filtered variant of [`Self::search_vectors`].
    pub fn search_vectors_as(
        &self,
        caller: &Caller,
        query_vec: &[f32],
        limit: usize,
    ) -> Result<Vec<KbHit>> {
        if limit == 0 || query_vec.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn()?;
        let mut hits = if caller.is_admin() {
            search_vectors_inner(&conn, query_vec, None, None, limit)?
        } else {
            let filter = build_caller_filter(
                caller,
                &self.label_packs,
                "c.scope",
                "c.clearance_level",
                "c.labels_json",
            );
            search_vectors_inner_as(&conn, query_vec, None, None, limit, &filter)?
        };
        hits.truncate(limit);
        Ok(hits)
    }

    /// Ingest with an explicit access label: detectors union extra labels, the
    /// level auto-raises to the pack minimum, and non-admin writes are authorized.
    pub fn ingest_text_as(
        &self,
        caller: &Caller,
        doc: &KbDocInput,
        access: &DocAccess,
    ) -> Result<String> {
        self.ingest_doc_internal_as(caller, doc, "", None, access)
    }

    /// Caller-filtered variant of [`Self::ingest_scoped_text`].
    pub fn ingest_scoped_text_as(
        &self,
        caller: &Caller,
        doc: &KbDocInput,
        scope_id: &str,
        event_time: Option<&str>,
        access: &DocAccess,
    ) -> Result<String> {
        self.ingest_doc_internal_as(caller, doc, scope_id, event_time, access)
    }

    fn ingest_doc_internal_as(
        &self,
        caller: &Caller,
        doc: &KbDocInput,
        scope_id: &str,
        event_time: Option<&str>,
        access: &DocAccess,
    ) -> Result<String> {
        let mut labels = access.labels.clone();
        for detected in detect_labels(
            &format!("{} {}", doc.title, doc.text),
            &self.label_packs,
        ) {
            if !labels.contains(&detected) {
                labels.push(detected);
            }
        }
        labels.sort();
        labels.dedup();
        let requested = DocAccess {
            scope: access.scope.clone(),
            labels,
            clearance_level: access.clearance_level,
        };
        let authed = authorize_write(caller, &self.label_packs, &requested)?;
        self.ingest_doc_internal_with_access(doc, scope_id, event_time, Some(&authed))
    }

    fn ingest_doc_internal(
        &self,
        doc: &KbDocInput,
        scope_id: &str,
        event_time: Option<&str>,
    ) -> Result<String> {
        self.ingest_doc_internal_with_access(doc, scope_id, event_time, None)
    }

    fn ingest_doc_internal_with_access(
        &self,
        doc: &KbDocInput,
        scope_id: &str,
        event_time: Option<&str>,
        access: Option<&DocAccess>,
    ) -> Result<String> {
        let (acl_scope, acl_labels_json, acl_level) = match access {
            Some(a) => (
                a.scope.clone(),
                serde_json::to_string(&a.labels)
                    .map_err(|e| SovereignError::Internal(format!("failed to encode labels: {e}")))?,
                a.clearance_level,
            ),
            // Pre-CW-04 workstation rows: the private workstation scope at internal.
            None => ("private:local:admin".to_owned(), "[]".to_owned(), 1),
        };
        let doc_sha = compute_doc_sha256(doc);
        let doc_id = if access.is_some() {
            compute_scoped_doc_id(&doc_sha, &acl_scope, &acl_labels_json, acl_level)
        } else {
            doc_sha.clone()
        };
        let chunks = chunk_text(&doc.text, doc.page, doc.requires_review, &self.chunk_config);

        // Precompute optional embeddings outside the SQLite lock.
        let mut chunk_embeddings: Vec<Option<Vec<f32>>> = Vec::with_capacity(chunks.len());
        let mut embedder_unavailable = false;
        for chunk in &chunks {
            if embedder_unavailable {
                chunk_embeddings.push(None);
                continue;
            }
            match self.embedder.embed(&chunk.text) {
                Ok(vec) if !vec.is_empty() => chunk_embeddings.push(Some(vec)),
                Ok(_) => chunk_embeddings.push(None),
                Err(SovereignError::Unavailable(msg)) => {
                    tracing::warn!(
                        target: "sovereign_kb::store",
                        "Embedding skipped during ingest ({msg}); storing FTS5 + graph only"
                    );
                    embedder_unavailable = true;
                    chunk_embeddings.push(None);
                }
                Err(err) => return Err(err),
            }
        }

        let title_tags = extract_tags(&doc.title);

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;

        // Make re-ingestion of the exact same document idempotent.
        tx.execute("DELETE FROM chunks_fts WHERE doc_id = ?1", params![&doc_id])
            .map_err(sqlite_err)?;
        tx.execute(
            "DELETE FROM edges WHERE source_doc_id = ?1",
            params![&doc_id],
        )
        .map_err(sqlite_err)?;
        tx.execute("DELETE FROM docs WHERE doc_id = ?1", params![&doc_id])
            .map_err(sqlite_err)?;

        tx.execute(
            "INSERT INTO docs (doc_id, title, source_path, page, requires_review, sha256, scope_id, event_time, scope, labels_json, clearance_level)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                &doc_id,
                &doc.title,
                &doc.source_path,
                doc.page.map(i64::from),
                i64::from(doc.requires_review),
                &doc_sha,
                scope_id.trim(),
                event_time.map(str::trim).filter(|s| !s.is_empty()),
                &acl_scope,
                &acl_labels_json,
                acl_level,
            ],
        )
        .map_err(sqlite_err)?;

        let mut doc_tag_names = BTreeSet::new();
        for tt in &title_tags {
            tx.execute(
                "INSERT OR IGNORE INTO entities (tag, kind) VALUES (?1, ?2)",
                params![&tt.tag, tt.kind.as_str()],
            )
            .map_err(sqlite_err)?;
            doc_tag_names.insert(tt.tag.clone());
        }

        for (chunk, maybe_vec) in chunks.iter().zip(chunk_embeddings) {
            let chunk_id = format!("{doc_id}:{}", chunk.chunk_index);
            let page_i64 = chunk.page.map(i64::from);

            tx.execute(
                "INSERT INTO chunks (chunk_id, doc_id, chunk_index, page, requires_review, text, scope, labels_json, clearance_level)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    &chunk_id,
                    &doc_id,
                    chunk.chunk_index as i64,
                    page_i64,
                    i64::from(chunk.requires_review),
                    &chunk.text,
                    &acl_scope,
                    &acl_labels_json,
                    acl_level,
                ],
            )
            .map_err(sqlite_err)?;

            tx.execute(
                "INSERT INTO chunks_fts (doc_id, chunk_id, page, text)
                 VALUES (?1, ?2, ?3, ?4)",
                params![&doc_id, &chunk_id, page_i64, &chunk.text],
            )
            .map_err(sqlite_err)?;

            if let Some(vec) = maybe_vec {
                let dims = vec.len() as i64;
                let blob = encode_f32_le(&vec);
                tx.execute(
                    "INSERT INTO vectors (chunk_id, dims, embedding) VALUES (?1, ?2, ?3)",
                    params![&chunk_id, dims, blob],
                )
                .map_err(sqlite_err)?;
            }

            let chunk_tags = extract_tags(&chunk.text);
            for ct in &chunk_tags {
                tx.execute(
                    "INSERT OR IGNORE INTO entities (tag, kind) VALUES (?1, ?2)",
                    params![&ct.tag, ct.kind.as_str()],
                )
                .map_err(sqlite_err)?;
                doc_tag_names.insert(ct.tag.clone());
            }

            // Deterministic co-occurrence edges between distinct tags in the same chunk.
            for i in 0..chunk_tags.len() {
                for j in (i + 1)..chunk_tags.len() {
                    let a = &chunk_tags[i].tag;
                    let b = &chunk_tags[j].tag;
                    let (src, dst) = if a < b { (a, b) } else { (b, a) };
                    tx.execute(
                        "INSERT OR IGNORE INTO edges (src_tag, rel, dst_tag, source_doc_id)
                         VALUES (?1, 'CO_OCCURS', ?2, ?3)",
                        params![src, dst, &doc_id],
                    )
                    .map_err(sqlite_err)?;
                }
            }
        }

        // Record MENTIONS edges from the document (and any title-level SOP/doc tag) to all extracted tags.
        for tag in &doc_tag_names {
            tx.execute(
                "INSERT OR IGNORE INTO edges (src_tag, rel, dst_tag, source_doc_id)
                 VALUES (?1, 'MENTIONS', ?2, ?3)",
                params![&doc_id, tag, &doc_id],
            )
            .map_err(sqlite_err)?;

            for tt in &title_tags {
                if &tt.tag != tag {
                    tx.execute(
                        "INSERT OR IGNORE INTO edges (src_tag, rel, dst_tag, source_doc_id)
                         VALUES (?1, 'MENTIONS', ?2, ?3)",
                        params![&tt.tag, tag, &doc_id],
                    )
                    .map_err(sqlite_err)?;
                }
            }
        }

        tx.commit().map_err(sqlite_err)?;
        Ok(doc_id)
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| SovereignError::Internal("KB SQLite mutex poisoned".into()))
    }
}

impl KbStore for SqliteKbStore {
    fn ingest_text(&self, doc: &KbDocInput) -> Result<String> {
        self.ingest_doc_internal(doc, "", None)
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<KbHit>> {
        self.search_scoped(query, None, None, limit)
    }
}

fn search_fts_cascaded(
    conn: &Connection,
    query: &str,
    scope_id: Option<&str>,
    since: Option<&str>,
    candidate_limit: usize,
) -> Result<Vec<KbHit>> {
    use std::collections::HashSet;

    let mut combined = Vec::new();
    let mut seen_chunks = HashSet::new();

    let push_unique = |hits: Vec<KbHit>, out: &mut Vec<KbHit>, seen: &mut HashSet<String>| {
        for hit in hits {
            if out.len() >= candidate_limit {
                break;
            }
            if seen.insert(hit.chunk_id.clone()) {
                out.push(hit);
            }
        }
    };

    // Tier 1: Exact FTS5 implicit-AND over all sanitized tokens (highest precision).
    let exact_query = sanitize_fts5_query(query);
    if let Some(ref fts_query) = exact_query {
        let hits = search_fts_inner(conn, fts_query, scope_id, since, candidate_limit)?;
        push_unique(hits, &mut combined, &mut seen_chunks);
    }

    if combined.len() >= candidate_limit {
        return Ok(combined);
    }

    // Tier 2: Content-only FTS5 AND (strips conversational stopwords such as "what is the").
    let content_query = sanitize_fts5_content_query(query);
    if let Some(ref cq) = content_query {
        if content_query != exact_query {
            let hits = search_fts_inner(conn, cq, scope_id, since, candidate_limit)?;
            push_unique(hits, &mut combined, &mut seen_chunks);
        }
    }

    if combined.len() >= candidate_limit {
        return Ok(combined);
    }

    // Tier 3: Synonym/stem/prefix-expanded conjunctive AND (keeps high multi-concept precision).
    if let Some(expanded_and) = build_expanded_fts5_and_query(query) {
        let hits = search_fts_inner(conn, &expanded_and, scope_id, since, candidate_limit)?;
        push_unique(hits, &mut combined, &mut seen_chunks);
    }

    if !combined.is_empty() {
        return Ok(combined);
    }

    // Tier 4: Zero-hit fallback — relaxed synonym/stem OR + 1-hop graph neighbors.
    let neighbor_tags = collect_query_neighbor_tags(conn, query, None)?;
    if let Some(expanded_or) = build_expanded_fts5_or_query(query, &neighbor_tags) {
        let hits = search_fts_inner(conn, &expanded_or, scope_id, since, candidate_limit)?;
        push_unique(hits, &mut combined, &mut seen_chunks);
    }

    Ok(combined)
}

fn collect_query_neighbor_tags(
    conn: &Connection,
    query: &str,
    filter: Option<&CallerFilter>,
) -> Result<Vec<String>> {
    let tags = extract_tags(query);
    if tags.is_empty() {
        return Ok(Vec::new());
    }
    let mut neighbors = BTreeSet::new();
    let sql = match filter {
        Some(f) => format!(
            "SELECT DISTINCT e.src_tag, e.dst_tag
             FROM edges e
             JOIN docs c ON c.doc_id = e.source_doc_id
             WHERE (UPPER(e.src_tag) = UPPER(?) OR UPPER(e.dst_tag) = UPPER(?))
               AND ({})",
            f.clause
        ),
        None => "SELECT src_tag, dst_tag
                 FROM edges
                 WHERE UPPER(src_tag) = UPPER(?) OR UPPER(dst_tag) = UPPER(?)"
            .to_owned(),
    };
    let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;

    for tag in tags {
        let mut params: Vec<Value> = vec![Value::Text(tag.tag.clone()), Value::Text(tag.tag.clone())];
        if let Some(f) = filter {
            params.extend(f.params.iter().cloned());
        }
        let mut rows = stmt.query(params_from_iter(params)).map_err(sqlite_err)?;
        while let Some(row) = rows.next().map_err(sqlite_err)? {
            let src: String = row.get(0).map_err(sqlite_err)?;
            let dst: String = row.get(1).map_err(sqlite_err)?;
            let peer = if src.eq_ignore_ascii_case(&tag.tag) {
                dst
            } else {
                src
            };
            // Skip SHA-256 hex doc_id vertices; keep human-readable equipment/SOP tags.
            if peer.len() <= 24 {
                neighbors.insert(peer);
            }
        }
    }
    Ok(neighbors.into_iter().collect())
}

fn search_fts_inner(
    conn: &Connection,
    fts_query: &str,
    scope_id: Option<&str>,
    since: Option<&str>,
    limit: usize,
) -> Result<Vec<KbHit>> {
    let mut stmt = conn
        .prepare(
            "SELECT f.doc_id, f.chunk_id, f.text, bm25(chunks_fts) AS bm25_score,
                    d.source_path, c.page, c.requires_review
             FROM chunks_fts f
             JOIN chunks c ON c.chunk_id = f.chunk_id
             JOIN docs d ON d.doc_id = f.doc_id
             WHERE chunks_fts MATCH ?1
               AND (?2 IS NULL OR d.scope_id = ?2)
               AND (?3 IS NULL OR (d.event_time IS NOT NULL AND d.event_time >= ?3))
             ORDER BY bm25(chunks_fts) ASC, c.chunk_index ASC
             LIMIT ?4",
        )
        .map_err(sqlite_err)?;

    let rows = stmt
        .query_map(params![fts_query, scope_id, since, limit as i64], |row| {
            let page_opt: Option<i64> = row.get(5)?;
            let req_review: i64 = row.get(6)?;
            let raw_bm25: f64 = row.get(3)?;
            Ok(KbHit {
                doc_id: row.get(0)?,
                chunk_id: row.get(1)?,
                text: row.get(2)?,
                score: -raw_bm25,
                source_path: row.get(4)?,
                page: page_opt.and_then(|p| u32::try_from(p).ok()),
                requires_review: req_review != 0,
            })
        })
        .map_err(sqlite_err)?;

    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

fn search_vectors_inner(
    conn: &Connection,
    query_vec: &[f32],
    scope_id: Option<&str>,
    since: Option<&str>,
    limit: usize,
) -> Result<Vec<KbHit>> {
    let target_dims = query_vec.len() as i64;
    let mut stmt = conn
        .prepare(
            "SELECT c.doc_id, c.chunk_id, c.text, d.source_path, c.page, c.requires_review, v.embedding
             FROM vectors v
             JOIN chunks c ON c.chunk_id = v.chunk_id
             JOIN docs d ON d.doc_id = c.doc_id
             WHERE v.dims = ?1
               AND (?2 IS NULL OR d.scope_id = ?2)
               AND (?3 IS NULL OR (d.event_time IS NOT NULL AND d.event_time >= ?3))",
        )
        .map_err(sqlite_err)?;

    let mut scored = Vec::new();
    let mut rows = stmt
        .query(params![target_dims, scope_id, since])
        .map_err(sqlite_err)?;
    while let Some(row) = rows.next().map_err(sqlite_err)? {
        let blob: Vec<u8> = row.get(6).map_err(sqlite_err)?;
        let emb = decode_f32_le(&blob)?;
        let sim = f64::from(cosine_similarity(query_vec, &emb));
        let page_opt: Option<i64> = row.get(4).map_err(sqlite_err)?;
        let req_review: i64 = row.get(5).map_err(sqlite_err)?;
        scored.push(KbHit {
            doc_id: row.get(0).map_err(sqlite_err)?,
            chunk_id: row.get(1).map_err(sqlite_err)?,
            text: row.get(2).map_err(sqlite_err)?,
            score: sim,
            source_path: row.get(3).map_err(sqlite_err)?,
            page: page_opt.and_then(|p| u32::try_from(p).ok()),
            requires_review: req_review != 0,
        });
    }

    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.chunk_id.cmp(&b.chunk_id))
    });
    scored.truncate(limit);
    Ok(scored)
}

fn fuse_rrf(
    fts_hits: Vec<KbHit>,
    vec_hits: Vec<KbHit>,
    fts_weight: f64,
    limit: usize,
) -> Vec<KbHit> {
    let mut fused: HashMap<String, KbHit> = HashMap::new();

    for (rank, mut hit) in fts_hits.into_iter().enumerate() {
        let rrf = fts_weight / (RRF_K + (rank + 1) as f64);
        hit.score = rrf;
        fused.insert(hit.chunk_id.clone(), hit);
    }

    for (rank, mut hit) in vec_hits.into_iter().enumerate() {
        let rrf = 1.0 / (RRF_K + (rank + 1) as f64);
        match fused.get_mut(&hit.chunk_id) {
            Some(existing) => existing.score += rrf,
            None => {
                hit.score = rrf;
                fused.insert(hit.chunk_id.clone(), hit);
            }
        }
    }

    let mut out: Vec<KbHit> = fused.into_values().collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.chunk_id.cmp(&b.chunk_id))
    });
    out.truncate(limit);
    out
}

fn search_fts_cascaded_as(
    conn: &Connection,
    query: &str,
    scope_id: Option<&str>,
    since: Option<&str>,
    candidate_limit: usize,
    filter: &CallerFilter,
) -> Result<Vec<KbHit>> {
    use std::collections::HashSet;

    let mut combined = Vec::new();
    let mut seen_chunks = HashSet::new();

    let push_unique = |hits: Vec<KbHit>, out: &mut Vec<KbHit>, seen: &mut HashSet<String>| {
        for hit in hits {
            if out.len() >= candidate_limit {
                break;
            }
            if seen.insert(hit.chunk_id.clone()) {
                out.push(hit);
            }
        }
    };

    let exact_query = sanitize_fts5_query(query);
    if let Some(ref fts_query) = exact_query {
        let hits = search_fts_inner_as(conn, fts_query, scope_id, since, candidate_limit, filter)?;
        push_unique(hits, &mut combined, &mut seen_chunks);
    }

    if combined.len() >= candidate_limit {
        return Ok(combined);
    }

    let content_query = sanitize_fts5_content_query(query);
    if let Some(ref cq) = content_query {
        if content_query != exact_query {
            let hits = search_fts_inner_as(conn, cq, scope_id, since, candidate_limit, filter)?;
            push_unique(hits, &mut combined, &mut seen_chunks);
        }
    }

    if combined.len() >= candidate_limit {
        return Ok(combined);
    }

    if let Some(expanded_and) = build_expanded_fts5_and_query(query) {
        let hits =
            search_fts_inner_as(conn, &expanded_and, scope_id, since, candidate_limit, filter)?;
        push_unique(hits, &mut combined, &mut seen_chunks);
    }

    if !combined.is_empty() {
        return Ok(combined);
    }

    let neighbor_tags = collect_query_neighbor_tags(conn, query, Some(filter))?;
    if let Some(expanded_or) = build_expanded_fts5_or_query(query, &neighbor_tags) {
        let hits =
            search_fts_inner_as(conn, &expanded_or, scope_id, since, candidate_limit, filter)?;
        push_unique(hits, &mut combined, &mut seen_chunks);
    }

    Ok(combined)
}

fn search_fts_inner_as(
    conn: &Connection,
    fts_query: &str,
    scope_id: Option<&str>,
    since: Option<&str>,
    limit: usize,
    filter: &CallerFilter,
) -> Result<Vec<KbHit>> {
    let sql = format!(
        "SELECT f.doc_id, f.chunk_id, f.text, bm25(chunks_fts) AS bm25_score,
                d.source_path, c.page, c.requires_review
         FROM chunks_fts f
         JOIN chunks c ON c.chunk_id = f.chunk_id
         JOIN docs d ON d.doc_id = f.doc_id
         WHERE chunks_fts MATCH ?
           AND (? IS NULL OR d.scope_id = ?)
           AND (? IS NULL OR (d.event_time IS NOT NULL AND d.event_time >= ?))
           AND ({})
         ORDER BY bm25(chunks_fts) ASC, c.chunk_index ASC
         LIMIT ?",
        filter.clause
    );
    let mut params: Vec<Value> = Vec::with_capacity(6 + filter.params.len());
    params.push(Value::Text(fts_query.to_owned()));
    let scope_param = scope_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .map(Value::Text)
        .unwrap_or(Value::Null);
    params.push(scope_param.clone());
    params.push(scope_param);
    let since_param = since
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .map(Value::Text)
        .unwrap_or(Value::Null);
    params.push(since_param.clone());
    params.push(since_param);
    params.extend(filter.params.iter().cloned());
    params.push(Value::Integer(limit as i64));

    let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params_from_iter(params), |row| {
            let page_opt: Option<i64> = row.get(5)?;
            let req_review: i64 = row.get(6)?;
            let raw_bm25: f64 = row.get(3)?;
            Ok(KbHit {
                doc_id: row.get(0)?,
                chunk_id: row.get(1)?,
                text: row.get(2)?,
                score: -raw_bm25,
                source_path: row.get(4)?,
                page: page_opt.and_then(|p| u32::try_from(p).ok()),
                requires_review: req_review != 0,
            })
        })
        .map_err(sqlite_err)?;

    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

fn search_vectors_inner_as(
    conn: &Connection,
    query_vec: &[f32],
    scope_id: Option<&str>,
    since: Option<&str>,
    limit: usize,
    filter: &CallerFilter,
) -> Result<Vec<KbHit>> {
    let target_dims = query_vec.len() as i64;
    let sql = format!(
        "SELECT c.doc_id, c.chunk_id, c.text, d.source_path, c.page, c.requires_review, v.embedding
         FROM vectors v
         JOIN chunks c ON c.chunk_id = v.chunk_id
         JOIN docs d ON d.doc_id = c.doc_id
         WHERE v.dims = ?
           AND (? IS NULL OR d.scope_id = ?)
           AND (? IS NULL OR (d.event_time IS NOT NULL AND d.event_time >= ?))
           AND ({})",
        filter.clause
    );
    let mut params: Vec<Value> = Vec::with_capacity(6 + filter.params.len());
    params.push(Value::Integer(target_dims));
    let scope_param = scope_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .map(Value::Text)
        .unwrap_or(Value::Null);
    params.push(scope_param.clone());
    params.push(scope_param);
    let since_param = since
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .map(Value::Text)
        .unwrap_or(Value::Null);
    params.push(since_param.clone());
    params.push(since_param);
    params.extend(filter.params.iter().cloned());

    let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
    let mut scored = Vec::new();
    let mut rows = stmt.query(params_from_iter(params)).map_err(sqlite_err)?;
    while let Some(row) = rows.next().map_err(sqlite_err)? {
        let blob: Vec<u8> = row.get(6).map_err(sqlite_err)?;
        let emb = decode_f32_le(&blob)?;
        let sim = f64::from(cosine_similarity(query_vec, &emb));
        let page_opt: Option<i64> = row.get(4).map_err(sqlite_err)?;
        let req_review: i64 = row.get(5).map_err(sqlite_err)?;
        scored.push(KbHit {
            doc_id: row.get(0).map_err(sqlite_err)?,
            chunk_id: row.get(1).map_err(sqlite_err)?,
            text: row.get(2).map_err(sqlite_err)?,
            score: sim,
            source_path: row.get(3).map_err(sqlite_err)?,
            page: page_opt.and_then(|p| u32::try_from(p).ok()),
            requires_review: req_review != 0,
        });
    }

    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.chunk_id.cmp(&b.chunk_id))
    });
    scored.truncate(limit);
    Ok(scored)
}

fn compute_doc_sha256(doc: &KbDocInput) -> String {
    let mut hasher = Sha256::new();
    hasher.update(doc.title.as_bytes());
    hasher.update([0u8]);
    hasher.update(doc.source_path.as_bytes());
    hasher.update([0u8]);
    if let Some(page) = doc.page {
        hasher.update(page.to_le_bytes());
    }
    hasher.update([0u8]);
    hasher.update([u8::from(doc.requires_review)]);
    hasher.update([0u8]);
    hasher.update(doc.text.as_bytes());
    hex::encode(hasher.finalize())
}

fn compute_scoped_doc_id(
    doc_sha: &str,
    scope: &str,
    labels_json: &str,
    clearance_level: i64,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(doc_sha.as_bytes());
    hasher.update([0u8]);
    hasher.update(scope.as_bytes());
    hasher.update([0u8]);
    hasher.update(labels_json.as_bytes());
    hasher.update([0u8]);
    hasher.update(clearance_level.to_le_bytes());
    hex::encode(hasher.finalize())
}

fn ensure_docs_scope_columns(conn: &Connection) -> Result<()> {
    let mut has_scope = false;
    let mut has_event_time = false;
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(docs)")
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(sqlite_err)?;
        for r in rows {
            match r.map_err(sqlite_err)?.as_str() {
                "scope_id" => has_scope = true,
                "event_time" => has_event_time = true,
                _ => {}
            }
        }
    }
    if !has_scope {
        conn.execute_batch("ALTER TABLE docs ADD COLUMN scope_id TEXT NOT NULL DEFAULT '';")
            .map_err(sqlite_err)?;
    }
    if !has_event_time {
        conn.execute_batch("ALTER TABLE docs ADD COLUMN event_time TEXT;")
            .map_err(sqlite_err)?;
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_docs_scope ON docs(scope_id, event_time);")
        .map_err(sqlite_err)?;
    Ok(())
}

/// Additive CW-04 migration: scope/labels/clearance on docs + chunks (CONTRACTS 2.3).
fn ensure_caller_acl_columns(conn: &Connection) -> Result<()> {
    for table in ["docs", "chunks"] {
        let columns = table_columns(conn, table)?;
        for (column, ddl) in [
            (
                "scope",
                "ADD COLUMN scope TEXT NOT NULL DEFAULT 'private:local:admin'",
            ),
            (
                "labels_json",
                "ADD COLUMN labels_json TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "clearance_level",
                "ADD COLUMN clearance_level INTEGER NOT NULL DEFAULT 1",
            ),
        ] {
            if !columns.contains(column) {
                conn.execute_batch(&format!("ALTER TABLE {table} {ddl};"))
                    .map_err(sqlite_err)?;
            }
        }
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_docs_scope_clearance ON docs(scope, clearance_level);",
    )
    .map_err(sqlite_err)?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_chunks_scope_clearance ON chunks(scope, clearance_level);",
    )
    .map_err(sqlite_err)?;
    Ok(())
}

fn table_columns(conn: &Connection, table: &str) -> Result<BTreeSet<String>> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(sqlite_err)?;
    let mut out = BTreeSet::new();
    for name in rows {
        out.insert(name.map_err(sqlite_err)?);
    }
    Ok(out)
}

fn sqlite_err(err: rusqlite::Error) -> SovereignError {
    SovereignError::Internal(format!("sqlite error: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_search_pre_filters_before_rrf_and_respects_since() {
        let store = SqliteKbStore::open_in_memory().expect("open kb");
        let doc_a = KbDocInput {
            title: "Line A Vibration".to_owned(),
            source_path: "telemetry/a.json".to_owned(),
            text: "Pump P-12 bearing vibration RMS 6.2 mm/s alert".to_owned(),
            page: None,
            requires_review: false,
        };
        let doc_b = KbDocInput {
            title: "Line B Vibration".to_owned(),
            source_path: "telemetry/b.json".to_owned(),
            text: "Pump P-12 bearing vibration RMS 7.4 mm/s secret".to_owned(),
            page: None,
            requires_review: false,
        };
        let id_a = store
            .ingest_scoped_text(&doc_a, "plant_a", Some("2026-12-06T10:00:00Z"))
            .unwrap();
        let id_b = store
            .ingest_scoped_text(&doc_b, "plant_b", Some("2026-12-01T10:00:00Z"))
            .unwrap();
        let ca = &store.get_chunk_ids_for_doc(&id_a).unwrap()[0];
        let cb = &store.get_chunk_ids_for_doc(&id_b).unwrap()[0];
        store.store_chunk_vector(ca, &[0.8, 0.2]).unwrap();
        store.store_chunk_vector(cb, &[1.0, 0.0]).unwrap();

        let scoped_a = store
            .search_hybrid_with_vector_scoped(
                "Pump P-12 vibration",
                Some(&[1.0, 0.0]),
                Some("plant_a"),
                Some("2026-12-05T00:00:00Z"),
                5,
            )
            .unwrap();
        assert_eq!(scoped_a.len(), 1);
        assert_eq!(scoped_a[0].doc_id, id_a);

        let too_recent = store
            .search_scoped(
                "Pump P-12 vibration",
                Some("plant_a"),
                Some("2026-12-07T00:00:00Z"),
                5,
            )
            .unwrap();
        assert!(too_recent.is_empty());
    }
}
