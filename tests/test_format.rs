use ctxbuf::format::{KNOWN_TOOLS, format_tool_result_markdown};
use ctxbuf::markdown::{
    escape_md_cell, fenced_block, format_bytes, format_bytes_compact, format_bytes_value,
    infer_fence_lang, inline_code, make_fence,
};
use serde_json::{Value, json};

#[test]
fn test_markdown_helpers_bytes_lang_escape() {
    assert_eq!(format_bytes_value(Some(&json!(-1))), "0 B");
    assert_eq!(format_bytes_value(Some(&Value::Null)), "0 B");
    assert_eq!(format_bytes_value(None), "0 B");
    assert_eq!(format_bytes_value(Some(&json!("512"))), "0 B");
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(1023), "1023 B");
    assert_eq!(format_bytes(1024), "1.0 KB");
    assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
    assert_eq!(format_bytes_compact(4096), "4 KB");
    assert_eq!(format_bytes_compact(8192), "8 KB");
    assert_eq!(format_bytes_compact(1536), "1.5 KB");

    assert_eq!(infer_fence_lang("src/app.ts"), "typescript");
    assert_eq!(infer_fence_lang("SCRIPT.PY"), "python");
    assert_eq!(infer_fence_lang("no_extension"), "text");
    assert_eq!(infer_fence_lang(""), "text");

    assert_eq!(escape_md_cell(None), "—");
    assert_eq!(escape_md_cell(Some(&Value::Null)), "—");
    assert_eq!(escape_md_cell(Some(&json!(""))), "—");
    assert_eq!(escape_md_cell(Some(&json!(0))), "0");
    assert_eq!(
        escape_md_cell(Some(&json!("col1|col2\r\nrow2\rrow3\nrow4"))),
        "col1\\|col2 row2 row3 row4"
    );
}

#[test]
fn test_markdown_helpers_fences_and_crlf() {
    assert_eq!(make_fence("plain text"), "```");
    assert_eq!(make_fence("has ``` triple"), "````");
    assert_eq!(make_fence("has ```` quad and ``` triple"), "`````");
    assert_eq!(make_fence(""), "```");

    assert_eq!(
        fenced_block("line1\rline2\r\nline3\n", "javascript"),
        "```javascript\nline1\nline2\nline3\n```"
    );
    assert_eq!(
        fenced_block("before\n```\ncode\n````\nafter", "markdown"),
        "`````markdown\nbefore\n```\ncode\n````\nafter\n`````"
    );
    assert_eq!(
        fenced_block("```js\nconst x = 1;\n```", ""),
        "````\n```js\nconst x = 1;\n```\n````"
    );
}

#[test]
fn test_markdown_helpers_inline_code() {
    assert_eq!(inline_code("plain"), "`plain`");
    assert_eq!(inline_code("a`b"), "``a`b``");
    assert_eq!(inline_code("`leading"), "`` `leading ``");
    assert_eq!(inline_code("trailing`"), "`` trailing` ``");
    assert_eq!(inline_code("`both`"), "`` `both` ``");
    assert_eq!(inline_code(" foo "), "`  foo  `");
    assert_eq!(inline_code("   "), "`   `");
    assert_eq!(inline_code(""), "``");
    assert_eq!(
        inline_code("one\r\ntwo\rthree\nfour"),
        "`one two three four`"
    );
}

