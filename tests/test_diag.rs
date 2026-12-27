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
