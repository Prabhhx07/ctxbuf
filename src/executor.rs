use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub const OUTPUT_CAP: usize = 16384;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_MAX_CAPTURE_BYTES: usize = 10 * 1024 * 1024;
pub const DEFAULT_MAX_JOB_MEMORY_BYTES: usize = 1024 * 1024 * 1024;
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const PRELOAD_ENV_VARS: &[&str] = &[
    "NODE_OPTIONS",
    "NODE_EXTRA_CA_CERTS",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "PYTHONINSPECT",
    "PERL5OPT",
    "RUBYOPT",
    "BASH_ENV",
    "ENV",
    "LD_PRELOAD",
    "DYLD_INSERT_LIBRARIES",
];

fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_API_KEY")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_SECRET_KEY")
        || upper.ends_with("_TOKEN")
        || upper.ends_with("_PASSWORD")
        || upper.starts_with("OPENAI_")
        || upper.starts_with("ANTHROPIC_")
        || upper.starts_with("GEMINI_")
        || upper.starts_with("AWS_SECRET")
        || upper == "GH_TOKEN"
        || upper == "GITHUB_TOKEN"
}

#[cfg(windows)]
struct JobGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for JobGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn assign_to_job_object(child: &Child, max_mem_bytes: usize) -> Option<JobGuard> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY;
        info.JobMemoryLimit = max_mem_bytes;
        let ok_set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok_set == 0 {
            CloseHandle(job);
            return None;
        }
        let proc_handle = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        if AssignProcessToJobObject(job, proc_handle) == 0 {
            CloseHandle(job);
            return None;
        }
        Some(JobGuard(job))
    }
}

#[derive(Debug, Clone)]
pub struct ProcessResult {
    pub ok: bool,
    pub exit_code: i32,
    pub signal: Option<String>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub raw_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct RunProcessOptions<'a> {
    pub cmd: &'a str,
    pub args: Vec<String>,
    pub cwd: Option<&'a Path>,
    pub timeout_ms: u64,
    pub max_bytes: usize,
    pub env: HashMap<String, String>,
    pub stdin_data: Option<&'a [u8]>,
    pub scrub_secrets: bool,
}

impl<'a> Default for RunProcessOptions<'a> {
    fn default() -> Self {
        Self {
            cmd: "",
            args: Vec::new(),
            cwd: None,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_bytes: DEFAULT_MAX_CAPTURE_BYTES,
            env: HashMap::new(),
            stdin_data: None,
            scrub_secrets: false,
        }
    }
}

fn spawn_capped_reader<R: Read + Send + 'static>(
    mut reader: R,
    max_bytes: usize,
) -> thread::JoinHandle<(Vec<u8>, usize)> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut total_bytes = 0usize;
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    total_bytes += n;
                    if buf.len() < max_bytes {
                        let remain = max_bytes - buf.len();
                        let take = n.min(remain);
                        buf.extend_from_slice(&chunk[..take]);
                    }
                }
                Err(_) => break,
            }
        }
        (buf, total_bytes)
    })
}

fn kill_process_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Run a subprocess and capture stdout / stderr with timeout and memory byte capping.
pub fn run_process(opts: RunProcessOptions<'_>) -> ProcessResult {
    let mut cmd = Command::new(opts.cmd);
    cmd.args(&opts.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(dir) = opts.cwd {
        cmd.current_dir(dir);
    }
    for var in PRELOAD_ENV_VARS {
        cmd.env_remove(var);
    }
    if opts.scrub_secrets {
        for (k, _) in std::env::vars() {
            if is_sensitive_env_name(&k) {
                cmd.env_remove(&k);
            }
        }
    }
    for (k, v) in &opts.env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return ProcessResult {
                ok: false,
                exit_code: 1,
                signal: None,
                timed_out: false,
                stdout: String::new(),
                stderr: err.to_string(),
                raw_bytes: 0,
            };
        }
    };

    #[cfg(windows)]
    let _job_guard = assign_to_job_object(&child, DEFAULT_MAX_JOB_MEMORY_BYTES);

    if let (Some(mut stdin), Some(data)) = (child.stdin.take(), opts.stdin_data) {
        let _ = stdin.write_all(data);
    }

    let stdout_handle = child
        .stdout
        .take()
        .map(|s| spawn_capped_reader(s, opts.max_bytes));
    let stderr_handle = child
        .stderr
        .take()
        .map(|s| spawn_capped_reader(s, opts.max_bytes));

    let start = Instant::now();
    let timeout = Duration::from_millis(opts.timeout_ms.max(1));
    let mut timed_out = false;
    let exit_status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    kill_process_tree(&mut child);
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break None,
        }
    };

    let (stdout_buf, stdout_bytes) = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let (stderr_buf, stderr_bytes) = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    let exit_code = if timed_out {
        124
    } else {
        exit_status.and_then(|s| s.code()).unwrap_or(1)
    };
    let ok = !timed_out && exit_status.map(|s| s.success()).unwrap_or(false);

    ProcessResult {
        ok,
        exit_code,
        signal: None,
        timed_out,
        stdout: String::from_utf8_lossy(&stdout_buf).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_buf).into_owned(),
        raw_bytes: stdout_bytes + stderr_bytes,
    }
}

