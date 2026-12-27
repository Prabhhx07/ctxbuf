use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::OnceLock;

pub const DEFAULT_SOFT_CHUNK_BYTES: usize = 4096;
pub const DEFAULT_HARD_CHUNK_BYTES: usize = 12288;
pub const DEFAULT_SNIPPET_BYTES: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub text: String,
    pub start_line: usize,
    pub end_line: usize,
    pub context: String,
    pub kind: String,
}

#[derive(Debug, Clone, Copy)]
pub struct ChunkOptions<'a> {
    pub max_bytes: usize,
    pub hard_limit: usize,
    pub path: &'a str,
    pub format: Option<&'a str>,
}

impl<'a> Default for ChunkOptions<'a> {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_SOFT_CHUNK_BYTES,
            hard_limit: DEFAULT_HARD_CHUNK_BYTES,
            path: "",
            format: None,
        }
    }
}

/// Map a lowercase file extension (including `.`) to a semantic chunker format identifier.
pub fn extension_format(ext: &str) -> Option<&'static str> {
    match ext {
        ".md" | ".markdown" | ".mdx" => Some("markdown"),
        ".py" | ".pyw" | ".ipynb" => Some("python"),
        ".js" | ".mjs" | ".cjs" | ".jsx" => Some("javascript"),
        ".ts" | ".tsx" | ".mts" | ".cts" => Some("typescript"),
        ".java" => Some("java"),
        ".cs" => Some("csharp"),
        ".c" | ".cpp" | ".cc" | ".cxx" | ".h" | ".hpp" | ".hxx" => Some("c_cpp"),
        ".go" => Some("go"),
        ".rs" => Some("rust"),
        ".php" | ".phtml" => Some("php"),
        ".rb" | ".rake" => Some("ruby"),
        ".swift" => Some("swift"),
        ".kt" | ".kts" => Some("kotlin"),
        ".scala" => Some("scala"),
        ".sh" | ".bash" | ".zsh" | ".ksh" | ".bat" | ".cmd" => Some("shell"),
        ".ps1" | ".psm1" | ".psd1" => Some("powershell"),
        ".sql" => Some("sql"),
        ".json" | ".jsonc" => Some("json"),
        ".jsonl" | ".ndjson" => Some("jsonl"),
        ".csv" | ".tsv" => Some("csv"),
        ".yaml" | ".yml" => Some("yaml"),
        ".toml" | ".ini" | ".env" | ".properties" | ".conf" | ".cfg" => Some("toml_ini"),
        ".html" | ".htm" | ".xhtml" | ".xml" | ".svg" | ".xaml" | ".plist" | ".vue" | ".svelte" => {
            Some("html_xml")
        }
        ".css" | ".scss" | ".less" | ".sass" => Some("css"),
        ".log" | ".trace" | ".out" | ".err" => Some("log"),
        ".diff" | ".patch" => Some("diff"),
        ".txt" | ".rst" | ".text" => Some("text"),
        _ => None,
    }
}

fn re_ext_tail() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\.[a-z0-9_-]+$").unwrap())
}

/// Detect language or format from file path or content heuristics.
pub fn detect_format(file_path: &str, content: &str) -> &'static str {
    if !file_path.is_empty() {
        let lower = file_path.to_ascii_lowercase();
        if let Some(m) = re_ext_tail().find(&lower)
            && let Some(fmt) = extension_format(m.as_str())
        {
            return fmt;
        }
        let base_name = lower.rsplit(['/', '\\']).next().unwrap_or("");
        match base_name {
            "dockerfile" | "makefile" => return "shell",
            "gemfile" | "rakefile" => return "ruby",
            _ => {}
        }
    }

    if !content.is_empty() {
        return crate::extract::sniff::sniff_format_head(content);
    }

    "text"
}

/// Main chunking entry point. Dispatches to format-specific semantic chunkers and enforces `hard_limit`.
pub fn chunk_content(text: &str, options: ChunkOptions<'_>) -> Vec<Chunk> {
    if text.is_empty() {
        return Vec::new();
    }

    let soft_limit = if options.max_bytes > 0 {
        options.max_bytes
    } else {
        DEFAULT_SOFT_CHUNK_BYTES
    };
    let hard_limit = if options.hard_limit > 0 {
        options.hard_limit
    } else {
        DEFAULT_HARD_CHUNK_BYTES
    };
    let file_path = options.path;
    let format = options
        .format
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| detect_format(file_path, text));

    #[cfg(feature = "treesitter")]
    let ast_chunks = crate::cast_chunker::chunk_ast(
        text,
        ChunkOptions {
            max_bytes: soft_limit,
            hard_limit,
            path: file_path,
            format: Some(format),
        },
        format,
    );
    #[cfg(not(feature = "treesitter"))]
    let ast_chunks: Option<Vec<Chunk>> = None;

    let raw_chunks = if let Some(c) = ast_chunks {
        c
    } else {
        match format {
            "markdown" => chunk_markdown(text, soft_limit, file_path),
            "python" => chunk_python(text, soft_limit, file_path),
            "javascript" | "typescript" | "java" | "csharp" | "c_cpp" | "go" | "rust" | "php"
            | "swift" | "kotlin" | "scala" => chunk_brace_code(text, soft_limit, file_path, format),
            "ruby" => chunk_ruby(text, soft_limit, file_path),
            "shell" | "powershell" => chunk_shell(text, soft_limit, file_path, format),
            "sql" => chunk_sql(text, soft_limit, file_path),
            "json" => chunk_json(text, soft_limit, file_path),
            "jsonl" => crate::extract::jsonl::chunk_jsonl(text, soft_limit),
            "csv" => crate::extract::csv_x::chunk_csv(text, soft_limit),
            "yaml" => chunk_yaml(text, soft_limit, file_path),
            "toml_ini" => chunk_toml_ini(text, soft_limit, file_path),
            "html_xml" => chunk_html_xml(text, soft_limit, file_path),
            "css" => chunk_css(text, soft_limit, file_path),
            "log" => crate::extract::logs::chunk_logs(text, soft_limit),
            "diff" => chunk_diff(text, soft_limit, file_path),
            _ => chunk_paragraphs(text, soft_limit, file_path),
        }
    };

    if raw_chunks.is_empty() {
        return vec![Chunk {
            text: text.to_string(),
            start_line: 1,
            end_line: text.split('\n').count(),
            context: if file_path.is_empty() {
                "content".to_string()
            } else {
                file_path.to_string()
            },
            kind: "full".to_string(),
        }];
    }

    let mut normalized = Vec::with_capacity(raw_chunks.len());
    for c in raw_chunks {
        if c.text.len() > hard_limit {
            normalized.extend(split_oversized_chunk(&c, hard_limit));
        } else {
            normalized.push(c);
        }
    }
    normalized
}

