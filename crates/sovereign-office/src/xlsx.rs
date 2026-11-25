use crate::artifact_from_file;
use rust_xlsxwriter::{Chart, ChartType, Format, Workbook};
use serde_json::Value;
use sovereign_types::{Artifact, ArtifactKind, Result, SovereignError, XlsxSpec};
use std::path::Path;

pub(crate) fn write_xlsx_impl(spec: &XlsxSpec, out: &Path) -> Result<Artifact> {
    if spec.sheet_name.trim().is_empty() {
        return Err(SovereignError::InvalidInput(
            "XlsxSpec.sheet_name must not be empty".into(),
        ));
    }

    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                SovereignError::Io(format!(
                    "failed to create parent directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }
    }

    let mut workbook = Workbook::new();
    let worksheet = workbook.add_worksheet();
    worksheet
        .set_name(&spec.sheet_name)
        .map_err(|e| SovereignError::InvalidInput(format!("invalid sheet name: {e}")))?;

    let bold = Format::new().set_bold();
    for (col_idx, header) in spec.headers.iter().enumerate() {
        let col = u16::try_from(col_idx)
            .map_err(|_| SovereignError::InvalidInput("too many header columns for xlsx".into()))?;
        worksheet
            .write_with_format(0, col, header, &bold)
            .map_err(|e| SovereignError::Internal(format!("failed writing header: {e}")))?;
    }

    for (row_idx, row) in spec.rows.iter().enumerate() {
        let r = u32::try_from(row_idx + 1)
            .map_err(|_| SovereignError::InvalidInput("too many rows for xlsx".into()))?;
        for (col_idx, cell) in row.iter().enumerate() {
            let c = u16::try_from(col_idx).map_err(|_| {
                SovereignError::InvalidInput("too many columns in row for xlsx".into())
            })?;
            write_cell(worksheet, r, c, cell)?;
        }
    }

    if let Some(chart_spec) = &spec.chart {
        if chart_spec.series.is_empty() {
            return Err(SovereignError::InvalidInput(
                "XlsxChartSpec.series must not be empty when chart is specified".into(),
            ));
        }
        let chart_type = match chart_spec.chart_type.trim().to_ascii_lowercase().as_str() {
            "line" => ChartType::Line,
            "bar" => ChartType::Bar,
            "column" => ChartType::Column,
            other => {
                return Err(SovereignError::InvalidInput(format!(
                    "unsupported chart_type '{other}' (expected 'line', 'bar', or 'column')"
                )));
            }
        };

        let mut chart = Chart::new(chart_type);
        chart.title().set_name(&chart_spec.title);
        chart.x_axis().set_name(&chart_spec.x_axis);
        chart.y_axis().set_name(&chart_spec.y_axis);

        let first_row: u32 = 1;
        let last_row: u32 = spec.rows.len().max(1) as u32;
        let sheet = spec.sheet_name.as_str();

        for series in &chart_spec.series {
            chart
                .add_series()
                .set_name(&series.name)
                .set_categories((
                    sheet,
                    first_row,
                    series.category_col,
                    last_row,
                    series.category_col,
                ))
                .set_values((
                    sheet,
                    first_row,
                    series.value_col,
                    last_row,
                    series.value_col,
                ));
        }

        let chart_col = u16::try_from(spec.headers.len().saturating_add(1)).unwrap_or(5);
        worksheet
            .insert_chart(1, chart_col.max(1), &chart)
            .map_err(|e| SovereignError::Internal(format!("failed inserting chart: {e}")))?;
    }

    workbook
        .save(out)
        .map_err(|e| SovereignError::Io(format!("failed saving xlsx '{}': {e}", out.display())))?;

    crate::validate_ooxml(out)?;
    artifact_from_file(ArtifactKind::Xlsx, out)
}

fn write_cell(
    worksheet: &mut rust_xlsxwriter::Worksheet,
    row: u32,
    col: u16,
    cell: &Value,
) -> Result<()> {
    match cell {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                worksheet.write(row, col, f).map_err(|e| {
                    SovereignError::Internal(format!("xlsx number write failed: {e}"))
                })?;
            } else {
                worksheet
                    .write(row, col, n.to_string())
                    .map_err(|e| SovereignError::Internal(format!("xlsx write failed: {e}")))?;
            }
        }
        Value::Bool(b) => {
            worksheet
                .write(row, col, *b)
                .map_err(|e| SovereignError::Internal(format!("xlsx bool write failed: {e}")))?;
        }
        Value::String(s) => {
            worksheet
                .write(row, col, s.as_str())
                .map_err(|e| SovereignError::Internal(format!("xlsx string write failed: {e}")))?;
        }
        Value::Null => {
            worksheet
                .write(row, col, "")
                .map_err(|e| SovereignError::Internal(format!("xlsx null write failed: {e}")))?;
        }
        Value::Array(_) | Value::Object(_) => {
            worksheet
                .write(row, col, cell.to_string())
                .map_err(|e| SovereignError::Internal(format!("xlsx json write failed: {e}")))?;
        }
    }
    Ok(())
}
