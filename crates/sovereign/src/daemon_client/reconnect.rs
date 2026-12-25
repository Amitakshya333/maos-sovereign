//! Shared SSE reconnect supervisor with exponential backoff, positive-`seq`
//! deduplication, `HealthInfo.instance_id` restart cursor reset, visible gap
//! indicators, and Ring `GET /api/ring/runs/{id}` refetch after unsequenced
//! (`seq = 0` / missing `id:`) `token`/`thinking` frames.

use super::code::{decode_code_frame, CodeStreamEvent, CodeStreamUpdate};
use super::dive::{decode_dive_frame, DiveStreamEvent, DiveStreamUpdate};
use super::ring::{decode_ring_frame, RingFrameUpdate, RingStreamFrameEvent};
use super::{encode_path_segment, ApiError, DaemonClient, SseFrame, SseFrameDecoder};
use futures_util::StreamExt;
use reqwest::Method;
use serde_json::Value;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

pub const DEFAULT_RECONNECT_INITIAL_DELAY: Duration = Duration::from_millis(250);
pub const DEFAULT_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(10);
pub const DEFAULT_RECONNECT_MULTIPLIER: u32 = 2;

/// Exponential backoff configuration for supervised SSE connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub initial_delay: Duration,
    pub max_delay: Duration,
    /// Per-attempt growth factor (clamped to >= 1).
    pub multiplier: u32,
    /// Optional cap on consecutive reconnect attempts (`None` = retry until terminal/cancelled).
    pub max_attempts: Option<u32>,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_delay: DEFAULT_RECONNECT_INITIAL_DELAY,
            max_delay: DEFAULT_RECONNECT_MAX_DELAY,
            multiplier: DEFAULT_RECONNECT_MULTIPLIER,
            max_attempts: None,
        }
    }
}

impl ReconnectPolicy {
    /// Deterministic capped exponential backoff delay for zero-based `attempt`.
    pub fn delay_for_attempt(&self, attempt: u32) -> Duration {
        let max = self.max_delay;
        let mut delay = self.initial_delay.min(max);
        if delay.is_zero() {
            return Duration::ZERO;
        }
        let mult = self.multiplier.max(1);
        for _ in 0..attempt {
            if delay >= max {
                return max;
            }
            delay = delay.saturating_mul(mult).min(max);
        }
        delay
    }
}

/// Decision returned by [`StreamCursor::accept_seq`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorAction {
    Deliver,
    DropDuplicate { seq: i64 },
    DeliverWithGap {
        expected_after: i64,
        received_seq: i64,
        missing_count: i64,
    },
}

/// Tracks stream sequence progress, daemon `instance_id`, and unsequenced frames.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamCursor {
    pub last_seq: i64,
    pub instance_id: Option<String>,
    /// Set whenever a frame arrives without a positive sequence number (`None` or `Some(0)`),
    /// such as ephemeral Ring `token` / `thinking` / `agent_thought` frames.
    pub saw_unsequenced_since_seq: bool,
}

impl StreamCursor {
    pub fn new(initial_last_seq: i64) -> Self {
        Self {
            last_seq: initial_last_seq.max(0),
            instance_id: None,
            saw_unsequenced_since_seq: false,
        }
    }

    /// Observe `HealthInfo.instance_id`. Returns `true` (and resets `last_seq` to `0`)
    /// only when a non-empty `instance_id` changes from a previously recorded non-empty value.
    pub fn observe_instance_id(&mut self, observed: Option<&str>) -> bool {
        let Some(next) = observed.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        match self.instance_id.as_deref() {
            None => {
                self.instance_id = Some(next.to_owned());
                false
            }
            Some(prev) if prev == next => false,
            Some(_) => {
                self.instance_id = Some(next.to_owned());
                self.last_seq = 0;
                self.saw_unsequenced_since_seq = false;
                true
            }
        }
    }

