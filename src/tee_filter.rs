use crate::executor::{RunProcessOptions, run_process};
use crate::store::{ContextModeStore, IndexContentParams};
use chrono::Utc;
use std::path::Path;

pub const TEE_PASS_THROUGH_BYTES: usize = 4096;

pub fn detect_profile(cmd: &[String]) -> &'static str {
    let joined = cmd.join(" ").to_ascii_lowercase();
    if joined.contains("cargo") {
        "cargo"
    } else if joined.contains("pytest") || joined.contains("py.test") {
        "pytest"
    } else if joined.contains("tsc") || joined.contains("eslint") {
        "tsc"
    } else if joined.contains("git diff") {
        "git-diff"
    } else {
        "auto"
    }
}

pub fn mask_command_output(profile: &str, raw: &str, indexed_path: &str) -> String {
    if raw.len() <= TEE_PASS_THROUGH_BYTES {
        return raw.to_string();
    }

    let prof = if profile == "auto" {
        if raw.contains("Compiling ") || raw.contains("test result:") {
            "cargo"
        } else if raw.contains("FAILURES") || raw.contains("short test summary info") {
            "pytest"
        } else if raw.contains("diff --git ") {
            "git-diff"
        } else {
            "auto"
        }
    } else {
        profile
    };

    let mut kept: Vec<&str> = Vec::new();
    let mut skipped_ok = 0usize;
    let mut skipped_compile = 0usize;

    for line in raw.lines() {
        let t = line.trim();
        match prof {
            "cargo" => {
                if t.starts_with("Compiling ")
                    || t.starts_with("Downloading ")
                    || t.starts_with("Downloaded ")
                    || t.starts_with("Fresh ")
                {
                    skipped_compile += 1;
                    continue;
                }
                if t.starts_with("test ") && t.ends_with("... ok") {
                    skipped_ok += 1;
                    continue;
                }
                if t.contains("error")
                    || t.contains("FAILED")
                    || t.contains("panicked")
                    || t.starts_with("warning:")
                    || t.starts_with("test result:")
                    || t.starts_with("---- ")
                    || t.starts_with("note:")
                    || t.starts_with("--> ")
                    || t.starts_with("assertion")
                {
                    kept.push(line);
                }
            }
            "pytest" => {
                if t.starts_with("FAILED")
                    || t.starts_with("ERROR")
                    || t.starts_with("E   ")
                    || t.contains("FAILURES")
                    || t.contains("short test summary")
                    || t.contains("passed")
                    || t.contains("failed")
                {
                    kept.push(line);
                } else {
                    skipped_ok += 1;
                }
            }
            "git-diff" => {
                if t.starts_with("diff --git ")
                    || t.starts_with("+++ ")
                    || t.starts_with("--- ")
                    || t.starts_with("@@ ")
                {
                    kept.push(line);
                } else {
                    skipped_ok += 1;
                }
            }
            _ => {
                if t.contains("error")
                    || t.contains("Error")
                    || t.contains("ERROR")
                    || t.contains("FAIL")
                    || t.contains("warning")
                    || t.contains("WARN")
                {
                    kept.push(line);
                } else {
                    skipped_ok += 1;
                }
            }
        }
    }

    let mut out = String::new();
    if skipped_compile > 0 {
        out.push_str(&format!(
            "[tee-filter: collapsed {skipped_compile} compile/download lines]\n"
        ));
    }
    if skipped_ok > 0 {
        out.push_str(&format!(
            "[tee-filter: collapsed {skipped_ok} passing/noise lines]\n"
        ));
    }
    for l in kept.into_iter().take(120) {
        out.push_str(l);
        out.push('\n');
    }

    let raw_len = raw.len().max(1);
    let out_len = out.len();
    let pct = ((raw_len.saturating_sub(out_len)) * 100) / raw_len;
    out.push_str(&format!(
        "[context-mode tee-filter: raw {raw_len} B -> {out_len} B (-{pct}%); full output indexed at \"{indexed_path}\". Query with ctx_search.]\n"
    ));
    out
}

pub fn run_tee_filter(
    profile: &str,
    cmd: &[String],
    cwd: &Path,
    store: &mut ContextModeStore,
) -> i32 {
    if cmd.is_empty() {
        eprintln!("tee-filter requires a command after --");
        return 1;
    }
    let resolved_profile = if profile == "auto" {
        detect_profile(cmd)
    } else {
        profile
    };
    let res = run_process(RunProcessOptions {
        cmd: &cmd[0],
        args: cmd[1..].to_vec(),
        cwd: Some(cwd),
        ..Default::default()
    });

    let mut combined = res.stdout.clone();
    if !res.stderr.is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&res.stderr);
    }
    let redacted = crate::redact::redact_secrets(&combined).text;
    let path_key = format!("tee_filter_{}.log", Utc::now().timestamp_millis());
    let _ = store.index_content(IndexContentParams {
        worktree: Some(&cwd.to_string_lossy()),
        agent: Some("agent"),
        kind: Some("tee_filter"),
        label: Some(&cmd.join(" ")),
        path: Some(&path_key),
        content: &redacted,
        ..Default::default()
    });

    let masked = mask_command_output(resolved_profile, &redacted, &path_key);
    print!("{masked}");
    res.exit_code
}
