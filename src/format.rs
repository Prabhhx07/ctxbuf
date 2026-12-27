use crate::markdown::{
    escape_md_cell, fenced_block, format_bytes_value, format_with_commas, infer_fence_lang,
    inline_code,
};
use serde_json::Value;
use std::borrow::Cow;
use std::io::IsTerminal;

pub const KNOWN_TOOLS: &[&str] = &[
    "ctx_execute",
    "ctx_batch",
    "ctx_search",
    "ctx_resume",
    "ctx_stats",
    "ctx_doctor",
    "ctx_purge",
];

/// Decide whether ANSI color escapes may be emitted.
///
/// Color is enabled only when stdout is a terminal and `NO_COLOR` is not
/// set to a non-empty value. Per <https://no-color.org/>, the mere presence
/// of `NO_COLOR` (regardless of its value, e.g. `NO_COLOR=1` or
/// `NO_COLOR=0`) disables color; an empty value does not.
///
/// This is the pure, testable core of [`color_enabled`]: callers pass the
/// environment value and TTY state explicitly instead of the helper reading
/// process-global state.
pub fn color_enabled_for(no_color: Option<&str>, stdout_is_tty: bool) -> bool {
    stdout_is_tty && no_color.is_none_or(str::is_empty)
}

/// Whether ANSI color escapes may be emitted to stdout in this process.
///
/// Returns `false` when `NO_COLOR` is set to a non-empty value or when
/// stdout is not a TTY (piped, redirected to a file, or an MCP stdio pipe).
pub fn color_enabled() -> bool {
    // `to_string_lossy` keeps a non-UTF-8 `NO_COLOR` non-empty, so it still
    // counts as set.
    let no_color = std::env::var_os("NO_COLOR").map(|value| value.to_string_lossy().into_owned());
    color_enabled_for(no_color.as_deref(), std::io::stdout().is_terminal())
}

/// Remove ANSI escape sequences from `text`, preserving all other content.
///
/// Handles CSI sequences (`ESC [ ... final`, e.g. colors and cursor
/// movement), OSC sequences (`ESC ] ... BEL` or `ESC ] ... ESC \`, e.g.
/// hyperlinks and window titles), character-set sequences (`ESC ( B`), and
/// other two-character escape sequences. A lone or unterminated escape at
/// the end of the input is dropped. Text without escapes is returned
/// borrowed, without allocating.
pub fn strip_ansi_codes(text: &str) -> Cow<'_, str> {
    if !text.contains('\u{1b}') {
        return Cow::Borrowed(text);
    }

    let mut stripped = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            stripped.push(ch);
            continue;
        }
        match chars.next() {
            // CSI: parameter/intermediate bytes (0x20..=0x3f), then a final
            // byte (0x40..=0x7e).
            Some('[') => {
                while chars
                    .peek()
                    .is_some_and(|next| ('\u{20}'..='\u{3f}').contains(next))
                {
                    chars.next();
                }
                if chars
                    .peek()
                    .is_some_and(|next| ('\u{40}'..='\u{7e}').contains(next))
                {
                    chars.next();
                }
            }
            // OSC: terminated by BEL or by ST (`ESC \`); an unterminated
            // sequence runs to the end of the input.
            Some(']') => {
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            // nF sequences (e.g. character-set selection `ESC ( B`):
            // intermediate bytes (0x20..=0x2f), then a final byte
            // (0x30..=0x7e).
            Some(next) if ('\u{20}'..='\u{2f}').contains(&next) => {
                while chars
                    .peek()
                    .is_some_and(|next| ('\u{20}'..='\u{2f}').contains(next))
                {
                    chars.next();
                }
                if chars
                    .peek()
                    .is_some_and(|next| ('\u{30}'..='\u{7e}').contains(next))
                {
                    chars.next();
                }
            }
            // Any other escape is a two-character sequence whose second
            // character has already been consumed; a trailing lone ESC
            // consumes nothing.
            Some(_) | None => {}
        }
    }
    Cow::Owned(stripped)
}

/// Apply the color policy to `text`: return it unchanged when color is
/// enabled, otherwise strip any ANSI escape sequences it contains.
pub fn apply_color_policy(text: &str, enabled: bool) -> Cow<'_, str> {
    if enabled {
        Cow::Borrowed(text)
    } else {
        strip_ansi_codes(text)
    }
}

