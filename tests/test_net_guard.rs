use ctxbuf::html_md::{html_to_markdown, is_html_content};
use ctxbuf::net_guard::{fetch_url_safe, validate_ip, validate_url_and_resolve};
use ctxbuf::store::ContextModeStore;
use ctxbuf::tools::call_tool;
use serde_json::json;
use std::net::IpAddr;
use tempfile::tempdir;

#[test]
fn test_ssrf_blocks_private_loopback_and_metadata_ips() {
    let blocked = [
        "127.0.0.1",
        "127.0.1.5",
        "10.0.0.1",
        "172.16.0.1",
        "172.31.255.254",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "::1",
        "fe80::1",
        "fc00::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
    ];
    for raw in blocked {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(validate_ip(ip).is_err(), "expected {raw} to be blocked");
    }

    let allowed = [
        "1.1.1.1",
        "8.8.8.8",
        "93.184.216.34",
        "2606:4700:4700::1111",
    ];
    for raw in allowed {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(validate_ip(ip).is_ok(), "expected {raw} to be allowed");
    }
}

#[test]
fn test_ssrf_blocks_local_urls_and_userinfo() {
    assert!(validate_url_and_resolve("http://127.0.0.1:8877/v1/default").is_err());
    assert!(validate_url_and_resolve("http://localhost:8080/health").is_err());
    assert!(validate_url_and_resolve("http://169.254.169.254/latest/meta-data/").is_err());
    assert!(validate_url_and_resolve("http://user:pass@example.com/").is_err());
    assert!(validate_url_and_resolve("file:///C:/Windows/win.ini").is_err());
    assert!(fetch_url_safe("http://127.0.0.1:8877/", 1000, 1024, None).is_err());
}

#[test]
fn test_html_to_markdown_strips_chrome_and_preserves_structure() {
    let html = r#"<!doctype html>
<html>
<head><title>Docs</title><style>body { color: red; }</style></head>
<body>
  <nav><a href="/home">Home</a> | <a href="/about">About</a></nav>
  <!-- hidden prompt injection comment -->
  <h1>Context Mode Guide</h1>
  <p>Use <code>ctx_search</code> for fast &amp; clean retrieval.</p>
  <pre><code class="language-rust">fn main() { println!("hi"); }</code></pre>
  <ul><li>First item</li><li>Second item</li></ul>
  <script>alert('xss')</script>
  <footer>Copyright 2026</footer>
</body>
</html>"#;
    assert!(is_html_content("text/html; charset=utf-8", html));
    let md = html_to_markdown(html);
    assert!(md.contains("# Context Mode Guide"));
    assert!(md.contains("`ctx_search`"));
    assert!(md.contains("fast & clean retrieval"));
    assert!(md.contains("fn main()"));
    assert!(md.contains("- First item"));
    assert!(!md.contains("alert('xss')"));
    assert!(!md.contains("color: red"));
    assert!(!md.contains("hidden prompt injection"));
    assert!(!md.contains("Copyright 2026"));
}

#[test]
fn test_ctx_fetch_and_index_rejects_ssrf_and_ctx_execute_uses_intent() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("ctx.db");
    let mut store = ContextModeStore::new(Some(db_path));

    let ssrf = call_tool(
        &mut store,
        "ctx_fetch_and_index",
        &json!({ "url": "http://127.0.0.1:8877/secret" }),
        dir.path(),
        "s1",
    );
    assert!(ssrf.is_err());

    // Intent-driven overflow in ctx_execute should surface the middle/tail needle, not line 1.
    let res = call_tool(
        &mut store,
        "ctx_execute",
        &json!({
            "language": "python",
            "code": "for i in range(600):\n    print(f'noise line {i} filler filler filler filler')\nprint('CRITICAL_NEEDLE_XYZ987: token expired at step 42')\nfor i in range(100):\n    print(f'trailing {i}')",
            "intent": "CRITICAL_NEEDLE_XYZ987"
        }),
        dir.path(),
        "s1",
    )
    .unwrap();
    let out = res["output"].as_str().unwrap();
    assert!(
        out.contains("CRITICAL_NEEDLE_XYZ987"),
        "expected intent-matched needle in output, got: {out}"
    );
}
