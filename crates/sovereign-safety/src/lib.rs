#![deny(unsafe_code)]

//! Deterministic safety verification, credential redaction, and HMAC-chained audit ledger (`C1`).

#[forbid(unsafe_code)]
pub mod audit;
#[forbid(unsafe_code)]
pub mod calculation;
#[forbid(unsafe_code)]
mod csv_reader;
#[forbid(unsafe_code)]
pub mod dive_gate;
#[forbid(unsafe_code)]
pub mod dive_gate_data;
#[forbid(unsafe_code)]
pub mod evidence;
mod key_protect;
#[forbid(unsafe_code)]
pub mod numeric;
#[forbid(unsafe_code)]
pub mod parser;
#[forbid(unsafe_code)]
pub mod protocol;
#[forbid(unsafe_code)]
pub mod redaction;
#[forbid(unsafe_code)]
pub mod threshold;

pub use audit::{
    anchor_path_for_key, compute_head_mac, hash_audit_event_keyed, hmac_sha256, verify_audit_dir,
    verify_audit_files, verify_audit_files_with_key, AuditAnchor, AuditChain, AuditHead, AuditLog,
    AuditVerifyReport, AuditVerifyStatus, GENESIS_PREV_HASH,
};
pub use calculation::{
    verify_calculation, CalculationVerificationResult, VerifyCalculationRequest,
};
pub use evidence::{
    canonical_json, create_record, hash_canonical, hash_data, verify_chain, verify_chain_window,
    ChainVerification, EvidenceRecord,
};
pub use key_protect::{
    default_mail_secret_path, default_user_mail_secret_path, load_secret, load_secret_scoped,
    store_secret, store_secret_scoped,
};
pub use numeric::{convert_units, parse_numeric, parse_unit, Measurement, NumericError, Unit};
pub use parser::{parse_csv, ParseConfig, ParseResult, ParseWarning, SensorRecord, MAX_CSV_BYTES};
pub use protocol::{
    ErrorCategory, ErrorResponse, Request, Response, SuccessResponse, PROTOCOL_VERSION,
};
pub use redaction::{
    is_sensitive_key, redact_sensitive_string, redact_value, RedactionResult, REDACTED_MARKER,
};
pub use threshold::{
    evaluate, ComplianceStatus, EvaluationResult, Finding, ThresholdBound, ThresholdInfo,
    ThresholdRule,
};

/// Crate version helper kept for workspace binary link checks.
pub fn safety_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