#[test]
fn test_format_execute_and_batch_truncation() {
    let exec_notice = "... [10.0 KB truncated to protect context window; full output indexed into run.log. Use ctx_search(queries: [\"err\"], path: \"run.log\") to query it]";
    let exec_md = format_tool_result_markdown(
        "ctx_execute",
        &json!({
            "ok": true,
            "exitCode": 0,
            "language": "javascript",
            "elapsedMs": 42,
            "intent": "Check logs",
            "path": "run.log",
            "rawBytes": 12288,
            "returnedBytes": 2048,
            "output": format!("first line\r\nsecond line\r\n\r\n{exec_notice}")
        }),
    )
    .unwrap();

    assert_eq!(
        exec_md,
        [
            "## ctx_execute",
            "",
            "- **Status:** OK (exit 0)",
            "- **Language:** javascript",
            "- **Elapsed:** 42 ms",
            "- **Intent:** Check logs",
            "- **Indexed Path:** `run.log`",
            "- **Payload:** 12.0 KB raw -> 2.0 KB returned",
            "",
            "### Output",
            "",
            "```text\nfirst line\nsecond line\n```",
            "",
            &format!("> **Note:** {exec_notice}"),
        ]
        .join("\n")
    );

    let normal_brackets_md = format_tool_result_markdown(
        "ctx_execute",
        &json!({
            "ok": false,
            "exitCode": null,
            "language": "",
            "elapsedMs": 7,
            "intent": null,
            "path": null,
            "rawBytes": 30,
            "returnedBytes": 30,
            "output": "header line\n\n... [normal trailing bracket text]"
        }),
    )
    .unwrap();
    assert!(normal_brackets_md.contains("- **Status:** FAILED (exit n/a)"));
    assert!(normal_brackets_md.contains("- **Language:** unknown"));
    assert!(normal_brackets_md.contains("- **Indexed Path:** _none_"));
    assert!(!normal_brackets_md.contains("> **Note:**"));
    assert!(
        normal_brackets_md
            .contains("```text\nheader line\n\n... [normal trailing bracket text]\n```")
    );

    let notice_only_md = format_tool_result_markdown(
        "ctx_execute",
        &json!({
            "ok": true,
            "exitCode": 0,
            "language": "shell",
            "elapsedMs": 1,
            "path": "only.log",
            "rawBytes": 5000,
            "returnedBytes": 0,
            "output": exec_notice
        }),
    )
    .unwrap();
    assert!(!notice_only_md.contains("```"));
    assert!(notice_only_md.contains(&format!("> **Note:** {exec_notice}")));

    let batch_notice = "... [truncated. Use ctx_search(queries: [...], path: \"batch.log\") to search full batch output]";
    let batch_md = format_tool_result_markdown(
        "ctx_batch",
        &json!({
            "commandsRun": 2,
            "path": "batch.log",
            "rawBytes": 8192,
            "returnedBytes": 512,
            "content": format!("cmd output\n\n{batch_notice}")
        }),
    )
    .unwrap();
    assert!(batch_md.starts_with("## ctx_batch\n\n- **Commands Run:** 2"));
    assert!(batch_md.contains("```text\ncmd output\n```"));
    assert!(batch_md.contains(&format!("> **Note:** {batch_notice}")));

    let empty_batch_md = format_tool_result_markdown("ctx_batch", &json!({})).unwrap();
    assert!(empty_batch_md.contains("- **Commands Run:** 0"));
    assert!(empty_batch_md.contains("- **Indexed Path:** _none_"));
    assert!(empty_batch_md.ends_with("_No output._"));
}

