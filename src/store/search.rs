use super::{
    ContextModeStore, IndexContentParams, IndexResult, IndexedPathInfo, RRF_K, RrfAccum,
    SNIPPET_MAX_BYTES, SearchHit, SearchResult, escape_sql_like, file_mtime_ms,
    normalize_path_lexical, resolve_file_path, sanitize_fts_query, sanitize_trigram_query,
};
use crate::chunker::{ChunkOptions, chunk_content, generate_context_snippet};
use chrono::{SecondsFormat, Utc};
use rusqlite::{OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub(crate) fn compress_body(s: &str) -> Vec<u8> {
    zstd::encode_all(s.as_bytes(), 3).unwrap_or_else(|_| s.as_bytes().to_vec())
}

pub(crate) fn decompress_body(b: &[u8]) -> String {
    zstd::decode_all(b)
        .map(|raw| String::from_utf8_lossy(&raw).into_owned())
        .unwrap_or_else(|_| String::from_utf8_lossy(b).into_owned())
}

pub(crate) fn delete_chunks_for_path(
    tx: &rusqlite::Connection,
    path: &str,
) -> rusqlite::Result<()> {
    let ids: Vec<i64> = {
        let mut stmt = tx.prepare_cached("SELECT id FROM chunk_store WHERE path = ?1")?;
        let rows = stmt.query_map(params![path], |r| r.get(0))?;
        rows.filter_map(Result::ok).collect()
    };
    if !ids.is_empty() {
        let mut del_c = tx.prepare_cached("DELETE FROM chunks WHERE rowid = ?1")?;
        let mut del_t = tx.prepare_cached("DELETE FROM chunks_tri WHERE rowid = ?1")?;
        let mut del_i = tx.prepare_cached("DELETE FROM chunks_ident WHERE rowid = ?1")?;
        for id in ids {
            let _ = del_c.execute(params![id]);
            let _ = del_t.execute(params![id]);
            let _ = del_i.execute(params![id]);
        }
    }
    tx.execute("DELETE FROM chunk_store WHERE path = ?1", params![path])?;
    tx.execute("DELETE FROM chunk_vectors WHERE path = ?1", params![path])?;
    Ok(())
}

fn should_index_trigram(path: &str, total_bytes: usize) -> bool {
    if total_bytes <= 65536 {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".rs")
        || lower.ends_with(".py")
        || lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".js")
        || lower.ends_with(".jsx")
        || lower.ends_with(".cs")
        || lower.ends_with(".cpp")
        || lower.ends_with(".h")
        || lower.ends_with(".go")
        || lower.ends_with(".md")
}

