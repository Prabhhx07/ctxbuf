use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn command(cwd: &Path, state: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ctxbuf"));
    cmd.current_dir(cwd).env("CTXBUF_HOME", state);
    cmd
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap()
}

fn run_id(output: &Output) -> &str {
    stdout(output)
        .split_whitespace()
        .next()
        .unwrap()
        .strip_prefix("run=")
        .unwrap()
}

fn shell(cmd: &mut Command, ps: &str, sh: &str) {
    if cfg!(windows) {
        cmd.args([
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            ps,
        ]);
    } else {
        cmd.args(["sh", "-c", sh]);
    }
}

#[test]
fn captures_both_streams_and_reports_new_cleared_and_persistent_diagnostics() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("workspace");
    let nested = root.join("nested");
    let other = tmp.path().join("different-workspace");
    let state = tmp.path().join("state");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&other).unwrap();
    fs::create_dir(root.join(".git")).unwrap();

    let mut before = command(&nested, &state);
    before.args(["capture", "--"]);
    shell(
        &mut before,
        "[Console]::Out.WriteLine(('x' * 8190) + 'CROSS_BOUNDARY'); [Console]::Error.WriteLine('error: cleared'); [Console]::Out.WriteLine('error: persistent'); exit 7",
        "printf '%8190sCROSS_BOUNDARY\n' ''; printf 'error: cleared\n' >&2; printf 'error: persistent\n'; exit 7",
    );
    let before = before.output().unwrap();
    assert_eq!(before.status.code(), Some(7), "{}", stdout(&before));
    assert!(stdout(&before).contains("L2 (1×): error: cleared"));
    assert!(stdout(&before).contains("L3 (1×): error: persistent"));
    assert!(stdout(&before).len() < 4096);
    let path = stdout(&before)
        .lines()
        .find_map(|line| line.strip_prefix("Log: "))
        .unwrap();
    let raw = fs::read(path).unwrap();
    assert_eq!(&raw[8190..8204], b"CROSS_BOUNDARY");

    let mut after = command(&root, &state);
    after.args(["capture", "--"]);
    shell(
        &mut after,
        "[Console]::Out.WriteLine('error: persistent'); [Console]::Error.WriteLine('error: new'); exit 2",
        "printf 'error: persistent\n'; printf 'error: new\n' >&2; exit 2",
    );
    let after = after.output().unwrap();
    assert_eq!(after.status.code(), Some(2), "{}", stdout(&after));
    let diff = command(&root, &state)
        .args(["diff", run_id(&before), run_id(&after)])
        .output()
        .unwrap();
    assert!(diff.status.success(), "{}", stdout(&diff));
    assert!(stdout(&diff).contains("1 new, 1 cleared, 1 still present"));
    assert!(stdout(&diff).contains("+ L2: error: new"));
    assert!(stdout(&diff).contains("- L2: error: cleared"));
    assert!(stdout(&diff).contains("= L1 (1 → 1): error: persistent"));

    let search = command(&root, &state)
        .args(["search", "--run", run_id(&before), "CROSS_BOUNDARY"])
        .output()
        .unwrap();
    assert!(search.status.success(), "{}", stdout(&search));
    assert!(stdout(&search).contains("L1:"));
    assert!(stdout(&search).contains("CROSS_BOUNDARY"));
    assert!(stdout(&search).contains("long line; see raw log"));
    let log = command(&root, &state)
        .args(["log", run_id(&before), "2", "2"])
        .output()
        .unwrap();
    assert!(log.status.success(), "{}", stdout(&log));
    assert!(stdout(&log).contains("L2: error: cleared"));
    assert!(!stdout(&log).contains("persistent"));
    let recent = command(&root, &state).arg("recent").output().unwrap();
    assert_eq!(run_id(&recent), run_id(&after));
    let foreign = command(&other, &state)
        .args(["show", run_id(&before)])
        .output()
        .unwrap();
    assert!(!foreign.status.success());
    assert!(!stdout(&foreign).contains("error: cleared"));
}

