use crate::markdown::truncate_utf8_bytes;
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

/// Default maximum byte budget for compact structural file outlines.
pub const MAX_OUTLINE_BYTES: usize = 1500;

/// Maximum UTF-8 byte length of a single formatted signature line in [`extract_outline`].
const MAX_SIGNATURE_BYTES: usize = 120;

/// Minimum budget required to render a meaningful outline header.
const MIN_OUTLINE_BYTES: usize = 32;

/// A structural symbol extracted from a source or configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    pub line: usize,
    pub kind: &'static str,
    pub signature: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    JsTs,
    Python,
    Go,
    JvmCsharp,
    CCpp { header: bool },
    Shell,
    Sql,
    Markdown,
    Json,
    Yaml,
    Toml,
}

fn detect_lang(path: &Path) -> Option<Lang> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some(Lang::Rust),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" => Some(Lang::JsTs),
        "py" | "pyw" => Some(Lang::Python),
        "go" => Some(Lang::Go),
        "cs" | "java" | "kt" | "kts" | "scala" => Some(Lang::JvmCsharp),
        "c" | "cpp" | "cc" | "cxx" => Some(Lang::CCpp { header: false }),
        "h" | "hpp" | "hh" => Some(Lang::CCpp { header: true }),
        "ps1" | "psm1" | "sh" | "bash" => Some(Lang::Shell),
        "sql" => Some(Lang::Sql),
        "md" | "markdown" => Some(Lang::Markdown),
        "json" => Some(Lang::Json),
        "yaml" | "yml" => Some(Lang::Yaml),
        "toml" => Some(Lang::Toml),
        _ => None,
    }
}

fn normalize_signature(raw: &str) -> String {
    raw.replace(['\r', '\n'], " ").trim().to_string()
}

fn cap_signature(sig: &str) -> String {
    let single = normalize_signature(sig);
    if single.len() <= MAX_SIGNATURE_BYTES {
        single
    } else {
        let prefix = truncate_utf8_bytes(&single, MAX_SIGNATURE_BYTES.saturating_sub(3));
        format!("{prefix}...")
    }
}

fn re_rs_fn() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"^(?:pub(?:\s*\([^)]*\))?\s+)?(?:(?:async|unsafe|const)\s+)*(?:extern(?:\s+"[^"]*")?\s+)?fn\s+[A-Za-z_][A-Za-z0-9_]*"#,
        )
        .unwrap()
    })
}

fn re_rs_struct() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:pub(?:\s*\([^)]*\))?\s+)?struct\s+[A-Za-z_][A-Za-z0-9_]*").unwrap()
    })
}

fn re_rs_enum() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:pub(?:\s*\([^)]*\))?\s+)?enum\s+[A-Za-z_][A-Za-z0-9_]*").unwrap()
    })
}

fn re_rs_trait() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:pub(?:\s*\([^)]*\))?\s+)?(?:unsafe\s+)?trait\s+[A-Za-z_][A-Za-z0-9_]*")
            .unwrap()
    })
}

fn re_rs_impl() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:unsafe\s+)?impl(?:\s*<|\s+[A-Za-z_:(])").unwrap())
}

fn re_rs_mod() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*").unwrap()
    })
}

fn re_rs_macro() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^macro_rules!\s+[A-Za-z_][A-Za-z0-9_]*").unwrap())
}

fn re_js_fn() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:export\s+(?:default\s+)?)?(?:declare\s+)?(?:async\s+)?function\b(?:\s*\*?\s*[A-Za-z_$][A-Za-z0-9_$]*|\s*\()",
        )
        .unwrap()
    })
}

fn re_js_class() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:export\s+(?:default\s+)?)?(?:declare\s+)?(?:abstract\s+)?class\s+[A-Za-z_$][A-Za-z0-9_$]*",
        )
        .unwrap()
    })
}

fn re_js_interface() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:export\s+)?(?:declare\s+)?interface\s+[A-Za-z_$][A-Za-z0-9_$]*").unwrap()
    })
}

