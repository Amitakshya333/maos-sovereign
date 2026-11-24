//! PDFium text/raster + oar-ocr PP-OCRv5 + VLM tiled P&ID ingestion pipeline.
//! INGEST implements I2 in this crate.

pub fn ingest_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