impl ContextModeStore {
    pub fn index_content(&mut self, p: IndexContentParams<'_>) -> rusqlite::Result<IndexResult> {
        self.open()?;
        let sid = p.session_id.filter(|s| !s.is_empty()).unwrap_or("default");
        let default_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let default_cwd_str = default_cwd.to_string_lossy().into_owned();
        let wt = p
            .worktree
            .filter(|s| !s.is_empty())
            .unwrap_or(&default_cwd_str);
        let ag = p.agent.filter(|s| !s.is_empty()).unwrap_or("agent");
        let k = p.kind.filter(|s| !s.is_empty()).unwrap_or("content");
        let raw_text = p.content;
        let total_bytes = raw_text.len();

        let target_path = p
            .path
            .filter(|s| !s.is_empty())
            .or(p.source_id.filter(|s| !s.is_empty()))
            .or(p.label.filter(|s| !s.is_empty()))
            .unwrap_or("output");
        let lbl = p.label.filter(|s| !s.is_empty()).unwrap_or(target_path);

        let now_dt = Utc::now();
        let now_ms = now_dt.timestamp_millis();
        let iso_date = now_dt.to_rfc3339_opts(SecondsFormat::Millis, true);

        let chunks = chunk_content(
            raw_text,
            ChunkOptions {
                path: target_path,
                ..Default::default()
            },
        );
        let chunk_count = chunks.len();

        {
            let conn = self.conn.as_mut().unwrap();
            let tx = conn.unchecked_transaction()?;

            tx.execute(
                "INSERT OR REPLACE INTO sources (
                    path, session_id, worktree, agent, kind, label, bytes_total, chunk_count, created_ts, created_at, accessed_ts, mtime
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    target_path,
                    sid,
                    wt,
                    ag,
                    k,
                    lbl,
                    total_bytes as i64,
                    chunk_count as i64,
                    now_ms,
                    iso_date,
                    now_ms,
                    p.mtime
                ],
            )?;

            delete_chunks_for_path(&tx, target_path)?;
            let index_tri = should_index_trigram(target_path, total_bytes);

            {
                let mut ins_store = tx.prepare(
                    "INSERT INTO chunk_store
                     (path, session_id, worktree, agent, ord, start_line, end_line, context, title, body_zstd, body_len)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )?;
                let mut ins_chunk =
                    tx.prepare("INSERT INTO chunks (rowid, body, title) VALUES (?1, ?2, ?3)")?;
                let mut ins_tri =
                    tx.prepare("INSERT INTO chunks_tri (rowid, body) VALUES (?1, ?2)")?;
                let mut ins_ident =
                    tx.prepare("INSERT INTO chunks_ident (rowid, ident_tokens) VALUES (?1, ?2)")?;
                let mut vocab_terms: HashSet<String> = HashSet::new();

                for (ord, item) in chunks.iter().enumerate() {
                    let context = if item.context.is_empty() {
                        lbl.to_string()
                    } else {
                        item.context.clone()
                    };
                    let chunk_title = if context != lbl {
                        format!("{lbl} > {context}")
                    } else {
                        lbl.to_string()
                    };
                    let ident_tokens = super::split_code_identifiers(&item.text);
                    if vocab_terms.len() < 256 {
                        for tok in ident_tokens.split_whitespace() {
                            if tok.len() >= 4
                                && tok.len() <= 48
                                && tok.chars().all(|c| c.is_ascii_alphanumeric())
                            {
                                vocab_terms.insert(tok.to_string());
                                if vocab_terms.len() >= 256 {
                                    break;
                                }
                            }
                        }
                    }

                    let body_zstd = compress_body(&item.text);
                    ins_store.execute(params![
                        target_path,
                        sid,
                        wt,
                        ag,
                        ord as i64,
                        item.start_line as i64,
                        item.end_line as i64,
                        context,
                        chunk_title,
                        body_zstd,
                        item.text.len() as i64
                    ])?;
                    let rowid = tx.last_insert_rowid();
                    ins_chunk.execute(params![rowid, item.text, chunk_title])?;
                    if index_tri {
                        ins_tri.execute(params![rowid, item.text])?;
                    }
                    ins_ident.execute(params![rowid, ident_tokens])?;
                }

                if !vocab_terms.is_empty() {
                    let mut ins_vocab = tx.prepare(
                        "INSERT INTO vocab (term, doc_freq) VALUES (?1, 1)
                         ON CONFLICT(term) DO UPDATE SET doc_freq = doc_freq + 1",
                    )?;
                    for term in vocab_terms {
                        let _ = ins_vocab.execute(params![term]);
                    }
                }

                if p.embed
                    && let Some(emb) = crate::semantic::global_embedder()
                {
                    let mut ins_vec = tx.prepare(
                        "INSERT OR REPLACE INTO chunk_vectors (path, ord, model_id, dim, q_scale, vec_i8)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )?;
                    for (ord, item) in chunks.iter().take(64).enumerate() {
                        if let Some(vec_f32) = emb.embed(&item.text) {
                            let (q_scale, vec_i8) = crate::semantic::quantize_f32_to_i8(&vec_f32);
                            let raw_bytes: Vec<u8> = vec_i8.iter().map(|&b| b as u8).collect();
                            let _ = ins_vec.execute(params![
                                target_path,
                                ord as i64,
                                emb.model_id,
                                emb.dim as i64,
                                q_scale as f64,
                                raw_bytes
                            ]);
                        }
                    }
                }
            }

            tx.commit()?;
        }

        self.prune_stale_sources(50, 200);

        Ok(IndexResult {
            path: target_path.to_string(),
            bytes_total: total_bytes,
            chunk_count,
            label: lbl.to_string(),
            chunks,
        })
    }

