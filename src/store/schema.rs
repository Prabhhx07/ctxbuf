use super::ContextModeStore;
use rusqlite::OptionalExtension;

impl ContextModeStore {
    pub fn init_schema(&mut self) -> rusqlite::Result<()> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(());
        };

        let _ = conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -16384;
             PRAGMA temp_store = MEMORY;
             PRAGMA mmap_size = 67108864;
             PRAGMA journal_size_limit = 33554432;",
        );

        // Read-only fast path: skip WAL mode change, DDL, PRAGMA table_info, and UPDATE meta
        // when this database is already initialized at Schema v8.
        if let Ok(Some(ver)) = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
            && ver == "8"
        {
            return Ok(());
        }

        let _ = conn.execute_batch("PRAGMA journal_mode = WAL;");

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sources (
                path TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                worktree TEXT NOT NULL,
                agent TEXT NOT NULL,
                kind TEXT NOT NULL,
                label TEXT NOT NULL,
                bytes_total INTEGER NOT NULL DEFAULT 0,
                chunk_count INTEGER NOT NULL DEFAULT 0,
                created_ts INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                accessed_ts INTEGER NOT NULL,
                mtime INTEGER DEFAULT 0
            );

            CREATE INDEX IF NOT EXISTS idx_sources_session ON sources(session_id);
            CREATE INDEX IF NOT EXISTS idx_sources_worktree ON sources(worktree);

            CREATE TABLE IF NOT EXISTS events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                worktree TEXT NOT NULL,
                agent TEXT NOT NULL,
                kind TEXT NOT NULL,
                tool TEXT,
                key TEXT,
                path TEXT,
                ok INTEGER NOT NULL DEFAULT 1,
                exit_code INTEGER,
                bytes INTEGER NOT NULL DEFAULT 0,
                body TEXT,
                turn INTEGER NOT NULL DEFAULT 0,
                sandbox_bytes INTEGER NOT NULL DEFAULT 0,
                returned_bytes INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                accessed_at TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_events_session ON events(session_id);
            CREATE INDEX IF NOT EXISTS idx_events_turn ON events(session_id, turn);

            CREATE VIRTUAL TABLE IF NOT EXISTS chunks USING fts5(
                path UNINDEXED,
                session_id UNINDEXED,
                worktree UNINDEXED,
                agent UNINDEXED,
                ord UNINDEXED,
                start_line UNINDEXED,
                end_line UNINDEXED,
                context UNINDEXED,
                body,
                title,
                tokenize = 'porter unicode61 remove_diacritics 2'
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS chunks_tri USING fts5(
                path UNINDEXED,
                session_id UNINDEXED,
                ord UNINDEXED,
                start_line UNINDEXED,
                end_line UNINDEXED,
                context UNINDEXED,
                body,
                tokenize = 'trigram'
            );

            CREATE TABLE IF NOT EXISTS hook_runs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts INTEGER NOT NULL,
                hook_event TEXT NOT NULL,
                tool_name TEXT,
                decision TEXT NOT NULL,
                duration_ms REAL NOT NULL,
                ok INTEGER NOT NULL DEFAULT 1,
                error_msg TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_hook_runs_ts ON hook_runs(ts);

            CREATE TABLE IF NOT EXISTS url_cache (
                url TEXT PRIMARY KEY,
                etag TEXT,
                content_type TEXT NOT NULL DEFAULT '',
                fetched_ts INTEGER NOT NULL,
                markdown TEXT NOT NULL,
                content_hash TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS chunks_ident USING fts5(
                path UNINDEXED,
                session_id UNINDEXED,
                worktree UNINDEXED,
                ord UNINDEXED,
                start_line UNINDEXED,
                end_line UNINDEXED,
                context UNINDEXED,
                ident_tokens,
                tokenize = 'unicode61 remove_diacritics 2'
            );

            CREATE TABLE IF NOT EXISTS vocab (
                term TEXT PRIMARY KEY,
                doc_freq INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS chunk_vectors (
                path TEXT NOT NULL,
                ord INTEGER NOT NULL,
                model_id TEXT NOT NULL,
                dim INTEGER NOT NULL,
                q_scale REAL NOT NULL,
                vec_i8 BLOB NOT NULL,
                PRIMARY KEY (path, ord, model_id)
            );

            CREATE TABLE IF NOT EXISTS chunk_store (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT NOT NULL,
                session_id TEXT NOT NULL,
                worktree TEXT NOT NULL,
                agent TEXT NOT NULL,
                ord INTEGER NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                context TEXT NOT NULL,
                title TEXT NOT NULL,
                body_zstd BLOB NOT NULL,
                body_len INTEGER NOT NULL,
                UNIQUE(path, ord)
            );
            CREATE INDEX IF NOT EXISTS idx_chunk_store_path ON chunk_store(path);
            CREATE INDEX IF NOT EXISTS idx_chunk_store_session ON chunk_store(session_id);
            CREATE INDEX IF NOT EXISTS idx_chunk_store_worktree ON chunk_store(worktree);
            CREATE INDEX IF NOT EXISTS idx_sources_session_accessed ON sources(session_id, accessed_ts DESC);
            CREATE INDEX IF NOT EXISTS idx_sources_accessed_ts ON sources(accessed_ts);
            CREATE INDEX IF NOT EXISTS idx_chunk_vectors_model ON chunk_vectors(model_id, path, ord);",
        )?;

        // Migration check: upgrade existing v2/v3 databases to v4
        let source_cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(sources)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.filter_map(Result::ok).collect()
        };
        if source_cols.iter().any(|c| c == "id") && !source_cols.iter().any(|c| c == "path") {
            let _ = conn.execute_batch("ALTER TABLE sources RENAME COLUMN id TO path;");
        }
        if !source_cols.iter().any(|c| c == "mtime") {
            let _ = conn.execute_batch("ALTER TABLE sources ADD COLUMN mtime INTEGER DEFAULT 0;");
        }

        let needs_chunks_upgrade = {
            let mut needs = false;
            if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(chunks)") {
                let cols: Vec<String> = stmt
                    .query_map([], |r| r.get::<_, String>(1))
                    .ok()
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .collect();
                if !cols.iter().any(|c| c == "start_line")
                    || !cols.iter().any(|c| c == "context")
                    || !cols.iter().any(|c| c == "path")
                {
                    needs = true;
                }
            } else {
                needs = true;
            }
            needs
        };

        if needs_chunks_upgrade {
            let _ = conn.execute_batch(
                "DROP TABLE IF EXISTS chunks;
                 DROP TABLE IF EXISTS chunks_tri;
                 CREATE VIRTUAL TABLE IF NOT EXISTS chunks USING fts5(
                    path UNINDEXED,
                    session_id UNINDEXED,
                    worktree UNINDEXED,
                    agent UNINDEXED,
                    ord UNINDEXED,
                    start_line UNINDEXED,
                    end_line UNINDEXED,
                    context UNINDEXED,
                    body,
                    title,
                    tokenize = 'porter unicode61 remove_diacritics 2'
                 );
                 CREATE VIRTUAL TABLE IF NOT EXISTS chunks_tri USING fts5(
                    path UNINDEXED,
                    session_id UNINDEXED,
                    ord UNINDEXED,
                    start_line UNINDEXED,
                    end_line UNINDEXED,
                    context UNINDEXED,
                    body,
                    tokenize = 'trigram'
                 );
                 DELETE FROM sources;",
            );
        }

        let version_exists: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .optional()?;

        // Schema v7 -> v8 migration: move chunk text into zstd-compressed `chunk_store`
        // and convert FTS5 tables to contentless_delete=1 to eliminate 3x text duplication.
        if version_exists.as_deref() != Some("8") {
            let has_old_chunks: bool = conn
                .prepare("PRAGMA table_info(chunks)")
                .and_then(|mut s| {
                    let cols: Vec<String> = s
                        .query_map([], |r| r.get::<_, String>(1))?
                        .filter_map(Result::ok)
                        .collect();
                    Ok(cols.iter().any(|c| c == "path"))
                })
                .unwrap_or(false);

            if has_old_chunks {
                type LegacyChunkRow = (
                    String,
                    String,
                    String,
                    String,
                    i64,
                    i64,
                    i64,
                    String,
                    String,
                    String,
                );
                let mut existing_rows: Vec<LegacyChunkRow> = Vec::new();
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT path, session_id, worktree, agent, ord, start_line, end_line, context, title, body FROM chunks",
                ) && let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                    ))
                }) {
                    for row in rows.flatten() {
                        existing_rows.push(row);
                    }
                }

                let tx = conn.unchecked_transaction()?;
                {
                    let mut ins_cs = tx.prepare(
                        "INSERT OR IGNORE INTO chunk_store
                         (path, session_id, worktree, agent, ord, start_line, end_line, context, title, body_zstd, body_len)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    )?;
                    for (path, sid, wt, ag, ord, sl, el, ctx, title, body) in &existing_rows {
                        let compressed = zstd::encode_all(body.as_bytes(), 3)
                            .unwrap_or_else(|_| body.as_bytes().to_vec());
                        let _ = ins_cs.execute(rusqlite::params![
                            path,
                            sid,
                            wt,
                            ag,
                            ord,
                            sl,
                            el,
                            ctx,
                            title,
                            compressed,
                            body.len() as i64
                        ]);
                    }
                }
                tx.execute_batch(
                    "DROP TABLE IF EXISTS chunks;
                     DROP TABLE IF EXISTS chunks_tri;
                     DROP TABLE IF EXISTS chunks_ident;
                     CREATE VIRTUAL TABLE chunks USING fts5(
                         body,
                         title,
                         content='',
                         contentless_delete=1,
                         tokenize = 'porter unicode61 remove_diacritics 2'
                     );
                     CREATE VIRTUAL TABLE chunks_tri USING fts5(
                         body,
                         content='',
                         contentless_delete=1,
                         tokenize = 'trigram'
                     );
                     CREATE VIRTUAL TABLE chunks_ident USING fts5(
                         ident_tokens,
                         content='',
                         contentless_delete=1,
                         tokenize = 'unicode61 remove_diacritics 2'
                     );",
                )?;

                // Re-populate FTS5 indexes from chunk_store
                let mut cs_rows: Vec<(i64, String, String, Vec<u8>, i64)> = Vec::new();
                if let Ok(mut stmt) = tx.prepare(
                    "SELECT c.id, c.path, c.title, c.body_zstd, COALESCE(s.bytes_total, 0)
                     FROM chunk_store c LEFT JOIN sources s ON s.path = c.path",
                ) && let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                }) {
                    for row in rows.flatten() {
                        cs_rows.push(row);
                    }
                }
                {
                    let mut ins_c =
                        tx.prepare("INSERT INTO chunks(rowid, body, title) VALUES (?1, ?2, ?3)")?;
                    let mut ins_t =
                        tx.prepare("INSERT INTO chunks_tri(rowid, body) VALUES (?1, ?2)")?;
                    let mut ins_i = tx
                        .prepare("INSERT INTO chunks_ident(rowid, ident_tokens) VALUES (?1, ?2)")?;
                    for (id, path, title, body_zstd, bytes_total) in cs_rows {
                        let body = zstd::decode_all(body_zstd.as_slice())
                            .map(|b| String::from_utf8_lossy(&b).into_owned())
                            .unwrap_or_else(|_| String::from_utf8_lossy(&body_zstd).into_owned());
                        let _ = ins_c.execute(rusqlite::params![id, body, title]);
                        let _ = ins_i
                            .execute(rusqlite::params![id, super::split_code_identifiers(&body)]);
                        if bytes_total <= 65536
                            || path.ends_with(".rs")
                            || path.ends_with(".py")
                            || path.ends_with(".ts")
                            || path.ends_with(".js")
                            || path.ends_with(".cs")
                            || path.ends_with(".cpp")
                            || path.ends_with(".md")
                        {
                            let _ = ins_t.execute(rusqlite::params![id, body]);
                        }
                    }
                }
                tx.commit()?;
            } else {
                // Fresh DB: ensure contentless-delete FTS5 tables
                let _ = conn.execute_batch(
                    "DROP TABLE IF EXISTS chunks;
                     DROP TABLE IF EXISTS chunks_tri;
                     DROP TABLE IF EXISTS chunks_ident;
                     CREATE VIRTUAL TABLE chunks USING fts5(
                         body,
                         title,
                         content='',
                         contentless_delete=1,
                         tokenize = 'porter unicode61 remove_diacritics 2'
                     );
                     CREATE VIRTUAL TABLE chunks_tri USING fts5(
                         body,
                         content='',
                         contentless_delete=1,
                         tokenize = 'trigram'
                     );
                     CREATE VIRTUAL TABLE chunks_ident USING fts5(
                         ident_tokens,
                         content='',
                         contentless_delete=1,
                         tokenize = 'unicode61 remove_diacritics 2'
                     );",
                );
            }
        }

        if version_exists.is_none() {
            conn.execute(
                "INSERT INTO meta(key, value) VALUES ('schema_version', '8')",
                [],
            )?;
        } else {
            conn.execute(
                "UPDATE meta SET value = '8' WHERE key = 'schema_version'",
                [],
            )?;
        }

        Ok(())
    }
}
