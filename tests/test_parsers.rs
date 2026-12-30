use ctxbuf::parsers::{DiagnosticSeverity, parse_log_text, to_sarif};

#[test]
fn jest_suite_setup_failure_is_never_false_green() {
    let log = include_str!("fixtures/parsers/jest/setup_failure.json");
    let report = parse_log_text(log, Some(1));
    assert_eq!(report.parser, "jest");
    assert!(!report.diagnostics.is_empty());
    assert!(report.diagnostics.iter().any(|d| d.is_setup_error));
    let sarif = to_sarif(&report, "run_jest_1");
    assert_eq!(sarif["version"], "2.1.0");
    assert_eq!(sarif["runs"][0]["results"].as_array().unwrap().len(), 1);
}

#[test]
fn playwright_browser_launch_failure_is_flagged_as_setup_error() {
    let log = include_str!("fixtures/parsers/playwright/setup_failure.log");
    let report = parse_log_text(log, Some(1));
    assert_eq!(report.parser, "playwright");
    assert!(report.diagnostics.iter().any(|d| d.is_setup_error));
}

#[test]
fn tsc_parser_handles_both_paren_and_colon_formats() {
    let log = include_str!("fixtures/parsers/tsc/failing.log");
    let report = parse_log_text(log, Some(2));
    assert_eq!(report.parser, "tsc");
    assert_eq!(report.diagnostics.len(), 2);
    assert_eq!(report.diagnostics[0].code.as_deref(), Some("TS2322"));
    assert_eq!(report.diagnostics[1].code.as_deref(), Some("TS2304"));
}

#[test]
fn pytest_collection_error_is_marked_setup_error() {
    let log = include_str!("fixtures/parsers/pytest/collection_error.log");
    let report = parse_log_text(log, Some(2));
    assert_eq!(report.parser, "pytest");
    assert!(report.diagnostics.iter().any(|d| d.is_setup_error));
}

#[test]
fn unparsed_nonzero_exit_preserves_tail_and_sets_flag() {
    let log = "line 1 ok\nline 2 ok\ncustom daemon aborted code 77\n";
    let report = parse_log_text(log, Some(77));
    assert!(report.unparsed_failure);
    assert!(report.diagnostics.is_empty());
    assert!(
        report
            .tail
            .iter()
            .any(|(_, s)| s.contains("custom daemon aborted code 77"))
    );
}

#[test]
fn jvm_maven_failing_test_run_reports_failed_test_once() {
    let log = include_str!("fixtures/parsers/jvm/failing.log");
    let report = parse_log_text(log, Some(1));
    assert_eq!(report.parser, "jvm");
    // The Surefire summary, the results block, BUILD FAILURE, and the
    // "Failed to execute goal" wrapper all repeat this one failure; only
    // the per-test diagnostic is reported.
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].code.as_deref(), Some("TEST_FAILURE"));
    assert_eq!(
        report.diagnostics[0].location.as_deref(),
        Some("com.example.CalculatorTest.addsNumbers")
    );
    assert!(!report.diagnostics[0].is_setup_error);
    assert!(!report.unparsed_failure);
}

#[test]
fn jvm_gradle_compilation_failure_before_tests_is_setup_error() {
    let log = include_str!("fixtures/parsers/jvm/setup_failure.log");
    let report = parse_log_text(log, Some(1));
    assert_eq!(report.parser, "jvm");
    // The `FAILURE:` marker and the `Execution failed for task` wrapper
    // repeat the compiler diagnostic and are not double-counted.
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].code.as_deref(),
        Some("COMPILATION_ERROR")
    );
    assert_eq!(
        report.diagnostics[0].location.as_deref(),
        Some("/home/runner/work/demo/demo/src/main/kotlin/com/example/Main.kt:10:5")
    );
    assert_eq!(
        report.diagnostics[0].message,
        "Unresolved reference 'missingValue'."
    );
    assert!(report.diagnostics[0].is_setup_error);
    assert!(!report.unparsed_failure);
}

#[test]
fn jvm_maven_compilation_and_resolution_failures_are_setup_errors() {
    let compile_log = "\
[INFO] Scanning for projects...
[ERROR] COMPILATION ERROR :
[ERROR] /home/runner/work/demo/src/main/java/com/example/App.java:[10,5] ';' expected
[INFO] 1 error
[INFO] BUILD FAILURE
[ERROR] Failed to execute goal org.apache.maven.plugins:maven-compiler-plugin:3.11.0:compile (default-compile) on project demo: Compilation failure
";
    let report = parse_log_text(compile_log, Some(1));
    assert_eq!(report.parser, "jvm");
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].code.as_deref(),
        Some("COMPILATION_ERROR")
    );
    assert_eq!(
        report.diagnostics[0].location.as_deref(),
        Some("/home/runner/work/demo/src/main/java/com/example/App.java:[10,5]")
    );
    assert_eq!(report.diagnostics[0].message, "';' expected");
    assert!(report.diagnostics[0].is_setup_error);

    let dependency_log = "\
[INFO] Scanning for projects...
[INFO] BUILD FAILURE
[ERROR] Failed to execute goal on project demo: Could not resolve dependencies for project com.example:demo:jar:1.0.0: Could not find artifact com.example:missing:jar:1.0.0 in central (https://repo.maven.apache.org/maven2)
";
    let report = parse_log_text(dependency_log, Some(1));
    assert_eq!(report.parser, "jvm");
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].code.as_deref(),
        Some("DEPENDENCY_RESOLUTION_FAILED")
    );
    assert!(report.diagnostics[0].is_setup_error);

    let plugin_log = "\
[INFO] Scanning for projects...
[ERROR] Plugin org.apache.maven.plugins:maven-compiler-plugin:3.11.0 or one of its dependencies could not be resolved: Failed to read artifact descriptor
[INFO] BUILD FAILURE
";
    let report = parse_log_text(plugin_log, Some(1));
    assert_eq!(report.parser, "jvm");
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].code.as_deref(),
        Some("PLUGIN_RESOLUTION_FAILED")
    );
    assert!(report.diagnostics[0].is_setup_error);
}

