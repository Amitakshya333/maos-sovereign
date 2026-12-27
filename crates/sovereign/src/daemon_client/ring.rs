//! Ring & Coworker v2 API client (`ring_api.rs`): runs, plan edits, steering,
//! threads, library files, telemetry, profile, undo, recipes, memory v1+v2,
//! contacts, mail, routines, inbox, and daily brief.

use super::{
    drive_sse_frames, encode_path_segment, encode_query_component, ApiResult, DaemonClient,
    SseFrame,
};
use reqwest::{Method, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sovereign_agent::ring::{AutoApprove, RunMode};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RingStartRunRequest {
    pub prompt: String,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub mode: RunMode,
    #[serde(default)]
    pub auto_approve: AutoApprove,
    #[serde(default = "default_ring_client")]
    pub client: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default)]
    pub enable_thinking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
}

fn default_ring_client() -> String {
    "cli".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingStartRunResponse {
    pub run_id: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub turn_index: Option<u64>,
    pub events_url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RingPlanEditRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_steps: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set_intent: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set_slots: BTreeMap<String, BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RingStreamFrameEvent {
    pub seq: Option<i64>,
    pub event: String,
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RingFrameUpdate {
    Event(RingStreamFrameEvent),
    Error { code: String, message: String },
    StreamEnded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingUndoJournal {
    pub journal_id: String,
    pub run_id: String,
    pub kind: String,
    pub label: String,
    pub op_count: usize,
    pub created_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RingUndoResult {
    pub ok: bool,
    pub undone: usize,
    #[serde(default)]
    pub failed: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingRecipeInfo {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub examples: Vec<String>,
    #[serde(default = "default_true")]
    pub available: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingFilesResponse {
    #[serde(default)]
    pub files: Vec<Value>,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchThreadRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsertTelemetryRequest {
    pub scope_id: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_time: Option<String>,
    pub metric_key: String,
    pub metric_val: String,
    #[serde(default)]
    pub tags: String,
    pub summary: String,
    #[serde(default = "default_empty_obj_str")]
    pub raw_json: String,
}

fn default_empty_obj_str() -> String {
    "{}".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateMemoryV2Request {
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub kind: String,
    pub key: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inclusion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchMemoryV2Request {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inclusion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateContactRequest {
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchContactRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertMailAccountRequest {
    pub email_address: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub smtp_username: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRoutineRequest {
    pub bot_id: String,
    pub title_sentence: String,
    pub trigger_kind: String,
    pub schedule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchRoutineRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_location: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxResolveRequest {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct RunsEnvelope {
    #[serde(default)]
    runs: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct ThreadsEnvelope {
    #[serde(default)]
    threads: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct ItemsEnvelope {
    #[serde(default)]
    items: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct JournalsEnvelope {
    #[serde(default)]
    journals: Vec<RingUndoJournal>,
}

#[derive(Debug, Deserialize)]
struct RecipesEnvelope {
    #[serde(default)]
    recipes: Vec<RingRecipeInfo>,
}

#[derive(Debug, Deserialize)]
struct ContactsEnvelope {
    #[serde(default)]
    contacts: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct AccountsEnvelope {
    #[serde(default)]
    accounts: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct PeersEnvelope {
    #[serde(default)]
    peers: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct RoutinesEnvelope {
    #[serde(default)]
    routines: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct EntriesEnvelope {
    #[serde(default)]
    entries: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct FilesEnvelope {
    #[serde(default)]
    files: Vec<Value>,
}

pub fn decode_ring_frame(frame: &SseFrame) -> Option<RingFrameUpdate> {
    let data: Value = serde_json::from_str(&frame.data).ok()?;
    Some(RingFrameUpdate::Event(RingStreamFrameEvent {
        seq: frame.id,
        event: frame.event.clone(),
        data,
    }))
}

impl DaemonClient {
    pub async fn ring_config(&self) -> ApiResult<Option<Value>> {
        match self.get_json::<Value>("/api/ring/config", true).await {
            Ok(v) => Ok(Some(v)),
            Err(err) if err.is_ring_disabled() => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub async fn ring_start_run(
        &self,
        req: &RingStartRunRequest,
    ) -> ApiResult<RingStartRunResponse> {
        self.post_json("/api/ring/runs", req).await
    }

    pub async fn ring_list_runs(
        &self,
        limit: usize,
        status: Option<&str>,
    ) -> ApiResult<Vec<Value>> {
        let mut path = format!("/api/ring/runs?limit={}", limit.clamp(1, 100));
        if let Some(st) = status.map(str::trim).filter(|s| !s.is_empty()) {
            path.push_str("&status=");
            path.push_str(&encode_query_component(st));
        }
        let env: RunsEnvelope = self.get_json(&path, true).await?;
        Ok(env.runs)
    }

    pub async fn ring_get_run(&self, run_id: &str) -> ApiResult<Value> {
        let path = format!("/api/ring/runs/{}", encode_path_segment(run_id));
        self.get_json(&path, true).await
    }

    pub async fn ring_edit_plan(
        &self,
        run_id: &str,
        req: &RingPlanEditRequest,
    ) -> ApiResult<Value> {
        let path = format!("/api/ring/runs/{}/plan", encode_path_segment(run_id));
        self.post_json(&path, req).await
    }

    pub async fn ring_cancel_run(&self, run_id: &str) -> ApiResult<Value> {
        let path = format!("/api/ring/runs/{}/cancel", encode_path_segment(run_id));
        self.post_empty(&path).await
    }

    pub async fn ring_resume_run(&self, run_id: &str) -> ApiResult<Value> {
        let path = format!("/api/ring/runs/{}/resume", encode_path_segment(run_id));
        self.post_empty(&path).await
    }

    pub async fn ring_steer_run(
        &self,
        run_id: &str,
        action: &str,
        note: Option<&str>,
    ) -> ApiResult<Value> {
        let path = format!("/api/ring/runs/{}/steer", encode_path_segment(run_id));
        let mut body = json!({ "action": action.trim() });
        if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
            body["note"] = json!(n);
        }
        self.post_json(&path, &body).await
    }

    /// Open `/api/ring/activity`: one event each time any of the caller's runs starts or ends.
    pub async fn ring_open_activity(&self) -> ApiResult<Response> {
        self.open_sse(
            Method::GET,
            "/api/ring/activity",
            Option::<&Value>::None,
            None,
        )
        .await
    }

    /// Stream `/api/ring/runs/{run_id}/events` preserving `id:` sequence numbers for replay.
    pub async fn ring_stream_events(
        &self,
        run_id: &str,
        after: Option<i64>,
        tx: mpsc::UnboundedSender<RingFrameUpdate>,
    ) -> i64 {
        let base = format!("/api/ring/runs/{}/events", encode_path_segment(run_id));
        let path = match after.filter(|&v| v > 0) {
            Some(seq) => format!("{base}?after={seq}"),
            None => base,
        };
        let resp = match self
            .open_sse(Method::GET, &path, Option::<&Value>::None, after)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let _ = tx.send(RingFrameUpdate::Error {
                    code: err.code,
                    message: err.message,
                });
                return after.unwrap_or(0);
            }
        };
        drive_sse_frames(
            resp,
            after.unwrap_or(0),
            decode_ring_frame,
            |u| match u {
                RingFrameUpdate::Error { .. } => true,
                RingFrameUpdate::Event(ev) => matches!(ev.event.as_str(), "done" | "error"),
                RingFrameUpdate::StreamEnded => true,
            },
            |msg| RingFrameUpdate::Error {
                code: "stream_error".to_owned(),
                message: msg,
            },
            Some(RingFrameUpdate::StreamEnded),
            &tx,
        )
        .await
    }

    pub async fn ring_list_threads(
        &self,
        limit: usize,
        q: Option<&str>,
        archived: Option<&str>,
    ) -> ApiResult<Vec<Value>> {
        let mut path = format!("/api/ring/threads?limit={}", limit.clamp(1, 200));
        if let Some(query) = q.map(str::trim).filter(|s| !s.is_empty()) {
            path.push_str("&q=");
            path.push_str(&encode_query_component(query));
        }
        if let Some(arch) = archived.map(str::trim).filter(|s| !s.is_empty()) {
            path.push_str("&archived=");
            path.push_str(&encode_query_component(arch));
        }
        let env: ThreadsEnvelope = self.get_json(&path, true).await?;
        Ok(env.threads)
    }

    pub async fn ring_get_thread(&self, thread_id: &str) -> ApiResult<Value> {
        let path = format!("/api/ring/threads/{}", encode_path_segment(thread_id));
        self.get_json(&path, true).await
    }

    pub async fn ring_patch_thread(
        &self,
        thread_id: &str,
        patch: &PatchThreadRequest,
    ) -> ApiResult<Value> {
        let path = format!("/api/ring/threads/{}", encode_path_segment(thread_id));
        self.patch_json(&path, patch).await
    }

    pub async fn ring_delete_thread(&self, thread_id: &str) -> ApiResult<Value> {
        let path = format!("/api/ring/threads/{}", encode_path_segment(thread_id));
        self.delete_json(&path).await
    }

    pub async fn ring_close_thread(
        &self,
        thread_id: &str,
        bot_id: Option<&str>,
    ) -> ApiResult<Value> {
        let path = format!(
            "/api/threads/{}/close",
            encode_path_segment(thread_id)
        );
        let body = match bot_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(b) => json!({ "bot_id": b }),
            None => json!({}),
        };
        self.post_json(&path, &body).await
    }

    pub async fn ring_thread_files(&self, thread_id: &str) -> ApiResult<Vec<Value>> {
        let path = format!(
            "/api/ring/threads/{}/files",
            encode_path_segment(thread_id)
        );
        let env: FilesEnvelope = self.get_json(&path, true).await?;
        Ok(env.files)
    }

    pub async fn ring_list_files(
        &self,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> ApiResult<RingFilesResponse> {
        let mut parts = Vec::new();
        if let Some(l) = limit {
            parts.push(format!("limit={}", l.clamp(1, 200)));
        }
        if let Some(o) = offset {
            parts.push(format!("offset={o}"));
        }
        let path = if parts.is_empty() {
            "/api/ring/files".to_owned()
        } else {
            format!("/api/ring/files?{}", parts.join("&"))
        };
        self.get_json(&path, true).await
    }

    pub async fn ring_query_telemetry(
        &self,
        q: Option<&str>,
        scope: Option<&str>,
        metric_key: Option<&str>,
        limit: usize,
    ) -> ApiResult<Vec<Value>> {
        let mut parts = vec![format!("limit={}", limit.clamp(1, 200))];
        if let Some(v) = q.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("q={}", encode_query_component(v)));
        }
        if let Some(v) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("scope={}", encode_query_component(v)));
        }
        if let Some(v) = metric_key.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("metric_key={}", encode_query_component(v)));
        }
        let path = format!("/api/ring/telemetry?{}", parts.join("&"));
        let env: ItemsEnvelope = self.get_json(&path, true).await?;
        Ok(env.items)
    }

    pub async fn ring_record_telemetry(&self, req: &InsertTelemetryRequest) -> ApiResult<Value> {
        self.post_json("/api/ring/telemetry", req).await
    }

    pub async fn ring_list_profile(&self) -> ApiResult<Vec<Value>> {
        let env: ItemsEnvelope = self.get_json("/api/ring/profile", true).await?;
        Ok(env.items)
    }

    pub async fn ring_upsert_profile(
        &self,
        category: &str,
        key: &str,
        value: &str,
        confidence: Option<f64>,
    ) -> ApiResult<Value> {
        let mut body = json!({
            "category": category.trim(),
            "key": key.trim(),
            "value": value,
        });
        if let Some(c) = confidence {
            body["confidence"] = json!(c);
        }
        self.put_json("/api/ring/profile", &body).await
    }

    pub async fn ring_delete_profile(&self, id: i64) -> ApiResult<Value> {
        let path = format!("/api/ring/profile/{id}");
        self.delete_json(&path).await
    }

    pub async fn ring_list_undo(&self) -> ApiResult<Vec<RingUndoJournal>> {
        let env: JournalsEnvelope = self.get_json("/api/ring/undo", true).await?;
        Ok(env.journals)
    }

    pub async fn ring_undo(&self, journal_id: &str) -> ApiResult<RingUndoResult> {
        let path = format!("/api/ring/undo/{}", encode_path_segment(journal_id));
        self.post_empty(&path).await
    }

    pub async fn ring_list_recipes(&self) -> ApiResult<Vec<RingRecipeInfo>> {
        let env: RecipesEnvelope = self.get_json("/api/ring/recipes", true).await?;
        Ok(env.recipes)
    }

    pub async fn ring_list_memory_v1(&self) -> ApiResult<Vec<Value>> {
        let env: ItemsEnvelope = self.get_json("/api/ring/memory", true).await?;
        Ok(env.items)
    }

    pub async fn ring_save_memory_v1(
        &self,
        kind: &str,
        key: &str,
        value: &str,
    ) -> ApiResult<Value> {
        self.post_json(
            "/api/ring/memory",
            &json!({ "kind": kind.trim(), "key": key.trim(), "value": value }),
        )
        .await
    }

    pub async fn ring_delete_memory_v1(&self, id: i64) -> ApiResult<Value> {
        let path = format!("/api/ring/memory/{id}");
        self.delete_json(&path).await
    }

    pub async fn get_memory_v2(&self, bot_id: Option<&str>) -> ApiResult<Value> {
        let path = match bot_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(bid) => format!("/api/memory?bot_id={}", encode_query_component(bid)),
            None => "/api/memory".to_owned(),
        };
        self.get_json(&path, true).await
    }

    pub async fn add_memory_v2(&self, req: &CreateMemoryV2Request) -> ApiResult<Value> {
        self.post_json("/api/memory", req).await
    }

    pub async fn patch_memory_v2(
        &self,
        id: i64,
        req: &PatchMemoryV2Request,
    ) -> ApiResult<Value> {
        let path = format!("/api/memory/{id}");
        self.patch_json(&path, req).await
    }

    pub async fn delete_memory_v2(&self, id: i64, target: &str) -> ApiResult<Value> {
        let path = format!(
            "/api/memory/{id}?target={}",
            encode_query_component(target.trim())
        );
        self.delete_json(&path).await
    }

    pub async fn clear_memory_v2(
        &self,
        target: &str,
        bot_id: Option<&str>,
    ) -> ApiResult<Value> {
        let mut body = json!({ "target": target.trim() });
        if let Some(bid) = bot_id.map(str::trim).filter(|s| !s.is_empty()) {
            body["bot_id"] = json!(bid);
        }
        self.post_json("/api/memory/clear", &body).await
    }

    pub async fn list_memory_journal(&self, limit: usize) -> ApiResult<Vec<Value>> {
        let path = format!("/api/memory/journal?limit={}", limit.clamp(1, 500));
        let env: EntriesEnvelope = self.get_json(&path, true).await?;
        Ok(env.entries)
    }

    pub async fn undo_memory_journal(&self, journal_id: &str) -> ApiResult<Value> {
        let path = format!("/api/memory/undo/{}", encode_path_segment(journal_id));
        self.post_empty(&path).await
    }

    pub async fn list_contacts(&self, q: Option<&str>) -> ApiResult<Vec<Value>> {
        let path = match q.map(str::trim).filter(|s| !s.is_empty()) {
            Some(query) => format!("/api/ring/contacts?q={}", encode_query_component(query)),
            None => "/api/ring/contacts".to_owned(),
        };
        let env: ContactsEnvelope = self.get_json(&path, true).await?;
        Ok(env.contacts)
    }

    pub async fn add_contact(&self, req: &CreateContactRequest) -> ApiResult<Value> {
        self.post_json("/api/ring/contacts", req).await
    }

    pub async fn patch_contact(&self, id: i64, req: &PatchContactRequest) -> ApiResult<Value> {
        let path = format!("/api/ring/contacts/{id}");
        self.patch_json(&path, req).await
    }

    pub async fn delete_contact(&self, id: i64) -> ApiResult<Value> {
        let path = format!("/api/ring/contacts/{id}");
        self.delete_json(&path).await
    }

    pub async fn list_mail_messages(
        &self,
        folder: Option<&str>,
        q: Option<&str>,
        limit: usize,
    ) -> ApiResult<Value> {
        let mut parts = vec![format!("limit={}", limit.clamp(1, 200))];
        if let Some(f) = folder.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("folder={}", encode_query_component(f)));
        }
        if let Some(query) = q.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("q={}", encode_query_component(query)));
        }
        let path = format!("/api/ring/mail/messages?{}", parts.join("&"));
        self.get_json(&path, true).await
    }

    pub async fn get_mail_message(&self, msg_id: &str) -> ApiResult<Value> {
        let path = format!(
            "/api/ring/mail/messages/{}",
            encode_path_segment(msg_id)
        );
        self.get_json(&path, true).await
    }

    pub async fn mark_mail_read(&self, msg_id: &str) -> ApiResult<Value> {
        let path = format!(
            "/api/ring/mail/messages/{}/read",
            encode_path_segment(msg_id)
        );
        self.post_empty(&path).await
    }

    pub async fn list_mail_accounts(&self) -> ApiResult<Vec<Value>> {
        let env: AccountsEnvelope = self.get_json("/api/ring/mail/accounts", true).await?;
        Ok(env.accounts)
    }

    pub async fn upsert_mail_account(
        &self,
        user_id: &str,
        req: &UpsertMailAccountRequest,
    ) -> ApiResult<Value> {
        let path = format!(
            "/api/ring/mail/accounts/{}",
            encode_path_segment(user_id)
        );
        self.put_json(&path, req).await
    }

    pub async fn delete_mail_account(&self, user_id: &str) -> ApiResult<Value> {
        let path = format!(
            "/api/ring/mail/accounts/{}",
            encode_path_segment(user_id)
        );
        self.delete_json(&path).await
    }

    pub async fn list_mail_peers(&self) -> ApiResult<Vec<Value>> {
        let env: PeersEnvelope = self.get_json("/api/ring/mail/peers", true).await?;
        Ok(env.peers)
    }

    pub async fn upsert_mail_peer(&self, body: &Value) -> ApiResult<Value> {
        self.post_json("/api/ring/mail/peers", body).await
    }

    pub async fn delete_mail_peer(&self, peer_id: &str) -> ApiResult<Value> {
        let path = format!("/api/ring/mail/peers/{}", encode_path_segment(peer_id));
        self.delete_json(&path).await
    }

    pub async fn test_mail_connection(
        &self,
        host: Option<&str>,
        port: Option<u16>,
    ) -> ApiResult<Value> {
        let mut body = json!({});
        if let Some(h) = host.map(str::trim).filter(|s| !s.is_empty()) {
            body["host"] = json!(h);
        }
        if let Some(p) = port {
            body["port"] = json!(p);
        }
        self.post_json("/api/ring/mail/test", &body).await
    }

    pub async fn list_routines(&self, bot_id: Option<&str>) -> ApiResult<Vec<Value>> {
        let path = match bot_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(bid) => format!("/api/routines?bot_id={}", encode_query_component(bid)),
            None => "/api/routines".to_owned(),
        };
        let env: RoutinesEnvelope = self.get_json(&path, true).await?;
        Ok(env.routines)
    }

    pub async fn create_routine(&self, req: &CreateRoutineRequest) -> ApiResult<Value> {
        self.post_json("/api/routines", req).await
    }

    pub async fn patch_routine(&self, id: &str, req: &PatchRoutineRequest) -> ApiResult<Value> {
        let path = format!("/api/routines/{}", encode_path_segment(id));
        self.patch_json(&path, req).await
    }

    pub async fn delete_routine(&self, id: &str) -> ApiResult<Value> {
        let path = format!("/api/routines/{}", encode_path_segment(id));
        self.delete_json(&path).await
    }

    pub async fn run_routine_now(&self, id: &str) -> ApiResult<Value> {
        let path = format!("/api/routines/{}/run", encode_path_segment(id));
        self.post_empty(&path).await
    }

    pub async fn list_routine_runs(&self, id: &str, limit: usize) -> ApiResult<Vec<Value>> {
        let path = format!(
            "/api/routines/{}/runs?limit={}",
            encode_path_segment(id),
            limit.clamp(1, 200)
        );
        let env: RunsEnvelope = self.get_json(&path, true).await?;
        Ok(env.runs)
    }

    pub async fn list_inbox(&self, tab: Option<&str>, limit: usize) -> ApiResult<Value> {
        let mut parts = vec![format!("limit={}", limit.clamp(1, 100))];
        if let Some(t) = tab.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("tab={}", encode_query_component(t)));
        }
        let path = format!("/api/inbox?{}", parts.join("&"));
        self.get_json(&path, true).await
    }

    pub async fn resolve_inbox_item(
        &self,
        item_id: &str,
        req: &InboxResolveRequest,
    ) -> ApiResult<Value> {
        let path = format!("/api/inbox/{}/resolve", encode_path_segment(item_id));
        self.post_json(&path, req).await
    }

    pub async fn get_inbox_brief(&self, date: Option<&str>) -> ApiResult<Value> {
        let path = match date.map(str::trim).filter(|s| !s.is_empty()) {
            Some(d) => format!("/api/inbox/brief?date={}", encode_query_component(d)),
            None => "/api/inbox/brief".to_owned(),
        };
        self.get_json(&path, true).await
    }

    pub async fn save_inbox_brief(&self, date: &str, sections: &Value) -> ApiResult<Value> {
        self.put_json(
            "/api/inbox/brief",
            &json!({ "date": date.trim(), "sections": sections }),
        )
        .await
    }
}
