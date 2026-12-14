//! Nightly per-scope digest (PLAN P1.6/P2.3): anomaly daily notes with
//! wikilinks, entity/metric/index notes rebuilt strictly per access scope,
//! time-bounded `kb_facts` with supersede, the `check_numerals` grounding
//! gate for optional narratives, and the deterministic daily brief.
//!
//! Taint rule: every note carries the maximum clearance (and the union of
//! labels) over the rows it was built from, merged with its own previous
//! label, and it only links notes at or below its own label. A restricted
//! input therefore taints its note upward instead of leaking downward.

use crate::access::DocAccess;
use crate::baselines::{detect_anomalies, Anomaly, AnomalyKind, BaselineQuery};
use crate::caller::Caller;
use crate::db::{FactQuery, NewFact, NewNote, SeriesQuery, VaultDb};
use crate::AuditSink;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sovereign_types::{Result, SovereignError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Upper bound for one digest day-read (fixtures total a few thousand rows).
const DIGEST_READ_LIMIT: usize = 500_000;

/// Optional narrator for the daily note (deterministic builds pass `None`).
/// A narrative that fails [`check_numerals`] is dropped with a warning; the
/// deterministic tables always survive.
pub trait DigestNarrator {
    /// Draft prose for one scope/day over `anomaly_count` anomalies across
    /// `entity_count` entities (`None` = no narrative for this run).
    fn narrate(
        &self,
        scope: &str,
        date: &str,
        anomaly_count: usize,
        entity_count: usize,
    ) -> std::result::Result<Option<String>, SovereignError>;
}

/// One digest invocation outcome (possibly several scopes).
#[derive(Debug, Clone, Serialize)]
pub struct DigestReport {
    /// Scopes digested, sorted.
    pub scopes: Vec<String>,
    /// Digest date (`YYYY-MM-DD`).
    pub date: String,
    /// Scopes completed (== `scopes.len()`).
    pub digests_written: usize,
    /// Note paths written, sorted.
    pub notes: Vec<String>,
    /// Fact upserts attempted (changed + idempotent no-ops).
    pub facts_written: usize,
    /// Non-fatal notes (dropped narratives, skipped scopes).
    pub warnings: Vec<String>,
}

/// One brief bullet with an optional note reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefBullet {
    pub text: String,
    #[serde(rename = "ref")]
    pub ref_: Option<String>,
}

/// One per-scope brief section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefSection {
    pub title: String,
    pub bullets: Vec<BriefBullet>,
}

/// Deterministic daily brief (never touches an LLM: `llm_used` is false).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    pub date: String,
    pub llm_used: bool,
    pub sections: Vec<BriefSection>,
}

/// Shortest stable rendering: integers without decimals, else shortest
/// round-trip (`148.5`, `29`, `-4.2`, `61200`).
pub fn fmt_num(value: f64) -> String {
    if !value.is_finite() {
        return format!("{value}");
    }
    let rounded = (value * 10_000.0).round() / 10_000.0;
    if rounded.fract() == 0.0 && rounded.abs() < 1e15 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded}")
    }
}

/// Plain-English anomaly kind for notes and briefs.
fn kind_word(kind: AnomalyKind) -> &'static str {
    match kind {
        AnomalyKind::Spike => "spike",
        AnomalyKind::Flatline => "flatline",
        AnomalyKind::Gap => "gap",
        AnomalyKind::NewExtreme => "new extreme",
    }
}

/// Validate a `YYYY-MM-DD` digest date (strict calendar date).
fn validate_date(date: &str) -> Result<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d")
        .map_err(|_| SovereignError::InvalidInput(format!("date must be YYYY-MM-DD, got '{date}'")))
}

/// Validate a digest scope: non-empty and safe as a directory name.
pub fn validate_digest_scope(scope: &str) -> Result<String> {
    let scope = scope.trim();
    if scope.is_empty() {
        return Err(SovereignError::InvalidInput(
            "digest scope must not be empty".into(),
        ));
    }
    let safe = !scope.is_empty()
        && scope.len() <= 64
        && scope
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !safe {
        return Err(SovereignError::InvalidInput(format!(
            "invalid digest scope '{scope}': want 1-64 ASCII letters, digits, '-' or '_'"
        )));
    }
    Ok(scope.to_owned())
}