fn re_js_type() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:export\s+)?(?:declare\s+)?type\s+[A-Za-z_$][A-Za-z0-9_$]*\s*(?:<[^>]*>)?\s*=",
        )
        .unwrap()
    })
}

fn re_js_enum() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:export\s+)?(?:declare\s+)?(?:const\s+)?enum\s+[A-Za-z_$][A-Za-z0-9_$]*")
            .unwrap()
    })
}

fn re_js_arrow() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:export\s+)?(?:const|let|var)\s+[A-Za-z_$][A-Za-z0-9_$]*(?:\s*:\s*(?:[^=]|=>)+)?\s*=\s*(?:async\s+)?(?:\([^)]*\)|[A-Za-z_$][A-Za-z0-9_$]*)\s*(?::\s*[^=>{]+)?\s*=>",
        )
        .unwrap()
    })
}

fn re_py_def() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:async\s+)?def\s+[A-Za-z_][A-Za-z0-9_]*\s*\(").unwrap())
}

fn re_py_class() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^class\s+[A-Za-z_][A-Za-z0-9_]*\s*(?:\(|:)").unwrap())
}

fn re_go_func() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^func\s+(?:\([^)]*\)\s*)?[A-Za-z_][A-Za-z0-9_]*\s*(?:\[[^\]]*\])?\s*\(")
            .unwrap()
    })
}

fn re_go_struct() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^type\s+[A-Za-z_][A-Za-z0-9_]*\s*(?:\[[^\]]*\])?\s*struct\b").unwrap()
    })
}

fn re_go_interface() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^type\s+[A-Za-z_][A-Za-z0-9_]*\s*(?:\[[^\]]*\])?\s*interface\b").unwrap()
    })
}

fn re_jvm_type() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:(?:public|private|protected|internal|file|static|abstract|sealed|final|partial|readonly|ref|open|data|value|case|inner|implicit|override)\s+)*(class|interface|enum(?:\s+class)?|record(?:\s+struct)?|struct|trait|object)\s+[A-Za-z_][A-Za-z0-9_]*",
        )
        .unwrap()
    })
}

fn re_kt_fun() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:(?:public|private|protected|internal|override|open|abstract|final|suspend|inline|operator|infix|tailrec|actual|expect|external)\s+)*fun\s+(?:<[^>]+>\s+)?(?:[A-Za-z_][A-Za-z0-9_]*\.)?[A-Za-z_][A-Za-z0-9_]*\s*\(",
        )
        .unwrap()
    })
}

fn re_scala_def() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:(?:public|private|protected|override|abstract|final|implicit|inline|lazy)\s+)*def\s+[A-Za-z_][A-Za-z0-9_]*",
        )
        .unwrap()
    })
}

fn re_jvm_method_mod() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:(?:public|private|protected|internal|static|virtual|override|abstract|async|sealed|final|new|extern|unsafe|synchronized|native|default|partial)\s+)+(?:[A-Za-z_][A-Za-z0-9_<>,.\[\]\?\s]*\s+)?[A-Za-z_][A-Za-z0-9_]*(?:<[^>]+>)?\s*\(",
        )
        .unwrap()
    })
}

fn re_jvm_method_unmod() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^[A-Za-z_][A-Za-z0-9_<>,.\[\]\?]*(?:\s*<[^>]+>)?\s+[A-Za-z_][A-Za-z0-9_]*(?:<[^>]+>)?\s*\([^)]*\)\s*(?:where\b|\{|=>|;|throws\b|:|$)",
        )
        .unwrap()
    })
}

fn re_cpp_ns() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:inline\s+)?namespace\s+[A-Za-z_][A-Za-z0-9_:]*").unwrap())
}

fn re_cpp_class() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:template\s*<[^>]*>\s*)?class\s+[A-Za-z_][A-Za-z0-9_]*(?:\s+final)?\s*(?::|\{|$)",
        )
        .unwrap()
    })
}

