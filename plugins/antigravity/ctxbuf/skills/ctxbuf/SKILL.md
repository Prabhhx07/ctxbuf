---
name: ctxbuf
description: Use ctxbuf (lossless, permission-safe, zero-lie local context buffer) to capture noisy builds/tests, diff diagnostics, export SARIF, search indexed logs via SQLite FTS5/zstd, and read bounded ctxbuf:// resources without losing failures.
---

# ctxbuf — Lossless Context Buffer

`ctxbuf` keeps bulky command output, build/test logs, and fetched docs out of the context window while guaranteeing **non-zero exits never look green**.

## Prerequisite

Install the `ctxbuf` binary (`v0.3.0+`) on `PATH`:

```sh
cargo install ctxbuf
```

(Or download the prebuilt archive from [GitHub Releases](https://github.com/chronostrophe/ctxbuf/releases).)

## Core Workflows

1. **Capture once, inspect cleanly (CLI):**
   ```sh
   ctxbuf capture -- cargo test
   ctxbuf diff <before-run-id> <after-run-id>
   ctxbuf show <run-id> --sarif
   ctxbuf search --run <run-id> "panicked at"
   ctxbuf log <run-id> 120 180
   ```
2. **Pull bounded evidence via MCP resources (prompt-cache friendly):**
   - `ctxbuf://runs/{run_id}/diagnostics` (structured JSON + `unparsedFailure` flag)
   - `ctxbuf://runs/{run_id}/log` (secret-redacted bounded preview)
   - `ctxbuf://runs/{run_id}/lines/{start}-{end}` (1-based slice, max 100 lines)
   - `ctxbuf://worktree/checkpoint` (active resume checkpoint)
3. **Choose the right MCP profile:**
   - **`ctxbuf` (full):** 8 tools (`ctx_execute`, `ctx_batch`, `ctx_search`, `ctx_resume`, `ctx_stats`, `ctx_doctor`, `ctx_purge`, `ctx_fetch_and_index`) + `ctxbuf://` resources.
   - **`ctxbuf-readonly` (`--profile readonly`):** 4 local tools (`ctx_search`, `ctx_resume`, `ctx_stats`, `ctx_doctor`) + `ctxbuf://` resources — **zero shell execution, zero outbound HTTP, zero destructive deletes**.

## Safety Invariants

- Never suppress or rewrite non-zero exits; if `unparsedFailure` is `true`, inspect the preserved verbatim tail lines.
- `ctxbuf hook` is strictly advisory and fail-open — it never emits `permissionDecision: "allow"`.
- Verify `ctxbuf bench --json` for honest `BytesDiv4` estimates and failure-recall coverage.