    /// Evaluate an incoming event's sequence number against the cursor.
    ///
    /// - `None` or `Some(0)`: unsequenced frame (always delivered; marks `saw_unsequenced_since_seq`).
    /// - `Some(s)` with `s < 0`: ignored for cursor advancement and delivered.
    /// - `Some(s)` with `s <= last_seq`: duplicate (`DropDuplicate`).
    /// - `Some(s)` with `last_seq > 0 && s > last_seq + 1`: advances cursor and emits `DeliverWithGap`.
    /// - Otherwise: advances cursor and emits `Deliver`.
    pub fn accept_seq(&mut self, seq: Option<i64>) -> CursorAction {
        match seq {
            None | Some(0) => {
                self.saw_unsequenced_since_seq = true;
                CursorAction::Deliver
            }
            Some(s) if s < 0 => CursorAction::Deliver,
            Some(s) if s <= self.last_seq => CursorAction::DropDuplicate { seq: s },
            Some(s) => {
                let prev = self.last_seq;
                self.last_seq = s;
                if prev > 0 && s > prev + 1 {
                    CursorAction::DeliverWithGap {
                        expected_after: prev,
                        received_seq: s,
                        missing_count: s - prev - 1,
                    }
                } else {
                    CursorAction::Deliver
                }
            }
        }
    }
}

/// Output emitted by supervised SSE streams.
#[derive(Debug, Clone, PartialEq)]
pub enum SupervisedUpdate<T> {
    Event(T),
    /// Visible indicator when positive sequence numbers skip ahead or when an
    /// unsequenced Ring stream reconnects and ephemeral output may be missing.
    Gap {
        expected_after: i64,
        received_seq: Option<i64>,
        missing_count: Option<i64>,
        reason: String,
    },
    /// Daemon `HealthInfo.instance_id` changed across reconnects; cursor reset to `0`.
    InstanceReset {
        previous_instance_id: String,
        current_instance_id: String,
        previous_last_seq: i64,
    },
    /// Authoritative snapshot fetched on reconnect (e.g. `GET /api/ring/runs/{id}`).
    Snapshot(Value),
    /// Waiting for backoff delay before attempting to reconnect.
    Reconnecting {
        attempt: u32,
        delay: Duration,
        reason: String,
    },
    /// Non-retryable error or reconnect attempt limit exhausted.
    Error { code: String, message: String },
    /// Stream finished cleanly (terminal event or cancelled).
    Closed,
}

#[derive(Debug)]
enum StreamKind {
    Dive,
    Code { session_id: String },
    Ring { run_id: String },
}

impl StreamKind {
    fn request_path(&self, last_seq: i64) -> String {
        match self {
            StreamKind::Dive => "/api/dive/events".to_owned(),
            StreamKind::Code { session_id } => format!(
                "/api/code/sessions/{}/events?after={}",
                encode_path_segment(session_id),
                last_seq.max(0)
            ),
            StreamKind::Ring { run_id } => {
                let base = format!("/api/ring/runs/{}/events", encode_path_segment(run_id));
                if last_seq > 0 {
                    format!("{base}?after={last_seq}")
                } else {
                    base
                }
            }
        }
    }
}

struct StreamAdapter<Dec, SeqFn, TermFn> {
    decode: Dec,
    seq_of: SeqFn,
    is_terminal: TermFn,
}

enum BatchOutcome {
    Continue,
    Terminal,
    ReceiverDropped,
}

fn process_frames<T, Dec, SeqFn, TermFn>(
    frames: Vec<SseFrame>,
    cursor: &mut StreamCursor,
    attempt: &mut u32,
    tx: &mpsc::UnboundedSender<SupervisedUpdate<T>>,
    adapter: &StreamAdapter<Dec, SeqFn, TermFn>,
) -> BatchOutcome
where
    Dec: Fn(&SseFrame) -> Option<T>,
    SeqFn: Fn(&T) -> Option<i64>,
    TermFn: Fn(&T) -> bool,
{
    for frame in frames {
        let Some(ev) = (adapter.decode)(&frame) else {
            continue;
        };
        let terminal = (adapter.is_terminal)(&ev);
        match cursor.accept_seq((adapter.seq_of)(&ev)) {
            CursorAction::DropDuplicate { .. } => continue,
            CursorAction::DeliverWithGap {
                expected_after,
                received_seq,
                missing_count,
            } => {
                *attempt = 0;
                if tx
                    .send(SupervisedUpdate::Gap {
                        expected_after,
                        received_seq: Some(received_seq),
                        missing_count: Some(missing_count),
                        reason: format!(
                            "missed {missing_count} event(s) between seq {expected_after} and {received_seq}"
                        ),
                    })
                    .is_err()
                {
                    return BatchOutcome::ReceiverDropped;
                }
            }
            CursorAction::Deliver => {
                *attempt = 0;
            }
        }
        if tx.send(SupervisedUpdate::Event(ev)).is_err() {
            return BatchOutcome::ReceiverDropped;
        }
        if terminal {
            return BatchOutcome::Terminal;
        }
    }
    BatchOutcome::Continue
}

