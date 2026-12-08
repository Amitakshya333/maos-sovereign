//! SQL WHERE predicate builder for Caller filtering (CONTRACTS 4.1 SQL invariant).

use crate::caller::Caller;
use crate::packs::{allowed_labels_for, LabelPack};
use rusqlite::types::Value;

/// Caller predicate fragment: `clause` is ANDed into WHERE, `params` bound in order.
#[derive(Debug, Clone, Default)]
pub struct CallerFilter {
    pub clause: String,
    pub params: Vec<Value>,
}

/// Build the Caller predicate over the given qualified column names (trusted identifiers).
pub fn build_caller_filter(
    caller: &Caller,
    packs: &[LabelPack],
    scope_col: &str,
    level_col: &str,
    labels_col: &str,
) -> CallerFilter {
    if caller.is_admin() {
        return CallerFilter {
            clause: "1 = 1".to_owned(),
            params: Vec::new(),
        };
    }
    let mut params = Vec::new();
    let mut scope_or: Vec<String> = caller
        .groups
        .iter()
        .map(|_| format!("{scope_col} = ?"))
        .collect();
    for group in &caller.groups {
        params.push(Value::Text(group.clone()));
    }
    scope_or.push(format!("{scope_col} = ?"));
    params.push(Value::Text(caller.private_scope()));
    let scope_clause = scope_or.join(" OR ");
    let level_clause = format!("{level_col} <= ?");
    params.push(Value::Integer(caller.max_clearance_level()));
    let allowed = allowed_labels_for(caller, packs);
    let labels_clause = if allowed.is_empty() {
        format!("NOT EXISTS (SELECT 1 FROM json_each({labels_col}))")
    } else {
        let placeholders = allowed.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
        for label in &allowed {
            params.push(Value::Text(label.clone()));
        }
        format!(
            "NOT EXISTS (SELECT 1 FROM json_each({labels_col}) WHERE value NOT IN ({placeholders}))"
        )
    };
    CallerFilter {
        clause: format!("({scope_clause}) AND {level_clause} AND {labels_clause}"),
        params,
    }
}