fn re_cpp_struct() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:typedef\s+)?(?:template\s*<[^>]*>\s*)?struct\s+[A-Za-z_][A-Za-z0-9_]*(?:\s+final)?\s*(?::|\{|$)",
        )
        .unwrap()
    })
}

fn re_cpp_enum() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:typedef\s+)?enum\s+(?:class\s+|struct\s+)?[A-Za-z_][A-Za-z0-9_]*(?:\s*:\s*[A-Za-z_][A-Za-z0-9_:\s]*)?\s*(?:\{|$)",
        )
        .unwrap()
    })
}

fn re_cpp_fn() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"^(?:template\s*<[^>]*>\s*)?(?:(?:static|inline|virtual|explicit|extern(?:\s+"[^"]*")?|constexpr|consteval|constinit|friend)\s+)*(?:(?:[A-Za-z_][A-Za-z0-9_:<>]*[\s*&]+)+(?:[A-Za-z_][A-Za-z0-9_]*::)*~?(?:[A-Za-z_][A-Za-z0-9_]*|operator\s*[^\s(]+)|(?:[A-Za-z_][A-Za-z0-9_<>]*::)+~?[A-Za-z_][A-Za-z0-9_]*)\s*\("#,
        )
        .unwrap()
    })
}

fn re_sh_fn_kw() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^function\s+[A-Za-z_][A-Za-z0-9_:-]*(?:\s*\([^)]*\))?(?:\s*\{|\s*$)").unwrap()
    })
}

fn re_sh_fn_paren() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_-]*\s*\(\s*\)\s*(?:\{|$)").unwrap())
}

fn re_sql_create() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^CREATE\s+(?:OR\s+REPLACE\s+|TEMP(?:ORARY)?\s+|UNIQUE\s+|MATERIALIZED\s+|CLUSTERED\s+|NONCLUSTERED\s+|GLOBAL\s+|LOCAL\s+)*(TABLE|VIEW|INDEX|FUNCTION|PROCEDURE)\b",
        )
        .unwrap()
    })
}

fn re_md_heading() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^#{1,3}\s+\S").unwrap())
}

fn re_json_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"^"(?:[^"\\]|\\.)*"\s*:"#).unwrap())
}

fn re_yaml_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"^(?:[A-Za-z0-9_.-]+|"[^"]+"|'[^']+')\s*:(?:\s|$)"#).unwrap())
}

fn re_toml_section() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[{1,2}[^\]]+\]{1,2}\s*(?:#.*)?$").unwrap())
}

fn re_toml_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"^(?:[A-Za-z0-9_-]+|"[^"]+"|'[^']+')\s*="#).unwrap())
}

fn starts_with_control_kw(trimmed: &str) -> bool {
    let first_word = trimmed
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    matches!(
        first_word,
        "if" | "else"
            | "for"
            | "foreach"
            | "while"
            | "switch"
            | "catch"
            | "return"
            | "throw"
            | "await"
            | "yield"
            | "new"
            | "delete"
            | "case"
            | "assert"
            | "using"
            | "import"
            | "package"
            | "namespace"
            | "lock"
            | "fixed"
            | "checked"
            | "unchecked"
            | "sizeof"
            | "typeof"
            | "alignof"
            | "decltype"
            | "nameof"
            | "typedef"
            | "friend"
            | "goto"
            | "var"
            | "val"
            | "super"
            | "this"
    )
}

fn has_assignment_before_paren(trimmed: &str) -> bool {
    match trimmed.find('(') {
        Some(idx) => {
            let prefix = &trimmed[..idx];
            prefix.contains('=') && !prefix.contains("operator")
        }
        None => false,
    }
}

fn extract_rust(trimmed: &str) -> Option<&'static str> {
    if re_rs_fn().is_match(trimmed) {
        Some("fn")
    } else if re_rs_struct().is_match(trimmed) {
        Some("struct")
    } else if re_rs_enum().is_match(trimmed) {
        Some("enum")
    } else if re_rs_trait().is_match(trimmed) {
        Some("trait")
    } else if re_rs_impl().is_match(trimmed) {
        Some("impl")
    } else if re_rs_mod().is_match(trimmed) {
        Some("mod")
    } else if re_rs_macro().is_match(trimmed) {
        Some("macro")
    } else {
        None
    }
}

