//! Zero-hit closest-path & recovery diagnostics (adapted from xerj-autoindex/src/zero_hits.rs, Apache-2.0).

use rusqlite::Connection;

/// Return up to `limit` indexed source paths closest to `hint` (substring or prefix match).
pub fn closest_indexed_paths(conn: &Connection, hint: &str, limit: usize) -> Vec<String> {
    let low = hint.trim().to_ascii_lowercase();
    let mut stmt =
        match conn.prepare_cached("SELECT path FROM sources ORDER BY accessed_ts DESC LIMIT 200") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
    let rows = match stmt.query_map([], |r| r.get::<_, String>(0)) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let mut scored: Vec<(usize, String)> = Vec::new();
    for p in rows.flatten() {
        let pl = p.to_ascii_lowercase();
        if low.is_empty() {
            scored.push((0, p));
        } else if pl.contains(&low) {
            scored.push((1, p));
        } else {
            let base = pl.rsplit(['/', '\\']).next().unwrap_or(&pl);
            if base.starts_with(&low[..low.len().min(4)]) {
                scored.push((2, p));
            }
        }
    }
    scored.sort_by_key(|(rank, _)| *rank);
    scored.into_iter().take(limit).map(|(_, p)| p).collect()
}
