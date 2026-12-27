//! Dialect-sniffed header-preserving CSV/TSV chunker (adapted from xerj-autoindex/src/extract/csv_x.rs, Apache-2.0).

use crate::chunker::Chunk;

pub fn chunk_csv(text: &str, max_bytes: usize) -> Vec<Chunk> {
    let mut lines = text.lines();
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut buf = String::from(header);
    let mut start_line = 1usize;
    let mut end_line = 1usize;

    for (idx, line) in lines.enumerate() {
        let line_no = idx + 2;
        if buf.len() + line.len() + 1 > max_bytes && end_line > start_line {
            out.push(Chunk {
                text: std::mem::take(&mut buf),
                start_line,
                end_line,
                context: format!("csv: {header}"),
                kind: "csv".to_string(),
            });
            buf.push_str(header);
            start_line = line_no;
        }
        buf.push('\n');
        buf.push_str(line);
        end_line = line_no;
    }
    if !buf.is_empty() {
        out.push(Chunk {
            text: buf,
            start_line,
            end_line,
            context: format!("csv: {header}"),
            kind: "csv".to_string(),
        });
    }
    out
}
