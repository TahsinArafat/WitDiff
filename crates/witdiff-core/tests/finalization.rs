//! Finalization must sign the status that is persisted.
//!
//! The regression this guards: signing ran before the final freshness check, so
//! a workspace that moved during verification produced a receipt whose status
//! was `not_verified` but whose signature covered `verified`.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use ed25519_dalek::SigningKey;
use tempfile::TempDir;
use witdiff_core::{Config, VerifyOptions};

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

fn keys(directory: &Path) -> (PathBuf, PathBuf) {
    let signing = directory.join("signing.key");
    fs::write(&signing, [9u8; 32]).unwrap();
    let public = directory.join("public.key");
    let bytes = SigningKey::from_bytes(&[9u8; 32])
        .verifying_key()
        .to_bytes();
    fs::write(&public, bytes).unwrap();
    (signing, public)
}

/// A suite whose behaviour depends only on where it runs: the base worktree
/// (path ends in `/base`) fails once the changed test is transplanted; every
/// other location passes.
const RUNNER: &str = "#!/bin/sh\n\
if [ -f tests/regression.rs ]; then\n\
  case \"$PWD\" in\n\
    */base) echo \"test result: FAILED. 1 passed; 1 failed\"; exit 1;;\n\
  esac\n\
fi\n\
exit 0\n";

const REGRESSION: &str =
    "#[test]\nfn regression() {\n    let value = 1;\n    assert_eq!(value, 1);\n}\n";

#[test]
fn file_modified_during_finalization_is_signed_consistently() {
    let repo_dir = TempDir::new().unwrap();
    let root = repo_dir.path();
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

    // The changed test is untracked, so the pristine base control does not see
    // it and the transplant is what makes the base experiment fail.
    fs::write(root.join("tests/regression.rs"), REGRESSION).unwrap();

    let key_dir = TempDir::new().unwrap();
    let (signing_key, public_key) = keys(key_dir.path());

    let mut config = Config::default();
    config.verification.test_command = vec!["sh".into(), "runner.sh".into()];
    config.verification.framework = "cargo".into();
    config.verification.timeout_secs = Some(60);
    config.verification.signing_key = Some(signing_key.display().to_string());

    // Move a tracked source file after the evidence runs but before the final
    // freshness snapshot, which is the race the old ordering mishandled.
    let source = root.join("src/lib.rs");
    let hook = Arc::new(move || {
        fs::write(&source, "pub fn f() -> i32 { 999 }\n").unwrap();
    });

    let receipt = witdiff_core::verify_repository(
        &witdiff_core::GitRepo::discover(root).unwrap(),
        &config,
        VerifyOptions {
            requested_base: Some("HEAD".into()),
            command: None,
            keep_worktree: false,
            trusted_policy: false,
            after_evidence_hook: Some(hook),
        },
    )
    .expect("verification must complete and report the stale run");

    assert_eq!(
        receipt.status.as_str(),
        "not_verified",
        "a workspace that moved during the run must not be verified"
    );
    assert_eq!(receipt.reason.as_str(), "stale_evidence");
    assert!(!receipt.evidence_fresh);
    assert!(
        receipt.red_green_proven,
        "the raw red/green observation is still recorded separately from the verdict"
    );
    assert!(
        receipt.base_commit.is_some(),
        "the base must be recorded as an immutable commit"
    );

    let digest = receipt
        .verification_digest
        .as_deref()
        .expect("a digest is recorded");
    let signature = receipt
        .signature
        .as_ref()
        .expect("a configured key must sign");
    assert!(
        witdiff_core::signing::verify_signature(
            receipt.status.as_str(),
            digest,
            signature,
            &public_key,
        )
        .unwrap(),
        "the signature must cover the persisted (downgraded) status"
    );
    assert!(
        !witdiff_core::signing::verify_signature("verified", digest, signature, &public_key)
            .unwrap(),
        "the signature must not still cover the pre-downgrade status"
    );

    let attestation = receipt
        .attestation
        .as_ref()
        .expect("a configured key must attest");
    assert!(
        witdiff_core::signing::verify_attestation(&receipt, attestation, &public_key).unwrap(),
        "the v2 attestation must cover the finalized receipt"
    );
}
