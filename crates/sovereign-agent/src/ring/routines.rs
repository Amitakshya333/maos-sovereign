use crate::ring::executor::RingRuntime;
use crate::ring::types::{
    generate_prefixed_id, now_utc_rfc3339, AutoApprove, RoutineMissedPolicy, RoutineOverlapPolicy,
    RoutineRow, RoutineRunLocation, RoutineRunRow, RunMode, RunRow, RunStatus,
    MAX_ROUTINE_CATCH_UP,
};
use crate::ring::{RingError, RingResult};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveTime, TimeZone, Utc, Weekday};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sovereign_llm::CompletionOptions;
use sovereign_types::{ChatMessage, ChatRole, ModelRole};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Maximum lag (seconds) before a single missed slot counts as missed for `missed_policy = 'skip'`.
const MISSED_GRACE_SECS: i64 = 300;
const AUTO_DISABLE_FAILURE_THRESHOLD: i64 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutineSchedule {
    Every(ChronoDuration),
    Daily(NaiveTime),
    Weekdays(NaiveTime),
    Weekly(Weekday, NaiveTime),
    Once(DateTime<Utc>),
}

pub fn parse_rfc3339_utc(raw: &str) -> RingResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| RingError::invalid_input(format!("invalid rfc3339 timestamp '{raw}': {e}")))
}

pub fn parse_hh_mm(raw: &str) -> RingResult<NaiveTime> {
    let parts: Vec<&str> = raw.trim().split(':').collect();
    if parts.len() != 2 {
        return Err(RingError::invalid_input(format!(
            "invalid HH:MM time '{raw}'"
        )));
    }
    let h: u32 = parts[0]
        .parse()
        .map_err(|_| RingError::invalid_input(format!("invalid hour in '{raw}'")))?;
    let m: u32 = parts[1]
        .parse()
        .map_err(|_| RingError::invalid_input(format!("invalid minute in '{raw}'")))?;
    NaiveTime::from_hms_opt(h, m, 0)
        .ok_or_else(|| RingError::invalid_input(format!("out of range HH:MM '{raw}'")))
}

/// Parse deterministic schedule expressions (PLAN P4 / CONTRACTS §2.1):
/// `"every Ns|Nm|Nh"`, `"daily HH:MM"`, `"weekdays HH:MM"`,
/// `"<weekday>[s] HH:MM"` (e.g. `"mondays 09:00"`), or `"at <RFC3339>"` / `<RFC3339>`.
pub fn parse_routine_schedule(raw: &str) -> RingResult<RoutineSchedule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RingError::invalid_input("schedule must not be empty"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("every ") {
        let spec = rest.trim();
        let (num_part, unit) = if let Some(n) = spec.strip_suffix('s') {
            (n, 1i64)
        } else if let Some(n) = spec.strip_suffix('m') {
            (n, 60i64)
        } else if let Some(n) = spec.strip_suffix('h') {
            (n, 3600i64)
        } else {
            return Err(RingError::invalid_input(format!(
                "invalid interval schedule '{trimmed}' (expected every Ns|Nm|Nh)"
            )));
        };
        let qty: i64 = num_part.trim().parse().map_err(|_| {
            RingError::invalid_input(format!("invalid interval count in '{trimmed}'"))
        })?;
        if qty <= 0 {
            return Err(RingError::invalid_input("interval count must be positive"));
        }
        return Ok(RoutineSchedule::Every(ChronoDuration::seconds(qty * unit)));
    }
    if let Some(rest) = lower.strip_prefix("daily ") {
        return Ok(RoutineSchedule::Daily(parse_hh_mm(rest)?));
    }
    if let Some(rest) = lower.strip_prefix("weekdays ") {
        return Ok(RoutineSchedule::Weekdays(parse_hh_mm(rest)?));
    }
    if let Some((head, rest)) = lower.split_once(char::is_whitespace) {
        if let Some(wd) = parse_weekday_name(head) {
            return Ok(RoutineSchedule::Weekly(wd, parse_hh_mm(rest)?));
        }
    }
    let ts_str = trimmed
        .strip_prefix("at ")
        .or_else(|| trimmed.strip_prefix("AT "))
        .unwrap_or(trimmed);
    if let Ok(dt) = parse_rfc3339_utc(ts_str) {
        return Ok(RoutineSchedule::Once(dt));
    }
    Err(RingError::invalid_input(format!(
        "unsupported routine schedule '{trimmed}'"
    )))
}

