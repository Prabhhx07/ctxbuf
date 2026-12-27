mod schema;
mod search;
mod settings;

use crate::checkpoint::{WorktreeCheckpoint, checkpoint_meta_key, normalize_worktree_display};
use crate::chunker::{Chunk, DEFAULT_SNIPPET_BYTES, DEFAULT_SOFT_CHUNK_BYTES};
use chrono::{DateTime, SecondsFormat, Utc};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

pub const MAX_CHUNK_BYTES: usize = DEFAULT_SOFT_CHUNK_BYTES;
pub const SNIPPET_MAX_BYTES: usize = DEFAULT_SNIPPET_BYTES;
pub const RRF_K: f64 = 60.0;
pub const STATE_BUDGET: usize = 2048;
pub const DEFAULT_MAX_AUTO_INDEX_BYTES: u64 = 50 * 1024 * 1024; // 52,428,800 bytes
pub const DEFAULT_CUTOFF_BYTES: u64 = 8192;

#[derive(Debug, Clone, Serialize)]
pub struct FileCategory {
    pub id: &'static str,
    pub name: &'static str,
    pub extensions: &'static [&'static str],
}

pub const FILE_CATEGORIES: &[FileCategory] = &[
    FileCategory {
        id: "images",
        name: "Images",
        extensions: &[
            ".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".bmp", ".ico", ".tiff", ".psd",
        ],
    },
    FileCategory {
        id: "documents",
        name: "Documents",
        extensions: &[
            ".pdf", ".docx", ".doc", ".xlsx", ".xls", ".pptx", ".ppt", ".odt", ".rtf",
        ],
    },
    FileCategory {
        id: "code",
        name: "Source Code",
        extensions: &[
            ".js", ".mjs", ".cjs", ".ts", ".tsx", ".jsx", ".py", ".rs", ".go", ".java", ".c",
            ".cpp", ".h", ".cs", ".html", ".css", ".json", ".yaml", ".yml", ".sql", ".sh", ".ps1",
        ],
    },
    FileCategory {
        id: "models3d",
        name: "3D Models",
        extensions: &[
            ".blend", ".fbx", ".obj", ".gltf", ".glb", ".stl", ".dae", ".3ds", ".step", ".iges",
        ],
    },
    FileCategory {
        id: "music",
        name: "Music",
        extensions: &[
            ".mp3", ".wav", ".ogg", ".flac", ".aac", ".m4a", ".wma", ".midi",
        ],
    },
    FileCategory {
        id: "video",
        name: "Video",
        extensions: &[
            ".mp4", ".mov", ".avi", ".mkv", ".webm", ".flv", ".wmv", ".m4v",
        ],
    },
    FileCategory {
        id: "archives",
        name: "Archives",
        extensions: &[".zip", ".tar", ".gz", ".7z", ".rar", ".wasm"],
    },
];

pub const DEFAULT_ACTIVE_CATEGORIES: &[&str] = &[
    "images",
    "documents",
    "models3d",
    "music",
    "video",
    "archives",
];

pub fn find_file_category(cat_id: &str) -> Option<&'static FileCategory> {
    FILE_CATEGORIES.iter().find(|c| c.id == cat_id)
}

pub fn default_exempt_extensions() -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for cat_id in DEFAULT_ACTIVE_CATEGORIES {
        if let Some(cat) = find_file_category(cat_id) {
            for ext in cat.extensions {
                if seen.insert(*ext) {
                    out.push((*ext).to_string());
                }
            }
        }
    }
    out
}

pub fn format_exempt_summary(active_cats: &[String], customs: &[String]) -> String {
    let category_label = |c: &str| -> String {
        match c {
            "images" => "Images (.png, .jpg, etc.)".to_string(),
            "documents" => "Documents & Office (.pdf, .docx, etc.)".to_string(),
            "code" => "Source Code (.js, .py, etc.)".to_string(),
            "models3d" => "3D Models (.blend, .obj, etc.)".to_string(),
            "music" => "Audio (.mp3, .wav, etc.)".to_string(),
            "video" => "Video (.mp4, .mkv, etc.)".to_string(),
            "archives" => "Archives & Binaries (.zip, .tar, etc.)".to_string(),
            other => find_file_category(other)
                .map(|fc| fc.name.to_string())
                .unwrap_or_else(|| other.to_string()),
        }
    };

    let labels: Vec<String> = active_cats
        .iter()
        .map(|c| category_label(c))
        .filter(|s| !s.is_empty())
        .collect();

    let mut parts = Vec::new();
    if !labels.is_empty() {
        parts.push(labels.join(", "));
    } else {
        parts.push("No categories".to_string());
    }

    if !customs.is_empty() {
        parts.push(format!("Custom ({})", customs.join(", ")));
    }

    parts.push("prompt attachments in .user_uploaded/".to_string());
    parts.join(", ")
}

fn normalize_path_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn eq_component(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Resolve intuitive file path: workspace-relative when inside `cwd`, normalized absolute when outside.
pub fn resolve_file_path(file_path: &str, cwd: &Path) -> Option<String> {
    if file_path.is_empty() {
        return None;
    }
    let norm_cwd = if cwd.is_absolute() {
        normalize_path_lexical(cwd)
    } else {
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        normalize_path_lexical(&base.join(cwd))
    };

    let p = Path::new(file_path);
    let abs_path = if p.is_absolute() {
        normalize_path_lexical(p)
    } else {
        normalize_path_lexical(&norm_cwd.join(p))
    };

    let cwd_comps: Vec<Component<'_>> = norm_cwd.components().collect();
    let abs_comps: Vec<Component<'_>> = abs_path.components().collect();

    if abs_comps.len() >= cwd_comps.len() {
        let mut all_match = true;
        for (c1, c2) in cwd_comps.iter().zip(abs_comps.iter()) {
            let s1 = c1.as_os_str().to_string_lossy();
            let s2 = c2.as_os_str().to_string_lossy();
            if !eq_component(&s1, &s2) {
                all_match = false;
                break;
            }
        }
        if all_match {
            let mut rel = PathBuf::new();
            for comp in &abs_comps[cwd_comps.len()..] {
                rel.push(comp.as_os_str());
            }
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            return Some(rel_str);
        }
    }

    Some(abs_path.to_string_lossy().replace('\\', "/"))
}

pub fn get_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

pub fn get_default_db_path() -> PathBuf {
    if let Ok(env_val) = std::env::var("CONTEXT_MODE_DB_PATH") {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = get_home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".context-mode").join("context.db")
}

/// Escape SQL `LIKE` wildcard characters (`\`, `%`, `_`) using `\` as the escape char.
fn escape_sql_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '%' => out.push_str(r"\%"),
            '_' => out.push_str(r"\_"),
            _ => out.push(ch),
        }
    }
    out
}