fn extract_jsts(trimmed: &str) -> Option<&'static str> {
    if re_js_fn().is_match(trimmed) {
        Some("function")
    } else if re_js_class().is_match(trimmed) {
        Some("class")
    } else if re_js_interface().is_match(trimmed) {
        Some("interface")
    } else if re_js_type().is_match(trimmed) {
        Some("type")
    } else if re_js_enum().is_match(trimmed) {
        Some("enum")
    } else if re_js_arrow().is_match(trimmed) {
        Some("function")
    } else {
        None
    }
}

fn extract_go(trimmed: &str) -> Option<&'static str> {
    if re_go_func().is_match(trimmed) {
        Some("func")
    } else if re_go_struct().is_match(trimmed) {
        Some("struct")
    } else if re_go_interface().is_match(trimmed) {
        Some("interface")
    } else {
        None
    }
}

fn extract_jvm_csharp(trimmed: &str) -> Option<&'static str> {
    if let Some(caps) = re_jvm_type().captures(trimmed) {
        let kw = caps.get(1).map_or("", |m| m.as_str());
        return Some(if kw.starts_with("enum") {
            "enum"
        } else if kw.starts_with("record") {
            "record"
        } else {
            match kw {
                "class" => "class",
                "interface" => "interface",
                "struct" => "struct",
                "trait" => "trait",
                "object" => "object",
                _ => "type",
            }
        });
    }
    if re_kt_fun().is_match(trimmed) || re_scala_def().is_match(trimmed) {
        return Some("method");
    }
    if starts_with_control_kw(trimmed) || has_assignment_before_paren(trimmed) {
        return None;
    }
    if re_jvm_method_mod().is_match(trimmed) || re_jvm_method_unmod().is_match(trimmed) {
        Some("method")
    } else {
        None
    }
}

fn extract_c_cpp(trimmed: &str, is_header: bool) -> Option<&'static str> {
    if trimmed.starts_with('#') {
        return None;
    }
    if re_cpp_ns().is_match(trimmed) {
        return Some("namespace");
    }
    if re_cpp_class().is_match(trimmed) {
        return Some("class");
    }
    if re_cpp_struct().is_match(trimmed) {
        return Some("struct");
    }
    if re_cpp_enum().is_match(trimmed) {
        return Some("enum");
    }
    if starts_with_control_kw(trimmed) || has_assignment_before_paren(trimmed) {
        return None;
    }
    if !is_header
        && trimmed.ends_with(';')
        && !trimmed.ends_with("= 0;")
        && !trimmed.ends_with("= default;")
        && !trimmed.ends_with("= delete;")
    {
        return None;
    }
    if is_header
        && trimmed.ends_with(';')
        && trimmed.contains('"')
        && !trimmed.contains("extern \"")
    {
        return None;
    }
    if re_cpp_fn().is_match(trimmed) {
        Some("function")
    } else {
        None
    }
}

