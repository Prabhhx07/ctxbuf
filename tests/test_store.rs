use ctxbuf::checkpoint::WorktreeCheckpoint;
use ctxbuf::store::{
    ContextModeStore, DEFAULT_MAX_AUTO_INDEX_BYTES, IndexContentParams, RecordEventParams,
    resolve_file_path,
};
use rusqlite::Connection;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

#[test]
fn test_store_init_fts5_indexing_and_rrf_search() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test.db");
    let mut store = ContextModeStore::new(Some(db_path));

    let doc = store.doctor();
    assert_eq!(doc["status"], "HEALTHY");
    assert_eq!(doc["allOk"], true);

    let sample_text = r#"
      class FlightComputerService {
        calculateOrbitalVelocity(mass, radius) {
          const G = 6.67430e-11;
          return Math.sqrt((G * mass) / radius);
        }
      }
      export default FlightComputerService;
    "#;

    let wt_str = tmp.path().to_string_lossy().into_owned();
    let index_res = store
        .index_content(IndexContentParams {
            session_id: Some("session-1"),
            worktree: Some(&wt_str),
            agent: Some("agent"),
            kind: Some("content"),
            label: Some("flight_computer.js"),
            content: sample_text,
            ..Default::default()
        })
        .unwrap();

    assert!(!index_res.path.is_empty());
    assert!(index_res.chunk_count >= 1);
    assert_eq!(index_res.bytes_total, sample_text.len());

    let search_res = store
        .search(
            &["calculateOrbitalVelocity".to_string()],
            None,
            None,
            Some("session-1"),
            None,
            "session",
            5,
            0,
            false,
            None,
        )
        .unwrap();
    assert!(!search_res.hits.is_empty());
    assert!(
        search_res.hits[0]
            .snippet
            .contains("calculateOrbitalVelocity")
    );

    let tri_res = store
        .search(
            &["6.67430e-11".to_string()],
            None,
            None,
            Some("session-1"),
            None,
            "session",
            5,
            0,
            false,
            None,
        )
        .unwrap();
    assert!(!tri_res.hits.is_empty());
    assert!(tri_res.hits[0].snippet.contains("6.67430e-11"));

    store
        .record_event(RecordEventParams {
            session_id: Some("session-1"),
            worktree: Some(&wt_str),
            agent: Some("agent"),
            kind: Some("execution"),
            tool: Some("ctx_execute"),
            bytes: 2048,
            sandbox_bytes: 2048,
            returned_bytes: 256,
            ..Default::default()
        })
        .unwrap();

    let stats = store.get_stats(Some("session-1"), None).unwrap();
    assert_eq!(stats.calls, 1);
    assert!(stats.total_raw_bytes >= 2048);
    assert_eq!(stats.total_returned_bytes, 256);
    assert!(stats.savings_percent > 80.0);

    let state = store.get_resume_state(Some("session-1"), 5, None).unwrap();
    assert_eq!(state["recentSources"].as_array().unwrap().len(), 1);
    assert_eq!(state["recentEvents"].as_array().unwrap().len(), 1);

    // Regression test for upstream lifetime bug (selecting dropped `id` instead of `path`)
    let life_state = store.get_resume_state(Some("lifetime"), 5, None).unwrap();
    assert_eq!(life_state["recentSources"].as_array().unwrap().len(), 1);
    assert_eq!(life_state["recentSources"][0]["path"], index_res.path);

    let chunks = store.get_source_chunks(&index_res.path).unwrap();
    assert!(!chunks.is_empty());
    assert!(
        chunks[0]["body"]
            .as_str()
            .unwrap()
            .contains("FlightComputerService")
    );

    let purge_res = store
        .purge("session", Some("session-1"), None, None)
        .unwrap();
    assert_eq!(purge_res["ok"], true);
    let stats_after = store.get_stats(Some("session-1"), None).unwrap();
    assert_eq!(stats_after.calls, 0);

    assert!(!store.is_paused(Some("session-1")));
    store.set_paused(true, Some("session-1"));
    assert!(store.is_paused(Some("session-1")));
    store.set_paused(false, Some("session-1"));
    assert!(!store.is_paused(Some("session-1")));
}