fn split_oversized_chunk(chunk: &Chunk, limit: usize) -> Vec<Chunk> {
    let lines: Vec<&str> = chunk.text.split('\n').collect();
    let mut result = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_bytes = 0usize;
    let mut chunk_start_line = chunk.start_line;
    let mut part = 1usize;

    for line in lines {
        let line_bytes = line.len() + 1;
        if current_bytes + line_bytes > limit && !current_lines.is_empty() {
            let count = current_lines.len();
            result.push(Chunk {
                text: current_lines.join("\n"),
                start_line: chunk_start_line,
                end_line: chunk_start_line + count - 1,
                context: format!("{} [Part {part}]", chunk.context),
                kind: chunk.kind.clone(),
            });
            chunk_start_line += count;
            current_lines = vec![line];
            current_bytes = line_bytes;
            part += 1;
        } else {
            current_lines.push(line);
            current_bytes += line_bytes;
        }
    }

    if !current_lines.is_empty() {
        let count = current_lines.len();
        result.push(Chunk {
            text: current_lines.join("\n"),
            start_line: chunk_start_line,
            end_line: chunk_start_line + count - 1,
            context: if part > 1 {
                format!("{} [Part {part}]", chunk.context)
            } else {
                chunk.context.clone()
            },
            kind: chunk.kind.clone(),
        });
    }

    result
}

// ============================================================================
// 1. MARKDOWN CHUNKER
// ============================================================================

pub fn chunk_markdown(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    static RE_FENCE: OnceLock<Regex> = OnceLock::new();
    static RE_HEADING: OnceLock<Regex> = OnceLock::new();
    let re_fence = RE_FENCE.get_or_init(|| Regex::new(r"^(\s*)(```+|~~~+)").unwrap());
    let re_heading = RE_HEADING.get_or_init(|| Regex::new(r"^(#{1,6})\s+(.+)$").unwrap());

    struct HeaderEntry {
        level: usize,
        title: String,
    }

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_bytes = 0usize;
    let mut in_code_block = false;
    let mut code_delimiter = String::new();
    let mut header_stack: Vec<HeaderEntry> = Vec::new();

    let get_context = |stack: &[HeaderEntry]| -> String {
        if stack.is_empty() {
            if file_path.is_empty() {
                "Markdown Document".to_string()
            } else {
                file_path.to_string()
            }
        } else {
            stack
                .iter()
                .map(|h| format!("{} {}", "#".repeat(h.level), h.title))
                .collect::<Vec<_>>()
                .join(" > ")
        }
    };

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       bytes_buf: &mut usize,
                       start_line: usize,
                       stack: &[HeaderEntry],
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: get_context(stack),
            kind: "markdown_section".to_string(),
        });
        lines_buf.clear();
        *bytes_buf = 0;
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let line_bytes = line.len() + 1;

        if let Some(cap) = re_fence.captures(line) {
            let delim = &cap[2];
            if !in_code_block {
                in_code_block = true;
                code_delimiter = delim.to_string();
            } else {
                let prefix: String = code_delimiter.chars().take(3).collect();
                if delim.starts_with(&prefix) {
                    in_code_block = false;
                    code_delimiter.clear();
                }
            }
        }

        if !in_code_block && let Some(cap) = re_heading.captures(line) {
            let level = cap[1].len();
            let title = cap[2].trim().to_string();

            if !current_lines.is_empty() {
                flush_chunk(
                    line_num - 1,
                    &mut current_lines,
                    &mut current_bytes,
                    current_start_line,
                    &header_stack,
                    &mut chunks,
                );
            }

            while let Some(last) = header_stack.last()
                && last.level >= level
            {
                header_stack.pop();
            }
            header_stack.push(HeaderEntry { level, title });

            current_start_line = line_num;
            current_lines.push(line);
            current_bytes = line_bytes;
            continue;
        }

        if current_bytes + line_bytes > soft_limit
            && line.trim().is_empty()
            && !in_code_block
            && !current_lines.is_empty()
        {
            current_lines.push(line);
            flush_chunk(
                line_num,
                &mut current_lines,
                &mut current_bytes,
                current_start_line,
                &header_stack,
                &mut chunks,
            );
            current_start_line = line_num + 1;
            continue;
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);
        current_bytes += line_bytes;
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        &mut current_bytes,
        current_start_line,
        &header_stack,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 2. PYTHON CHUNKER
// ============================================================================

