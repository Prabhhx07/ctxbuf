use crate::checkpoint::{WorktreeCheckpoint, normalize_worktree_display};
use crate::executor::{RunProcessOptions, run_process};
use crate::markdown::truncate_utf8_bytes;
use crate::redact::redact_secrets;
use crate::store::ContextModeStore;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_HANDOFF_BYTES: usize = 10_000;
const TRUNCATION_SUFFIX: &str = "\n\n... [truncated to fit 10KB handoff budget]";
const GIT_TIMEOUT_MS: u64 = 4_000;
const RESUME_MD_MAX_LINES: usize = 35;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HandoffPacket {
    pub worktree: String,
    pub output_path: String,
    pub generated_at: String,
    pub est_tokens: u64,
    pub branch: String,
    pub dirty_files: Vec<String>,
    pub recent_commits: Vec<String>,
    pub goal: String,
    pub next_step: String,
    pub resume_prompt: String,
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PinnedProject {
    pub path: String,
    pub label: String,
    pub pinned_at: String,
}

fn run_git_lines(worktree: &Path, args: &[&str]) -> Option<Vec<String>> {
    let res = run_process(RunProcessOptions {
        cmd: "git",
        args: args.iter().map(|s| (*s).to_string()).collect(),
        cwd: Some(worktree),
        timeout_ms: GIT_TIMEOUT_MS,
        ..Default::default()
    });
    if !res.ok {
        return None;
    }
    let lines = res
        .stdout
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .collect();
    Some(lines)
}

fn extract_status_path(status_line: &str) -> String {
    let trimmed = status_line.trim();
    let path_part = match trimmed.split_once(char::is_whitespace) {
        Some((_, rest)) => rest.trim(),
        None => trimmed,
    };
    let resolved = match path_part.rsplit_once(" -> ") {
        Some((_, dst)) => dst.trim(),
        None => path_part,
    };
    resolved.trim_matches('"').replace('\\', "/")
}

fn merge_files(existing: &[String], dirty_lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let mut push_unique = |raw: &str| {
        let cleaned = raw.trim().replace('\\', "/");
        if cleaned.is_empty() {
            return;
        }
        let key = if cfg!(windows) {
            cleaned.to_ascii_lowercase()
        } else {
            cleaned.clone()
        };
        if seen.insert(key) {
            out.push(cleaned);
        }
    };

    for f in existing {
        push_unique(f);
    }
    for line in dirty_lines {
        let path = extract_status_path(line);
        push_unique(&path);
    }
    out
}

fn read_resume_md_excerpt(worktree: &Path) -> Option<String> {
    let path = worktree.join("RESUME.md");
    let raw = fs::read_to_string(path).ok()?;
    let excerpt = raw
        .lines()
        .take(RESUME_MD_MAX_LINES)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    if excerpt.is_empty() {
        None
    } else {
        Some(excerpt)
    }
}

fn atomic_write_string(path: &Path, content: &str) -> Result<(), String> {
    crate::fs_util::write_file_atomic(path, content.as_bytes())
        .map_err(|e| format!("Failed to replace {} atomically: {e}", path.display()))
}

fn format_sources_section(resume_state: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let sources = resume_state
        .get("recentSources")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if sources.is_empty() {
        lines.push("_No indexed sources for this worktree._".to_string());
    } else {
        for item in sources.iter().take(8) {
            let label = item
                .get("label")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| item.get("path").and_then(|v| v.as_str()))
                .unwrap_or("unknown");
            let kind = item
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("content");
            let chunks = item
                .get("chunk_count")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            lines.push(format!("- `{label}` ({kind}, {chunks} chunks)"));
        }
    }

    let events = resume_state
        .get("recentEvents")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if !events.is_empty() {
        lines.push(String::new());
        lines.push("### Recent Events".to_string());
        for ev in events.iter().take(6) {
            let seq = ev.get("seq").and_then(|v| v.as_i64()).unwrap_or(0);
            let tool = ev
                .get("tool")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| ev.get("kind").and_then(|v| v.as_str()))
                .unwrap_or("event");
            let path = ev
                .get("path")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("—");
            lines.push(format!("- `#{seq}` `{tool}` ({path})"));
        }
    }

    lines
}

