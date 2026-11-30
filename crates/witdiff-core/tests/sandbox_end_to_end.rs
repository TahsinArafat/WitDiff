//! End-to-end: a full red/green verification runs inside the sandbox.
//!
//! The runner-level tests prove the command is rewritten and the container is
//! removed. This proves the whole experiment — head, base control, transplant,
//! base experiment — executes in the container and still reaches a verdict.

#![cfg(unix)]

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use witdiff_core::{Config, GitRepo, VerifyOptions};

const IMAGE: &str = "alpine:3.19";

const RUNNER: &str = "#!/bin/sh\n\
if [ -f tests/regression.rs ] && grep -q SHOULD_FAIL tests/regression.rs 2>/dev/null; then\n\
  case \"$PWD\" in\n\
    */base) echo \"test result: FAILED. 1 passed; 1 failed\"; exit 1;;\n\
  esac\n\
fi\n\
exit 0\n";

const REGRESSION: &str =
    "#[test]\nfn regression() {\n    let value = 1;\n    assert_eq!(value, 1); // SHOULD_FAIL\n}\n";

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

fn image_available() -> bool {
    Command::new("docker")
        .args(["image", "inspect", IMAGE])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn container_ids() -> HashSet<String> {
    let Ok(output) = Command::new("docker")
        .args(["ps", "-q", "-a", "--filter", "name=witdiff-"])
        .output()
    else {
        return HashSet::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
#[ignore = "end-to-end: spawns docker; run with -- --ignored"]
fn a_full_verification_runs_inside_the_sandbox() {
    if !image_available() {
        eprintln!("docker or {IMAGE} is unavailable; skipping");
        return;
    }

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

    // Untracked so the pristine base control passes and only the transplant
    // makes the base experiment fail.
    fs::write(root.join("tests/regression.rs"), REGRESSION).unwrap();

    let mut config = Config::default();
    config.verification.test_command = vec!["sh".into(), "runner.sh".into()];
    config.verification.framework = "cargo".into();
    config.verification.timeout_secs = Some(120);
    config.verification.sandbox_image = Some(IMAGE.to_owned());
    config.verification.sandbox_network = false;

    let before = container_ids();
    let receipt = witdiff_core::verify_repository(
        &GitRepo::discover(root).unwrap(),
        &config,
        VerifyOptions {
            requested_base: Some("HEAD".into()),
            command: None,
            keep_worktree: false,
            trusted_policy: false,
            after_evidence_hook: None,
        },
    )
    .expect("sandboxed verification completes");

    assert_eq!(
        receipt.status.as_str(),
        "verified",
        "the sandboxed red/green experiment must reach a verdict: {receipt:?}"
    );
    assert_eq!(
        receipt.head_run.command.first().map(String::as_str),
        Some("docker"),
        "the head run must execute in the container"
    );
    let base_run = receipt.base_run.expect("a base experiment ran");
    assert_eq!(
        base_run.command.first().map(String::as_str),
        Some("docker"),
        "the base experiment must execute in the container"
    );

    // Removal is not instantaneous; give it a moment.
    let mut leftover = container_ids();
    for _ in 0..20 {
        if leftover.difference(&before).count() == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        leftover = container_ids();
    }
    let leaked: Vec<_> = leftover.difference(&before).collect();
    assert!(
        leaked.is_empty(),
        "a sandboxed verification must not leave containers behind: {leaked:?}"
    );
}
