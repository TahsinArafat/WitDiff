//! Adversarial benchmark corpus runner (audit finding D-10).
//!
//! The question this answers is narrow and answerable: *given a change whose
//! correct verdict is known by construction, does WitDiff reach it?* Every case
//! in `benchmark/corpus/` is a small repository with a committed base revision
//! and an uncommitted candidate change, plus the verdict that change deserves.
//!
//! What this is **not**: a measurement of how often WitDiff catches a vacuous
//! test in the wild. That needs a corpus of real agent-generated pull requests
//! and is still open in `docs/roadmap.md` (M9). A number for it must not be
//! inferred from this file — the cases here were written by someone who already
//! knew the answer, which is exactly the property that makes them a regression
//! suite and disqualifies them as a sample.
//!
//! Two rules keep the corpus honest:
//!
//! 1. **A case that cannot run is `skipped`, never `passed`.** A case declares
//!    the binaries it needs; without them the runner says so and the summary
//!    counts it separately. A skipped case is visible in the report, so a
//!    toolchain that disappears from CI cannot quietly turn the benchmark green.
//! 2. **A miss fails the test.** There is no `allow_misses` escape hatch. A case
//!    whose ground truth turns out to be wrong is a finding about WitDiff (or
//!    about the case), and it is investigated rather than re-labelled.
//!
//! The corpus is data, not code: adding a case means adding a directory. The
//! shape is documented in `docs/benchmark.md`.
//!
//! Run with:
//!
//! ```text
//! cargo test -p witdiff-core --test adversarial_benchmark -- --ignored --nocapture
//! ```

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command as StdCommand,
};

use serde::Deserialize;
use tempfile::TempDir;
use witdiff_core::{
    verify::verify_repository, Config, GitRepo, Reason, VerificationStatus, VerifyOptions,
};

/// Absolute path to the `cargo` binary running the test harness.
const CARGO: &str = env!("CARGO");

/// The corpus root, resolved from the crate manifest so the runner works from
/// any working directory.
const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../benchmark/corpus");

// ---------------------------------------------------------------------------
// Corpus format
// ---------------------------------------------------------------------------

/// One case's `case.toml`.
#[derive(Debug, Deserialize)]
#[serde(default)]
struct CaseFile {
    /// Human-readable title, printed in the report.
    name: String,
    /// The language the fixture is written in. Selects the fixture scaffolding
    /// and the default test command; also what `requires` is checked against.
    language: String,
    /// Binaries that must be runnable for this case to mean anything.
    ///
    /// Empty for every Rust case, which is the point: the bulk of the corpus
    /// runs anywhere WitDiff's own tests run.
    requires: Vec<String>,
    ground_truth: GroundTruth,
}

impl Default for CaseFile {
    fn default() -> Self {
        Self {
            name: String::new(),
            language: "rust".to_owned(),
            requires: Vec::new(),
            ground_truth: GroundTruth::default(),
        }
    }
}

/// The verdict a case deserves.
#[derive(Debug, Deserialize)]
#[serde(default)]
struct GroundTruth {
    status: VerificationStatus,
    reason: Reason,
    red_green_proven: bool,
    /// Every rule listed must appear in `integrity_findings`.
    findings: Vec<String>,
    /// None of these rules may appear in `integrity_findings`.
    forbidden_findings: Vec<String>,
    /// At least one finding must have been waived by the committed policy.
    require_waiver: bool,
    /// The required `test_selection` token, when the case is about narrowing.
    test_selection: Option<String>,
    /// Substrings that must all appear in the receipt's `notes`.
    note_contains: Vec<String>,
    /// The mutation report must exist and have generated at least this many.
    mutation_generated_at_least: Option<usize>,
    /// The mutation report must have *decided* at least this many mutants.
    ///
    /// Stronger than `mutation_generated_at_least`: a report where every mutant
    /// was skipped or never compiled generated mutants and proved nothing, which
    /// is the "green run that exercised nothing" failure this project exists to
    /// catch.
    mutation_decided_at_least: Option<usize>,
}

