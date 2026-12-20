//! Structured reports attribute a base failure to the changed tests.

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

fn fixture(failed_file: &str) -> (TempDir, Config) {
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
    let runner = format!(
        "#!/bin/sh\n\
if [ -f tests/regression.rs ]; then\n\
  case \"$PWD\" in\n\
    */base|*/experiment)\n\
      echo \"test result: FAILED. 2 passed; 1 failed\"\n\
      cat > report.xml <<'XML'\n\
<testsuites tests=\"3\"><testsuite name=\"outer\" tests=\"3\">\n\
  <testsuite name=\"first\" tests=\"1\"><testcase classname=\"Display\" name=\"first\"/></testsuite>\n\
  <testsuite name=\"second\" tests=\"2\">\n\
    <testcase classname=\"Display\" name=\"changed\" file=\"tests/regression.rs\"/>\n\
    <testcase classname=\"Display\" name=\"next_page\" file=\"{failed_file}\"><failure message=\"x\"/></testcase>\n\
  </testsuite>\n\
</testsuite></testsuites>\n\
XML\n\
      exit 1;;\n\
  esac\n\
fi\n\
echo \"test result: ok. 1 passed; 0 failed; 0 ignored\"\n\
cat > report.xml <<'XML'\n\
<testsuite tests=\"1\" failures=\"0\" errors=\"0\" skipped=\"0\"><testcase name=\"ok\" file=\"tests/regression.rs\"/></testsuite>\n\
XML\n\
exit 0\n"
    );
    fs::write(root.join("runner.sh"), runner).unwrap();
    run(root, &["git", "add", "-A"]);
    run(root, &["git", "commit", "-qm", "base"]);
    fs::write(
        root.join("tests/regression.rs"),
        "#[test]\nfn t() { assert_eq!(1, 1); }\n",
    )
    .unwrap();

    let mut config = Config::default();
    config.verification.test_command = vec!["sh".into(), "runner.sh".into()];
    config.verification.framework = "cargo".into();
    config.verification.timeout_secs = Some(60);
    config.verification.test_report = Some("report.xml".into());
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
fn a_failure_in_an_unrelated_test_is_not_evidence() {
    let (directory, config) = fixture("tests/other.rs");
    let receipt = verify(directory.path(), &config);
    assert_eq!(receipt.status.as_str(), "not_verified");
    assert_eq!(receipt.reason.as_str(), "unrelated_failure");
    assert!(!receipt.red_green_proven);
    let base = receipt.base_run.expect("a base experiment ran");
    let evidence = base.test_evidence.expect("structured evidence");
    assert_eq!(evidence.discovered, Some(3));
    assert_eq!(
        (evidence.executed, evidence.passed, evidence.failed),
        (3, 2, 1)
    );
    assert_eq!(evidence.failed_tests[0].name, "next_page");
    assert_eq!(
        evidence.failed_tests[0].file.as_deref(),
        Some("tests/other.rs")
    );
}

#[test]
fn a_failure_in_a_changed_test_is_attributed_and_proves() {
    let (directory, config) = fixture("tests/regression.rs");
    let receipt = verify(directory.path(), &config);
    assert_eq!(
        receipt.status.as_str(),
        "verified",
        "a failure in the changed test is the intended proof: {receipt:?}"
    );
    assert!(receipt.red_green_proven);
}
