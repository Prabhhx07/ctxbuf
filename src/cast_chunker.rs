use crate::chunker::{Chunk, ChunkOptions};
use std::path::Path;
use tree_sitter::{Language, Node, Parser};

const MAX_AST_BYTES: usize = 512 * 1024;
const PARSE_TIMEOUT_MICROS: u64 = 50_000;

pub fn language_for_format(format: &str, path: &str) -> Option<(&'static str, Language)> {
    match format {
        "rust" => Some(("rust", tree_sitter_rust::LANGUAGE.into())),
        "typescript" => {
            let lower = path.to_ascii_lowercase();
            if lower.ends_with(".tsx") {
                Some(("tsx", tree_sitter_typescript::LANGUAGE_TSX.into()))
            } else {
                Some((
                    "typescript",
                    tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                ))
            }
        }
        "javascript" => Some(("javascript", tree_sitter_javascript::LANGUAGE.into())),
        "python" => Some(("python", tree_sitter_python::LANGUAGE.into())),
        "go" => Some(("go", tree_sitter_go::LANGUAGE.into())),
        "csharp" => Some(("csharp", tree_sitter_c_sharp::LANGUAGE.into())),
        "c_cpp" => Some(("cpp", tree_sitter_cpp::LANGUAGE.into())),
        _ => None,
    }
}

fn is_minified(content: &str) -> bool {
    let mut lines = content.lines();
    let first = lines.next().unwrap_or("");
    first.len() > 400 && lines.take(4).count() == 0
}

fn node_scope_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    if let Some(name_node) = node.child_by_field_name("name") {
        let s = name_node.utf8_text(src).ok()?.trim();
        if !s.is_empty() {
            return Some(s.to_string());
        }
    }
    if node.kind() == "impl_item"
        && let Some(ty) = node.child_by_field_name("type")
    {
        let s = ty.utf8_text(src).ok()?.trim();
        if !s.is_empty() {
            return Some(format!("impl {s}"));
        }
    }
    None
}

fn collect_ast_chunks(
    node: Node<'_>,
    src: &[u8],
    scope: &str,
    max_bytes: usize,
    lang_tag: &str,
    out: &mut Vec<Chunk>,
) {
    let start_b = node.start_byte();
    let end_b = node.end_byte();
    if end_b <= start_b {
        return;
    }
    let slice = &src[start_b..end_b];
    let text = String::from_utf8_lossy(slice).into_owned();
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;

    let next_scope = match node_scope_name(node, src) {
        Some(name) if !scope.is_empty() => format!("{scope}::{name}"),
        Some(name) => name,
        None => scope.to_string(),
    };

    if slice.len() <= max_bytes || node.named_child_count() == 0 {
        out.push(Chunk {
            text,
            start_line,
            end_line,
            context: if next_scope.is_empty() {
                scope.to_string()
            } else {
                next_scope
            },
            kind: format!("ast_{lang_tag}"),
        });
        return;
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_ast_chunks(child, src, &next_scope, max_bytes, lang_tag, out);
    }
}

/// Structural cAST chunker (arXiv:2506.15655): recursive AST split + greedy sibling merge.
pub fn chunk_ast(content: &str, opts: ChunkOptions<'_>, format: &str) -> Option<Vec<Chunk>> {
    if content.is_empty() || content.len() > MAX_AST_BYTES || is_minified(content) {
        return None;
    }
    let (lang_tag, language) = language_for_format(format, opts.path)?;
    let mut parser = Parser::new();
    parser.set_language(&language).ok()?;
    #[allow(deprecated)]
    parser.set_timeout_micros(PARSE_TIMEOUT_MICROS);

    let tree = parser.parse(content, None)?;
    let root = tree.root_node();
    let file_label = Path::new(opts.path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(opts.path);

    let mut raw_chunks = Vec::new();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        collect_ast_chunks(
            child,
            content.as_bytes(),
            file_label,
            opts.max_bytes.max(512),
            lang_tag,
            &mut raw_chunks,
        );
    }

    if raw_chunks.is_empty() {
        return None;
    }

    // Greedy sibling merge under max_bytes when consecutive chunks are close.
    let mut merged: Vec<Chunk> = Vec::with_capacity(raw_chunks.len());
    for ch in raw_chunks {
        if let Some(prev) = merged.last_mut()
            && prev.text.len() + ch.text.len() + 2 <= opts.max_bytes
            && ch.start_line.saturating_sub(prev.end_line) <= 4
        {
            prev.text.push('\n');
            prev.text.push_str(&ch.text);
            prev.end_line = prev.end_line.max(ch.end_line);
            continue;
        }
        merged.push(ch);
    }

    Some(merged)
}

const SKELETON_TIMEOUT_MICROS: u64 = 60_000;

fn is_import_kind(kind: &str) -> bool {
    matches!(
        kind,
        "use_declaration"
            | "import_statement"
            | "import_from_statement"
            | "import_declaration"
            | "preproc_include"
            | "using_directive"
    )
}

fn collect_imports_line(root: Node<'_>, src: &[u8]) -> Option<String> {
    let mut items = Vec::new();
    let mut total_found = 0usize;
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if !is_import_kind(child.kind()) {
            continue;
        }
        total_found += 1;
        if items.len() >= 8 {
            continue;
        }
        let Ok(raw) = child.utf8_text(src) else {
            continue;
        };
        let norm = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let trimmed: String = norm.chars().take(48).collect();
        if !trimmed.is_empty() {
            items.push(trimmed);
        }
    }
    if items.is_empty() {
        return None;
    }
    let mut line = String::from("Imports: ");
    let mut shown = 0usize;
    for (idx, imp) in items.iter().enumerate() {
        let sep = if idx == 0 { "" } else { "; " };
        if line.len() + sep.len() + imp.len() > 240 {
            break;
        }
        line.push_str(sep);
        line.push_str(imp);
        shown += 1;
    }
    if shown == 0 {
        return None;
    }
    if total_found > shown {
        line.push_str(&format!(" (+{} more)", total_found - shown));
    }
    Some(line)
}