#[test]
fn test_store_category_toggles_and_custom_extensions() {
    let tmp = TempDir::new().unwrap();
    let mut store = ContextModeStore::new(Some(tmp.path().join("cats.db")));
    let sid = Some("test-session-cats");

    let default_cats = store.get_exempt_categories(sid);
    for expected in [
        "images",
        "documents",
        "models3d",
        "music",
        "video",
        "archives",
    ] {
        assert!(default_cats.contains(&expected.to_string()));
    }
    assert!(!default_cats.contains(&"code".to_string()));
    assert!(store.get_custom_exempt_extensions(sid).is_empty());

    let default_exts = store.get_exempt_extensions(sid);
    assert!(default_exts.contains(&".png".to_string()));
    assert!(default_exts.contains(&".pdf".to_string()));
    assert!(default_exts.contains(&".blend".to_string()));
    assert!(default_exts.contains(&".mp3".to_string()));
    assert!(!default_exts.contains(&".py".to_string()));

    store.toggle_exempt_category("code", Some(true), sid);
    assert!(
        store
            .get_exempt_categories(sid)
            .contains(&"code".to_string())
    );
    assert!(
        store
            .get_exempt_extensions(sid)
            .contains(&".py".to_string())
    );

    store.toggle_exempt_category("code", Some(false), sid);
    assert!(
        !store
            .get_exempt_categories(sid)
            .contains(&"code".to_string())
    );
    assert!(
        !store
            .get_exempt_extensions(sid)
            .contains(&".py".to_string())
    );

    store.add_custom_exempt_extension(".parquet", sid);
    assert_eq!(store.get_custom_exempt_extensions(sid), vec![".parquet"]);
    assert!(
        store
            .get_exempt_extensions(sid)
            .contains(&".parquet".to_string())
    );

    store.remove_custom_exempt_extension(".parquet", sid);
    assert!(store.get_custom_exempt_extensions(sid).is_empty());

    store.set_exempt_extensions(None, sid);
    assert!(store.get_custom_exempt_extensions(sid).is_empty());
    assert!(
        !store
            .get_exempt_categories(sid)
            .contains(&"code".to_string())
    );
    assert!(
        store
            .get_exempt_categories(sid)
            .contains(&"images".to_string())
    );
}

#[test]
fn test_store_cutoff_cascade_and_clear_overrides() {
    let tmp = TempDir::new().unwrap();
    let mut store = ContextModeStore::new(Some(tmp.path().join("cutoff.db")));

    assert_eq!(store.get_cutoff(None), 8192);
    assert_eq!(store.get_cutoff(Some("app")), 8192);
    assert_eq!(store.get_cutoff(Some("conv-1")), 8192);

    store.set_cutoff(4096, Some("all"));
    assert_eq!(store.get_cutoff(None), 4096);
    assert_eq!(store.get_cutoff(Some("app")), 4096);
    assert_eq!(store.get_cutoff(Some("conv-new")), 4096);
    assert!(!store.has_cutoff_override(Some("conv-new")));
    assert!(!store.has_cutoff_override(Some("app")));

    store.set_cutoff(16384, Some("app"));
    assert_eq!(store.get_cutoff(Some("app")), 16384);
    assert!(store.has_cutoff_override(Some("app")));
    assert_eq!(store.get_cutoff(Some("conv-in-session")), 16384);

    store.set_cutoff(2048, Some("lifetime"));
    assert_eq!(store.get_cutoff(None), 2048);
    assert_eq!(store.get_cutoff(Some("app")), 2048);
    assert_eq!(store.get_cutoff(Some("conv-brand-new")), 2048);
    assert!(!store.has_cutoff_override(Some("app")));

    store.set_cutoff(32768, Some("conv-custom"));
    assert_eq!(store.get_cutoff(Some("conv-custom")), 32768);
    assert!(store.has_cutoff_override(Some("conv-custom")));
    assert_eq!(store.get_cutoff(Some("conv-another-new")), 2048);

    store.set_cutoff(8192, Some("app"));
    store.clear_session_overrides();
    assert_eq!(store.get_cutoff(Some("app")), 2048);
    assert!(!store.has_cutoff_override(Some("app")));

    store.set_cutoff(0, Some("all"));
    assert_eq!(store.get_cutoff(None), 0);
    assert_eq!(store.get_cutoff(Some("app")), 0);
    assert_eq!(store.get_cutoff(Some("conv-disabled-test")), 0);
}