/// Local calendar day as `YYYY-MM-DD` (scheduler digest key).
pub fn local_today_ymd() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// True once local time reaches `HH:MM` today (fail closed on bad input).
pub fn past_local_hhmm(hhmm: &str) -> bool {
    let now = chrono::Local::now();
    let parts: Vec<&str> = hhmm.trim().split(':').collect();
    if parts.len() != 2 {
        return false;
    }
    let (Ok(hour), Ok(min)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) else {
        return false;
    };
    if hour > 23 || min > 59 {
        return false;
    }
    use chrono::Timelike;
    (now.hour(), now.minute()) >= (hour, min)
}

/// Grounding gate: every standalone number in `text` must match an `allowed`
/// value (relative epsilon). Identifiers (`M-102`, `v2`, `24h`), dates
/// (`2026-11-15`), and clock times are not numbers and are ignored; `$`,
/// thousands commas, and `%` normalize away. Returns the offending spans.
pub fn check_numerals(text: &str, allowed: &[f64]) -> Vec<String> {
    const EPS: f64 = 1e-9;
    let chars: Vec<char> = text.chars().collect();
    let mut violations = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        let ch = chars[idx];
        let starts = ch == '$'
            || ch.is_ascii_digit()
            || (ch == '-'
                && idx + 1 < chars.len()
                && chars[idx + 1].is_ascii_digit()
                && (idx == 0 || !is_number_adjacent(chars[idx - 1])));
        if !starts {
            idx += 1;
            continue;
        }
        // A digit run glued to an identifier char is an id, not a number.
        if ch.is_ascii_digit() && idx > 0 && is_number_adjacent(chars[idx - 1]) {
            idx += 1;
            continue;
        }
        let start = idx;
        if chars[idx] == '$' {
            idx += 1;
        }
        let mut negative = false;
        if idx < chars.len() && chars[idx] == '-' {
            negative = true;
            idx += 1;
        }
        let mut digits = String::new();
        while idx < chars.len() {
            let c = chars[idx];
            if c.is_ascii_digit() {
                digits.push(c);
                idx += 1;
            } else if c == ','
                && idx + 1 < chars.len()
                && chars[idx + 1].is_ascii_digit()
                && !digits.is_empty()
            {
                idx += 1; // Thousands separator: skipped, not stored.
            } else if c == '.'
                && idx + 1 < chars.len()
                && chars[idx + 1].is_ascii_digit()
                && !digits.contains('.')
            {
                digits.push(c);
                idx += 1;
            } else {
                break;
            }
        }
        if digits.is_empty() || digits == "." || digits == "-" || digits == "-." {
            idx = start + 1;
            continue;
        }
        if idx < chars.len() && chars[idx] == '%' {
            idx += 1; // Percents compare as plain values (4.2% == 4.2).
        }
        // Trailing glue (`24h`, `v2`, ranges, times) disqualifies the span.
        if idx < chars.len() && is_number_adjacent(chars[idx]) {
            continue;
        }
        let span: String = chars[start..idx].iter().collect();
        let value: f64 = match digits.parse::<f64>() {
            Ok(v) if negative => -v,
            Ok(v) => v,
            Err(_) => continue,
        };
        let grounded = allowed
            .iter()
            .any(|a| (value - a).abs() <= EPS * (1.0 + a.abs().max(value.abs())));
        if !grounded {
            violations.push(span);
        }
    }
    violations
}

/// Characters that glue a digit run into an identifier, date, or time.
fn is_number_adjacent(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | ':' | '/')
}

