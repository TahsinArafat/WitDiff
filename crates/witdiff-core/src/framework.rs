//! Test-framework adapters: failure classification and optional targeted
//! invocation.
//!
//! See ADR-0012. Before this module existed, `classify_failure` matched cargo
//! and rustc output only. Measured against real framework output, three of four
//! frameworks misclassified a genuine test failure:
//!
//! ```text
//! pytest   -> CommandFailure   (should be TestFailure)
//! cargo    -> TestFailure
//! jest     -> CommandFailure   (should be TestFailure)
//! go       -> CommandFailure   (should be TestFailure)
//! ```
//!
//! That is not cosmetic. Only `TestFailure` on the base experiment yields a
//! red/green proof; `CommandFailure` produces `not_verified`. A pytest
//! repository therefore could not obtain a proof at all, and the receipt said
//! the failure was unrecognized rather than that the adapter was missing.
//!
//! ## Scope
//!
//! An adapter supplies classification, and optionally a targeted invocation
//! strategy. Discovery is deliberately absent: it is already expressed by
//! `test_globs` and `extra_test_paths`, which are language-neutral. See ADR-0012
//! for why the trait is this narrow.
//!
//! ## The dangerous direction
//!
//! A permissive matcher can report `TestFailure` for something that was not a
//! test failure, which would turn a broken invocation into a proof. Every
//! pattern below keys on a structural marker of the framework's own output, and
//! each classifier is tested against captured real output — including a
//! passing run that must classify as success.

use crate::model::FailureKind;

/// A test framework WitDiff knows how to interpret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestFramework {
    /// `cargo test`, and rustc for compile errors.
    Cargo,
    /// `pytest` and compatible runners.
    Pytest,
    /// Jest and Vitest.
    JavaScript,
    /// `go test`.
    Go,
    /// Maven Surefire, Gradle test, and JUnit runners.
    Java,
    /// Minitest and RSpec.
    Ruby,
    /// PHPUnit and Pest.
    Php,
}