/// Build a secret-redacted, token-budgeted worktree handoff packet and optionally persist it.
pub fn build_handoff_packet(
    store: &mut ContextModeStore,
    worktree: &Path,
    goal_override: Option<&str>,
    next_override: Option<&str>,
    write_file: bool,
) -> Result<HandoffPacket, String> {
    let norm_worktree = normalize_worktree_display(worktree);
    let handoff_path = worktree.join(".ctxbuf-handoff.md");
    let output_path = normalize_worktree_display(&handoff_path);
    let generated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

    let branch = run_git_lines(worktree, &["rev-parse", "--abbrev-ref", "HEAD"])
        .and_then(|lines| lines.into_iter().next())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let dirty_files = run_git_lines(worktree, &["status", "--short"])
        .unwrap_or_default()
        .into_iter()
        .map(|l| redact_secrets(&l).text)
        .collect::<Vec<_>>();

    let recent_commits = run_git_lines(worktree, &["log", "-n", "5", "--oneline"])
        .unwrap_or_default()
        .into_iter()
        .map(|l| redact_secrets(&l).text)
        .collect::<Vec<_>>();

    let existing_cp = store.get_checkpoint(&norm_worktree);
    let resume_state = store
        .get_worktree_resume_state(&norm_worktree, 8)
        .unwrap_or_else(|_| Value::Null);
    let resume_excerpt = read_resume_md_excerpt(worktree);

    let raw_goal = goal_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            existing_cp
                .as_ref()
                .map(|c| c.goal.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "Continue active worktree task".to_string());

    let raw_next = next_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            existing_cp
                .as_ref()
                .map(|c| c.next_step.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "Inspect git status and resume implementation".to_string());

    let goal = redact_secrets(&raw_goal).text;
    let next_step = redact_secrets(&raw_next).text;

    let completed_items: Vec<String> = existing_cp
        .as_ref()
        .map(|c| {
            c.completed
                .iter()
                .map(|item| redact_secrets(item).text)
                .collect()
        })
        .unwrap_or_default();

    let existing_files = existing_cp
        .as_ref()
        .map(|c| c.files.as_slice())
        .unwrap_or(&[]);
    let merged_files = merge_files(existing_files, &dirty_files);

    let mut md_lines = vec![
        "# Context Mode Worktree Handoff".to_string(),
        String::new(),
        format!("- **Worktree:** `{norm_worktree}`"),
        format!("- **Generated:** `{generated_at}`"),
        format!("- **Branch:** `{branch}`"),
        String::new(),
        "## Goal & Next Step".to_string(),
        String::new(),
        format!("- **Goal:** {goal}"),
        format!("- **Next Step:** {next_step}"),
        String::new(),
        "## Git Status & Recent Commits".to_string(),
        String::new(),
        format!("### Dirty Files ({})", dirty_files.len()),
    ];

    if dirty_files.is_empty() {
        md_lines.push("_Clean working tree._".to_string());
    } else {
        for f in dirty_files.iter().take(25) {
            md_lines.push(format!("- `{f}`"));
        }
        if dirty_files.len() > 25 {
            md_lines.push(format!("- _... (+{} more)_", dirty_files.len() - 25));
        }
    }

    md_lines.push(String::new());
    md_lines.push("### Recent Commits".to_string());
    if recent_commits.is_empty() {
        md_lines.push("_No commits available._".to_string());
    } else {
        for c in &recent_commits {
            md_lines.push(format!("- `{c}`"));
        }
    }

    md_lines.push(String::new());
    md_lines.push("## Completed & Key Files".to_string());
    md_lines.push(String::new());
    md_lines.push("### Completed".to_string());
    if completed_items.is_empty() {
        md_lines.push("_None recorded._".to_string());
    } else {
        for item in completed_items.iter().take(15) {
            md_lines.push(format!("- {item}"));
        }
    }

    md_lines.push(String::new());
    md_lines.push("### Key Files".to_string());
    if merged_files.is_empty() {
        md_lines.push("_None recorded._".to_string());
    } else {
        for f in merged_files.iter().take(25) {
            md_lines.push(format!("- `{f}`"));
        }
        if merged_files.len() > 25 {
            md_lines.push(format!("- _... (+{} more)_", merged_files.len() - 25));
        }
    }

    md_lines.push(String::new());
    md_lines.push("## Recent Indexed Sources".to_string());
    md_lines.push(String::new());
    md_lines.extend(format_sources_section(&resume_state));

    if let Some(excerpt) = resume_excerpt {
        md_lines.push(String::new());
        md_lines.push("## RESUME.md Excerpt".to_string());
        md_lines.push(String::new());
        md_lines.push(excerpt);
    }

    let raw_md = md_lines.join("\n");
    let redacted_md = redact_secrets(&raw_md).text;
    let markdown = if redacted_md.len() <= MAX_HANDOFF_BYTES {
        redacted_md
    } else {
        let budget = MAX_HANDOFF_BYTES.saturating_sub(TRUNCATION_SUFFIX.len());
        let prefix = truncate_utf8_bytes(&redacted_md, budget).trim_end();
        format!("{prefix}{TRUNCATION_SUFFIX}")
    };

    let est_tokens = (markdown.len() as u64).div_ceil(4);
    let raw_prompt = format!(
        "Read .context-mode-handoff.md and run ctx_resume(scope: \"worktree\"), then continue directly from: {next_step}"
    );
    let resume_prompt = redact_secrets(&raw_prompt).text;

    if write_file {
        atomic_write_string(&handoff_path, &markdown)?;
        let now = Utc::now();
        let session_id = existing_cp
            .as_ref()
            .map(|c| c.session_id.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("CTXBUF_SESSION_ID")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "handoff".to_string());
        let notes = existing_cp.and_then(|c| c.notes);
        let cp = WorktreeCheckpoint {
            session_id,
            worktree: norm_worktree.clone(),
            updated_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
            updated_ts: now.timestamp_millis(),
            status: "in_progress".to_string(),
            goal: goal.clone(),
            completed: completed_items,
            next_step: next_step.clone(),
            files: merged_files,
            notes,
        };
        store.save_checkpoint(&cp)?;
    }

    Ok(HandoffPacket {
        worktree: norm_worktree,
        output_path,
        generated_at,
        est_tokens,
        branch,
        dirty_files,
        recent_commits,
        goal,
        next_step,
        resume_prompt,
        markdown,
    })
}

