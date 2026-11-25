#![forbid(unsafe_code)]

//! Deterministic safety verification, credential redaction, and hash-chained audit ledger (`C1`).

pub mod audit;
pub mod calculation;
mod csv_reader;
pub mod evidence;
pub mod numeric;
pub mod parser;
pub mod protocol;
pub mod redaction;
pub mod threshold;

pub use audit::{
    hash_audit_event, verify_audit_dir, verify_audit_files, AuditChain, AuditHead, AuditLog,
    AuditVerifyReport, GENESIS_PREV_HASH,
};
pub use calculation::{
    verify_calculation, CalculationVerificationResult, VerifyCalculationRequest,
};
pub use evidence::{
    canonical_json, create_record, hash_canonical, hash_data, verify_chain, verify_chain_window,
    ChainVerification, EvidenceRecord,
};
pub use numeric::{convert_units, parse_numeric, parse_unit, Measurement, NumericError, Unit};
pub use parser::{parse_csv, ParseConfig, ParseResult, ParseWarning, SensorRecord};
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
