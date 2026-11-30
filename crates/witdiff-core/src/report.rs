//! Structured test-execution evidence from framework-generated reports.
//!
//! A report is *evidence*, not proof: the candidate controls the process that
//! writes it. WitDiff records what the framework said — how many tests ran and
//! which failed — and uses it to attribute a base failure to the changed tests
//! when the report names them. Counts that are not reported stay `None`, never
//! zero.

use std::path::Path;

use crate::framework::TestFramework;
use crate::model::{FailedTest, TestExecutionEvidence};

/// Parse a report file, dispatching on the framework and file shape.
///
/// Returns `None` when no report exists or it cannot be read as a known shape;
/// absence is unknown, not zero.
pub fn parse_report(path: &Path, framework: TestFramework) -> Option<TestExecutionEvidence> {
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        if let Some(evidence) = parse_pytest_json(trimmed) {
            return Some(evidence);
        }
    }
    if let Some(evidence) = parse_junit(trimmed) {
        return Some(evidence);
    }
    if framework == TestFramework::Pytest {
        parse_pytest_json(trimmed)
    } else {
        None
    }
}

/// Read and remove a configured report from a run's working directory.
///
/// The file is removed so the next run cannot reuse a stale report. A missing
/// file yields `None` (unknown), never an empty report.
pub fn collect(path: &Path, framework: TestFramework) -> Option<TestExecutionEvidence> {
    let evidence = parse_report(path, framework);
    let _ = std::fs::remove_file(path);
    evidence
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let start = tag.find(&needle)? + needle.len();
    let bytes = tag.as_bytes();
    let quote = *bytes.get(start)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let rest = &tag[start + 1..];
    let end = rest.find(quote as char)?;
    Some(rest[..end].to_owned())
}

fn parse_count(tag: &str, name: &str) -> Option<usize> {
    attribute(tag, name)?.trim().parse().ok()
}

/// Parse a JUnit XML document.
///
/// Deliberately small: it reads `<testsuite>` counts and `<testcase>` elements
/// with their `<failure>`/`<error>`/`<skipped>` children. It does not attempt a
/// general XML parse; a document it cannot read yields `None`.
pub fn parse_junit(xml: &str) -> Option<TestExecutionEvidence> {
    // `<testsuites>` (the root) also starts with `<testsuite`; require the
    // space or `>` so the root element is not mistaken for a suite.
    let suite_start = xml
        .find("<testsuite ")
        .or_else(|| xml.find("<testsuite>"))?;
    let suite_tag_end = xml[suite_start..].find('>')? + suite_start;
    let suite_tag = &xml[suite_start..suite_tag_end];

    let discovered = parse_count(suite_tag, "tests");
    let suite_failed = parse_count(suite_tag, "failures").unwrap_or(0)
        + parse_count(suite_tag, "errors").unwrap_or(0);
    let suite_skipped = parse_count(suite_tag, "skipped").unwrap_or(0);

    let mut failed_tests = Vec::new();
    let mut case_failed = 0usize;
    let mut case_skipped = 0usize;
    let mut saw_case = false;
    let mut search_from = suite_tag_end;
    while let Some(relative) = xml[search_from..].find("<testcase") {
        let case_start = search_from + relative;
        let case_tag_end = xml[case_start..].find('>')? + case_start;
        let case_tag = &xml[case_start..case_tag_end];
        let self_closing = case_tag.ends_with('/');
        let case_end = if self_closing {
            case_tag_end
        } else {
            xml[case_start..].find("</testcase>")? + case_start
        };
        let body = &xml[case_tag_end..case_end];
        saw_case = true;
        let name = attribute(case_tag, "name").unwrap_or_default();
        let file = attribute(case_tag, "file").or_else(|| attribute(case_tag, "classname"));
        if body.contains("<failure") || body.contains("<error") {
            case_failed += 1;
            failed_tests.push(FailedTest { name, file });
        } else if body.contains("<skipped") {
            case_skipped += 1;
        }
        search_from = case_end;
    }

    // Prefer counts derived from the cases we actually saw; fall back to the
    // suite's own attributes only when no cases were parsed.
    let (failed, skipped) = if saw_case {
        (case_failed, case_skipped)
    } else {
        (suite_failed, suite_skipped)
    };
    let executed = discovered.unwrap_or(failed + skipped);
    let passed = executed.saturating_sub(failed + skipped);
    let complete = xml.contains("</testsuite>") || xml.contains("</testsuites>");

    Some(TestExecutionEvidence {
        source: "junit".to_owned(),
        discovered,
        executed,
        passed,
        failed,
        skipped,
        failed_tests,
        complete,
    })
}