/// Insert-or-supersede one fact. An identical live row (same object, unit,
/// and `valid_from`) is a no-op returning its id; otherwise the new row is
/// inserted and every older live row for the same subject/predicate/scope is
/// closed at the new `valid_from` and linked via `superseded_by`. Returns the
/// live row id.
pub fn upsert_fact(
    db: &VaultDb,
    caller: &Caller,
    fact: &NewFact,
    access: &DocAccess,
) -> Result<String> {
    let existing = db.query_facts_as(
        caller,
        &FactQuery {
            subject: fact.subject.clone(),
            predicate: Some(fact.predicate.clone()),
            as_of: None,
            scope: Some(access.scope.clone()),
        },
    )?;
    let exact = existing.iter().find(|row| {
        row.valid_to.is_none()
            && row.object == fact.object
            && row.unit == fact.unit
            && row.valid_from == fact.valid_from
    });
    let live_id = match exact {
        Some(row) => row.id.clone(),
        None => db.insert_fact(caller, fact, access)?,
    };
    for row in &existing {
        if row.id == live_id || row.valid_to.is_some() {
            continue;
        }
        // Never close rows that start after the new one (future data wins).
        if row.valid_from.as_str() > fact.valid_from.as_str() {
            continue;
        }
        db.close_fact_as(caller, &row.id, &fact.valid_from, &live_id)?;
    }
    Ok(live_id)
}

/// Aggregate stats for one entity x metric day slice.
#[derive(Debug, Clone)]
struct DayStat {
    count: u64,
    min: f64,
    max: f64,
    sum: f64,
    unit: String,
}

impl DayStat {
    fn avg(&self) -> f64 {
        self.sum / self.count.max(1) as f64
    }
}

/// Run the nightly digest for one scope (or every scope visible to the
/// caller when `scope` is `None`) on `date`: stats, anomalies, notes,
/// wikilinks, facts, audit, and completion bookkeeping.
#[allow(clippy::too_many_arguments)]
pub fn run_digest(
    db: &VaultDb,
    caller: &Caller,
    notes_dir: &Path,
    audit: Option<&dyn AuditSink>,
    scope: Option<&str>,
    date: &str,
    narrator: Option<&dyn DigestNarrator>,
) -> Result<DigestReport> {
    let day = validate_date(date)?;
    let date = day.format("%Y-%m-%d").to_string();
    let scopes = match scope {
        Some(name) => vec![validate_digest_scope(name)?],
        None => db.list_source_scopes_as(caller)?,
    };
    std::fs::create_dir_all(notes_dir)
        .map_err(|e| SovereignError::Io(format!("cannot create notes dir: {e}")))?;
    let mut report = DigestReport {
        scopes: Vec::new(),
        date: date.clone(),
        digests_written: 0,
        notes: Vec::new(),
        facts_written: 0,
        warnings: Vec::new(),
    };
    let explicit = scope.is_some();
    for scope in scopes {
        match digest_scope(db, caller, notes_dir, audit, &scope, &date, narrator) {
            Ok(outcome) => {
                report.scopes.push(scope);
                report.digests_written += 1;
                report.notes.extend(outcome.notes);
                report.facts_written += outcome.facts;
                report.warnings.extend(outcome.warnings);
            }
            Err(SovereignError::InvalidInput(message)) if !explicit => {
                // Unknown scope in a sweep is a skipped scope, never a
                // failed cycle; explicit runs report the caller error.
                report
                    .warnings
                    .push(format!("scope '{scope}' skipped: {message}"));
            }
            Err(other) => return Err(other),
        }
    }
    report.scopes.sort();
    report.notes.sort();
    Ok(report)
}