fn parse_weekday_name(token: &str) -> Option<Weekday> {
    match token {
        "monday" | "mondays" => Some(Weekday::Mon),
        "tuesday" | "tuesdays" => Some(Weekday::Tue),
        "wednesday" | "wednesdays" => Some(Weekday::Wed),
        "thursday" | "thursdays" => Some(Weekday::Thu),
        "friday" | "fridays" => Some(Weekday::Fri),
        "saturday" | "saturdays" => Some(Weekday::Sat),
        "sunday" | "sundays" => Some(Weekday::Sun),
        _ => None,
    }
}

fn is_weekday(wd: Weekday) -> bool {
    !matches!(wd, Weekday::Sat | Weekday::Sun)
}

fn next_matching_day_after(
    after: DateTime<Utc>,
    t: NaiveTime,
    pred: impl Fn(Weekday) -> bool,
) -> Option<DateTime<Utc>> {
    for offset in 0..8i64 {
        let date = after.date_naive() + ChronoDuration::days(offset);
        if !pred(date.weekday()) {
            continue;
        }
        let candidate = Utc.from_utc_datetime(&date.and_time(t));
        if candidate > after {
            return Some(candidate);
        }
    }
    None
}

pub fn next_occurrence_after(
    sched: &RoutineSchedule,
    after: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    match sched {
        RoutineSchedule::Once(dt) => {
            if *dt > after {
                Some(*dt)
            } else {
                None
            }
        }
        RoutineSchedule::Every(dur) => Some(after + *dur),
        RoutineSchedule::Daily(t) => {
            let today_dt = Utc.from_utc_datetime(&after.date_naive().and_time(*t));
            if today_dt > after {
                Some(today_dt)
            } else {
                Some(today_dt + ChronoDuration::days(1))
            }
        }
        RoutineSchedule::Weekdays(t) => next_matching_day_after(after, *t, is_weekday),
        RoutineSchedule::Weekly(wd, t) => next_matching_day_after(after, *t, |d| d == *wd),
    }
}

pub fn next_occurrence_after_str(
    schedule: &str,
    after_rfc3339: &str,
) -> RingResult<Option<String>> {
    let sched = parse_routine_schedule(schedule)?;
    let after = parse_rfc3339_utc(after_rfc3339)?;
    Ok(next_occurrence_after(&sched, after)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)))
}

/// Collect all due slots starting at `scheduled_next` up to `now` (capped at `max_cap`),
/// and return the next strictly future occurrence after `now`.
pub fn collect_due_occurrences(
    sched: &RoutineSchedule,
    scheduled_next: DateTime<Utc>,
    now: DateTime<Utc>,
    max_cap: usize,
) -> (Vec<DateTime<Utc>>, Option<DateTime<Utc>>) {
    if scheduled_next > now {
        return (Vec::new(), Some(scheduled_next));
    }
    match sched {
        RoutineSchedule::Once(_) => (vec![scheduled_next], None),
        RoutineSchedule::Every(dur) => {
            let mut due = Vec::new();
            let mut cursor = scheduled_next;
            while cursor <= now && due.len() < max_cap {
                due.push(cursor);
                cursor += *dur;
            }
            while cursor <= now {
                cursor += *dur;
            }
            (due, Some(cursor))
        }
        RoutineSchedule::Daily(_)
        | RoutineSchedule::Weekdays(_)
        | RoutineSchedule::Weekly(_, _) => {
            let mut due = Vec::new();
            let mut cursor = Some(scheduled_next);
            while let Some(c) = cursor {
                if c > now {
                    return (due, Some(c));
                }
                if due.len() < max_cap {
                    due.push(c);
                }
                cursor = next_occurrence_after(sched, c);
            }
            (due, None)
        }
    }
}