pub fn chunk_python(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    static RE_DEF: OnceLock<Regex> = OnceLock::new();
    static RE_CLASS: OnceLock<Regex> = OnceLock::new();
    let re_def =
        RE_DEF.get_or_init(|| Regex::new(r"^(?:async\s+)?def\s+([A-Za-z0-9_]+)\b").unwrap());
    let re_class = RE_CLASS.get_or_init(|| Regex::new(r"^class\s+([A-Za-z0-9_]+)\b").unwrap());

    struct ClassEntry {
        name: String,
        indent: usize,
    }

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_unit_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut pending_doc_lines: Vec<&str> = Vec::new();
    let mut pending_doc_start: Option<usize> = None;
    let mut in_def = false;
    let mut def_indent = 0usize;
    let mut class_stack: Vec<ClassEntry> = Vec::new();

    let scope_context = |stack: &[ClassEntry], fn_name: &str| -> String {
        let mut parts: Vec<String> = stack.iter().map(|c| c.name.clone()).collect();
        if !fn_name.is_empty() {
            parts.push(format!("def {fn_name}"));
        }
        if parts.is_empty() {
            if file_path.is_empty() {
                "Python Module".to_string()
            } else {
                file_path.to_string()
            }
        } else {
            parts.join(" > ")
        }
    };

    let mut current_context = scope_context(&class_stack, "");

    let flush_unit = |unit_lines: &mut Vec<&str>,
                      start_line: &mut usize,
                      ctx: &str,
                      is_def: bool,
                      out: &mut Vec<Chunk>| {
        if unit_lines.is_empty() {
            return;
        }
        let len = unit_lines.len();
        out.push(Chunk {
            text: unit_lines.join("\n"),
            start_line: *start_line,
            end_line: *start_line + len - 1,
            context: ctx.to_string(),
            kind: if is_def {
                "code_function".to_string()
            } else {
                "code_module".to_string()
            },
        });
        unit_lines.clear();
        *start_line = 1;
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let trimmed = line.trim();
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();

        if !in_def && (trimmed.starts_with('@') || trimmed.starts_with('#')) {
            if pending_doc_lines.is_empty() {
                pending_doc_start = Some(line_num);
            }
            pending_doc_lines.push(line);
            continue;
        }

        let def_match = re_def.captures(trimmed).map(|c| c[1].to_string());
        let class_match = re_class.captures(trimmed).map(|c| c[1].to_string());

        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            while let Some(last) = class_stack.last()
                && indent <= last.indent
            {
                class_stack.pop();
            }
        }

        if def_match.is_some() || class_match.is_some() {
            if in_def {
                flush_unit(
                    &mut current_unit_lines,
                    &mut current_start_line,
                    &current_context,
                    in_def,
                    &mut chunks,
                );
                in_def = false;
            } else if !current_unit_lines.is_empty() {
                let joined_len: usize = current_unit_lines.iter().map(|l| l.len()).sum::<usize>()
                    + current_unit_lines.len().saturating_sub(1);
                if class_match.is_some() || joined_len > soft_limit / 2 {
                    flush_unit(
                        &mut current_unit_lines,
                        &mut current_start_line,
                        &current_context,
                        in_def,
                        &mut chunks,
                    );
                }
            }

            if let Some(cls) = class_match {
                class_stack.push(ClassEntry {
                    name: format!("class {cls}"),
                    indent,
                });
                current_context = scope_context(&class_stack, "");
            } else if let Some(fn_name) = def_match {
                in_def = true;
                def_indent = indent;
                current_context = scope_context(&class_stack, &fn_name);
            }

            if !pending_doc_lines.is_empty() {
                current_start_line = pending_doc_start.unwrap_or(line_num);
                current_unit_lines.append(&mut pending_doc_lines);
                pending_doc_start = None;
            } else {
                current_start_line = line_num;
            }

            current_unit_lines.push(line);
            continue;
        }

        if in_def && !trimmed.is_empty() && indent <= def_indent && !trimmed.starts_with('#') {
            flush_unit(
                &mut current_unit_lines,
                &mut current_start_line,
                &current_context,
                in_def,
                &mut chunks,
            );
            in_def = false;
            current_context = scope_context(&class_stack, "");
        }

        if !pending_doc_lines.is_empty() {
            if current_unit_lines.is_empty() {
                current_start_line = pending_doc_start.unwrap_or(line_num);
            }
            current_unit_lines.append(&mut pending_doc_lines);
            pending_doc_start = None;
        }

        if current_unit_lines.is_empty() {
            current_start_line = line_num;
        }
        current_unit_lines.push(line);

        if !in_def && trimmed.is_empty() {
            let joined_len: usize = current_unit_lines.iter().map(|l| l.len()).sum::<usize>()
                + current_unit_lines.len().saturating_sub(1);
            if joined_len > soft_limit {
                flush_unit(
                    &mut current_unit_lines,
                    &mut current_start_line,
                    &current_context,
                    in_def,
                    &mut chunks,
                );
            }
        }
    }

    if !pending_doc_lines.is_empty() {
        if current_unit_lines.is_empty() {
            current_start_line = pending_doc_start.unwrap_or(1);
        }
        current_unit_lines.extend(pending_doc_lines);
    }

    flush_unit(
        &mut current_unit_lines,
        &mut current_start_line,
        &current_context,
        in_def,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 3. BRACE-DELIMITED CODE CHUNKER (JS, TS, Java, C#, C/C++, Go, Rust, PHP...)
// ============================================================================

fn control_keywords() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        [
            "if", "for", "while", "switch", "catch", "using", "lock", "fixed", "typeof", "sizeof",
            "new", "return", "throw",
        ]
        .into_iter()
        .collect()
    })
}

fn extract_brace_function(trimmed: &str) -> Option<String> {
    static RE_GO: OnceLock<Regex> = OnceLock::new();
    static RE_RUST: OnceLock<Regex> = OnceLock::new();
    static RE_ARROW: OnceLock<Regex> = OnceLock::new();
    static RE_FN: OnceLock<Regex> = OnceLock::new();
    static RE_METHOD: OnceLock<Regex> = OnceLock::new();

    let re_go = RE_GO
        .get_or_init(|| Regex::new(r"^func\s+(?:\([^)]+\)\s+)?([A-Za-z0-9_$]+)\s*\(").unwrap());
    if let Some(cap) = re_go.captures(trimmed) {
        return Some(cap[1].to_string());
    }

    let re_rust = RE_RUST
        .get_or_init(|| Regex::new(r"^(?:pub\s+)?(?:async\s+)?fn\s+([A-Za-z0-9_$]+)").unwrap());
    if let Some(cap) = re_rust.captures(trimmed) {
        return Some(cap[1].to_string());
    }

    let re_arrow = RE_ARROW.get_or_init(|| {
        Regex::new(r"(?:export\s+)?(?:const|let|var)\s+([A-Za-z0-9_$]+)\s*=\s*(?:async\s*)?\(")
            .unwrap()
    });
    if let Some(cap) = re_arrow.captures(trimmed) {
        return Some(cap[1].to_string());
    }

    let re_fn = RE_FN.get_or_init(|| {
        Regex::new(r"(?:export\s+)?(?:default\s+)?(?:async\s+)?function(?:\s*\*)?\s*([A-Za-z0-9_$]+)?\s*\(")
            .unwrap()
    });
    if let Some(cap) = re_fn.captures(trimmed)
        && let Some(m) = cap.get(1)
    {
        return Some(m.as_str().to_string());
    }

    let re_method =
        RE_METHOD.get_or_init(|| Regex::new(r"(?:^|[>\s])([A-Za-z0-9_$]+)\s*\(").unwrap());
    if let Some(cap) = re_method.captures(trimmed) {
        let name = &cap[1];
        if !control_keywords().contains(name) {
            return Some(name.to_string());
        }
    }

    None
}