struct ScopeOutcome {
    notes: Vec<String>,
    facts: usize,
    warnings: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn digest_scope(
    db: &VaultDb,
    caller: &Caller,
    notes_dir: &Path,
    audit: Option<&dyn AuditSink>,
    scope: &str,
    date: &str,
    narrator: Option<&dyn DigestNarrator>,
) -> Result<ScopeOutcome> {
    if !db.list_source_scopes_as(caller)?.iter().any(|s| s == scope) {
        return Err(SovereignError::InvalidInput(format!(
            "unknown scope '{scope}'"
        )));
    }
    let from_ts = format!("{date}T00:00:00Z");
    let next = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.succ_opt())
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| date.to_owned());
    let to_ts = format!("{next}T00:00:00Z");
    let rows = db.query_series_as(
        caller,
        &SeriesQuery {
            entity: None,
            metric: None,
            scope: Some(scope.to_owned()),
            from_ts: Some(from_ts.clone()),
            to_ts: Some(to_ts.clone()),
            limit: DIGEST_READ_LIMIT,
        },
    )?;
    let mut stats: BTreeMap<(String, String), DayStat> = BTreeMap::new();
    for row in &rows {
        if !row.val.is_finite() {
            continue;
        }
        let stat = stats
            .entry((row.entity.clone(), row.metric.clone()))
            .or_insert(DayStat {
                count: 0,
                min: row.val,
                max: row.val,
                sum: 0.0,
                unit: String::new(),
            });
        stat.count += 1;
        stat.min = stat.min.min(row.val);
        stat.max = stat.max.max(row.val);
        stat.sum += row.val;
        if stat.unit.is_empty() && !row.unit.trim().is_empty() {
            stat.unit = row.unit.clone();
        }
    }
    let anomalies: Vec<Anomaly> = detect_anomalies(
        db,
        caller,
        &BaselineQuery {
            scope: Some(scope.to_owned()),
            entity: None,
            since: None,
        },
    )?
    .into_iter()
    .filter(|a| a.ts.get(..10) == Some(date))
    .collect();
    let (level, labels) = db.series_day_access_as(caller, scope, &from_ts, &to_ts)?;
    let access = DocAccess {
        scope: scope.to_owned(),
        labels,
        clearance_level: level,
    };
    let mut outcome = ScopeOutcome {
        notes: Vec::new(),
        facts: 0,
        warnings: Vec::new(),
    };
    // Time-bounded facts first: entity/metric notes rebuild from them.
    for ((entity, metric), stat) in &stats {
        for (suffix, object) in [
            ("max", fmt_num(stat.max)),
            ("min", fmt_num(stat.min)),
            ("avg", fmt_num(stat.avg())),
            ("count", stat.count.to_string()),
        ] {
            upsert_fact(
                db,
                caller,
                &NewFact {
                    subject: entity.clone(),
                    predicate: format!("daily_{suffix}:{metric}"),
                    object,
                    unit: stat.unit.clone(),
                    valid_from: from_ts.clone(),
                    valid_to: None,
                    source_kind: "digest".to_owned(),
                    source_id: format!("digest:{scope}:{date}"),
                },
                &access,
            )?;
            outcome.facts += 1;
        }
    }
    let mut entities: BTreeSet<String> = stats.keys().map(|(e, _)| e.clone()).collect();
    for anomaly in &anomalies {
        entities.insert(anomaly.entity.clone());
    }
    let entity_list: Vec<String> = entities.into_iter().collect();
    let mut metrics: BTreeSet<String> = stats.keys().map(|(_, m)| m.clone()).collect();
    for anomaly in &anomalies {
        metrics.insert(anomaly.metric.clone());
    }
    let metric_list: Vec<String> = metrics.into_iter().collect();
    // Entity + metric notes rebuild from facts (all digested dates, not just
    // this one) so reruns are byte-identical.
    let mut entity_dates: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut entity_metrics: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut metric_cells: BTreeMap<String, BTreeMap<(String, String), String>> = BTreeMap::new();
    for entity in &entity_list {
        let facts = db.query_facts_as(
            caller,
            &FactQuery {
                subject: entity.clone(),
                predicate: None,
                as_of: None,
                scope: Some(scope.to_owned()),
            },
        )?;
        for fact in facts {
            if fact.source_kind != "digest" {
                continue;
            }
            let Some((kind, metric)) = fact.predicate.split_once(':') else {
                continue;
            };
            if !kind.starts_with("daily_") {
                continue;
            }
            let day_key = fact.valid_from.get(..10).unwrap_or("").to_owned();
            if day_key.len() != 10 {
                continue;
            }
            entity_dates
                .entry(entity.clone())
                .or_default()
                .insert(day_key.clone());
            entity_metrics
                .entry(entity.clone())
                .or_default()
                .insert(metric.to_owned());
            if kind == "daily_max" {
                metric_cells
                    .entry(metric.to_owned())
                    .or_default()
                    .insert((day_key, entity.clone()), fact.object.clone());
            }
        }
    }
    let clearance_name = level_name(level);
    let mut allowed: Vec<f64> = Vec::new();
    for stat in stats.values() {
        allowed.extend([stat.min, stat.max, stat.avg(), stat.count as f64]);
    }
    for anomaly in &anomalies {
        allowed.extend([anomaly.val, anomaly.baseline_median]);
    }
    // Daily note.
    let daily_path = format!("{scope}/daily/{date}.md");
    let daily_links = linked_paths(scope, &entity_list, &metric_list, db, &access, &access)?;
    let mut daily = String::new();
    daily.push_str(&frontmatter(
        &format!("Daily digest: {scope} {date}"),
        "daily",
        scope,
        clearance_name,
        &["daily".to_owned()],
        Some(date),
    ));
    daily.push_str(&format!("# Daily digest: {scope} {date}\n\n"));
    daily.push_str(&format!("## Anomalies ({})\n\n", anomalies.len()));
    if anomalies.is_empty() {
        daily.push_str("No anomalies recorded.\n\n");
    } else {
        for anomaly in &anomalies {
            daily.push_str(&format!(
                "- **{}** `{}` {} at {}: {} (median {}, z {:.2}). See [[{}]].\n",
                anomaly.entity,
                anomaly.metric,
                kind_word(anomaly.kind),
                anomaly.ts,
                fmt_num(anomaly.val),
                fmt_num(anomaly.baseline_median),
                anomaly.z_score,
                wikilink_target("entities", &note_slug(&anomaly.entity)),
            ));
        }
        daily.push('\n');
    }
    daily.push_str("## Readings\n\n");
    if stats.is_empty() {
        daily.push_str("No readings recorded.\n\n");
    } else {
        daily.push_str("| entity | metric | n | min | max | avg | unit |\n");
        daily.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
        for ((entity, metric), stat) in &stats {
            daily.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} |\n",
                md_cell(entity),
                md_cell(metric),
                stat.count,
                fmt_num(stat.min),
                fmt_num(stat.max),
                fmt_num(stat.avg()),
                md_cell(&stat.unit),
            ));
        }
        daily.push('\n');
    }
    match narrator {
        None => {}
        Some(n) => match n.narrate(scope, date, anomalies.len(), entity_list.len()) {
            Ok(Some(prose)) => {
                let bad = check_numerals(&prose, &allowed);
                if bad.is_empty() {
                    daily.push_str("## Narrative\n\n");
                    daily.push_str(prose.trim());
                    daily.push_str("\n\n");
                } else {
                    outcome.warnings.push(format!(
                        "narrative failed check_numerals ({}): dropped",
                        bad.join(", ")
                    ));
                }
            }
            Ok(None) => {}
            Err(err) => outcome
                .warnings
                .push(format!("narrative unavailable ({err}): dropped")),
        },
    }
    if !daily_links.is_empty() {
        daily.push_str("## Notes\n\n");
        for link in &daily_links {
            daily.push_str(&format!(
                "- [[{}]]\n",
                link.strip_prefix(&format!("{scope}/")).unwrap_or(link)
            ));
        }
        daily.push('\n');
    }
    write_note(
        db,
        caller,
        notes_dir,
        &daily_path,
        &format!("Daily digest: {scope} {date}"),
        "daily",
        Some(date),
        &daily,
        &["daily".to_owned()],
        anomalies.len() as u64,
        &access,
        &daily_links,
    )?;
    outcome.notes.push(daily_path);
    // Entity notes.
    for entity in &entity_list {
        let path = format!("{scope}/entities/{}.md", note_slug(entity));
        let note_access = merged_access(db, &access, &path)?;
        let days = entity_dates.get(entity).cloned().unwrap_or_default();
        let mets = entity_metrics.get(entity).cloned().unwrap_or_default();
        let mut targets: Vec<String> = days
            .iter()
            .map(|d| format!("{scope}/daily/{d}.md"))
            .chain(
                mets.iter()
                    .map(|m| format!("{scope}/metrics/{}.md", note_slug(m))),
            )
            .collect();
        targets.retain(|t| link_visible_at(db, &access, t, &note_access));
        let mut body = String::new();
        body.push_str(&frontmatter(
            entity,
            "entity",
            scope,
            level_name(note_access.clearance_level),
            &["entity".to_owned()],
            None,
        ));
        body.push_str(&format!("# {entity}\n\n"));
        body.push_str("## Daily notes\n\n");
        if days.is_empty() {
            body.push_str("No digested days yet.\n\n");
        } else {
            for day in &days {
                body.push_str(&format!("- [[daily/{day}]]\n"));
            }
            body.push('\n');
        }
        body.push_str("## Metrics\n\n");
        if mets.is_empty() {
            body.push_str("No metrics recorded.\n\n");
        } else {
            for metric in &mets {
                body.push_str(&format!("- [[metrics/{}]]\n", note_slug(metric)));
            }
            body.push('\n');
        }
        write_note(
            db,
            caller,
            notes_dir,
            &path,
            entity,
            "entity",
            None,
            &body,
            &["entity".to_owned()],
            0,
            &note_access,
            &targets,
        )?;
        outcome.notes.push(path);
    }
    // Metric notes.
    for metric in &metric_list {
        let path = format!("{scope}/metrics/{}.md", note_slug(metric));
        let note_access = merged_access(db, &access, &path)?;
        let cells = metric_cells.get(metric).cloned().unwrap_or_default();
        let mut users: BTreeSet<String> = cells.keys().map(|(_, e)| e.clone()).collect();
        for entity in entity_metrics
            .iter()
            .filter(|(_, mets)| mets.contains(metric))
            .map(|(e, _)| e.clone())
        {
            users.insert(entity);
        }
        let users: Vec<String> = users.into_iter().collect();
        let mut targets: Vec<String> = users
            .iter()
            .map(|e| format!("{scope}/entities/{}.md", note_slug(e)))
            .collect();
        targets.retain(|t| link_visible_at(db, &access, t, &note_access));
        let mut body = String::new();
        body.push_str(&frontmatter(
            metric,
            "metric",
            scope,
            level_name(note_access.clearance_level),
            &["metric".to_owned()],
            None,
        ));
        body.push_str(&format!("# {metric}\n\n"));
        body.push_str("## Entities\n\n");
        if users.is_empty() {
            body.push_str("No entities recorded.\n\n");
        } else {
            for entity in &users {
                body.push_str(&format!(
                    "- {entity} ([[entities/{}]])\n",
                    note_slug(entity)
                ));
            }
            body.push('\n');
        }
        body.push_str("## Daily maxima\n\n");
        if cells.is_empty() {
            body.push_str("No daily maxima recorded.\n\n");
        } else {
            body.push_str("| date | entity | max |\n");
            body.push_str("| --- | --- | --- |\n");
            for ((day, entity), max) in &cells {
                body.push_str(&format!(
                    "| {day} | {} | {} |\n",
                    md_cell(entity),
                    md_cell(max)
                ));
            }
            body.push('\n');
        }
        write_note(
            db,
            caller,
            notes_dir,
            &path,
            metric,
            "metric",
            None,
            &body,
            &["metric".to_owned()],
            0,
            &note_access,
            &targets,
        )?;
        outcome.notes.push(path);
    }
    // Index note (links only notes at or below its own label).
    let index_path = format!("{scope}/index.md");
    let index_access = merged_access(db, &access, &index_path)?;
    let mut indexed: Vec<(String, String)> = db
        .list_notes_as(caller, Some(scope))?
        .into_iter()
        .filter(|row| matches!(row.note_kind.as_str(), "daily" | "entity" | "metric"))
        .filter(|row| link_visible_at(db, &access, &row.path, &index_access))
        .map(|row| (row.note_kind.clone(), row.path.clone()))
        .collect();
    indexed.sort();
    indexed.dedup();
    let mut index = String::new();
    index.push_str(&frontmatter(
        &format!("{scope} index"),
        "index",
        scope,
        level_name(index_access.clearance_level),
        &["index".to_owned()],
        None,
    ));
    index.push_str(&format!("# {scope} index\n\n"));
    for kind in ["daily", "entity", "metric"] {
        let title = match kind {
            "daily" => "Daily notes",
            "entity" => "Entities",
            _ => "Metrics",
        };
        index.push_str(&format!("## {title}\n\n"));
        let paths: Vec<&String> = indexed
            .iter()
            .filter(|(row_kind, _)| row_kind == kind)
            .map(|(_, path)| path)
            .collect();
        if paths.is_empty() {
            index.push_str("None yet.\n\n");
        } else {
            for path in paths {
                index.push_str(&format!(
                    "- [[{}]]\n",
                    path.strip_prefix(&format!("{scope}/")).unwrap_or(path)
                ));
            }
            index.push('\n');
        }
    }
    let index_links: Vec<String> = indexed.into_iter().map(|(_, path)| path).collect();
    write_note(
        db,
        caller,
        notes_dir,
        &index_path,
        &format!("{scope} index"),
        "index",
        None,
        &index,
        &["index".to_owned()],
        0,
        &index_access,
        &index_links,
    )?;
    outcome.notes.push(index_path);
    outcome.notes.sort();
    outcome.notes.dedup();
    if let Some(log) = audit {
        log.append_event(serde_json::json!({
            "kind": "vault_digest_completed",
            "scope": scope,
            "date": date,
            "notes_written": outcome.notes.len(),
            "facts_written": outcome.facts,
            "anomalies": anomalies.len(),
        }))
        .map_err(|e| SovereignError::Io(format!("audit ledger failed: {e}")))?;
    }
    db.record_digest_run(caller, scope, date, outcome.notes.len() as u64)?;
    Ok(outcome)
}

