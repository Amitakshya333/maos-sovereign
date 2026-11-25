use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sovereign_types::{AuditEvent, Result, SovereignError};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

/// Verification report matching `GET /api/audit/verify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditVerifyResult {
    pub ok: bool,
    pub checked_events: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AuditHead {
    last_seq: u64,
    last_hash: String,
    count: usize,
}

enum WriterCmd {
    Append {
        event: serde_json::Value,
        reply: Sender<Result<AuditEvent>>,
    },
    Shutdown,
}

/// Single-writer hash-chained JSONL audit log for C4-skel.
///
/// Replaced by `sovereign_safety::AuditLog` once C1 integrates in `int-3`.
pub struct AuditStore {
    jsonl_path: PathBuf,
    head_path: PathBuf,
    tx: Sender<WriterCmd>,
    worker: Option<JoinHandle<()>>,
}

impl AuditStore {
    /// Open or create `audit.jsonl` + `audit.head` under `data_dir`.
    pub fn open(data_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_dir).map_err(|e| {
            SovereignError::Io(format!(
                "failed to create audit directory '{}': {e}",
                data_dir.display()
            ))
        })?;
        let jsonl_path = data_dir.join("audit.jsonl");
        let head_path = data_dir.join("audit.head");

        let (next_seq, last_hash, existing_count) = load_tail_state(&jsonl_path)?;
        if existing_count > 0 && !head_path.exists() {
            write_head_atomic(
                &head_path,
                &AuditHead {
                    last_seq: next_seq.saturating_sub(1),
                    last_hash: last_hash.clone(),
                    count: existing_count,
                },
            )?;
        }

        let (tx, rx) = mpsc::channel::<WriterCmd>();
        let writer_jsonl = jsonl_path.clone();
        let writer_head = head_path.clone();
        let worker = thread::Builder::new()
            .name("sovereign-audit-writer".to_owned())
            .spawn(move || {
                run_writer_loop(
                    writer_jsonl,
                    writer_head,
                    next_seq,
                    last_hash,
                    existing_count,
                    rx,
                );
            })
            .map_err(|e| SovereignError::Internal(format!("failed spawning audit writer: {e}")))?;

        Ok(Self {
            jsonl_path,
            head_path,
            tx,
            worker: Some(worker),
        })
    }

    pub fn append(&self, event: serde_json::Value) -> Result<AuditEvent> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WriterCmd::Append {
                event,
                reply: reply_tx,
            })
            .map_err(|e| SovereignError::Internal(format!("audit writer channel closed: {e}")))?;
        reply_rx
            .recv()
            .map_err(|e| SovereignError::Internal(format!("audit writer reply dropped: {e}")))?
    }

    pub fn events_since(&self, since_seq: u64) -> Result<Vec<AuditEvent>> {
        let events = read_all_events(&self.jsonl_path)?;
        Ok(events
            .into_iter()
            .filter(|ev| ev.seq >= since_seq)
            .collect())
    }

    pub fn verify(&self) -> AuditVerifyResult {
        verify_files(&self.jsonl_path, &self.head_path)
    }
}

impl Drop for AuditStore {
    fn drop(&mut self) {
        let _ = self.tx.send(WriterCmd::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn run_writer_loop(
    jsonl_path: PathBuf,
    head_path: PathBuf,
    mut next_seq: u64,
    mut last_hash: String,
    mut count: usize,
    rx: mpsc::Receiver<WriterCmd>,
) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriterCmd::Append { event, reply } => {
                let res = append_one(
                    &jsonl_path,
                    &head_path,
                    &mut next_seq,
                    &mut last_hash,
                    &mut count,
                    event,
                );
                let _ = reply.send(res);
            }
            WriterCmd::Shutdown => break,
        }
    }
}

fn append_one(
    jsonl_path: &Path,
    head_path: &Path,
    next_seq: &mut u64,
    last_hash: &mut String,
    count: &mut usize,
    event: serde_json::Value,
) -> Result<AuditEvent> {
    let seq = *next_seq;
    let prev_hash = if seq == 0 {
        String::new()
    } else {
        last_hash.clone()
    };
    let ts = Utc::now().to_rfc3339();
    let hash = compute_event_hash(seq, &ts, &event, &prev_hash)?;
    let entry = AuditEvent {
        seq,
        ts,
        event,
        prev_hash,
        hash: hash.clone(),
    };

    let line = serde_json::to_string(&entry)
        .map_err(|e| SovereignError::Internal(format!("failed serializing audit event: {e}")))?;

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(jsonl_path)
        .map_err(|e| {
            SovereignError::Io(format!(
                "failed opening audit log '{}': {e}",
                jsonl_path.display()
            ))
        })?;
    writeln!(file, "{line}")
        .and_then(|_| file.flush())
        .map_err(|e| {
            SovereignError::Io(format!(
                "failed writing audit log '{}': {e}",
                jsonl_path.display()
            ))
        })?;

    let new_count = *count + 1;
    write_head_atomic(
        head_path,
        &AuditHead {
            last_seq: seq,
            last_hash: hash.clone(),
            count: new_count,
        },
    )?;

    *next_seq = seq + 1;
    *last_hash = hash;
    *count = new_count;
    Ok(entry)
}

fn load_tail_state(jsonl_path: &Path) -> Result<(u64, String, usize)> {
    if !jsonl_path.exists() {
        return Ok((0, String::new(), 0));
    }
    let events = read_all_events(jsonl_path)?;
    if let Some(last) = events.last() {
        Ok((last.seq + 1, last.hash.clone(), events.len()))
    } else {
        Ok((0, String::new(), 0))
    }
}

