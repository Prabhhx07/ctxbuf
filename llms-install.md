# Installing `ctxbuf` (Agent & Client Guide)

`ctxbuf` is a local, zero-cloud MCP server (`stdio` transport) written in Rust. It keeps noisy logs, files, and URL captures in a local SQLite WAL + `zstd` + FTS5/trigram store and returns bounded slices (`<= 8.8 KB`) over MCP or CLI.

## 1. Install the Binary

### Option A — From `crates.io` (Recommended, Rust 1.91+)

```sh
cargo install ctxbuf
ctxbuf --version
```

### Option B — From Source

```sh
git clone https://github.com/chronostrophe/ctxbuf.git
cd ctxbuf
cargo install --path .
ctxbuf --version
```

*(Prebuilt archives for Linux `x86_64`, macOS `arm64`, and Windows `x86_64` are attached to future `v*` GitHub Releases via `.github/workflows/release.yml`.)*

## 2. Verify Local Store & Runtime

```sh
ctxbuf --version
echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"smoke","version":"1.0"}}}' | ctxbuf mcp
```

Expected: a JSON-RPC `result` containing `"serverInfo":{"name":"ctxbuf",...}`.

## 3. Configure an MCP Client

### Supported CLI Installer Targets

```sh
ctxbuf install --target claude   # or codex | gemini
```

### Generic JSON Config (Cline, Cursor, Claude Desktop, Zed, etc.)

```json
{
  "mcpServers": {
    "ctxbuf": {
      "command": "ctxbuf",
      "args": ["mcp"]
    }
  }
}
```

If `ctxbuf` is not on your GUI client's `PATH`, use the full binary path (e.g., `~/.cargo/bin/ctxbuf` on Linux/macOS or `%USERPROFILE%\.cargo\bin\ctxbuf.exe` on Windows).

### Optional Environment Variables

| Variable | Default | Purpose |
| :--- | :--- | :--- |
| `CTXBUF_HOME` | `~/.ctxbuf` | Directory for the local SQLite database and raw captured logs |
| `CTXBUF_MAX_MCP_BYTES` | `8800` | Maximum byte budget for MCP tool responses |

## 4. Exposed Tools (8)

`ctx_execute`, `ctx_batch`, `ctx_search`, `ctx_resume`, `ctx_stats`, `ctx_doctor`, `ctx_purge`, `ctx_fetch_and_index`.

## 5. Registry Identifiers

- **`crates.io`:** `ctxbuf`
- **Official MCP Registry:** `io.github.chronostrophe/ctxbuf`
- **Glama:** `https://glama.ai/mcp/servers/chronostrophe/ctxbuf`
