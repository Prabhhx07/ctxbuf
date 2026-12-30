use super::{DiagnosticParser, DiagnosticSeverity, ParsedDiagnostic};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

pub struct DotnetParser;

impl DiagnosticParser for DotnetParser {
    fn name(&self) -> &'static str {
        "dotnet"
    }

    fn matches(&self, sample: &str) -> bool {
        sample.contains("dotnet build")
            || sample.contains("dotnet test")
            || sample.contains("dotnet restore")
            || sample.contains("Determining projects to restore")
            || sample.contains("MSBuild version")
            || sample.contains("Microsoft (R) Build Engine")
            || sample.contains("VSTest version")
            || sample.contains("Starting test execution")
            || sample.contains("Failed!  - Failed:")
            || sample.contains("Passed!  - Failed:")
            || sample.contains("Build FAILED.")
            || sample.contains("No .NET SDKs were found")
            || sample.contains("A compatible .NET SDK was not found")
            || sample.contains("It was not possible to find any installed .NET SDKs")
            || sample.contains(": error CS")
            || sample.contains(": error MSB")
            || sample.contains(": error NU")
            || sample.contains(": error NETSDK")
            || sample.contains(": warning CS")
            || sample.contains(": warning MSB")
            || sample.contains(": warning NU")
            || sample.contains("Testhost process exited with error")
    }

    fn parse(&self, content: &str, _exit_code: Option<i32>) -> Vec<ParsedDiagnostic> {
        // MSBuild / Roslyn diagnostics, e.g.
        //   /src/Program.cs(10,5): error CS1002: ; expected [/src/App.csproj]
        //   /src/App.csproj : error NU1101: Unable to find package Foo.
        //   MSBUILD : error MSB1009: Project file does not exist.
        //   /src/Program.cs(3,1): warning CS0168: The variable 'x' is declared but never used
        static MSBUILD_RE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:(.+?):\s+)?(?i:(error|warning))\s+([A-Z]{2,}\d+[A-Z]?):\s+(.+)$")
                .expect("valid regex")
        });
        // VSTest per-test failure, e.g. `  Failed My.Tests.CalculatorTests.AddsNumbers [12 ms]`
        // (also covers NUnit/MSTest, which report through the same VSTest runner).
        static FAILED_TEST_RE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^Failed\s+([^\s\[]+(?:\([^)]*\))?)\s*(?:\[[^\]]*\])?$")
                .expect("valid regex")
        });
        static PASSED_TEST_RE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^Passed\s+([^\s\[]+(?:\([^)]*\))?)\s*(?:\[[^\]]*\])?$")
                .expect("valid regex")
        });
        // xUnit console runner format, e.g. `    My.Tests.CalculatorTests.AddsNumbers [FAIL]`
        static XUNIT_FAIL_RE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(\S+(?:\([^)]*\))?)\s+\[FAIL\]$").expect("valid regex"));
        // VSTest run summary, e.g.
        //   Failed!  - Failed:     1, Passed:     2, Skipped:     0, Total:     3, Duration: 42 ms
        static SUMMARY_RE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"^(Failed|Passed)!\s+-\s+Failed:\s*(\d+),\s*Passed:\s*(\d+),\s*Skipped:\s*(\d+),\s*Total:\s*(\d+)",
            )
            .expect("valid regex")
        });

        // A build/restore/SDK failure is a setup error only when no test
        // actually ran; once VSTest reports per-test results or a run
        // summary, failures are real test failures, not setup failures.
        let any_test_result = content.lines().any(|line| {
            let t = line.trim();
            SUMMARY_RE.is_match(t)
                || FAILED_TEST_RE.is_match(t)
                || PASSED_TEST_RE.is_match(t)
                || XUNIT_FAIL_RE.is_match(t)
        });

        let mut out: Vec<ParsedDiagnostic> = Vec::new();
        // MSBuild repeats every diagnostic in its end-of-build summary, so
        // dedupe identical (code, location, message) triples.
        let mut seen_msbuild: HashSet<(String, Option<String>, String)> = HashSet::new();
        // SDK/restore/testhost crashes print several lines for one failure;
        // emit each such setup code at most once.
        let mut seen_setup_codes: HashSet<&'static str> = HashSet::new();

        for (idx, line) in content.lines().enumerate() {
            let t = line.trim();
            let line_no = (idx as u64) + 1;

            if let Some(caps) = SUMMARY_RE.captures(t) {
                if &caps[1] == "Failed" {
                    let total: u64 = caps[5].parse().unwrap_or(0);
                    out.push(ParsedDiagnostic {
                        parser: "dotnet".to_string(),
                        severity: DiagnosticSeverity::Error,
                        code: Some("TEST_RUN_FAILED".to_string()),
                        location: None,
                        message: t.to_string(),
                        line: line_no,
                        is_setup_error: total == 0,
                    });
                }
                continue;
            }

            if let Some(caps) = FAILED_TEST_RE.captures(t) {
                out.push(ParsedDiagnostic {
                    parser: "dotnet".to_string(),
                    severity: DiagnosticSeverity::Error,
                    code: Some("TEST_FAILURE".to_string()),
                    location: caps.get(1).map(|m| m.as_str().to_string()),
                    message: t.to_string(),
                    line: line_no,
                    is_setup_error: false,
                });
                continue;
            }

            if let Some(caps) = XUNIT_FAIL_RE.captures(t) {
                out.push(ParsedDiagnostic {
                    parser: "dotnet".to_string(),
                    severity: DiagnosticSeverity::Error,
                    code: Some("TEST_FAILURE".to_string()),
                    location: caps.get(1).map(|m| m.as_str().to_string()),
                    message: t.to_string(),
                    line: line_no,
                    is_setup_error: false,
                });
                continue;
            }

            if let Some(caps) = MSBUILD_RE.captures(t) {
                let is_error = caps[2].eq_ignore_ascii_case("error");
                let code = caps[3].to_string();
                let location = caps.get(1).map(|m| m.as_str().trim().to_string());
                // Strip the trailing ` [path/to/App.csproj]` project tag
                // MSBuild appends; the location already says where it is.
                let raw_message = caps[4].trim();
                let message = match raw_message.rfind(" [") {
                    Some(pos)
                        if raw_message.ends_with(']')
                            && (raw_message[pos..].contains(".csproj")
                                || raw_message[pos..].contains(".fsproj")
                                || raw_message[pos..].contains(".vbproj")) =>
                    {
                        raw_message[..pos].trim_end().to_string()
                    }
                    _ => raw_message.to_string(),
                };
                if seen_msbuild.insert((code.clone(), location.clone(), message.clone())) {
                    out.push(ParsedDiagnostic {
                        parser: "dotnet".to_string(),
                        severity: if is_error {
                            DiagnosticSeverity::Error
                        } else {
                            DiagnosticSeverity::Warning
                        },
                        code: Some(code),
                        location,
                        message,
                        line: line_no,
                        is_setup_error: is_error && !any_test_result,
                    });
                }
                continue;
            }

            // Top-level failures that happen before any test runs.
            let setup: Option<(&'static str, bool)> = if t.contains("No .NET SDKs were found")
                || t.contains("A compatible .NET SDK was not found")
                || t.contains("It was not possible to find any installed .NET SDKs")
                || t.contains("The command could not be loaded, possibly because:")
            {
                Some(("SDK_NOT_FOUND", true))
            } else if t.starts_with("Failed to restore ") {
                Some(("RESTORE_FAILED", true))
            } else if t.contains("Testhost process exited with error")
                || t.contains("The test host process crashed")
                || t.contains("Failed to negotiate protocol")
                || t.contains("An exception occurred while invoking executor")
                || t.contains("No test is available in")
                || t.contains("Test run was aborted")
            {
                Some(("TESTHOST_FAILURE", !any_test_result))
            } else {
                None
            };
            if let Some((code, is_setup_error)) = setup
                && seen_setup_codes.insert(code)
            {
                out.push(ParsedDiagnostic {
                    parser: "dotnet".to_string(),
                    severity: DiagnosticSeverity::Error,
                    code: Some(code.to_string()),
                    location: None,
                    message: t.to_string(),
                    line: line_no,
                    is_setup_error,
                });
            }
        }

        // `Build FAILED.` with no parseable diagnostic above it (e.g. an
        // MSBuild error format this parser does not know yet) must still
        // never look green.
        if out.is_empty()
            && let Some((idx, line)) = content
                .lines()
                .enumerate()
                .find(|(_, l)| l.trim() == "Build FAILED.")
        {
            out.push(ParsedDiagnostic {
                parser: "dotnet".to_string(),
                severity: DiagnosticSeverity::Error,
                code: Some("BUILD_FAILED".to_string()),
                location: None,
                message: line.trim().to_string(),
                line: (idx as u64) + 1,
                is_setup_error: !any_test_result,
            });
        }

        out
    }
}