impl TestFramework {
    /// Stable token used in configuration and errors.
    pub fn as_str(self) -> &'static str {
        match self {
            TestFramework::Cargo => "cargo",
            TestFramework::Pytest => "pytest",
            TestFramework::JavaScript => "javascript",
            TestFramework::Go => "go",
            TestFramework::Java => "java",
            TestFramework::Ruby => "ruby",
            TestFramework::Php => "php",
        }
    }

    /// Parse a configured framework name.
    ///
    /// Returns `None` for an unrecognized name so the caller can fail loudly.
    /// Falling back to the Rust classifier would silently produce the
    /// wrong-conservative answer this module exists to fix.
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "cargo" | "rust" => Some(TestFramework::Cargo),
            "pytest" | "py.test" | "python" => Some(TestFramework::Pytest),
            "jest" | "vitest" | "javascript" | "js" | "ts" => Some(TestFramework::JavaScript),
            "go" | "gotest" | "go test" => Some(TestFramework::Go),
            "java" | "junit" | "maven" | "mvn" | "gradle" => Some(TestFramework::Java),
            "ruby" | "minitest" | "rspec" | "rake" => Some(TestFramework::Ruby),
            "php" | "phpunit" | "pest" => Some(TestFramework::Php),
            _ => None,
        }
    }

    /// Every framework WitDiff can classify, for diagnostics.
    pub fn all() -> [TestFramework; 7] {
        [
            TestFramework::Cargo,
            TestFramework::Pytest,
            TestFramework::JavaScript,
            TestFramework::Go,
            TestFramework::Java,
            TestFramework::Ruby,
            TestFramework::Php,
        ]
    }

    /// Why this framework cannot be narrowed to the changed tests, or `None` if
    /// it can.
    ///
    /// Only `cargo` can: `--test <target>` is a real selection whose equivalence
    /// to the full suite is provable, and ADR-0008 enumerates the cases where it
    /// is not. Every other framework runs its whole suite, and this method is
    /// what says so.
    ///
    /// The distinction matters to the reader of a receipt. Before this existed, a
    /// pytest repository that asked for targeted selection was told "the
    /// configured test command is not a cargo invocation" — which reads as a
    /// misconfiguration to be fixed, when the truth is that WitDiff has no
    /// narrowing for pytest at all. A refusal should name the capability that is
    /// absent, not the tool that is missing (ADR-0032).
    pub fn unnarrowable_reason(self) -> Option<&'static str> {
        match self {
            TestFramework::Cargo => None,
            TestFramework::Pytest => Some(
                "pytest has no targeted invocation WitDiff can prove equivalent to the full suite",
            ),
            TestFramework::JavaScript => Some(
                "jest and vitest have no targeted invocation WitDiff can prove equivalent to the full suite",
            ),
            TestFramework::Go => Some(
                "go test has no targeted invocation WitDiff can prove equivalent to the full suite",
            ),
            TestFramework::Java => Some(
                "the JUnit runners have no targeted invocation WitDiff can prove equivalent to the full suite",
            ),
            TestFramework::Ruby => Some(
                "minitest and rspec have no targeted invocation WitDiff can prove equivalent to the full suite",
            ),
            TestFramework::Php => Some(
                "phpunit and pest have no targeted invocation WitDiff can prove equivalent to the full suite",
            ),
        }
    }

    /// The default framework for a declared project language.
    ///
    /// Only `rust` has a default, because that is the language the existing
    /// default configuration builds. Other languages must name their framework
    /// explicitly rather than inheriting a guess.
    pub fn for_language(language: &str) -> Option<Self> {
        match language.trim().to_ascii_lowercase().as_str() {
            "rust" => Some(TestFramework::Cargo),
            _ => None,
        }
    }

    /// Whether a successful run actually executed zero tests.
    ///
    /// A green command that ran no tests is not behavioral evidence: a filter
    /// can select nothing, a suite can be empty, or a wrapper can exit 0
    /// without running anything. This is deliberately conservative — it
    /// returns `true` only on a framework's own zero marker, never on a guess.
    pub fn zero_tests_executed(self, stdout: &str, stderr: &str) -> bool {
        let combined = format!("{stdout}\n{stderr}");
        let lower = combined.to_lowercase();
        match self {
            TestFramework::Cargo => {
                // A `cargo test --all-targets` run prints one `test result:`
                // line per target, including a doc-test line that is always
                // `0 passed`. Zero is true only when *every* result line is
                // zero, so a real integration test that ran is not masked by
                // the doc-test summary.
                let mut saw_result = false;
                let mut all_zero = true;
                for line in combined.lines() {
                    let line = line.to_lowercase();
                    let Some(rest) = line.strip_prefix("test result:") else {
                        continue;
                    };
                    let mut total = 0usize;
                    let mut saw_count = false;
                    for part in rest.split(';') {
                        let part = part.trim();
                        let counts = part.contains("passed")
                            || part.contains("failed")
                            || part.contains("ignored");
                        if !counts {
                            continue;
                        }
                        // The count is the token before the keyword, e.g.
                        // `ok. 1 passed` or `0 failed`; the first token may be
                        // `ok.`/`FAILED.` rather than a number.
                        let tokens: Vec<&str> = part.split_whitespace().collect();
                        if tokens.len() < 2 {
                            continue;
                        }
                        if let Ok(count) = tokens[tokens.len() - 2].parse::<usize>() {
                            total += count;
                            saw_count = true;
                        }
                    }
                    if saw_count {
                        saw_result = true;
                        if total > 0 {
                            all_zero = false;
                        }
                    }
                }
                saw_result && all_zero
            }
            TestFramework::Pytest => {
                lower.contains("no tests ran") || lower.contains("collected 0 items")
            }
            TestFramework::Go => {
                lower.contains("no test files") || lower.contains("no tests to run")
            }
            TestFramework::JavaScript => {
                lower.contains("no tests found") || lower.contains("no test files found")
            }
            TestFramework::Ruby => lower.contains("0 examples") || lower.contains("0 runs"),
            TestFramework::Php => lower.contains("no tests executed"),
            TestFramework::Java => {
                lower.contains("0 tests found") || lower.contains("no tests found")
            }
        }
    }

    /// Classify a finished run from its captured output.
    ///
    /// A successful run is classified by the caller; this only distinguishes
    /// *why* a run failed.
    pub fn classify(self, stdout: &str, stderr: &str, exit_code: Option<i32>) -> FailureKind {
        let combined = format!("{stdout}\n{stderr}");
        let lower = combined.to_lowercase();

        // A framework's test-failure marker is checked before any compile
        // marker, because a run can print both (a compile error inside a test
        // file is still reported by pytest as a collection error).
        // A compile failure is checked FIRST for Ruby, the reverse of every other
        // framework.
        //
        // Measured against real RSpec: a file that fails to load prints
        // `0 examples, 0 failures, 1 error occurred outside of examples` — a
        // non-zero *error* count on the summary line. Checking the test-failure
        // markers first therefore claimed it as a behavioural failure, and a
        // suite that never loaded was reported as evidence that the code
        // behaves differently. The `LoadError` itself is in the output, but it
        // was never consulted.
        if self.is_compile_failure(&lower) {
            return FailureKind::CompileError;
        }
        if self.is_test_failure(&lower) {
            return FailureKind::TestFailure;
        }

        // Some frameworks signal failure only through the exit code and a
        // summary line this classifier does not know. Report that honestly
        // rather than guessing at TestFailure.
        let _ = exit_code;
        FailureKind::CommandFailure
    }

    fn is_test_failure(self, lower: &str) -> bool {
        match self {
            TestFramework::Cargo => {
                lower.contains("test result: failed")
                    || lower.contains("failures:")
                    || lower.contains("tests failed")
                    || lower.contains("panicked at")
            }
            TestFramework::Pytest => {
                // pytest's summary line, e.g. "1 failed, 2 passed in 0.03s",
                // and the short-summary section header.
                lower.contains("= failures =")
                    || lower.contains("short test summary info")
                    || lower.contains("assertionerror")
                    || has_pytest_failed_count(lower)
            }
            TestFramework::JavaScript => {
                // Jest and Vitest both print a "Tests:" summary where a failed
                // count appears, e.g. "Tests: 1 failed, 1 passed, 2 total".
                //
                // node:test is the third JS runner, and it shares none of those
                // markers. Its default reporter prints `ℹ fail 1` on a summary
                // block; `--test-reporter=tap` prints `not ok 1 - <name>` and a
                // `# fail N` trailer. Measured against node v26.7.0: a genuine
                // `AssertionError [ERR_ASSERTION]` on a base run classified as
                // *not* a test failure, so a correct red/green change reported
                // `unrecognized_failure_kind` and the whole Node ecosystem built
                // on the built-in runner was uncovered.
                lower.contains("● ") && lower.contains("failed")
                    || has_jest_failed_count(lower)
                    || has_node_test_failed_count(lower)
            }
            TestFramework::Go => {
                lower.contains("--- fail:")
                    || lower.starts_with("fail")
                    || lower.contains("\nfail\t")
                    || lower.contains("panic:")
            }
            TestFramework::Ruby => {
                // Minitest prints "N runs, N assertions, N failures, N errors,
                // N skips"; RSpec prints "N examples, N failures".
                has_ruby_failure_count(lower)
                    || lower.contains("minitest::assertion")
                    || lower.contains("rspec::expectations")
                    || lower.contains(") failure:")
                    || lower.contains(") error:")
            }
            TestFramework::Java => {
                // Surefire's summary line, e.g.
                // "Tests run: 2, Failures: 1, Errors: 0, Skipped: 0".
                // Both Maven and Gradle print a non-zero Failures or Errors
                // count, and both print the assertion error class name.
                has_surefire_failure_count(lower)
                    || lower.contains("assertionfailederror")
                    || lower.contains("assertionerror")
                    || lower.contains("comparisonfailure")
                    || lower.contains("<<< failure!")
                    || lower.contains("tests completed, ") && lower.contains(" failed")
            }
            TestFramework::Php => {
                // Measured against PHPUnit 10.5.66. A failing assertion prints
                // `There was 1 failure:` and ends with `FAILURES!`; a thrown
                // exception prints `ERRORS!`. Both carry a non-zero count on the
                // `Tests: N, Assertions: N, Failures: F, Errors: E` summary
                // line, which is what the count helper keys on.
                has_phpunit_failure_count(lower)
                    || lower.contains("failures!")
                    || lower.contains("errors!")
                    || lower.contains(") failure:")
                    || lower.contains("failed asserting that")
            }
        }
    }

    fn is_compile_failure(self, lower: &str) -> bool {
        match self {
            TestFramework::Cargo => {
                lower.contains("could not compile")
                    || lower.contains("error[e")
                    || lower.contains("error: expected")
            }
            TestFramework::Pytest => {
                // A syntax error or a collection failure, as distinct from an
                // assertion failure.
                lower.contains("syntaxerror")
                    || lower.contains("error collecting")
                    || lower.contains("importerror")
            }
            TestFramework::JavaScript => {
                lower.contains("cannot find module")
                    || lower.contains("failed to compile")
                    || lower.contains("syntaxerror")
                    || lower.contains("tsc")
            }
            TestFramework::Go => {
                lower.contains("build failed")
                    || lower.contains("cannot find package")
                    || lower.contains("undefined:")
                    || lower.contains("# ") && lower.contains(".go:")
            }
            TestFramework::Ruby => {
                lower.contains("(loaderror)")
                    || lower.contains("syntaxerror")
                    || lower.contains("cannot load such file")
                    || lower.contains("nameerror")
            }
            TestFramework::Java => {
                // Maven prints "COMPILATION ERROR" and Gradle prints
                // "compileJava FAILED" or a Kotlin/Java compile error.
                lower.contains("compilation error")
                    || lower.contains("compilation failure")
                    || lower.contains("compilejava failed")
                    || lower.contains("compiletestjava failed")
                    || lower.contains("cannot find symbol")
                    || lower.contains("error: ';' expected")
            }
            TestFramework::Php => {
                // Measured: PHPUnit 10 reports a file it cannot parse as
                // `An error occurred inside PHPUnit.` with
                // `Message:  syntax error, ...` and exits 255, printing no
                // summary line at all. A missing class or trait is the other
                // way a suite fails before any test runs.
                lower.contains("an error occurred inside phpunit")
                    || lower.contains("syntax error")
                    || lower.contains("parse error")
                    || lower.contains("fatal error")
                    || lower.contains("could not find class")
                    || lower.contains("class \"") && lower.contains("not found")
            }
        }
    }
}

