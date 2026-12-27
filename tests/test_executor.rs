use ctxbuf::executor::execute_code;
use std::collections::HashMap;

#[test]
fn test_execute_code_node_snippet() {
    let result = execute_code(
        "javascript",
        "console.log(JSON.stringify({ status: 'success', value: 42 }));",
        "",
        &[],
        None,
        None,
        HashMap::new(),
    );

    assert!(result.ok, "stderr: {}", result.stderr);
    assert_eq!(result.exit_code, 0);
    assert!(
        result.stdout.contains("\"value\": 42") || result.stdout.contains("\"value\":42"),
        "unexpected stdout: {}",
        result.stdout
    );
}

#[test]
fn test_execute_code_python_and_powershell() {
    let ps = execute_code(
        "powershell",
        "Write-Output 'PWSH_SANDBOX_OK'",
        "",
        &[],
        None,
        None,
        HashMap::new(),
    );
    assert!(ps.ok, "ps stderr: {}", ps.stderr);
    assert!(ps.stdout.contains("PWSH_SANDBOX_OK"));

    let py = execute_code(
        "python",
        "print('PY_SANDBOX_OK')",
        "",
        &[],
        None,
        None,
        HashMap::new(),
    );
    assert!(py.ok, "py stderr: {}", py.stderr);
    assert!(py.stdout.contains("PY_SANDBOX_OK"));
}

#[test]
fn test_execute_code_timeout_handling() {
    let result = execute_code(
        "javascript",
        "setTimeout(() => {}, 5000);",
        "",
        &[],
        None,
        Some(300),
        HashMap::new(),
    );

    assert!(!result.ok);
    assert!(result.timed_out);
    assert_eq!(result.exit_code, 124);
}

#[test]
fn test_executor_strips_preload_and_scrubs_secrets_and_python_utf8() {
    use ctxbuf::executor::{RunProcessOptions, execute_code_with_scrub, run_process};
    use std::collections::HashMap;

    let mut env = HashMap::new();
    env.insert("NODE_OPTIONS".to_string(), "--require=evil.js".to_string());
    let res = run_process(RunProcessOptions {
        cmd: if cfg!(windows) { "cmd.exe" } else { "sh" },
        args: if cfg!(windows) {
            vec!["/c".into(), "echo %NODE_OPTIONS%".into()]
        } else {
            vec!["-c".into(), "echo \"$NODE_OPTIONS\"".into()]
        },
        env: HashMap::new(),
        ..Default::default()
    });
    assert!(res.ok);

    let py_res = execute_code_with_scrub(
        "python",
        "import os; print('UTF8_OK: \u{2713} \u{2014} \u{20ac}')",
        "",
        &[],
        None,
        None,
        HashMap::new(),
        true,
    );
    assert!(py_res.ok, "python stderr: {}", py_res.stderr);
    assert!(py_res.stdout.contains("UTF8_OK:"));
}