/// Resolves only when the cancellation flag transitions to `true`.
/// Spurious `false` updates are ignored, and a dropped sender pends forever
/// instead of closing the stream, busy-spinning, or skipping backoff sleep.
async fn wait_for_cancel(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn wait_for_backoff_or_cancel(delay: Duration, cancel: &mut watch::Receiver<bool>) -> bool {
    if *cancel.borrow() {
        return true;
    }
    if delay.is_zero() {
        tokio::task::yield_now().await;
        return *cancel.borrow();
    }
    tokio::select! {
        biased;
        _ = wait_for_cancel(cancel) => true,
        _ = tokio::time::sleep(delay) => *cancel.borrow(),
    }
}

async fn maybe_refetch_ring<T>(
    client: &DaemonClient,
    run_id: &str,
    cursor: &mut StreamCursor,
    expected_after: i64,
    had_unsequenced: bool,
    instance_reset: bool,
    tx: &mpsc::UnboundedSender<SupervisedUpdate<T>>,
) -> Result<bool, ApiError> {
    if !had_unsequenced && !instance_reset {
        return Ok(true);
    }
    let snapshot = client.ring_get_run(run_id).await?;
    if had_unsequenced && !instance_reset
        && tx
            .send(SupervisedUpdate::Gap {
                expected_after,
                received_seq: None,
                missing_count: None,
                reason: "unsequenced Ring events (token/thinking) cannot be replayed; refetched run snapshot".to_owned(),
            })
            .is_err()
    {
        return Ok(false);
    }
    if tx.send(SupervisedUpdate::Snapshot(snapshot)).is_err() {
        return Ok(false);
    }
    cursor.saw_unsequenced_since_seq = false;
    Ok(true)
}

async fn supervise_client_sse<T, Dec, SeqFn, TermFn>(
    client: &DaemonClient,
    kind: StreamKind,
    initial_last_seq: i64,
    policy: ReconnectPolicy,
    mut cancel: watch::Receiver<bool>,
    tx: mpsc::UnboundedSender<SupervisedUpdate<T>>,
    adapter: StreamAdapter<Dec, SeqFn, TermFn>,
) -> StreamCursor
where
    Dec: Fn(&SseFrame) -> Option<T>,
    SeqFn: Fn(&T) -> Option<i64>,
    TermFn: Fn(&T) -> bool,
{
    let mut cursor = StreamCursor::new(initial_last_seq);
    let mut attempt: u32 = 0;
    let mut is_reconnect = false;
    let mut pending_unsequenced_refetch = false;
    let mut pending_instance_reset = false;
    let mut pending_expected_after = cursor.last_seq;

    loop {
        if *cancel.borrow() || tx.is_closed() {
            let _ = tx.send(SupervisedUpdate::Closed);
            return cursor;
        }

        // Check daemon instance_id before each connect/reconnect so daemon restarts
        // always reset the replay cursor instead of sending a stale Last-Event-ID.
        let prev_instance = cursor.instance_id.clone();
        let prev_last_seq = cursor.last_seq;
        if cursor.saw_unsequenced_since_seq && !pending_unsequenced_refetch {
            pending_unsequenced_refetch = true;
            pending_expected_after = prev_last_seq;
        }

        let health_res = tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel) => {
                let _ = tx.send(SupervisedUpdate::Closed);
                return cursor;
            }
            res = client.fetch_health() => res,
        };

        match health_res {
            Ok(health) => {
                if cursor.observe_instance_id(health.instance_id.as_deref()) {
                    pending_instance_reset = true;
                    pending_expected_after = prev_last_seq;
                    let new_instance = cursor.instance_id.clone().unwrap_or_default();
                    if tx
                        .send(SupervisedUpdate::InstanceReset {
                            previous_instance_id: prev_instance.unwrap_or_default(),
                            current_instance_id: new_instance,
                            previous_last_seq: prev_last_seq,
                        })
                        .is_err()
                    {
                        return cursor;
                    }
                }
            }
            Err(err) => {
                if !err.is_retryable() {
                    let _ = tx.send(SupervisedUpdate::Error {
                        code: err.code,
                        message: err.message,
                    });
                    return cursor;
                }
                if !schedule_reconnect(&policy, &mut attempt, err.message, &mut cancel, &tx).await {
                    return cursor;
                }
                is_reconnect = true;
                continue;
            }
        }

        // For Ring reconnects after unsequenced token/thinking frames (or restart),
        // refetch authoritative run state before reopening the SSE stream.
        if is_reconnect {
            if let StreamKind::Ring { ref run_id } = kind {
                let refetch_res = tokio::select! {
                    biased;
                    _ = wait_for_cancel(&mut cancel) => {
                        let _ = tx.send(SupervisedUpdate::Closed);
                        return cursor;
                    }
                    res = maybe_refetch_ring(
                        client,
                        run_id,
                        &mut cursor,
                        pending_expected_after,
                        pending_unsequenced_refetch,
                        pending_instance_reset,
                        &tx,
                    ) => res,
                };
                match refetch_res {
                    Ok(true) => {}
                    Ok(false) => return cursor,
                    Err(err) => {
                        if !err.is_retryable() {
                            let _ = tx.send(SupervisedUpdate::Error {
                                code: err.code,
                                message: err.message,
                            });
                            return cursor;
                        }
                        if !schedule_reconnect(&policy, &mut attempt, err.message, &mut cancel, &tx)
                            .await
                        {
                            return cursor;
                        }
                        continue;
                    }
                }
                pending_unsequenced_refetch = false;
                pending_instance_reset = false;
            }
        }

        let path = kind.request_path(cursor.last_seq);
        let last_header = (cursor.last_seq > 0).then_some(cursor.last_seq);
        let open_res = tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel) => {
                let _ = tx.send(SupervisedUpdate::Closed);
                return cursor;
            }
            res = client.open_sse(Method::GET, &path, Option::<&Value>::None, last_header) => res,
        };

        let resp = match open_res {
            Ok(r) => r,
            Err(err) => {
                if !err.is_retryable() {
                    let _ = tx.send(SupervisedUpdate::Error {
                        code: err.code,
                        message: err.message,
                    });
                    return cursor;
                }
                if !schedule_reconnect(&policy, &mut attempt, err.message, &mut cancel, &tx).await {
                    return cursor;
                }
                is_reconnect = true;
                continue;
            }
        };

        let mut decoder = SseFrameDecoder::default();
        let mut stream = resp.bytes_stream();
        let mut saw_terminal = false;
        let mut disconnect_reason = "SSE stream ended unexpectedly".to_owned();

        loop {
            let next_chunk = tokio::select! {
                biased;
                _ = wait_for_cancel(&mut cancel) => {
                    let _ = tx.send(SupervisedUpdate::Closed);
                    return cursor;
                }
                item = stream.next() => item,
            };

            let frames = match next_chunk {
                Some(Ok(bytes)) => decoder.push_frames(&bytes),
                Some(Err(err)) => {
                    disconnect_reason = format!("SSE stream read error: {err}");
                    break;
                }
                None => {
                    match process_frames(
                        decoder.finish_frames(),
                        &mut cursor,
                        &mut attempt,
                        &tx,
                        &adapter,
                    ) {
                        BatchOutcome::Continue => {}
                        BatchOutcome::Terminal => saw_terminal = true,
                        BatchOutcome::ReceiverDropped => return cursor,
                    }
                    break;
                }
            };

            match process_frames(
                frames,
                &mut cursor,
                &mut attempt,
                &tx,
                &adapter,
            ) {
                BatchOutcome::Continue => {}
                BatchOutcome::Terminal => {
                    saw_terminal = true;
                    break;
                }
                BatchOutcome::ReceiverDropped => return cursor,
            }
        }

        if saw_terminal {
            let _ = tx.send(SupervisedUpdate::Closed);
            return cursor;
        }

        is_reconnect = true;
        if !schedule_reconnect(&policy, &mut attempt, disconnect_reason, &mut cancel, &tx).await {
            return cursor;
        }
    }
}