fn parse_fence_open(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    if first == '`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_fence_close(trimmed: &str, fence_char: char, fence_len: usize) -> bool {
    if !trimmed.starts_with(fence_char) {
        return false;
    }
    let count = trimmed.chars().take_while(|&c| c == fence_char).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

fn toggle_python_triple_quote(line: &str, active: &mut Option<&'static str>) -> bool {
    if let Some(delim) = *active {
        if !line.matches(delim).count().is_multiple_of(2) {
            *active = None;
        }
        return true;
    }
    let trimmed = line.trim();
    for delim in ["\"\"\"", "'''"] {
        if trimmed.starts_with(delim) {
            if !line.matches(delim).count().is_multiple_of(2) {
                *active = Some(delim);
            }
            return true;
        }
    }
    false
}

/// Extract structural outline entries from `content` based on `path`'s extension.
pub fn extract_entries(path: &Path, content: &str) -> Vec<OutlineEntry> {
    let Some(lang) = detect_lang(path) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    let mut in_block_comment = false;
    let mut py_triple: Option<&'static str> = None;
    let mut md_fence: Option<(char, usize)> = None;
    let mut json_stack: Vec<char> = Vec::new();
    let mut json_in_string = false;
    let mut json_escaped = false;
    let mut toml_in_section = false;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_num = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        match lang {
            Lang::Rust | Lang::JsTs | Lang::Go | Lang::JvmCsharp | Lang::CCpp { .. } => {
                if in_block_comment {
                    if trimmed.contains("*/") {
                        in_block_comment = false;
                    }
                    continue;
                }
                if trimmed.starts_with("/*") {
                    if !trimmed.contains("*/") {
                        in_block_comment = true;
                    }
                    continue;
                }
                if trimmed.starts_with("//") || trimmed.starts_with('*') {
                    continue;
                }
                let kind = match lang {
                    Lang::Rust => extract_rust(trimmed),
                    Lang::JsTs => extract_jsts(trimmed),
                    Lang::Go => extract_go(trimmed),
                    Lang::JvmCsharp => extract_jvm_csharp(trimmed),
                    Lang::CCpp { header } => extract_c_cpp(trimmed, header),
                    _ => None,
                };
                if let Some(kind) = kind {
                    entries.push(OutlineEntry {
                        line: line_num,
                        kind,
                        signature: normalize_signature(trimmed),
                    });
                }
            }
            Lang::Python => {
                if toggle_python_triple_quote(raw_line, &mut py_triple) || trimmed.starts_with('#')
                {
                    continue;
                }
                let kind = if re_py_def().is_match(trimmed) {
                    Some("def")
                } else if re_py_class().is_match(trimmed) {
                    Some("class")
                } else {
                    None
                };
                if let Some(kind) = kind {
                    entries.push(OutlineEntry {
                        line: line_num,
                        kind,
                        signature: normalize_signature(trimmed),
                    });
                }
            }
            Lang::Shell => {
                if trimmed.starts_with('#') {
                    continue;
                }
                if re_sh_fn_kw().is_match(trimmed) || re_sh_fn_paren().is_match(trimmed) {
                    entries.push(OutlineEntry {
                        line: line_num,
                        kind: "function",
                        signature: normalize_signature(trimmed),
                    });
                }
            }
            Lang::Sql => {
                if in_block_comment {
                    if trimmed.contains("*/") {
                        in_block_comment = false;
                    }
                    continue;
                }
                if trimmed.starts_with("/*") {
                    if !trimmed.contains("*/") {
                        in_block_comment = true;
                    }
                    continue;
                }
                if trimmed.starts_with("--") {
                    continue;
                }
                if let Some(caps) = re_sql_create().captures(trimmed) {
                    let obj = caps.get(1).map_or("", |m| m.as_str()).to_ascii_uppercase();
                    let kind = match obj.as_str() {
                        "TABLE" => "table",
                        "VIEW" => "view",
                        "INDEX" => "index",
                        "FUNCTION" => "function",
                        "PROCEDURE" => "procedure",
                        _ => "sql",
                    };
                    entries.push(OutlineEntry {
                        line: line_num,
                        kind,
                        signature: normalize_signature(trimmed),
                    });
                }
            }
            Lang::Markdown => {
                if let Some((fc, flen)) = md_fence {
                    if is_fence_close(trimmed, fc, flen) {
                        md_fence = None;
                    }
                    continue;
                }
                if let Some(open) = parse_fence_open(trimmed) {
                    md_fence = Some(open);
                    continue;
                }
                if re_md_heading().is_match(trimmed) {
                    entries.push(OutlineEntry {
                        line: line_num,
                        kind: "heading",
                        signature: normalize_signature(trimmed),
                    });
                }
            }
            Lang::Json => {
                let mut matched_on_line = false;
                for (byte_idx, ch) in raw_line.char_indices() {
                    if json_in_string {
                        if json_escaped {
                            json_escaped = false;
                        } else if ch == '\\' {
                            json_escaped = true;
                        } else if ch == '"' {
                            json_in_string = false;
                        }
                        continue;
                    }
                    match ch {
                        '"' => {
                            if !matched_on_line
                                && json_stack.as_slice() == ['{']
                                && re_json_key().is_match(&raw_line[byte_idx..])
                            {
                                entries.push(OutlineEntry {
                                    line: line_num,
                                    kind: "key",
                                    signature: normalize_signature(trimmed),
                                });
                                matched_on_line = true;
                            }
                            json_in_string = true;
                        }
                        '{' | '[' => json_stack.push(ch),
                        '}' if json_stack.last() == Some(&'{') => {
                            json_stack.pop();
                        }
                        ']' if json_stack.last() == Some(&'[') => {
                            json_stack.pop();
                        }
                        _ => {}
                    }
                }
            }
            Lang::Yaml => {
                if trimmed.starts_with('#') || trimmed == "---" || trimmed == "..." {
                    continue;
                }
                if !raw_line.starts_with(' ')
                    && !raw_line.starts_with('\t')
                    && re_yaml_key().is_match(raw_line)
                {
                    entries.push(OutlineEntry {
                        line: line_num,
                        kind: "key",
                        signature: normalize_signature(trimmed),
                    });
                }
            }
            Lang::Toml => {
                if trimmed.starts_with('#') {
                    continue;
                }
                if re_toml_section().is_match(trimmed) {
                    toml_in_section = true;
                    entries.push(OutlineEntry {
                        line: line_num,
                        kind: "section",
                        signature: normalize_signature(trimmed),
                    });
                } else if !toml_in_section && re_toml_key().is_match(trimmed) {
                    entries.push(OutlineEntry {
                        line: line_num,
                        kind: "key",
                        signature: normalize_signature(trimmed),
                    });
                }
            }
        }
    }

    entries
}