    pub fn ensure_path_indexed(
        &mut self,
        target_path: &str,
        cwd: Option<&Path>,
        session_id: Option<&str>,
        agent: Option<&str>,
    ) -> Option<IndexedPathInfo> {
        if target_path.is_empty() {
            return None;
        }
        if self.open().is_err() {
            return None;
        }

        let lower = target_path.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let exists: Option<String> = self
                .conn
                .as_ref()
                .unwrap()
                .query_row(
                    "SELECT path FROM sources WHERE path = ?1",
                    params![target_path],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            return Some(IndexedPathInfo {
                path: target_path.to_string(),
                is_dir: false,
                is_url: true,
                exists: exists.is_some(),
                was_reindexed: false,
            });
        }

        let default_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let norm_cwd = cwd.unwrap_or(&default_cwd);
        let norm_cwd_str = norm_cwd.to_string_lossy().into_owned();

        let target_p = Path::new(target_path);
        let abs_path = if target_p.is_absolute() {
            normalize_path_lexical(target_p)
        } else {
            normalize_path_lexical(&norm_cwd.join(target_p))
        };

        let Ok(meta) = fs::metadata(&abs_path) else {
            return Some(IndexedPathInfo {
                path: target_path.to_string(),
                is_dir: false,
                is_url: false,
                exists: false,
                was_reindexed: false,
            });
        };

        let abs_str = abs_path.to_string_lossy().into_owned();
        let ag = agent.unwrap_or("agent");

        if meta.is_file() {
            let canonical_path =
                resolve_file_path(&abs_str, norm_cwd).unwrap_or_else(|| target_path.to_string());
            let current_mtime = file_mtime_ms(&meta);
            let file_size = meta.len() as i64;

            let existing: Option<(String, i64, i64)> = self
                .conn
                .as_ref()
                .unwrap()
                .query_row(
                    "SELECT path, mtime, bytes_total FROM sources WHERE path = ?1",
                    params![canonical_path],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();

            if let Some((_, ex_mtime, ex_bytes)) = existing
                && ex_mtime == current_mtime
                && ex_bytes == file_size
            {
                return Some(IndexedPathInfo {
                    path: canonical_path,
                    is_dir: false,
                    is_url: false,
                    exists: true,
                    was_reindexed: false,
                });
            }

            if let Ok(content) = fs::read_to_string(&abs_path) {
                let _ = self.index_content(IndexContentParams {
                    session_id,
                    worktree: Some(&norm_cwd_str),
                    agent: Some(ag),
                    kind: Some("file"),
                    label: Some(&canonical_path),
                    path: Some(&canonical_path),
                    content: &content,
                    mtime: current_mtime,
                    ..Default::default()
                });
                return Some(IndexedPathInfo {
                    path: canonical_path,
                    is_dir: false,
                    is_url: false,
                    exists: true,
                    was_reindexed: true,
                });
            }

            return Some(IndexedPathInfo {
                path: canonical_path,
                is_dir: false,
                is_url: false,
                exists: true,
                was_reindexed: false,
            });
        }

        if meta.is_dir() {
            let mut canonical_dir =
                resolve_file_path(&abs_str, norm_cwd).unwrap_or_else(|| target_path.to_string());
            if !canonical_dir.is_empty() && !canonical_dir.ends_with('/') {
                canonical_dir.push('/');
            }

            let max_bytes = self.get_max_auto_index_bytes(session_id);
            let exempt_exts: HashSet<String> =
                self.get_exempt_extensions(session_id).into_iter().collect();

            let mut files = Vec::new();
            let walker = WalkDir::new(&abs_path)
                .max_depth(6) // root (0) + 5 directory levels matching depth > 5 stop
                .into_iter()
                .filter_entry(|e| {
                    if e.depth() == 0 {
                        return true;
                    }
                    let name = e.file_name().to_string_lossy();
                    !name.starts_with('.') && name != "node_modules"
                });

            for entry in walker.flatten() {
                if entry.file_type().is_file() {
                    let ext = entry
                        .path()
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| format!(".{}", s.to_ascii_lowercase()))
                        .unwrap_or_default();
                    if !ext.is_empty() && exempt_exts.contains(&ext) {
                        continue;
                    }
                    files.push(entry.into_path());
                }
            }

            for f in files {
                let Ok(f_meta) = fs::metadata(&f) else {
                    continue;
                };
                if max_bytes > 0 && f_meta.len() > max_bytes {
                    continue;
                }
                let f_str = f.to_string_lossy().into_owned();
                let f_canonical =
                    resolve_file_path(&f_str, norm_cwd).unwrap_or_else(|| f_str.clone());
                let f_mtime = file_mtime_ms(&f_meta);
                let f_size = f_meta.len() as i64;

                let exist: Option<(String, i64, i64)> = self
                    .conn
                    .as_ref()
                    .unwrap()
                    .query_row(
                        "SELECT path, mtime, bytes_total FROM sources WHERE path = ?1",
                        params![f_canonical],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()
                    .ok()
                    .flatten();

                let needs_index = match exist {
                    Some((_, m, b)) => m != f_mtime || b != f_size,
                    None => true,
                };

                if needs_index && let Ok(content) = fs::read_to_string(&f) {
                    let _ = self.index_content(IndexContentParams {
                        session_id,
                        worktree: Some(&norm_cwd_str),
                        agent: Some(ag),
                        kind: Some("file"),
                        label: Some(&f_canonical),
                        path: Some(&f_canonical),
                        content: &content,
                        mtime: f_mtime,
                        ..Default::default()
                    });
                }
            }

            return Some(IndexedPathInfo {
                path: canonical_dir,
                is_dir: true,
                is_url: false,
                exists: true,
                was_reindexed: false,
            });
        }

        Some(IndexedPathInfo {
            path: target_path.to_string(),
            is_dir: false,
            is_url: false,
            exists: false,
            was_reindexed: false,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search(
        &mut self,
        queries: &[String],
        search_path: Option<&str>,
        source_id: Option<&str>,
        session_id: Option<&str>,
        worktree: Option<&Path>,
        scope: &str,
        limit: usize,
        offset: usize,
        reverse: bool,
        max_snippet_bytes: Option<usize>,
    ) -> rusqlite::Result<SearchResult> {
        self.open()?;
        let max_hits = limit.clamp(1, 20);
        let skip_hits = offset;

        let target = search_path
            .filter(|s| !s.is_empty())
            .or(source_id.filter(|s| !s.is_empty()));
        let mut path_filter: Option<String> = None;
        let mut is_dir = false;

        if let Some(t) = target {
            if let Some(indexed) = self.ensure_path_indexed(t, worktree, session_id, None) {
                is_dir = indexed.is_dir || (!indexed.exists && indexed.path.ends_with('/'));
                path_filter = Some(indexed.path);
            } else {
                path_filter = Some(t.to_string());
                is_dir = t.ends_with('/');
            }
        }

        let worktree_str = worktree.map(|w| w.to_string_lossy().into_owned());
        let mut scores: HashMap<String, RrfAccum> = HashMap::new();
        let conn = self.conn.as_ref().unwrap();

        for q in queries {
            if q.is_empty() {
                continue;
            }
            let porter_q = sanitize_fts_query(q);
            let trigram_q = sanitize_trigram_query(q);

            if !porter_q.is_empty() {
                let mut sql = String::from(
                    "SELECT c.id, c.path, c.ord, c.start_line, c.end_line, c.context, c.body_zstd, c.title, c.session_id, c.worktree, bm25(chunks) AS rank
                     FROM chunks
                     JOIN chunk_store c ON c.id = chunks.rowid
                     WHERE chunks MATCH ?1",
                );
                let mut dyn_params: Vec<String> = vec![porter_q];
                if let Some(pf) = &path_filter {
                    if is_dir {
                        let prefix = if pf.is_empty() || pf.ends_with('/') {
                            escape_sql_like(pf)
                        } else {
                            format!("{}/", escape_sql_like(pf))
                        };
                        sql.push_str(r" AND c.path LIKE ?2 ESCAPE '\'");
                        dyn_params.push(format!("{prefix}%"));
                    } else {
                        sql.push_str(" AND c.path = ?2");
                        dyn_params.push(pf.clone());
                    }
                } else if scope == "session"
                    && let Some(sid) = session_id
                {
                    sql.push_str(" AND c.session_id = ?2");
                    dyn_params.push(sid.to_string());
                } else if scope == "worktree"
                    && let Some(wt) = &worktree_str
                {
                    sql.push_str(" AND c.worktree = ?2");
                    dyn_params.push(wt.clone());
                }
                if reverse {
                    sql.push_str(" ORDER BY c.ord DESC, rank LIMIT 100");
                } else {
                    sql.push_str(" ORDER BY rank LIMIT 30");
                }

                if let Ok(mut stmt) = conn.prepare(&sql) {
                    let params_refs: Vec<&dyn rusqlite::ToSql> = dyn_params
                        .iter()
                        .map(|s| s as &dyn rusqlite::ToSql)
                        .collect();
                    if let Ok(rows) = stmt.query_map(params_refs.as_slice(), |r| {
                        Ok((
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, Vec<u8>>(6)?,
                            r.get::<_, String>(7)?,
                        ))
                    }) {
                        for (rank_idx, row_res) in rows.enumerate() {
                            let Ok((path, ord, start_line, end_line, context, body_zstd, title)) =
                                row_res
                            else {
                                continue;
                            };
                            let body = decompress_body(&body_zstd);
                            let key = format!("{path}:{ord}");
                            let rrf = 1.0 / (RRF_K + (rank_idx + 1) as f64);
                            scores
                                .entry(key)
                                .and_modify(|e| {
                                    e.rrf_score += rrf;
                                    e.matches += 1;
                                })
                                .or_insert(RrfAccum {
                                    path,
                                    ord,
                                    start_line,
                                    end_line,
                                    context,
                                    body,
                                    title,
                                    rrf_score: rrf,
                                    matches: 1,
                                });
                        }
                    }
                }
            }

            if !trigram_q.is_empty() {
                let mut sql_tri = String::from(
                    "SELECT c.id, c.path, c.ord, c.start_line, c.end_line, c.context, c.body_zstd, c.session_id
                     FROM chunks_tri
                     JOIN chunk_store c ON c.id = chunks_tri.rowid
                     WHERE chunks_tri MATCH ?1",
                );
                let mut dyn_params: Vec<String> = vec![trigram_q];
                if let Some(pf) = &path_filter {
                    if is_dir {
                        let prefix = if pf.is_empty() || pf.ends_with('/') {
                            escape_sql_like(pf)
                        } else {
                            format!("{}/", escape_sql_like(pf))
                        };
                        sql_tri.push_str(r" AND c.path LIKE ?2 ESCAPE '\'");
                        dyn_params.push(format!("{prefix}%"));
                    } else {
                        sql_tri.push_str(" AND c.path = ?2");
                        dyn_params.push(pf.clone());
                    }
                } else if scope == "session"
                    && let Some(sid) = session_id
                {
                    sql_tri.push_str(" AND c.session_id = ?2");
                    dyn_params.push(sid.to_string());
                } else if scope == "worktree"
                    && let Some(wt) = &worktree_str
                {
                    sql_tri.push_str(" AND c.worktree = ?2");
                    dyn_params.push(wt.clone());
                }
                if reverse {
                    sql_tri.push_str(" ORDER BY c.ord DESC, bm25(chunks_tri) LIMIT 100");
                } else {
                    sql_tri.push_str(" ORDER BY bm25(chunks_tri) LIMIT 30");
                }

                if let Ok(mut stmt) = conn.prepare(&sql_tri) {
                    let params_refs: Vec<&dyn rusqlite::ToSql> = dyn_params
                        .iter()
                        .map(|s| s as &dyn rusqlite::ToSql)
                        .collect();
                    if let Ok(rows) = stmt.query_map(params_refs.as_slice(), |r| {
                        Ok((
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, Vec<u8>>(6)?,
                        ))
                    }) {
                        for (rank_idx, row_res) in rows.enumerate() {
                            let Ok((path, ord, start_line, end_line, context, body_zstd)) = row_res
                            else {
                                continue;
                            };
                            let body = decompress_body(&body_zstd);
                            let key = format!("{path}:{ord}");
                            let rrf = 1.0 / (RRF_K + (rank_idx + 1) as f64);
                            scores
                                .entry(key)
                                .and_modify(|e| {
                                    e.rrf_score += rrf;
                                    e.matches += 1;
                                })
                                .or_insert(RrfAccum {
                                    path,
                                    ord,
                                    start_line,
                                    end_line,
                                    context,
                                    body,
                                    title: String::new(),
                                    rrf_score: rrf,
                                    matches: 1,
                                });
                        }
                    }
                }
            }

            // 3rd lexical lane: split-identifier FTS5 (camelCase / snake_case / acronyms)
            let ident_q = sanitize_fts_query(&super::split_code_identifiers(q));
            if !ident_q.is_empty() {
                let mut sql_ident = String::from(
                    "SELECT c.path, c.ord, c.start_line, c.end_line, c.context, c.body_zstd, c.title
                     FROM chunks_ident ci
                     JOIN chunk_store c ON c.id = ci.rowid
                     WHERE chunks_ident MATCH ?1",
                );
                let mut dyn_params: Vec<String> = vec![ident_q];
                if let Some(pf) = &path_filter {
                    if is_dir {
                        let prefix = if pf.is_empty() || pf.ends_with('/') {
                            escape_sql_like(pf)
                        } else {
                            format!("{}/", escape_sql_like(pf))
                        };
                        sql_ident.push_str(r" AND c.path LIKE ?2 ESCAPE '\'");
                        dyn_params.push(format!("{prefix}%"));
                    } else {
                        sql_ident.push_str(" AND c.path = ?2");
                        dyn_params.push(pf.clone());
                    }
                } else if scope == "session"
                    && let Some(sid) = session_id
                {
                    sql_ident.push_str(" AND c.session_id = ?2");
                    dyn_params.push(sid.to_string());
                } else if scope == "worktree"
                    && let Some(wt) = &worktree_str
                {
                    sql_ident.push_str(" AND c.worktree = ?2");
                    dyn_params.push(wt.clone());
                }
                if reverse {
                    sql_ident.push_str(" ORDER BY c.ord DESC, bm25(chunks_ident) LIMIT 100");
                } else {
                    sql_ident.push_str(" ORDER BY bm25(chunks_ident) LIMIT 30");
                }

                if let Ok(mut stmt) = conn.prepare(&sql_ident) {
                    let params_refs: Vec<&dyn rusqlite::ToSql> = dyn_params
                        .iter()
                        .map(|s| s as &dyn rusqlite::ToSql)
                        .collect();
                    if let Ok(rows) = stmt.query_map(params_refs.as_slice(), |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, Vec<u8>>(5)?,
                            r.get::<_, String>(6)?,
                        ))
                    }) {
                        for (rank_idx, row_res) in rows.enumerate() {
                            let Ok((path, ord, start_line, end_line, context, body_zstd, title)) =
                                row_res
                            else {
                                continue;
                            };
                            let body = decompress_body(&body_zstd);
                            let key = format!("{path}:{ord}");
                            let rrf = 1.0 / (RRF_K + (rank_idx + 1) as f64);
                            scores
                                .entry(key)
                                .and_modify(|e| {
                                    e.rrf_score += rrf;
                                    e.matches += 1;
                                })
                                .or_insert(RrfAccum {
                                    path,
                                    ord,
                                    start_line,
                                    end_line,
                                    context,
                                    body,
                                    title,
                                    rrf_score: rrf,
                                    matches: 1,
                                });
                        }
                    }
                }
            }

            // 4th lane (when Model2Vec static embedder is loaded): 3-way semantic RRF
            if let Some(emb) = crate::semantic::global_embedder()
                && let Some(q_f32) = emb.embed(q)
            {
                let (_q_scale, q_i8) = crate::semantic::quantize_f32_to_i8(&q_f32);
                let q_pre = crate::semantic::QueryI8::from_i8(q_i8);
                let mut sql_vec = String::from(
                    "SELECT c.id, cv.path, cv.ord, c.start_line, c.end_line, c.context, c.title, cv.vec_i8
                     FROM chunk_vectors cv
                     JOIN chunk_store c ON c.path = cv.path AND c.ord = cv.ord
                     JOIN sources s ON s.path = cv.path
                     WHERE cv.model_id = ?1",
                );
                let mut dyn_params: Vec<String> = vec![emb.model_id.clone()];
                if let Some(pf) = &path_filter {
                    if is_dir {
                        sql_vec.push_str(r" AND cv.path LIKE ?2 ESCAPE '\'");
                        dyn_params.push(format!("{}%", escape_sql_like(pf)));
                    } else {
                        sql_vec.push_str(" AND cv.path = ?2");
                        dyn_params.push(pf.clone());
                    }
                } else if scope == "session"
                    && let Some(sid) = session_id
                {
                    sql_vec.push_str(" AND c.session_id = ?2");
                    dyn_params.push(sid.to_string());
                } else if scope == "worktree"
                    && let Some(wt) = &worktree_str
                {
                    sql_vec.push_str(" AND c.worktree = ?2");
                    dyn_params.push(wt.clone());
                }
                sql_vec.push_str(" ORDER BY s.accessed_ts DESC, cv.ord ASC LIMIT 8000");

                if let Ok(mut stmt) = conn.prepare(&sql_vec) {
                    let params_refs: Vec<&dyn rusqlite::ToSql> = dyn_params
                        .iter()
                        .map(|s| s as &dyn rusqlite::ToSql)
                        .collect();
                    if let Ok(rows) = stmt.query_map(params_refs.as_slice(), |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, Vec<u8>>(7)?,
                        ))
                    }) {
                        type VecScoreRow = (f32, i64, String, i64, i64, i64, String, String);
                        let mut scored: Vec<VecScoreRow> = Vec::new();
                        for row in rows.flatten() {
                            let (id, path, ord, sl, el, ctx, title, raw_u8) = row;
                            let sim = q_pre.cosine_u8(&raw_u8);
                            if sim > 0.15 {
                                scored.push((sim, id, path, ord, sl, el, ctx, title));
                            }
                        }
                        if scored.len() > 30 {
                            scored.select_nth_unstable_by(29, |a, b| {
                                b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal)
                            });
                            scored.truncate(30);
                        }
                        scored.sort_by(|a, b| {
                            b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal)
                        });
                        if let Ok(mut body_stmt) =
                            conn.prepare_cached("SELECT body_zstd FROM chunk_store WHERE id = ?1")
                        {
                            for (
                                rank_idx,
                                (_, id, path, ord, start_line, end_line, context, title),
                            ) in scored.into_iter().take(30).enumerate()
                            {
                                let body = body_stmt
                                    .query_row(params![id], |r| r.get::<_, Vec<u8>>(0))
                                    .map(|b| decompress_body(&b))
                                    .unwrap_or_default();
                                let key = format!("{path}:{ord}");
                                let rrf = 1.0 / (RRF_K + (rank_idx + 1) as f64);
                                scores
                                    .entry(key)
                                    .and_modify(|e| {
                                        e.rrf_score += rrf;
                                        e.matches += 1;
                                    })
                                    .or_insert(RrfAccum {
                                        path,
                                        ord,
                                        start_line,
                                        end_line,
                                        context,
                                        body,
                                        title,
                                        rrf_score: rrf,
                                        matches: 1,
                                    });
                            }
                        }
                    }
                }
            }
        }

        // Levenshtein fuzzy fallback when all 3 lexical lanes return 0 hits
        let mut fuzzy_corrections: Vec<(String, String)> = Vec::new();
        if scores.is_empty() {
            let mut corrected_queries: Vec<String> = Vec::new();
            for q in queries {
                let mut tokens_out = Vec::new();
                let mut changed = false;
                for tok in q.split_whitespace() {
                    let low = tok.to_ascii_lowercase();
                    if low.len() >= 4 && low.chars().all(|c| c.is_ascii_alphanumeric()) {
                        let max_d = if low.len() <= 5 { 1 } else { 2 };
                        let min_len = low.len().saturating_sub(max_d) as i64;
                        let max_len = (low.len() + max_d) as i64;
                        let mut best: Option<(usize, i64, String)> = None;
                        if let Ok(mut stmt) = conn.prepare(
                            "SELECT term, doc_freq FROM vocab WHERE length(term) BETWEEN ?1 AND ?2 ORDER BY doc_freq DESC LIMIT 500",
                        ) && let Ok(rows) = stmt.query_map(params![min_len, max_len], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                        }) {
                            for row in rows.flatten() {
                                let (cand, df) = row;
                                if let Some(d) = super::levenshtein_bounded(&low, &cand, max_d)
                                    && d > 0
                                {
                                    let replace = match &best {
                                        None => true,
                                        Some((bd, bdf, _)) => d < *bd || (d == *bd && df > *bdf),
                                    };
                                    if replace {
                                        best = Some((d, df, cand));
                                    }
                                }
                            }
                        }
                        if let Some((_, _, cand)) = best {
                            fuzzy_corrections.push((tok.to_string(), cand.clone()));
                            tokens_out.push(cand);
                            changed = true;
                            continue;
                        }
                    }
                    tokens_out.push(tok.to_string());
                }
                if changed {
                    corrected_queries.push(tokens_out.join(" "));
                }
            }
            for cq in &corrected_queries {
                let porter_q = sanitize_fts_query(cq);
                if !porter_q.is_empty() {
                    let mut sql = String::from(
                        "SELECT c.id, c.path, c.ord, c.start_line, c.end_line, c.context, c.body_zstd, c.title, c.session_id, c.worktree, bm25(chunks) AS rank
                         FROM chunks
                         JOIN chunk_store c ON c.id = chunks.rowid
                         WHERE chunks MATCH ?1",
                    );
                    let mut dyn_params: Vec<String> = vec![porter_q];
                    if let Some(pf) = &path_filter {
                        if is_dir {
                            sql.push_str(r" AND c.path LIKE ?2 ESCAPE '\'");
                            dyn_params.push(format!("{}%", escape_sql_like(pf)));
                        } else {
                            sql.push_str(" AND c.path = ?2");
                            dyn_params.push(pf.clone());
                        }
                    } else if scope == "session"
                        && let Some(sid) = session_id
                    {
                        sql.push_str(" AND c.session_id = ?2");
                        dyn_params.push(sid.to_string());
                    } else if scope == "worktree"
                        && let Some(wt) = &worktree_str
                    {
                        sql.push_str(" AND c.worktree = ?2");
                        dyn_params.push(wt.clone());
                    }
                    sql.push_str(" ORDER BY rank LIMIT 20");
                    if let Ok(mut stmt) = conn.prepare(&sql) {
                        let params_refs: Vec<&dyn rusqlite::ToSql> = dyn_params
                            .iter()
                            .map(|s| s as &dyn rusqlite::ToSql)
                            .collect();
                        if let Ok(rows) = stmt.query_map(params_refs.as_slice(), |r| {
                            Ok((
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                                r.get::<_, i64>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, Vec<u8>>(6)?,
                                r.get::<_, String>(7)?,
                            ))
                        }) {
                            for (rank_idx, row_res) in rows.enumerate() {
                                let Ok((
                                    path,
                                    ord,
                                    start_line,
                                    end_line,
                                    context,
                                    body_zstd,
                                    title,
                                )) = row_res
                                else {
                                    continue;
                                };
                                let body = decompress_body(&body_zstd);
                                let key = format!("{path}:{ord}");
                                let rrf = 1.0 / (RRF_K + (rank_idx + 1) as f64);
                                scores
                                    .entry(key)
                                    .and_modify(|e| {
                                        e.rrf_score += rrf;
                                        e.matches += 1;
                                    })
                                    .or_insert(RrfAccum {
                                        path,
                                        ord,
                                        start_line,
                                        end_line,
                                        context,
                                        body,
                                        title,
                                        rrf_score: rrf,
                                        matches: 1,
                                    });
                            }
                        }
                    }
                }
            }
        }

        let mut all_hits: Vec<RrfAccum> = scores.into_values().collect();
        if reverse {
            all_hits.sort_by(|a, b| {
                b.ord.cmp(&a.ord).then_with(|| {
                    b.rrf_score
                        .partial_cmp(&a.rrf_score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            });
        } else {
            all_hits.sort_by(|a, b| {
                b.rrf_score
                    .partial_cmp(&a.rrf_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }

        let total_matches = all_hits.len();
        if !reverse && skip_hits == 0 && all_hits.len() > max_hits {
            all_hits = mmr_diversify_hits(all_hits, max_hits, 0.80);
        }
        let snippet_budget = max_snippet_bytes.unwrap_or(SNIPPET_MAX_BYTES);
        let paginated = all_hits
            .into_iter()
            .skip(skip_hits)
            .take(max_hits)
            .map(|hit| {
                let start_l = hit.start_line.max(1);
                let end_l = hit.end_line.max(1);
                let snippet = generate_context_snippet(
                    &hit.body,
                    queries,
                    &hit.context,
                    start_l as usize,
                    end_l as usize,
                    snippet_budget,
                );
                let ctx = if !hit.context.is_empty() {
                    hit.context.clone()
                } else if !hit.title.is_empty() {
                    hit.title.clone()
                } else {
                    hit.path.clone()
                };
                let title = if !hit.title.is_empty() {
                    hit.title
                } else {
                    hit.path.clone()
                };
                SearchHit {
                    path: hit.path,
                    ord: hit.ord,
                    start_line: start_l,
                    end_line: end_l,
                    context: ctx,
                    title,
                    rrf_score: (hit.rrf_score * 100_000.0).round() / 100_000.0,
                    matches: hit.matches,
                    snippet,
                }
            })
            .collect::<Vec<_>>();

        let returned = paginated.len();
        Ok(SearchResult {
            queries: queries.to_vec(),
            path: path_filter,
            reverse,
            hits: paginated,
            total_matches,
            returned,
            offset: skip_hits,
            limit: max_hits,
            fuzzy_corrections,
        })
    }
}

fn token_hashes(text: &str) -> Vec<u64> {
    let mut hashes: Vec<u64> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3)
        .take(96)
        .map(|w| {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in w.bytes() {
                h ^= b.to_ascii_lowercase() as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            h
        })
        .collect();
    hashes.sort_unstable();
    hashes.dedup();
    hashes
}

fn sorted_jaccard(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (mut i, mut j, mut inter) = (0usize, 0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                inter += 1;
                i += 1;
                j += 1;
            }
        }
    }
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        (inter as f64) / (union as f64)
    }
}

fn mmr_diversify_hits(mut hits: Vec<RrfAccum>, max_keep: usize, lambda: f64) -> Vec<RrfAccum> {
    if hits.len() <= 1 || max_keep == 0 {
        return hits;
    }
    let pool_len = hits.len().min(max_keep.saturating_mul(4));
    let mut pool: Vec<Option<RrfAccum>> = hits.drain(..pool_len).map(Some).collect();
    let tokens: Vec<Vec<u64>> = pool
        .iter()
        .map(|h| token_hashes(&h.as_ref().unwrap().body))
        .collect();
    let max_rrf = pool[0].as_ref().unwrap().rrf_score.max(1e-9);

    let mut selected_idx = Vec::with_capacity(max_keep.min(pool_len));
    let mut out = Vec::with_capacity(max_keep.min(pool_len));
    // Hit #1 is always the highest-RRF hit.
    selected_idx.push(0usize);
    out.push(pool[0].take().unwrap());

    while out.len() < max_keep && out.len() < pool_len {
        let mut best_i = None;
        let mut best_mmr = f64::NEG_INFINITY;
        for i in 1..pool_len {
            let Some(cand) = pool[i].as_ref() else {
                continue;
            };
            let rel = cand.rrf_score / max_rrf;
            let mut max_sim = 0.0_f64;
            for &s in &selected_idx {
                let sim = sorted_jaccard(&tokens[i], &tokens[s]);
                if sim > max_sim {
                    max_sim = sim;
                }
            }
            let mmr = lambda * rel - (1.0 - lambda) * max_sim;
            if mmr > best_mmr {
                best_mmr = mmr;
                best_i = Some(i);
            }
        }
        let Some(bi) = best_i else { break };
        selected_idx.push(bi);
        out.push(pool[bi].take().unwrap());
    }
    out
}