fn sanitize_brace_line(line: &str) -> String {
    static RE_DQUOTE: OnceLock<Regex> = OnceLock::new();
    static RE_SQUOTE: OnceLock<Regex> = OnceLock::new();
    static RE_BQUOTE: OnceLock<Regex> = OnceLock::new();
    static RE_COMMENT: OnceLock<Regex> = OnceLock::new();

    let d = RE_DQUOTE
        .get_or_init(|| Regex::new(r#""(?:[^"\\]|\\.)*""#).unwrap())
        .replace_all(line, "\"\"");
    let s = RE_SQUOTE
        .get_or_init(|| Regex::new(r#"'(?:[^'\\]|\\.)*'"#).unwrap())
        .replace_all(&d, "''");
    let b = RE_BQUOTE
        .get_or_init(|| Regex::new(r"`(?:[^`\\]|\\.)*`").unwrap())
        .replace_all(&s, "``");
    RE_COMMENT
        .get_or_init(|| Regex::new(r"//.*$").unwrap())
        .replace_all(&b, "")
        .into_owned()
}

pub fn chunk_brace_code(text: &str, soft_limit: usize, file_path: &str, lang: &str) -> Vec<Chunk> {
    static RE_NS: OnceLock<Regex> = OnceLock::new();
    static RE_CLASS: OnceLock<Regex> = OnceLock::new();
    let re_ns = RE_NS.get_or_init(|| Regex::new(r"^namespace\s+([A-Za-z0-9_.]+)").unwrap());
    let re_class = RE_CLASS.get_or_init(|| {
        Regex::new(r"(?:export\s+)?(?:default\s+)?(?:abstract\s+)?(?:public\s+|private\s+|protected\s+|internal\s+|static\s+|final\s+)*(?:class|interface|struct|enum|trait|impl)\s+([A-Za-z0-9_$]+)").unwrap()
    });

    #[derive(Clone)]
    struct ScopeEntry {
        is_method: bool,
        header: String,
        depth: isize,
    }

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_bytes = 0usize;
    let mut brace_depth = 0isize;
    let mut scope_stack: Vec<ScopeEntry> = Vec::new();
    let mut pending_comments: Vec<&str> = Vec::new();
    let mut pending_comment_start: Option<usize> = None;
    let mut in_block_comment = false;

    let scope_context = |stack: &[ScopeEntry]| -> String {
        if stack.is_empty() {
            if file_path.is_empty() {
                format!("{lang} source")
            } else {
                file_path.to_string()
            }
        } else {
            stack
                .iter()
                .map(|s| s.header.as_str())
                .collect::<Vec<_>>()
                .join(" > ")
        }
    };

    let flush_chunk = |end_line: usize,
                       custom_ctx: Option<String>,
                       lines_buf: &mut Vec<&str>,
                       bytes_buf: &mut usize,
                       start_line: usize,
                       stack: &[ScopeEntry],
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: custom_ctx.unwrap_or_else(|| scope_context(stack)),
            kind: if stack.is_empty() {
                "code_block".to_string()
            } else {
                "code_declaration".to_string()
            },
        });
        lines_buf.clear();
        *bytes_buf = 0;
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let line_bytes = line.len() + 1;
        let trimmed = line.trim();

        if !in_block_comment && trimmed.starts_with("/*") {
            in_block_comment = true;
        }

        if brace_depth <= 1
            && (trimmed.starts_with("//")
                || trimmed.starts_with("/*")
                || in_block_comment
                || trimmed.starts_with('@')
                || trimmed.starts_with('#'))
        {
            if pending_comments.is_empty() {
                pending_comment_start = Some(line_num);
            }
            pending_comments.push(line);
            if in_block_comment && trimmed.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if in_block_comment {
            if pending_comments.is_empty() {
                pending_comment_start = Some(line_num);
            }
            pending_comments.push(line);
            if trimmed.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }

        let ns_match = re_ns.captures(trimmed).map(|c| c[1].to_string());
        let class_match = re_class.captures(trimmed).map(|c| c[1].to_string());
        let fn_name = extract_brace_function(trimmed);

        if (fn_name.is_some() || class_match.is_some() || ns_match.is_some())
            && brace_depth <= 1
            && current_bytes > soft_limit
            && !current_lines.is_empty()
        {
            flush_chunk(
                line_num - 1,
                None,
                &mut current_lines,
                &mut current_bytes,
                current_start_line,
                &scope_stack,
                &mut chunks,
            );
        }

        if !pending_comments.is_empty() {
            if current_lines.is_empty() {
                current_start_line = pending_comment_start.unwrap_or(line_num);
            }
            for pl in pending_comments.drain(..) {
                current_bytes += pl.len() + 1;
                current_lines.push(pl);
            }
            pending_comment_start = None;
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);
        current_bytes += line_bytes;

        let sanitized = sanitize_brace_line(line);
        let mut open_braces = 0isize;
        let mut close_braces = 0isize;
        for ch in sanitized.chars() {
            if ch == '{' {
                open_braces += 1;
            } else if ch == '}' {
                close_braces += 1;
            }
        }

        if open_braces > 0 {
            if let Some(ns) = ns_match {
                scope_stack.push(ScopeEntry {
                    is_method: false,
                    header: format!("namespace {ns}"),
                    depth: brace_depth,
                });
            } else if let Some(cls) = class_match {
                scope_stack.push(ScopeEntry {
                    is_method: false,
                    header: format!("class {cls}"),
                    depth: brace_depth,
                });
            } else if let Some(f) = fn_name {
                scope_stack.push(ScopeEntry {
                    is_method: true,
                    header: format!("{f}()"),
                    depth: brace_depth,
                });
            }
        }

        brace_depth += open_braces - close_braces;

        while let Some(top) = scope_stack.last()
            && brace_depth <= top.depth
        {
            let method_ctx = scope_context(&scope_stack);
            let closed = scope_stack.pop().unwrap();
            if closed.is_method {
                flush_chunk(
                    line_num,
                    Some(method_ctx),
                    &mut current_lines,
                    &mut current_bytes,
                    current_start_line,
                    &scope_stack,
                    &mut chunks,
                );
                current_start_line = line_num + 1;
            }
        }

        if brace_depth == 0 && current_bytes > soft_limit && trimmed.is_empty() {
            flush_chunk(
                line_num,
                None,
                &mut current_lines,
                &mut current_bytes,
                current_start_line,
                &scope_stack,
                &mut chunks,
            );
            current_start_line = line_num + 1;
        }
    }

    if !pending_comments.is_empty() {
        if current_lines.is_empty() {
            current_start_line = pending_comment_start.unwrap_or(1);
        }
        current_lines.extend(pending_comments);
    }

    flush_chunk(
        lines.len(),
        None,
        &mut current_lines,
        &mut current_bytes,
        current_start_line,
        &scope_stack,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 4. RUBY CHUNKER
// ============================================================================

pub fn chunk_ruby(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    static RE_CLASS: OnceLock<Regex> = OnceLock::new();
    static RE_DEF: OnceLock<Regex> = OnceLock::new();
    let re_class =
        RE_CLASS.get_or_init(|| Regex::new(r"^(?:class|module)\s+([A-Za-z0-9_:]+)").unwrap());
    let re_def = RE_DEF.get_or_init(|| Regex::new(r"^def\s+([A-Za-z0-9_.]+)").unwrap());

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut scope_stack: Vec<String> = Vec::new();
    let mut last_context = if file_path.is_empty() {
        "Ruby source".to_string()
    } else {
        file_path.to_string()
    };

    let flush_chunk = |end_line: usize,
                       custom_ctx: Option<String>,
                       lines_buf: &mut Vec<&str>,
                       start_line: usize,
                       stack: &[String],
                       last_ctx: &str,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        let ctx = custom_ctx.unwrap_or_else(|| {
            if !stack.is_empty() {
                stack.join(" > ")
            } else {
                last_ctx.to_string()
            }
        });
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx,
            kind: "ruby_block".to_string(),
        });
        lines_buf.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let trimmed = line.trim();

        if let Some(cap) = re_class.captures(trimmed) {
            scope_stack.push(format!("class {}", &cap[1]));
            last_context = scope_stack.join(" > ");
        } else if let Some(cap) = re_def.captures(trimmed) {
            scope_stack.push(format!("def {}", &cap[1]));
            last_context = scope_stack.join(" > ");
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);

        if trimmed == "end" && !scope_stack.is_empty() {
            let closing_ctx = scope_stack.join(" > ");
            scope_stack.pop();
            let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
                + current_lines.len().saturating_sub(1);
            if scope_stack.len() <= 1 && joined_len > soft_limit / 2 {
                flush_chunk(
                    line_num,
                    Some(closing_ctx),
                    &mut current_lines,
                    current_start_line,
                    &scope_stack,
                    &last_context,
                    &mut chunks,
                );
                current_start_line = line_num + 1;
            }
        }
    }

    flush_chunk(
        lines.len(),
        None,
        &mut current_lines,
        current_start_line,
        &scope_stack,
        &last_context,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 5. SHELL & POWERSHELL CHUNKER
// ============================================================================

pub fn chunk_shell(text: &str, soft_limit: usize, file_path: &str, lang: &str) -> Vec<Chunk> {
    static RE_FN1: OnceLock<Regex> = OnceLock::new();
    static RE_FN2: OnceLock<Regex> = OnceLock::new();
    let re_fn1 = RE_FN1
        .get_or_init(|| Regex::new(r"^(?:function\s+)?([A-Za-z0-9_-]+)\s*\(\s*\)\s*\{?").unwrap());
    let re_fn2 = RE_FN2.get_or_init(|| Regex::new(r"^function\s+([A-Za-z0-9_-]+)\s*\{?").unwrap());

    let default_ctx = || {
        if file_path.is_empty() {
            format!("{lang} script")
        } else {
            file_path.to_string()
        }
    };

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_context = default_ctx();

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       start_line: usize,
                       ctx: &str,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx.to_string(),
            kind: "shell_block".to_string(),
        });
        lines_buf.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let trimmed = line.trim();

        let fn_match = re_fn1
            .captures(trimmed)
            .or_else(|| re_fn2.captures(trimmed))
            .map(|c| c[1].to_string());

        if let Some(fn_name) = fn_match {
            let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
                + current_lines.len().saturating_sub(1);
            if !current_lines.is_empty() && joined_len > soft_limit / 2 {
                flush_chunk(
                    line_num - 1,
                    &mut current_lines,
                    current_start_line,
                    &current_context,
                    &mut chunks,
                );
                current_start_line = line_num;
            }
            current_context = format!("function {fn_name}");
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);

        let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
            + current_lines.len().saturating_sub(1);
        if trimmed == "}" || (trimmed.is_empty() && joined_len > soft_limit) {
            flush_chunk(
                line_num,
                &mut current_lines,
                current_start_line,
                &current_context,
                &mut chunks,
            );
            current_start_line = line_num + 1;
            current_context = default_ctx();
        }
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        current_start_line,
        &current_context,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 6. SQL CHUNKER
// ============================================================================

pub fn chunk_sql(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    static RE_STMT: OnceLock<Regex> = OnceLock::new();
    let re_stmt = RE_STMT.get_or_init(|| {
        Regex::new(r#"(?i)^(CREATE\s+(?:OR\s+REPLACE\s+)?(?:TABLE|VIEW|PROCEDURE|FUNCTION|INDEX)|SELECT|INSERT|UPDATE|DELETE|ALTER|DROP)\s+([A-Za-z0-9_."]+)?"#).unwrap()
    });

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_stmt = String::new();

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       start_line: usize,
                       stmt: &mut String,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        let ctx = if !stmt.is_empty() {
            stmt.clone()
        } else if !file_path.is_empty() {
            file_path.to_string()
        } else {
            "SQL Query".to_string()
        };
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx,
            kind: "sql_statement".to_string(),
        });
        lines_buf.clear();
        stmt.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let trimmed = line.trim();

        if current_stmt.is_empty()
            && !trimmed.is_empty()
            && !trimmed.starts_with("--")
            && !trimmed.starts_with("/*")
            && let Some(cap) = re_stmt.captures(trimmed)
        {
            let kw = cap[1].to_uppercase();
            let obj = cap.get(2).map(|m| m.as_str()).unwrap_or("");
            current_stmt = format!("{kw} {obj}").trim().to_string();
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);

        if trimmed.ends_with(';') || trimmed.eq_ignore_ascii_case("GO") {
            let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
                + current_lines.len().saturating_sub(1);
            if joined_len >= soft_limit / 2 || !current_stmt.is_empty() {
                flush_chunk(
                    line_num,
                    &mut current_lines,
                    current_start_line,
                    &mut current_stmt,
                    &mut chunks,
                );
                current_start_line = line_num + 1;
            }
        }
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        current_start_line,
        &mut current_stmt,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 7. JSON & JSONL CHUNKER
// ============================================================================

fn format_json_object_entry(key: &str, val: &Value) -> String {
    let key_json = serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string());
    let val_pretty = serde_json::to_string_pretty(val).unwrap_or_default();
    let mut out = String::with_capacity(key_json.len() + val_pretty.len() + 8);
    out.push_str("  ");
    out.push_str(&key_json);
    out.push_str(": ");
    let mut first = true;
    for line in val_pretty.split('\n') {
        if !first {
            out.push_str("\n  ");
        }
        out.push_str(line);
        first = false;
    }
    out
}

fn format_json_array_entry(val: &Value) -> String {
    let val_pretty = serde_json::to_string_pretty(val).unwrap_or_default();
    let mut out = String::with_capacity(val_pretty.len() + 8);
    let mut first = true;
    for line in val_pretty.split('\n') {
        if !first {
            out.push('\n');
        }
        out.push_str("  ");
        out.push_str(line);
        first = false;
    }
    out
}

fn find_json_key_line(lines: &[&str], cursor: &mut usize, key: &str) -> usize {
    let key_json = serde_json::to_string(key).unwrap_or_default();
    let check_line = |line: &str| -> bool {
        let mut offset = 0usize;
        while let Some(pos) = line[offset..].find(&key_json) {
            let after = &line[offset + pos + key_json.len()..];
            if after.trim_start().starts_with(':') {
                return true;
            }
            offset += pos + key_json.len();
        }
        false
    };

    for (idx, line) in lines.iter().enumerate().skip(*cursor) {
        if check_line(line) {
            *cursor = idx + 1;
            return idx + 1;
        }
    }
    for (idx, line) in lines.iter().enumerate().take(*cursor) {
        if check_line(line) {
            return idx + 1;
        }
    }
    1
}

pub fn chunk_json(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    if let Ok(parsed) = serde_json::from_str::<Value>(text) {
        let lines: Vec<&str> = text.split('\n').collect();

        if let Value::Object(map) = &parsed
            && map.len() > 1
        {
            let total = map.len();
            let mut chunks = Vec::new();
            let mut batch_entries: Vec<String> = Vec::new();
            let mut batch_keys: Vec<&str> = Vec::new();
            let mut batch_bytes = 0usize;
            let mut line_cursor = 0usize;

            for (i, (key, val)) in map.iter().enumerate() {
                let entry = format_json_object_entry(key, val);
                batch_bytes += entry.len() + if batch_entries.is_empty() { 0 } else { 2 };
                batch_entries.push(entry);
                batch_keys.push(key.as_str());

                if 4 + batch_bytes >= soft_limit || i == total - 1 {
                    let mut json_text = String::with_capacity(4 + batch_bytes);
                    json_text.push_str("{\n");
                    for (idx, entry) in batch_entries.iter().enumerate() {
                        if idx > 0 {
                            json_text.push_str(",\n");
                        }
                        json_text.push_str(entry);
                    }
                    json_text.push_str("\n}");

                    let found_start = find_json_key_line(&lines, &mut line_cursor, batch_keys[0]);
                    let ctx = if batch_keys.len() == 1 {
                        format!("key: \"{}\"", batch_keys[0])
                    } else {
                        format!("keys: {}", batch_keys.join(", "))
                    };
                    let json_lines = json_text.split('\n').count();
                    chunks.push(Chunk {
                        text: json_text,
                        start_line: found_start,
                        end_line: lines.len().min(found_start + json_lines),
                        context: ctx,
                        kind: "json_property".to_string(),
                    });

                    batch_entries.clear();
                    batch_keys.clear();
                    batch_bytes = 0;
                }
            }
            return chunks;
        }

        if let Value::Array(arr) = &parsed
            && arr.len() > 1
        {
            let total = arr.len();
            let mut chunks = Vec::new();
            let mut batch_entries: Vec<String> = Vec::new();
            let mut batch_bytes = 0usize;
            let mut batch_start_idx = 0usize;

            for (i, item) in arr.iter().enumerate() {
                let entry = format_json_array_entry(item);
                batch_bytes += entry.len() + if batch_entries.is_empty() { 0 } else { 2 };
                batch_entries.push(entry);

                if 4 + batch_bytes >= soft_limit || i == total - 1 {
                    let mut json_text = String::with_capacity(4 + batch_bytes);
                    json_text.push_str("[\n");
                    for (idx, entry) in batch_entries.iter().enumerate() {
                        if idx > 0 {
                            json_text.push_str(",\n");
                        }
                        json_text.push_str(entry);
                    }
                    json_text.push_str("\n]");

                    chunks.push(Chunk {
                        text: json_text,
                        start_line: 1,
                        end_line: lines.len(),
                        context: format!("items [{batch_start_idx}..{i}]"),
                        kind: "json_array_slice".to_string(),
                    });
                    batch_entries.clear();
                    batch_bytes = 0;
                    batch_start_idx = i + 1;
                }
            }
            return chunks;
        }
    }

    chunk_paragraphs(text, soft_limit, file_path)
}

pub fn chunk_jsonl(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_bytes = 0usize;
    let label = if file_path.is_empty() {
        "JSONL"
    } else {
        file_path
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let line_bytes = line.len() + 1;

        if current_bytes + line_bytes > soft_limit && !current_lines.is_empty() {
            chunks.push(Chunk {
                text: current_lines.join("\n"),
                start_line: current_start_line,
                end_line: line_num - 1,
                context: format!("{label} (records {current_start_line}-{})", line_num - 1),
                kind: "jsonl_records".to_string(),
            });
            current_lines = vec![line];
            current_start_line = line_num;
            current_bytes = line_bytes;
        } else {
            if current_lines.is_empty() {
                current_start_line = line_num;
            }
            current_lines.push(line);
            current_bytes += line_bytes;
        }
    }

    if !current_lines.is_empty() {
        chunks.push(Chunk {
            text: current_lines.join("\n"),
            start_line: current_start_line,
            end_line: lines.len(),
            context: format!("{label} (records {current_start_line}-{})", lines.len()),
            kind: "jsonl_records".to_string(),
        });
    }

    chunks
}

// ============================================================================
// 8. YAML CHUNKER
// ============================================================================

pub fn chunk_yaml(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    static RE_KEY: OnceLock<Regex> = OnceLock::new();
    let re_key = RE_KEY.get_or_init(|| Regex::new(r"^([A-Za-z0-9_.-]+):\s*(.*)$").unwrap());

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_context = if file_path.is_empty() {
        "YAML Document".to_string()
    } else {
        file_path.to_string()
    };

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       start_line: usize,
                       ctx: &str,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx.to_string(),
            kind: "yaml_section".to_string(),
        });
        lines_buf.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;

        if line.starts_with("---") {
            flush_chunk(
                line_num - 1,
                &mut current_lines,
                current_start_line,
                &current_context,
                &mut chunks,
            );
            current_start_line = line_num;
            current_context = "YAML Document".to_string();
        }

        if let Some(cap) = re_key.captures(line) {
            let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
                + current_lines.len().saturating_sub(1);
            if !current_lines.is_empty() && joined_len >= soft_limit / 2 {
                flush_chunk(
                    line_num - 1,
                    &mut current_lines,
                    current_start_line,
                    &current_context,
                    &mut chunks,
                );
                current_start_line = line_num;
            }
            current_context = format!("key: \"{}\"", &cap[1]);
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        current_start_line,
        &current_context,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 9. TOML & INI CHUNKER
// ============================================================================

pub fn chunk_toml_ini(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    static RE_SEC: OnceLock<Regex> = OnceLock::new();
    let re_sec = RE_SEC.get_or_init(|| Regex::new(r"^\[\[?([^\]]+)\]\]?").unwrap());

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_context = if file_path.is_empty() {
        "Config".to_string()
    } else {
        file_path.to_string()
    };

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       start_line: usize,
                       ctx: &str,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx.to_string(),
            kind: "config_section".to_string(),
        });
        lines_buf.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let trimmed = line.trim();

        if let Some(cap) = re_sec.captures(trimmed) {
            flush_chunk(
                line_num - 1,
                &mut current_lines,
                current_start_line,
                &current_context,
                &mut chunks,
            );
            current_start_line = line_num;
            current_context = format!("[{}]", &cap[1]);
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);

        let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
            + current_lines.len().saturating_sub(1);
        if trimmed.is_empty() && joined_len > soft_limit {
            flush_chunk(
                line_num,
                &mut current_lines,
                current_start_line,
                &current_context,
                &mut chunks,
            );
            current_start_line = line_num + 1;
        }
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        current_start_line,
        &current_context,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 10. HTML & XML CHUNKER
