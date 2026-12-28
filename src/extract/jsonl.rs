//! UTF-8-safe bounded JSONL line packer (clean-room implementation).

use crate::chunker::Chunk;

const MAX_RECORD_BYTES: usize = 4 * 1024 * 1024;

/// Pack newline-delimited JSON records into chunks up to `max_bytes`,
/// clamping any pathological single line at a valid UTF-8 char boundary.
pub fn chunk_jsonl(text: &str, max_bytes: usize) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut buf = String::new();
    let mut first_line = 1usize;
    let mut last_line = 0usize;

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = if raw_line.len() > MAX_RECORD_BYTES {
            let cut = raw_line.floor_char_boundary(MAX_RECORD_BYTES);
            &raw_line[..cut]
        } else {
            raw_line
        };

        if !buf.is_empty() && buf.len() + 1 + line.len() > max_bytes {
            chunks.push(Chunk {
                text: std::mem::take(&mut buf),
                start_line: first_line,
                end_line: last_line,
                context: "jsonl_records".to_owned(),
                kind: "jsonl".to_owned(),
            });
            first_line = line_no;
        }
        if buf.is_empty() {
            first_line = line_no;
        } else {
            buf.push('\n');
        }
        buf.push_str(line);
        last_line = line_no;
    }

    if !buf.is_empty() {
        chunks.push(Chunk {
            text: buf,
            start_line: first_line,
            end_line: last_line,
            context: "jsonl_records".to_owned(),
            kind: "jsonl".to_owned(),
        });
    }
    chunks
}