/// Sanitize an input query string for safe FTS5 queries.
pub fn sanitize_fts_query(query: &str) -> String {
    static RE_FTS: OnceLock<Regex> = OnceLock::new();
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let cleaned: String = trimmed
        .chars()
        .map(|c| if (c as u32) < 0x20 { ' ' } else { c })
        .collect();
    let re = RE_FTS.get_or_init(|| Regex::new(r"[a-zA-Z0-9_\u{0080}-\u{ffff}]+").unwrap());
    let tokens: Vec<String> = re
        .find_iter(&cleaned)
        .map(|m| format!("\"{}\"", m.as_str().replace('"', "\"\"")))
        .collect();
    tokens.join(" ")
}

/// Sanitize query specifically for trigram index (tokens must have >= 3 characters).
pub fn sanitize_trigram_query(query: &str) -> String {
    static RE_TRI: OnceLock<Regex> = OnceLock::new();
    if query.is_empty() {
        return String::new();
    }
    let re = RE_TRI.get_or_init(|| Regex::new(r"[a-zA-Z0-9_\u{0080}-\u{ffff}]{3,}").unwrap());
    let tokens: Vec<String> = re
        .find_iter(query)
        .map(|m| format!("\"{}\"", m.as_str().replace('"', "\"\"")))
        .collect();
    tokens.join(" ")
}

#[derive(Debug, Clone, Default)]
pub struct IndexContentParams<'a> {
    pub session_id: Option<&'a str>,
    pub worktree: Option<&'a str>,
    pub agent: Option<&'a str>,
    pub kind: Option<&'a str>,
    pub label: Option<&'a str>,
    pub content: &'a str,
    pub path: Option<&'a str>,
    pub source_id: Option<&'a str>,
    pub mtime: i64,
    pub embed: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexResult {
    pub path: String,
    pub bytes_total: usize,
    pub chunk_count: usize,
    pub label: String,
    #[serde(skip)]
    pub chunks: Vec<Chunk>,
}

#[derive(Debug, Clone)]
pub struct IndexedPathInfo {
    pub path: String,
    pub is_dir: bool,
    pub is_url: bool,
    pub exists: bool,
    pub was_reindexed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub path: String,
    pub ord: i64,
    pub start_line: i64,
    pub end_line: i64,
    pub context: String,
    pub title: String,
    pub rrf_score: f64,
    pub matches: usize,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub queries: Vec<String>,
    pub path: Option<String>,
    pub reverse: bool,
    pub hits: Vec<SearchHit>,
    pub total_matches: usize,
    pub returned: usize,
    pub offset: usize,
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fuzzy_corrections: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct RecordEventParams<'a> {
    pub session_id: Option<&'a str>,
    pub worktree: Option<&'a str>,
    pub agent: Option<&'a str>,
    pub kind: Option<&'a str>,
    pub tool: Option<&'a str>,
    pub key: Option<&'a str>,
    pub path: Option<&'a str>,
    pub ok: bool,
    pub exit_code: Option<i64>,
    pub bytes: u64,
    pub body: Option<&'a str>,
    pub turn: i64,
    pub sandbox_bytes: u64,
    pub returned_bytes: u64,
}