#[test]
fn test_store_savings_no_double_counting() {
    let tmp = TempDir::new().unwrap();
    let mut store = ContextModeStore::new(Some(tmp.path().join("savings.db")));
    let conv_id = "test-conv-savings";
    let wt_str = tmp.path().to_string_lossy().into_owned();
    let payload = "A".repeat(10000);

    store
        .index_content(IndexContentParams {
            session_id: Some(conv_id),
            worktree: Some(&wt_str),
            agent: Some("agent"),
            kind: Some("execution"),
            label: Some("python script"),
            content: &payload,
            ..Default::default()
        })
        .unwrap();
    store
        .record_event(RecordEventParams {
            session_id: Some(conv_id),
            worktree: Some(&wt_str),
            agent: Some("agent"),
            kind: Some("execution"),
            tool: Some("ctx_execute"),
            bytes: 10000,
            sandbox_bytes: 10000,
            returned_bytes: 2000,
            ..Default::default()
        })
        .unwrap();

    let s1 = store.get_stats(Some(conv_id), None).unwrap();
    assert_eq!(s1.total_raw_bytes, 10000);
    assert_eq!(s1.total_returned_bytes, 2000);
    assert_eq!(s1.kept_out_bytes, 8000);
    assert_eq!(s1.savings_percent, 80.0);
    assert_eq!(s1.tokens_kept_out, 2000);

    store
        .record_event(RecordEventParams {
            session_id: Some(conv_id),
            worktree: Some(&wt_str),
            agent: Some("researcher-subagent"),
            kind: Some("interception"),
            tool: Some("read_file"),
            bytes: 40000,
            sandbox_bytes: 40000,
            returned_bytes: 0,
            ..Default::default()
        })
        .unwrap();

    let s2 = store.get_stats(Some(conv_id), None).unwrap();
    assert_eq!(s2.total_raw_bytes, 50000);
    assert_eq!(s2.total_returned_bytes, 2000);
    assert_eq!(s2.kept_out_bytes, 48000);
    assert_eq!(s2.savings_percent, 96.0);
    assert_eq!(s2.tokens_kept_out, 12000);

    store
        .record_event(RecordEventParams {
            session_id: Some(conv_id),
            worktree: Some(&wt_str),
            agent: Some("agent"),
            kind: Some("cmd"),
            tool: Some("pwsh"),
            bytes: 1500,
            sandbox_bytes: 0,
            returned_bytes: 1500,
            ..Default::default()
        })
        .unwrap();

    let s3 = store.get_stats(Some(conv_id), None).unwrap();
    assert_eq!(s3.total_raw_bytes, 51500);
    assert_eq!(s3.total_returned_bytes, 3500);
    assert_eq!(s3.kept_out_bytes, 48000);
    assert_eq!(s3.savings_percent, 93.2);

    let resume = store.get_resume_state(Some(conv_id), 10, None).unwrap();
    assert!(
        resume["recentEvents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["agent"] == "researcher-subagent")
    );
}

#[test]
fn test_store_auto_index_cascade_resolve_and_idempotent_reindex() {
    let tmp = TempDir::new().unwrap();
    let mut store = ContextModeStore::new(Some(tmp.path().join("autoindex.db")));
    let sid = Some("test-session-autoindex");

    assert_eq!(
        store.get_max_auto_index_bytes(sid),
        DEFAULT_MAX_AUTO_INDEX_BYTES
    );
    store.set_max_auto_index_bytes(10 * 1024 * 1024, Some("all"));
    assert_eq!(store.get_max_auto_index_bytes(None), 10 * 1024 * 1024);
    assert_eq!(
        store.get_max_auto_index_bytes(Some("new-session")),
        10 * 1024 * 1024
    );
    store.set_max_auto_index_bytes(1024 * 1024, sid);
    assert_eq!(store.get_max_auto_index_bytes(sid), 1024 * 1024);
    store.set_max_auto_index_bytes(0, sid);
    assert_eq!(store.get_max_auto_index_bytes(sid), 0);

    let project_dir = tmp.path().join("my-project");
    fs::create_dir_all(&project_dir).unwrap();
    let sub_file = project_dir.join("src").join("index.ts");
    let rel_id = resolve_file_path(&sub_file.to_string_lossy(), &project_dir).unwrap();
    assert_eq!(rel_id, "src/index.ts");

    let outside_file = tmp.path().join("other").join("config.json");
    let abs_id = resolve_file_path(&outside_file.to_string_lossy(), &project_dir).unwrap();
    assert!(!abs_id.contains('\\'));
    assert!(abs_id.ends_with("other/config.json"));

    store
        .index_content(IndexContentParams {
            path: Some("docs/readme.md"),
            session_id: sid,
            kind: Some("file"),
            label: Some("docs/readme.md"),
            content: "First version with alpha keyword",
            ..Default::default()
        })
        .unwrap();
    assert_eq!(store.get_source_chunks("docs/readme.md").unwrap().len(), 1);

    store
        .index_content(IndexContentParams {
            path: Some("docs/readme.md"),
            session_id: sid,
            kind: Some("file"),
            label: Some("docs/readme.md"),
            content: "Second version with beta keyword replaced",
            ..Default::default()
        })
        .unwrap();
    let chunks = store.get_source_chunks("docs/readme.md").unwrap();
    assert_eq!(chunks.len(), 1);
    assert!(chunks[0]["body"].as_str().unwrap().contains("beta"));
}

#[test]
fn test_store_jit_ensure_path_indexed_and_worktree_purge() {
    let tmp = TempDir::new().unwrap();
    let mut store = ContextModeStore::new(Some(tmp.path().join("jit.db")));
    let sid = "test-session-jit";
    let sub_dir = tmp.path().join("src").join("services");
    fs::create_dir_all(&sub_dir).unwrap();

    let target_file = sub_dir.join("AuthService.ts");
    fs::write(
        &target_file,
        "export class AuthService { authenticateUser(token: string) { return true; } }",
    )
    .unwrap();

    let res1 = store
        .search(
            &["authenticateUser".to_string()],
            Some("src/services/AuthService.ts"),
            None,
            Some(sid),
            Some(tmp.path()),
            "session",
            5,
            0,
            false,
            None,
        )
        .unwrap();
    assert!(!res1.hits.is_empty());
    assert_eq!(res1.hits[0].path, "src/services/AuthService.ts");

    fs::write(
        &target_file,
        "export class AuthService { validateMfaChallenge(code: string) { return 42; } }",
    )
    .unwrap();
    // Modified byte length differs, triggering instant JIT reindex even within same filesystem timestamp tick
    let res2 = store
        .search(
            &["validateMfaChallenge".to_string()],
            Some("src/services/AuthService.ts"),
            None,
            Some(sid),
            Some(tmp.path()),
            "session",
            5,
            0,
            false,
            None,
        )
        .unwrap();
    assert!(!res2.hits.is_empty());
    assert!(res2.hits[0].snippet.contains("validateMfaChallenge"));

    fs::write(
        tmp.path().join("src").join("helper.ts"),
        "export function superHelperToken() { return 999; }",
    )
    .unwrap();
    let res_dir = store
        .search(
            &["superHelperToken".to_string()],
            Some("src/"),
            None,
            Some(sid),
            Some(tmp.path()),
            "session",
            5,
            0,
            false,
            None,
        )
        .unwrap();
    assert!(!res_dir.hits.is_empty());
    assert_eq!(res_dir.hits[0].path, "src/helper.ts");

    // Regression test for upstream bug: purge(worktree) must clean chunks_tri as well as chunks
    let wt_str = tmp.path().to_string_lossy().into_owned();
    store
        .purge("worktree", Some(sid), Some(&wt_str), None)
        .unwrap();
    let conn = store.connection().unwrap();
    let tri_count: i64 = conn
        .query_row("SELECT count(*) FROM chunks_tri", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tri_count, 0);
}

#[test]
fn test_store_v2_to_v4_migration_and_worktree_checkpoint() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy_v2.db");

    {
        let raw_db = Connection::open(&db_path).unwrap();
        raw_db
            .execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                INSERT INTO meta(key, value) VALUES ('schema_version', '2');
                CREATE TABLE sources (
                  id TEXT PRIMARY KEY,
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
                CREATE VIRTUAL TABLE chunks USING fts5(
                  source_id UNINDEXED,
                  session_id UNINDEXED,
                  worktree UNINDEXED,
                  agent UNINDEXED,
                  ord UNINDEXED,
                  body,
                  title,
                  tokenize = 'porter unicode61 remove_diacritics 2'
                );
                CREATE VIRTUAL TABLE chunks_tri USING fts5(
                  source_id UNINDEXED,
                  session_id UNINDEXED,
                  ord UNINDEXED,
                  body,
                  tokenize = 'trigram'
                );",
            )
            .unwrap();
    }

    let mut store = ContextModeStore::new(Some(db_path));
    store.open().unwrap();
    assert_eq!(store.get_meta("schema_version").as_deref(), Some("8"));

    store
        .index_content(IndexContentParams {
            path: Some("migrated/file.js"),
            content: "export function migratedV3Function() { return 123; }",
            session_id: Some("migrated-session"),
            ..Default::default()
        })
        .unwrap();

    let res = store
        .search(
            &["migratedV3Function".to_string()],
            Some("migrated/file.js"),
            None,
            Some("migrated-session"),
            None,
            "session",
            5,
            0,
            false,
            None,
        )
        .unwrap();
    assert!(!res.hits.is_empty());
    assert_eq!(res.hits[0].path, "migrated/file.js");

    // Worktree checkpoint across distinct conversation/session IDs
    let wt_str = tmp.path().to_string_lossy().into_owned();
    let mut cp = WorktreeCheckpoint::new(
        "conv-old-quota-exhausted",
        tmp.path(),
        "Port v2.0.1 plugin to Rust",
        "Run Wave 4 hook tests",
    );
    cp.completed = vec!["Wave 0".into(), "Wave 1".into(), "Wave 2".into()];
    cp.files = vec!["src/store.rs".into(), "src/checkpoint.rs".into()];
    cp.notes = Some("Zero schema changes".into());
    store.save_checkpoint(&cp).unwrap();

    let loaded = store.get_checkpoint(&wt_str).unwrap();
    assert_eq!(loaded.session_id, "conv-old-quota-exhausted");
    assert_eq!(loaded.next_step, "Run Wave 4 hook tests");
    assert_eq!(loaded.completed.len(), 3);

    let wt_resume = store.get_worktree_resume_state(&wt_str, 5).unwrap();
    assert_eq!(wt_resume["worktree"], cp.worktree);

    store.clear_checkpoint(&wt_str);
    assert!(store.get_checkpoint(&wt_str).is_none());
}