fn canonical_pin_key(raw_path: &str) -> String {
    let norm = normalize_worktree_display(Path::new(raw_path));
    if cfg!(windows) {
        norm.to_ascii_lowercase()
    } else {
        norm
    }
}

fn default_label_for_path(norm_path: &str) -> String {
    Path::new(norm_path)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(norm_path)
        .to_string()
}

fn save_pinned_projects(pins_path: &Path, pins: &[PinnedProject]) -> Result<(), String> {
    let serialized = serde_json::to_string_pretty(pins).map_err(|e| e.to_string())?;
    atomic_write_string(pins_path, &serialized)
}

/// Default location for `pins.json`, adjacent to the active context database.
pub fn default_pins_path() -> PathBuf {
    crate::fs_util::context_mode_data_dir().join("pins.json")
}

/// Load pinned projects from `pins.json`, returning an empty list if absent or unreadable.
pub fn load_pinned_projects(pins_path: &Path) -> Vec<PinnedProject> {
    let Ok(raw) = fs::read_to_string(pins_path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<PinnedProject>>(&raw).unwrap_or_default()
}

/// Add or update a pinned project (normalized and deduped) and persist atomically.
pub fn add_pinned_project(
    pins_path: &Path,
    path: &str,
    label: Option<&str>,
) -> Result<Vec<PinnedProject>, String> {
    let trimmed_path = path.trim();
    if trimmed_path.is_empty() {
        return Err("Project path cannot be empty".to_string());
    }

    let norm_path = normalize_worktree_display(Path::new(trimmed_path));
    let target_key = canonical_pin_key(&norm_path);
    let custom_label = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

    let existing = load_pinned_projects(pins_path);
    let mut pins = Vec::with_capacity(existing.len() + 1);
    let mut seen = HashSet::new();
    let mut updated = false;

    for mut pin in existing {
        let key = canonical_pin_key(&pin.path);
        if !seen.insert(key.clone()) {
            continue;
        }
        if key == target_key {
            pin.path = norm_path.clone();
            if let Some(ref lbl) = custom_label {
                pin.label = lbl.clone();
            } else if pin.label.trim().is_empty() {
                pin.label = default_label_for_path(&norm_path);
            }
            pin.pinned_at = now_iso.clone();
            updated = true;
        }
        pins.push(pin);
    }

    if !updated {
        pins.push(PinnedProject {
            label: custom_label.unwrap_or_else(|| default_label_for_path(&norm_path)),
            path: norm_path,
            pinned_at: now_iso,
        });
    }

    save_pinned_projects(pins_path, &pins)?;
    Ok(pins)
}

/// Remove a pinned project matching `path` and persist atomically.
pub fn remove_pinned_project(pins_path: &Path, path: &str) -> Result<Vec<PinnedProject>, String> {
    let trimmed = path.trim();
    let existing = load_pinned_projects(pins_path);
    if trimmed.is_empty() {
        return Ok(existing);
    }

    let target_key = canonical_pin_key(trimmed);
    let pins: Vec<PinnedProject> = existing
        .into_iter()
        .filter(|p| canonical_pin_key(&p.path) != target_key)
        .collect();

    if pins_path.exists() || !pins.is_empty() {
        save_pinned_projects(pins_path, &pins)?;
    }
    Ok(pins)
}