/// Execute code in the specified runtime (`nodejs`, `python`, `powershell`, `cmd`, `shell`).
pub fn execute_code(
    language: &str,
    code: &str,
    file: &str,
    args: &[String],
    cwd: Option<&Path>,
    timeout_ms: Option<u64>,
    env: HashMap<String, String>,
) -> ProcessResult {
    execute_code_with_scrub(language, code, file, args, cwd, timeout_ms, env, false)
}

#[allow(clippy::too_many_arguments)]
pub fn execute_code_with_scrub(
    language: &str,
    code: &str,
    file: &str,
    args: &[String],
    cwd: Option<&Path>,
    timeout_ms: Option<u64>,
    env: HashMap<String, String>,
    scrub_secrets: bool,
) -> ProcessResult {
    let norm_lang = language.trim().to_ascii_lowercase();
    let default_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let workdir = cwd.unwrap_or(&default_cwd);
    let t_ms = timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);

    let resolve_script = |f: &str| -> String {
        let p = Path::new(f);
        if p.is_absolute() {
            f.to_string()
        } else {
            workdir.join(p).to_string_lossy().into_owned()
        }
    };

    if matches!(norm_lang.as_str(), "nodejs" | "node" | "javascript" | "js") {
        let node_bin = std::env::var("CONTEXT_MODE_NODE_BIN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "node".to_string());
        let mut proc_args = Vec::new();
        if !file.is_empty() {
            proc_args.push(resolve_script(file));
            proc_args.extend(args.iter().cloned());
        } else {
            proc_args.push("-e".to_string());
            proc_args.push(code.to_string());
            proc_args.push("--".to_string());
            proc_args.extend(args.iter().cloned());
        }
        return run_process(RunProcessOptions {
            cmd: &node_bin,
            args: proc_args,
            cwd: Some(workdir),
            timeout_ms: t_ms,
            env,
            scrub_secrets,
            ..Default::default()
        });
    }

    if matches!(norm_lang.as_str(), "python" | "python3" | "py") {
        let py_bin = if cfg!(windows) { "python" } else { "python3" };
        let mut py_env = env;
        if cfg!(windows) {
            py_env
                .entry("PYTHONUTF8".to_string())
                .or_insert_with(|| "1".to_string());
            py_env
                .entry("PYTHONIOENCODING".to_string())
                .or_insert_with(|| "utf-8".to_string());
        }
        let mut proc_args = Vec::new();
        if !file.is_empty() {
            proc_args.push(resolve_script(file));
            proc_args.extend(args.iter().cloned());
        } else {
            proc_args.push("-c".to_string());
            proc_args.push(code.to_string());
            proc_args.extend(args.iter().cloned());
        }
        return run_process(RunProcessOptions {
            cmd: py_bin,
            args: proc_args,
            cwd: Some(workdir),
            timeout_ms: t_ms,
            env: py_env,
            scrub_secrets,
            ..Default::default()
        });
    }

    if matches!(norm_lang.as_str(), "pwsh" | "powershell") {
        let ps_bin = if cfg!(windows) {
            "powershell.exe"
        } else {
            "pwsh"
        };
        let mut proc_args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
        ];
        if !file.is_empty() {
            proc_args.push("-File".to_string());
            proc_args.push(resolve_script(file));
            proc_args.extend(args.iter().cloned());
        } else {
            proc_args.push("-Command".to_string());
            proc_args.push(code.to_string());
        }
        return run_process(RunProcessOptions {
            cmd: ps_bin,
            args: proc_args,
            cwd: Some(workdir),
            timeout_ms: t_ms,
            env,
            scrub_secrets,
            ..Default::default()
        });
    }

    if matches!(norm_lang.as_str(), "cmd" | "bat") {
        let cmd_str = if !code.is_empty() {
            code.to_string()
        } else if !file.is_empty() {
            format!("call \"{file}\"")
        } else {
            String::new()
        };
        return run_process(RunProcessOptions {
            cmd: "cmd.exe",
            args: vec!["/d".into(), "/s".into(), "/c".into(), cmd_str],
            cwd: Some(workdir),
            timeout_ms: t_ms,
            env,
            scrub_secrets,
            ..Default::default()
        });
    }

    // Default shell
    if cfg!(windows) {
        let cmd_str = if !code.is_empty() {
            code.to_string()
        } else if !file.is_empty() {
            format!("& \"{file}\"")
        } else {
            String::new()
        };
        run_process(RunProcessOptions {
            cmd: "powershell.exe",
            args: vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                cmd_str,
            ],
            cwd: Some(workdir),
            timeout_ms: t_ms,
            env,
            scrub_secrets,
            ..Default::default()
        })
    } else {
        let cmd_str = if !code.is_empty() {
            code.to_string()
        } else if !file.is_empty() {
            format!("sh \"{file}\"")
        } else {
            String::new()
        };
        run_process(RunProcessOptions {
            cmd: "sh",
            args: vec!["-c".into(), cmd_str],
            cwd: Some(workdir),
            timeout_ms: t_ms,
            env,
            scrub_secrets,
            ..Default::default()
        })
    }
}
