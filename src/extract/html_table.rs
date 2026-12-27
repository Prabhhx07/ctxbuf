//! Dominant `<table>`-aware Markdown table converter (adapted from xerj-autoindex/src/extract/html.rs, Apache-2.0).

/// Convert simple HTML `<table>` blocks into Markdown pipe tables.
pub fn extract_dominant_tables(html: &str) -> Vec<String> {
    let mut tables = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(start) = lower[pos..].find("<table") {
        let abs_start = pos + start;
        let Some(end_rel) = lower[abs_start..].find("</table>") else {
            break;
        };
        let abs_end = abs_start + end_rel + "</table>".len();
        let block = &html[abs_start..abs_end];
        if let Some(md) = table_block_to_markdown(block) {
            tables.push(md);
        }
        pos = abs_end;
    }
    tables
}

fn table_block_to_markdown(block: &str) -> Option<String> {
    let lower = block.to_ascii_lowercase();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut pos = 0usize;
    while let Some(tr_start) = lower[pos..].find("<tr") {
        let abs_tr = pos + tr_start;
        let Some(tr_end_rel) = lower[abs_tr..].find("</tr>") else {
            break;
        };
        let tr_slice = &block[abs_tr..abs_tr + tr_end_rel];
        let cells = extract_cells(tr_slice);
        if !cells.is_empty() {
            rows.push(cells);
        }
        pos = abs_tr + tr_end_rel + 5;
    }
    if rows.is_empty() {
        return None;
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return None;
    }
    let mut out = String::new();
    for (r_idx, row) in rows.iter().enumerate() {
        out.push('|');
        for c in 0..cols {
            let val = row.get(c).map(String::as_str).unwrap_or("");
            out.push(' ');
            out.push_str(&val.replace('|', "\\|"));
            out.push_str(" |");
        }
        out.push('\n');
        if r_idx == 0 {
            out.push('|');
            for _ in 0..cols {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    Some(out)
}

fn extract_cells(tr: &str) -> Vec<String> {
    let lower = tr.to_ascii_lowercase();
    let mut cells = Vec::new();
    let mut pos = 0usize;
    while pos < lower.len() {
        let next_td = lower[pos..].find("<td");
        let next_th = lower[pos..].find("<th");
        let rel = match (next_td, next_th) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let abs_start = pos + rel;
        let Some(gt_rel) = lower[abs_start..].find('>') else {
            break;
        };
        let content_start = abs_start + gt_rel + 1;
        let close_td = lower[content_start..].find("</td>");
        let close_th = lower[content_start..].find("</th>");
        let close_rel = match (close_td, close_th) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let raw = &tr[content_start..content_start + close_rel];
        let clean = strip_tags(raw)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        cells.push(clean);
        pos = content_start + close_rel + 5;
    }
    cells
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}
