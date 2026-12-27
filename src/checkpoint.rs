use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeCheckpoint {
    pub session_id: String,
    pub worktree: String,
    pub updated_at: String,
    pub updated_ts: i64,
    pub status: String,
    pub goal: String,
    #[serde(default)]
    pub completed: Vec<String>,
    pub next_step: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl WorktreeCheckpoint {
    pub fn new(
        session_id: impl Into<String>,
        worktree: impl AsRef<Path>,
        goal: impl Into<String>,
        next_step: impl Into<String>,
    ) -> Self {
        let now = Utc::now();
        Self {
            session_id: session_id.into(),
            worktree: normalize_worktree_display(worktree.as_ref()),
            updated_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
            updated_ts: now.timestamp_millis(),
            status: "in_progress".to_string(),
            goal: goal.into(),
            completed: Vec::new(),
            next_step: next_step.into(),
            files: Vec::new(),
            notes: None,
        }
    }
}

fn normalize_lexical(p: &Path) -> PathBuf {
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

pub fn normalize_worktree_display(worktree: &Path) -> String {
    let abs = if worktree.is_absolute() {
        normalize_lexical(worktree)
    } else if let Ok(cwd) = std::env::current_dir() {
        normalize_lexical(&cwd.join(worktree))
    } else {
        normalize_lexical(worktree)
    };
    let s = abs.to_string_lossy().replace('\\', "/");
    if s.len() > 3 && s.ends_with('/') {
        s.trim_end_matches('/').to_string()
    } else {
        s
    }
}

pub fn checkpoint_meta_key(worktree: &str) -> String {
    let display = normalize_worktree_display(Path::new(worktree));
    let canonical = if cfg!(windows) {
        display.to_ascii_lowercase()
    } else {
        display
    };
    format!("checkpoint:worktree:{canonical}")
}

pub fn format_age_human(updated_ts: i64, now_ms: i64) -> String {
    let diff_secs = ((now_ms - updated_ts).max(0)) / 1000;
    if diff_secs < 60 {
        "just now".to_string()
    } else if diff_secs < 3600 {
        format!("{}m ago", diff_secs / 60)
    } else if diff_secs < 86_400 {
        format!("{}h ago", diff_secs / 3600)
    } else {
        format!("{}d ago", diff_secs / 86_400)
    }
}