// ============================================================================

pub fn chunk_html_xml(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    static RE_OPEN: OnceLock<Regex> = OnceLock::new();
    static RE_CLOSE: OnceLock<Regex> = OnceLock::new();
    let re_open =
        RE_OPEN.get_or_init(|| Regex::new(r"^<([A-Za-z0-9_-]+)(?:\s+([^>]+))?>").unwrap());
    let re_close = RE_CLOSE.get_or_init(|| {
        Regex::new(r"(?i)</(?:section|article|main|table|form|script|style)>").unwrap()
    });

    let default_ctx = || {
        if file_path.is_empty() {
            "HTML/XML".to_string()
        } else {
            file_path.to_string()
        }
    };

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_context = default_ctx();

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       start_line: usize,
                       ctx: &str,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx.to_string(),
            kind: "markup_element".to_string(),
        });
        lines_buf.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let trimmed = line.trim();

        if let Some(cap) = re_open.captures(trimmed) {
            let tag_name = cap[1].to_ascii_lowercase();
            if matches!(
                tag_name.as_str(),
                "section"
                    | "article"
                    | "header"
                    | "footer"
                    | "main"
                    | "nav"
                    | "aside"
                    | "table"
                    | "form"
                    | "script"
                    | "style"
                    | "div"
                    | "component"
            ) {
                let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
                    + current_lines.len().saturating_sub(1);
                if !current_lines.is_empty() && joined_len >= soft_limit / 2 {
                    flush_chunk(
                        line_num - 1,
                        &mut current_lines,
                        current_start_line,
                        &current_context,
                        &mut chunks,
                    );
                    current_start_line = line_num;
                }
                current_context = format!("<{tag_name}>");
            }
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);

        if re_close.is_match(trimmed) {
            let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
                + current_lines.len().saturating_sub(1);
            if joined_len >= soft_limit / 2 {
                flush_chunk(
                    line_num,
                    &mut current_lines,
                    current_start_line,
                    &current_context,
                    &mut chunks,
                );
                current_start_line = line_num + 1;
                current_context = default_ctx();
            }
        }
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        current_start_line,
        &current_context,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 11. CSS / SCSS CHUNKER