fn is_truncation_notice(candidate: &str) -> bool {
    !candidate.contains('\n')
        && !candidate.contains('\r')
        && candidate.starts_with("... [")
        && candidate.ends_with(']')
        && candidate.contains("truncated")
        && candidate.contains("ctx_search(")
}

fn split_truncation_notice(text: &str) -> (String, Option<String>) {
    if text.is_empty() {
        return (String::new(), None);
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let marker = "\n\n... [";
    if let Some(idx) = normalized.rfind(marker)
        && normalized.ends_with(']')
    {
        let candidate = normalized[idx + 2..].trim();
        if is_truncation_notice(candidate) {
            return (normalized[..idx].to_string(), Some(candidate.to_string()));
        }
    }
    if !normalized.contains('\n') && is_truncation_notice(&normalized) {
        return (String::new(), Some(normalized));
    }
    (normalized, None)
}

fn render_output_section(raw_output: &str, lang: &str) -> String {
    let (body, notice) = split_truncation_notice(raw_output);
    let mut parts = Vec::new();
    if !body.is_empty() {
        parts.push(fenced_block(&body, lang));
    } else if notice.is_none() {
        parts.push("_No output._".to_string());
    }
    if let Some(n) = notice {
        parts.push(format!("> **Note:** {n}"));
    }
    parts.join("\n\n")
}

fn str_or(val: Option<&Value>, default: &str) -> String {
    match val {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => default.to_string(),
    }
}

fn opt_str(val: Option<&Value>) -> Option<&str> {
    match val {
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

fn num_display(val: Option<&Value>, default: &str) -> String {
    match val {
        Some(Value::Number(n)) => n.to_string(),
        _ => default.to_string(),
    }
}

fn u64_or(val: Option<&Value>, default: u64) -> u64 {
    match val {
        Some(v) => v
            .as_u64()
            .or_else(|| {
                v.as_f64()
                    .map(|f| if f >= 0.0 { f as u64 } else { default })
            })
            .unwrap_or(default),
        None => default,
    }
}

fn bool_or(val: Option<&Value>, default: bool) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => default,
    }
}

fn format_execute(result: &Value) -> String {
    let ok = bool_or(result.get("ok"), false);
    let exit_str = match result.get("exitCode") {
        Some(Value::Number(n)) => n.to_string(),
        _ => "n/a".to_string(),
    };
    let status_str = format!("{} (exit {})", if ok { "OK" } else { "FAILED" }, exit_str);
    let mut lines = vec![
        "## ctx_execute".to_string(),
        String::new(),
        format!("- **Status:** {status_str}"),
        format!(
            "- **Language:** {}",
            str_or(result.get("language"), "unknown")
        ),
        format!(
            "- **Elapsed:** {} ms",
            num_display(result.get("elapsedMs"), "0")
        ),
    ];
    if let Some(intent) = opt_str(result.get("intent")) {
        lines.push(format!("- **Intent:** {intent}"));
    }
    let path_str = match opt_str(result.get("path")) {
        Some(p) => inline_code(p),
        None => "_none_".to_string(),
    };
    lines.push(format!("- **Indexed Path:** {path_str}"));
    lines.push(format!(
        "- **Payload:** {} raw -> {} returned",
        format_bytes_value(result.get("rawBytes")),
        format_bytes_value(result.get("returnedBytes"))
    ));
    lines.push(String::new());
    lines.push("### Output".to_string());
    lines.push(String::new());
    let output = result.get("output").and_then(|v| v.as_str()).unwrap_or("");
    lines.push(render_output_section(output, "text"));
    lines.join("\n")
}

fn format_batch(result: &Value) -> String {
    let path_str = match opt_str(result.get("path")) {
        Some(p) => inline_code(p),
        None => "_none_".to_string(),
    };
    let content = result.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let lines = vec![
        "## ctx_batch".to_string(),
        String::new(),
        format!(
            "- **Commands Run:** {}",
            num_display(result.get("commandsRun"), "0")
        ),
        format!("- **Indexed Path:** {path_str}"),
        format!(
            "- **Payload:** {} raw -> {} returned",
            format_bytes_value(result.get("rawBytes")),
            format_bytes_value(result.get("returnedBytes"))
        ),
        String::new(),
        "### Output".to_string(),
        String::new(),
        render_output_section(content, "text"),
    ];
    lines.join("\n")
}

fn format_search(result: &Value) -> String {
    let query_text = match result.get("queries") {
        Some(Value::Array(arr)) if !arr.is_empty() => arr
            .iter()
            .map(|q| match q {
                Value::String(s) => inline_code(s),
                other => inline_code(&other.to_string()),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Some(Value::String(s)) if !s.is_empty() => inline_code(s),
        _ => "_none_".to_string(),
    };
    let scope_text = match opt_str(result.get("path")) {
        Some(p) => inline_code(p),
        None => "session".to_string(),
    };
    let is_reverse = bool_or(result.get("reverse"), false);
    let order_text = if is_reverse {
        "reverse (tail-first)"
    } else {
        "relevance"
    };

    let mut lines = vec![
        "## ctx_search".to_string(),
        String::new(),
        format!("- **Queries:** {query_text}"),
        format!("- **Scope / Path:** {scope_text}"),
        format!("- **Order:** {order_text} (`reverse: {is_reverse}`)"),
        format!(
            "- **Matches:** {} of {} (offset {})",
            num_display(result.get("returned"), "0"),
            num_display(result.get("totalMatches"), "0"),
            num_display(result.get("offset"), "0")
        ),
    ];

    let hits = match result.get("hits") {
        Some(Value::Array(arr)) => arr.as_slice(),
        _ => &[],
    };
    if hits.is_empty() {
        lines.push(String::new());
        lines.push("_No matching results found._".to_string());
        if let Some(paths) = result.get("closestPaths").and_then(|v| v.as_array())
            && !paths.is_empty()
        {
            let joined: Vec<String> = paths
                .iter()
                .filter_map(|p| p.as_str())
                .map(inline_code)
                .collect();
            if !joined.is_empty() {
                lines.push(format!(
                    "- **Closest indexed paths:** {}",
                    joined.join(", ")
                ));
            }
        }
        if let Some(palace) = result.get("palaceHints").and_then(|v| v.as_array())
            && !palace.is_empty()
        {
            lines.push(String::new());
            lines.push(
                "### L2 Palace Memory Hints (use `palace_get_drawer` for full text)".to_string(),
            );
            for h in palace {
                let id = str_or(h.get("id"), "");
                let wing = str_or(h.get("wing"), "");
                let room = str_or(h.get("room"), "");
                let snip = str_or(h.get("snippet"), "").replace('\n', " ");
                lines.push(format!(
                    "- {} (`{}/{}`): {}",
                    inline_code(&id),
                    wing,
                    room,
                    snip
                ));
            }
        }
        return lines.join("\n");
    }

    for (i, hit) in hits.iter().enumerate() {
        let hit_path = str_or(hit.get("path"), "unknown");
        let start_line = num_display(hit.get("startLine"), "1");
        let end_line = num_display(hit.get("endLine"), "1");
        let ord = num_display(hit.get("ord"), "0");
        let ctx = opt_str(hit.get("context"))
            .or_else(|| opt_str(hit.get("title")))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| hit_path.clone());
        let score = num_display(hit.get("rrfScore"), "0");
        let matches = num_display(hit.get("matches"), "0");
        let snippet = hit.get("snippet").and_then(|v| v.as_str()).unwrap_or("");

        lines.push(String::new());
        lines.push(format!(
            "### {}. {} (lines {}-{}, ord {})",
            i + 1,
            inline_code(&hit_path),
            start_line,
            end_line,
            ord
        ));
        lines.push(String::new());
        lines.push(format!(
            "- **Context:** {} | **RRF Score:** {} | **Matches:** {}",
            inline_code(&ctx),
            score,
            matches
        ));
        lines.push(String::new());
        if snippet.is_empty() {
            lines.push("_Empty snippet._".to_string());
        } else {
            lines.push(fenced_block(snippet, infer_fence_lang(&hit_path)));
        }
    }

    lines.join("\n")
}

fn format_resume_event(ev: &Value) -> String {
    let sandbox_bytes = u64_or(ev.get("sandbox_bytes"), 0);
    let bytes = u64_or(ev.get("bytes"), 0);
    let returned_bytes = u64_or(ev.get("returned_bytes"), 0);
    let raw_bytes = sandbox_bytes.max(bytes).max(returned_bytes);

    let ok = bool_or(ev.get("ok"), false);
    let exit_suffix = match ev.get("exit_code") {
        Some(Value::Number(n)) => format!(" (exit {n})"),
        _ => String::new(),
    };

    let mut lines = vec![
        "## ctx_resume".to_string(),
        String::new(),
        format!("### Event #{}", num_display(ev.get("seq"), "n/a")),
        String::new(),
        format!("- **Tool:** {}", str_or(ev.get("tool"), "unknown")),
        format!("- **Kind:** {}", str_or(ev.get("kind"), "unknown")),
        format!("- **Key:** {}", str_or(ev.get("key"), "—")),
        format!(
            "- **Path:** {}",
            match opt_str(ev.get("path")) {
                Some(p) => inline_code(p),
                None => "_none_".to_string(),
            }
        ),
        format!("- **Agent:** {}", str_or(ev.get("agent"), "unknown")),
        format!(
            "- **Status:** {}{}",
            if ok { "OK" } else { "FAILED" },
            exit_suffix
        ),
        format!(
            "- **Bytes:** {} raw -> {} returned",
            format_bytes_value(Some(&Value::from(raw_bytes))),
            format_bytes_value(Some(&Value::from(returned_bytes)))
        ),
        format!(
            "- **Created At:** {}",
            str_or(ev.get("created_at"), "unknown")
        ),
    ];

    if let Some(body) = opt_str(ev.get("body")) {
        lines.push(String::new());
        lines.push("### Body".to_string());
        lines.push(String::new());
        lines.push(fenced_block(body, "text"));
    }

    lines.join("\n")
}

fn format_resume(result: &Value) -> String {
    if let Some(ev) = result.get("event")
        && !ev.is_null()
    {
        return format_resume_event(ev);
    }

    let mut lines = vec![
        "## ctx_resume".to_string(),
        String::new(),
        format!(
            "- **Session:** {}",
            inline_code(&str_or(result.get("sessionId"), "default"))
        ),
    ];

    if let Some(scope) = opt_str(result.get("scope"))
        && scope != "session"
    {
        lines.push(format!("- **Scope:** `{scope}`"));
    }

    if let Some(st) = result.get("stats").filter(|v| v.is_object()) {
        lines.push(format!(
            "- **Stats:** {} calls | {} saved ({}) | ~{} tokens saved",
            num_display(st.get("calls"), "0"),
            str_or(st.get("savedBytes"), "0 B"),
            str_or(st.get("savingsPercent"), "0%"),
            num_display(st.get("tokensSaved"), "0")
        ));
    }

    if let Some(cp) = result.get("checkpoint").filter(|v| v.is_object()) {
        lines.push(String::new());
        lines.push("### Worktree Checkpoint".to_string());
        lines.push(String::new());
        lines.push(format!(
            "- **Status:** {}",
            str_or(cp.get("status"), "in_progress")
        ));
        lines.push(format!("- **Goal:** {}", str_or(cp.get("goal"), "—")));
        lines.push(format!(
            "- **Next Step:** {}",
            str_or(cp.get("next_step"), "—")
        ));
        if let Some(updated_at) = opt_str(cp.get("updated_at")) {
            lines.push(format!("- **Updated At:** {updated_at}"));
        }
        if let Some(Value::Array(completed)) = cp.get("completed")
            && !completed.is_empty()
        {
            let items: Vec<String> = completed
                .iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect();
            if !items.is_empty() {
                lines.push(format!("- **Completed:** {}", items.join("; ")));
            }
        }
        if let Some(Value::Array(files)) = cp.get("files")
            && !files.is_empty()
        {
            let items: Vec<String> = files
                .iter()
                .filter_map(|v| v.as_str().map(inline_code))
                .collect();
            if !items.is_empty() {
                lines.push(format!("- **Files:** {}", items.join(", ")));
            }
        }
        if let Some(notes) = opt_str(cp.get("notes")) {
            lines.push(format!("- **Notes:** {notes}"));
        }
    }

    let sources = match result.get("recentSources") {
        Some(Value::Array(arr)) => arr.as_slice(),
        _ => &[],
    };
    lines.push(String::new());
    lines.push("### Recent Sources".to_string());
    lines.push(String::new());
    if sources.is_empty() {
        lines.push("_No recent sources._".to_string());
    } else {
        lines.push("| Source | Kind | Size | Chunks | Created |".to_string());
        lines.push("| :--- | :--- | ---: | ---: | :--- |".to_string());
        for src in sources {
            let target_val = src
                .get("path")
                .filter(|v| !v.is_null() && v.as_str() != Some(""))
                .or_else(|| {
                    src.get("label")
                        .filter(|v| !v.is_null() && v.as_str() != Some(""))
                })
                .or_else(|| {
                    src.get("id")
                        .filter(|v| !v.is_null() && v.as_str() != Some(""))
                });
            let size_val = Value::from(u64_or(src.get("bytes_total"), 0));
            lines.push(format!(
                "| {} | {} | {} | {} | {} |",
                escape_md_cell(target_val),
                escape_md_cell(src.get("kind")),
                escape_md_cell(Some(&Value::String(format_bytes_value(Some(&size_val))))),
                escape_md_cell(src.get("chunk_count").or(Some(&Value::from(0)))),
                escape_md_cell(src.get("created_at")),
            ));
        }
    }

    let events = match result.get("recentEvents") {
        Some(Value::Array(arr)) => arr.as_slice(),
        _ => &[],
    };
    lines.push(String::new());
    lines.push("### Recent Events".to_string());
    lines.push(String::new());
    if events.is_empty() {
        lines.push("_No recent events._".to_string());
    } else {
        lines.push("| Seq | Tool | Kind | Path | Status | Payload | Agent |".to_string());
        lines.push("| ---: | :--- | :--- | :--- | :--- | :--- | :--- |".to_string());
        for ev in events {
            let sandbox_bytes = u64_or(ev.get("sandbox_bytes"), 0);
            let bytes = u64_or(ev.get("bytes"), 0);
            let returned_bytes = u64_or(ev.get("returned_bytes"), 0);
            let raw_bytes = sandbox_bytes.max(bytes).max(returned_bytes);
            let payload = format!(
                "{} -> {}",
                format_bytes_value(Some(&Value::from(raw_bytes))),
                format_bytes_value(Some(&Value::from(returned_bytes)))
            );
            let ok = bool_or(ev.get("ok"), false);
            lines.push(format!(
                "| {} | {} | {} | {} | {} | {} | {} |",
                escape_md_cell(ev.get("seq")),
                escape_md_cell(ev.get("tool")),
                escape_md_cell(ev.get("kind")),
                escape_md_cell(ev.get("path")),
                if ok { "OK" } else { "FAILED" },
                escape_md_cell(Some(&Value::String(payload))),
                escape_md_cell(ev.get("agent")),
            ));
        }
    }

    lines.join("\n")
}

fn format_string_list_or_none(arr: Option<&Value>) -> String {
    match arr {
        Some(Value::Array(items)) if !items.is_empty() => items
            .iter()
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        _ => "_none_".to_string(),
    }
}

fn format_stats(result: &Value) -> String {
    let empty = Value::Object(Default::default());
    let s = result.get("stats").unwrap_or(&empty);
    let exempt_cats = format_string_list_or_none(s.get("exemptCategories"));
    let exempt_exts_count = match s.get("exemptExtensions") {
        Some(Value::Array(arr)) => arr.len(),
        _ => 0,
    };
    let custom_exts = format_string_list_or_none(s.get("customExemptExtensions"));

    let raw_bytes = u64_or(s.get("totalRawBytes"), 0);
    let ret_bytes = u64_or(s.get("totalReturnedBytes"), 0);
    let tokens_kept = u64_or(s.get("tokensKeptOut"), 0);
    let kept_bytes = u64_or(s.get("keptOutBytes"), 0);

    let active_cutoff = opt_str(s.get("activeCutoffFormatted"))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format_bytes_value(Some(&Value::from(u64_or(s.get("activeCutoffBytes"), 0))))
        });
    let max_auto_index = opt_str(s.get("maxAutoIndexFormatted"))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format_bytes_value(Some(&Value::from(u64_or(s.get("maxAutoIndexBytes"), 0))))
        });

    let mut lines = vec![
        "## ctx_stats".to_string(),
        String::new(),
        format!(
            "- **Total Operations:** {}",
            num_display(s.get("calls"), "0")
        ),
        format!(
            "- **Raw Data Handled:** {} ({} bytes)",
            format_bytes_value(Some(&Value::from(raw_bytes))),
            format_with_commas(raw_bytes)
        ),
        format!(
            "- **Data Fed into LLM:** {} ({} bytes)",
            format_bytes_value(Some(&Value::from(ret_bytes))),
            format_with_commas(ret_bytes)
        ),
        format!(
            "- **Tokens Kept Out:** ~{} tokens ({})",
            format_with_commas(tokens_kept),
            format_bytes_value(Some(&Value::from(kept_bytes)))
        ),
        format!(
            "- **Reduction Rate:** {}% saved",
            num_display(s.get("savingsPercent"), "0")
        ),
        format!("- **Active Read Cutoff:** {active_cutoff}"),
        format!("- **Auto-Index Ceiling:** {max_auto_index}"),
        format!("- **Exempt Categories:** {exempt_cats}"),
        format!("- **Exempt Extensions:** {exempt_exts_count} extensions"),
        format!("- **Custom Exemptions:** {custom_exts}"),
    ];

    if let Some(report) = opt_str(result.get("report")) {
        lines.push(String::new());
        lines.push("### Report".to_string());
        lines.push(String::new());
        lines.push(fenced_block(report, "text"));
    }

    lines.join("\n")
}