/// Outgoing link targets for one scope over digest-managed entity/metric
/// notes, keeping only targets at or below the note's own label.
fn linked_paths(
    scope: &str,
    entities: &[String],
    metrics: &[String],
    db: &VaultDb,
    run: &DocAccess,
    access: &DocAccess,
) -> Result<Vec<String>> {
    let mut targets: Vec<String> = entities
        .iter()
        .map(|e| format!("{scope}/entities/{}.md", note_slug(e)))
        .chain(
            metrics
                .iter()
                .map(|m| format!("{scope}/metrics/{}.md", note_slug(m))),
        )
        .collect();
    targets.retain(|t| link_visible_at(db, run, t, access));
    Ok(targets)
}

/// True when the note at `path` sits at or below `access` (same scope,
/// level covered, labels covered), judged by the label it will carry after
/// this run: existing notes keep their taint merged upward, notes the
/// digest is about to create carry the run label. Paths outside the
/// digest-managed layout are never linked.
fn link_visible_at(db: &VaultDb, run: &DocAccess, path: &str, access: &DocAccess) -> bool {
    let managed = path.contains("/daily/")
        || path.contains("/entities/")
        || path.contains("/metrics/")
        || path.ends_with("/index.md");
    if !managed {
        return false;
    }
    let expected = match merged_access(db, run, path) {
        Ok(note) => note,
        Err(_) => return false,
    };
    expected.scope == access.scope
        && expected.clearance_level <= access.clearance_level
        && expected.labels.iter().all(|l| access.labels.contains(l))
}

