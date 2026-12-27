//! Template-elected multiline log chunker (adapted from xerj-autoindex/src/extract/logs.rs, Apache-2.0).

use crate::chunker::Chunk;

/// Chunk log content while keeping multi-line stack traces attached to their parent log entry.
pub fn chunk_logs(text: &str, max_bytes: usize) -> Vec<Chunk> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }

    let mut entries: Vec<(usize, usize, String)> = Vec::new();
    let mut cur_start = 1usize;
    let mut cur_buf = String::new();

    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let is_new_record = is_log_record_start(line);
        if is_new_record && !cur_buf.is_empty() {
            entries.push((cur_start, line_no - 1, std::mem::take(&mut cur_buf)));
            cur_start = line_no;
        }
        if !cur_buf.is_empty() {
            cur_buf.push('\n');
        }
        cur_buf.push_str(line);
    }
    if !cur_buf.is_empty() {
        entries.push((cur_start, lines.len(), cur_buf));
    }

    let mut out = Vec::new();
    let mut chunk_buf = String::new();
    let mut chunk_start = 0usize;
    let mut chunk_end = 0usize;

    for (s, e, entry) in entries {
        if !chunk_buf.is_empty() && chunk_buf.len() + entry.len() + 1 > max_bytes {
            out.push(Chunk {
                text: std::mem::take(&mut chunk_buf),
                start_line: chunk_start,
                end_line: chunk_end,
                context: "log_entries".to_string(),
                kind: "log".to_string(),
            });
        }
        if chunk_buf.is_empty() {
            chunk_start = s;
        } else {
            chunk_buf.push('\n');
        }
        chunk_buf.push_str(&entry);
        chunk_end = e;
    }
    if !chunk_buf.is_empty() {
        out.push(Chunk {
            text: chunk_buf,
            start_line: chunk_start,
            end_line: chunk_end,
            context: "log_entries".to_string(),
            kind: "log".to_string(),
        });
    }
    out
}

fn is_log_record_start(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return false;
    }
    // Continuation lines (indented, stack frames, Caused by) stay attached to parent.
    if line.starts_with(' ')
        || line.starts_with('\t')
        || trimmed.starts_with("at ")
        || trimmed.starts_with("Caused by:")
    {
        return false;
    }
    let b = trimmed.as_bytes();
    if b.len() >= 8 && b[0..4].iter().all(|c| c.is_ascii_digit()) && (b[4] == b'-' || b[4] == b'/')
    {
        return true;
    }
    trimmed.starts_with('[')
        || trimmed.starts_with("INFO ")
        || trimmed.starts_with("WARN ")
        || trimmed.starts_with("ERROR ")
        || trimmed.starts_with("DEBUG ")
}