fn format_doctor(result: &Value) -> String {
    let empty = Value::Object(Default::default());
    let d = result.get("doctor").unwrap_or(&empty);
    let r = result.get("runtimes").unwrap_or(&empty);
    let exempt_cats = format_string_list_or_none(d.get("exemptCategories"));
    let all_ok = bool_or(d.get("allOk"), false);

    let mut lines = vec![
        "## ctx_doctor".to_string(),
        String::new(),
        "### Health".to_string(),
        String::new(),
        format!(
            "- **Status:** {} (allOk: {})",
            str_or(d.get("status"), "UNKNOWN"),
            all_ok
        ),
    ];

    if let Some(err) = opt_str(d.get("error")) {
        lines.push(format!("- **Error:** {err}"));
    }
    if let Some(db_path) = opt_str(d.get("dbPath")) {
        lines.push(format!("- **Database Path:** {}", inline_code(db_path)));
    }
    if let Some(db_size) = d.get("dbSizeBytes").filter(|v| !v.is_null()) {
        lines.push(format!(
            "- **Database Size:** {} ({db_size} bytes)",
            format_bytes_value(Some(db_size))
        ));
    }
    if let Some(sv) = d.get("schemaVersion").filter(|v| !v.is_null()) {
        let sv_str = match sv {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        lines.push(format!("- **Schema Version:** {sv_str}"));
    }
    if let Some(chunks) = d.get("totalChunksIndexed").filter(|v| !v.is_null()) {
        lines.push(format!("- **Total Chunks Indexed:** {chunks}"));
    }
    if let Some(sql_ver) = d.get("sqliteVersion").filter(|v| !v.is_null()) {
        let s = match sql_ver {
            Value::String(v) => v.clone(),
            other => other.to_string(),
        };
        lines.push(format!("- **SQLite / Engine Version:** {s}"));
    }

    let active_cutoff = opt_str(d.get("activeCutoffFormatted"))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format_bytes_value(Some(&Value::from(u64_or(d.get("activeCutoffBytes"), 0))))
        });
    lines.push(format!("- **Active Read Cutoff:** {active_cutoff}"));
    lines.push(format!("- **Exempt Categories:** {exempt_cats}"));
    lines.push(format!(
        "- **Exempt Extensions Count:** {}",
        num_display(d.get("exemptExtensionsCount"), "0")
    ));

    lines.push(String::new());
    lines.push("### Runtimes".to_string());
    lines.push(String::new());
    if let Some(rust_ver) = opt_str(r.get("rust")) {
        lines.push(format!("- **Rust:** {rust_ver}"));
    }
    if let Some(node_ver) = opt_str(r.get("node")) {
        lines.push(format!("- **Node:** {node_ver}"));
    }
    if let Some(py_ver) = opt_str(r.get("python")) {
        lines.push(format!("- **Python:** {py_ver}"));
    }
    if let Some(pwsh_ver) = opt_str(r.get("powershell")) {
        lines.push(format!("- **PowerShell:** {pwsh_ver}"));
    }
    lines.push(format!(
        "- **Platform:** {}",
        str_or(r.get("platform"), std::env::consts::OS)
    ));
    lines.push(format!(
        "- **Arch:** {}",
        str_or(r.get("arch"), std::env::consts::ARCH)
    ));

    lines.join("\n")
}

