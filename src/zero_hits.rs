//! Indexed-path recovery suggestions for zero-hit searches (clean-room implementation).

use rusqlite::Connection;

const MAX_RECENT_SOURCES: usize = 200;

/// Suggest up to `limit` recently accessed indexed paths matching `hint`
/// (exact/substring match preferred over basename prefix match).
pub fn closest_indexed_paths(conn: &Connection, hint: &str, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let query = hint.trim().to_ascii_lowercase();
    let prefix_end = query.floor_char_boundary(query.len().min(4));
    let prefix = &query[..prefix_end];

    let Ok(mut stmt) = conn.prepare_cached(&format!(
        "SELECT path FROM sources ORDER BY accessed_ts DESC LIMIT {MAX_RECENT_SOURCES}"
    )) else {
        return Vec::new();
    };
    let Ok(iter) = stmt.query_map([], |row| row.get::<_, String>(0)) else {
        return Vec::new();
    };

    let mut ranked: Vec<(u8, usize, String)> = Vec::new();
    for (recency, path) in iter.flatten().enumerate() {
        let low = path.to_ascii_lowercase();
        let rank = if query.is_empty() {
            Some(0)
        } else if low.contains(&query) {
            Some(1)
        } else {
            let basename = low.rsplit(['/', '\\']).next().unwrap_or(&low);
            (!prefix.is_empty() && basename.starts_with(prefix)).then_some(2)
        };
        if let Some(r) = rank {
            ranked.push((r, recency, path));
        }
    }

    if ranked.len() > limit {
        ranked.select_nth_unstable_by_key(limit, |(r, rec, _)| (*r, *rec));
        ranked.truncate(limit);
    }
    ranked.sort_by_key(|(r, rec, _)| (*r, *rec));
    ranked.into_iter().map(|(_, _, p)| p).collect()
}