// ============================================================================

pub fn chunk_css(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    let default_ctx = || {
        if file_path.is_empty() {
            "Stylesheet".to_string()
        } else {
            file_path.to_string()
        }
    };

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_context = default_ctx();

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       start_line: usize,
                       ctx: &str,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx.to_string(),
            kind: "css_rules".to_string(),
        });
        lines_buf.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let trimmed = line.trim();

        if trimmed.ends_with('{') && current_lines.is_empty() {
            current_context = trimmed
                .strip_suffix('{')
                .unwrap_or(trimmed)
                .trim()
                .to_string();
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);

        let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
            + current_lines.len().saturating_sub(1);
        if trimmed == "}" && joined_len >= soft_limit / 2 {
            flush_chunk(
                line_num,
                &mut current_lines,
                current_start_line,
                &current_context,
                &mut chunks,
            );
            current_start_line = line_num + 1;
            current_context = default_ctx();
        }
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        current_start_line,
        &current_context,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 12. LOGS & TRACES CHUNKER
// ============================================================================

pub fn chunk_logs(text: &str, soft_limit: usize, hard_limit: usize, file_path: &str) -> Vec<Chunk> {
    static RE_ENTRY: OnceLock<Regex> = OnceLock::new();
    let re_entry = RE_ENTRY.get_or_init(|| {
        Regex::new(r"(?i)^(?:\d{4}[-/.]\d{2}[-/.]\d{2}|\[\d{4}[-/.]\d{2}[-/.]\d{2}|\[?\d{1,2}:\d{2}:\d{2}|\[?(?:INFO|WARN|WARNING|ERROR|FATAL|DEBUG|TRACE|CRITICAL|SEVERE|NOTICE)\]?[:\s]|\w{3}\s+\d+\s+\d{2}:\d{2}:\d{2})").unwrap()
    });

    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_bytes = 0usize;
    let mut current_context = if file_path.is_empty() {
        "Log File".to_string()
    } else {
        file_path.to_string()
    };

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       bytes_buf: &mut usize,
                       start_line: usize,
                       ctx: &str,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx.to_string(),
            kind: "log_event".to_string(),
        });
        lines_buf.clear();
        *bytes_buf = 0;
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let line_bytes = line.len() + 1;
        let is_new_log_entry = re_entry.is_match(line);

        if is_new_log_entry && !current_lines.is_empty() {
            if current_bytes >= soft_limit || current_bytes >= 2048 {
                flush_chunk(
                    line_num - 1,
                    &mut current_lines,
                    &mut current_bytes,
                    current_start_line,
                    &current_context,
                    &mut chunks,
                );
                current_start_line = line_num;
                current_context = line
                    .chars()
                    .take(100)
                    .collect::<String>()
                    .trim()
                    .to_string();
            }
        } else if current_lines.is_empty() && is_new_log_entry {
            current_context = line
                .chars()
                .take(100)
                .collect::<String>()
                .trim()
                .to_string();
        } else if current_bytes + line_bytes > hard_limit && !current_lines.is_empty() {
            flush_chunk(
                line_num - 1,
                &mut current_lines,
                &mut current_bytes,
                current_start_line,
                &current_context,
                &mut chunks,
            );
            current_start_line = line_num;
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);
        current_bytes += line_bytes;
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        &mut current_bytes,
        current_start_line,
        &current_context,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 13. DIFFS & PATCHES CHUNKER