/// Merge the run label with a note's existing label (taint only ratchets
/// upward: max level, union labels; missing notes take the run label).
fn merged_access(db: &VaultDb, run: &DocAccess, path: &str) -> Result<DocAccess> {
    let mut out = run.clone();
    if let Some(existing) = db.note_access_unfiltered(path)? {
        out.clearance_level = out.clearance_level.max(existing.clearance_level);
        let mut labels: BTreeSet<String> = out.labels.into_iter().collect();
        labels.extend(existing.labels);
        out.labels = labels.into_iter().collect();
    }
    Ok(out)
}

/// Canonical clearance name for frontmatter (levels stay within 0-3).
fn level_name(level: i64) -> &'static str {
    match level {
        0 => "public",
        1 => "internal",
        2 => "confidential",
        _ => "restricted",
    }
}

/// YAML frontmatter shared by every digest note.
fn frontmatter(
    title: &str,
    kind: &str,
    scope: &str,
    clearance: &str,
    tags: &[String],
    date: Option<&str>,
) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!(
        "title: {title}\nkind: {kind}\nscope: {scope}\nclearance: {clearance}\n"
    ));
    out.push_str(&format!("tags: [{}]\n", tags.join(", ")));
    if let Some(date) = date {
        out.push_str(&format!("date: {date}\n"));
    }
    out.push_str("---\n\n");
    out
}