#[test]
fn indexes_only_workspace_files_and_returns_ranked_line_references() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("workspace");
    let nested = root.join("nested");
    let state = tmp.path().join("state");
    fs::create_dir_all(&nested).unwrap();
    fs::write(root.join(".git"), "gitdir: metadata\n").unwrap();
    fs::write(
        nested.join("notes.md"),
        "# Findings\n\nA unique triceratops diverged at step four.\n",
    )
    .unwrap();
    let added = command(&nested, &state)
        .args(["index", "notes.md"])
        .output()
        .unwrap();
    assert!(added.status.success(), "{}", stdout(&added));
    let search = command(&root, &state)
        .args(["search", "triceratops"])
        .output()
        .unwrap();
    assert!(search.status.success(), "{}", stdout(&search));
    assert!(stdout(&search).contains("nested/notes.md:"));
    assert!(stdout(&search).contains("triceratops diverged"));
    fs::write(
        nested.join("notes.md"),
        "The tyrannosaur\narrived at step five.\n",
    )
    .unwrap();
    let replaced = command(&nested, &state)
        .args(["index", "notes.md"])
        .output()
        .unwrap();
    assert!(replaced.status.success(), "{}", stdout(&replaced));
    let stale = command(&root, &state)
        .args(["search", "triceratops"])
        .output()
        .unwrap();
    assert!(stdout(&stale).contains("0 indexed matches"));
    let updated = command(&root, &state)
        .args(["search", "tyrannosaur arrived"])
        .output()
        .unwrap();
    assert!(
        stdout(&updated).contains("nested/notes.md:1-2"),
        "{}",
        stdout(&updated)
    );
    fs::write(tmp.path().join("outside.txt"), "private stegosaurus").unwrap();
    let outside = command(&root, &state)
        .args(["index", "../outside.txt"])
        .output()
        .unwrap();
    assert!(!outside.status.success());
    assert!(stdout(&outside).contains("inside the current workspace"));
    let foreign = command(tmp.path(), &state)
        .args(["search", "tyrannosaur"])
        .output()
        .unwrap();
    assert!(foreign.status.success(), "{}", stdout(&foreign));
    assert!(stdout(&foreign).contains("0 indexed matches"));
}

#[test]
fn persists_timeout_separately_from_a_child_returning_124() {
    let tmp = TempDir::new().unwrap();
    let state = tmp.path().join("state");
    let mut timed_out = command(tmp.path(), &state);
    timed_out.args(["capture", "--timeout-ms", "100", "--"]);
    shell(&mut timed_out, "Start-Sleep -Seconds 3", "exec sleep 3");
    let timed_out = timed_out.output().unwrap();
    assert_eq!(timed_out.status.code(), Some(124));
    let show = command(tmp.path(), &state)
        .args(["show", run_id(&timed_out)])
        .output()
        .unwrap();
    assert!(stdout(&show).contains("exit=124 (timeout)"));

    let mut exits = command(tmp.path(), &state);
    exits.args(["capture", "--"]);
    shell(&mut exits, "exit 124", "exit 124");
    let exits = exits.output().unwrap();
    assert_eq!(exits.status.code(), Some(124));
    assert!(!stdout(&exits).contains("(timeout)"));
}

fn parse_json(output: &Output) -> serde_json::Value {
    assert!(output.status.success(), "{}", stdout(output));
    serde_json::from_str(stdout(output)).expect("stdout is valid JSON")
}