// ============================================================================

pub fn chunk_diff(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_context = if file_path.is_empty() {
        "Diff".to_string()
    } else {
        file_path.to_string()
    };

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       start_line: usize,
                       ctx: &str,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        if lines_buf.iter().all(|l| l.trim().is_empty()) {
            lines_buf.clear();
            return;
        }
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx.to_string(),
            kind: "diff_hunk".to_string(),
        });
        lines_buf.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;

        if line.starts_with("diff --git ") || line.starts_with("--- a/") {
            flush_chunk(
                line_num - 1,
                &mut current_lines,
                current_start_line,
                &current_context,
                &mut chunks,
            );
            current_start_line = line_num;
            current_context = line.trim().to_string();
        } else if line.starts_with("@@ ") {
            let joined_len = current_lines.iter().map(|l| l.len()).sum::<usize>()
                + current_lines.len().saturating_sub(1);
            if !current_lines.is_empty() && joined_len >= soft_limit / 2 {
                flush_chunk(
                    line_num - 1,
                    &mut current_lines,
                    current_start_line,
                    &current_context,
                    &mut chunks,
                );
                current_start_line = line_num;
            }
            current_context = line.trim().to_string();
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        current_start_line,
        &current_context,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// 14. PROSE & PLAIN TEXT CHUNKER (FALLBACK)
// ============================================================================

pub fn chunk_paragraphs(text: &str, soft_limit: usize, file_path: &str) -> Vec<Chunk> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut chunks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut current_start_line = 1usize;
    let mut current_bytes = 0usize;
    let mut topic_sentence = String::new();

    let flush_chunk = |end_line: usize,
                       lines_buf: &mut Vec<&str>,
                       bytes_buf: &mut usize,
                       topic: &mut String,
                       start_line: usize,
                       out: &mut Vec<Chunk>| {
        if lines_buf.is_empty() {
            return;
        }
        let ctx = if !topic.is_empty() {
            topic.clone()
        } else if !file_path.is_empty() {
            file_path.to_string()
        } else {
            "Text Section".to_string()
        };
        out.push(Chunk {
            text: lines_buf.join("\n"),
            start_line,
            end_line,
            context: ctx,
            kind: "paragraph_block".to_string(),
        });
        lines_buf.clear();
        *bytes_buf = 0;
        topic.clear();
    };

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1;
        let line_bytes = line.len() + 1;
        let trimmed = line.trim();

        if topic_sentence.is_empty() && !trimmed.is_empty() {
            topic_sentence = trimmed.chars().take(80).collect();
        }

        if current_bytes + line_bytes > soft_limit
            && trimmed.is_empty()
            && !current_lines.is_empty()
        {
            flush_chunk(
                line_num,
                &mut current_lines,
                &mut current_bytes,
                &mut topic_sentence,
                current_start_line,
                &mut chunks,
            );
            current_start_line = line_num + 1;
            continue;
        }

        if current_lines.is_empty() {
            current_start_line = line_num;
        }
        current_lines.push(line);
        current_bytes += line_bytes;
    }

    flush_chunk(
        lines.len(),
        &mut current_lines,
        &mut current_bytes,
        &mut topic_sentence,
        current_start_line,
        &mut chunks,
    );
    chunks
}

