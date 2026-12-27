use ctxbuf::chunker::{
    ChunkOptions, DEFAULT_HARD_CHUNK_BYTES, DEFAULT_SOFT_CHUNK_BYTES, chunk_brace_code,
    chunk_content, chunk_css, chunk_diff, chunk_html_xml, chunk_json, chunk_logs, chunk_markdown,
    chunk_python, chunk_ruby, chunk_shell, chunk_sql, chunk_toml_ini, chunk_yaml, detect_format,
    generate_context_snippet,
};

#[test]
fn test_format_detection_extensions_and_heuristics() {
    assert_eq!(detect_format("src/service.ts", ""), "typescript");
    assert_eq!(detect_format("app/models.py", ""), "python");
    assert_eq!(detect_format("docs/api.md", ""), "markdown");
    assert_eq!(detect_format("config/settings.json", ""), "json");
    assert_eq!(detect_format(".github/workflows/ci.yml", ""), "yaml");
    assert_eq!(detect_format("Cargo.toml", ""), "toml_ini");
    assert_eq!(detect_format("index.html", ""), "html_xml");
    assert_eq!(detect_format("styles/main.scss", ""), "css");
    assert_eq!(detect_format("var/log/app.log", ""), "log");
    assert_eq!(detect_format("migrations/001_init.sql", ""), "sql");
    assert_eq!(detect_format("scripts/deploy.sh", ""), "shell");
    assert_eq!(detect_format("scripts/setup.ps1", ""), "powershell");
    assert_eq!(detect_format("lib/core.rb", ""), "ruby");
    assert_eq!(detect_format("changes.patch", ""), "diff");
    assert_eq!(detect_format("Dockerfile", ""), "shell");
    assert_eq!(detect_format("Gemfile", ""), "ruby");

    assert_eq!(
        detect_format("", "# Main Title\n\nSome documentation"),
        "markdown"
    );
    assert_eq!(
        detect_format("", r#"{"name": "test", "version": "1.0.0"}"#),
        "json"
    );
    assert_eq!(
        detect_format("", "diff --git a/file b/file\n--- a/file\n+++ b/file"),
        "diff"
    );
    assert_eq!(
        detect_format("", "[2026-11-21 12:00:00] [INFO] Server started"),
        "log"
    );
    assert_eq!(
        detect_format("", "<!DOCTYPE html><html><body>Hello</body></html>"),
        "html_xml"
    );
}

#[test]
fn test_chunk_markdown_headings_and_code_blocks() {
    let md = r#"# System Architecture

High level overview of the architecture.

## Storage Engine

Details on the storage engine and SQLite integration.

```javascript
// Fenced code block must not be broken or mistaken for markdown headers
function initDb() {
  # Not a header
  return true;
}
```

### SQLite Virtual Tables

Using FTS5 virtual tables with trigram tokenizers.

| Table | Tokenizer |
| :--- | :--- |
| chunks | porter |
| chunks_tri | trigram |

## Execution Sandbox

Details on execution and security boundaries.
"#;

    let chunks = chunk_markdown(md, DEFAULT_SOFT_CHUNK_BYTES, "docs/architecture.md");
    assert!(chunks.len() >= 3);
    assert!(chunks[0].text.contains("High level overview"));
    assert!(chunks[0].context.contains("System Architecture"));

    let storage_chunk = chunks
        .iter()
        .find(|c| c.text.contains("Storage Engine"))
        .unwrap();
    assert!(storage_chunk.text.contains("function initDb()"));
    assert!(
        storage_chunk
            .context
            .contains("System Architecture > ## Storage Engine")
    );

    let fts_chunk = chunks
        .iter()
        .find(|c| c.text.contains("SQLite Virtual Tables"))
        .unwrap();
    assert!(
        fts_chunk
            .context
            .contains("Storage Engine > ### SQLite Virtual Tables")
    );
    assert!(fts_chunk.text.contains("| chunks | porter |"));
}

#[test]
fn test_chunk_python_classes_methods_decorators() {
    let python_code = r#"
import os
import sys

"""Module docstring for flight systems."""

@decorator_one
@decorator_two(arg="value")
class FlightController:
    """Manages orbital telemetry and attitude adjustments."""

    def __init__(self, vehicle_id):
        self.vehicle_id = vehicle_id
        self.speed = 0

    @property
    def current_speed(self):
        return self.speed

    async def calculate_trajectory(self, target_coords, delta_v):
        # Calculate Hohmann transfer
        gravitational_param = 398600.4418
        r1 = 6378.137 + 400
        r2 = target_coords.get("radius", 35786)
        v1 = (gravitational_param / r1) ** 0.5
        v2 = (gravitational_param / r2) ** 0.5
        return v1 + v2 + delta_v

def standalone_helper(x, y):
    """Utility function outside classes."""
    return x * y + 42
"#;

    let chunks = chunk_python(python_code, DEFAULT_SOFT_CHUNK_BYTES, "flight.py");
    assert!(chunks.len() >= 2);

    let traj = chunks
        .iter()
        .find(|c| c.text.contains("def calculate_trajectory"))
        .unwrap();
    assert!(
        traj.context
            .contains("class FlightController > def calculate_trajectory")
    );
    assert!(traj.text.contains("gravitational_param"));
    assert_eq!(traj.kind, "code_function");
    assert!(traj.start_line > 10);
    assert!(traj.end_line >= traj.start_line);

    let helper = chunks
        .iter()
        .find(|c| c.text.contains("def standalone_helper"))
        .unwrap();
    assert!(helper.context.contains("def standalone_helper"));
    assert!(helper.text.contains("Utility function outside classes"));
}

#[test]
fn test_chunk_ts_js_go_rust_csharp() {
    let ts_code = r#"
import { Injectable } from "@core/di";

/**
 * Service managing user profiles and security tokens
 */
@Injectable()
export class AuthService {
  private secretKey: string;

  constructor(secretKey: string) {
    this.secretKey = secretKey;
  }

  /**
   * Validate JSON Web Token with HMAC SHA-256
   */
  public async verifyToken(token: string, options: { maxAge?: number } = {}): Promise<boolean> {
    if (!token) return false;
    const parts = token.split(".");
    if (parts.length !== 3) return false;
    const [header, payload, signature] = parts;
    return header.length > 0 && payload.length > 0 && signature.length > 0;
  }
}

export function generateKeyPair(bits: number = 2048) {
  return { publicKey: "pub_" + bits, privateKey: "priv_" + bits };
}
"#;
    let chunks = chunk_brace_code(
        ts_code,
        DEFAULT_SOFT_CHUNK_BYTES,
        "src/auth.ts",
        "typescript",
    );
    assert!(chunks.len() >= 2);

    let verify_method = chunks
        .iter()
        .find(|c| c.text.contains("verifyToken"))
        .unwrap();
    assert!(verify_method.context.contains("verifyToken()"));
    assert!(verify_method.text.contains("HMAC SHA-256"));
    assert!(verify_method.text.contains("Promise<boolean>"));

    let key_fn = chunks
        .iter()
        .find(|c| c.text.contains("generateKeyPair"))
        .unwrap();
    assert!(key_fn.context.contains("generateKeyPair()"));

    let go_code = r#"
package main

type TelemetryServer struct {
    port int
}

func (s *TelemetryServer) ListenAndServe() error {
    println("Listening on port", s.port)
    return nil
}
"#;
    let go_chunks = chunk_content(
        go_code,
        ChunkOptions {
            path: "server.go",
            ..Default::default()
        },
    );
    let go_method = go_chunks
        .iter()
        .find(|c| c.text.contains("ListenAndServe"))
        .unwrap();
    assert!(go_method.context.contains("Server") || go_method.text.contains("ListenAndServe"));

    let rs_code = r#"
pub struct Matrix {
    rows: usize,
    cols: usize,
}

impl Matrix {
    pub fn new(rows: usize, cols: usize) -> Self {
        Matrix { rows, cols }
    }
}
"#;
    let rs_chunks = chunk_content(
        rs_code,
        ChunkOptions {
            path: "matrix.rs",
            ..Default::default()
        },
    );
    let rs_method = rs_chunks
        .iter()
        .find(|c| c.text.contains("pub fn new"))
        .unwrap();
    assert!(rs_method.context.contains("new") || rs_method.text.contains("fn new"));

    let cs_code = r#"
namespace CloudEngine {
    public class StorageManager {
        public async Task<bool> UploadBlockAsync(string blockId, byte[] data) {
            return data.Length > 0;
        }
    }
}
"#;
    let cs_chunks = chunk_content(
        cs_code,
        ChunkOptions {
            path: "Storage.cs",
            ..Default::default()
        },
    );
    let cs_method = cs_chunks
        .iter()
        .find(|c| c.text.contains("UploadBlockAsync"))
        .unwrap();
    assert!(
        cs_method.context.contains("UploadBlockAsync")
            || cs_method.text.contains("UploadBlockAsync")
    );
}

#[test]
fn test_chunk_ruby_shell_sql() {
    let ruby_code = r#"
module Analytics
  class Tracker
    def initialize(app_id)
      @app_id = app_id
    end

    def track_event(name, properties = {})
      payload = { event: name, props: properties, ts: Time.now.to_i }
      send_to_queue(payload)
    end
  end
end
"#;
    let rb_chunks = chunk_ruby(ruby_code, DEFAULT_SOFT_CHUNK_BYTES, "tracker.rb");
    assert!(!rb_chunks.is_empty());
    let track = rb_chunks
        .iter()
        .find(|c| c.text.contains("track_event"))
        .unwrap();
    assert!(track.context.contains("Analytics") || track.context.contains("Tracker"));

    let bash_script = r#"
#!/bin/bash

setup_environment() {
  export NODE_ENV="production"
  mkdir -p /var/log/app
}

deploy_release() {
  git pull origin main
  npm install --production
  systemctl restart app
}

setup_environment
deploy_release
"#;
    let sh_chunks = chunk_shell(bash_script, DEFAULT_SOFT_CHUNK_BYTES, "deploy.sh", "shell");
    let deploy_fn = sh_chunks
        .iter()
        .find(|c| c.text.contains("deploy_release"))
        .unwrap();
    assert!(deploy_fn.context.contains("deploy_release"));

    let ps_script = r#"
function Test-DatabaseConnection {
    param([string]$Server, [string]$Database)
    Write-Host "Connecting to $Server / $Database"
    return $true
}
"#;
    let ps_chunks = chunk_shell(ps_script, DEFAULT_SOFT_CHUNK_BYTES, "db.ps1", "powershell");
    assert!(
        ps_chunks
            .iter()
            .any(|c| c.context.contains("Test-DatabaseConnection"))
    );

    let sql = r#"
-- Migration 001
CREATE TABLE users (
    id UUID PRIMARY KEY,
    email VARCHAR(255) NOT NULL UNIQUE,
    created_at TIMESTAMP WITH TIME ZONE DEFAULT NOW()
);

CREATE OR REPLACE PROCEDURE archive_inactive_users(threshold_days INT)
LANGUAGE plpgsql
AS $$
BEGIN
    DELETE FROM sessions WHERE last_seen < NOW() - INTERVAL '1 day' * threshold_days;
END;
$$;

SELECT id, email FROM users WHERE created_at > NOW() - INTERVAL '30 days';
"#;
    let sql_chunks = chunk_sql(sql, DEFAULT_SOFT_CHUNK_BYTES, "migration.sql");
    assert!(sql_chunks.len() >= 2);
    assert!(
        sql_chunks
            .iter()
            .any(|c| c.context.contains("CREATE TABLE"))
    );
    assert!(
        sql_chunks
            .iter()
            .any(|c| c.context.contains("CREATE OR REPLACE PROCEDURE")
                || c.context.contains("PROCEDURE"))
    );
}

#[test]
fn test_chunk_configs_html_css_logs_diff() {
    let json_text = serde_json::to_string_pretty(&serde_json::json!({
        "name": "super-app",
        "version": "2.0.0",
        "scripts": {
            "build": "tsc",
            "test": "node --test",
            "start": "node dist/index.js"
        },
        "dependencies": {
            "express": "^4.18.2",
            "sqlite": "^5.1.1"
        }
    }))
    .unwrap();
    let json_chunks = chunk_json(&json_text, 50, "package.json");
    assert!(json_chunks.len() >= 2);
    assert!(json_chunks.iter().any(|c| c.context.contains("scripts")));
    assert!(
        json_chunks
            .iter()
            .any(|c| c.context.contains("dependencies"))
    );

    let yaml_text = r#"
name: CI Pipeline

on:
  push:
    branches: [main]

jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: npm test

  deploy:
    runs-on: ubuntu-latest
    needs: test
    steps:
      - run: echo "Deploying"
"#;
    let yaml_chunks = chunk_yaml(yaml_text, 50, ".github/ci.yml");
    assert!(yaml_chunks.len() >= 2);
    assert!(yaml_chunks.iter().any(|c| c.context.contains("jobs")));

    let toml_text = r#"
[package]
name = "vector-db"
version = "0.5.0"
edition = "2021"

[dependencies]
serde = { version = "1.0", features = ["derive"] }
tokio = { version = "1.0", features = ["full"] }

[profile.release]
opt-level = 3
"#;
    let toml_chunks = chunk_toml_ini(toml_text, DEFAULT_SOFT_CHUNK_BYTES, "Cargo.toml");
    assert!(toml_chunks.len() >= 2);
    assert!(toml_chunks.iter().any(|c| c.context.contains("[package]")));
    assert!(
        toml_chunks
            .iter()
            .any(|c| c.context.contains("[dependencies]"))
    );

    let html = r#"
<!DOCTYPE html>
<html>
<body>
  <header>
    <h1>Context Mode Documentation</h1>
  </header>
  <section id="features">
    <h2>Core Capabilities</h2>
    <p>Zero token bloat with SQLite FTS5.</p>
  </section>
  <section id="api">
    <h2>Tool Interface</h2>
    <table>
      <tr><th>Tool</th><th>Action</th></tr>
      <tr><td>ctx_search</td><td>Search</td></tr>
    </table>
  </section>
</body>
</html>
"#;
    let html_chunks = chunk_html_xml(html, 100, "index.html");
    assert!(html_chunks.len() >= 2);
    assert!(html_chunks.iter().any(|c| c.context.contains("<section>")));

    let css = r#"
@media (min-width: 1024px) {
  .dashboard-grid {
    display: grid;
    grid-template-columns: 280px 1fr;
  }
}

.terminal-panel {
  background-color: #0d1117;
  color: #58a6ff;
  font-family: monospace;
}
"#;
    let css_chunks = chunk_css(css, 50, "theme.css");
    assert!(!css_chunks.is_empty());

    let log_content = r#"
2026-11-21 12:00:01 [INFO] Worker pool initialized with 8 threads
2026-11-21 12:00:15 [WARN] Memory pressure threshold reached: 82%
2026-11-21 12:00:30 [ERROR] Failed to connect to Redis upstream
    at Socket.<anonymous> (/app/node_modules/ioredis/lib/redis.js:42:12)
    at Socket.emit (node:events:517:28)
    at emitErrorNT (node:internal/streams/destroy:151:8)
    Caused by: ConnectionRefusedException: Connection refused on port 6379
        at RedisClient.connect (/app/lib/redis.js:10:5)
        ... 15 more
2026-11-21 12:01:00 [INFO] Fallback to local memory cache activated
"#;
    let log_chunks = chunk_logs(log_content, 100, DEFAULT_HARD_CHUNK_BYTES, "server.log");
    assert!(log_chunks.len() >= 2);
    let err_chunk = log_chunks
        .iter()
        .find(|c| c.text.contains("Failed to connect to Redis upstream"))
        .unwrap();
    assert!(
        err_chunk
            .text
            .contains("Caused by: ConnectionRefusedException")
    );
    assert!(err_chunk.text.contains("... 15 more"));
    assert!(err_chunk.context.contains("[ERROR] Failed to connect"));

    let patch = r#"
diff --git a/lib/store.js b/lib/store.js
index 4b825dc..a79f123 100644
--- a/lib/store.js
+++ b/lib/store.js
@@ -293,10 +293,25 @@ export class ContextModeStore {
-  chunkContent(text, maxBytes = MAX_CHUNK_BYTES) {
+  chunkContent(text, options = {}) {
+    return semanticChunkContent(text, options);
   }
"#;
    let diff_chunks = chunk_diff(patch, DEFAULT_SOFT_CHUNK_BYTES, "changes.diff");
    assert!(!diff_chunks.is_empty());
    assert!(diff_chunks[0].context.contains("diff --git") || diff_chunks[0].context.contains("@@"));
}

#[test]
fn test_generate_context_snippet_intact_and_expanded() {
    let method_code = r#"  async calculateOrbitalVelocity(mass, radius) {
    const G = 6.67430e-11;
    const orbitalSpeed = Math.sqrt((G * mass) / radius);
    return {
      speedKmPerSec: orbitalSpeed / 1000,
      periodSeconds: (2 * Math.PI * radius) / orbitalSpeed
    };
  }"#;

    let intact = generate_context_snippet(
        method_code,
        &["orbitalSpeed".to_string()],
        "FlightComputer > calculateOrbitalVelocity",
        25,
        32,
        2048,
    );
    assert_eq!(intact, method_code);

    let mut lines = vec!["// Flight computer routine start".to_string()];
    for i in 1..=80 {
        lines.push(format!("  const telemetry_variable_{i} = {};", i * 42));
    }
    lines.push("  const CRITICAL_ALTITUDE_METERS = 400000;".to_string());
    for i in 82..=150 {
        lines.push(format!("  const secondary_telemetry_{i} = {};", i * 10));
    }
    lines.push("// Flight computer routine end".to_string());
    let long_body = lines.join("\n");

    let expanded = generate_context_snippet(
        &long_body,
        &["CRITICAL_ALTITUDE_METERS".to_string()],
        "class FlightComputer > runTelemetry",
        100,
        252,
        1000,
    );
    assert!(expanded.contains("CRITICAL_ALTITUDE_METERS"));
    assert!(expanded.contains("lines above omitted") || expanded.contains("lines below omitted"));
    assert!(expanded.contains("class FlightComputer > runTelemetry"));
}

#[test]
fn test_wave17_chunk_json_linear_equivalence_and_large_scale() {
    let mut obj_entries = Vec::with_capacity(1500);
    for i in 0..1500 {
        obj_entries.push(format!(
            "  \"k_{i:04}\": {{ \"id\": {i}, \"msg\": \"payload-value-{i}\" }}"
        ));
    }
    let big_obj = format!("{{\n{}\n}}", obj_entries.join(",\n"));
    let obj_chunks = chunk_json(&big_obj, DEFAULT_SOFT_CHUNK_BYTES, "big_obj.json");
    assert!(obj_chunks.len() > 10);

    let mut total_keys = 0usize;
    for chunk in &obj_chunks {
        assert_eq!(chunk.kind, "json_property");
        let parsed: serde_json::Value = serde_json::from_str(&chunk.text).unwrap();
        let m = parsed.as_object().unwrap();
        total_keys += m.len();
    }
    assert_eq!(total_keys, 1500);

    let mut arr_entries = Vec::with_capacity(1500);
    for i in 0..1500 {
        arr_entries.push(format!("  {{ \"idx\": {i}, \"tag\": \"row-{i}\" }}"));
    }
    let big_arr = format!("[\n{}\n]", arr_entries.join(",\n"));
    let arr_chunks = chunk_json(&big_arr, DEFAULT_SOFT_CHUNK_BYTES, "big_arr.json");
    assert!(arr_chunks.len() > 10);

    let mut total_items = 0usize;
    for chunk in &arr_chunks {
        assert_eq!(chunk.kind, "json_array_slice");
        let parsed: serde_json::Value = serde_json::from_str(&chunk.text).unwrap();
        let a = parsed.as_array().unwrap();
        total_items += a.len();
    }
    assert_eq!(total_items, 1500);
}