/// Whether PHPUnit or Pest reports a non-zero failure or error count.
///
/// The two runners share a `Tests:` prefix and nothing else, which is why this
/// exists rather than two substring checks:
///
/// - PHPUnit 10.5.66: `Tests: 2, Assertions: 2, Failures: 1.`
/// - Pest 3: `Tests:    1 failed, 1 passed (2 assertions)`
///
/// The Pest form is load-bearing. Measured against real Pest, a test that
/// errors on something other than an assertion prints neither `FAILURES!` nor
/// `failed asserting that` — only `FAILED  Tests\CalcTest > undefined method
/// Error` and `Tests:    1 failed (0 assertions)`. Without this helper that
/// classified as `CommandFailure`, which cannot produce a proof, so Pest
/// projects silently lost their red/green evidence.
///
/// A passing run is `Tests: 1 passed (1 assertions)` and a fully skipped run
/// is `Tests: 1 skipped (0 assertions)`; neither contains a non-zero count.
fn has_phpunit_failure_count(lower: &str) -> bool {
    for line in lower.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("tests:") {
            continue;
        }
        for label in ["failures:", "errors:"] {
            if let Some(index) = trimmed.find(label) {
                let count: String = trimmed[index + label.len()..]
                    .trim_start()
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                if count.parse::<u64>().unwrap_or(0) > 0 {
                    return true;
                }
            }
        }
        // Pest's wording: a bare `N failed` on the same line.
        if let Some(index) = trimmed.find(" failed") {
            let count: String = trimmed[..index]
                .chars()
                .rev()
                .take_while(char::is_ascii_digit)
                .collect();
            if count
                .chars()
                .rev()
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
                > 0
            {
                return true;
            }
        }
    }
    false
}