#[test]
fn jvm_gradle_test_failure_is_not_setup_error() {
    let log = "\
> Task :test FAILED
CalculatorTest > addsNumbers() FAILED
    org.opentest4j.AssertionFailedError at CalculatorTest.java:12
3 tests completed, 1 failed
FAILURE: Build failed with an exception.
* What went wrong:
Execution failed for task ':test'.
> There were failing tests. See the report at: file:///home/runner/work/demo/demo/build/reports/tests/test/index.html
BUILD FAILED in 4s
";
    let report = parse_log_text(log, Some(1));
    assert_eq!(report.parser, "jvm");
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].code.as_deref(), Some("TEST_FAILURE"));
    assert_eq!(
        report.diagnostics[0].location.as_deref(),
        Some("CalculatorTest > addsNumbers()")
    );
    assert!(!report.diagnostics[0].is_setup_error);
    assert!(!report.unparsed_failure);

    // A summary with no per-test line still reports the failed run.
    let summary_only = "[ERROR] Tests run: 3, Failures: 1, Errors: 0, Skipped: 0\n";
    let report = parse_log_text(summary_only, Some(1));
    assert_eq!(report.parser, "jvm");
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].code.as_deref(),
        Some("TEST_RUN_FAILED")
    );
    assert!(!report.diagnostics[0].is_setup_error);
}

#[test]
fn jvm_gradle_dependency_and_plugin_failures_are_setup_errors() {
    let dependency_log = "\
FAILURE: Build failed with an exception.
* What went wrong:
Execution failed for task ':compileJava'.
> Could not resolve all files for configuration ':compileClasspath'.
   > Could not find com.example:missing:1.0.0.
BUILD FAILED in 2s
";
    let report = parse_log_text(dependency_log, Some(1));
    assert_eq!(report.parser, "jvm");
    // The generic "Could not resolve all files" context line and the
    // compile-task wrapper do not double-count the missing artifact.
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].code.as_deref(),
        Some("DEPENDENCY_RESOLUTION_FAILED")
    );
    assert!(report.diagnostics[0].is_setup_error);

    let plugin_log = "\
FAILURE: Build failed with an exception.
* What went wrong:
A problem occurred configuring root project 'demo'.
> Plugin [id: 'org.jetbrains.kotlin.jvm', version: '2.0.0'] was not found in any of the following sources:
BUILD FAILED in 1s
";
    let report = parse_log_text(plugin_log, Some(1));
    assert_eq!(report.parser, "jvm");
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].code.as_deref(),
        Some("PLUGIN_RESOLUTION_FAILED")
    );
    assert!(report.diagnostics[0].is_setup_error);
}

#[test]
fn jvm_gradle_failure_marker_alone_is_setup_error() {
    let log = "\
FAILURE: Build failed with an exception.
* What went wrong:
Something unexpected happened before any task ran.
BUILD FAILED in 1s
";
    let report = parse_log_text(log, Some(1));
    assert_eq!(report.parser, "jvm");
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].code.as_deref(), Some("BUILD_FAILED"));
    assert_eq!(
        report.diagnostics[0].message,
        "FAILURE: Build failed with an exception."
    );
    assert!(report.diagnostics[0].is_setup_error);
    assert!(!report.unparsed_failure);
}

#[test]
fn jvm_warning_keeps_warning_severity_and_is_not_setup_error() {
    let log = "\
[INFO] Scanning for projects...
[WARNING] /home/runner/work/demo/src/main/java/com/example/App.java:[3,1] [deprecation] oldMethod() in com.example.App has been deprecated
[INFO] BUILD SUCCESS
";
    let report = parse_log_text(log, Some(0));
    assert_eq!(report.parser, "jvm");
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].severity, DiagnosticSeverity::Warning);
    assert!(!report.diagnostics[0].is_setup_error);
}

#[test]
fn jvm_build_success_with_nonzero_exit_is_never_false_green() {
    let log = "[INFO] Scanning for projects...\n[INFO] BUILD SUCCESS\n";
    let report = parse_log_text(log, Some(1));
    assert_eq!(report.parser, "jvm");
    assert!(report.diagnostics.is_empty());
    assert!(report.unparsed_failure);
}
