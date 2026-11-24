use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("assets/templates"));
    sovereign_office::templates::write_base_templates(&out_dir)?;
    sovereign_office::validate_ooxml(&out_dir.join("base.docx"))?;
    sovereign_office::validate_ooxml(&out_dir.join("base.pptx"))?;
    println!(
        "Generated and validated base.docx and base.pptx in {}",
        out_dir.display()
    );
    Ok(())
}