#[test]
fn test_store_reverse_large_log_worktree_scope_like_escape_and_ro_fast_path() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("wave15.db");

    // 1. reverse: true on >30 matching chunks must return newest tail chunks, not oldest 30
    {
        let mut store = ContextModeStore::new(Some(db_path.clone()));
        let mut big_log = String::new();
        for i in 0..80 {
            big_log.push_str(&format!(
                "2026-11-28T10:00:{:02}Z ERROR [worker] WaveFifteenTailMarker idx={i}\n",
                i % 60
            ));
            // Pad lines so chunker splits into >50 separate chunks
            for j in 0..30 {
                big_log.push_str(&format!(
                    "2026-11-28T10:00:{:02}Z INFO heartbeat filler {i}-{j}\n",
                    j % 60
                ));
            }
        }
        let indexed = store
            .index_content(IndexContentParams {
                path: Some("logs/big.log"),
                worktree: Some("C:/wt-a"),
                session_id: Some("s1"),
                content: &big_log,
                ..Default::default()
            })
            .unwrap();
        assert!(
            indexed.chunk_count >= 20,
            "expected >=20 chunks, got {}",
            indexed.chunk_count
        );

        let rev = store
            .search(
                &["WaveFifteenTailMarker".to_string()],
                Some("logs/big.log"),
                None,
                Some("s1"),
                None,
                "session",
                5,
                0,
                true,
                None,
            )
            .unwrap();
        assert!(!rev.hits.is_empty());
        assert!(
            rev.hits[0].ord >= 20,
            "reverse search returned stale chunk ord={}",
            rev.hits[0].ord
        );

        // 2. worktree scope isolation for trigram search (short camelCase/substring hitting chunks_tri)
        store
            .index_content(IndexContentParams {
                path: Some("wt_b/secret.rs"),
                worktree: Some("C:/wt-b"),
                session_id: Some("s2"),
                content: "pub fn uniqueWorktreeLeakProbe() { /* XyzTrigramNeedle */ }",
                ..Default::default()
            })
            .unwrap();
        let wt_a_path = Path::new("C:/wt-a");
        let leaked = store
            .search(
                &["XyzTrigramNeedle".to_string()],
                None,
                None,
                Some("s1"),
                Some(wt_a_path),
                "worktree",
                10,
                0,
                false,
                None,
            )
            .unwrap();
        assert!(
            leaked.hits.is_empty(),
            "worktree scope leaked foreign chunks_tri hits: {:?}",
            leaked.hits.iter().map(|h| &h.path).collect::<Vec<_>>()
        );

        // 3. LIKE wildcard & sibling-directory prefix escaping
        fs::create_dir_all(tmp.path().join("app_v1")).unwrap();
        fs::create_dir_all(tmp.path().join("appXv1")).unwrap();
        fs::create_dir_all(tmp.path().join("app_v1_extra")).unwrap();
        fs::write(
            tmp.path().join("app_v1").join("mod.rs"),
            "pub fn escapedDirNeedle() {}",
        )
        .unwrap();
        fs::write(
            tmp.path().join("appXv1").join("mod.rs"),
            "pub fn escapedDirNeedle() {}",
        )
        .unwrap();
        fs::write(
            tmp.path().join("app_v1_extra").join("mod.rs"),
            "pub fn escapedDirNeedle() {}",
        )
        .unwrap();

        for rel in ["app_v1/mod.rs", "appXv1/mod.rs", "app_v1_extra/mod.rs"] {
            let content = fs::read_to_string(tmp.path().join(rel)).unwrap();
            store
                .index_content(IndexContentParams {
                    path: Some(rel),
                    worktree: Some(&tmp.path().to_string_lossy()),
                    session_id: Some("s-dir"),
                    content: &content,
                    ..Default::default()
                })
                .unwrap();
        }
        let dir_hits = store
            .search(
                &["escapedDirNeedle".to_string()],
                Some("app_v1"),
                None,
                Some("s-dir"),
                Some(tmp.path()),
                "session",
                10,
                0,
                false,
                None,
            )
            .unwrap();
        assert_eq!(dir_hits.hits.len(), 1);
        assert_eq!(dir_hits.hits[0].path, "app_v1/mod.rs");

        // Flush WAL into main DB file so read-only file test can open cleanly without WAL creation
        let conn = store.connection().unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")
            .unwrap();
        store.close();
    }

    // 4. Read-only init_schema fast path: opening an already-initialized v4 DB on read-only file succeeds
    let orig_perms = fs::metadata(&db_path).unwrap().permissions();
    let mut ro_perms = orig_perms.clone();
    ro_perms.set_readonly(true);
    fs::set_permissions(&db_path, ro_perms).unwrap();

    let mut ro_store = ContextModeStore::new(Some(db_path.clone()));
    let open_res = ro_store.open();
    assert!(
        open_res.is_ok(),
        "read-only v4 open failed: {:?}",
        open_res.err()
    );
    let ro_hits = ro_store
        .search(
            &["WaveFifteenTailMarker".to_string()],
            Some("logs/big.log"),
            None,
            Some("s1"),
            None,
            "session",
            3,
            0,
            true,
            None,
        )
        .unwrap();
    assert!(!ro_hits.hits.is_empty());
    ro_store.close();

    fs::set_permissions(&db_path, orig_perms).unwrap();
}

