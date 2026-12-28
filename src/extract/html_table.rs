//! Zero-copy-scan HTML `<table>` to Markdown converter (clean-room implementation).

/// Extract HTML `<table>...</table>` blocks and render each as a Markdown pipe table.
pub fn extract_dominant_tables(html: &str) -> Vec<String> {
    let mut tables = Vec::new();
    let bytes = html.as_bytes();
    let mut cursor = 0usize;

    while let Some(open_rel) = find_ascii_ci(&bytes[cursor..], b"<table") {
        let open_pos = cursor + open_rel;
        let Some(close_rel) = find_ascii_ci(&bytes[open_pos..], b"</table>") else {
            break;
        };
        let end_pos = open_pos + close_rel + b"</table>".len();
        if let Some(md) = render_table(&html[open_pos..end_pos]) {
            tables.push(md);
        }
        cursor = end_pos;
    }
    tables
}

fn render_table(table_html: &str) -> Option<String> {
    let bytes = table_html.as_bytes();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cursor = 0usize;

    while let Some(tr_rel) = find_ascii_ci(&bytes[cursor..], b"<tr") {
        let tr_start = cursor + tr_rel;
        let Some(tr_end_rel) = find_ascii_ci(&bytes[tr_start..], b"</tr>") else {
            break;
        };
        let cells = parse_row_cells(&table_html[tr_start..tr_start + tr_end_rel]);
        if !cells.is_empty() {
            rows.push(cells);
        }
        cursor = tr_start + tr_end_rel + b"</tr>".len();
    }

    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    if rows.is_empty() || col_count == 0 {
        return None;
    }

    let mut md = String::new();
    for (idx, row) in rows.iter().enumerate() {
        md.push('|');
        for col in 0..col_count {
            let cell = row.get(col).map(String::as_str).unwrap_or("");
            md.push(' ');
            push_escaped_cell(&mut md, cell);
            md.push_str(" |");
        }
        md.push('\n');
        if idx == 0 {
            md.push('|');
            for _ in 0..col_count {
                md.push_str(" --- |");
            }
            md.push('\n');
        }
    }
    Some(md)
}

fn parse_row_cells(row_html: &str) -> Vec<String> {
    let bytes = row_html.as_bytes();
    let mut cells = Vec::new();
    let mut cursor = 0usize;

    while cursor < bytes.len() {
        let next_td = find_ascii_ci(&bytes[cursor..], b"<td");
        let next_th = find_ascii_ci(&bytes[cursor..], b"<th");
        let (rel, close_tag) = match (next_td, next_th) {
            (Some(a), Some(b)) if a <= b => (a, b"</td>" as &[u8]),
            (Some(_), Some(b)) => (b, b"</th>" as &[u8]),
            (Some(a), None) => (a, b"</td>" as &[u8]),
            (None, Some(b)) => (b, b"</th>" as &[u8]),
            (None, None) => break,
        };
        let tag_start = cursor + rel;
        let Some(gt_rel) = memchr::memchr(b'>', &bytes[tag_start..]) else {
            break;
        };
        let body_start = tag_start + gt_rel + 1;
        let Some(close_rel) = find_ascii_ci(&bytes[body_start..], close_tag) else {
            break;
        };
        let body_end = body_start + close_rel;
        cells.push(collapse_plain_text(&row_html[body_start..body_end]));
        cursor = body_end + close_tag.len();
    }
    cells
}

fn find_ascii_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let first_lower = needle[0].to_ascii_lowercase();
    let mut pos = 0usize;
    let max_start = haystack.len() - needle.len();
    while pos <= max_start {
        if haystack[pos].to_ascii_lowercase() == first_lower
            && haystack[pos..pos + needle.len()].eq_ignore_ascii_case(needle)
        {
            return Some(pos);
        }
        pos += 1;
    }
    None
}

fn collapse_plain_text(html_fragment: &str) -> String {
    let mut out = String::with_capacity(html_fragment.len());
    let mut inside_tag = false;
    let mut prev_space = true;
    for ch in html_fragment.chars() {
        match ch {
            '<' => inside_tag = true,
            '>' => inside_tag = false,
            _ if !inside_tag => {
                if ch.is_whitespace() {
                    if !prev_space {
                        out.push(' ');
                        prev_space = true;
                    }
                } else {
                    out.push(ch);
                    prev_space = false;
                }
            }
            _ => {}
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn push_escaped_cell(out: &mut String, cell: &str) {
    for ch in cell.chars() {
        if ch == '|' {
            out.push_str("\\|");
        } else {
            out.push(ch);
        }
    }
}