/// Escape one Markdown table cell (pipes would split columns).
fn md_cell(text: &str) -> String {
    text.replace('|', "\\|")
}

/// Filename-safe slug for entity/metric note files (raw ids with unsafe
/// characters gain a short hash suffix so distinct ids never collide).
fn note_slug(raw: &str) -> String {
    let mut slug: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    while slug.starts_with('.') {
        slug.replace_range(..1, "_");
    }
    slug = slug.trim_end_matches(['.', ' ']).to_owned();
    if slug.len() > 120 {
        slug.truncate(120);
    }
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if slug.is_empty() || RESERVED.contains(&slug.to_ascii_uppercase().as_str()) {
        slug = format!("note-{slug}");
    }
    if slug == raw {
        slug
    } else {
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        let hash = hex::encode(hasher.finalize());
        format!("{slug}-{}", &hash[..8])
    }
}

/// Short `[[wikilink]]` target inside one scope section.
fn wikilink_target(section: &str, name: &str) -> String {
    format!("{section}/{name}")
}

/// Persist one digest note end to end: Markdown file, index row, outgoing
/// links, and FTS entry (all deterministic from the inputs).
#[allow(clippy::too_many_arguments)]
fn write_note(
    db: &VaultDb,
    caller: &Caller,
    notes_dir: &Path,
    path: &str,
    title: &str,
    kind: &str,
    date: Option<&str>,
    body: &str,
    tags: &[String],
    anomaly_count: u64,
    access: &DocAccess,
    links: &[String],
) -> Result<()> {
    let file = notes_dir.join(path);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| SovereignError::Io(format!("cannot create notes dir: {e}")))?;
    }
    std::fs::write(&file, body)
        .map_err(|e| SovereignError::Io(format!("cannot write note '{path}': {e}")))?;
    let mut hasher = Sha256::new();
    hasher.update(body.as_bytes());
    let sha256 = hex::encode(hasher.finalize());
    db.insert_note(
        caller,
        &NewNote {
            path: path.to_owned(),
            title: title.to_owned(),
            note_kind: kind.to_owned(),
            date: date.map(str::to_owned),
            sha256,
            tags: tags.to_vec(),
            anomaly_count,
        },
        access,
    )?;
    db.replace_note_links(caller, path, links)?;
    db.index_note_body(path, title, body, tags)?;
    Ok(())
}

