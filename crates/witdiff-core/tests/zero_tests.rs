//! A green run that executed zero tests must not be treated as evidence.

#![cfg(unix)]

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

fn fixture(runner: &str) -> (TempDir, Config) {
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
    fs::write(root.join("runner.sh"), runner).unwrap();
    run(root, &["git", "add", "-A"]);
    run(root, &["git", "commit", "-qm", "base"]);
    // Untracked so there is a changed dedicated test to transplant.
    fs::write(
        root.join("tests/regression.rs"),
        "#[test]\nfn t() { assert_eq!(1, 1); }\n",
    )
    .unwrap();

    let mut config = Config::default();
    config.verification.test_command = vec!["sh".into(), "runner.sh".into()];
    config.verification.framework = "cargo".into();
    config.verification.timeout_secs = Some(60);
    (directory, config)
}

fn verify(root: &Path, config: &Config) -> witdiff_core::Receipt {
    witdiff_core::verify_repository(
        &GitRepo::discover(root).unwrap(),
        config,
        VerifyOptions {
            requested_base: Some("HEAD".into()),
            command: None,
            keep_worktree: false,
            trusted_policy: false,
            after_evidence_hook: None,
        },
    )
    .expect("verification completes")
}

const HEAD_ZERO: &str = "#!/bin/sh\n\
if [ -f tests/regression.rs ]; then\n\
  case \"$PWD\" in\n\
    */base) echo \"test result: FAILED. 1 passed; 1 failed\"; exit 1;;\n\
  esac\n\
fi\n\
echo \"running 0 tests\"\n\
echo \"test result: ok. 0 passed; 0 failed; 0 ignored\"\n\
exit 0\n";

const CONTROL_ZERO: &str = "#!/bin/sh\n\
case \"$PWD\" in\n\
  */base) echo \"running 0 tests\"; echo \"test result: ok. 0 passed; 0 failed; 0 ignored\"; exit 0;;\n\
esac\n\
echo \"test result: ok. 1 passed; 0 failed; 0 ignored\"\n\
exit 0\n";

#[test]
fn a_green_head_run_with_zero_tests_is_not_evidence() {
    let (directory, config) = fixture(HEAD_ZERO);
    let receipt = verify(directory.path(), &config);
    assert_eq!(receipt.status.as_str(), "not_verified");
    assert_eq!(receipt.reason.as_str(), "no_tests_executed");
    assert!(!receipt.red_green_proven);
}

#[test]
fn a_base_control_with_zero_tests_cannot_establish_the_suite_runs() {
    let (directory, config) = fixture(CONTROL_ZERO);
    let receipt = verify(directory.path(), &config);
    assert_eq!(receipt.status.as_str(), "not_verified");
    assert_eq!(receipt.reason.as_str(), "base_control_no_tests");
    assert!(!receipt.red_green_proven);
}
