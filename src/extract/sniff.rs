//! Bounded-prefix content format classifier (clean-room implementation).

const HEAD_LIMIT_BYTES: usize = 4096;
const SAMPLE_LINES: usize = 6;

/// Classify content format using only up to the first 4 KiB (UTF-8 safe).
pub fn sniff_format_head(content: &str) -> &'static str {
    let end = content.floor_char_boundary(content.len().min(HEAD_LIMIT_BYTES));
    let sample = content[..end].trim();
    if sample.is_empty() {
        return "text";
    }
    if sample.starts_with("diff --git ") || sample.starts_with("--- a/") {
        return "diff";
    }
    if starts_with_ascii_ci(sample, "<!doctype html")
        || starts_with_ascii_ci(sample, "<html")
        || starts_with_ascii_ci(sample, "<?xml")
    {
        return "html_xml";
    }
    if is_markdown_heading(sample) {
        return "markdown";
    }

    let lines: Vec<&str> = sample
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(SAMPLE_LINES)
        .collect();

    // Check log prefixes before JSON arrays because `[2026-...]` starts with `[`.
    let log_lines = lines.iter().filter(|l| has_log_prefix(l)).count();
    if log_lines >= 2 || (lines.len() == 1 && log_lines == 1) {
        return "log";
    }

    if lines.len() >= 2 && lines.iter().all(|l| l.starts_with('{') && l.ends_with('}')) {
        return "jsonl";
    }
    if sample.starts_with('{') || is_json_array_start(sample) {
        return "json";
    }

    if has_tabular_delimiter(&lines) {
        return "csv";
    }
    "text"
}

fn starts_with_ascii_ci(haystack: &str, needle: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    hb.len() >= nb.len() && hb[..nb.len()].eq_ignore_ascii_case(nb)
}

fn is_markdown_heading(sample: &str) -> bool {
    sample.starts_with("# ") || sample.starts_with("## ") || sample.starts_with("### ")
}

fn is_json_array_start(sample: &str) -> bool {
    let Some(after) = sample.strip_prefix('[').map(str::trim_start) else {
        return false;
    };
    let Some(&first) = after.as_bytes().first() else {
        return true;
    };
    if matches!(first, b'{' | b'"' | b'[' | b']' | b'-' | b't' | b'f' | b'n') {
        return true;
    }
    first.is_ascii_digit() && !has_log_prefix(sample)
}

fn has_tabular_delimiter(lines: &[&str]) -> bool {
    if lines.len() < 2 {
        return false;
    }
    for delim in [',', '\t', ';', '|'] {
        let first_count = count_byte(lines[0], delim as u8);
        if first_count >= 2
            && lines[1..]
                .iter()
                .all(|l| count_byte(l, delim as u8) == first_count)
        {
            return true;
        }
    }
    false
}

#[inline]
fn count_byte(s: &str, b: u8) -> usize {
    memchr::memchr_iter(b, s.as_bytes()).count()
}

fn has_log_prefix(line: &str) -> bool {
    let body = line.strip_prefix('[').unwrap_or(line).as_bytes();
    if is_iso_date_prefix(body) || is_clock_prefix(body) {
        return true;
    }
    let lead_end = line.floor_char_boundary(line.len().min(24));
    let lead = &line[..lead_end];
    contains_ascii_ci(lead, "[INFO]")
        || contains_ascii_ci(lead, "[WARN]")
        || contains_ascii_ci(lead, "[ERROR]")
        || contains_ascii_ci(lead, "[DEBUG]")
        || starts_with_ascii_ci(lead, "INFO ")
        || starts_with_ascii_ci(lead, "WARN ")
        || starts_with_ascii_ci(lead, "ERROR ")
}

fn is_iso_date_prefix(b: &[u8]) -> bool {
    b.len() >= 10
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
        && matches!(b[4], b'-' | b'/')
}

fn is_clock_prefix(b: &[u8]) -> bool {
    b.len() >= 8
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2] == b':'
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || hb.len() < nb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}
