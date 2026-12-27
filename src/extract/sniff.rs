//! Head-only 4 KB format sniffer (adapted from xerj-autoindex/src/sniff.rs, Apache-2.0).

/// Sniff format from a bounded 4 KB head slice without parsing the entire document.
pub fn sniff_format_head(content: &str) -> &'static str {
    let head_len = content
        .char_indices()
        .take_while(|(idx, _)| *idx < 4096)
        .last()
        .map(|(idx, ch)| idx + ch.len_utf8())
        .unwrap_or(0);
    let head = content[..head_len].trim();
    if head.is_empty() {
        return "text";
    }
    if head.starts_with("diff --git ") || head.starts_with("--- a/") {
        return "diff";
    }
    let lower_prefix: String = head
        .chars()
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    if lower_prefix.starts_with("<!doctype html")
        || lower_prefix.starts_with("<html")
        || lower_prefix.starts_with("<?xml")
    {
        return "html_xml";
    }
    if head.starts_with("# ") || head.starts_with("## ") || head.starts_with("### ") {
        return "markdown";
    }

    let non_empty: Vec<&str> = head
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(6)
        .collect();

    // Check log timestamp/level prefixes BEFORE json (e.g. `[2026-11-21 12:00:00] [INFO] ...` starts with `[`)
    let log_hits = non_empty.iter().filter(|l| looks_like_log_line(l)).count();
    if log_hits >= 2 || (non_empty.len() == 1 && log_hits == 1) {
        return "log";
    }

    // Check JSONL: >= 2 non-empty lines starting with '{'
    if non_empty.len() >= 2
        && non_empty
            .iter()
            .all(|l| l.starts_with('{') && l.ends_with('}'))
    {
        return "jsonl";
    }
    if head.starts_with('{') {
        return "json";
    }
    if let Some(rest) = head.strip_prefix('[') {
        let after = rest
            .trim_start()
            .as_bytes()
            .first()
            .copied()
            .unwrap_or(b']');
        if matches!(after, b'{' | b'"' | b'[' | b']' | b'-' | b't' | b'f' | b'n')
            || (after.is_ascii_digit() && !looks_like_log_line(head))
        {
            return "json";
        }
    }

    // Check CSV/TSV: >= 2 lines with consistent delimiter count >= 2
    if non_empty.len() >= 2 {
        for delim in [',', '\t', ';', '|'] {
            let counts: Vec<usize> = non_empty.iter().map(|l| l.matches(delim).count()).collect();
            if counts[0] >= 2 && counts.iter().all(|&c| c == counts[0]) {
                return "csv";
            }
        }
    }

    "text"
}

fn looks_like_log_line(line: &str) -> bool {
    let s = line.strip_prefix('[').unwrap_or(line);
    let bytes = s.as_bytes();
    if bytes.len() >= 10
        && bytes[0..4].iter().all(|b| b.is_ascii_digit())
        && (bytes[4] == b'-' || bytes[4] == b'/')
    {
        return true;
    }
    if bytes.len() >= 8
        && bytes[0..2].iter().all(|b| b.is_ascii_digit())
        && bytes[2] == b':'
        && bytes[3..5].iter().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    let upper: String = line
        .chars()
        .take(24)
        .collect::<String>()
        .to_ascii_uppercase();
    upper.contains("[INFO]")
        || upper.contains("[WARN]")
        || upper.contains("[ERROR]")
        || upper.contains("[DEBUG]")
        || upper.starts_with("INFO ")
        || upper.starts_with("WARN ")
        || upper.starts_with("ERROR ")
}
