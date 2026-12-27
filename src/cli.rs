use crate::adapters::install_target;
use crate::format::{apply_color_policy, color_enabled};
use crate::handoff::build_handoff_packet;
use crate::mcp::run_mcp_stdio;
use crate::store::ContextModeStore;
use std::env;
use std::path::PathBuf;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
ctxbuf — local indexed context buffer for AI coding agents

Usage:
  ctxbuf [mcp]                                   Run stdio MCP server (default)
  ctxbuf capture [--timeout-ms N] -- CMD [ARGS]  Run once; store full output locally
  ctxbuf recent                                  List recent captured runs
  ctxbuf show RUN                                Inspect a captured run's diagnostics
  ctxbuf diff BEFORE AFTER                       Diff recognized diagnostics between runs
  ctxbuf log RUN START [END]                     Print a 1-based line range from a run log
  ctxbuf search --run RUN TEXT                   Search literal text in a captured run log
  ctxbuf search QUERY                            Search indexed workspace files
  ctxbuf index FILE                              Index a workspace text file into FTS5
  ctxbuf checkpoint [show|set|clear]             Manage worktree resume checkpoint
  ctxbuf handoff                                 Generate a compact redacted handoff packet
  ctxbuf tee-filter                              Filter noisy stdin through the secret-safe tee
  ctxbuf bench                                   Run local indexing & search microbenchmarks
  ctxbuf install --target <claude|codex|gemini>  Wire ctxbuf MCP config into a client
  ctxbuf --version | -V                          Print version
  ctxbuf --help | -h                             Print this help
";

/// Print `text` to stdout, stripping ANSI escapes when `NO_COLOR` is set
/// or stdout is not a TTY (see [`crate::format::color_enabled`]).
fn print_stdout(text: &str) {
    print!("{}", apply_color_policy(text, color_enabled()));
}

/// Like [`print_stdout`], with a trailing newline.
fn println_stdout(text: &str) {
    println!("{}", apply_color_policy(text, color_enabled()));
}

fn home_dir() -> Result<PathBuf, String> {
    env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "could not determine home directory".to_string())
}

fn default_store() -> ContextModeStore {
    let db_path = home_dir()
        .map(|h| h.join(".ctxbuf").join("store.db"))
        .unwrap_or_else(|_| PathBuf::from(".ctxbuf/store.db"));
    ContextModeStore::new(Some(db_path))
}

pub fn dispatch_main() -> i32 {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        let mut store = default_store();
        run_mcp_stdio(&mut store);
        return 0;
    }

    match args[0].as_str() {
        "mcp" => {
            let mut store = default_store();
            run_mcp_stdio(&mut store);
            0
        }
        "--version" | "-V" | "-v" | "version" => {
            println_stdout(&format!("ctxbuf {VERSION}"));
            0
        }
        "--help" | "-h" | "help" => {
            print_stdout(HELP);
            0
        }
        "capture" | "recent" | "show" | "diff" | "log" | "search" | "index" => {
            crate::diag::dispatch(&args)
        }
        "install" => {
            let mut target = String::new();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--target" | "-t" => {
                        i += 1;
                        if i >= args.len() {
                            eprintln!("error: --target requires a value (claude|codex|gemini)");
                            return 2;
                        }
                        target = args[i].clone();
                    }
                    other => {
                        eprintln!("error: unknown option '{other}'");
                        return 2;
                    }
                }
                i += 1;
            }
            if target.is_empty() {
                eprintln!("error: specify --target <claude|codex|gemini>");
                return 2;
            }
            let home = match home_dir() {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("error: {e}");
                    return 1;
                }
            };
            let bin = match env::current_exe() {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("error: could not resolve current executable: {e}");
                    return 1;
                }
            };
            match install_target(&target, &home, &bin) {
                Ok(files) => {
                    for f in files {
                        println_stdout(&format!("updated: {f}"));
                    }
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "handoff" => {
            let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let mut store = default_store();
            let write = args.iter().any(|a| a == "--write");
            match build_handoff_packet(&mut store, &cwd, None, None, write) {
                Ok(pkt) => {
                    println_stdout(&pkt.markdown);
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "checkpoint" => {
            let sub = args.get(1).map(|s| s.as_str()).unwrap_or("show");
            let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let db_path = home_dir()
                .map(|h| h.join(".ctxbuf").join("store.db"))
                .unwrap_or_else(|_| PathBuf::from(".ctxbuf/store.db"));
            let mut store = ContextModeStore::new(Some(db_path));
            match sub {
                "show" => match store.get_checkpoint(&cwd.to_string_lossy()) {
                    Some(cp) => {
                        println_stdout(&serde_json::to_string_pretty(&cp).unwrap_or_default());
                        0
                    }
                    None => {
                        println_stdout("No checkpoint recorded for this worktree.");
                        0
                    }
                },
                "clear" => {
                    store.clear_checkpoint(&cwd.to_string_lossy());
                    println_stdout("Checkpoint cleared.");
                    0
                }
                other => {
                    eprintln!(
                        "error: unknown checkpoint subcommand '{other}' (expected show|clear)"
                    );
                    2
                }
            }
        }
        "tee-filter" => {
            let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let db_path = home_dir()
                .map(|h| h.join(".ctxbuf").join("store.db"))
                .unwrap_or_else(|_| PathBuf::from(".ctxbuf/store.db"));
            let mut store = ContextModeStore::new(Some(db_path));
            let cmd_args = args
                .iter()
                .position(|a| a == "--")
                .map(|idx| &args[idx + 1..])
                .unwrap_or(&args[1..]);
            crate::tee_filter::run_tee_filter("auto", cmd_args, &cwd, &mut store)
        }
        "bench" => crate::bench::run_bench_cli(&args[1..]),
        other => {
            eprintln!("error: unknown command '{other}'\n");
            eprint!("{HELP}");
            2
        }
    }
}