pub fn in_quiet_hours(spec: &str, now: DateTime<Utc>) -> RingResult<bool> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let Some((start_raw, end_raw)) = trimmed.split_once('-') else {
        return Err(RingError::invalid_input(format!(
            "invalid quiet_hours '{trimmed}' (expected HH:MM-HH:MM)"
        )));
    };
    let start = parse_hh_mm(start_raw)?;
    let end = parse_hh_mm(end_raw)?;
    let cur = now.time();
    if start == end {
        return Ok(false);
    }
    if start < end {
        Ok(cur >= start && cur < end)
    } else {
        // Midnight wraparound (e.g. 22:00-07:00)
        Ok(cur >= start || cur < end)
    }
}

pub fn is_all_normal_summary(summary: &str) -> bool {
    let normalized = summary
        .trim()
        .trim_end_matches('.')
        .trim_end_matches('!')
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "" | "all normal" | "nothing to report" | "no changes" | "unchanged" | "ok"
    )
}

pub fn normalize_check_back_when(raw: &str, now_rfc3339: &str) -> RingResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RingError::invalid_input(
            "check_back `when` must not be empty",
        ));
    }
    if let Ok(dt) = parse_rfc3339_utc(trimmed) {
        return Ok(dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    }
    let sched = parse_routine_schedule(trimmed)?;
    let now = parse_rfc3339_utc(now_rfc3339)?;
    let next = next_occurrence_after(&sched, now).ok_or_else(|| {
        RingError::invalid_input(format!(
            "check_back schedule '{trimmed}' is not in the future"
        ))
    })?;
    Ok(next.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

impl RingRuntime {
    /// Deterministic routine scheduler tick for fake clocks and daemon loop (`CONTRACTS` A7 / P4).
    pub async fn tick_routines(self: &Arc<Self>, now_rfc3339: &str) -> RingResult<usize> {
        let now_dt = parse_rfc3339_utc(now_rfc3339)?;
        let due_list = self.store.list_due_or_queued_routines(now_rfc3339)?;
        let mut executed = 0usize;

        for routine in due_list {
            if let Some(ref until_str) = routine.until_at {
                if parse_rfc3339_utc(until_str).is_ok_and(|u| now_dt > u) {
                    let _ = self.store.patch_routine(
                        &routine.user_id,
                        &routine.id,
                        &crate::ring::types::PatchRoutineInput {
                            enabled: Some(false),
                            next_run_at: Some(None),
                            ..Default::default()
                        },
                    );
                    continue;
                }
            }

            if routine.queued_trigger && routine.running_since.is_none() {
                self.store.set_routine_queued_trigger(&routine.id, false)?;
                let _ = self.execute_routine_trigger(&routine, now_rfc3339).await?;
                executed += 1;
                continue;
            }

            let Some(ref next_str) = routine.next_run_at else {
                continue;
            };
            let scheduled_next = parse_rfc3339_utc(next_str)?;
            let sched = parse_routine_schedule(&routine.schedule)?;
            let (slots, following_next) =
                collect_due_occurrences(&sched, scheduled_next, now_dt, MAX_ROUTINE_CATCH_UP);
            if slots.is_empty() {
                continue;
            }
            let next_str_opt =
                following_next.map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
            self.store.set_routine_next_run_and_queue(
                &routine.id,
                next_str_opt.as_deref(),
                false,
            )?;

            let is_one_shot = routine.trigger_kind == "check_back";
            let is_missed = !is_one_shot
                && (slots.len() > 1 || (now_dt - slots[0]).num_seconds() > MISSED_GRACE_SECS);

            let run_timestamps: Vec<String> = if is_missed {
                match routine.missed_policy {
                    RoutineMissedPolicy::Skip => Vec::new(),
                    RoutineMissedPolicy::RunOnce => vec![now_rfc3339.to_owned()],
                    RoutineMissedPolicy::CatchUp => slots
                        .into_iter()
                        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                        .collect(),
                }
            } else {
                vec![now_rfc3339.to_owned()]
            };

            for ts in run_timestamps {
                let latest = self
                    .store
                    .get_routine(&routine.id)?
                    .unwrap_or_else(|| routine.clone());
                if !latest.enabled {
                    break;
                }
                let _ = self.execute_routine_trigger(&latest, &ts).await?;
                executed += 1;
            }
        }
        Ok(executed)
    }

    /// Manually or API-triggered immediate execution of one user routine.
    pub async fn trigger_routine_now(
        self: &Arc<Self>,
        user_id: &str,
        routine_id: &str,
        now_rfc3339: &str,
    ) -> RingResult<RoutineRunRow> {
        let routine = self
            .store
            .get_routine_for_user(user_id, routine_id)?
            .ok_or_else(|| {
                RingError::not_found("not_found", format!("routine '{routine_id}' not found"))
            })?;
        self.execute_routine_trigger(&routine, now_rfc3339).await
    }

    async fn execute_routine_trigger(
        self: &Arc<Self>,
        routine: &RoutineRow,
        now_rfc3339: &str,
    ) -> RingResult<RoutineRunRow> {
        let now_dt = parse_rfc3339_utc(now_rfc3339)?;

        // Overlap check (`running_since` active).
        if routine.running_since.is_some() {
            match routine.overlap_policy {
                RoutineOverlapPolicy::Skip => {
                    let row = self.store.insert_routine_run(
                        &routine.id,
                        None,
                        now_rfc3339,
                        "overlapping_skip",
                        "",
                        "skipped",
                    )?;
                    self.store.update_routine_run(
                        &row.id,
                        None,
                        Some(now_rfc3339),
                        None,
                        None,
                        None,
                        None,
                        Some("Skipped due to active routine run."),
                        None,
                    )?;
                    return self
                        .store
                        .get_routine_run(&row.id)?
                        .ok_or_else(|| RingError::internal("routine run missing"));
                }
                RoutineOverlapPolicy::Wait => {
                    self.store.set_routine_queued_trigger(&routine.id, true)?;
                    let row = self.store.insert_routine_run(
                        &routine.id,
                        None,
                        now_rfc3339,
                        "queued",
                        "",
                        "queued",
                    )?;
                    return Ok(row);
                }
                RoutineOverlapPolicy::Replace => {
                    let active = self.store.list_active_routine_runs(&routine.id)?;
                    for old in active {
                        if let Some(ref rid) = old.run_id {
                            let _ = self.cancel(rid, &routine.user_id);
                        }
                        self.store.update_routine_run(
                            &old.id,
                            None,
                            Some(now_rfc3339),
                            None,
                            None,
                            Some("cancelled"),
                            None,
                            Some("Replaced by newer routine trigger."),
                            None,
                        )?;
                    }
                    self.store.clear_routine_running(&routine.id, None, None)?;
                }
            }
        }

        // Gate 1a: quiet hours
        if !routine.quiet_hours.trim().is_empty() && in_quiet_hours(&routine.quiet_hours, now_dt)? {
            let row = self.store.insert_routine_run(
                &routine.id,
                None,
                now_rfc3339,
                "quiet_hours_skip",
                "",
                "skipped",
            )?;
            self.store.update_routine_run(
                &row.id,
                None,
                Some(now_rfc3339),
                None,
                None,
                None,
                None,
                Some("Skipped during quiet hours."),
                None,
            )?;
            return self
                .store
                .get_routine_run(&row.id)?
                .ok_or_else(|| RingError::internal("routine run missing"));
        }

        // Gate 1b: deterministic watch pre-check
        let mut watched_hash: Option<String> = None;
        if routine.trigger_kind == "watch" {
            if let Some(new_hash) = self.compute_watch_target_hash(routine).await? {
                if routine.last_hash.as_deref() == Some(new_hash.as_str()) {
                    let row = self.store.insert_routine_run(
                        &routine.id,
                        None,
                        now_rfc3339,
                        "precheck_skip",
                        "dropped_unchanged",
                        "completed",
                    )?;
                    self.store.update_routine_run(
                        &row.id,
                        None,
                        Some(now_rfc3339),
                        None,
                        None,
                        None,
                        Some(&new_hash),
                        Some("Watched target unchanged."),
                        None,
                    )?;
                    self.store
                        .update_routine_watch_hash(&routine.id, &new_hash, now_rfc3339)?;
                    return self
                        .store
                        .get_routine_run(&row.id)?
                        .ok_or_else(|| RingError::internal("routine run missing"));
                }
                watched_hash = Some(new_hash);
            }
        }

        // Gate 2: Run execution (with JobPriority::Background LLM + AutoApprove::None).
        self.store.mark_routine_running(&routine.id, now_rfc3339)?;
        let rrn =
            self.store
                .insert_routine_run(&routine.id, None, now_rfc3339, "ran", "", "running")?;

        let exec_res = if let Some(ref hash) = watched_hash {
            // Watched local file changed: summarize/post directly without failing if LLM queue is empty.
            let changed_msg = format!("Change detected for '{}'.", routine.title_sentence);
            self.store
                .update_routine_watch_hash(&routine.id, hash, now_rfc3339)?;
            Ok((generate_prefixed_id("rr_", 12), changed_msg))
        } else {
            self.execute_routine_run_inner(routine, &rrn.id, now_rfc3339)
                .await
        };

        let finish_ts = now_utc_rfc3339();
        match exec_res {
            Ok((run_id, summary)) => {
                let effective_hash = watched_hash.unwrap_or_else(|| {
                    let mut h = Sha256::new();
                    h.update(summary.as_bytes());
                    hex::encode(h.finalize())
                });
                let notify_outcome = if routine.trigger_kind == "watch" {
                    let prev = routine.last_hash.as_deref();
                    self.store.update_routine_watch_hash(
                        &routine.id,
                        &effective_hash,
                        &finish_ts,
                    )?;
                    if prev == Some(effective_hash.as_str()) {
                        "dropped_unchanged"
                    } else {
                        "notified"
                    }
                } else if routine.mode == "tell" && is_all_normal_summary(&summary) {
                    "dropped_normal"
                } else {
                    "notified"
                };

                if notify_outcome == "notified" {
                    let _ = self.store.insert_inbox_item(
                        None,
                        &routine.user_id,
                        "fyi",
                        "routine",
                        if routine.run_location == RoutineRunLocation::Thread {
                            routine.thread_id.as_deref()
                        } else {
                            None
                        },
                        Some(&run_id),
                        Some(&routine.id),
                        None,
                        &routine.title_sentence,
                        &summary,
                        &json!({
                            "routine_id": &routine.id,
                            "routine_run_id": &rrn.id,
                            "run_id": &run_id,
                        })
                        .to_string(),
                    );
                }

                let disable_after = routine.trigger_kind == "check_back";
                self.store
                    .record_routine_success(&routine.id, &finish_ts, disable_after)?;
                self.store.update_routine_run(
                    &rrn.id,
                    Some(&run_id),
                    Some(&finish_ts),
                    Some("ran"),
                    Some(notify_outcome),
                    Some("completed"),
                    Some(&effective_hash),
                    Some(&summary),
                    None,
                )?;
            }
            Err(err) => {
                let (fail_count, disabled) = self.store.record_routine_failure(
                    &routine.id,
                    &finish_ts,
                    AUTO_DISABLE_FAILURE_THRESHOLD,
                )?;
                if disabled {
                    let _ = self.store.insert_inbox_item(
                        None,
                        &routine.user_id,
                        "fyi",
                        "routine",
                        None,
                        None,
                        Some(&routine.id),
                        None,
                        &format!("Routine paused: {}", routine.title_sentence),
                        &format!(
                            "Disabled after {fail_count} consecutive failures: {}",
                            err.message
                        ),
                        &json!({
                            "routine_id": &routine.id,
                            "fail_count": fail_count,
                        })
                        .to_string(),
                    );
                }
                self.store.update_routine_run(
                    &rrn.id,
                    None,
                    Some(&finish_ts),
                    Some("ran"),
                    Some("error"),
                    Some("failed"),
                    None,
                    Some(""),
                    Some(&err.message),
                )?;
            }
        }

        // If another trigger was queued while this run was executing, drain once.
        if let Some(latest) = self.store.get_routine(&routine.id)? {
            if latest.queued_trigger && latest.enabled && latest.running_since.is_none() {
                self.store.set_routine_queued_trigger(&latest.id, false)?;
                let _ = Box::pin(self.execute_routine_trigger(&latest, &finish_ts)).await?;
            }
        }

        self.store
            .get_routine_run(&rrn.id)?
            .ok_or_else(|| RingError::internal("routine run missing after update"))
    }

    async fn compute_watch_target_hash(&self, routine: &RoutineRow) -> RingResult<Option<String>> {
        let val: Value = serde_json::from_str(&routine.watch_query_json).unwrap_or(Value::Null);
        let Some(path_str) = val.get("path").and_then(|v| v.as_str()) else {
            return Ok(None);
        };
        let vp = self.roots.parse(path_str)?;
        let bytes = self.host.read(&vp, 4 * 1024 * 1024).await?;
        let digest = hex::encode(Sha256::digest(&bytes));
        Ok(Some(digest))
    }

    async fn execute_routine_run_inner(
        self: &Arc<Self>,
        routine: &RoutineRow,
        routine_run_id: &str,
        now_rfc3339: &str,
    ) -> RingResult<(String, String)> {
        if routine.recipe_id == "answer_only" {
            let run_id = format!("rr_{}", &generate_prefixed_id("rtn_", 10)[4..]);
            let eff_thread = if routine.run_location == RoutineRunLocation::Thread {
                routine.thread_id.clone()
            } else {
                None
            };
            let row = RunRow {
                run_id: run_id.clone(),
                user_id: routine.user_id.clone(),
                client: "routine".to_owned(),
                prompt: routine.title_sentence.clone(),
                mode: RunMode::Run,
                auto_approve: AutoApprove::None,
                status: RunStatus::Running,
                route_kind: Some("routine".to_owned()),
                recipe_id: Some("answer_only".to_owned()),
                parent_run_id: None,
                depth: 0,
                plan_json: None,
                state_json: None,
                summary: None,
                thread_id: eff_thread,
                turn_index: 0,
                thinking_summary: None,
                created_at: now_rfc3339.to_owned(),
                updated_at: now_rfc3339.to_owned(),
                finished_at: None,
            };
            self.store.insert_run(&row)?;
            self.store.update_routine_run(
                routine_run_id,
                Some(&run_id),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )?;
            let bg = self.background_llm();
            let (tx, _rx) = mpsc::unbounded_channel();
            let prompt_msg = format!(
                "Routine: {}\nContext: {}",
                routine.title_sentence, routine.slots_json
            );
            let resp = bg
                .stream_completion(
                    ModelRole::Reasoning,
                    vec![ChatMessage::new(ChatRole::User, prompt_msg)],
                    CompletionOptions {
                        caller: Some("ring:routine".to_owned()),
                        ..CompletionOptions::default()
                    },
                    tx,
                )
                .await
                .map_err(|e| RingError::internal(format!("routine llm failed: {e}")))?;
            let summary = extract_summary_text(&resp.content);
            self.store
                .update_run_status(&run_id, RunStatus::Completed, Some(&summary), None)?;
            return Ok((run_id, summary));
        }

        self.run_routine_recipe_and_await(routine, routine_run_id, now_rfc3339)
            .await
    }
}

fn extract_summary_text(raw: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(raw.trim()) {
        for k in ["answer", "summary", "message", "text"] {
            if let Some(s) = v.get(k).and_then(|x| x.as_str()) {
                return s.trim().to_owned();
            }
        }
    }
    raw.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_routine_schedule_supports_weekly_weekdays_and_rejects_invalid() {
        assert_eq!(
            parse_routine_schedule("mondays 09:00").unwrap(),
            RoutineSchedule::Weekly(Weekday::Mon, NaiveTime::from_hms_opt(9, 0, 0).unwrap())
        );
        assert_eq!(
            parse_routine_schedule("monday 09:00").unwrap(),
            RoutineSchedule::Weekly(Weekday::Mon, NaiveTime::from_hms_opt(9, 0, 0).unwrap())
        );
        assert_eq!(
            parse_routine_schedule("Fridays 17:30").unwrap(),
            RoutineSchedule::Weekly(Weekday::Fri, NaiveTime::from_hms_opt(17, 30, 0).unwrap())
        );
        for (expr, expected_wd, h, m) in [
            ("tuesdays 09:00", Weekday::Tue, 9, 0),
            ("wednesday 12:15", Weekday::Wed, 12, 15),
            ("thursdays 08:45", Weekday::Thu, 8, 45),
            ("saturdays 10:00", Weekday::Sat, 10, 0),
            ("sunday 18:05", Weekday::Sun, 18, 5),
        ] {
            assert_eq!(
                parse_routine_schedule(expr).unwrap(),
                RoutineSchedule::Weekly(expected_wd, NaiveTime::from_hms_opt(h, m, 0).unwrap()),
                "failed to parse {expr}"
            );
        }

        assert!(parse_routine_schedule("funday 09:00").is_err());
        assert!(parse_routine_schedule("mondayss 09:00").is_err());
        assert!(parse_routine_schedule("mondays").is_err());
        assert!(parse_routine_schedule("mondays 25:00").is_err());
    }

    #[test]
    fn weekly_schedule_computes_next_occurrence_and_due_slots() {
        // 2026-12-07 is Monday.
        let before_mon = "2026-12-07T08:00:00Z";
        assert_eq!(
            next_occurrence_after_str("mondays 09:00", before_mon)
                .unwrap()
                .unwrap(),
            "2026-12-07T09:00:00Z"
        );

        let exact_mon = "2026-12-07T09:00:00Z";
        assert_eq!(
            next_occurrence_after_str("mondays 09:00", exact_mon)
                .unwrap()
                .unwrap(),
            "2026-12-14T09:00:00Z"
        );

        // 2026-12-13 is Sunday -> next fridays 17:30 is 2026-12-18T17:30:00Z.
        assert_eq!(
            next_occurrence_after_str("fridays 17:30", "2026-12-13T10:00:00Z")
                .unwrap()
                .unwrap(),
            "2026-12-18T17:30:00Z"
        );

        let sched = parse_routine_schedule("mondays 09:00").unwrap();
        let first = parse_rfc3339_utc("2026-12-07T09:00:00Z").unwrap();
        let now = parse_rfc3339_utc("2026-12-14T10:00:00Z").unwrap();
        let (due, next) = collect_due_occurrences(&sched, first, now, 10);
        assert_eq!(
            due,
            vec![
                parse_rfc3339_utc("2026-12-07T09:00:00Z").unwrap(),
                parse_rfc3339_utc("2026-12-14T09:00:00Z").unwrap(),
            ]
        );
        assert_eq!(next, Some(parse_rfc3339_utc("2026-12-21T09:00:00Z").unwrap()));
    }
}