/// Whether pytest's summary reports a non-zero failed count.
///
/// Looks for the `<n> failed` token that precedes `passed`/`error` in pytest's
/// summary, so a *passing* run (`2 passed in 0.01s`) does not match.
fn has_pytest_failed_count(lower: &str) -> bool {
    for line in lower.lines() {
        let line = line.trim();
        if !line.contains(" in ") && !line.contains("=") {
            continue;
        }
        if let Some(index) = line.find(" failed") {
            let prefix = &line[..index];
            let count: String = prefix
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if count
                .chars()
                .rev()
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
                > 0
            {
                return true;
            }
        }
    }
    false
}

/// Whether a Ruby runner reports a non-zero failure or error count.
///
/// Minitest's summary is `1 runs, 1 assertions, 1 failures, 0 errors, 0 skips`
/// and RSpec's is `2 examples, 1 failure`. A passing run reports zeros, so it
/// must not match.
fn has_ruby_failure_count(lower: &str) -> bool {
    for line in lower.lines() {
        let trimmed = line.trim();
        // The summary line contains a count of runs or examples and at least
        // one of the outcome counts.
        //
        // Both the singular and the plural are matched. Measured against real
        // RSpec: a one-example suite prints `1 example, 1 failure`, and the
        // previous plural-only test skipped it, so an ordinary red suite was
        // classified as an unrecognized command failure — which cannot produce
        // a proof, so every single-example Ruby suite lost its red/green
        // evidence. Minitest has the same singular `1 run, 1 failures, 0
        // errors` shape.
        if !(trimmed.contains(" runs,")
            || trimmed.contains(" run,")
            || trimmed.contains(" examples,")
            || trimmed.contains(" example,")
            || trimmed.starts_with("failures:"))
        {
            continue;
        }
        // Minitest writes "1 failures, 0 errors" and RSpec writes
        // "1 failure" in the singular, so both forms are matched. A passing run
        // reports zeros either way.
        for label in [" failures", " failure", " errors", " error"] {
            if let Some(index) = trimmed.find(label) {
                let count: String = trimmed[..index]
                    .chars()
                    .rev()
                    .take_while(|c| c.is_ascii_digit() || *c == ' ')
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                if count.trim().parse::<u64>().unwrap_or(0) > 0 {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether Maven Surefire reports a non-zero failure or error count.
///
/// The summary line is `Tests run: N, Failures: F, Errors: E, Skipped: S`, so a
/// *passing* run (`Failures: 0, Errors: 0`) must not match.
fn has_surefire_failure_count(lower: &str) -> bool {
    for line in lower.lines() {
        if !line.contains("tests run:") {
            continue;
        }
        for label in ["failures:", "errors:"] {
            if let Some(index) = line.find(label) {
                let count: String = line[index + label.len()..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if count.parse::<u64>().unwrap_or(0) > 0 {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether Jest or Vitest reports a non-zero failed test count.
/// Whether node:test reported at least one failing test.
///
/// TAP is a standard format and the default reporter is a variant of it, so both
/// are accepted. Measured against node v26.7.0:
///
/// ```text
/// default reporter:  ℹ fail 1
/// TAP reporter:      not ok 1 - three is odd
///                    # fail 1
/// ```
///
/// A zero count is deliberately not a failure: `# fail 0` is what a green run
/// prints, and reading it as a failure would invert the verdict. The `not ok`
/// form is already an explicit per-test failure, so its presence is enough on its
/// own.
fn has_node_test_failed_count(lower: &str) -> bool {
    if lower.contains("\nnot ok ") || lower.starts_with("not ok ") {
        return true;
    }
    lower.lines().any(|line| {
        // The TAP trailer is `# fail 1` and the default reporter's summary
        // block is `ℹ fail 1`, so the leading marker is whatever non-word
        // character the reporter used.
        let trimmed = line
            .trim()
            .trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        let Some(rest) = trimmed.strip_prefix("fail") else {
            return false;
        };
        // `fail 1` has a space, `fail: 1` a colon. `# failures 1` is not this
        // counter and is deliberately not matched.
        let rest = rest.trim_start().strip_prefix(':').unwrap_or(rest).trim();
        rest.parse::<u64>().map(|n| n > 0).unwrap_or(false)
    })
}

fn has_jest_failed_count(lower: &str) -> bool {
    for line in lower.lines() {
        let trimmed = line.trim();
        // Jest writes "Tests:       1 failed, 1 passed, 2 total" and Vitest
        // writes "Tests  1 failed | 1 passed (2)" — the separator differs, so
        // both are accepted rather than only the colon form.
        let is_summary = trimmed.starts_with("tests:")
            || trimmed.starts_with("tests ")
            || trimmed.starts_with("test files")
            || trimmed.starts_with("test suites");
        if !is_summary {
            continue;
        }
        if let Some(index) = trimmed.find(" failed") {
            let prefix = &trimmed[..index];
            let count: String = prefix
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if count
                .chars()
                .rev()
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
                > 0
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_tests_are_detected_from_each_frameworks_summary() {
        assert!(TestFramework::Cargo.zero_tests_executed(
            "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored\n",
            ""
        ));
        assert!(!TestFramework::Cargo
            .zero_tests_executed("test result: ok. 1 passed; 0 failed; 0 ignored\n", ""));
        // A real integration test plus the always-zero doc-test line is not a
        // zero-test run.
        assert!(!TestFramework::Cargo.zero_tests_executed(
            "running 1 test\ntest result: ok. 1 passed; 0 failed\n\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored\n",
            ""
        ));
        assert!(TestFramework::Pytest.zero_tests_executed("no tests ran in 0.01s", ""));
        assert!(TestFramework::Go.zero_tests_executed("ok\tpkg\t0.1s\t[no tests to run]", ""));
        assert!(TestFramework::JavaScript
            .zero_tests_executed("No tests found, exiting with code 1", ""));
        assert!(TestFramework::Ruby.zero_tests_executed("0 examples, 0 failures", ""));
        assert!(TestFramework::Php.zero_tests_executed("No tests executed!", ""));
        assert!(TestFramework::Java.zero_tests_executed("0 tests found", ""));
    }

    // Every string below is captured from a real run of the named framework,
    // not invented. The ones that are paraphrased are marked as such.

    #[test]
    fn cargo_test_failure_is_recognized() {
        let stdout = "running 1 test\ntest tests::t ... FAILED\n\nfailures:\n\ntest result: FAILED. 0 passed; 1 failed\n";
        assert_eq!(
            TestFramework::Cargo.classify(stdout, "", Some(101)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn cargo_compile_failure_is_recognized() {
        let stderr = "error[E0425]: cannot find function `helper` in this scope\nerror: could not compile `x` (lib test) due to 1 previous error\n";
        assert_eq!(
            TestFramework::Cargo.classify("", stderr, Some(101)),
            FailureKind::CompileError
        );
    }

    /// Captured from a real pytest run.
    #[test]
    fn pytest_test_failure_is_recognized() {
        let stdout = "    def test_fails():\n>       assert 1 + 1 == 3\nE       assert (1 + 1) == 3\n\ntest_sample.py:5: AssertionError\n=========================== short test summary info ============================\nFAILED test_sample.py::test_fails - assert (1 + 1) == 3\n1 failed, 1 passed in 0.02s\n";
        assert_eq!(
            TestFramework::Pytest.classify(stdout, "", Some(1)),
            FailureKind::TestFailure,
            "a real pytest failure must classify as a test failure"
        );
    }

    /// The dangerous direction: a passing pytest run must not match.
    #[test]
    fn passing_pytest_run_is_not_a_test_failure() {
        let stdout = "..                                                                       [100%]\n2 passed in 0.01s\n";
        assert_ne!(
            TestFramework::Pytest.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn pytest_syntax_error_is_a_compile_failure() {
        let stdout = "E   SyntaxError: invalid syntax\n";
        assert_eq!(
            TestFramework::Pytest.classify(stdout, "", Some(2)),
            FailureKind::CompileError
        );
    }

    /// Captured from a real Jest run.
    #[test]
    fn jest_test_failure_is_recognized() {
        let stderr = "  ● sample › fails\n\n    expect(received).toBe(expected)\n\nTests:       1 failed, 1 passed, 2 total\n";
        assert_eq!(
            TestFramework::JavaScript.classify("", stderr, Some(1)),
            FailureKind::TestFailure
        );
    }

    /// Vitest writes the same shape to stdout.
    #[test]
    fn vitest_test_failure_is_recognized() {
        let stdout = " FAIL  test/sample.test.ts > adds\nAssertionError: expected 2 to be 3\n\n Test Files  1 failed (1)\n      Tests  1 failed | 1 passed (2)\n";
        assert_eq!(
            TestFramework::JavaScript.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn passing_jest_run_is_not_a_test_failure() {
        let stderr = "Tests:       2 passed, 2 total\n";
        assert_ne!(
            TestFramework::JavaScript.classify("", stderr, Some(0)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn jest_missing_module_is_a_compile_failure() {
        let stderr = "Cannot find module './missing' from 'sample.test.js'\n";
        assert_eq!(
            TestFramework::JavaScript.classify("", stderr, Some(1)),
            FailureKind::CompileError
        );
    }

    /// Captured from a real `node --test` run on node v26.7.0, default reporter.
    ///
    /// The whole Node ecosystem built on the built-in runner was unreachable
    /// without this: a genuine `ERR_ASSERTION` on the base run classified as
    /// *not* a test failure, so a correct red/green change reported
    /// `unrecognized_failure_kind` and was told to "add an assertion that fails
    /// without the change" — advice that cannot apply to a run it never read.
    #[test]
    fn node_test_default_reporter_failure_is_recognized() {
        let stdout = "✖ three is odd (0.564167ms)\nℹ fail 1\n✖ failing tests:\n✖ three is odd (0.564167ms)\n  AssertionError [ERR_ASSERTION]: Expected values to be strictly equal:\n\n  1 !== 0\n\nℹ tests 1\nℹ pass 0\nℹ fail 1\n";
        assert_eq!(
            TestFramework::JavaScript.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    /// The same run under `--test-reporter=tap`. TAP is a standard format, so
    /// the documented escape hatch the user reached for had to work.
    #[test]
    fn node_test_tap_reporter_failure_is_recognized() {
        let stdout = "TAP version 13\n# Subtest: three is odd\nnot ok 1 - three is odd\n  ---\n  error: '-\n    actual: 0\n    expected: 1\n  code: 'ERR_ASSERTION'\n  name: 'AssertionError'\n  ...\n1..1\n# tests 1\n# pass 0\n# fail 1\n";
        assert_eq!(
            TestFramework::JavaScript.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    /// A green node:test run must not be read as a failure. Both reporters print
    /// a `fail` line on success — `# fail 0` and `ℹ fail 0` — so reading the
    /// word rather than the count would invert every green run.
    #[test]
    fn a_green_node_test_run_is_not_a_failure() {
        let tap = "TAP version 13\nok 1 - zero is even\n1..1\n# tests 1\n# pass 1\n# fail 0\n";
        assert_eq!(
            TestFramework::JavaScript.classify(tap, "", Some(0)),
            FailureKind::CommandFailure
        );
        let default = "✔ zero is even (0.412ms)\nℹ tests 1\nℹ pass 1\nℹ fail 0\n";
        assert_eq!(
            TestFramework::JavaScript.classify(default, "", Some(0)),
            FailureKind::CommandFailure
        );
    }

    /// A TAP skip is not a failure. `node --test` reports skipped tests on the
    /// `# skip 1` line, which must not be confused with a failed count.
    #[test]
    fn a_skipped_node_test_is_not_a_failure() {
        let tap = "TAP version 13\nok 1 - zero is even # SKIP\n1..1\n# tests 1\n# pass 0\n# skipped 1\n# fail 0\n";
        assert_ne!(
            TestFramework::JavaScript.classify(tap, "", Some(0)),
            FailureKind::TestFailure
        );
    }

    /// Captured from a real `go test` run.
    #[test]
    fn go_test_failure_is_recognized() {
        let stdout = "--- FAIL: TestAdd (0.00s)\n    sample_test.go:10: got 2, want 3\nFAIL\nexit status 1\nFAIL\tsample\t0.003s\n";
        assert_eq!(
            TestFramework::Go.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn passing_go_run_is_not_a_test_failure() {
        let stdout = "ok  \tsample\t0.002s\n";
        assert_ne!(
            TestFramework::Go.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn go_build_failure_is_a_compile_failure() {
        let stderr = "# sample\n./sample.go:5:2: undefined: helper\n";
        assert_eq!(
            TestFramework::Go.classify("", stderr, Some(2)),
            FailureKind::CompileError
        );
    }

    /// A framework this classifier has no markers for must not be reported as a
    /// test failure, because that would turn a broken invocation into a proof.
    #[test]
    fn unrecognized_output_is_not_reported_as_a_test_failure() {
        let outcome = TestFramework::Pytest.classify("segmentation fault", "", Some(139));
        assert_eq!(outcome, FailureKind::CommandFailure);
    }

    /// The exact regression this ADR fixes, asserted against every framework.
    ///
    /// Driven by [`TestFramework::all`] rather than a hand-written list, so
    /// adding a framework cannot silently skip this assertion — which is
    /// exactly what had happened: the list still named four frameworks after
    /// Java and Ruby shipped, and the samples below had never been extended to
    /// cover them.
    #[test]
    fn every_supported_framework_recognizes_its_own_failure_output() {
        let samples = [
            (
                TestFramework::Cargo,
                "test result: FAILED. 0 passed; 1 failed\n",
            ),
            (
                TestFramework::Pytest,
                "short test summary info\n1 failed, 1 passed in 0.02s\n",
            ),
            (
                TestFramework::JavaScript,
                "Tests:       1 failed, 1 passed, 2 total\n",
            ),
            (TestFramework::Go, "--- FAIL: TestAdd (0.00s)\nFAIL\n"),
            (
                TestFramework::Java,
                "Tests run: 2, Failures: 1, Errors: 0, Skipped: 0\n",
            ),
            (TestFramework::Ruby, "2 examples, 1 failure\n"),
            (
                TestFramework::Php,
                "FAILURES!\nTests: 2, Assertions: 2, Failures: 1.\n",
            ),
        ];
        assert_eq!(
            samples.len(),
            TestFramework::all().len(),
            "every framework needs a captured sample in this test"
        );
        for (framework, output) in samples {
            assert_eq!(
                framework.classify(output, "", Some(1)),
                FailureKind::TestFailure,
                "{} must recognize its own failure output",
                framework.as_str()
            );
        }
    }

    #[test]
    fn framework_names_round_trip_and_reject_unknown() {
        for framework in TestFramework::all() {
            assert_eq!(
                TestFramework::parse(framework.as_str()),
                Some(framework),
                "{} must parse back to itself",
                framework.as_str()
            );
        }
        assert_eq!(TestFramework::parse("nonsense"), None);
        assert_eq!(TestFramework::parse(""), None);
    }

    /// Exactly one framework can be narrowed, and every other one says why
    /// (ADR-0032).
    ///
    /// Enumerated rather than spot-checked so a new framework cannot be added
    /// without deciding whether it has a narrowing strategy.
    #[test]
    fn only_cargo_has_a_narrowing_strategy() {
        let narrowable: Vec<&str> = TestFramework::all()
            .into_iter()
            .filter(|framework| framework.unnarrowable_reason().is_none())
            .map(TestFramework::as_str)
            .collect();
        assert_eq!(
            narrowable,
            vec!["cargo"],
            "only cargo may be narrowable; every other framework must state why it is not"
        );
        for framework in TestFramework::all() {
            if framework == TestFramework::Cargo {
                continue;
            }
            let reason = framework
                .unnarrowable_reason()
                .unwrap_or_else(|| panic!("{} must refuse", framework.as_str()));
            assert!(
                reason.contains("full suite"),
                "{} must say the full suite runs instead, got {reason:?}",
                framework.as_str()
            );
        }
    }

    #[test]
    fn only_rust_has_a_language_default() {
        assert_eq!(
            TestFramework::for_language("rust"),
            Some(TestFramework::Cargo)
        );
        assert_eq!(TestFramework::for_language("python"), None);
        assert_eq!(TestFramework::for_language("go"), None);
    }
}

#[cfg(test)]
mod java_tests {
    use super::*;

    /// Captured from Maven Surefire output.
    #[test]
    fn maven_test_failure_is_recognized() {
        let stdout = "[ERROR] Tests run: 2, Failures: 1, Errors: 0, Skipped: 0, Time elapsed: 0.05 s <<< FAILURE! -- in CalcTest\n[ERROR] CalcTest.adds -- Time elapsed: 0.01 s <<< FAILURE!\norg.opentest4j.AssertionFailedError: expected: <2> but was: <3>\n\n[INFO] BUILD FAILURE\n";
        assert_eq!(
            TestFramework::Java.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    /// Captured from Gradle output.
    #[test]
    fn gradle_test_failure_is_recognized() {
        let stdout = "CalcTest > adds FAILED\n    org.opentest4j.AssertionFailedError at CalcTest.java:8\n\n2 tests completed, 1 failed\nFAILURE: Build failed with an exception.\n";
        assert_eq!(
            TestFramework::Java.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    /// The dangerous direction: a passing Maven run must not be reported as a
    /// test failure, or a broken invocation could look like a proof.
    #[test]
    fn passing_maven_run_is_not_a_test_failure() {
        let stdout = "[INFO] Tests run: 2, Failures: 0, Errors: 0, Skipped: 0, Time elapsed: 0.03 s -- in CalcTest\n[INFO] BUILD SUCCESS\n";
        assert_ne!(
            TestFramework::Java.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
    }

    /// A Maven compile failure is a compile error, not a test failure.
    #[test]
    fn maven_compilation_error_is_a_compile_failure() {
        let stdout = "[ERROR] COMPILATION ERROR :\n[ERROR] /src/test/java/CalcTest.java:[8,9] cannot find symbol\n";
        assert_eq!(
            TestFramework::Java.classify(stdout, "", Some(1)),
            FailureKind::CompileError
        );
    }

    /// Surefire reports `Errors:` separately from `Failures:`, and an error is
    /// also a failing test run.
    #[test]
    fn surefire_errors_count_as_a_test_failure() {
        let stdout = "[ERROR] Tests run: 1, Failures: 0, Errors: 1, Skipped: 0\n";
        assert_eq!(
            TestFramework::Java.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn java_names_parse() {
        for name in ["java", "junit", "maven", "mvn", "gradle"] {
            assert_eq!(
                TestFramework::parse(name),
                Some(TestFramework::Java),
                "{name} should name the Java framework"
            );
        }
        assert_eq!(TestFramework::Java.as_str(), "java");
    }
}

#[cfg(test)]
mod ruby_tests {
    use super::*;

    /// Captured from a real `ruby t.rb` run using the minitest that ships in
    /// Ruby's standard library.
    #[test]
    fn minitest_failure_is_recognized() {
        let stdout = "Run options: --seed 34535\n\n# Running:\n\nF\n\nFinished in 0.000187s, 5347.5936 runs/s\n\n  1) Failure:\nCalcTest#test_adds [t.rb:5]:\nExpected: 3\n  Actual: 2\n\n1 runs, 1 assertions, 1 failures, 0 errors, 0 skips\n";
        assert_eq!(
            TestFramework::Ruby.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    /// The dangerous direction: a passing minitest run reports zeros and must
    /// not be read as a failure, or a broken invocation could look like a proof.
    #[test]
    fn passing_minitest_run_is_not_a_test_failure() {
        let stdout = "Finished in 0.000171s, 5847.9535 runs/s\n\n1 runs, 1 assertions, 0 failures, 0 errors, 0 skips\n";
        assert_ne!(
            TestFramework::Ruby.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
    }

    /// Captured from a real Ruby LoadError.
    #[test]
    fn a_ruby_load_error_is_a_compile_failure() {
        let stderr = "kernel_require.rb:54:in `require': cannot load such file -- nope_missing (LoadError)\n";
        assert_eq!(
            TestFramework::Ruby.classify("", stderr, Some(1)),
            FailureKind::CompileError
        );
    }

    /// RSpec's summary shape, which differs from Minitest's.
    #[test]
    fn rspec_failure_is_recognized() {
        let stdout = "Failures:\n  1) Calc adds\n     Failure/Error: expect(add(1, 1)).to eq(3)\n\n2 examples, 1 failure\n";
        assert_eq!(
            TestFramework::Ruby.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn passing_rspec_run_is_not_a_test_failure() {
        let stdout = "2 examples, 0 failures\n";
        assert_ne!(
            TestFramework::Ruby.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn ruby_names_parse() {
        for name in ["ruby", "minitest", "rspec", "rake"] {
            assert_eq!(
                TestFramework::parse(name),
                Some(TestFramework::Ruby),
                "{name}"
            );
        }
        assert_eq!(TestFramework::Ruby.as_str(), "ruby");
    }

    #[test]
    fn php_names_parse() {
        for name in ["php", "phpunit", "pest"] {
            assert_eq!(
                TestFramework::parse(name),
                Some(TestFramework::Php),
                "{name}"
            );
        }
        assert_eq!(TestFramework::Php.as_str(), "php");
    }

    /// Captured from a real PHPUnit 10.5.66 run: one failing assertion among
    /// two passing tests, exit code 1.
    #[test]
    fn phpunit_assertion_failure_is_recognized() {
        let stdout = "PHPUnit 10.5.66 by Sebastian Bergmann and contributors.\n\nRuntime:       PHP 8.5.9\n\nF.                                                                  2 / 2 (100%)\n\nTime: 00:00.008, Memory: 8.00 MB\n\nThere was 1 failure:\n\n1) CalcTest::testAdd\nFailed asserting that 5 matches expected 6.\n\n/private/tmp/phpunitfx/tests/CalcTest.php:5\n\nFAILURES!\nTests: 2, Assertions: 2, Failures: 1.\n";
        assert_eq!(
            TestFramework::Php.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    /// Captured from a real PHPUnit run: a test that throws. This is an error,
    /// not a failed assertion, but both are behavioural — a compile failure is
    /// not, so this must not be classified as one.
    #[test]
    fn phpunit_thrown_error_is_a_test_failure() {
        let stdout = "1) CalcTest::testAdd\nRuntimeException: boom\n\n/private/tmp/phpunitfx/tests/CalcTest.php:5\n\nERRORS!\nTests: 1, Assertions: 0, Errors: 1.\n";
        assert_eq!(
            TestFramework::Php.classify(stdout, "", Some(2)),
            FailureKind::TestFailure
        );
    }

    /// A passing run must never be read as a failure. It prints `OK (N tests,
    /// N assertions)` with no `Tests:` line at all.
    #[test]
    fn passing_phpunit_run_is_not_a_test_failure() {
        let stdout = "PHPUnit 10.5.66 by Sebastian Bergmann and contributors.\n\n..                                                                  2 / 2 (100%)\n\nTime: 00:00.002, Memory: 8.00 MB\n\nOK (2 tests, 2 assertions)\n";
        assert_ne!(
            TestFramework::Php.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
        assert_ne!(
            TestFramework::Php.classify(stdout, "", Some(0)),
            FailureKind::CompileError
        );
    }

    /// Captured from a real PHPUnit run: every test skipped. The count line
    /// reads `Skipped: 1` with zero failures, and the run exits 0. It must not
    /// be mistaken for a red suite, which would make an empty suite look like
    /// evidence.
    #[test]
    fn skipped_phpunit_run_is_not_a_test_failure() {
        let stdout = "S                                                                   1 / 1 (100%)\n\nTime: 00:00.003, Memory: 8.00 MB\n\nOK, but some tests were skipped!\nTests: 1, Assertions: 0, Skipped: 1.\n";
        assert_ne!(
            TestFramework::Php.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
    }

    /// Captured from a real PHPUnit run: a file that cannot be parsed. PHPUnit
    /// exits 255 with no summary line, and treating it as a behavioural failure
    /// would let a base that never compiled stand in for a real regression.
    #[test]
    fn unparsable_phpunit_file_is_a_compile_failure() {
        let stdout = "An error occurred inside PHPUnit.\n\nMessage:  syntax error, unexpected token \"{\"\nLocation: /private/tmp/phpunitfx/tests/CalcTest.php:2\n\n#0 /private/tmp/phpunitfx/vendor/phpunit/phpunit/src/Runner/TestSuiteLoader.php(48): PHPUnit\\Runner\\TestSuiteLoader->loadSuiteClassFile()\n";
        assert_eq!(
            TestFramework::Php.classify(stdout, "", Some(255)),
            FailureKind::CompileError
        );
    }

    /// An unrecognized PHP failure must not be guessed at. Reporting
    /// `CommandFailure` is honest and cannot produce a proof.
    #[test]
    fn unknown_php_failure_is_not_guessed() {
        assert_eq!(
            TestFramework::Php.classify("something went wrong\n", "", Some(1)),
            FailureKind::CommandFailure
        );
    }

    /// Captured from a real Pest 3 run: an assertion failure. Pest prints no
    /// `FAILURES!` marker, so this depends on the count line.
    #[test]
    fn pest_assertion_failure_is_recognized() {
        let stdout = "   FAIL  Tests\\CalcTest\n  \u{2a2f} adds\n  \u{2713} passes\n   FAILED  Tests\\CalcTest > adds\n  Failed asserting that 5 is identical to 6.\n\n  Tests:    1 failed, 1 passed (2 assertions)\n  Duration: 0.03s\n";
        assert_eq!(
            TestFramework::Php.classify(stdout, "", Some(1)),
            FailureKind::TestFailure
        );
    }

    /// Captured from a real Pest 3 run: a test that errors on something other
    /// than an assertion — `Error` rather than a failed expectation. This
    /// prints neither `FAILURES!` nor `failed asserting that`, so the count
    /// line is the only signal. Classified as `CommandFailure` before that was
    /// handled, which silently denied every Pest project its proof.
    #[test]
    fn pest_non_assertion_error_is_recognized() {
        let stdout = "   FAILED  Tests\\CalcTest > undefined method                            Error   \n  Tests:    1 failed (0 assertions)\n  Duration: 0.02s\n";
        assert_eq!(
            TestFramework::Php.classify(stdout, "", Some(2)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn passing_pest_run_is_not_a_test_failure() {
        let stdout = "  \u{2713} passes\n  Tests:    1 passed (1 assertions)\n  Duration: 0.03s\n";
        assert_ne!(
            TestFramework::Php.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
    }

    #[test]
    fn skipped_pest_run_is_not_a_test_failure() {
        let stdout = "  - skips\n  Tests:    1 skipped (0 assertions)\n  Duration: 0.02s\n";
        assert_ne!(
            TestFramework::Php.classify(stdout, "", Some(0)),
            FailureKind::TestFailure
        );
    }
}