#[test]
fn json_flag_prints_parseable_json_for_recent_show_diff_and_search() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("workspace");
    let state = tmp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir(root.join(".git")).unwrap();

    // Empty state is still valid JSON, and human output is untouched.
    let empty = command(&root, &state)
        .args(["recent", "--json"])
        .output()
        .unwrap();
    assert_eq!(parse_json(&empty)["runs"].as_array().unwrap().len(), 0);
    let empty_human = command(&root, &state).arg("recent").output().unwrap();
    assert_eq!(
        stdout(&empty_human),
        "No completed runs in this workspace.\n"
    );

    let mut before = command(&root, &state);
    before.args(["capture", "--"]);
    shell(
        &mut before,
        "[Console]::Error.WriteLine('error: cleared'); [Console]::Out.WriteLine('error: persistent'); exit 7",
        "printf 'error: cleared\\n' >&2; printf 'error: persistent\\n'; exit 7",
    );
    let before = before.output().unwrap();
    assert_eq!(before.status.code(), Some(7), "{}", stdout(&before));

    let mut after = command(&root, &state);
    after.args(["capture", "--"]);
    shell(
        &mut after,
        "[Console]::Out.WriteLine('error: persistent'); [Console]::Error.WriteLine('error: new'); exit 2",
        "printf 'error: persistent\\n'; printf 'error: new\\n' >&2; exit 2",
    );
    let after = after.output().unwrap();
    assert_eq!(after.status.code(), Some(2), "{}", stdout(&after));
    let (before_id, after_id) = (run_id(&before), run_id(&after));

    fs::write(
        root.join("notes.md"),
        "# Findings\n\nA unique triceratops diverged at step four.\n",
    )
    .unwrap();
    let added = command(&root, &state)
        .args(["index", "notes.md"])
        .output()
        .unwrap();
    assert!(added.status.success(), "{}", stdout(&added));

    // recent --json: newest first, same fields as the human status line.
    let recent = command(&root, &state)
        .args(["recent", "--json"])
        .output()
        .unwrap();
    let recent = parse_json(&recent);
    let runs = recent["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0]["run"], after_id);
    assert_eq!(runs[0]["exit_code"], 2);
    assert_eq!(runs[1]["run"], before_id);
    assert_eq!(runs[1]["exit_code"], 7);
    assert_eq!(runs[1]["timed_out"], false);
    assert!(!runs[1]["program"].as_str().unwrap().is_empty());

    // show --json: run fields plus the recognized diagnostics.
    let show = command(&root, &state)
        .args(["show", before_id, "--json"])
        .output()
        .unwrap();
    let show = parse_json(&show);
    assert_eq!(show["run"], before_id);
    assert_eq!(show["exit_code"], 7);
    assert_eq!(show["diagnostic_count"], 2);
    let diagnostics = show["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics[0]["line"], 1);
    assert_eq!(diagnostics[0]["count"], 1);
    assert_eq!(diagnostics[0]["message"], "error: cleared");
    assert_eq!(diagnostics[1]["line"], 2);
    assert_eq!(diagnostics[1]["message"], "error: persistent");
    let log = show["log"].as_str().unwrap();
    assert!(log.ends_with("output.log"), "{log}");
    assert_eq!(
        show["bytes"].as_u64().unwrap(),
        fs::metadata(log).unwrap().len()
    );

    // diff --json: full counts plus bounded new/cleared/still-present rows.
    let diff = command(&root, &state)
        .args(["diff", before_id, after_id, "--json"])
        .output()
        .unwrap();
    let diff = parse_json(&diff);
    assert_eq!(diff["before"]["run"], before_id);
    assert_eq!(diff["after"]["run"], after_id);
    assert_eq!(diff["counts"]["new"], 1);
    assert_eq!(diff["counts"]["cleared"], 1);
    assert_eq!(diff["counts"]["still_present"], 1);
    assert_eq!(diff["new"][0]["message"], "error: new");
    assert_eq!(diff["cleared"][0]["message"], "error: cleared");
    assert_eq!(diff["still_present"][0]["message"], "error: persistent");
    assert_eq!(diff["still_present"][0]["before_count"], 1);
    assert_eq!(diff["still_present"][0]["after_count"], 1);

    // search --json (indexed files).
    let search = command(&root, &state)
        .args(["search", "triceratops", "--json"])
        .output()
        .unwrap();
    let search = parse_json(&search);
    assert_eq!(search["query"], "triceratops");
    assert_eq!(search["total"], 1);
    let hits = search["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["path"], "notes.md");
    assert!(
        hits[0]["snippet"]
            .as_str()
            .unwrap()
            .contains("triceratops diverged")
    );

    // search --run --json (literal text in a captured log).
    let run_search = command(&root, &state)
        .args(["search", "--run", before_id, "persistent", "--json"])
        .output()
        .unwrap();
    let run_search = parse_json(&run_search);
    assert_eq!(run_search["run"], before_id);
    assert_eq!(run_search["query"], "persistent");
    assert_eq!(run_search["more"], false);
    let matches = run_search["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["line"], 2);
    assert_eq!(matches[0]["text"], "error: persistent");
    assert_eq!(matches[0]["clipped"], false);

    // Without --json the human output is unchanged (and not JSON).
    let human_recent = command(&root, &state).arg("recent").output().unwrap();
    assert!(human_recent.status.success());
    assert_eq!(run_id(&human_recent), after_id);
    assert!(stdout(&human_recent).contains("exit=7"));
    assert!(serde_json::from_str::<serde_json::Value>(stdout(&human_recent)).is_err());
    let human_recent_again = command(&root, &state).arg("recent").output().unwrap();
    assert_eq!(human_recent.stdout, human_recent_again.stdout);

    let human_show = command(&root, &state)
        .args(["show", before_id])
        .output()
        .unwrap();
    assert!(stdout(&human_show).contains("2 distinct recognized diagnostics"));
    assert!(stdout(&human_show).contains("L1 (1×): error: cleared"));

    let human_diff = command(&root, &state)
        .args(["diff", before_id, after_id])
        .output()
        .unwrap();
    assert!(stdout(&human_diff).contains("1 new, 1 cleared, 1 still present"));

    let human_search = command(&root, &state)
        .args(["search", "triceratops"])
        .output()
        .unwrap();
    assert!(stdout(&human_search).contains("1 indexed matches; showing 1"));
    assert!(stdout(&human_search).contains("notes.md:"));

    // A stray argument after --json is still invalid.
    let invalid = command(&root, &state)
        .args(["recent", "--json", "extra"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
}

#[test]
fn home_flag_and_ctxbuf_home_override_state_dir_for_all_commands() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("workspace");
    let fake_home = tmp.path().join("fake-home");
    let env_state = tmp.path().join("env-state");
    let flag_state = tmp.path().join("flag-state");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&fake_home).unwrap();

    // Default: ~/.ctxbuf under HOME (USERPROFILE on Windows), no env.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ctxbuf"));
    cmd.current_dir(&root)
        .env_remove("CTXBUF_HOME")
        .env("HOME", &fake_home)
        .env("USERPROFILE", &fake_home)
        .args(["checkpoint", "show"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(fake_home.join(".ctxbuf").join("store.db").is_file());

    // CTXBUF_HOME: checkpoint (cli.rs) now honors it, not just diag.
    let out = command(&root, &env_state)
        .args(["checkpoint", "show"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(env_state.join("store.db").is_file());

    // --home beats CTXBUF_HOME for diag commands: capture lands in the
    // flag directory even though the env points elsewhere.
    let mut capture = command(&root, &env_state);
    capture.args(["--home", flag_state.to_str().unwrap(), "capture", "--"]);
    shell(
        &mut capture,
        "[Console]::Out.WriteLine('error: flagged')",
        "printf 'error: flagged\\n'",
    );
    let capture = capture.output().unwrap();
    assert!(capture.status.success(), "{}", stdout(&capture));
    let id = run_id(&capture).to_string();

    let recent_flag = command(&root, &env_state)
        .args(["--home", flag_state.to_str().unwrap(), "recent"])
        .output()
        .unwrap();
    assert!(
        stdout(&recent_flag).contains(&id),
        "{}",
        stdout(&recent_flag)
    );
    // The env directory never saw that run.
    let recent_env = command(&root, &env_state).arg("recent").output().unwrap();
    assert!(
        stdout(&recent_env).contains("No completed runs"),
        "{}",
        stdout(&recent_env)
    );

    // --home also beats CTXBUF_HOME for checkpoint's store.
    let flag_store = tmp.path().join("flag-store");
    let out = command(&root, &env_state)
        .args(["--home", flag_store.to_str().unwrap(), "checkpoint", "show"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(flag_store.join("store.db").is_file());

    // Relative or empty overrides fail cleanly, whichever source set them.
    for (args, env) in [
        (vec!["--home", "relative", "recent"], None),
        (vec!["--home=", "recent"], None),
        (vec!["--home"], None),
        (vec!["recent"], Some("relative")),
        (vec!["checkpoint", "show"], Some("")),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ctxbuf"));
        cmd.current_dir(&root).args(&args);
        match env {
            Some(value) => {
                cmd.env("CTXBUF_HOME", value);
            }
            None => {
                cmd.env_remove("CTXBUF_HOME");
            }
        }
        let out = cmd.output().unwrap();
        assert!(!out.status.success(), "{args:?} unexpectedly succeeded");
        let combined = format!("{}{}", stdout(&out), String::from_utf8_lossy(&out.stderr));
        assert!(
            combined.contains("--home") || combined.contains("CTXBUF_HOME"),
            "{args:?}: {combined}"
        );
    }
}
