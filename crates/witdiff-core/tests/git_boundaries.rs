//! Git/filesystem boundary cases: deleted tests must be visible, and writes
//! must stay inside the worktree.

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use witdiff_core::{Config, GitRepo, VerifyOptions};

fn run(directory: &Path, args: &[&str]) {
    let output = Command::new(args[0])
        .args(&args[1..])
        .current_dir(directory)
        .output()
        .expect("spawn");
    assert!(
        output.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn repo() -> (TempDir, GitRepo) {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    run(root, &["git", "init", "-q"]);
    run(root, &["git", "config", "user.email", "t@example.com"]);
    run(root, &["git", "config", "user.name", "test"]);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn f() -> i32 { 1 }\n").unwrap();
    fs::write(
        root.join("tests/regression.rs"),
        "#[test]\nfn t() { assert_eq!(1, 1); }\n",
    )
    .unwrap();
    run(root, &["git", "add", "-A"]);
    run(root, &["git", "commit", "-qm", "base"]);
    let repo = GitRepo::discover(root).unwrap();
    (directory, repo)
}

#[test]
fn deleting_a_dedicated_test_is_reported_and_blocks_a_pass() {
    let (directory, repo) = repo();
    let root = directory.path();
    fs::remove_file(root.join("tests/regression.rs")).unwrap();

    let mut config = Config::default();
    config.verification.test_command = vec!["sh".into(), "-c".into(), "exit 0".into()];
    config.verification.framework = "cargo".into();

    let receipt = witdiff_core::verify_repository(
        &repo,
        &config,
        VerifyOptions {
            requested_base: Some("HEAD".into()),
            command: None,
            keep_worktree: false,
            trusted_policy: false,
            after_evidence_hook: None,
        },
    )
    .expect("verification completes");

    assert_ne!(
        receipt.status.as_str(),
        "no_changed_tests",
        "deleting a test is a change to the evidence, not 'nothing to prove'"
    );
    assert!(
        receipt.integrity_findings.iter().any(|finding| {
            finding.rule == "removed_test_file"
                && finding.path == "tests/regression.rs"
                && finding.severity == witdiff_core::Severity::High
        }),
        "the deletion must be reported: {:?}",
        receipt.integrity_findings
    );
    assert!(
        !receipt.status.is_verified(),
        "a deleted test must not yield a verified result"
    );
}

#[test]
fn writing_outside_the_worktree_is_refused() {
    let (directory, repo) = repo();
    let worktree = directory.path().join("worktree");
    fs::create_dir_all(&worktree).unwrap();

    let error = repo
        .write_into_worktree(&worktree, "../escape.rs", "nope")
        .expect_err("a path escaping the worktree must be refused");
    assert!(
        format!("{error:#}").contains("outside the worktree"),
        "got {error:#}"
    );
    assert!(
        !directory.path().join("escape.rs").exists(),
        "nothing may be written outside the worktree"
    );
}
