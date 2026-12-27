use ctxbuf::store::ContextModeStore;
use ctxbuf::tools::call_tool;
use serde_json::json;
use std::fs;
use tempfile::TempDir;

#[test]
fn test_tools_execute_batch_search_jit_reverse_stats_doctor_resume() {
    let tmp = TempDir::new().unwrap();
    let cwd = tmp.path().to_path_buf();
    let mut store = ContextModeStore::new(Some(tmp.path().join("tools.db")));
    let sid = "tools-session";

    // 1. ctx_execute
    let exec_res = call_tool(
        &mut store,
        "ctx_execute",
        &json!({
            "language": "javascript",
            "code": "console.log('CTXBUF_SANDBOX_OUTPUT_123');",
            "intent": "Verify sandbox execution"
        }),
        &cwd,
        sid,
    )
    .unwrap();
    assert_eq!(exec_res["ok"], true);
    assert!(
        exec_res["output"]
            .as_str()
            .unwrap()
            .contains("CTXBUF_SANDBOX_OUTPUT_123")
    );
    assert!(exec_res["path"].as_str().is_some());

    // 2. ctx_batch
    let batch_res = call_tool(
        &mut store,
        "ctx_batch",
        &json!({
            "commands": ["Write-Output 'BATCH_FIRST_777'", "Write-Output 'BATCH_SECOND_888'"],
            "queries": ["BATCH_SECOND_888"]
        }),
        &cwd,
        sid,
    )
    .unwrap();
    assert_eq!(batch_res["commandsRun"], 2);
    assert!(
        batch_res["content"]
            .as_str()
            .unwrap()
            .contains("BATCH_SECOND_888")
    );

    // 3. ctx_search JIT auto-indexing
    let sample_file = tmp.path().join("physics.js");
    fs::write(
        &sample_file,
        "export function calculateOrbitalVelocity(mass, radius) { return 7800; }",
    )
    .unwrap();

    let search1 = call_tool(
        &mut store,
        "ctx_search",
        &json!({
            "queries": ["calculateOrbitalVelocity"],
            "path": "physics.js"
        }),
        &cwd,
        sid,
    )
    .unwrap();
    assert!(!search1["hits"].as_array().unwrap().is_empty());
    assert!(
        search1["hits"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("calculateOrbitalVelocity")
    );
    assert_eq!(search1["hits"][0]["path"], "physics.js");

    // 4. ctx_search JIT update when modified
    fs::write(
        &sample_file,
        "export function calculateEscapeVelocity(mass, radius) { return 11200; }",
    )
    .unwrap();
    let search2 = call_tool(
        &mut store,
        "ctx_search",
        &json!({
            "queries": ["calculateEscapeVelocity"],
            "path": "physics.js"
        }),
        &cwd,
        sid,
    )
    .unwrap();
    assert!(!search2["hits"].as_array().unwrap().is_empty());
    assert!(
        search2["hits"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("calculateEscapeVelocity")
    );

    // 5. ctx_search directory path
    let sub_dir = tmp.path().join("sub");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::write(sub_dir.join("module.js"), "const SUPER_TOKEN_X99 = 42;").unwrap();

    let dir_res = call_tool(
        &mut store,
        "ctx_search",
        &json!({
            "queries": ["SUPER_TOKEN_X99"],
            "path": "sub/"
        }),
        &cwd,
        sid,
    )
    .unwrap();
    assert!(!dir_res["hits"].as_array().unwrap().is_empty());
    assert!(
        dir_res["hits"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("SUPER_TOKEN_X99")
    );

    // 6. ctx_search with reverse: true for tail-first log searching
    let pad = "normal log info padding line\n".repeat(200);
    let log_content = format!(
        "[08:00:00] ERROR: Early morning worker hiccup\n{pad}\n[14:00:00] ERROR: Afternoon network timeout\n{pad}\n[19:00:00] ERROR: LATEST_FATAL_CRASH_PANIC at shutdown\n{pad}"
    );
    fs::write(tmp.path().join("Editor.log"), log_content).unwrap();

    let rev_res = call_tool(
        &mut store,
        "ctx_search",
        &json!({
            "queries": ["ERROR"],
            "path": "Editor.log",
            "reverse": true,
            "limit": 3
        }),
        &cwd,
        sid,
    )
    .unwrap();
    assert!(rev_res["hits"].as_array().unwrap().len() >= 2);
    assert_eq!(rev_res["reverse"], true);
    assert!(
        rev_res["hits"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("LATEST_FATAL_CRASH_PANIC")
    );

    // 7. ctx_stats
    let stats_res = call_tool(&mut store, "ctx_stats", &json!({}), &cwd, sid).unwrap();
    let report = stats_res["report"].as_str().unwrap();
    assert!(report.contains("context-mode stats"));
    assert!(report.contains("Active Read Cutoff:"));
    assert!(report.contains("Exempt Categories:"));
    assert!(stats_res["stats"]["calls"].as_u64().unwrap() >= 1);
    assert_eq!(stats_res["stats"]["activeCutoffBytes"], 8192);

    // 8. ctx_doctor
    let doc_res = call_tool(&mut store, "ctx_doctor", &json!({}), &cwd, sid).unwrap();
    assert_eq!(doc_res["doctor"]["status"], "HEALTHY");
    assert_eq!(doc_res["doctor"]["activeCutoffBytes"], 8192);
    assert!(doc_res["doctor"]["exemptExtensionsCount"].as_u64().unwrap() > 0);

    // 9. ctx_resume checkpoint & cross-session worktree recovery
    let saved = call_tool(
        &mut store,
        "ctx_resume",
        &json!({
            "checkpoint": {
                "goal": "Finish Wave 3",
                "next_step": "Run Wave 4 hooks",
                "completed": ["Wave 1", "Wave 2"],
                "files": ["src/tools.rs", "src/mcp.rs"]
            }
        }),
        &cwd,
        "old-quota-session",
    )
    .unwrap();
    assert_eq!(saved["checkpoint"]["goal"], "Finish Wave 3");

    let recovered = call_tool(
        &mut store,
        "ctx_resume",
        &json!({ "scope": "worktree" }),
        &cwd,
        "fresh-restarted-session",
    )
    .unwrap();
    assert_eq!(recovered["scope"], "worktree");
    assert_eq!(recovered["checkpoint"]["next_step"], "Run Wave 4 hooks");
    assert!(!recovered["recentSources"].as_array().unwrap().is_empty());
}

#[test]
fn test_wave8_ctx_execute_redaction_and_stderr_priority() {
    let tmp = TempDir::new().unwrap();
    let cwd = tmp.path().to_path_buf();
    let mut store = ContextModeStore::new(Some(tmp.path().join("tools_wave8.db")));
    let sid = "tools-wave8";

    // 1. Secret redaction in ctx_execute output
    let res_secret = call_tool(
        &mut store,
        "ctx_execute",
        &json!({
            "language": "python",
            "code": "print('KEY=sk-ant-api03-abcdefghijklmnop123456')",
            "intent": "Verify secret redaction"
        }),
        &cwd,
        sid,
    )
    .unwrap();
    let out_secret = res_secret["output"].as_str().unwrap();
    assert!(out_secret.contains("[REDACTED:ANTHROPIC_KEY]"));
    assert!(!out_secret.contains("sk-ant-api03-abcdefghijklmnop"));

    // 2. Failing command with noisy 30KB stdout + fatal stderr preserves stderr tail in preview
    let res_err = call_tool(
        &mut store,
        "ctx_execute",
        &json!({
            "language": "python",
            "code": "import sys\nfor i in range(600):\n    print('STDOUT_NOISE_PADDING_LINE_' + str(i) + ('x' * 40))\nsys.stderr.write('trace line\\nCRITICAL_STDERR_MARKER_777: compilation failed\\n')\nsys.exit(2)\n",
            "intent": "Verify stderr priority on truncation"
        }),
        &cwd,
        sid,
    )
    .unwrap();
    assert_eq!(res_err["ok"], false);
    assert_eq!(res_err["exitCode"], 2);
    let err_preview = res_err["output"].as_str().unwrap();
    assert!(err_preview.contains("CRITICAL_STDERR_MARKER_777"));
    assert!(err_preview.contains("stderr tail"));
}