/// Parse a pytest JSON report (`{"tests": [...]}`).
pub fn parse_pytest_json(text: &str) -> Option<TestExecutionEvidence> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let tests = value.get("tests")?.as_array()?;
    let mut passed = 0;
    let mut failed = 0;
    let mut skipped = 0;
    let mut failed_tests = Vec::new();
    for test in tests {
        let outcome = test
            .get("outcome")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let nodeid = test
            .get("nodeid")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned();
        match outcome {
            "passed" => passed += 1,
            "failed" => {
                failed += 1;
                failed_tests.push(FailedTest {
                    name: nodeid.clone(),
                    file: nodeid.split("::").next().map(str::to_owned),
                });
            }
            "skipped" => skipped += 1,
            _ => {}
        }
    }
    let executed = tests.len();
    Some(TestExecutionEvidence {
        source: "pytest-json".to_owned(),
        discovered: None,
        executed,
        passed,
        failed,
        skipped,
        failed_tests,
        complete: true,
    })
}

/// Whether a structured report attributes the base failure to changed tests.
///
/// `Some(true)` — at least one failed test maps to a changed test file.
/// `Some(false)` — every failed test maps to a file, none of them changed.
/// `None` — a failed test's file cannot be determined, so no attribution.
pub fn failures_in_changed_tests(
    evidence: &TestExecutionEvidence,
    changed_test_files: &[String],
) -> Option<bool> {
    if evidence.failed_tests.is_empty() {
        return None;
    }
    let mut any_match = false;
    for failed in &evidence.failed_tests {
        let file = failed
            .file
            .clone()
            .or_else(|| file_from_test_name(&failed.name))?;
        if is_changed_test(&file, changed_test_files) {
            any_match = true;
        }
    }
    Some(any_match)
}

fn file_from_test_name(name: &str) -> Option<String> {
    let candidate = name.split("::").next().unwrap_or(name);
    let looks_like_path = candidate.contains('/')
        || candidate.contains('\\')
        || candidate.ends_with(".rs")
        || candidate.ends_with(".py")
        || candidate.ends_with(".go")
        || candidate.ends_with(".java")
        || candidate.ends_with(".rb")
        || candidate.ends_with(".php")
        || candidate.ends_with(".js")
        || candidate.ends_with(".ts");
    looks_like_path.then(|| candidate.to_owned())
}

fn is_changed_test(file: &str, changed: &[String]) -> bool {
    let normalized = file.replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or(&normalized);
    changed.iter().any(|path| {
        let path = path.replace('\\', "/");
        path == normalized || path.rsplit('/').next().unwrap_or(&path) == base
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const JUNIT: &str = r#"<?xml version="1.0"?>
<testsuites>
  <testsuite name="suite" tests="3" failures="1" errors="0" skipped="1">
    <testcase name="a" file="tests/regression.rs"/>
    <testcase name="b" file="tests/other.rs"><failure message="boom">trace</failure></testcase>
    <testcase name="c" file="tests/other.rs"><skipped/></testcase>
  </testsuite>
</testsuites>"#;

    #[test]
    fn junit_counts_and_failures_are_read() {
        let evidence = parse_junit(JUNIT).expect("junit");
        assert_eq!(evidence.source, "junit");
        assert_eq!(evidence.discovered, Some(3));
        assert_eq!(evidence.executed, 3);
        assert_eq!(evidence.failed, 1);
        assert_eq!(evidence.skipped, 1);
        assert_eq!(evidence.passed, 1);
        assert!(evidence.complete);
        assert_eq!(evidence.failed_tests.len(), 1);
        assert_eq!(evidence.failed_tests[0].name, "b");
    }

    #[test]
    fn attribution_distinguishes_changed_from_unrelated() {
        let evidence = parse_junit(JUNIT).unwrap();
        assert_eq!(
            failures_in_changed_tests(&evidence, &["tests/regression.rs".to_owned()]),
            Some(false)
        );
        assert_eq!(
            failures_in_changed_tests(&evidence, &["tests/other.rs".to_owned()]),
            Some(true)
        );
    }

    #[test]
    fn an_unknown_file_yields_no_attribution() {
        let xml = r#"<testsuite tests="1" failures="1"><testcase name="mystery"><failure/></testcase></testsuite>"#;
        let evidence = parse_junit(xml).unwrap();
        assert_eq!(failures_in_changed_tests(&evidence, &[]), None);
    }

    #[test]
    fn pytest_json_is_read() {
        let json = r#"{"tests":[
            {"nodeid":"tests/test_a.py::test_one","outcome":"passed"},
            {"nodeid":"tests/test_b.py::test_two","outcome":"failed"}
        ]}"#;
        let evidence = parse_pytest_json(json).unwrap();
        assert_eq!(evidence.executed, 2);
        assert_eq!(evidence.failed, 1);
        assert_eq!(
            evidence.failed_tests[0].file.as_deref(),
            Some("tests/test_b.py")
        );
    }
}