#[test]
fn test_hook_run_telemetry_and_percentiles() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("hook_telemetry.db");
    let mut store = ContextModeStore::new(Some(db_path));

    store.record_hook_run("pre-tool-use", Some("read_file"), "allow", 1.25, true, None);
    store.record_hook_run(
        "pre-tool-use",
        Some("run_command"),
        "overwrite",
        2.50,
        true,
        None,
    );
    store.record_hook_run("session-start", None, "inject", 4.00, true, None);
    store.record_hook_run(
        "pre-tool-use",
        Some("bash"),
        "error",
        8.50,
        false,
        Some("simulated failure"),
    );

    let health = store.get_hook_health(100);
    assert_eq!(health.total_runs, 4);
    assert_eq!(health.error_count, 1);
    assert!(health.p50_ms >= 1.25 && health.p50_ms <= 4.00);
    assert!(health.p95_ms >= 4.00 && health.p95_ms <= 8.50);
    assert_eq!(health.max_ms, 8.50);
    assert_eq!(health.by_event.get("pre-tool-use").copied(), Some(3));
    assert_eq!(health.by_event.get("session-start").copied(), Some(1));
    assert_eq!(health.recent_errors.len(), 1);
    assert_eq!(
        health.recent_errors[0].error_msg.as_deref(),
        Some("simulated failure")
    );
}