fn is_skeleton_decl_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "impl_item"
            | "mod_item"
            | "function_declaration"
            | "method_definition"
            | "class_declaration"
            | "interface_declaration"
            | "type_alias_declaration"
            | "function_definition"
            | "class_definition"
            | "method_declaration"
            | "type_declaration"
            | "namespace_definition"
            | "class_specifier"
            | "struct_specifier"
    )
}

fn detect_ast_tags(text: &str) -> Vec<&'static str> {
    let mut tags = Vec::new();
    if text.contains("async ") || text.contains("async fn") || text.contains("async def") {
        tags.push("[async]");
    }
    if text.starts_with("pub ") || text.contains("export ") || text.contains("public ") {
        tags.push("[pub]");
    }
    if text.contains("#[test]") || text.contains("fn test_") || text.contains("def test_") {
        tags.push("[test]");
    }
    if text.contains("unsafe ") {
        tags.push("[unsafe]");
    }
    if text.contains("&mut self") || text.contains("self.") {
        tags.push("[mut]");
    }
    if text.contains("fs::")
        || text.contains("File::")
        || text.contains("Command::")
        || text.contains("ureq::")
        || text.contains("fetch(")
        || text.contains("open(")
        || text.contains("execute(")
    {
        tags.push("[io]");
    }
    tags
}

fn collect_skeleton_lines(node: Node<'_>, src: &[u8], depth: usize, out: &mut Vec<String>) {
    let kind = node.kind();
    let is_decl = is_skeleton_decl_kind(kind);
    if is_decl {
        let start_b = node.start_byte();
        let end_b = node.end_byte();
        if end_b > start_b {
            let full = String::from_utf8_lossy(&src[start_b..end_b]);
            let sig_raw = full
                .split(['{', ':'])
                .next()
                .unwrap_or(&full)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let sig: String = sig_raw.chars().take(100).collect();
            let tags = detect_ast_tags(&full);
            let tag_str = if tags.is_empty() {
                String::new()
            } else {
                format!(" {}", tags.join(""))
            };
            let indent = "  ".repeat(depth.min(3));
            let s_line = node.start_position().row + 1;
            let e_line = node.end_position().row + 1;
            out.push(format!("{indent}L{s_line}-L{e_line}: {sig}{tag_str}"));
        }
    }
    let next_depth = if is_decl { depth + 1 } else { depth };
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_skeleton_lines(child, src, next_depth, out);
    }
}

/// Extract a hierarchical AST skeleton with line ranges and deterministic effect/IO tags.
pub fn extract_ast_skeleton(path: &str, content: &str, max_bytes: usize) -> Option<String> {
    if content.is_empty() || content.len() > MAX_AST_BYTES || is_minified(content) {
        return None;
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    let fmt = crate::chunker::extension_format(&ext)?;
    let (_, language) = language_for_format(fmt, path)?;

    let mut parser = Parser::new();
    parser.set_language(&language).ok()?;
    #[allow(deprecated)]
    parser.set_timeout_micros(SKELETON_TIMEOUT_MICROS);

    let tree = parser.parse(content, None)?;
    let mut lines = Vec::new();
    collect_skeleton_lines(tree.root_node(), content.as_bytes(), 0, &mut lines);
    if lines.is_empty() {
        return None;
    }

    let total = lines.len();
    let total_lines = content.lines().count();
    let mut out = format!("[outline: {total} symbols, {total_lines} lines]\n");
    if let Some(imports_line) = collect_imports_line(tree.root_node(), content.as_bytes())
        && out.len() + imports_line.len() + 32 <= max_bytes
    {
        out.push_str(&imports_line);
        out.push('\n');
    }
    let mut shown = 0usize;
    for l in &lines {
        if out.len() + l.len() + 32 > max_bytes {
            break;
        }
        out.push_str(l);
        out.push('\n');
        shown += 1;
    }
    if shown < total {
        out.push_str(&format!("(... +{} more symbols)\n", total - shown));
    }
    if out.len() > max_bytes {
        return Some(crate::markdown::truncate_utf8_bytes(&out, max_bytes).to_string());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::extract_ast_skeleton;

    #[test]
    fn ast_skeleton_includes_imports_and_tags() {
        let src = r#"
use std::fs::File;
use std::io::Read;

pub struct Engine {
    count: usize,
}

impl Engine {
    pub fn load(&mut self, path: &str) -> std::io::Result<String> {
        let mut f = File::open(path)?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        Ok(s)
    }
}
"#;
        let out = extract_ast_skeleton("engine.rs", src, 2048).expect("ast skeleton");
        assert!(
            out.contains("Imports: use std::fs::File;; use std::io::Read;")
                || out.contains("Imports: use std::fs::File;")
        );
        assert!(out.contains("[pub]"));
        assert!(out.contains("[io]"));
        assert!(out.contains("L5-L7: pub struct Engine"));
    }

    #[test]
    fn ast_skeleton_handles_large_rust_file_within_60ms() {
        let mut src = String::from("use std::collections::HashMap;\n\n");
        for i in 0..400 {
            src.push_str(&format!(
                "pub fn func_{i}(x: i32) -> i32 {{\n    let y = x + {i};\n    y * 2\n}}\n\n"
            ));
        }
        assert!(src.lines().count() >= 1600);
        let out = extract_ast_skeleton("large.rs", &src, 4096).expect("large ast skeleton");
        assert!(out.contains("Imports: use std::collections::HashMap;"));
        assert!(out.contains("func_0"));
    }
}
