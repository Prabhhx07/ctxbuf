//! Header-repeating tabular (CSV/TSV) chunker (clean-room implementation).

use crate::chunker::Chunk;

/// Split CSV/TSV text into chunks bounded by `max_bytes`, repeating the header row
/// at the top of each chunk so retrieved snippets remain self-describing.
pub fn chunk_csv(text: &str, max_bytes: usize) -> Vec<Chunk> {
    let mut lines = text.lines();
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let context = format!("csv: {header}");
    let mut chunks = Vec::new();
    let mut buf = String::from(header);
    let mut start_line = 1usize;
    let mut end_line = 1usize;

    for (offset, row) in lines.enumerate() {
        let line_no = offset + 2;
        if buf.len() + 1 + row.len() > max_bytes && end_line > start_line {
            chunks.push(Chunk {
                text: std::mem::take(&mut buf),
                start_line,
                end_line,
                context: context.clone(),
                kind: "csv".to_owned(),
            });
            buf.push_str(header);
            start_line = line_no;
        }
        buf.push('\n');
        buf.push_str(row);
        end_line = line_no;
    }

    chunks.push(Chunk {
        text: buf,
        start_line,
        end_line,
        context,
        kind: "csv".to_owned(),
    });
    chunks
}