fn format_purge(result: &Value) -> String {
    let ok = bool_or(result.get("ok"), false);
    let mut lines = vec![
        "## ctx_purge".to_string(),
        String::new(),
        format!("- **OK:** {ok}"),
        format!("- **Scope:** {}", str_or(result.get("purged"), "unknown")),
    ];
    if let Some(sid) = result.get("sessionId").filter(|v| !v.is_null()) {
        let s = match sid {
            Value::String(v) => v.clone(),
            other => other.to_string(),
        };
        lines.push(format!("- **Session:** {}", inline_code(&s)));
    }
    if let Some(wt) = result.get("worktree").filter(|v| !v.is_null()) {
        let s = match wt {
            Value::String(v) => v.clone(),
            other => other.to_string(),
        };
        lines.push(format!("- **Worktree:** {}", inline_code(&s)));
    }
    if let Some(cnt) = result.get("count").filter(|v| !v.is_null()) {
        lines.push(format!("- **Purged Count:** {cnt}"));
    }
    lines.join("\n")
}

/// Format an MCP tool result into clean Markdown text for LLM consumption.
///
/// ANSI escape sequences in the formatted output (for example, color codes
/// in captured command output) are stripped when [`color_enabled`] is
/// `false` — that is, when `NO_COLOR` is set or stdout is not a TTY.
pub fn format_tool_result_markdown(tool_name: &str, result: &Value) -> Result<String, String> {
    format_tool_result_markdown_with_color_enabled(tool_name, result, color_enabled())
}

