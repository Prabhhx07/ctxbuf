use crate::store::{get_default_db_path, get_home_dir};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns the default `~/.context-mode` directory (or parent of `CONTEXT_MODE_DB_PATH`).
pub fn context_mode_data_dir() -> PathBuf {
    let home = get_home_dir().unwrap_or_else(|| PathBuf::from("."));
    get_default_db_path()
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".context-mode"))
}

/// Writes `bytes` to `path` via a unique sibling temp file and atomic rename (with Windows
/// overwrite fallback).
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("context-mode");
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    if let Err(err) = fs::write(&tmp_path, bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if fs::rename(&tmp_path, path).is_err() {
        let _ = fs::remove_file(path);
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    Ok(())
}

/// Atomically writes `bytes` only when existing on-disk bytes differ. Returns `Ok(true)` if
/// written, `Ok(false)` if unchanged.
pub fn write_file_atomic_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(false);
    }
    write_file_atomic(path, bytes)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_write_file_atomic_if_changed_skips_identical_and_updates_delta() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("nested").join("state.json");

        assert!(write_file_atomic_if_changed(&target, br#"{"v":1}"#).unwrap());
        assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"v":1}"#);

        let mtime_before = fs::metadata(&target).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(25));
        assert!(!write_file_atomic_if_changed(&target, br#"{"v":1}"#).unwrap());
        let mtime_after = fs::metadata(&target).unwrap().modified().unwrap();
        assert_eq!(mtime_before, mtime_after);

        assert!(write_file_atomic_if_changed(&target, br#"{"v":2}"#).unwrap());
        assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"v":2}"#);
    }
}
