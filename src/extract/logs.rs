//! Single-pass multiline log record chunker (clean-room implementation).

use crate::chunker::Chunk;

/// Group log lines with their continuation lines (indented frames, `at `, `Caused by:`)
/// and pack complete records into chunks bounded by `max_bytes`.
pub fn chunk_logs(text: &str, max_bytes: usize) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut chunk_buf = String::new();
    let mut chunk_start = 0usize;
    let mut chunk_end = 0usize;

    let mut rec_buf = String::new();
    let mut rec_start = 1usize;
    let mut rec_end = 0usize;

    let flush_record = |rec_buf: &mut String,
                        rec_start: usize,
                        rec_end: usize,
                        chunk_buf: &mut String,
                        chunk_start: &mut usize,
                        chunk_end: &mut usize,
                        chunks: &mut Vec<Chunk>| {
        if rec_buf.is_empty() {
            return;
        }
        if !chunk_buf.is_empty() && chunk_buf.len() + 1 + rec_buf.len() > max_bytes {
            chunks.push(Chunk {
                text: std::mem::take(chunk_buf),
                start_line: *chunk_start,
                end_line: *chunk_end,
                context: "log_entries".to_owned(),
                kind: "log".to_owned(),
            });
        }
        if chunk_buf.is_empty() {
            *chunk_start = rec_start;
        } else {
            chunk_buf.push('\n');
        }
        chunk_buf.push_str(rec_buf);
        *chunk_end = rec_end;
        rec_buf.clear();
    };

    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if starts_new_record(line) && !rec_buf.is_empty() {
            flush_record(
                &mut rec_buf,
                rec_start,
                rec_end,
                &mut chunk_buf,
                &mut chunk_start,
                &mut chunk_end,
                &mut chunks,
            );
            rec_start = line_no;
        }
        if rec_buf.is_empty() {
            rec_start = line_no;
        } else {
            rec_buf.push('\n');
        }
        rec_buf.push_str(line);
        rec_end = line_no;
    }

    flush_record(
        &mut rec_buf,
        rec_start,
        rec_end,
        &mut chunk_buf,
        &mut chunk_start,
        &mut chunk_end,
        &mut chunks,
    );
    if !chunk_buf.is_empty() {
        chunks.push(Chunk {
            text: chunk_buf,
            start_line: chunk_start,
            end_line: chunk_end,
            context: "log_entries".to_owned(),
            kind: "log".to_owned(),
        });
    }
    chunks
}

fn starts_new_record(line: &str) -> bool {
    if line.starts_with([' ', '\t']) {
        return false;
    }
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with("at ") || trimmed.starts_with("Caused by:") {
        return false;
    }
    let b = trimmed.as_bytes();
    if b.len() >= 8 && b[0..4].iter().all(u8::is_ascii_digit) && matches!(b[4], b'-' | b'/') {
        return true;
    }
    trimmed.starts_with('[')
        || trimmed.starts_with("INFO ")
        || trimmed.starts_with("WARN ")
        || trimmed.starts_with("ERROR ")
        || trimmed.starts_with("DEBUG ")
}
