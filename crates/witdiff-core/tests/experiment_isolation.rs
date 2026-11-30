//! Independent experiment state: the control run must not contaminate the
//! base+tests experiment.
//!
//! The fixture's test command writes a marker in the control checkout. In the
//! default shared-worktree mode that marker makes the experiment fail; with
//! `isolate_experiments` the two checkouts are independent and the experiment
//! reaches its real verdict.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use witdiff_core::{Config, GitRepo, VerifyOptions};

const RUNNER: &str = "#!/bin/sh\n\
if [ -f tests/regression.rs ]; then\n\
  case \"$PWD\" in\n\
    */experiment) echo \"test result: FAILED. 1 passed; 1 failed\"; exit 1;;\n\
  esac\n\
fi\n\
if [ -f CONTAMINATED ]; then exit 1; fi\n\
case \"$PWD\" in\n\
  */control|*/base) touch CONTAMINATED;;\n\
esac\n\
exit 0\n";

const REGRESSION: &str =
    "#[test]\nfn regression() {\n    let value = 1;\n    assert_eq!(value, 1);\n}\n";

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

fn fixture() -> (TempDir, Config) {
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
    fs::write(root.join("runner.sh"), RUNNER).unwrap();
    run(root, &["git", "add", "-A"]);
    run(root, &["git", "commit", "-qm", "base"]);
    fs::write(root.join("tests/regression.rs"), REGRESSION).unwrap();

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

#[test]
fn isolation_prevents_control_contamination() {
    let (directory, mut config) = fixture();
    let root = directory.path();

    // Isolated: the control's marker stays in the control checkout.
    config.verification.isolate_experiments = true;
    let isolated = verify(root, &config);
    assert_eq!(
        isolated.status.as_str(),
        "verified",
        "the isolated experiment must reach its real verdict: {isolated:?}"
    );

    // Shared (default): the control's marker leaks into the experiment.
    config.verification.isolate_experiments = false;
    let shared = verify(root, &config);
    assert_ne!(
        shared.status.as_str(),
        "verified",
        "the shared worktree must be shown to be contaminable: {shared:?}"
    );
    assert!(
        !shared.red_green_proven,
        "a contaminated run must not claim red/green"
    );
}