/// Build the deterministic daily brief for one caller + date: one section
/// per visible scope, one bullet per day anomaly (or a quiet-day bullet),
/// every bullet referencing its daily note. No LLM is ever consulted.
pub fn build_brief(db: &VaultDb, caller: &Caller, date: &str) -> Result<Brief> {
    let day = validate_date(date)?;
    let date = day.format("%Y-%m-%d").to_string();
    let mut sections = Vec::new();
    for scope in db.list_source_scopes_as(caller)? {
        let anomalies: Vec<Anomaly> = detect_anomalies(
            db,
            caller,
            &BaselineQuery {
                scope: Some(scope.clone()),
                entity: None,
                since: None,
            },
        )?
        .into_iter()
        .filter(|a| a.ts.get(..10) == Some(date.as_str()))
        .collect();
        let daily = format!("{scope}/daily/{date}.md");
        let note = db.get_note_as(caller, &daily)?;
        if anomalies.is_empty() && note.is_none() {
            continue;
        }
        let mut bullets = Vec::new();
        for anomaly in &anomalies {
            bullets.push(BriefBullet {
                text: format!(
                    "{} {} {} at {}: {} (median {}, z {:.2})",
                    anomaly.entity,
                    anomaly.metric,
                    kind_word(anomaly.kind),
                    anomaly.ts,
                    fmt_num(anomaly.val),
                    fmt_num(anomaly.baseline_median),
                    anomaly.z_score,
                ),
                ref_: Some(daily.clone()),
            });
        }
        if bullets.is_empty() {
            bullets.push(BriefBullet {
                text: format!("No anomalies recorded for {date}."),
                ref_: Some(daily.clone()),
            });
        }
        sections.push(BriefSection {
            title: scope,
            bullets,
        });
    }
    Ok(Brief {
        date,
        llm_used: false,
        sections,
    })
}