/// Like [`format_tool_result_markdown`], with the color policy supplied
/// explicitly instead of read from the environment and stdout.
pub fn format_tool_result_markdown_with_color_enabled(
    tool_name: &str,
    result: &Value,
    enabled: bool,
) -> Result<String, String> {
    let rendered = format_tool_result_markdown_inner(tool_name, result)?;
    Ok(apply_color_policy(&rendered, enabled).into_owned())
}

fn format_tool_result_markdown_inner(tool_name: &str, result: &Value) -> Result<String, String> {
    if KNOWN_TOOLS.contains(&tool_name) {
        if !result.is_object() {
            return Err(format!(
                "Tool \"{tool_name}\" expected a plain object result"
            ));
        }
    } else {
        let heading = if tool_name.is_empty() {
            "Result"
        } else {
            tool_name
        };
        match result {
            Value::String(s) => return Ok(s.clone()),
            Value::Null => return Ok(format!("## {heading}\n\n_No result returned._")),
            Value::Number(n) => return Ok(format!("## {heading}\n\n{n}")),
            Value::Bool(b) => return Ok(format!("## {heading}\n\n{b}")),
            Value::Array(_) => {
                let pretty = serde_json::to_string_pretty(result).unwrap_or_else(|_| "[]".into());
                return Ok(format!("## {heading}\n\n{}", fenced_block(&pretty, "json")));
            }
            Value::Object(_) => {}
        }
    }

    match tool_name {
        "ctx_execute" => Ok(format_execute(result)),
        "ctx_batch" => Ok(format_batch(result)),
        "ctx_search" => Ok(format_search(result)),
        "ctx_resume" => Ok(format_resume(result)),
        "ctx_stats" => Ok(format_stats(result)),
        "ctx_doctor" => Ok(format_doctor(result)),
        "ctx_purge" => Ok(format_purge(result)),
        _ => {
            let heading = if tool_name.is_empty() {
                "Result"
            } else {
                tool_name
            };
            let pretty = serde_json::to_string_pretty(result).unwrap_or_else(|_| "{}".into());
            Ok(format!("## {heading}\n\n{}", fenced_block(&pretty, "json")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_color_policy, color_enabled_for, format_tool_result_markdown_with_color_enabled,
        strip_ansi_codes,
    };
    use serde_json::json;
    use std::borrow::Cow;

    #[test]
    fn color_requires_a_tty_and_no_no_color() {
        // Interactive terminal, NO_COLOR unset: color is allowed.
        assert!(color_enabled_for(None, true));
        // NO_COLOR=1 strips color even on a TTY.
        assert!(!color_enabled_for(Some("1"), true));
        // Any non-empty NO_COLOR value disables color, even "0".
        assert!(!color_enabled_for(Some("0"), true));
        // An empty NO_COLOR does not disable color (no-color.org).
        assert!(color_enabled_for(Some(""), true));
        // Piped/redirected stdout never gets color.
        assert!(!color_enabled_for(None, false));
        assert!(!color_enabled_for(Some("1"), false));
        assert!(!color_enabled_for(Some(""), false));
    }

    #[test]
    fn strip_ansi_codes_removes_csi_color_and_cursor_sequences() {
        assert_eq!(strip_ansi_codes("\u{1b}[31mred\u{1b}[0m"), "red");
        assert_eq!(
            strip_ansi_codes("\u{1b}[1;38;5;196mhot\u{1b}[38;2;1;2;3m rgb\u{1b}[m"),
            "hot rgb"
        );
        assert_eq!(
            strip_ansi_codes("\u{1b}[2K\u{1b}[1Gprogress 50%\u{1b}[?25l"),
            "progress 50%"
        );
    }

    #[test]
    fn strip_ansi_codes_removes_osc_and_charset_sequences() {
        // OSC 8 hyperlink, terminated by ST (ESC \).
        assert_eq!(
            strip_ansi_codes("\u{1b}]8;;https://example.com\u{1b}\\link\u{1b}]8;;\u{1b}\\"),
            "link"
        );
        // OSC window title, terminated by BEL.
        assert_eq!(strip_ansi_codes("\u{1b}]0;title\u{7}body"), "body");
        // Character-set selection.
        assert_eq!(strip_ansi_codes("\u{1b}(Bplain"), "plain");
    }

    #[test]
    fn strip_ansi_codes_preserves_plain_text() {
        let plain = "brackets [31m and ]0; are not escapes\nsecond line\t— café";
        assert!(matches!(strip_ansi_codes(plain), Cow::Borrowed(_)));
        assert_eq!(strip_ansi_codes(plain), plain);
        assert_eq!(strip_ansi_codes(""), "");
    }

    #[test]
    fn strip_ansi_codes_drops_lone_and_unterminated_escapes() {
        assert_eq!(strip_ansi_codes("trailing\u{1b}"), "trailing");
        assert_eq!(strip_ansi_codes("trailing\u{1b}[31"), "trailing");
        assert_eq!(strip_ansi_codes("trailing\u{1b}]0;title"), "trailing");
    }

    #[test]
    fn apply_color_policy_only_strips_when_disabled() {
        let colored = "\u{1b}[32mok\u{1b}[0m";
        assert_eq!(apply_color_policy(colored, true), colored);
        assert_eq!(apply_color_policy(colored, false), "ok");
    }

    #[test]
    fn formatted_output_strips_ansi_when_color_is_disabled() {
        let result = json!({
            "ok": true,
            "exitCode": 0,
            "language": "shell",
            "elapsedMs": 1,
            "output": "\u{1b}[31mfailed\u{1b}[0m plain"
        });

        let stripped =
            format_tool_result_markdown_with_color_enabled("ctx_execute", &result, false).unwrap();
        assert!(!stripped.contains('\u{1b}'));
        assert!(stripped.contains("failed plain"));

        let colored =
            format_tool_result_markdown_with_color_enabled("ctx_execute", &result, true).unwrap();
        assert!(colored.contains("\u{1b}[31mfailed\u{1b}[0m plain"));
    }
}