async fn schedule_reconnect<T>(
    policy: &ReconnectPolicy,
    attempt: &mut u32,
    reason: String,
    cancel: &mut watch::Receiver<bool>,
    tx: &mpsc::UnboundedSender<SupervisedUpdate<T>>,
) -> bool {
    if let Some(max) = policy.max_attempts {
        if *attempt >= max {
            let _ = tx.send(SupervisedUpdate::Error {
                code: "reconnect_exhausted".to_owned(),
                message: format!("exceeded {max} reconnect attempt(s): {reason}"),
            });
            return false;
        }
    }
    let delay = policy.delay_for_attempt(*attempt);
    *attempt = attempt.saturating_add(1);
    if tx
        .send(SupervisedUpdate::Reconnecting {
            attempt: *attempt,
            delay,
            reason,
        })
        .is_err()
    {
        return false;
    }
    if wait_for_backoff_or_cancel(delay, cancel).await {
        let _ = tx.send(SupervisedUpdate::Closed);
        return false;
    }
    true
}

impl DaemonClient {
    /// Supervise `/api/dive/events` with exponential backoff, `seq` dedupe,
    /// `instance_id` restart cursor reset, and visible gap events.
    pub async fn stream_dive_events_supervised(
        &self,
        last_event_id: Option<i64>,
        policy: ReconnectPolicy,
        cancel: watch::Receiver<bool>,
        tx: mpsc::UnboundedSender<SupervisedUpdate<DiveStreamEvent>>,
    ) -> StreamCursor {
        supervise_client_sse(
            self,
            StreamKind::Dive,
            last_event_id.unwrap_or(0),
            policy,
            cancel,
            tx,
            StreamAdapter {
                decode: |frame: &SseFrame| match decode_dive_frame(frame)? {
                    DiveStreamUpdate::Event(ev) => Some(ev),
                    _ => None,
                },
                seq_of: |ev: &DiveStreamEvent| ev.seq,
                is_terminal: |_: &DiveStreamEvent| false,
            },
        )
        .await
    }