#[test]
fn test_split_identifiers_and_levenshtein_fuzzy_fallback() {
    use ctxbuf::store::{IndexContentParams, levenshtein_bounded, split_code_identifiers};

    let split = split_code_identifiers("HTTPRequestParser parse_jwt_token my-kebab-var");
    assert!(split.contains("http"));
    assert!(split.contains("request"));
    assert!(split.contains("parser"));
    assert!(split.contains("jwt"));
    assert!(split.contains("kebab"));
    assert_eq!(levenshtein_bounded("kuberntes", "kubernetes", 2), Some(1));

    let dir = tempfile::tempdir().unwrap();
    let mut store = ContextModeStore::new(Some(dir.path().join("ctx.db")));
    store
        .index_content(IndexContentParams {
            session_id: Some("s1"),
            worktree: Some(&dir.path().to_string_lossy()),
            path: Some("src/net.rs"),
            content: "pub fn parseHttpRequest() {}\npub fn deploy_kubernetes_cluster() {}",
            ..Default::default()
        })
        .unwrap();

    // Split-identifier search: "http request" matches parseHttpRequest
    let r1 = store
        .search(
            &["http request".to_string()],
            None,
            None,
            Some("s1"),
            Some(dir.path()),
            "session",
            5,
            0,
            false,
            None,
        )
        .unwrap();
    assert!(
        !r1.hits.is_empty(),
        "expected split-identifier hit for 'http request'"
    );

    // Levenshtein fuzzy fallback: "kuberntes" matches "kubernetes"
    let r2 = store
        .search(
            &["kuberntes".to_string()],
            None,
            None,
            Some("s1"),
            Some(dir.path()),
            "session",
            5,
            0,
            false,
            None,
        )
        .unwrap();
    assert!(
        !r2.hits.is_empty(),
        "expected fuzzy fallback hit for 'kuberntes'"
    );
    assert!(!r2.fuzzy_corrections.is_empty());
}

#[test]
fn test_purge_cleans_chunks_ident() {
    use ctxbuf::store::IndexContentParams;
    let dir = tempfile::tempdir().unwrap();
    let mut store = ContextModeStore::new(Some(dir.path().join("ctx.db")));
    store
        .index_content(IndexContentParams {
            session_id: Some("s_purge"),
            worktree: Some(&dir.path().to_string_lossy()),
            path: Some("src/foo.rs"),
            content: "pub fn myUniqueCamelCaseFn() {}",
            ..Default::default()
        })
        .unwrap();
    store.purge("session", Some("s_purge"), None, None).unwrap();
    let count: i64 = store
        .connection()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM chunks_ident ci JOIN chunk_store c ON c.id = ci.rowid WHERE c.session_id = 's_purge'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}