fn read_all_events(jsonl_path: &Path) -> Result<Vec<AuditEvent>> {
    if !jsonl_path.exists() {
        return Ok(Vec::new());
    }
    let file = File::open(jsonl_path).map_err(|e| {
        SovereignError::Io(format!(
            "failed opening audit log '{}': {e}",
            jsonl_path.display()
        ))
    })?;
    let reader = BufReader::new(file);
    let mut events = Vec::new();
    for (idx, line_res) in reader.lines().enumerate() {
        let line = line_res.map_err(|e| {
            SovereignError::Io(format!(
                "failed reading line {} of '{}': {e}",
                idx + 1,
                jsonl_path.display()
            ))
        })?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ev: AuditEvent = serde_json::from_str(trimmed).map_err(|e| {
            SovereignError::InvalidInput(format!("corrupt JSON on audit line {}: {e}", idx + 1))
        })?;
        events.push(ev);
    }
    Ok(events)
}

pub fn verify_files(jsonl_path: &Path, head_path: &Path) -> AuditVerifyResult {
    let expected_head = if head_path.exists() {
        match std::fs::read_to_string(head_path)
            .ok()
            .and_then(|s| serde_json::from_str::<AuditHead>(&s).ok())
        {
            Some(head) => Some(head),
            None => {
                return AuditVerifyResult {
                    ok: false,
                    checked_events: 0,
                    error: Some(format!("corrupt audit head file '{}'", head_path.display())),
                };
            }
        }
    } else {
        None
    };

    let events = match read_all_events(jsonl_path) {
        Ok(list) => list,
        Err(err) => {
            return AuditVerifyResult {
                ok: false,
                checked_events: 0,
                error: Some(err.to_string()),
            };
        }
    };

    let mut expected_prev = String::new();
    for (idx, ev) in events.iter().enumerate() {
        let expected_seq = idx as u64;
        if ev.seq != expected_seq {
            return AuditVerifyResult {
                ok: false,
                checked_events: idx,
                error: Some(format!(
                    "sequence mismatch at index {idx}: expected {expected_seq}, got {}",
                    ev.seq
                )),
            };
        }
        if ev.prev_hash != expected_prev {
            return AuditVerifyResult {
                ok: false,
                checked_events: idx,
                error: Some(format!(
                    "prev_hash mismatch at seq {}: expected '{expected_prev}', got '{}'",
                    ev.seq, ev.prev_hash
                )),
            };
        }
        let recomputed = match compute_event_hash(ev.seq, &ev.ts, &ev.event, &ev.prev_hash) {
            Ok(h) => h,
            Err(err) => {
                return AuditVerifyResult {
                    ok: false,
                    checked_events: idx,
                    error: Some(err.to_string()),
                };
            }
        };
        if ev.hash != recomputed {
            return AuditVerifyResult {
                ok: false,
                checked_events: idx,
                error: Some(format!("hash mismatch at seq {}", ev.seq)),
            };
        }
        expected_prev = ev.hash.clone();
    }

    if let Some(head) = expected_head {
        match events.last() {
            Some(last)
                if events.len() != head.count
                    || last.seq != head.last_seq
                    || last.hash != head.last_hash =>
            {
                return AuditVerifyResult {
                    ok: false,
                    checked_events: events.len(),
                    error: Some(format!(
                        "audit tail truncation or mismatch detected (expected count={} seq={}, found count={} seq={})",
                        head.count, head.last_seq, events.len(), last.seq
                    )),
                };
            }
            Some(_) => {}
            None if head.count > 0 => {
                return AuditVerifyResult {
                    ok: false,
                    checked_events: 0,
                    error: Some(format!(
                        "audit log is empty but head expected {} event(s)",
                        head.count
                    )),
                };
            }
            None => {}
        }
    }

    AuditVerifyResult {
        ok: true,
        checked_events: events.len(),
        error: None,
    }
}

fn write_head_atomic(head_path: &Path, head: &AuditHead) -> Result<()> {
    let tmp_path = head_path.with_extension("head.tmp");
    let body = serde_json::to_string(head)
        .map_err(|e| SovereignError::Internal(format!("failed serializing audit head: {e}")))?;
    std::fs::write(&tmp_path, body).map_err(|e| {
        SovereignError::Io(format!(
            "failed writing temp audit head '{}': {e}",
            tmp_path.display()
        ))
    })?;
    if head_path.exists() {
        let _ = std::fs::remove_file(head_path);
    }
    std::fs::rename(&tmp_path, head_path).map_err(|e| {
        SovereignError::Io(format!(
            "failed committing audit head '{}': {e}",
            head_path.display()
        ))
    })
}

fn compute_event_hash(
    seq: u64,
    ts: &str,
    event: &serde_json::Value,
    prev_hash: &str,
) -> Result<String> {
    let event_json = serde_json::to_string(event)
        .map_err(|e| SovereignError::Internal(format!("failed serializing event payload: {e}")))?;
    let mut hasher = Sha256::new();
    hasher.update(seq.to_le_bytes());
    hasher.update([0u8]);
    hasher.update(ts.as_bytes());
    hasher.update([0u8]);
    hasher.update(prev_hash.as_bytes());
    hasher.update([0u8]);
    hasher.update(event_json.as_bytes());
    Ok(hex::encode(hasher.finalize()))
}