    /// Supervise `/api/code/sessions/{session_id}/events` with exponential backoff,
    /// `seq` dedupe, `instance_id` restart cursor reset, and visible gap events.
    pub async fn stream_code_events_supervised(
        &self,
        session_id: &str,
        after: i64,
        policy: ReconnectPolicy,
        cancel: watch::Receiver<bool>,
        tx: mpsc::UnboundedSender<SupervisedUpdate<CodeStreamEvent>>,
    ) -> StreamCursor {
        supervise_client_sse(
            self,
            StreamKind::Code {
                session_id: session_id.to_owned(),
            },
            after,
            policy,
            cancel,
            tx,
            StreamAdapter {
                decode: |frame: &SseFrame| match decode_code_frame(frame)? {
                    CodeStreamUpdate::Event(ev) => Some(ev),
                    _ => None,
                },
                seq_of: |ev: &CodeStreamEvent| ev.seq,
                is_terminal: |ev: &CodeStreamEvent| {
                    matches!(
                        ev.event.as_str(),
                        "code.turn.completed" | "code.error" | "done" | "error"
                    )
                },
            },
        )
        .await
    }

    /// Supervise `/api/ring/runs/{run_id}/events` with exponential backoff, `seq` dedupe,
    /// `instance_id` restart cursor reset, visible gap events, and `GET /api/ring/runs/{id}`
    /// snapshot refetch when reconnecting after unsequenced (`token`/`thinking`/`seq = 0`) frames.
    pub async fn ring_stream_events_supervised(
        &self,
        run_id: &str,
        after: Option<i64>,
        policy: ReconnectPolicy,
        cancel: watch::Receiver<bool>,
        tx: mpsc::UnboundedSender<SupervisedUpdate<RingStreamFrameEvent>>,
    ) -> StreamCursor {
        supervise_client_sse(
            self,
            StreamKind::Ring {
                run_id: run_id.to_owned(),
            },
            after.unwrap_or(0),
            policy,
            cancel,
            tx,
            StreamAdapter {
                decode: |frame: &SseFrame| match decode_ring_frame(frame)? {
                    RingFrameUpdate::Event(ev) => Some(ev),
                    _ => None,
                },
                seq_of: |ev: &RingStreamFrameEvent| ev.seq,
                is_terminal: |ev: &RingStreamFrameEvent| {
                    matches!(ev.event.as_str(), "done" | "error")
                },
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_policy_grows_exponentially_caps_and_never_overflows() {
        let policy = ReconnectPolicy {
            initial_delay: Duration::from_millis(100),
            max_delay: Duration::from_millis(500),
            multiplier: 2,
            max_attempts: None,
        };
        assert_eq!(policy.delay_for_attempt(0), Duration::from_millis(100));
        assert_eq!(policy.delay_for_attempt(1), Duration::from_millis(200));
        assert_eq!(policy.delay_for_attempt(2), Duration::from_millis(400));
        assert_eq!(policy.delay_for_attempt(3), Duration::from_millis(500));
        assert_eq!(policy.delay_for_attempt(u32::MAX), Duration::from_millis(500));

        let zero_policy = ReconnectPolicy {
            initial_delay: Duration::ZERO,
            max_delay: Duration::from_secs(1),
            multiplier: 2,
            max_attempts: Some(3),
        };
        assert_eq!(zero_policy.delay_for_attempt(u32::MAX), Duration::ZERO);

        let mult_zero = ReconnectPolicy {
            initial_delay: Duration::from_micros(500),
            max_delay: Duration::from_secs(1),
            multiplier: 0,
            max_attempts: None,
        };
        assert_eq!(mult_zero.delay_for_attempt(5), Duration::from_micros(500));
    }

    #[test]
    fn stream_cursor_dedupes_detects_gaps_tracks_unsequenced_and_resets_instance() {
        let mut cursor = StreamCursor::new(0);
        assert!(!cursor.observe_instance_id(Some("inst-a")));
        assert!(!cursor.observe_instance_id(Some("inst-a")));
        assert!(!cursor.observe_instance_id(None));
        assert!(!cursor.observe_instance_id(Some("   ")));

        assert_eq!(cursor.accept_seq(Some(1)), CursorAction::Deliver);
        assert_eq!(cursor.last_seq, 1);
        assert_eq!(
            cursor.accept_seq(Some(1)),
            CursorAction::DropDuplicate { seq: 1 }
        );
        assert_eq!(cursor.accept_seq(Some(2)), CursorAction::Deliver);
        assert_eq!(
            cursor.accept_seq(Some(5)),
            CursorAction::DeliverWithGap {
                expected_after: 2,
                received_seq: 5,
                missing_count: 2,
            }
        );
        assert_eq!(cursor.last_seq, 5);
        assert_eq!(
            cursor.accept_seq(Some(4)),
            CursorAction::DropDuplicate { seq: 4 }
        );

        assert!(!cursor.saw_unsequenced_since_seq);
        assert_eq!(cursor.accept_seq(None), CursorAction::Deliver);
        assert!(cursor.saw_unsequenced_since_seq);
        cursor.saw_unsequenced_since_seq = false;
        assert_eq!(cursor.accept_seq(Some(0)), CursorAction::Deliver);
        assert!(cursor.saw_unsequenced_since_seq);
        assert_eq!(cursor.last_seq, 5);

        // Daemon restart resets cursor and unsequenced flag.
        assert!(cursor.observe_instance_id(Some("inst-b")));
        assert_eq!(cursor.last_seq, 0);
        assert!(!cursor.saw_unsequenced_since_seq);
        assert_eq!(cursor.instance_id.as_deref(), Some("inst-b"));
        assert_eq!(cursor.accept_seq(Some(1)), CursorAction::Deliver);
    }

    #[test]
    fn stream_cursor_negative_initial_and_seq_do_not_corrupt_state() {
        let mut cursor = StreamCursor::new(-5);
        assert_eq!(cursor.last_seq, 0);
        assert_eq!(cursor.accept_seq(Some(-3)), CursorAction::Deliver);
        assert_eq!(cursor.last_seq, 0);
    }
}

