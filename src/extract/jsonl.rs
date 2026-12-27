//! Streaming bounded-memory JSONL chunker (adapted from xerj-autoindex/src/extract/jsonl.rs, Apache-2.0).

use crate::chunker::Chunk;

const MAX_JSONL_LINE_BYTES: usize = 4 * 1024 * 1024;

pub fn chunk_jsonl(text: &str, max_bytes: usize) -> Vec<Chunk> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut start_line = 1usize;
    let mut end_line = 0usize;

    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let capped = if line.len() > MAX_JSONL_LINE_BYTES {
            &line[..MAX_JSONL_LINE_BYTES]
        } else {
            line
        };
        if !buf.is_empty() && buf.len() + capped.len() + 1 > max_bytes {
            out.push(Chunk {
                text: std::mem::take(&mut buf),
                start_line,
                end_line,
                context: "jsonl_records".to_string(),
                kind: "jsonl".to_string(),
            });
            start_line = line_no;
        }
        if buf.is_empty() {
            start_line = line_no;
        } else {
            buf.push('\n');
        }
        buf.push_str(capped);
        end_line = line_no;
    }
    if !buf.is_empty() {
        out.push(Chunk {
            text: buf,
            start_line,
            end_line,
            context: "jsonl_records".to_string(),
            kind: "jsonl".to_string(),
        });
    }
    out
}