#[test]
fn test_format_search_zero_and_hits() {
    let zero_md = format_tool_result_markdown(
        "ctx_search",
        &json!({
            "queries": ["missing"],
            "path": null,
            "reverse": false,
            "totalMatches": 0,
            "returned": 0,
            "offset": 0,
            "hits": []
        }),
    )
    .unwrap();
    assert_eq!(
        zero_md,
        [
            "## ctx_search",
            "",
            "- **Queries:** `missing`",
            "- **Scope / Path:** session",
            "- **Order:** relevance (`reverse: false`)",
            "- **Matches:** 0 of 0 (offset 0)",
            "",
            "_No matching results found._"
        ]
        .join("\n")
    );

    let hits_md = format_tool_result_markdown(
        "ctx_search",
        &json!({
            "queries": ["alpha", "beta`tick"],
            "path": "src/",
            "reverse": true,
            "totalMatches": 4,
            "returned": 2,
            "offset": 2,
            "hits": [
                {
                    "path": "src/worker.py",
                    "startLine": 10,
                    "endLine": 15,
                    "ord": 3,
                    "context": "run_task()",
                    "rrfScore": 0.0325,
                    "matches": 2,
                    "snippet": "def run_task():\n    return ```raw```"
                },
                {
                    "path": "notes.unknown",
                    "startLine": 1,
                    "endLine": 1,
                    "ord": 0,
                    "title": "Fallback Title",
                    "rrfScore": 0.015,
                    "matches": 1,
                    "snippet": ""
                }
            ]
        }),
    )
    .unwrap();

    assert!(hits_md.contains("- **Queries:** `alpha`, ``beta`tick``"));
    assert!(hits_md.contains("- **Scope / Path:** `src/`"));
    assert!(hits_md.contains("- **Order:** reverse (tail-first) (`reverse: true`)"));
    assert!(hits_md.contains("- **Matches:** 2 of 4 (offset 2)"));
    assert!(hits_md.contains("### 1. `src/worker.py` (lines 10-15, ord 3)"));
    assert!(
        hits_md.contains("- **Context:** `run_task()` | **RRF Score:** 0.0325 | **Matches:** 2")
    );
    assert!(hits_md.contains("````python\ndef run_task():\n    return ```raw```\n````"));
    assert!(hits_md.contains("### 2. `notes.unknown` (lines 1-1, ord 0)"));
    assert!(
        hits_md.contains("- **Context:** `Fallback Title` | **RRF Score:** 0.015 | **Matches:** 1")
    );
    assert!(hits_md.ends_with("_Empty snippet._"));
}