/// Format a compact, byte-bounded structural outline for `content`.
///
/// Returns `None` when no symbols are extracted or `max_bytes < 32`.
pub fn extract_outline(path: &Path, content: &str, max_bytes: usize) -> Option<String> {
    if max_bytes < MIN_OUTLINE_BYTES {
        return None;
    }

    #[cfg(feature = "treesitter")]
    if let Some(skel) =
        crate::cast_chunker::extract_ast_skeleton(&path.to_string_lossy(), content, max_bytes)
    {
        return Some(skel);
    }

    let entries = extract_entries(path, content);
    if entries.is_empty() {
        return None;
    }

    let total = entries.len();
    let total_lines = content.lines().count();
    let header = format!("[outline: {total} symbols, {total_lines} lines]");
    if header.len() >= max_bytes {
        return Some(truncate_utf8_bytes(&header, max_bytes).to_string());
    }

    let formatted_lines: Vec<String> = entries
        .iter()
        .map(|entry| format!("\nL{}: {}", entry.line, cap_signature(&entry.signature)))
        .collect();

    let mut out = header;
    let mut included = 0usize;

    for (idx, line_str) in formatted_lines.iter().enumerate() {
        let remaining_after = total - (idx + 1);
        let suffix_len = if remaining_after > 0 {
            format!("\n... (+{remaining_after} more symbols)").len()
        } else {
            0
        };
        if out.len() + line_str.len() + suffix_len <= max_bytes {
            out.push_str(line_str);
            included += 1;
        } else {
            break;
        }
    }

    let omitted = total - included;
    if omitted > 0 {
        if included == 0 && total == 1 {
            let combined = format!("{out}{}", formatted_lines[0]);
            return Some(truncate_utf8_bytes(&combined, max_bytes).to_string());
        }
        let suffix = format!("\n... (+{omitted} more symbols)");
        if out.len() + suffix.len() <= max_bytes {
            out.push_str(&suffix);
        }
    }

    Some(out)
}
