use serde_json::Value;
use std::path::Path;

/// Slice `s` at a valid UTF-8 character boundary at or below `max_bytes`.
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Format an integer with US comma thousands separators (matching JS `.toLocaleString("en-US")`).
pub fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let len = s.len();
    if len <= 3 {
        return s;
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Format a byte count into fixed-decimal human-readable string (`lib/markdown.js` parity).
/// - `< 1024`: `"{n} B"`
/// - `< 1 MB`: `"{kb:.1} KB"`
/// - `>= 1 MB`: `"{mb:.2} MB"`
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{:.1} KB", (bytes as f64) / 1024.0);
    }
    format!("{:.2} MB", (bytes as f64) / (1024.0 * 1024.0))
}

/// Format a JSON value representing bytes into human-readable string, returning `"0 B"` for
/// negative, non-finite, or non-numeric inputs (matching JS `formatBytes`).
pub fn format_bytes_value(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return "0 B".to_string();
    };
    let Some(num) = v.as_f64() else {
        return "0 B".to_string();
    };
    if !num.is_finite() || num < 0.0 {
        return "0 B".to_string();
    }
    if num < 1024.0 {
        if num.fract() == 0.0 {
            return format!("{} B", num as u64);
        }
        return format!("{num} B");
    }
    if num < 1024.0 * 1024.0 {
        return format!("{:.1} KB", num / 1024.0);
    }
    format!("{:.2} MB", num / (1024.0 * 1024.0))
}

/// Format bytes cleanly without `.0` on exact KB/MB multiples (`hooks/pre-tool-use.js` parity).
pub fn format_bytes_compact(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        if bytes.is_multiple_of(1024) {
            return format!("{} KB", bytes / 1024);
        }
        return format!("{:.1} KB", (bytes as f64) / 1024.0);
    }
    if bytes.is_multiple_of(1024 * 1024) {
        return format!("{} MB", bytes / (1024 * 1024));
    }
    format!("{:.2} MB", (bytes as f64) / (1024.0 * 1024.0))
}

/// Find the longest consecutive backtick run in a string.
fn max_backtick_run(s: &str) -> usize {
    let mut max_run = 0;
    let mut current_run = 0;
    for b in s.bytes() {
        if b == b'`' {
            current_run += 1;
            if current_run > max_run {
                max_run = current_run;
            }
        } else {
            current_run = 0;
        }
    }
    max_run
}

/// Compute a Markdown backtick fence longer than any consecutive backtick run in `text`.
pub fn make_fence(text: &str) -> String {
    let max_run = max_backtick_run(text);
    "`".repeat(3usize.max(max_run + 1))
}

/// Wrap a single-line string in a CommonMark-safe inline Markdown code span.
pub fn inline_code(text: &str) -> String {
    let normalized = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
    let max_run = max_backtick_run(&normalized);
    let fence = "`".repeat(max_run + 1);
    let needs_padding = !normalized.is_empty()
        && (normalized.starts_with('`')
            || normalized.ends_with('`')
            || (normalized.starts_with(' ')
                && normalized.ends_with(' ')
                && !normalized.trim().is_empty()));
    if needs_padding {
        format!("{fence} {normalized} {fence}")
    } else {
        format!("{fence}{normalized}{fence}")
    }
}

/// Wrap content in a safe dynamically-fenced Markdown code block.
pub fn fenced_block(content: &str, lang: &str) -> String {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let body = normalized.strip_suffix('\n').unwrap_or(&normalized);
    let fence = make_fence(body);
    format!("{fence}{lang}\n{body}\n{fence}")
}

/// Infer a Markdown code fence language identifier from a file path.
pub fn infer_fence_lang(file_path: &str) -> &'static str {
    if file_path.is_empty() {
        return "text";
    }
    let ext = Path::new(file_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()));

    match ext.as_deref() {
        Some(".js" | ".mjs" | ".cjs") => "javascript",
        Some(".jsx") => "jsx",
        Some(".ts") => "typescript",
        Some(".tsx") => "tsx",
        Some(".py") => "python",
        Some(".ps1" | ".psm1") => "powershell",
        Some(".sh" | ".bash" | ".zsh") => "bash",
        Some(".json" | ".jsonc" | ".jsonl") => "json",
        Some(".md" | ".markdown") => "markdown",
        Some(".yaml" | ".yml") => "yaml",
        Some(".toml") => "toml",
        Some(".sql") => "sql",
        Some(".cs") => "csharp",
        Some(".rs") => "rust",
        Some(".go") => "go",
        Some(".java") => "java",
        Some(".c" | ".h") => "c",
        Some(".cpp" | ".hpp") => "cpp",
        Some(".html" | ".htm") => "html",
        Some(".xml" | ".svg") => "xml",
        Some(".css") => "css",
        Some(".scss") => "scss",
        Some(".log" | ".txt") => "text",
        _ => "text",
    }
}

/// Escape pipe characters and newlines for Markdown table cells.
pub fn escape_md_cell(value: Option<&Value>) -> String {
    let Some(val) = value else {
        return "—".to_string();
    };
    let s = match val {
        Value::Null => return "—".to_string(),
        Value::String(s) => {
            if s.is_empty() {
                return "—".to_string();
            }
            s.clone()
        }
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    };
    s.replace('|', "\\|")
        .replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
}