#[test]
fn test_format_resume_stats_doctor_purge_and_fallbacks() {
    let ev_sandbox_max = format_tool_result_markdown(
        "ctx_resume",
        &json!({
            "event": {
                "seq": 7,
                "tool": "ctx_execute",
                "kind": "execution",
                "key": "javascript",
                "path": "out.log",
                "agent": "agent",
                "ok": 1,
                "exit_code": 0,
                "sandbox_bytes": 4096,
                "bytes": 1024,
                "returned_bytes": 512,
                "created_at": "2026-11-26T00:00:00Z",
                "body": "event body"
            }
        }),
    )
    .unwrap();
    assert!(ev_sandbox_max.contains("### Event #7"));
    assert!(ev_sandbox_max.contains("- **Status:** OK (exit 0)"));
    assert!(ev_sandbox_max.contains("- **Bytes:** 4.0 KB raw -> 512 B returned"));
    assert!(ev_sandbox_max.contains("### Body\n\n```text\nevent body\n```"));

    let summary_md = format_tool_result_markdown(
        "ctx_resume",
        &json!({
            "sessionId": "sess-1",
            "stats": {
                "calls": 3,
                "savedBytes": "5.0 KB",
                "savingsPercent": "80%",
                "tokensSaved": 1280
            },
            "recentSources": [
                {
                    "path": "dir|name\nfile.log",
                    "kind": "file",
                    "bytes_total": 2048,
                    "chunk_count": 4,
                    "created_at": "2026-11-26"
                }
            ],
            "recentEvents": [
                {
                    "seq": 1,
                    "tool": "ctx_search",
                    "kind": "search",
                    "path": "a|b",
                    "ok": 1,
                    "sandbox_bytes": 500,
                    "bytes": 3072,
                    "returned_bytes": 512,
                    "agent": "agent"
                }
            ]
        }),
    )
    .unwrap();
    assert!(summary_md.contains("- **Session:** `sess-1`"));
    assert!(summary_md.contains("- **Stats:** 3 calls | 5.0 KB saved (80%) | ~1280 tokens saved"));
    assert!(summary_md.contains("| dir\\|name file.log | file | 2.0 KB | 4 | 2026-11-26 |"));
    assert!(
        summary_md.contains("| 1 | ctx_search | search | a\\|b | OK | 3.0 KB -> 512 B | agent |")
    );

    let stats_md = format_tool_result_markdown(
        "ctx_stats",
        &json!({
            "stats": {
                "calls": 5,
                "totalRawBytes": 10240,
                "totalReturnedBytes": 2048,
                "tokensKeptOut": 2048,
                "keptOutBytes": 8192,
                "savingsPercent": 80,
                "activeCutoffFormatted": "8.0 KB (8,192 bytes)",
                "maxAutoIndexFormatted": "2.00 MB (2,097,152 bytes)",
                "exemptCategories": ["images", "archives"],
                "exemptExtensions": [".png", ".pdf", ".zip"],
                "customExemptExtensions": [".bak"]
            },
            "report": "summary report line"
        }),
    )
    .unwrap();
    assert!(stats_md.starts_with("## ctx_stats\n\n- **Total Operations:** 5"));
    assert!(stats_md.contains("- **Exempt Categories:** images, archives"));
    assert!(stats_md.contains("- **Exempt Extensions:** 3 extensions"));
    assert!(stats_md.contains("- **Custom Exemptions:** .bak"));
    assert!(stats_md.contains("### Report\n\n```text\nsummary report line\n```"));

    let doctor_md = format_tool_result_markdown(
        "ctx_doctor",
        &json!({
            "doctor": {
                "status": "HEALTHY",
                "allOk": true,
                "dbPath": "/tmp/test.db",
                "dbSizeBytes": 4096,
                "schemaVersion": 4,
                "totalChunksIndexed": 12,
                "sqliteVersion": "3.46.0",
                "activeCutoffBytes": 8192,
                "exemptCategories": ["images"],
                "exemptExtensionsCount": 25
            },
            "runtimes": { "rust": "2.0.1", "node": "v22.0.0", "platform": "windows", "arch": "x86_64" }
        }),
    )
    .unwrap();
    assert!(doctor_md.contains("- **Status:** HEALTHY (allOk: true)"));
    assert!(doctor_md.contains("- **Database Path:** `/tmp/test.db`"));
    assert!(doctor_md.contains("- **Database Size:** 4.0 KB (4096 bytes)"));
    assert!(doctor_md.contains("- **Node:** v22.0.0"));

    let purge_md = format_tool_result_markdown(
        "ctx_purge",
        &json!({
            "ok": true,
            "purged": "session",
            "sessionId": "s-1",
            "worktree": "/repo",
            "count": 4
        }),
    )
    .unwrap();
    assert_eq!(
        purge_md,
        [
            "## ctx_purge",
            "",
            "- **OK:** true",
            "- **Scope:** session",
            "- **Session:** `s-1`",
            "- **Worktree:** `/repo`",
            "- **Purged Count:** 4"
        ]
        .join("\n")
    );

    assert_eq!(
        format_tool_result_markdown("custom_tool", &json!("already markdown")).unwrap(),
        "already markdown"
    );
    assert_eq!(
        format_tool_result_markdown("custom_tool", &Value::Null).unwrap(),
        "## custom_tool\n\n_No result returned._"
    );
    assert_eq!(
        format_tool_result_markdown("", &Value::Null).unwrap(),
        "## Result\n\n_No result returned._"
    );
    assert_eq!(
        format_tool_result_markdown("custom_tool", &json!(123)).unwrap(),
        "## custom_tool\n\n123"
    );
    assert_eq!(
        format_tool_result_markdown("custom_tool", &json!(false)).unwrap(),
        "## custom_tool\n\nfalse"
    );

    for tool_name in KNOWN_TOOLS {
        for invalid in [
            Value::Null,
            json!(42),
            json!("str"),
            json!(true),
            json!([1, 2]),
        ] {
            let err = format_tool_result_markdown(tool_name, &invalid).unwrap_err();
            assert!(err.contains(&format!(
                "Tool \"{tool_name}\" expected a plain object result"
            )));
        }
        let ok_md = format_tool_result_markdown(tool_name, &json!({})).unwrap();
        assert!(ok_md.starts_with(&format!("## {tool_name}")));
    }
}