// ============================================================================
// CONTEXTUAL SNIPPET GENERATOR
// ============================================================================

/// Generate an intelligent, context-expanding search snippet.
/// If `body` fits within `max_bytes`, returns the complete chunk intact.
/// Otherwise expands outward from the best matching line to clean line boundaries.
pub fn generate_context_snippet(
    body: &str,
    query_list: &[String],
    context: &str,
    start_line: usize,
    _end_line: usize,
    max_bytes: usize,
) -> String {
    if body.is_empty() {
        return String::new();
    }
    if body.len() <= max_bytes {
        return body.to_string();
    }

    let lines: Vec<&str> = body.split('\n').collect();
    let lower_queries: Vec<String> = query_list
        .iter()
        .filter(|q| !q.is_empty())
        .map(|q| q.to_lowercase())
        .collect();

    let mut best_line_idx: Option<usize> = None;
    let mut max_hits = 0usize;

    for (i, line) in lines.iter().enumerate() {
        let l = line.to_lowercase();
        let hits = lower_queries
            .iter()
            .filter(|q| l.contains(q.as_str()))
            .count();
        if hits > max_hits {
            max_hits = hits;
            best_line_idx = Some(i);
        }
    }

    let best_idx = best_line_idx.unwrap_or(0);
    let mut start_idx = best_idx;
    let mut end_idx = best_idx;
    let mut current_bytes = lines[best_idx].len() + 1;
    let budget = max_bytes.saturating_sub(250);

    let mut can_expand_up = true;
    let mut can_expand_down = true;

    while (can_expand_up || can_expand_down) && current_bytes < budget {
        if can_expand_up && start_idx > 0 {
            let prev_bytes = lines[start_idx - 1].len() + 1;
            if current_bytes + prev_bytes <= budget {
                start_idx -= 1;
                current_bytes += prev_bytes;
            } else {
                can_expand_up = false;
            }
        } else {
            can_expand_up = false;
        }

        if can_expand_down && end_idx + 1 < lines.len() {
            let next_bytes = lines[end_idx + 1].len() + 1;
            if current_bytes + next_bytes <= budget {
                end_idx += 1;
                current_bytes += next_bytes;
            } else {
                can_expand_down = false;
            }
        } else {
            can_expand_down = false;
        }
    }

    let base_line = start_line.max(1);
    let from_line = base_line + start_idx;
    let to_line = base_line + end_idx;
    let ctx_label = if context.is_empty() {
        String::new()
    } else {
        format!(" [{context}]")
    };

    let mut parts = Vec::new();
    if start_idx > 0 {
        parts.push(format!(
            "... [{start_idx} lines above omitted; showing lines {from_line}-{to_line}{ctx_label}]"
        ));
    }
    parts.push(lines[start_idx..=end_idx].join("\n"));
    if end_idx + 1 < lines.len() {
        parts.push(format!(
            "... [{} lines below omitted]",
            lines.len() - 1 - end_idx
        ));
    }

    parts.join("\n")
}
