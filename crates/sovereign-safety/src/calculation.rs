//! Calculation trace verifier.
//!
//! Authoritatively verifies mathematical calculation traces:
//! - Re-computes RMS from source CSV data
//! - Verifies exact intermediate values: sum of squares, mean square, unrounded and rounded RMS
//! - Enforces unit registry validation (e.g. "mm/s")
//! - Enforces source CSV SHA-256 hash matching
//! - Evaluates warning and critical threshold anomalies
//! - Fails closed on any discrepancy, non-finite number, or overflow

use crate::csv_reader::{CsvReader, CsvReaderConfig};
use crate::numeric::{parse_numeric, parse_unit};
use crate::parser::MAX_CSV_BYTES;
use crate::protocol::{ErrorResponse, Request, Response, SuccessResponse, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct VerifyCalculationRequest {
    pub csv: String,
    pub source_hash: String,
    #[serde(default = "default_measurement_field")]
    pub measurement_field: String,
    pub unit: String,
    pub expected_count: usize,
    pub expected_sum_squares: f64,
    pub expected_mean_square: f64,
    pub expected_rms: f64,
    pub expected_rounded_rms: f64,
    #[serde(default = "default_rounding_decimals")]
    pub rounding_decimals: usize,
    pub warning_threshold: f64,
    pub critical_threshold: f64,
    pub warning_rows: Vec<usize>,
    pub critical_rows: Vec<usize>,
}

fn default_measurement_field() -> String {
    "vibration_rms_mm_s".to_string()
}

fn default_rounding_decimals() -> usize {
    5
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalculationVerificationResult {
    pub verified: bool,
    pub formula: String,
    pub unit: String,
    pub sample_count: usize,
    pub sum_squares: f64,
    pub mean_square: f64,
    pub unrounded_rms: f64,
    pub rounded_rms: f64,
    pub warning_rows: Vec<usize>,
    pub critical_rows: Vec<usize>,
    pub source_hash: String,
}

/// Library-level entry point for deterministic RMS calculation trace verification.
/// Returns `Ok(CalculationVerificationResult)` when every intermediate value, threshold anomaly row,
/// unit, and SHA-256 source digest matches; returns `Err(ErrorResponse)` with `Input` or `Policy`
/// category otherwise.
pub fn verify_calculation(
    params: &VerifyCalculationRequest,
) -> Result<CalculationVerificationResult, ErrorResponse> {
    if params.csv.len() > MAX_CSV_BYTES {
        return Err(ErrorResponse::input(&format!(
            "CSV input exceeds {} byte limit ({} bytes)",
            MAX_CSV_BYTES,
            params.csv.len()
        )));
    }
    if params.rounding_decimals > 15 {
        return Err(ErrorResponse::input(&format!(
            "rounding_decimals ({}) exceeds maximum supported precision (15)",
            params.rounding_decimals
        )));
    }
    if !params.warning_threshold.is_finite() || !params.critical_threshold.is_finite() {
        return Err(ErrorResponse::input(
            "warning_threshold and critical_threshold must be finite",
        ));
    }

    // 1. Verify Unit from closed registry
    if params.unit.trim().is_empty() {
        return Err(ErrorResponse::input("Missing unit in calculation trace"));
    }
    let parsed_unit = match parse_unit(&params.unit) {
        Some(u) => u,
        None => {
            return Err(ErrorResponse::input(&format!(
                "Unknown or unapproved unit '{}'",
                params.unit
            )))
        }
    };

    // 2. Verify source CSV hash
    if params.source_hash.trim().is_empty() {
        return Err(ErrorResponse::input(
            "Missing source_hash in calculation trace",
        ));
    }
    let mut hasher = Sha256::new();
    hasher.update(params.csv.as_bytes());
    let actual_hash = hex::encode(hasher.finalize());
    if !actual_hash.eq_ignore_ascii_case(params.source_hash.trim()) {
        return Err(ErrorResponse::policy(&format!(
            "Source CSV hash mismatch: expected '{}', got '{}'",
            params.source_hash, actual_hash
        )));
    }

    // 3. Parse CSV rows
    let mut rdr = CsvReader::new(
        &params.csv,
        CsvReaderConfig {
            flexible: false,
            trim_all: false,
        },
    );

    let headers = match rdr.headers() {
        Ok(h) => h,
        Err(e) => {
            return Err(ErrorResponse::input(&format!(
                "Failed to read CSV headers: {e}"
            )))
        }
    };

    let field_index = match headers
        .iter()
        .position(|col| col.eq_ignore_ascii_case(&params.measurement_field))
    {
        Some(idx) => idx,
        None => {
            return Err(ErrorResponse::input(&format!(
                "Measurement field '{}' not found in CSV headers",
                params.measurement_field
            )))
        }
    };

    let mut count: usize = 0;
    let mut sum_sq: f64 = 0.0;
    let mut actual_warning_rows: Vec<usize> = Vec::new();
    let mut actual_critical_rows: Vec<usize> = Vec::new();

    for (row_idx, record_res) in rdr.records().enumerate() {
        let row_num = row_idx + 1; // 1-based index matching findings
        let record = match record_res {
            Ok(r) => r,
            Err(e) => {
                return Err(ErrorResponse::input(&format!(
                    "CSV parse error at row {row_num}: {e}"
                )))
            }
        };

        let val_str = match record.get(field_index) {
            Some(v) => v,
            None => {
                return Err(ErrorResponse::input(&format!(
                    "Missing column value at row {row_num}"
                )))
            }
        };

        let val = match parse_numeric(val_str) {
            Ok(v) => v,
            Err(e) => {
                return Err(ErrorResponse::input(&format!(
                    "Non-finite numeric value at row {row_num}: {e}"
                )))
            }
        };

        let val_sq = val * val;
        if !val_sq.is_finite() {
            return Err(ErrorResponse::input(&format!(
                "Numeric overflow computing square at row {row_num}"
            )));
        }

        sum_sq += val_sq;
        if !sum_sq.is_finite() {
            return Err(ErrorResponse::input(
                "Numeric overflow in sum of squares accumulation",
            ));
        }

        if val >= params.critical_threshold {
            actual_critical_rows.push(row_num);
        }
        if val >= params.warning_threshold {
            actual_warning_rows.push(row_num);
        }

        count += 1;
    }

    if count == 0 {
        return Err(ErrorResponse::input("CSV contains zero data rows"));
    }

    // 4. Check sample count
    if count != params.expected_count {
        return Err(ErrorResponse::policy(&format!(
            "Sample count mismatch: expected {}, calculated {}",
            params.expected_count, count
        )));
    }

    // 5. Check sum of squares
    let sum_sq_diff = (sum_sq - params.expected_sum_squares).abs();
    if !sum_sq_diff.is_finite() || sum_sq_diff > 1e-6 {
        return Err(ErrorResponse::policy(&format!(
            "Sum of squares mismatch: expected {:.10}, calculated {:.10}",
            params.expected_sum_squares, sum_sq
        )));
    }

    // 6. Check mean square
    let mean_sq = sum_sq / (count as f64);
    let mean_sq_diff = (mean_sq - params.expected_mean_square).abs();
    if !mean_sq_diff.is_finite() || mean_sq_diff > 1e-9 {
        return Err(ErrorResponse::policy(&format!(
            "Mean square mismatch: expected {:.10}, calculated {:.10}",
            params.expected_mean_square, mean_sq
        )));
    }

    // 7. Check unrounded RMS
    let unrounded_rms = mean_sq.sqrt();
    if !unrounded_rms.is_finite() {
        return Err(ErrorResponse::input(
            "Numeric non-finite result for sqrt(mean_square)",
        ));
    }
    let rms_diff = (unrounded_rms - params.expected_rms).abs();
    if !rms_diff.is_finite() || rms_diff > 1e-9 {
        return Err(ErrorResponse::policy(&format!(
            "RMS result mismatch: expected {:.12}, calculated {:.12}",
            params.expected_rms, unrounded_rms
        )));
    }

    // 8. Rounding verification
    let multiplier = 10f64.powi(params.rounding_decimals as i32);
    let calculated_rounded = (unrounded_rms * multiplier).round() / multiplier;
    if !calculated_rounded.is_finite() {
        return Err(ErrorResponse::input("Numeric non-finite rounded RMS"));
    }
    let rounded_diff = (calculated_rounded - params.expected_rounded_rms).abs();
    if !rounded_diff.is_finite() || rounded_diff > 1e-6 {
        return Err(ErrorResponse::policy(&format!(
            "Rounded RMS mismatch: expected {:.6}, calculated {:.6}",
            params.expected_rounded_rms, calculated_rounded
        )));
    }

    // 9. Threshold rows verification
    if actual_warning_rows != params.warning_rows {
        return Err(ErrorResponse::policy(&format!(
            "Warning rows mismatch: expected {:?}, found {:?}",
            params.warning_rows, actual_warning_rows
        )));
    }
    if actual_critical_rows != params.critical_rows {
        return Err(ErrorResponse::policy(&format!(
            "Critical rows mismatch: expected {:?}, found {:?}",
            params.critical_rows, actual_critical_rows
        )));
    }

    Ok(CalculationVerificationResult {
        verified: true,
        formula: "RMS = sqrt((x₁² + x₂² + ... + xₙ²) / n)".to_string(),
        unit: parsed_unit.to_string(),
        sample_count: count,
        sum_squares: sum_sq,
        mean_square: mean_sq,
        unrounded_rms,
        rounded_rms: calculated_rounded,
        warning_rows: actual_warning_rows,
        critical_rows: actual_critical_rows,
        source_hash: actual_hash,
    })
}

pub fn handle_verify_calculation(request: &Request) -> Response {
    let params: VerifyCalculationRequest = match serde_json::from_value(request.data.clone()) {
        Ok(p) => p,
        Err(e) => {
            return Response::Error(ErrorResponse::input(&format!(
                "Invalid verify-calculation data: {e}"
            )))
        }
    };

    match verify_calculation(&params) {
        Ok(result) => Response::Success(SuccessResponse {
            request_id: request.request_id.clone(),
            operation: "verify-calculation".to_string(),
            version: PROTOCOL_VERSION.to_string(),
            data: serde_json::to_value(result).unwrap_or_default(),
        }),
        Err(err) => Response::Error(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ErrorCategory;

    fn sha256_hex(s: &str) -> String {
        let mut h = Sha256::new();
        h.update(s.as_bytes());
        hex::encode(h.finalize())
    }

    fn sample_request() -> VerifyCalculationRequest {
        // Values: 3.0, 4.0, 5.0, 8.0 -> sum_sq = 9 + 16 + 25 + 64 = 114
        // mean_sq = 28.5, rms = sqrt(28.5) = 5.338539126015656
        let csv = "ts,vibration_rms_mm_s\n\
                   t1,3.0\n\
                   t2,4.0\n\
                   t3,5.0\n\
                   t4,8.0\n"
            .to_string();
        let source_hash = sha256_hex(&csv);
        let mean_sq = 114.0_f64 / 4.0;
        let rms = mean_sq.sqrt();
        let rounded = (rms * 100_000.0).round() / 100_000.0;
        VerifyCalculationRequest {
            csv,
            source_hash,
            measurement_field: "vibration_rms_mm_s".to_string(),
            unit: "mm/s".to_string(),
            expected_count: 4,
            expected_sum_squares: 114.0,
            expected_mean_square: mean_sq,
            expected_rms: rms,
            expected_rounded_rms: rounded,
            rounding_decimals: 5,
            warning_threshold: 4.5,
            critical_threshold: 7.1,
            warning_rows: vec![3, 4],
            critical_rows: vec![4],
        }
    }

    #[test]
    fn test_verify_calculation_passes_valid_trace() {
        let req = sample_request();
        let res = verify_calculation(&req).expect("valid calculation trace should verify");
        assert!(res.verified);
        assert_eq!(res.sample_count, 4);
        assert_eq!(res.unit, "mm/s");
        assert_eq!(res.warning_rows, vec![3, 4]);
        assert_eq!(res.critical_rows, vec![4]);
    }

    #[test]
    fn test_verify_calculation_rejects_hash_mismatch() {
        let mut req = sample_request();
        req.source_hash = "0".repeat(64);
        let err = verify_calculation(&req).unwrap_err();
        assert_eq!(err.category, ErrorCategory::Policy);
        assert!(err.message.contains("hash mismatch"));
    }

    #[test]
    fn test_verify_calculation_rejects_tampered_rms() {
        let mut req = sample_request();
        req.expected_rms += 0.1;
        let err = verify_calculation(&req).unwrap_err();
        assert_eq!(err.category, ErrorCategory::Policy);
        assert!(err.message.contains("RMS result mismatch"));
    }

    #[test]
    fn test_verify_calculation_rejects_unknown_unit() {
        let mut req = sample_request();
        req.unit = "bogus_unit".to_string();
        let err = verify_calculation(&req).unwrap_err();
        assert_eq!(err.category, ErrorCategory::Input);
        assert!(err.message.contains("Unknown or unapproved unit"));
    }

    #[test]
    fn test_verify_calculation_rejects_non_finite_csv_cell() {
        let csv = "ts,vibration_rms_mm_s\nt1,3.0\nt2,NaN\n".to_string();
        let mut req = sample_request();
        req.source_hash = sha256_hex(&csv);
        req.csv = csv;
        let err = verify_calculation(&req).unwrap_err();
        assert_eq!(err.category, ErrorCategory::Input);
        assert!(err.message.contains("Non-finite"));
    }

    #[test]
    fn test_verify_calculation_rejects_wrong_warning_rows() {
        let mut req = sample_request();
        req.warning_rows = vec![4];
        let err = verify_calculation(&req).unwrap_err();
        assert_eq!(err.category, ErrorCategory::Policy);
        assert!(err.message.contains("Warning rows mismatch"));
    }

    #[test]
    fn test_verify_calculation_multicolumn_protocol_and_nan_rejection() {
        let csv = "timestamp,asset_id,vibration_rms_mm_s,bearing_temperature_c,rpm,load_percent\n\
                   2026-09-10T08:00:00+05:30,P-12,2.39,71.3,2980,69.1\n\
                   2026-09-10T08:19:40+05:30,P-12,5.6,82.1,2998,74.3\n\
                   2026-09-10T09:19:40+05:30,P-12,7.8,84.2,2986,75.2\n"
            .to_string();
        let source_hash = sha256_hex(&csv);
        let sum_sq = 2.39_f64.powi(2) + 5.6_f64.powi(2) + 7.8_f64.powi(2);
        let mean_sq = sum_sq / 3.0;
        let rms = mean_sq.sqrt();
        let rounded = (rms * 100_000.0).round() / 100_000.0;

        let req = Request {
            version: PROTOCOL_VERSION.to_string(),
            operation: "verify-calculation".to_string(),
            request_id: Some("calc-1".to_string()),
            data: serde_json::json!({
                "csv": csv,
                "source_hash": source_hash,
                "unit": "mm/s",
                "expected_count": 3,
                "expected_sum_squares": sum_sq,
                "expected_mean_square": mean_sq,
                "expected_rms": rms,
                "expected_rounded_rms": rounded,
                "warning_threshold": 4.5,
                "critical_threshold": 7.1,
                "warning_rows": [2, 3],
                "critical_rows": [3]
            }),
        };

        match handle_verify_calculation(&req) {
            Response::Success(ok) => {
                assert_eq!(ok.data["verified"], true);
                assert_eq!(ok.data["sample_count"], 3);
            }
            Response::Error(err) => panic!("unexpected error: {}", err.message),
        }

        // Direct in-memory NaN expected value must also fail closed
        let mut nan_req = sample_request();
        nan_req.expected_sum_squares = f64::NAN;
        assert!(verify_calculation(&nan_req).is_err());
    }

    #[test]
    fn test_verify_calculation_rejects_oversized_csv() {
        let mut req = sample_request();
        req.csv = "a".repeat(crate::MAX_CSV_BYTES + 1);
        let err = verify_calculation(&req).expect_err("oversized CSV must be rejected");
        assert!(
            err.message.contains("exceeds") && err.message.contains("byte limit"),
            "unexpected error message: {}",
            err.message
        );
    }
}
