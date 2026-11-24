//! UTF-8 safe text chunking with configurable character window and overlap.

/// Default target chunk size in Unicode scalar values (~characters).
pub const DEFAULT_CHUNK_SIZE: usize = 800;

/// Default overlap between consecutive chunks in Unicode scalar values.
pub const DEFAULT_CHUNK_OVERLAP: usize = 120;

/// Configuration for sliding-window text chunking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkConfig {
    pub chunk_size: usize,
    pub overlap: usize,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_SIZE,
            overlap: DEFAULT_CHUNK_OVERLAP,
        }
    }
}

/// A single chunk derived from an ingested document, preserving provenance metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
    pub chunk_index: usize,
    pub text: String,
    pub page: Option<u32>,
    pub requires_review: bool,
}

/// Split `text` into overlapping chunks of up to `cfg.chunk_size` characters with
/// `cfg.overlap` character overlap, preserving `page` and `requires_review`.
///
/// Boundaries snap backward to whitespace when available so tags such as `P-101A/B`
/// are not split across chunks when whitespace exists nearby.
pub fn chunk_text(
    text: &str,
    page: Option<u32>,
    requires_review: bool,
    cfg: &ChunkConfig,
) -> Vec<TextChunk> {
    if text.trim().is_empty() {
        return Vec::new();
    }

    let chunk_size = cfg.chunk_size.max(1);
    let overlap = cfg.overlap.min(chunk_size.saturating_sub(1));

    let mut char_offsets: Vec<usize> = text.char_indices().map(|(idx, _)| idx).collect();
    char_offsets.push(text.len());
    let total_chars = char_offsets.len() - 1;

    if total_chars <= chunk_size {
        return vec![TextChunk {
            chunk_index: 0,
            text: text.to_string(),
            page,
            requires_review,
        }];
    }

    let chars: Vec<char> = text.chars().collect();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut chunk_index = 0usize;

    while start < total_chars {
        let mut end = (start + chunk_size).min(total_chars);

        if end < total_chars {
            // Prefer breaking on whitespace within the tail of the window so tokens stay intact.
            let min_end = start + overlap + 1;
            let search_floor = end.saturating_sub(80).max(min_end);
            if search_floor < end {
                if let Some(ws_pos) = (search_floor..=end)
                    .rev()
                    .find(|&idx| idx < total_chars && chars[idx].is_whitespace())
                {
                    if ws_pos > start {
                        end = ws_pos;
                    }
                }
            }
        }

        let slice = text[char_offsets[start]..char_offsets[end]].trim();
        if !slice.is_empty() {
            chunks.push(TextChunk {
                chunk_index,
                text: slice.to_string(),
                page,
                requires_review,
            });
            chunk_index += 1;
        }

        if end >= total_chars {
            break;
        }

        let mut next_start = end.saturating_sub(overlap).max(start + 1);
        // Align next_start to a word boundary if one is right before it (still advancing past `start`).
        let snap_floor = next_start.saturating_sub(24).max(start + 1);
        if next_start > snap_floor && !chars[next_start].is_whitespace() {
            if let Some(ws_pos) = (snap_floor..next_start)
                .rev()
                .find(|&idx| chars[idx].is_whitespace())
            {
                let after_ws = ws_pos + 1;
                if after_ws > start && after_ws < end {
                    next_start = after_ws;
                }
            }
        }

        start = next_start;
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_or_whitespace_produces_no_chunks() {
        let cfg = ChunkConfig::default();
        assert!(chunk_text("", Some(1), false, &cfg).is_empty());
        assert!(chunk_text("   \n\t ", Some(1), true, &cfg).is_empty());
    }

    #[test]
    fn short_text_preserves_metadata() {
        let cfg = ChunkConfig::default();
        let chunks = chunk_text("Pump P-101 nominal.", Some(3), true, &cfg);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].chunk_index, 0);
        assert_eq!(chunks[0].page, Some(3));
        assert!(chunks[0].requires_review);
        assert_eq!(chunks[0].text, "Pump P-101 nominal.");
    }

    #[test]
    fn long_text_chunks_overlap_and_terminate_without_whitespace() {
        let cfg = ChunkConfig {
            chunk_size: 800,
            overlap: 120,
        };
        let solid = "X".repeat(1900);
        let chunks = chunk_text(&solid, Some(2), false, &cfg);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].text.chars().count(), 800);
        assert_eq!(chunks[1].text.chars().count(), 800);
        assert_eq!(chunks[2].text.chars().count(), 540);
        assert!(chunks
            .iter()
            .all(|c| c.page == Some(2) && !c.requires_review));
    }
}