impl<'a> Default for RecordEventParams<'a> {
    fn default() -> Self {
        Self {
            session_id: None,
            worktree: None,
            agent: None,
            kind: None,
            tool: None,
            key: None,
            path: None,
            ok: true,
            exit_code: None,
            bytes: 0,
            body: None,
            turn: 0,
            sandbox_bytes: 0,
            returned_bytes: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HookRunErrorSample {
    pub ts: i64,
    pub hook_event: String,
    pub tool_name: Option<String>,
    pub decision: String,
    pub error_msg: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HookHealthSummary {
    pub total_runs: usize,
    pub error_count: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub by_event: std::collections::HashMap<String, usize>,
    pub recent_errors: Vec<HookRunErrorSample>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreStats {
    pub session_id: String,
    pub calls: u64,
    pub total_raw_bytes: u64,
    pub total_returned_bytes: u64,
    pub kept_out_bytes: u64,
    pub savings_percent: f64,
    pub tokens_kept_out: u64,
    pub sources_count: u64,
    pub chunks_count: u64,
}

struct RrfAccum {
    path: String,
    ord: i64,
    start_line: i64,
    end_line: i64,
    context: String,
    body: String,
    title: String,
    rrf_score: f64,
    matches: usize,
}

pub struct ContextModeStore {
    pub db_path: PathBuf,
    conn: Option<Connection>,
}

impl ContextModeStore {
    pub fn new(db_path: Option<PathBuf>) -> Self {
        Self {
            db_path: db_path.unwrap_or_else(get_default_db_path),
            conn: None,
        }
    }

    pub fn open(&mut self) -> rusqlite::Result<&Connection> {
        if self.conn.is_none() {
            if let Some(parent) = self.db_path.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
            {
                let _ = fs::create_dir_all(parent);
            }
            let conn = Connection::open(&self.db_path)?;
            self.conn = Some(conn);
            self.init_schema()?;
        }
        Ok(self.conn.as_ref().unwrap())
    }

    pub fn close(&mut self) {
        if let Some(conn) = self.conn.as_ref() {
            let _ = conn.execute_batch(
                "PRAGMA optimize;
                 PRAGMA incremental_vacuum(200);
                 PRAGMA wal_checkpoint(PASSIVE);",
            );
        }
        self.conn = None;
    }

    pub fn connection(&mut self) -> rusqlite::Result<&Connection> {
        self.open()
    }
}

impl ContextModeStore {
    pub fn resolve_file_path_str(&self, file_path: &str, cwd: Option<&Path>) -> Option<String> {
        let default_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        resolve_file_path(file_path, cwd.unwrap_or(&default_cwd))
    }

    pub fn record_event(&mut self, p: RecordEventParams<'_>) -> rusqlite::Result<i64> {
        self.open()?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let default_cwd = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .to_string_lossy()
            .into_owned();
        let sid = p.session_id.filter(|s| !s.is_empty()).unwrap_or("default");
        let wt = p.worktree.filter(|s| !s.is_empty()).unwrap_or(&default_cwd);
        let ag = p.agent.filter(|s| !s.is_empty()).unwrap_or("agent");
        let k = p.kind.filter(|s| !s.is_empty()).unwrap_or("tool");
        let ok_int = if p.ok { 1 } else { 0 };
        let exit_code = p.exit_code.unwrap_or(if p.ok { 0 } else { 1 });

        let conn = self.conn.as_ref().unwrap();
        conn.execute(
            "INSERT INTO events (
                session_id, worktree, agent, kind, tool, key, path, ok, exit_code, bytes, body, turn, sandbox_bytes, returned_bytes, created_at, accessed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                sid,
                wt,
                ag,
                k,
                p.tool,
                p.key,
                p.path,
                ok_int,
                exit_code,
                p.bytes as i64,
                p.body.filter(|s| !s.is_empty()),
                p.turn,
                p.sandbox_bytes as i64,
                p.returned_bytes as i64,
                now,
                now
            ],
        )?;

        Ok(conn.last_insert_rowid())
    }

    pub fn get_resume_state(
        &mut self,
        session_id: Option<&str>,
        limit: usize,
        since_ts: Option<i64>,
    ) -> rusqlite::Result<Value> {
        self.open()?;
        let sid = session_id.filter(|s| !s.is_empty()).unwrap_or("default");
        let conn = self.conn.as_ref().unwrap();
        let lim = limit as i64;

        let map_source = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Value> {
            let path: String = r.get(0)?;
            Ok(json!({
                "id": path,
                "path": path,
                "label": r.get::<_, String>(1)?,
                "kind": r.get::<_, String>(2)?,
                "bytes_total": r.get::<_, i64>(3)?,
                "chunk_count": r.get::<_, i64>(4)?,
                "created_at": r.get::<_, String>(5)?,
            }))
        };

        let map_event = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Value> {
            Ok(json!({
                "seq": r.get::<_, i64>(0)?,
                "tool": r.get::<_, Option<String>>(1)?,
                "kind": r.get::<_, String>(2)?,
                "key": r.get::<_, Option<String>>(3)?,
                "path": r.get::<_, Option<String>>(4)?,
                "ok": r.get::<_, i64>(5)?,
                "bytes": r.get::<_, i64>(6)?,
                "sandbox_bytes": r.get::<_, i64>(7)?,
                "returned_bytes": r.get::<_, i64>(8)?,
                "agent": r.get::<_, String>(9)?,
                "created_at": r.get::<_, String>(10)?,
            }))
        };

        let (sources, events) = if sid == "all" || sid == "lifetime" {
            // Fixed upstream bug: select `path` (not dropped v2 `id` column)
            let mut s_stmt = conn.prepare(
                "SELECT path, label, kind, bytes_total, chunk_count, created_at
                 FROM sources
                 ORDER BY created_ts DESC
                 LIMIT ?1",
            )?;
            let sources: Vec<Value> = s_stmt
                .query_map(params![lim], map_source)?
                .filter_map(Result::ok)
                .collect();

            let mut e_stmt = conn.prepare(
                "SELECT seq, tool, kind, key, path, ok, bytes, sandbox_bytes, returned_bytes, agent, created_at
                 FROM events
                 ORDER BY seq DESC
                 LIMIT ?1",
            )?;
            let events: Vec<Value> = e_stmt
                .query_map(params![lim], map_event)?
                .filter_map(Result::ok)
                .collect();

            (sources, events)
        } else if sid == "app"
            && let Some(ts) = since_ts
        {
            let since_iso = ms_to_iso(ts);
            let mut s_stmt = conn.prepare(
                "SELECT path, label, kind, bytes_total, chunk_count, created_at
                 FROM sources
                 WHERE created_at >= ?1 OR created_ts >= ?2
                 ORDER BY created_ts DESC
                 LIMIT ?3",
            )?;
            let sources: Vec<Value> = s_stmt
                .query_map(params![since_iso, ts, lim], map_source)?
                .filter_map(Result::ok)
                .collect();

            let mut e_stmt = conn.prepare(
                "SELECT seq, tool, kind, key, path, ok, bytes, sandbox_bytes, returned_bytes, agent, created_at
                 FROM events
                 WHERE created_at >= ?1
                 ORDER BY seq DESC
                 LIMIT ?2",
            )?;
            let events: Vec<Value> = e_stmt
                .query_map(params![since_iso, lim], map_event)?
                .filter_map(Result::ok)
                .collect();

            (sources, events)
        } else {
            let mut s_stmt = conn.prepare(
                "SELECT path, label, kind, bytes_total, chunk_count, created_at
                 FROM sources
                 WHERE session_id = ?1
                 ORDER BY created_ts DESC
                 LIMIT ?2",
            )?;
            let sources: Vec<Value> = s_stmt
                .query_map(params![sid, lim], map_source)?
                .filter_map(Result::ok)
                .collect();

            let mut e_stmt = conn.prepare(
                "SELECT seq, tool, kind, key, path, ok, bytes, sandbox_bytes, returned_bytes, agent, created_at
                 FROM events
                 WHERE session_id = ?1
                 ORDER BY seq DESC
                 LIMIT ?2",
            )?;
            let events: Vec<Value> = e_stmt
                .query_map(params![sid, lim], map_event)?
                .filter_map(Result::ok)
                .collect();

            (sources, events)
        };

        Ok(json!({
            "sessionId": sid,
            "recentSources": sources,
            "recentEvents": events,
        }))
    }

    pub fn get_worktree_resume_state(
        &mut self,
        worktree: &str,
        limit: usize,
    ) -> rusqlite::Result<Value> {
        self.open()?;
        let conn = self.conn.as_ref().unwrap();
        let lim = limit as i64;
        let norm_wt = normalize_worktree_display(Path::new(worktree));

        let mut s_stmt = conn.prepare(
            "SELECT path, label, kind, bytes_total, chunk_count, created_at, worktree
             FROM sources
             ORDER BY created_ts DESC
             LIMIT ?1",
        )?;
        let sources: Vec<Value> = s_stmt
            .query_map(params![lim * 4], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?
            .filter_map(Result::ok)
            .filter(|(_, _, _, _, _, _, wt)| worktree_matches(wt, &norm_wt))
            .take(limit)
            .map(
                |(path, label, kind, bytes_total, chunk_count, created_at, _)| {
                    json!({
                        "id": path,
                        "path": path,
                        "label": label,
                        "kind": kind,
                        "bytes_total": bytes_total,
                        "chunk_count": chunk_count,
                        "created_at": created_at,
                    })
                },
            )
            .collect();

        let mut e_stmt = conn.prepare(
            "SELECT seq, tool, kind, key, path, ok, bytes, sandbox_bytes, returned_bytes, agent, created_at, worktree
             FROM events
             ORDER BY seq DESC
             LIMIT ?1",
        )?;
        let events: Vec<Value> = e_stmt
            .query_map(params![lim * 4], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                ))
            })?
            .filter_map(Result::ok)
            .filter(|(_, _, _, _, _, _, _, _, _, _, _, wt)| worktree_matches(wt, &norm_wt))
            .take(limit)
            .map(
                |(
                    seq,
                    tool,
                    kind,
                    key,
                    path,
                    ok,
                    bytes,
                    sandbox_bytes,
                    returned_bytes,
                    agent,
                    created_at,
                    _,
                )| {
                    json!({
                        "seq": seq,
                        "tool": tool,
                        "kind": kind,
                        "key": key,
                        "path": path,
                        "ok": ok,
                        "bytes": bytes,
                        "sandbox_bytes": sandbox_bytes,
                        "returned_bytes": returned_bytes,
                        "agent": agent,
                        "created_at": created_at,
                    })
                },
            )
            .collect();

        Ok(json!({
            "worktree": norm_wt,
            "recentSources": sources,
            "recentEvents": events,
        }))
    }

    pub fn get_event_by_seq(&mut self, seq: i64) -> rusqlite::Result<Option<Value>> {
        self.open()?;
        let conn = self.conn.as_ref().unwrap();
        conn.query_row(
            "SELECT seq, session_id, worktree, agent, kind, tool, key, path, ok, exit_code, bytes, body, turn, sandbox_bytes, returned_bytes, created_at, accessed_at
             FROM events WHERE seq = ?1",
            params![seq],
            |r| {
                Ok(json!({
                    "seq": r.get::<_, i64>(0)?,
                    "session_id": r.get::<_, String>(1)?,
                    "worktree": r.get::<_, String>(2)?,
                    "agent": r.get::<_, String>(3)?,
                    "kind": r.get::<_, String>(4)?,
                    "tool": r.get::<_, Option<String>>(5)?,
                    "key": r.get::<_, Option<String>>(6)?,
                    "path": r.get::<_, Option<String>>(7)?,
                    "ok": r.get::<_, i64>(8)?,
                    "exit_code": r.get::<_, Option<i64>>(9)?,
                    "bytes": r.get::<_, i64>(10)?,
                    "body": r.get::<_, Option<String>>(11)?,
                    "turn": r.get::<_, i64>(12)?,
                    "sandbox_bytes": r.get::<_, i64>(13)?,
                    "returned_bytes": r.get::<_, i64>(14)?,
                    "created_at": r.get::<_, String>(15)?,
                    "accessed_at": r.get::<_, Option<String>>(16)?,
                }))
            },
        )
        .optional()
    }

    pub fn get_source_chunks(&mut self, target_path: &str) -> rusqlite::Result<Vec<Value>> {
        self.open()?;
        if target_path.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.as_ref().unwrap();
        let mut stmt = conn.prepare(
            "SELECT ord, body_zstd, title, start_line, end_line, context FROM chunk_store WHERE path = ?1 ORDER BY ord ASC",
        )?;
        let rows = stmt.query_map(params![target_path], |r| {
            let body_zstd: Vec<u8> = r.get(1)?;
            Ok(json!({
                "ord": r.get::<_, i64>(0)?,
                "body": search::decompress_body(&body_zstd),
                "title": r.get::<_, String>(2)?,
                "start_line": r.get::<_, i64>(3)?,
                "end_line": r.get::<_, i64>(4)?,
                "context": r.get::<_, String>(5)?,
            }))
        })?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn get_stats(
        &mut self,
        session_id: Option<&str>,
        since_ts: Option<i64>,
    ) -> rusqlite::Result<StoreStats> {
        self.open()?;
        let sid = session_id.filter(|s| !s.is_empty()).unwrap_or("default");
        let conn = self.conn.as_ref().unwrap();

        let (calls, ev_raw, ev_ret, ev_kept, total_sources, total_chunks, unrecorded_bytes): (
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = if sid == "all" || sid == "lifetime" {
            let (c, r, ret, k): (i64, Option<i64>, Option<i64>, Option<i64>) = conn.query_row(
                "SELECT
                    COUNT(*) AS total_calls,
                    SUM(MAX(sandbox_bytes, bytes, returned_bytes)) AS total_raw_bytes,
                    SUM(returned_bytes) AS total_returned_bytes,
                    SUM(MAX(0, MAX(sandbox_bytes, bytes, returned_bytes) - returned_bytes)) AS total_kept_out_bytes
                 FROM events",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            let (ts, tc): (i64, Option<i64>) = conn.query_row(
                "SELECT COUNT(*), SUM(chunk_count) FROM sources",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let unrec: i64 = conn.query_row(
                "SELECT COALESCE(SUM(bytes_total), 0)
                 FROM sources s
                 WHERE s.kind NOT IN ('execution', 'batch', 'tool_output', 'exec')
                   AND NOT EXISTS (
                     SELECT 1 FROM events e
                     WHERE (
                       (e.tool = 'ctx_index' AND e.sandbox_bytes = s.bytes_total)
                       OR e.path = s.path
                       OR e.path = s.label
                     )
                   )",
                [],
                |row| row.get(0),
            )?;
            (
                c,
                r.unwrap_or(0),
                ret.unwrap_or(0),
                k.unwrap_or(0),
                ts,
                tc.unwrap_or(0),
                unrec,
            )
        } else if sid == "app"
            && let Some(ts_ms) = since_ts
        {
            let since_iso = ms_to_iso(ts_ms);
            let (c, r, ret, k): (i64, Option<i64>, Option<i64>, Option<i64>) = conn.query_row(
                "SELECT
                    COUNT(*) AS total_calls,
                    SUM(MAX(sandbox_bytes, bytes, returned_bytes)) AS total_raw_bytes,
                    SUM(returned_bytes) AS total_returned_bytes,
                    SUM(MAX(0, MAX(sandbox_bytes, bytes, returned_bytes) - returned_bytes)) AS total_kept_out_bytes
                 FROM events
                 WHERE created_at >= ?1",
                params![since_iso],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            let (ts, tc): (i64, Option<i64>) = conn.query_row(
                "SELECT COUNT(*), SUM(chunk_count) FROM sources WHERE created_at >= ?1 OR created_ts >= ?2",
                params![since_iso, ts_ms],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let unrec: i64 = conn.query_row(
                "SELECT COALESCE(SUM(bytes_total), 0)
                 FROM sources s
                 WHERE (created_at >= ?1 OR created_ts >= ?2)
                   AND s.kind NOT IN ('execution', 'batch', 'tool_output', 'exec')
                   AND NOT EXISTS (
                     SELECT 1 FROM events e
                     WHERE (
                       (e.tool = 'ctx_index' AND e.sandbox_bytes = s.bytes_total)
                       OR e.path = s.path
                       OR e.path = s.label
                     )
                   )",
                params![since_iso, ts_ms],
                |row| row.get(0),
            )?;
            (
                c,
                r.unwrap_or(0),
                ret.unwrap_or(0),
                k.unwrap_or(0),
                ts,
                tc.unwrap_or(0),
                unrec,
            )
        } else {
            let (c, r, ret, k): (i64, Option<i64>, Option<i64>, Option<i64>) = conn.query_row(
                "SELECT
                    COUNT(*) AS total_calls,
                    SUM(MAX(sandbox_bytes, bytes, returned_bytes)) AS total_raw_bytes,
                    SUM(returned_bytes) AS total_returned_bytes,
                    SUM(MAX(0, MAX(sandbox_bytes, bytes, returned_bytes) - returned_bytes)) AS total_kept_out_bytes
                 FROM events
                 WHERE session_id = ?1",
                params![sid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            let (ts, tc): (i64, Option<i64>) = conn.query_row(
                "SELECT COUNT(*), SUM(chunk_count) FROM sources WHERE session_id = ?1",
                params![sid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let unrec: i64 = conn.query_row(
                "SELECT COALESCE(SUM(bytes_total), 0)
                 FROM sources s
                 WHERE s.session_id = ?1
                   AND s.kind NOT IN ('execution', 'batch', 'tool_output', 'exec')
                   AND NOT EXISTS (
                     SELECT 1 FROM events e
                     WHERE e.session_id = s.session_id
                       AND (
                         (e.tool = 'ctx_index' AND e.sandbox_bytes = s.bytes_total)
                         OR e.path = s.path
                         OR e.path = s.label
                       )
                   )",
                params![sid],
                |row| row.get(0),
            )?;
            (
                c,
                r.unwrap_or(0),
                ret.unwrap_or(0),
                k.unwrap_or(0),
                ts,
                tc.unwrap_or(0),
                unrec,
            )
        };

        let total_raw_bytes = (ev_raw + unrecorded_bytes).max(0) as u64;
        let total_returned_bytes = ev_ret.max(0) as u64;
        let kept_out_bytes = (ev_kept + unrecorded_bytes).max(0) as u64;
        let savings_percent = if total_raw_bytes > 0 {
            (((kept_out_bytes as f64) / (total_raw_bytes as f64)) * 1000.0).round() / 10.0
        } else {
            0.0
        };
        let tokens_kept_out = ((kept_out_bytes as f64) / 4.0).round() as u64;

        Ok(StoreStats {
            session_id: sid.to_string(),
            calls: calls.max(0) as u64,
            total_raw_bytes,
            total_returned_bytes,
            kept_out_bytes,
            savings_percent,
            tokens_kept_out,
            sources_count: total_sources.max(0) as u64,
            chunks_count: total_chunks.max(0) as u64,
        })
    }

    pub fn purge(
        &mut self,
        scope: &str,
        session_id: Option<&str>,
        worktree: Option<&str>,
        since_ts: Option<i64>,
    ) -> rusqlite::Result<Value> {
        self.open()?;
        let conn = self.conn.as_ref().unwrap();

        if scope == "all" || scope == "lifetime" {
            conn.execute_batch(
                "DELETE FROM chunks;
                 DELETE FROM chunks_tri;
                 DELETE FROM chunks_ident;
                 DELETE FROM chunk_store;
                 DELETE FROM chunk_vectors;
                 DELETE FROM vocab;
                 DELETE FROM url_cache;
                 DELETE FROM sources;
                 DELETE FROM events;
                 VACUUM;",
            )?;
            return Ok(json!({ "ok": true, "purged": "all" }));
        }

        if scope == "app"
            && let Some(ts_ms) = since_ts
        {
            let since_iso = ms_to_iso(ts_ms);
            let paths: Vec<String> = {
                let mut stmt = conn.prepare(
                    "SELECT path FROM sources WHERE created_at >= ?1 OR created_ts >= ?2",
                )?;
                let rows = stmt.query_map(params![since_iso, ts_ms], |r| r.get(0))?;
                rows.filter_map(Result::ok).collect()
            };
            let tx = conn.unchecked_transaction()?;
            for p in &paths {
                search::delete_chunks_for_path(&tx, p)?;
            }
            tx.execute(
                "DELETE FROM sources WHERE created_at >= ?1 OR created_ts >= ?2",
                params![since_iso, ts_ms],
            )?;
            tx.execute(
                "DELETE FROM events WHERE created_at >= ?1",
                params![since_iso],
            )?;
            tx.commit()?;
            let _ = conn
                .execute_batch("PRAGMA incremental_vacuum(500); PRAGMA wal_checkpoint(PASSIVE);");
            return Ok(json!({ "ok": true, "purged": "app", "count": paths.len() }));
        }

        if scope == "worktree"
            && let Some(wt) = worktree
        {
            let paths: Vec<String> = {
                let mut stmt = conn.prepare("SELECT path FROM sources WHERE worktree = ?1")?;
                let rows = stmt.query_map(params![wt], |r| r.get(0))?;
                rows.filter_map(Result::ok).collect()
            };
            let tx = conn.unchecked_transaction()?;
            for p in &paths {
                search::delete_chunks_for_path(&tx, p)?;
            }
            tx.execute("DELETE FROM sources WHERE worktree = ?1", params![wt])?;
            tx.execute("DELETE FROM events WHERE worktree = ?1", params![wt])?;
            tx.commit()?;
            let _ = conn
                .execute_batch("PRAGMA incremental_vacuum(500); PRAGMA wal_checkpoint(PASSIVE);");
            return Ok(json!({ "ok": true, "purged": "worktree", "worktree": wt }));
        }

        let sid = session_id.filter(|s| !s.is_empty()).unwrap_or("default");
        let paths: Vec<String> = {
            let mut stmt = conn.prepare("SELECT path FROM sources WHERE session_id = ?1")?;
            let rows = stmt.query_map(params![sid], |r| r.get(0))?;
            rows.filter_map(Result::ok).collect()
        };
        let tx = conn.unchecked_transaction()?;
        for p in &paths {
            search::delete_chunks_for_path(&tx, p)?;
        }
        tx.execute("DELETE FROM sources WHERE session_id = ?1", params![sid])?;
        tx.execute("DELETE FROM events WHERE session_id = ?1", params![sid])?;
        tx.commit()?;
        let _ =
            conn.execute_batch("PRAGMA incremental_vacuum(500); PRAGMA wal_checkpoint(PASSIVE);");
        Ok(json!({ "ok": true, "purged": "session", "sessionId": sid }))
    }

    pub fn doctor(&mut self) -> Value {
        match self.open() {
            Ok(_) => {
                let conn = self.conn.as_ref().unwrap();
                let schema_version: String = conn
                    .query_row(
                        "SELECT value FROM meta WHERE key = 'schema_version'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or_else(|_| "unknown".to_string());
                let total_chunks: i64 = conn
                    .query_row("SELECT count(*) FROM chunk_store", [], |r| r.get(0))
                    .unwrap_or(0);
                let chunk_vectors: i64 = conn
                    .query_row("SELECT count(*) FROM chunk_vectors", [], |r| r.get(0))
                    .unwrap_or(0);
                let free_pages: i64 = conn
                    .query_row("PRAGMA freelist_count", [], |r| r.get(0))
                    .unwrap_or(0);
                let auto_vacuum: i64 = conn
                    .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
                    .unwrap_or(0);
                let journal_size_limit: i64 = conn
                    .query_row("PRAGMA journal_size_limit", [], |r| r.get(0))
                    .unwrap_or(-1);
                let db_size = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
                let wal_path = PathBuf::from(format!("{}-wal", self.db_path.display()));
                let wal_size = fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

                json!({
                    "status": "HEALTHY",
                    "allOk": true,
                    "dbPath": self.db_path.to_string_lossy(),
                    "dbSizeBytes": db_size,
                    "walSizeBytes": wal_size,
                    "freePages": free_pages,
                    "autoVacuum": auto_vacuum,
                    "journalSizeLimit": journal_size_limit,
                    "schemaVersion": schema_version,
                    "totalChunksIndexed": total_chunks,
                    "chunkVectorsCount": chunk_vectors,
                    "semanticModel": crate::semantic::model_status_json(crate::semantic::DEFAULT_MODEL_ID),
                    "sqliteVersion": format!("SQLite {} (ctxbuf v{})", rusqlite::version(), env!("CARGO_PKG_VERSION")),
                })
            }
            Err(err) => json!({
                "status": "ERROR",
                "allOk": false,
                "error": err.to_string(),
            }),
        }
    }

    pub fn maintain(&mut self, full_vacuum: bool) -> rusqlite::Result<Value> {
        self.open()?;
        let conn = self.conn.as_ref().unwrap();
        let before_size = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        let auto_vac: i64 = conn
            .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
            .unwrap_or(0);
        if auto_vac != 2 {
            let _ = conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;");
        } else if full_vacuum {
            let _ = conn.execute_batch("VACUUM;");
        }

        self.prune_stale_sources(50, 200);
        let conn = self.conn.as_ref().unwrap();
        let _ = conn.execute_batch(
            "PRAGMA incremental_vacuum(1000);
             PRAGMA wal_checkpoint(TRUNCATE);
             PRAGMA optimize;",
        );
        let after_size = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        let wal_path = PathBuf::from(format!("{}-wal", self.db_path.display()));
        let wal_size = fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
        let free_pages: i64 = conn
            .query_row("PRAGMA freelist_count", [], |r| r.get(0))
            .unwrap_or(0);
        Ok(json!({
            "ok": true,
            "beforeBytes": before_size,
            "afterBytes": after_size,
            "walBytes": wal_size,
            "freePages": free_pages,
            "autoVacuum": conn.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0)).unwrap_or(0),
        }))
    }

    pub fn backfill_vectors(&mut self, max_sources: usize) -> rusqlite::Result<Value> {
        self.open()?;
        let Some(emb) = crate::semantic::global_embedder() else {
            return Ok(json!({
                "ok": false,
                "error": "Semantic model not installed; run `ctxbuf download-model` first."
            }));
        };
        let conn = self.conn.as_ref().unwrap();
        let paths: Vec<String> = {
            let mut stmt = conn.prepare(
                "SELECT s.path FROM sources s
                 WHERE NOT EXISTS (
                     SELECT 1 FROM chunk_vectors cv WHERE cv.path = s.path AND cv.model_id = ?1
                 )
                 ORDER BY s.accessed_ts DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![emb.model_id, max_sources as i64], |r| r.get(0))?;
            rows.filter_map(Result::ok).collect()
        };
        let mut vectors_added = 0usize;
        let tx = conn.unchecked_transaction()?;
        {
            let mut sel = tx.prepare(
                "SELECT ord, body_zstd FROM chunk_store WHERE path = ?1 ORDER BY ord ASC LIMIT 64",
            )?;
            let mut ins = tx.prepare(
                "INSERT OR REPLACE INTO chunk_vectors (path, ord, model_id, dim, q_scale, vec_i8)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for path in &paths {
                let rows = sel.query_map(params![path], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
                })?;
                for row in rows.flatten() {
                    let (ord, body_zstd) = row;
                    let text = search::decompress_body(&body_zstd);
                    if let Some(vec_f32) = emb.embed(&text) {
                        let (q_scale, vec_i8) = crate::semantic::quantize_f32_to_i8(&vec_f32);
                        let raw_bytes: Vec<u8> = vec_i8.iter().map(|&b| b as u8).collect();
                        if ins
                            .execute(params![
                                path,
                                ord,
                                emb.model_id,
                                emb.dim as i64,
                                q_scale as f64,
                                raw_bytes
                            ])
                            .is_ok()
                        {
                            vectors_added += 1;
                        }
                    }
                }
            }
        }
        tx.commit()?;
        Ok(json!({
            "ok": true,
            "sourcesProcessed": paths.len(),
            "vectorsAdded": vectors_added,
        }))
    }

    pub fn prune_stale_sources(
        &mut self,
        max_sources_per_session: usize,
        max_total_sources: usize,
    ) {
        if self.open().is_err() {
            return;
        }
        let conn = self.conn.as_ref().unwrap();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let hook_cutoff_ms = now_ms - (7 * 86_400_000);
        let url_cutoff_ms = now_ms - (30 * 86_400_000);
        let events_cutoff_iso = ms_to_iso(now_ms - (14 * 86_400_000));

        let Ok(tx) = conn.unchecked_transaction() else {
            return;
        };

        let excess_paths: Vec<String> = tx
            .prepare(
                "WITH ranked AS (
                     SELECT path,
                            ROW_NUMBER() OVER (PARTITION BY session_id ORDER BY accessed_ts DESC) AS rn
                     FROM sources
                 )
                 SELECT path FROM ranked WHERE rn > ?1",
            )
            .and_then(|mut stmt| {
                let rows = stmt.query_map(params![max_sources_per_session as i64], |r| r.get(0))?;
                Ok(rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();

        for p in &excess_paths {
            let _ = search::delete_chunks_for_path(&tx, p);
            let _ = tx.execute("DELETE FROM sources WHERE path = ?1", params![p]);
        }

        let total_count: i64 = tx
            .query_row("SELECT count(*) FROM sources", [], |r| r.get(0))
            .unwrap_or(0);
        if total_count > max_total_sources as i64 {
            let delete_count = total_count - (max_total_sources as i64);
            let oldest: Vec<String> = tx
                .prepare("SELECT path FROM sources ORDER BY accessed_ts ASC LIMIT ?1")
                .and_then(|mut stmt| {
                    let rows = stmt.query_map(params![delete_count], |r| r.get(0))?;
                    Ok(rows.filter_map(Result::ok).collect())
                })
                .unwrap_or_default();
            for p in &oldest {
                let _ = search::delete_chunks_for_path(&tx, p);
                let _ = tx.execute("DELETE FROM sources WHERE path = ?1", params![p]);
            }
        }

        let _ = tx.execute(
            "DELETE FROM hook_runs WHERE ts < ?1",
            params![hook_cutoff_ms],
        );
        let _ = tx.execute(
            "DELETE FROM events WHERE created_at < ?1",
            params![events_cutoff_iso],
        );
        let _ = tx.execute(
            "DELETE FROM url_cache WHERE fetched_ts < ?1",
            params![url_cutoff_ms],
        );
        let _ = tx.commit();
    }

    // ---- Worktree Checkpoint Persistence (Quota-Exhaustion Recovery) ----

    pub fn save_checkpoint(&mut self, cp: &WorktreeCheckpoint) -> Result<(), String> {
        let key = checkpoint_meta_key(&cp.worktree);
        let json_str = serde_json::to_string(cp).map_err(|e| e.to_string())?;
        self.set_meta(&key, &json_str);
        Ok(())
    }

    pub fn get_checkpoint(&mut self, worktree: &str) -> Option<WorktreeCheckpoint> {
        let key = checkpoint_meta_key(worktree);
        let raw = self.get_meta(&key)?;
        serde_json::from_str(&raw).ok()
    }

    pub fn clear_checkpoint(&mut self, worktree: &str) {
        let key = checkpoint_meta_key(worktree);
        self.delete_meta(&key);
    }

    pub fn record_hook_run(
        &mut self,
        hook_event: &str,
        tool_name: Option<&str>,
        decision: &str,
        duration_ms: f64,
        ok: bool,
        error_msg: Option<&str>,
    ) {
        let Ok(conn) = self.open() else {
            return;
        };
        let ts = Utc::now().timestamp_millis();
        let ok_int = if ok { 1 } else { 0 };
        let dur = if duration_ms.is_finite() && duration_ms >= 0.0 {
            (duration_ms * 100.0).round() / 100.0
        } else {
            0.0
        };
        if conn
            .execute(
                "INSERT INTO hook_runs (ts, hook_event, tool_name, decision, duration_ms, ok, error_msg)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![ts, hook_event, tool_name, decision, dur, ok_int, error_msg],
            )
            .is_ok()
        {
            let row_id = conn.last_insert_rowid();
            if row_id > 0 && row_id % 50 == 0 {
                let _ = conn.execute(
                    "DELETE FROM hook_runs WHERE id NOT IN (SELECT id FROM hook_runs ORDER BY id DESC LIMIT 500)",
                    [],
                );
            }
        }
    }

    pub fn get_hook_health(&mut self, limit: usize) -> HookHealthSummary {
        let lim = limit.clamp(1, 2000) as i64;
        let Ok(conn) = self.open() else {
            return HookHealthSummary::default();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT ts, hook_event, tool_name, decision, duration_ms, ok, error_msg
             FROM hook_runs
             ORDER BY id DESC
             LIMIT ?1",
        ) else {
            return HookHealthSummary::default();
        };

        let rows = stmt
            .query_map(params![lim], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })
            .ok();

        let Some(rows) = rows else {
            return HookHealthSummary::default();
        };

        let mut durations: Vec<f64> = Vec::new();
        let mut by_event: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut recent_errors: Vec<HookRunErrorSample> = Vec::new();
        let mut total_runs: usize = 0;
        let mut error_count: usize = 0;
        let mut max_ms: f64 = 0.0;

        for row in rows.flatten() {
            let (ts, hook_event, tool_name, decision, duration_ms, ok_int, error_msg) = row;
            total_runs += 1;
            *by_event.entry(hook_event.clone()).or_insert(0) += 1;
            if duration_ms.is_finite() && duration_ms >= 0.0 {
                durations.push(duration_ms);
                if duration_ms > max_ms {
                    max_ms = duration_ms;
                }
            }
            if ok_int == 0 {
                error_count += 1;
                if recent_errors.len() < 5 {
                    recent_errors.push(HookRunErrorSample {
                        ts,
                        hook_event,
                        tool_name,
                        decision,
                        error_msg,
                    });
                }
            }
        }

        durations.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let pct = |p: f64| -> f64 {
            if durations.is_empty() {
                return 0.0;
            }
            let idx = ((durations.len() - 1) as f64 * p).round() as usize;
            (durations[idx.min(durations.len() - 1)] * 100.0).round() / 100.0
        };

        HookHealthSummary {
            total_runs,
            error_count,
            p50_ms: pct(0.50),
            p95_ms: pct(0.95),
            max_ms: (max_ms * 100.0).round() / 100.0,
            by_event,
            recent_errors,
        }
    }

    pub fn list_checkpoints(&mut self) -> Vec<WorktreeCheckpoint> {
        if self.open().is_err() {
            return Vec::new();
        }
        let conn = self.conn.as_ref().unwrap();
        let Ok(mut stmt) =
            conn.prepare("SELECT value FROM meta WHERE key LIKE 'checkpoint:worktree:%'")
        else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
            return Vec::new();
        };
        let mut cps: Vec<WorktreeCheckpoint> = rows
            .filter_map(Result::ok)
            .filter_map(|raw| serde_json::from_str::<WorktreeCheckpoint>(&raw).ok())
            .collect();
        cps.sort_by_key(|a| std::cmp::Reverse(a.updated_ts));
        cps
    }

    pub fn get_url_cache(
        &mut self,
        url: &str,
        max_age_ms: i64,
    ) -> rusqlite::Result<Option<(String, Option<String>, String)>> {
        self.open()?;
        let conn = self.conn.as_ref().unwrap();
        let now_ms = Utc::now().timestamp_millis();
        let row: Option<(Option<String>, String, i64, String)> = conn
            .query_row(
                "SELECT etag, content_type, fetched_ts, markdown FROM url_cache WHERE url = ?1",
                params![url],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((etag, content_type, fetched_ts, markdown)) = row
            && now_ms.saturating_sub(fetched_ts) <= max_age_ms
        {
            return Ok(Some((markdown, etag, content_type)));
        }
        Ok(None)
    }

    pub fn get_url_etag(&mut self, url: &str) -> rusqlite::Result<Option<String>> {
        self.open()?;
        let conn = self.conn.as_ref().unwrap();
        conn.query_row(
            "SELECT etag FROM url_cache WHERE url = ?1",
            params![url],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map(|opt| opt.flatten())
    }

    pub fn put_url_cache(
        &mut self,
        url: &str,
        etag: Option<&str>,
        content_type: &str,
        markdown: &str,
        content_hash: &str,
    ) -> rusqlite::Result<()> {
        self.open()?;
        let conn = self.conn.as_ref().unwrap();
        let now_ms = Utc::now().timestamp_millis();
        conn.execute(
            "INSERT OR REPLACE INTO url_cache (url, etag, content_type, fetched_ts, markdown, content_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![url, etag, content_type, now_ms, markdown, content_hash],
        )?;
        Ok(())
    }
}

fn file_mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn ms_to_iso(ts_ms: i64) -> String {
    DateTime::from_timestamp_millis(ts_ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn split_code_identifiers(text: &str) -> String {
    let mut out = Vec::new();
    for raw_tok in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-') {
        if raw_tok.is_empty() {
            continue;
        }
        let lower_orig = raw_tok.to_ascii_lowercase();
        out.push(lower_orig.clone());
        for part in raw_tok.split(['_', '-']).filter(|p| !p.is_empty()) {
            let chars: Vec<char> = part.chars().collect();
            let mut start = 0usize;
            for i in 1..chars.len() {
                let prev = chars[i - 1];
                let curr = chars[i];
                let next = chars.get(i + 1).copied();
                let boundary = (prev.is_ascii_lowercase() && curr.is_ascii_uppercase())
                    || (prev.is_ascii_digit() && curr.is_ascii_alphabetic())
                    || (prev.is_ascii_alphabetic() && curr.is_ascii_digit())
                    || (prev.is_ascii_uppercase()
                        && curr.is_ascii_uppercase()
                        && next.is_some_and(|n| n.is_ascii_lowercase()));
                if boundary {
                    let seg: String = chars[start..i].iter().collect();
                    let seg_low = seg.to_ascii_lowercase();
                    if seg_low != lower_orig {
                        out.push(seg_low);
                    }
                    start = i;
                }
            }
            let tail: String = chars[start..].iter().collect();
            let tail_low = tail.to_ascii_lowercase();
            if tail_low != lower_orig {
                out.push(tail_low);
            }
        }
    }
    out.join(" ")
}

pub fn levenshtein_bounded(a: &str, b: &str, max_dist: usize) -> Option<usize> {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let (n, m) = (a_chars.len(), b_chars.len());
    if n.abs_diff(m) > max_dist {
        return None;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut curr = vec![0usize; m + 1];
    for i in 1..=n {
        curr[0] = i;
        let mut row_min = curr[0];
        for j in 1..=m {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
            row_min = row_min.min(curr[j]);
        }
        if row_min > max_dist {
            return None;
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    (prev[m] <= max_dist).then_some(prev[m])
}

fn worktree_matches(stored_wt: &str, norm_wt: &str) -> bool {
    let norm_stored = normalize_worktree_display(Path::new(stored_wt));
    if cfg!(windows) {
        norm_stored.eq_ignore_ascii_case(norm_wt)
    } else {
        norm_stored == norm_wt
    }
}