impl Default for GroundTruth {
    fn default() -> Self {
        Self {
            status: VerificationStatus::NotVerified,
            reason: Reason::Unrecorded,
            red_green_proven: false,
            findings: Vec::new(),
            forbidden_findings: Vec::new(),
            require_waiver: false,
            test_selection: None,
            note_contains: Vec::new(),
            mutation_generated_at_least: None,
            mutation_decided_at_least: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Fixture harness
// ---------------------------------------------------------------------------

struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    language: String,
}

impl Fixture {
    /// Build a repository whose committed revision is the case's `base/` tree.
    fn new(case_dir: &Path, language: &str) -> Self {
        let tmp = TempDir::new().expect("temporary directory");
        let root = tmp.path().join("repo");
        fs::create_dir_all(&root).expect("fixture root");

        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "witdiff@example.invalid"]);
        git(&root, &["config", "user.name", "WitDiff Benchmark"]);
        // Make the default branch deterministic across Git versions.
        git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);

        // Every tool that runs here writes something. `.witdiff/` is the
        // mutation cache and the receipt directory; a repository that does not
        // ignore it fails its own freshness gate, which is correct behaviour and
        // the reason a real project must gitignore it too.
        let mut ignore = String::from(".witdiff/\n");
        if language == "rust" {
            // A dedicated target directory keeps the base worktree and the
            // workspace from contending, and MUST be git-ignored together with
            // a committed lockfile — otherwise the first build mutates the
            // workspace and WitDiff correctly reports stale evidence.
            ignore.push_str("target/\n");
            let target_dir = root.join("target");
            let cargo_dir = root.join(".cargo");
            fs::create_dir_all(&cargo_dir).expect("cargo dir");
            fs::write(
                cargo_dir.join("config.toml"),
                format!(
                    "[build]\ntarget-dir = \"{}\"\n",
                    // Forward slashes: a Windows path carries backslashes,
                    // which are illegal unescaped inside a TOML string. Cargo
                    // accepts either separator, and `cargo generate-lockfile`
                    // fails with "could not load Cargo configuration" otherwise.
                    target_dir.display().to_string().replace('\\', "/")
                ),
            )
            .expect("place cargo config");
            fs::write(
                root.join("Cargo.toml"),
                "[package]\nname = \"witdiff_benchmark\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
            )
            .expect("Cargo.toml");
        }
        fs::write(root.join(".gitignore"), ignore).expect("gitignore");

        copy_tree(&case_dir.join("base"), &root);

        Self {
            _tmp: tmp,
            root,
            language: language.to_owned(),
        }
    }

    /// Commit the base revision, resolving the dependency graph first so the
    /// lockfile is already in its steady state.
    fn commit_base(&self) {
        if self.language == "rust" {
            let output = StdCommand::new(CARGO)
                .arg("generate-lockfile")
                .current_dir(&self.root)
                .output()
                .expect("cargo generate-lockfile should run");
            assert!(
                output.status.success(),
                "cargo generate-lockfile failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        git(&self.root, &["add", "-A"]);
        if self.root.join("Cargo.lock").exists() {
            git(&self.root, &["add", "-f", "Cargo.lock"]);
        }
        git(&self.root, &["commit", "-q", "-m", "base revision"]);
    }

    /// Overlay the candidate's uncommitted change.
    fn apply_change(&self, case_dir: &Path) {
        copy_tree(&case_dir.join("change"), &self.root);
    }

    fn verify(&self, config: &Config) -> witdiff_core::Receipt {
        let repo = GitRepo::discover(&self.root).expect("discover fixture repository");
        verify_repository(&repo, config, VerifyOptions::default()).expect("verification completes")
    }
}

fn copy_tree(from: &Path, to: &Path) {
    let entries =
        fs::read_dir(from).unwrap_or_else(|error| panic!("read {}: {error}", from.display()));
    for entry in entries {
        let entry = entry.expect("directory entry");
        let destination = to.join(entry.file_name());
        let file_type = entry.file_type().expect("file type");
        if file_type.is_dir() {
            fs::create_dir_all(&destination).expect("create directory");
            copy_tree(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), &destination).expect("copy fixture file");
        }
    }
}

