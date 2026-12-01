//! Trusted-policy mode: security-relevant configuration comes from the base
//! revision, so a candidate cannot weaken its own verification.
//!
//! Unix-only: every fixture here runs its suite through a `sh` script, which
//! does not exist on Windows. Bounding the whole file is honest about that
//! rather than disabling half of it per function — and an ungated Unix API
//! stops the file compiling against the `x86_64-pc-windows-msvc` release target
//! at all, which is exactly what the Windows CI job exists to catch.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use witdiff_core::config::Config;
use witdiff_core::{GitRepo, VerifyOptions};

const BASE_CONFIG: &str = r#"
[verification]
test_command = ["sh", "runner.sh"]
framework = "cargo"
block_on_integrity_findings = true
sandbox_image = "alpine:3.19"

[gate]
strict = true
"#;

const CANDIDATE_CONFIG: &str = r#"
[verification]
test_command = ["cargo", "test"]
framework = "pytest"
block_on_integrity_findings = false
sandbox_image = ""

[gate]
strict = false

[policy]
rules = [
  { rule = "removed_assertion", weight = "warn", reason = "candidate" },
]
"#;

#[test]
fn security_fields_come_from_base_and_relaxations_are_recorded() {
    let base: Config = toml::from_str(BASE_CONFIG).unwrap();
    let candidate: Config = toml::from_str(CANDIDATE_CONFIG).unwrap();

    let (effective, report) =
        Config::load_trusted(Some(BASE_CONFIG), &candidate, "basesha").expect("trusted load");

    assert_eq!(
        effective.verification.test_command,
        base.verification.test_command
    );
    assert_eq!(
        effective.verification.framework,
        base.verification.framework
    );
    assert!(effective.verification.block_on_integrity_findings);
    assert_eq!(
        effective.verification.sandbox_image,
        base.verification.sandbox_image
    );
    assert!(effective.gate.strict);
    assert_eq!(effective.policy, base.policy);
    assert_eq!(report.base_commit, "basesha");

    for expected in [
        "verification.test_command",
        "verification.framework",
        "verification.block_on_integrity_findings",
        "verification.sandbox_image",
        "gate",
        "policy",
    ] {
        assert!(
            report.overridden.iter().any(|field| field == expected),
            "expected {expected} in overridden: {:?}",
            report.overridden
        );
    }
    for expected in [
        "gate.strict",
        "verification.block_on_integrity_findings",
        "verification.sandbox_image",
        "policy.rule:removed_assertion",
    ] {
        assert!(
            report
                .candidate_relaxations
                .iter()
                .any(|field| field == expected),
            "expected {expected} in relaxations: {:?}",
            report.candidate_relaxations
        );
    }
}

#[test]
fn trusted_mode_requires_a_base_config() {
    let candidate = Config::default();
    let error = Config::load_trusted(None, &candidate, "basesha")
        .expect_err("a missing base config must be refused");
    assert!(
        format!("{error:#}").contains("trusted policy requires"),
        "got {error:#}"
    );
}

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

const RUNNER: &str = "#!/bin/sh\n\
if [ -f tests/regression.rs ] && grep -q SHOULD_FAIL tests/regression.rs 2>/dev/null; then\n\
  case \"$PWD\" in\n\
    */base) echo \"test result: FAILED. 1 passed; 1 failed\"; exit 1;;\n\
  esac\n\
fi\n\
exit 0\n";

const BASE_TEST: &str = "#[test]\nfn t() {\n    let x = 1;\n    assert_eq!(x, 1);\n}\n";
const WEAKENED_TEST: &str =
    "#[test]\nfn t() {\n    let x = 1;\n    assert!(true); // SHOULD_FAIL\n}\n";

// The end-to-end fixture must not require Docker, so its base config omits the
// sandbox image that the pure merge test exercises.
const E2E_BASE_CONFIG: &str = r#"
[verification]
test_command = ["sh", "runner.sh"]
framework = "cargo"
block_on_integrity_findings = true
"#;

const E2E_CANDIDATE_CONFIG: &str = r#"
[verification]
test_command = ["sh", "runner.sh"]
framework = "cargo"
block_on_integrity_findings = true

[policy]
rules = [
  { rule = "removed_assertion", weight = "warn", reason = "candidate" },
  { rule = "trivial_assertion", weight = "warn", reason = "candidate" },
]
"#;

#[cfg(unix)]
#[test]
fn a_candidate_cannot_waive_its_own_findings_in_trusted_mode() {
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
    fs::write(root.join("witdiff.toml"), E2E_BASE_CONFIG).unwrap();
    fs::write(root.join("tests/regression.rs"), BASE_TEST).unwrap();
    run(root, &["git", "add", "-A"]);
    run(root, &["git", "commit", "-qm", "base"]);
    // A second commit so HEAD is not the base trusted mode refuses.
    run(
        root,
        &["git", "commit", "-q", "--allow-empty", "-m", "advance"],
    );

    // The candidate rewrites the policy to waive the rule and weakens the test.
    fs::write(root.join("witdiff.toml"), E2E_CANDIDATE_CONFIG).unwrap();
    fs::write(root.join("tests/regression.rs"), WEAKENED_TEST).unwrap();

    let repo = GitRepo::discover(root).unwrap();
    let candidate = Config::load(root).unwrap();

    let trusted = witdiff_core::verify_repository(
        &repo,
        &candidate,
        VerifyOptions {
            requested_base: Some("HEAD~1".into()),
            command: None,
            keep_worktree: false,
            trusted_policy: true,
            after_evidence_hook: None,
        },
    )
    .expect("trusted verification completes");
    assert_eq!(
        trusted.status.as_str(),
        "not_verified",
        "the base policy must still block the weakened test"
    );
    assert_eq!(trusted.reason.as_str(), "blocked_by_integrity_finding");
    let report = trusted
        .trusted_policy
        .expect("trusted mode records its report");
    assert!(
        report
            .candidate_relaxations
            .iter()
            .any(|entry| entry == "policy.rule:removed_assertion"),
        "the candidate's waiver attempt must be recorded: {:?}",
        report.candidate_relaxations
    );

    // Without trusted mode the candidate's own policy applies, so the same
    // weakening is waived and the run reaches verified_with_warnings.
    let untrusted = witdiff_core::verify_repository(
        &repo,
        &candidate,
        VerifyOptions {
            requested_base: Some("HEAD~1".into()),
            command: None,
            keep_worktree: false,
            trusted_policy: false,
            after_evidence_hook: None,
        },
    )
    .expect("untrusted verification completes");
    assert_eq!(
        untrusted.status.as_str(),
        "verified_with_warnings",
        "the candidate's waiver is honoured only without trusted mode"
    );
    assert!(untrusted.trusted_policy.is_none());
}