fn git(repo: &Path, args: &[&str]) {
    let output = StdCommand::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("git should run");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Whether a program is runnable, probed the way a caller would invoke it.
fn program_available(program: &str) -> bool {
    // A `requires` entry may name an interpreter probe such as
    // `python3 -m pytest`, because the interpreter being present is not the same
    // as the test runner being installed. Measured on the macOS runner: python3
    // existed, pytest did not, every Python case ran, and nine failed
    // `head_tests_failed` — a missing dependency wearing the costume of a
    // verification defect.
    //
    // The probe is `--version`, never a bare invocation. `pytest` exits 5 for
    // "no tests collected", so probing it that way reports every working pytest
    // as missing; measured, that is exactly what happened here.
    let mut parts = program.split_whitespace();
    let Some(executable) = parts.next() else {
        return false;
    };
    let rest: Vec<&str> = parts.collect();
    let mut command = StdCommand::new(executable);
    command.args(&rest).arg("--version");
    // Probed from an empty directory: `python3 -m pytest --version` is harmless
    // anywhere, but a future probe that does collect must not read this
    // repository's own fixtures.
    let neutral = tempfile::TempDir::new().ok();
    if let Some(directory) = &neutral {
        command.current_dir(directory.path());
    }
    command
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// The case's configuration.
///
/// A case may ship its own `witdiff.toml`, parsed here rather than through
/// `Config::load` so the fixture's own defaults can be filled in underneath it.
///
/// A field the case does not name gets the language's default, which keeps every
/// case file focused on what makes that case different. Whether a field was
/// named is read from the TOML document rather than from the parsed `Config`,
/// because `Config::default()` already carries a Rust `test_command`: testing
/// the parsed value for emptiness would silently run `cargo test` in a Python
/// fixture. Measured — that is exactly what happened to the first version of
/// this runner.
fn case_config(case_dir: &Path, language: &str) -> Config {
    let path = case_dir.join("witdiff.toml");
    let document: Option<toml::Value> = match fs::read_to_string(&path) {
        Ok(text) => Some(
            text.parse()
                .unwrap_or_else(|error| panic!("parse {}: {error}", path.display())),
        ),
        Err(_) => None,
    };

    let named = |key: &str| {
        document
            .as_ref()
            .and_then(|value| value.get("verification"))
            .and_then(|value| value.get(key))
            .is_some()
    };
    let test_command_named = named("test_command");
    let test_globs_named = named("test_globs");

    let mut config = match document {
        Some(value) => value
            .try_into()
            .expect("case witdiff.toml should deserialize"),
        None => Config::default(),
    };

    if !test_command_named {
        config.verification.test_command = default_test_command(language);
    }
    if !test_globs_named {
        config.verification.test_globs = default_test_globs(language)
            .iter()
            .map(|glob| (*glob).to_owned())
            .collect();
    }
    // Bound every case: a corpus that can hang is a corpus that cannot gate.
    config.verification.max_output_bytes = 32_768;
    if config.verification.timeout_secs.is_none() {
        config.verification.timeout_secs = Some(600);
    }
    config
}

fn default_test_command(language: &str) -> Vec<String> {
    match language {
        "rust" => vec![
            CARGO.to_owned(),
            "test".to_owned(),
            "--quiet".to_owned(),
            "--".to_owned(),
            "--test-threads=1".to_owned(),
        ],
        "python" => vec![
            "python3".to_owned(),
            "-m".to_owned(),
            "pytest".to_owned(),
            "-q".to_owned(),
        ],
        other => panic!(
            "no default test command for language {other:?}; set one in the case's witdiff.toml"
        ),
    }
}

fn default_test_globs(language: &str) -> &'static [&'static str] {
    match language {
        "rust" => &["tests/*.rs", "tests/**/*.rs"],
        "python" => &["test_*.py", "tests/*.py", "tests/**/*.py"],
        other => panic!(
            "no default test globs for language {other:?}; set them in the case's witdiff.toml"
        ),
    }
}

/// Whether the runner can scaffold a fixture for this language.
fn known_language(language: &str) -> bool {
    matches!(language, "rust" | "python")
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

fn case_directories() -> Vec<PathBuf> {
    let root = Path::new(CORPUS);
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => panic!("read corpus {}: {error}", root.display()),
    };
    let mut cases: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    cases.sort();
    assert!(
        !cases.is_empty(),
        "the corpus at {} is empty",
        root.display()
    );
    cases
}

fn load_case(case_dir: &Path) -> CaseFile {
    let path = case_dir.join("case.toml");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    toml::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// Every case in the corpus is well-formed enough to run.
///
/// Not ignored: this is a cheap structural check over data files, and it is what
/// stops a malformed case from being discovered only by the slow benchmark run.
#[test]
fn every_corpus_case_is_well_formed() {
    let mut names = std::collections::BTreeSet::new();

    for case_dir in case_directories() {
        let case = load_case(&case_dir);
        let id = case_dir
            .file_name()
            .expect("case directory name")
            .to_string_lossy()
            .to_string();

        assert!(!case.name.is_empty(), "{id}: case.toml has no `name`");
        assert!(
            names.insert(case.name.clone()),
            "{id}: duplicate case name {:?}",
            case.name
        );
        assert!(
            case_dir.join("base").is_dir(),
            "{id}: no `base/` tree to commit as the base revision"
        );
        assert!(
            known_language(&case.language),
            "{id}: unknown language {:?}",
            case.language
        );
        // A `change/` tree is optional — a production-only change is a case, not
        // a mistake — but when present it must contain something.
        let change = case_dir.join("change");
        if change.exists() {
            assert!(
                fs::read_dir(&change)
                    .expect("read change/")
                    .next()
                    .is_some(),
                "{id}: `change/` is empty"
            );
        }
    }
}

/// Run every case and assert WitDiff reaches the verdict it deserves.
#[test]
#[ignore = "benchmark: runs the adversarial corpus against real toolchains"]
fn corpus_cases_reach_their_ground_truth() {
    let mut report = String::from("\nadversarial benchmark (audit D-10)\n");
    let mut passed = 0usize;
    let mut skipped = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for case_dir in case_directories() {
        let id = case_dir
            .file_name()
            .expect("case directory name")
            .to_string_lossy()
            .to_string();
        let case = load_case(&case_dir);

        let missing: Vec<&str> = case
            .requires
            .iter()
            .map(|program| program.as_str())
            .filter(|program| !program_available(program))
            .collect();
        if !missing.is_empty() {
            skipped += 1;
            report.push_str(&format!(
                "  SKIP  {:<28} missing toolchain: {}\n",
                id,
                missing.join(", ")
            ));
            continue;
        }

        let fixture = Fixture::new(&case_dir, &case.language);
        fixture.commit_base();
        fixture.apply_change(&case_dir);
        let receipt = fixture.verify(&case_config(&case_dir, &case.language));

        match compare(&case, &receipt) {
            Ok(()) => {
                passed += 1;
                report.push_str(&format!(
                    "  PASS  {:<28} {} / {}\n",
                    id,
                    status_token(&receipt.status),
                    receipt.reason.as_str()
                ));
            }
            Err(mismatch) => {
                report.push_str(&format!(
                    "  FAIL  {:<28} expected {} / {}, got {} / {}\n",
                    id,
                    status_token(&case.ground_truth.status),
                    case.ground_truth.reason.as_str(),
                    status_token(&receipt.status),
                    receipt.reason.as_str()
                ));
                for line in mismatch {
                    report.push_str(&format!("          {line}\n"));
                }
                failures.push(id);
            }
        }
    }

    report.push_str(&format!(
        "\n{} cases: {passed} passed, {} failed, {skipped} skipped\n",
        passed + failures.len() + skipped,
        failures.len()
    ));
    println!("{report}");

    assert!(
        failures.is_empty(),
        "{} corpus case(s) missed their ground truth: {failures:?}\n{report}",
        failures.len()
    );
}

/// Compare a receipt against a case's ground truth, returning every difference.
fn compare(case: &CaseFile, receipt: &witdiff_core::Receipt) -> Result<(), Vec<String>> {
    let truth = &case.ground_truth;
    let mut differences = Vec::new();

    if receipt.status != truth.status {
        differences.push(format!(
            "status: expected {}, got {}",
            status_token(&truth.status),
            status_token(&receipt.status)
        ));
    }
    if receipt.reason != truth.reason {
        differences.push(format!(
            "reason: expected {}, got {}",
            truth.reason.as_str(),
            receipt.reason.as_str()
        ));
    }
    if receipt.red_green_proven != truth.red_green_proven {
        differences.push(format!(
            "red_green_proven: expected {}, got {}",
            truth.red_green_proven, receipt.red_green_proven
        ));
    }

    let rules: Vec<&str> = receipt
        .integrity_findings
        .iter()
        .map(|finding| finding.rule.as_str())
        .collect();
    for expected in &truth.findings {
        if !rules.contains(&expected.as_str()) {
            differences.push(format!(
                "missing finding {expected:?}; reported {:?}",
                rules
            ));
        }
    }
    for forbidden in &truth.forbidden_findings {
        if rules.contains(&forbidden.as_str()) {
            differences.push(format!("unexpected finding {forbidden:?}"));
        }
    }
    if truth.require_waiver && receipt.waivers.is_empty() {
        differences.push("expected at least one waived finding, got none".to_owned());
    }
    if let Some(expected) = &truth.test_selection {
        if receipt.test_selection.as_str() != expected {
            differences.push(format!(
                "test_selection: expected {expected:?}, got {:?}",
                receipt.test_selection.as_str()
            ));
        }
    }
    for needle in &truth.note_contains {
        if !receipt.notes.iter().any(|note| note.contains(needle)) {
            differences.push(format!(
                "no note containing {needle:?}; notes {:?}",
                receipt.notes
            ));
        }
    }
    if let Some(minimum) = truth.mutation_generated_at_least {
        match &receipt.mutation {
            Some(report) if report.generated >= minimum => {}
            Some(report) => differences.push(format!(
                "mutation generated {} mutant(s), expected at least {minimum}",
                report.generated
            )),
            None => differences.push(
                "no mutation report; mutation is expected to run for this language".to_owned(),
            ),
        }
    }
    if let Some(minimum) = truth.mutation_decided_at_least {
        match &receipt.mutation {
            Some(report) => {
                let decided = report.killed + report.survived;
                if decided < minimum {
                    differences.push(format!(
                        "mutation decided {decided} mutant(s) ({} killed, {} survived, {} not compiled, {} timed out, {} skipped), expected at least {minimum}",
                        report.killed,
                        report.survived,
                        report.not_compiled,
                        report.timeout,
                        report.skipped
                    ));
                }
            }
            None => differences.push(
                "no mutation report; mutation is expected to run for this language".to_owned(),
            ),
        }
    }

    if differences.is_empty() {
        return Ok(());
    }
    differences.push(format!("notes: {:?}", receipt.notes));
    // The failing run's own output, because a benchmark that only says "expected
    // X, got Y" makes every miss an investigation from scratch.
    for (label, run) in [
        ("head", Some(&receipt.head_run)),
        ("base control", receipt.base_control_run.as_ref()),
        ("base + tests", receipt.base_run.as_ref()),
    ] {
        if let Some(run) = run {
            if !run.success {
                differences.push(format!(
                    "{label} run: exit {:?}, kind {:?}, stderr tail {:?}",
                    run.exit_code,
                    run.failure_kind,
                    tail(&run.stderr)
                ));
            }
        }
    }
    Err(differences)
}

/// The last few lines of a run's output, trimmed to one line each.
fn tail(output: &str) -> String {
    let trimmed: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(6)
        .collect();
    trimmed.into_iter().rev().collect::<Vec<_>>().join(" | ")
}

fn status_token(status: &VerificationStatus) -> &'static str {
    match status {
        VerificationStatus::Verified => "verified",
        VerificationStatus::VerifiedWithWarnings => "verified_with_warnings",
        VerificationStatus::NotVerified => "not_verified",
        VerificationStatus::NoChangedTests => "no_changed_tests",
        VerificationStatus::HeadFailed => "head_failed",
        VerificationStatus::BaseIncompatible => "base_incompatible",
    }
}
